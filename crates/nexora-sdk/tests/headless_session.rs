use nexora_sdk::nexora_protocol::{
    ActivateParams, CodecError, ErrorCode, FrameDecoder, InitializeParams, InitializeResult,
    METHOD_PLUGIN_ACTIVATE, METHOD_PLUGIN_DEACTIVATE, METHOD_PLUGIN_INITIALIZE,
    METHOD_PLUGIN_SHUTDOWN, METHOD_SERVICE_INVOKE, METHOD_TASK_CANCEL, METHOD_VIEW_RENDER, Message,
    Notification, PROTOCOL_VERSION, ProtocolVersion, Request, RequestId, Response, ResponseId,
    RpcError, ServiceDescriptor, ServiceInvokeParams, TaskCancelParams, TaskCancelResult,
    TaskProgressParams, UI_SCHEMA_VERSION, ViewRenderParams, decode_line, encode_frame,
};
use nexora_sdk::{
    DiagnosticEvent, DiagnosticSink, PluginContext, PluginHandler, PluginMetadata, SdkError,
    SessionConfig, SessionReport, run_session,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// ─────────────────────────── 内存双向字节管道 ───────────────────────────

#[derive(Default)]
struct PipeInner {
    bytes: VecDeque<u8>,
    closed: bool,
}

#[derive(Clone, Default)]
struct PipeState {
    inner: Arc<(Mutex<PipeInner>, Condvar)>,
}

struct PipeWriter(PipeState);
struct PipeReader(PipeState);

fn memory_pipe() -> (PipeWriter, PipeReader) {
    let state = PipeState::default();
    (PipeWriter(state.clone()), PipeReader(state))
}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.0.inner;
        let mut inner = lock
            .lock()
            .map_err(|_| io::Error::other("pipe lock poisoned"))?;
        if inner.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        inner.bytes.extend(buf);
        cv.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        let (lock, cv) = &*self.0.inner;
        if let Ok(mut inner) = lock.lock() {
            inner.closed = true;
            cv.notify_all();
        }
    }
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.0.inner;
        let mut inner = lock
            .lock()
            .map_err(|_| io::Error::other("pipe lock poisoned"))?;
        loop {
            if !inner.bytes.is_empty() {
                let n = buf.len().min(inner.bytes.len());
                for slot in &mut buf[..n] {
                    *slot = inner.bytes.pop_front().unwrap_or(0);
                }
                return Ok(n);
            }
            if inner.closed {
                return Ok(0);
            }
            inner = cv
                .wait(inner)
                .map_err(|_| io::Error::other("pipe lock poisoned"))?;
        }
    }
}

struct HostHarness {
    writer: PipeWriter,
    reader: PipeReader,
    decoder: FrameDecoder,
    buffered: VecDeque<Message>,
}

impl HostHarness {
    fn send_raw(&mut self, raw: &[u8]) {
        self.writer.write_all(raw).unwrap();
        self.writer.flush().unwrap();
    }

    fn send(&mut self, msg: &Message) {
        let frame = encode_frame(msg).unwrap();
        self.send_raw(&frame);
    }

    fn request(&mut self, id: &str, method: &str, params: Value) {
        self.send(&Message::Request(Request {
            id: RequestId::new(id).unwrap(),
            method: method.to_owned(),
            params,
        }));
    }

    fn recv(&mut self) -> Message {
        if let Some(msg) = self.buffered.pop_front() {
            return msg;
        }
        let mut chunk = [0u8; 4096];
        loop {
            let n = self.reader.read(&mut chunk).unwrap();
            assert!(n > 0, "plugin closed pipe unexpectedly");
            let lines = self.decoder.push(&chunk[..n]).unwrap();
            for line in lines {
                self.buffered.push_back(decode_line(&line).unwrap());
            }
            if let Some(msg) = self.buffered.pop_front() {
                return msg;
            }
        }
    }

