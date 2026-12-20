//! 基于 Tokio 子进程管道的 [`PluginRuntime`] 实现。
//!
//! 每个会话拆分为三个独立任务（串行写入、stdout 帧读取、stderr 有界排空），
//! 防止 stderr 洪泛阻塞协议或 stdout 污染破坏宿主状态。

use nexora_protocol::{
    CodecError, ErrorCode, FrameDecoder, IncomingFrameClass, Message, decode_line_classified,
    encode_frame_with_limit,
};
use nexora_runtime::{
    BoxFuture, LaunchSpec, PluginRuntime, ProcessExitInfo, RuntimeError, RuntimeEvent,
    RuntimeSession, sanitize_stderr_line,
};
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 基于 `stdio` 的子进程运行时工厂。
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessRuntime;

impl PluginRuntime for ProcessRuntime {
    fn spawn(
        &self,
        spec: LaunchSpec,
    ) -> BoxFuture<'_, Result<Box<dyn RuntimeSession>, RuntimeError>> {
        Box::pin(async move {
            let session = ProcessSession::spawn(spec)?;
            Ok(Box::new(session) as Box<dyn RuntimeSession>)
        })
    }
}

struct StderrSummary {
    dropped: u64,
    tail: VecDeque<String>,
}

impl StderrSummary {
    fn new() -> Self {
        Self {
            dropped: 0,
            tail: VecDeque::new(),
        }
    }

    fn push(&mut self, line: String, capacity: usize) {
        if capacity == 0 {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        if self.tail.len() >= capacity {
            self.tail.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.tail.push_back(line);
    }

    fn snapshot(&self) -> (u64, Vec<String>) {
        (self.dropped, self.tail.iter().cloned().collect())
    }
}

/// 单个正在运行或已回收的 `stdio` 插件子进程会话。
pub struct ProcessSession {
    session_id: String,
    plugin_id: String,
    pid: Option<u32>,
    writer_tx: Option<mpsc::Sender<Message>>,
    event_rx: mpsc::Receiver<RuntimeEvent>,
    child: Option<Child>,
    tasks: Vec<JoinHandle<()>>,
    stderr_summary: Arc<Mutex<StderrSummary>>,
    exited: Option<ProcessExitInfo>,
    exit_emitted: bool,
}

impl ProcessSession {
    /// 校验 [`LaunchSpec`] 并启动带独立读写与排空任务的插件子进程。
    pub fn spawn(spec: LaunchSpec) -> Result<Self, RuntimeError> {
        spec.validate()?;

        let mut cmd = Command::new(&spec.executable);
        cmd.args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear();

        // 仅保留 Windows 启动运行时所需的最小系统变量，避免向子进程泄露用户环境快照。
        #[cfg(windows)]
        {
            for key in ["SystemRoot", "WINDIR"] {
                if let Some(val) = std::env::var_os(key) {
                    cmd.env(key, val);
                }
            }
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        if let Some(dir) = &spec.working_dir {
            cmd.current_dir(dir);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| RuntimeError::SpawnFailed(err.to_string()))?;
        let pid = child.id();

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| RuntimeError::SpawnFailed("未能接管子进程 stdin".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RuntimeError::SpawnFailed("未能接管子进程 stdout".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| RuntimeError::SpawnFailed("未能接管子进程 stderr".to_owned()))?;

        let limits = spec.limits;
        let max_frame_bytes = limits.max_frame_bytes.max(1);
        let (writer_tx, writer_rx) = mpsc::channel(limits.outbound_queue_capacity.max(1));
        let (event_tx, event_rx) = mpsc::channel(limits.inbound_queue_capacity.max(1));
        let stderr_summary = Arc::new(Mutex::new(StderrSummary::new()));

        let writer_task = tokio::spawn(run_writer(stdin, writer_rx, max_frame_bytes));
        let stdout_task =
            tokio::spawn(run_stdout_reader(stdout, event_tx.clone(), max_frame_bytes));
        let stderr_task = tokio::spawn(run_stderr_drainer(
            stderr,
            event_tx,
            Arc::clone(&stderr_summary),
            limits.stderr_line_limit.max(1),
            limits.stderr_ring_capacity,
        ));

        Ok(Self {
            session_id: spec.session_id,
            plugin_id: spec.plugin_id,
            pid,
            writer_tx: Some(writer_tx),
            event_rx,
            child: Some(child),
            tasks: vec![writer_task, stdout_task, stderr_task],
            stderr_summary,
            exited: None,
            exit_emitted: false,
        })
    }

    fn build_exit_info(&self, exit_code: Option<i32>, terminated_by_host: bool) -> ProcessExitInfo {
        let (stderr_lines_dropped, stderr_tail) = self
            .stderr_summary
            .lock()
            .map(|s| s.snapshot())
            .unwrap_or_default();
        ProcessExitInfo {
            exit_code,
            terminated_by_host,
            stderr_lines_dropped,
            stderr_tail,
        }
    }

    async fn drain_background_tasks(&mut self, timeout: Duration) {
        let tasks = std::mem::take(&mut self.tasks);
        for mut handle in tasks {
            if tokio::time::timeout(timeout, &mut handle).await.is_err() {
                handle.abort();
                let _ = handle.await;
            }
        }
    }
}

impl RuntimeSession for ProcessSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn process_id(&self) -> Option<u32> {
        self.pid
    }

    fn send(&self, message: Message) -> BoxFuture<'_, Result<(), RuntimeError>> {
        Box::pin(async move {
            let Some(tx) = &self.writer_tx else {
                return Err(RuntimeError::SendFailed("会话写入通道已关闭".to_owned()));
            };
            tx.try_send(message).map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => {
                    RuntimeError::SendFailed("协议写入队列已满".to_owned())
                }
                mpsc::error::TrySendError::Closed(_) => {
                    RuntimeError::SendFailed("协议写入通道已断开".to_owned())
                }
            })
        })
    }

