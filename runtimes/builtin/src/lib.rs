//! 可信内置模块运行时适配器。
//!
//! 通过内存字节管道驱动 [`nexora_sdk::run_session`]，使内置模块与外部子进程插件共用同一套
//! [`PluginRuntime`] / [`RuntimeSession`] 协议契约与宿主路由逻辑。

mod modules;
mod pipe;

pub use modules::{TrustedPackagesModule, TrustedRuntimeStubModule};

use nexora_protocol::{
    CodecError, FrameDecoder, Message, decode_line_classified, encode_frame_with_limit,
};
use nexora_runtime::{
    BoxFuture, LaunchSpec, PluginRuntime, ProcessExitInfo, RuntimeError, RuntimeEvent,
    RuntimeSession,
};
use nexora_sdk::{PluginHandler, SessionConfig, run_session};
use pipe::{PipeState, memory_pipe};
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::sync::mpsc;

struct DynHandler(Arc<dyn PluginHandler>);

impl PluginHandler for DynHandler {
    fn metadata(&self) -> nexora_sdk::PluginMetadata {
        self.0.metadata()
    }
    fn activate(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::ActivateParams,
    ) -> Result<(), nexora_protocol::RpcError> {
        self.0.activate(ctx, params)
    }
    fn deactivate(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::DeactivateParams,
    ) -> Result<(), nexora_protocol::RpcError> {
        self.0.deactivate(ctx, params)
    }
    fn render_view(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::ViewRenderParams,
    ) -> Result<serde_json::Value, nexora_protocol::RpcError> {
        self.0.render_view(ctx, params)
    }
    fn handle_view_event(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::ViewEventParams,
    ) -> Result<serde_json::Value, nexora_protocol::RpcError> {
        self.0.handle_view_event(ctx, params)
    }
    fn execute_command(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::CommandExecuteParams,
    ) -> Result<serde_json::Value, nexora_protocol::RpcError> {
        self.0.execute_command(ctx, params)
    }
    fn invoke_service(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::ServiceInvokeParams,
    ) -> Result<serde_json::Value, nexora_protocol::RpcError> {
        self.0.invoke_service(ctx, params)
    }
    fn on_event(
        &self,
        ctx: &nexora_sdk::PluginContext,
        params: nexora_protocol::EventDeliverParams,
    ) {
        self.0.on_event(ctx, params)
    }
}

/// 管理同进程可信内置模块的 [`PluginRuntime`] 实现。
#[derive(Clone, Default)]
pub struct BuiltinRuntime {
    handlers: Arc<Mutex<HashMap<String, Arc<dyn PluginHandler>>>>,
}

impl BuiltinRuntime {
    /// 创建空的内置运行时。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个内置模块处理器，键为对应的插件 ID。
    pub fn register_handler(&self, plugin_id: impl Into<String>, handler: Arc<dyn PluginHandler>) {
        if let Ok(mut map) = self.handlers.lock() {
            map.insert(plugin_id.into(), handler);
        }
    }
}