    fn try_recv_timeout(&mut self, timeout: Duration) -> Option<Message> {
        if let Some(msg) = self.buffered.pop_front() {
            return Some(msg);
        }
        let deadline = Instant::now() + timeout;
        let (lock, cv) = &*self.reader.0.inner;
        let mut inner = lock.lock().unwrap();
        loop {
            if !inner.bytes.is_empty() {
                let mut data = Vec::with_capacity(inner.bytes.len());
                data.extend(inner.bytes.drain(..));
                drop(inner);
                let lines = self.decoder.push(&data).unwrap();
                for line in lines {
                    self.buffered.push_back(decode_line(&line).unwrap());
                }
                if let Some(msg) = self.buffered.pop_front() {
                    return Some(msg);
                }
                inner = lock.lock().unwrap();
                continue;
            }
            if inner.closed {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, _) = cv.wait_timeout(inner, remaining).unwrap();
            inner = next;
        }
    }
}

fn spawn_plugin<H: PluginHandler>(
    handler: Arc<H>,
    config: SessionConfig,
) -> (HostHarness, JoinHandle<Result<SessionReport, SdkError>>) {
    let (host_tx, plugin_rx) = memory_pipe();
    let (plugin_tx, host_rx) = memory_pipe();
    let handle = thread::spawn(move || run_session(plugin_rx, plugin_tx, handler, config));
    let harness = HostHarness {
        writer: host_tx,
        reader: host_rx,
        decoder: FrameDecoder::new(),
        buffered: VecDeque::new(),
    };
    (harness, handle)
}

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<DiagnosticEvent>>,
}

impl DiagnosticSink for RecordingSink {
    fn record(&self, event: DiagnosticEvent) {
        if let Ok(mut list) = self.events.lock() {
            list.push(event);
        }
    }
}

// ─────────────────────────── 示例业务插件 ───────────────────────────

struct PackagesDemoPlugin {
    protocol: ProtocolVersion,
    capabilities: Vec<String>,
    activated: AtomicBool,
    deactivated: AtomicBool,
}

impl Default for PackagesDemoPlugin {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            capabilities: vec!["service.invoke".to_owned(), "view.render".to_owned()],
            activated: AtomicBool::new(false),
            deactivated: AtomicBool::new(false),
        }
    }
}

impl PluginHandler for PackagesDemoPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: "nexora.package-manager".to_owned(),
            protocol: self.protocol,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: self.capabilities.clone(),
            services: vec![ServiceDescriptor {
                id: "packages.list".to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec!["provider.npm.list".to_owned()],
            }],
        }
    }

    fn activate(&self, _ctx: &PluginContext, params: ActivateParams) -> Result<(), RpcError> {
        assert_eq!(params.reason, "onView:packages");
        self.activated.store(true, Ordering::Release);
        Ok(())
    }

    fn deactivate(
        &self,
        _ctx: &PluginContext,
        _params: nexora_sdk::nexora_protocol::DeactivateParams,
    ) -> Result<(), RpcError> {
        self.deactivated.store(true, Ordering::Release);
        Ok(())
    }

    fn render_view(
        &self,
        _ctx: &PluginContext,
        params: ViewRenderParams,
    ) -> Result<Value, RpcError> {
        assert_eq!(params.view, "packages");
        Ok(json!({
            "type": "page",
            "title": "软件包管理",
            "children": [{
                "type": "table",
                "data_source": "packages.list",
                "columns": [{ "key": "name", "title": "软件名称" }]
            }]
        }))
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        match params.service.as_str() {
            "packages.list" => {
                // 反向调用运行时服务；服务不可用时显式降级为 runtime: null 并附 warnings。
                match ctx.invoke_service("runtime.node.list", "^1.0", json!({})) {
                    Ok(runtimes) => Ok(json!({
                        "rows": [{ "id": "npm:global:sample", "name": "sample", "runtime": runtimes }],
                        "warnings": [],
                        "next_cursor": null
                    })),
                    Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => Ok(json!({
                        "rows": [{ "id": "npm:global:sample", "name": "sample", "runtime": null }],
                        "warnings": ["runtime_unavailable"],
                        "next_cursor": null
                    })),
                    Err(err) => Err(err),
                }
            }
            "echo.reverse" => {
                let target = params
                    .input
                    .get("service")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned();
                ctx.invoke_service(target, "^1.0", params.input)
            }
            "slow.task" => {
                let _ = ctx.report_progress(TaskProgressParams {
                    task_id: "slow".to_owned(),
                    seq: 1,
                    stage: "running".to_owned(),
                    completed: Some(0),
                    total: Some(1),
                    message: None,
                });
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    if ctx.is_cancelled() {
                        return Err(RpcError::cancelled(Some("slow".to_owned())));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(json!({ "done": true }))
            }
            other => Err(RpcError::service_unavailable(other)),
        }
    }
}