    fn recv(&mut self) -> BoxFuture<'_, Option<RuntimeEvent>> {
        Box::pin(async move {
            loop {
                if self.child.is_some() {
                    let event = tokio::select! {
                        biased;
                        maybe_evt = self.event_rx.recv() => Some(maybe_evt),
                        wait_res = async {
                            match self.child.as_mut() {
                                Some(child) => child.wait().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            let exit_code = wait_res.ok().and_then(|status| status.code());
                            self.child = None;
                            // 进程退出后关闭写入端，并短暂排空管道中已到达的协议帧与 stderr。
                            self.writer_tx.take();
                            self.drain_background_tasks(Duration::from_millis(250)).await;
                            let info = self.build_exit_info(exit_code, false);
                            self.exited = Some(info);
                            None
                        }
                    };
                    if let Some(Some(evt)) = event {
                        return Some(evt);
                    }
                    if let Some(None) = event {
                        // 管道先行关闭时，继续尝试等待子进程退出状态。
                        if let Some(mut child) = self.child.take() {
                            let exit_code =
                                tokio::time::timeout(Duration::from_millis(250), child.wait())
                                    .await
                                    .ok()
                                    .and_then(Result::ok)
                                    .and_then(|s| s.code());
                            self.writer_tx.take();
                            self.drain_background_tasks(Duration::from_millis(250))
                                .await;
                            self.exited = Some(self.build_exit_info(exit_code, false));
                        }
                        break;
                    }
                    // 子进程刚刚退出；先继续排空已入队的协议事件，最后再上报 Exited。
                    continue;
                }
                match self.event_rx.recv().await {
                    Some(evt) => return Some(evt),
                    None => break,
                }
            }

            if !self.exit_emitted
                && let Some(info) = self.exited.clone()
            {
                self.exit_emitted = true;
                return Some(RuntimeEvent::Exited(info));
            }
            None
        })
    }

    fn terminate(
        &mut self,
        grace: Duration,
    ) -> BoxFuture<'_, Result<ProcessExitInfo, RuntimeError>> {
        Box::pin(async move {
            if let Some(info) = self.exited.clone() {
                self.writer_tx.take();
                self.drain_background_tasks(Duration::from_millis(250))
                    .await;
                self.exit_emitted = true;
                return Ok(info);
            }

            // 先关闭 stdin 提示子进程优雅退出，超时后再强制终止。
            self.writer_tx.take();
            let mut terminated_by_host = false;
            let mut exit_code = None;
            if let Some(mut child) = self.child.take() {
                let waited = if grace.is_zero() {
                    Err(())
                } else {
                    tokio::time::timeout(grace, child.wait())
                        .await
                        .map_err(|_| ())
                };
                match waited {
                    Ok(Ok(status)) => {
                        exit_code = status.code();
                    }
                    Ok(Err(err)) => {
                        self.drain_background_tasks(Duration::from_millis(250))
                            .await;
                        return Err(RuntimeError::ShutdownFailed(err.to_string()));
                    }
                    Err(()) => {
                        terminated_by_host = true;
                        let _ = child.kill().await;
                        exit_code = child.wait().await.ok().and_then(|s| s.code());
                    }
                }
            }

            self.drain_background_tasks(Duration::from_millis(250))
                .await;
            let info = self.build_exit_info(exit_code, terminated_by_host);
            self.exited = Some(info.clone());
            self.exit_emitted = true;
            Ok(info)
        })
    }
}