impl PluginRuntime for BuiltinRuntime {
    fn spawn(
        &self,
        spec: LaunchSpec,
    ) -> BoxFuture<'_, Result<Box<dyn RuntimeSession>, RuntimeError>> {
        let handlers = Arc::clone(&self.handlers);
        Box::pin(async move {
            if spec.plugin_id.trim().is_empty() || spec.session_id.trim().is_empty() {
                return Err(RuntimeError::InvalidLaunchSpec(
                    "内置模块 plugin_id 与 session_id 不能为空".to_owned(),
                ));
            }
            let handler = handlers
                .lock()
                .ok()
                .and_then(|map| map.get(&spec.plugin_id).cloned())
                .ok_or_else(|| {
                    RuntimeError::SpawnFailed(format!("未找到内置模块：{}", spec.plugin_id))
                })?;

            let max_frame_bytes = spec.limits.max_frame_bytes.max(1);
            let (host_to_plugin_state, _plugin_rx_holder, plugin_rx) = memory_pipe();
            let (_plugin_to_host_state, plugin_tx, mut host_rx) = memory_pipe();
            // 仅由 BuiltinSession::terminate 显式关闭 outbound，防止 PipeWriter 提前 drop 关断通道。
            std::mem::forget(_plugin_rx_holder);

            let (event_tx, event_rx) = mpsc::channel(spec.limits.inbound_queue_capacity.max(1));
            let sdk_config = SessionConfig {
                max_frame_bytes,
                ..Default::default()
            };

            let thread_name = format!("nexora-builtin-{}", spec.session_id);
            let session_thread = thread::Builder::new()
                .name(thread_name)
                .spawn(move || {
                    let _ = run_session(
                        plugin_rx,
                        plugin_tx,
                        Arc::new(DynHandler(handler)),
                        sdk_config,
                    );
                })
                .map_err(|err| RuntimeError::SpawnFailed(err.to_string()))?;

            // 单独阻塞读线程将内存管道字节解码为协议事件，不阻塞 Tokio 工作线程。
            let reader_thread = thread::Builder::new()
                .name(format!("nexora-builtin-rd-{}", spec.session_id))
                .spawn(move || {
                    let mut decoder = FrameDecoder::with_max_frame_bytes(max_frame_bytes);
                    let mut buf = [0u8; 4096];
                    loop {
                        let read_len = match host_rx.read(&mut buf) {
                            Ok(0) => {
                                if decoder.has_buffered_data() {
                                    let _ = event_tx.blocking_send(RuntimeEvent::ProtocolFault {
                                        reason: "内置模块通道在帧结束前断开".to_owned(),
                                    });
                                }
                                break;
                            }
                            Ok(n) => n,
                            Err(_) => break,
                        };
                        let lines = match decoder.push(&buf[..read_len]) {
                            Ok(lines) => lines,
                            Err(
                                err @ (CodecError::FrameTooLarge { .. } | CodecError::EmptyFrame),
                            ) => {
                                let _ = event_tx.blocking_send(RuntimeEvent::ProtocolFault {
                                    reason: err.to_string(),
                                });
                                break;
                            }
                            Err(err) => {
                                let _ = event_tx.blocking_send(RuntimeEvent::ProtocolFault {
                                    reason: err.to_string(),
                                });
                                break;
                            }
                        };
                        for line in lines {
                            let class = decode_line_classified(&line);
                            if event_tx.blocking_send(RuntimeEvent::Frame(class)).is_err() {
                                return;
                            }
                        }
                    }
                    let _ = event_tx.blocking_send(RuntimeEvent::Exited(ProcessExitInfo {
                        exit_code: Some(0),
                        terminated_by_host: false,
                        stderr_lines_dropped: 0,
                        stderr_tail: Vec::new(),
                    }));
                })
                .map_err(|err| RuntimeError::SpawnFailed(err.to_string()))?;

            Ok(Box::new(BuiltinSession {
                session_id: spec.session_id,
                plugin_id: spec.plugin_id,
                max_frame_bytes,
                outbound: host_to_plugin_state,
                event_rx,
                session_thread: Some(session_thread),
                reader_thread: Some(reader_thread),
                exited: None,
            }) as Box<dyn RuntimeSession>)
        })
    }
}

struct BuiltinSession {
    session_id: String,
    plugin_id: String,
    max_frame_bytes: usize,
    outbound: PipeState,
    event_rx: mpsc::Receiver<RuntimeEvent>,
    session_thread: Option<JoinHandle<()>>,
    reader_thread: Option<JoinHandle<()>>,
    exited: Option<ProcessExitInfo>,
}

impl RuntimeSession for BuiltinSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn process_id(&self) -> Option<u32> {
        None
    }

    fn send(&self, message: Message) -> BoxFuture<'_, Result<(), RuntimeError>> {
        Box::pin(async move {
            let frame = encode_frame_with_limit(&message, self.max_frame_bytes)
                .map_err(|err| RuntimeError::SendFailed(err.to_string()))?;
            self.outbound
                .write_all(&frame)
                .map_err(|err| RuntimeError::SendFailed(err.to_string()))
        })
    }

    fn recv(&mut self) -> BoxFuture<'_, Option<RuntimeEvent>> {
        Box::pin(async move { self.event_rx.recv().await })
    }

    fn terminate(
        &mut self,
        _grace: Duration,
    ) -> BoxFuture<'_, Result<ProcessExitInfo, RuntimeError>> {
        Box::pin(async move {
            if let Some(info) = self.exited.clone() {
                return Ok(info);
            }
            self.outbound.close();
            if let Some(handle) = self.session_thread.take() {
                let _ = tokio::task::spawn_blocking(move || handle.join()).await;
            }
            if let Some(handle) = self.reader_thread.take() {
                let _ = tokio::task::spawn_blocking(move || handle.join()).await;
            }
            let info = ProcessExitInfo {
                exit_code: Some(0),
                terminated_by_host: false,
                stderr_lines_dropped: 0,
                stderr_tail: Vec::new(),
            };
            self.exited = Some(info.clone());
            Ok(info)
        })
    }
}