fn initialize_and_activate(host: &mut HostHarness) {
    host.request(
        "h-1",
        METHOD_PLUGIN_INITIALIZE,
        serde_json::to_value(InitializeParams {
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            session: "s7".to_owned(),
            capabilities: vec!["view.render".to_owned(), "service.invoke".to_owned()],
        })
        .unwrap(),
    );
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Id(RequestId::new("h-1").unwrap()));
            let res: InitializeResult =
                serde_json::from_value(resp.into_result().unwrap()).unwrap();
            assert_eq!(res.plugin_id, "nexora.package-manager");
            assert_eq!(res.protocol, PROTOCOL_VERSION);
        }
        other => panic!("expected init response, got {other:?}"),
    }

    host.request(
        "h-2",
        METHOD_PLUGIN_ACTIVATE,
        serde_json::to_value(ActivateParams {
            reason: "onView:packages".to_owned(),
        })
        .unwrap(),
    );
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Id(RequestId::new("h-2").unwrap()));
            assert_eq!(resp.into_result().unwrap(), json!({}));
        }
        other => panic!("expected activate response, got {other:?}"),
    }
}

// ─────────────────────────── 5 组无窗口核心契约测试 ───────────────────────────

#[test]
fn canonical_handshake_view_render_and_reverse_degradation() {
    let plugin = Arc::new(PackagesDemoPlugin::default());
    let (mut host, thread) = spawn_plugin(Arc::clone(&plugin), SessionConfig::default());

    initialize_and_activate(&mut host);

    host.request("h-3", METHOD_VIEW_RENDER, json!({ "view": "packages" }));
    match host.recv() {
        Message::Response(resp) => {
            let val = resp.into_result().unwrap();
            assert_eq!(val["type"], "page");
            assert_eq!(val["children"][0]["data_source"], "packages.list");
        }
        other => panic!("expected view response, got {other:?}"),
    }

    host.request(
        "h-4",
        METHOD_SERVICE_INVOKE,
        json!({
            "service": "packages.list",
            "requires": "^1.0",
            "input": { "provider": "npm", "scope": "global" }
        }),
    );

    // 插件向宿主反向发起 p-1 runtime.node.list。
    let reverse_id = match host.recv() {
        Message::Request(req) => {
            assert_eq!(req.id.as_str(), "p-1");
            assert_eq!(req.method, METHOD_SERVICE_INVOKE);
            assert_eq!(req.params["service"], "runtime.node.list");
            req.id
        }
        other => panic!("expected reverse request, got {other:?}"),
    };

    host.send(&Message::Response(Response::err(
        ResponseId::Id(reverse_id),
        RpcError::service_unavailable("runtime.node.list"),
    )));

    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Id(RequestId::new("h-4").unwrap()));
            let val = resp.into_result().unwrap();
            assert!(val["rows"][0]["runtime"].is_null());
            assert_eq!(val["warnings"], json!(["runtime_unavailable"]));
        }
        other => panic!("expected degraded packages.list result, got {other:?}"),
    }

    host.request("h-5", METHOD_PLUGIN_DEACTIVATE, json!({}));
    assert_eq!(
        match host.recv() {
            Message::Response(r) => r.into_result().unwrap(),
            other => panic!("expected deactivate response, got {other:?}"),
        },
        json!({})
    );

    host.request("h-6", METHOD_PLUGIN_SHUTDOWN, json!({}));
    assert_eq!(
        match host.recv() {
            Message::Response(r) => r.into_result().unwrap(),
            other => panic!("expected shutdown response, got {other:?}"),
        },
        json!({})
    );

    let report = thread.join().unwrap().unwrap();
    assert!(plugin.activated.load(Ordering::Acquire));
    assert!(plugin.deactivated.load(Ordering::Acquire));
    assert!(report.shutdown_requested);
    assert_eq!(report.session_id.as_deref(), Some("s7"));
    assert_eq!(report.negotiated_protocol, Some(PROTOCOL_VERSION));
}