async fn run_writer(
    mut stdin: tokio::process::ChildStdin,
    mut rx: mpsc::Receiver<Message>,
    max_frame_bytes: usize,
) {
    while let Some(msg) = rx.recv().await {
        let Ok(frame) = encode_frame_with_limit(&msg, max_frame_bytes) else {
            break;
        };
        if stdin.write_all(&frame).await.is_err() {
            break;
        }
        if stdin.flush().await.is_err() {
            break;
        }
    }
    let _ = stdin.shutdown().await;
}

async fn run_stdout_reader(
    mut stdout: tokio::process::ChildStdout,
    tx: mpsc::Sender<RuntimeEvent>,
    max_frame_bytes: usize,
) {
    let mut decoder = FrameDecoder::with_max_frame_bytes(max_frame_bytes);
    let mut buf = [0u8; 8192];
    loop {
        let read_len = match stdout.read(&mut buf).await {
            Ok(0) => {
                if decoder.has_buffered_data() {
                    let _ = tx
                        .send(RuntimeEvent::ProtocolFault {
                            reason: "子进程 stdout 在帧结束前意外断开".to_owned(),
                        })
                        .await;
                }
                break;
            }
            Ok(n) => n,
            Err(_) => {
                let _ = tx
                    .send(RuntimeEvent::ProtocolFault {
                        reason: "读取子进程 stdout 失败".to_owned(),
                    })
                    .await;
                break;
            }
        };

        let lines = match decoder.push(&buf[..read_len]) {
            Ok(lines) => lines,
            Err(err @ (CodecError::FrameTooLarge { .. } | CodecError::EmptyFrame)) => {
                let _ = tx
                    .send(RuntimeEvent::ProtocolFault {
                        reason: err.to_string(),
                    })
                    .await;
                break;
            }
            Err(err) => {
                let _ = tx
                    .send(RuntimeEvent::ProtocolFault {
                        reason: err.to_string(),
                    })
                    .await;
                break;
            }
        };

        for line in lines {
            let class = decode_line_classified(&line);
            // stdout 混入非 JSON 日志或无效 UTF-8 视作协议故障，立即通知宿主回收会话。
            if let IncomingFrameClass::MalformedRequest { ref error, .. } = class
                && error.error_code() == ErrorCode::ParseError
            {
                let _ = tx
                    .send(RuntimeEvent::ProtocolFault {
                        reason: "stdout 混入非 JSON 协议内容".to_owned(),
                    })
                    .await;
                return;
            }
            if tx.send(RuntimeEvent::Frame(class)).await.is_err() {
                return;
            }
        }
    }
}

async fn run_stderr_drainer(
    mut stderr: tokio::process::ChildStderr,
    tx: mpsc::Sender<RuntimeEvent>,
    summary: Arc<Mutex<StderrSummary>>,
    line_limit: usize,
    ring_capacity: usize,
) {
    let mut buf = [0u8; 4096];
    let mut pending = Vec::new();
    let max_raw_line = line_limit.saturating_mul(2).max(1024);

    loop {
        let read_len = match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &byte in &buf[..read_len] {
            if byte == b'\n' {
                record_stderr_line(&pending, line_limit, ring_capacity, &summary, &tx);
                pending.clear();
                continue;
            }
            if pending.len() < max_raw_line {
                pending.push(byte);
            }
        }
    }
    if !pending.is_empty() {
        record_stderr_line(&pending, line_limit, ring_capacity, &summary, &tx);
    }
}

fn record_stderr_line(
    raw: &[u8],
    line_limit: usize,
    ring_capacity: usize,
    summary: &Arc<Mutex<StderrSummary>>,
    tx: &mpsc::Sender<RuntimeEvent>,
) {
    let clean = sanitize_stderr_line(raw, line_limit);
    if clean.is_empty() {
        return;
    }
    if let Ok(mut guard) = summary.lock() {
        guard.push(clean.clone(), ring_capacity);
    }
    // 采用非阻塞 try_send，确保 stderr 洪泛绝不会拖慢或阻塞入站协议通道。
    let _ = tx.try_send(RuntimeEvent::StderrLine(clean));
}