#[test]
fn version_negotiation_and_capability_intersection() {
    // 兼容次版本：宿主 1.2 与插件 1.0 协商为 1.0，能力取交集。
    let compat_plugin = Arc::new(PackagesDemoPlugin {
        protocol: ProtocolVersion::new(1, 0),
        capabilities: vec!["view.render".to_owned(), "extra.plugin".to_owned()],
        ..Default::default()
    });
    let (mut host, thread) = spawn_plugin(compat_plugin, SessionConfig::default());
    host.request(
        "h-1",
        METHOD_PLUGIN_INITIALIZE,
        json!({
            "protocol": "1.2",
            "ui_schema": "1.5",
            "session": "s-cap",
            "capabilities": ["view.render", "extra.host"]
        }),
    );
    match host.recv() {
        Message::Response(resp) => {
            let res: InitializeResult =
                serde_json::from_value(resp.into_result().unwrap()).unwrap();
            assert_eq!(res.protocol, ProtocolVersion::new(1, 0));
            assert_eq!(res.ui_schema, ProtocolVersion::new(1, 0));
            assert_eq!(res.capabilities, vec!["view.render".to_owned()]);
        }
        other => panic!("expected init ok, got {other:?}"),
    }
    host.request("h-2", METHOD_PLUGIN_SHUTDOWN, json!({}));
    let _ = host.recv();
    let _ = thread.join().unwrap().unwrap();

    // 主版本不兼容：返回 -32002 且禁止激活。
    let mismatch_plugin = Arc::new(PackagesDemoPlugin {
        protocol: ProtocolVersion::new(2, 0),
        ..Default::default()
    });
    let (mut host, thread) = spawn_plugin(mismatch_plugin, SessionConfig::default());
    host.request(
        "h-1",
        METHOD_PLUGIN_INITIALIZE,
        json!({
            "protocol": "1.0",
            "ui_schema": "1.0",
            "session": "s-bad"
        }),
    );
    match host.recv() {
        Message::Response(resp) => {
            let err = resp.into_result().unwrap_err();
            assert_eq!(err.error_code(), ErrorCode::VersionIncompatible);
        }
        other => panic!("expected version error, got {other:?}"),
    }
    host.request(
        "h-2",
        METHOD_PLUGIN_ACTIVATE,
        json!({ "reason": "onView:packages" }),
    );
    match host.recv() {
        Message::Response(resp) => {
            let err = resp.into_result().unwrap_err();
            assert_eq!(err.error_code(), ErrorCode::InvalidRequest);
        }
        other => panic!("expected activation refused, got {other:?}"),
    }
    host.request("h-3", METHOD_PLUGIN_SHUTDOWN, json!({}));
    let _ = host.recv();
    let _ = thread.join().unwrap().unwrap();
}

#[test]
fn concurrent_out_of_order_reverse_calls_and_duplicate_drop() {
    let plugin = Arc::new(PackagesDemoPlugin::default());
    let (mut host, thread) = spawn_plugin(plugin, SessionConfig::default());
    initialize_and_activate(&mut host);

    host.request(
        "h-3",
        METHOD_SERVICE_INVOKE,
        json!({ "service": "echo.reverse", "requires": "^1.0", "input": { "service": "svc.a", "tag": "A" } }),
    );
    host.request(
        "h-4",
        METHOD_SERVICE_INVOKE,
        json!({ "service": "echo.reverse", "requires": "^1.0", "input": { "service": "svc.b", "tag": "B" } }),
    );

    let mut rev = Vec::new();
    for _ in 0..2 {
        match host.recv() {
            Message::Request(req) => rev.push(req),
            other => panic!("expected reverse call, got {other:?}"),
        }
    }
    let first = &rev[0];
    let second = &rev[1];

    // 逆序先回复第二个，再回复第一个，并重放一次第一个的重复响应。
    host.send(&Message::Response(Response::ok(
        second.id.clone(),
        json!({ "from": second.params["input"]["tag"] }),
    )));
    host.send(&Message::Response(Response::ok(
        first.id.clone(),
        json!({ "from": first.params["input"]["tag"] }),
    )));
    host.send(&Message::Response(Response::ok(
        first.id.clone(),
        json!({ "from": "duplicate" }),
    )));

    let mut results = std::collections::HashMap::new();
    for _ in 0..2 {
        match host.recv() {
            Message::Response(resp) => {
                let id = resp.id.as_request_id().unwrap().as_str().to_owned();
                results.insert(id, resp.into_result().unwrap());
            }
            other => panic!("expected host call response, got {other:?}"),
        }
    }
    assert_eq!(results.len(), 2);
    let values: Vec<_> = results
        .values()
        .map(|v| v["from"].as_str().unwrap())
        .collect();
    assert!(values.contains(&"A") && values.contains(&"B"));

    host.request("h-5", METHOD_PLUGIN_SHUTDOWN, json!({}));
    let _ = host.recv();
    let report = thread.join().unwrap().unwrap();
    assert_eq!(report.metrics.late_or_duplicate_responses, 1);
}

#[test]
fn error_responses_and_no_response_loop_safety() {
    let sink = Arc::new(RecordingSink::default());
    let config = SessionConfig {
        diagnostic_sink: sink.clone(),
        ..Default::default()
    };
    let (mut host, thread) = spawn_plugin(Arc::new(PackagesDemoPlugin::default()), config);
    initialize_and_activate(&mut host);

    // 未知方法 -> -32601。
    host.request("h-3", "unknown.method", json!({}));
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(
                resp.into_result().unwrap_err().error_code(),
                ErrorCode::MethodNotFound
            );
        }
        other => panic!("expected -32601, got {other:?}"),
    }

    // 参数非法 -> -32602。
    host.request("h-4", METHOD_VIEW_RENDER, json!({ "wrong": 1 }));
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(
                resp.into_result().unwrap_err().error_code(),
                ErrorCode::InvalidParams
            );
        }
        other => panic!("expected -32602, got {other:?}"),
    }

    // 错误方向前缀 p-99 -> -32600。
    host.request("p-99", METHOD_VIEW_RENDER, json!({ "view": "packages" }));
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(
                resp.into_result().unwrap_err().error_code(),
                ErrorCode::InvalidRequest
            );
        }
        other => panic!("expected -32600, got {other:?}"),
    }

    // 非 JSON 行 -> -32700 且 id 为 null。
    host.send_raw(b"not json at all\n");
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Null);
            assert_eq!(
                resp.into_result().unwrap_err().error_code(),
                ErrorCode::ParseError
            );
        }
        other => panic!("expected -32700, got {other:?}"),
    }

    // 损坏响应 + 未知通知 -> 严禁回包。
    host.send_raw(
        br#"{"jsonrpc":"2.0","id":"p-1","result":{},"error":{"code":-32603,"message":"x"}}"#,
    );
    host.send_raw(b"\n");
    host.send(&Message::Notification(Notification {
        method: "unknown.note".to_owned(),
        params: json!({}),
    }));
    assert!(
        host.try_recv_timeout(Duration::from_millis(80)).is_none(),
        "must not emit responses for malformed response or unknown notification"
    );

    host.request("h-5", METHOD_PLUGIN_SHUTDOWN, json!({}));
    let _ = host.recv();
    let report = thread.join().unwrap().unwrap();
    assert_eq!(report.metrics.malformed_responses, 1);
    assert_eq!(report.metrics.unknown_notifications, 1);
    assert!(!sink.events.lock().unwrap().is_empty());
}

#[test]
fn cancellation_backpressure_eof_and_oversized_frame() {
    // 1) 取消与并发队列上限。
    let config = SessionConfig {
        max_concurrent_requests: 1,
        ..Default::default()
    };
    let (mut host, thread) = spawn_plugin(Arc::new(PackagesDemoPlugin::default()), config);
    initialize_and_activate(&mut host);

    host.request(
        "h-3",
        METHOD_SERVICE_INVOKE,
        json!({ "service": "slow.task", "requires": "^1.0", "input": {} }),
    );
    // 等待 task.progress 通知确保 slow.task 已占用唯一工作槽位。
    match host.recv() {
        Message::Notification(note) => {
            assert_eq!(note.method, "task.progress");
        }
        other => panic!("expected task.progress, got {other:?}"),
    }

    // 超出 max_concurrent_requests 立即返回 -32008。
    host.request(
        "h-4",
        METHOD_SERVICE_INVOKE,
        json!({ "service": "packages.list", "requires": "^1.0", "input": {} }),
    );
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Id(RequestId::new("h-4").unwrap()));
            assert_eq!(
                resp.into_result().unwrap_err().error_code(),
                ErrorCode::QueueFull
            );
        }
        other => panic!("expected -32008, got {other:?}"),
    }

    // 取消 h-3。
    host.request(
        "h-5",
        METHOD_TASK_CANCEL,
        serde_json::to_value(TaskCancelParams {
            task_id: "h-3".to_owned(),
        })
        .unwrap(),
    );
    let mut got_cancel_ack = false;
    let mut got_h3_cancelled = false;
    for _ in 0..2 {
        match host.recv() {
            Message::Response(resp)
                if resp.id == ResponseId::Id(RequestId::new("h-5").unwrap()) =>
            {
                let ack: TaskCancelResult =
                    serde_json::from_value(resp.into_result().unwrap()).unwrap();
                assert!(ack.accepted);
                got_cancel_ack = true;
            }
            Message::Response(resp)
                if resp.id == ResponseId::Id(RequestId::new("h-3").unwrap()) =>
            {
                assert_eq!(
                    resp.into_result().unwrap_err().error_code(),
                    ErrorCode::Cancelled
                );
                got_h3_cancelled = true;
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert!(got_cancel_ack && got_h3_cancelled);

    // 2) 在反向调用挂起时断开宿主写入端，SDK 应唤醒并回收线程。
    host.request(
        "h-6",
        METHOD_SERVICE_INVOKE,
        json!({ "service": "packages.list", "requires": "^1.0", "input": {} }),
    );
    let _ = host.recv(); // 收到 p-1
    drop(host);
    let report = thread.join().unwrap().unwrap();
    assert!(!report.shutdown_requested);

    // 3) 无换行超长帧立即终止会话并返回 FrameTooLarge（256 字节足够容纳 -32600 错误回包本身）。
    let tiny = SessionConfig {
        max_frame_bytes: 256,
        ..Default::default()
    };
    let (mut host, thread) = spawn_plugin(Arc::new(PackagesDemoPlugin::default()), tiny);
    let oversized = vec![b'x'; 257];
    host.send_raw(&oversized);
    match host.recv() {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Null);
            assert_eq!(
                resp.into_result().unwrap_err().error_code(),
                ErrorCode::InvalidRequest
            );
        }
        other => panic!("expected frame error response, got {other:?}"),
    }
    let err = thread.join().unwrap().unwrap_err();
    assert!(matches!(
        err,
        SdkError::Codec(CodecError::FrameTooLarge { limit: 256 })
    ));
}
