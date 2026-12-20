//! 双向无阻塞插件会话循环与面向插件作者的 [`PluginContext`]。

use crate::types::{
    CancelToken, DiagnosticEvent, DiagnosticLevel, DiagnosticSink, PluginHandler, PluginMetadata,
    SdkError, SessionConfig, SessionReport,
};
use nexora_protocol::{
    ActivateParams, CapabilitiesResult, CodecError, CommandExecuteParams, DeactivateParams,
    Direction, EmptyObject, EventDeliverParams, EventPublishParams, EventPublishResult,
    EventSubscribeParams, EventSubscribeResult, FrameDecoder, IdGenerator, InFlightTable,
    IncomingFrameClass, InitializeParams, InitializeResult, METHOD_COMMAND_EXECUTE,
    METHOD_EVENT_DELIVER, METHOD_EVENT_PUBLISH, METHOD_EVENT_SUBSCRIBE, METHOD_PLUGIN_ACTIVATE,
    METHOD_PLUGIN_CAPABILITIES, METHOD_PLUGIN_DEACTIVATE, METHOD_PLUGIN_INITIALIZE,
    METHOD_PLUGIN_SHUTDOWN, METHOD_SERVICE_INVOKE, METHOD_TASK_CANCEL, METHOD_TASK_PROGRESS,
    METHOD_VIEW_EVENT, METHOD_VIEW_RENDER, Message, Notification, ProtocolVersion, Request,
    RequestId, Response, ResponseId, RpcError, ServiceInvokeParams, SessionMetrics,
    TaskCancelParams, TaskCancelResult, TaskProgressParams, ViewEventParams, ViewRenderParams,
    decode_line_classified, encode_frame_with_limit,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LifecycleState {
    Uninitialized,
    Initialized,
    Active,
    Deactivated,
    ShuttingDown,
}

#[derive(Clone, Debug, Default)]
struct NegotiatedState {
    session_id: Option<String>,
    protocol: Option<ProtocolVersion>,
    ui_schema: Option<ProtocolVersion>,
    capabilities: Vec<String>,
}

struct OutboundState {
    ids: IdGenerator,
    in_flight: InFlightTable<mpsc::Sender<Result<Value, RpcError>>>,
    closed: bool,
}

struct SessionShared<W> {
    writer: Mutex<W>,
    max_frame_bytes: usize,
    default_call_timeout: Duration,
    diagnostic_sink: Arc<dyn DiagnosticSink>,
    negotiated: Mutex<NegotiatedState>,
    lifecycle: Mutex<LifecycleState>,
    outbound: Mutex<OutboundState>,
    active_tokens: Mutex<HashMap<String, CancelToken>>,
    seen_host_ids: Mutex<HashSet<String>>,
    active_workers: AtomicUsize,
    closing: AtomicBool,
}

impl<W: Write + Send + 'static> SessionShared<W> {
    fn send(&self, message: &Message) -> Result<(), SdkError> {
        let frame = encode_frame_with_limit(message, self.max_frame_bytes)?;
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| SdkError::Protocol("会话写入锁已损坏".to_owned()))?;
        writer.write_all(&frame)?;
        writer.flush()?;
        Ok(())
    }

    fn record_diag(&self, event: DiagnosticEvent) {
        self.diagnostic_sink.record(event);
    }

    fn set_lifecycle(&self, state: LifecycleState) {
        if let Ok(mut guard) = self.lifecycle.lock() {
            *guard = state;
        }
    }

    fn lifecycle(&self) -> LifecycleState {
        self.lifecycle
            .lock()
            .map(|g| *g)
            .unwrap_or(LifecycleState::ShuttingDown)
    }

    fn fail_all_outbound(&self, reason: &str) {
        let pending = match self.outbound.lock() {
            Ok(mut out) => {
                out.closed = true;
                out.in_flight.drain()
            }
            Err(_) => return,
        };
        for (id, tx) in pending {
            let _ = tx.send(Err(RpcError::session_closed(format!(
                "{reason} ({})",
                id.as_str()
            ))));
        }
    }

    fn cancel_all_active(&self) {
        if let Ok(tokens) = self.active_tokens.lock() {
            for token in tokens.values() {
                token.cancel();
            }
        }
    }

    fn snapshot_negotiated(&self) -> NegotiatedState {
        self.negotiated
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn snapshot_metrics(&self) -> SessionMetrics {
        self.outbound
            .lock()
            .map(|g| g.in_flight.metrics())
            .unwrap_or_default()
    }

    fn call_host(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        let (tx, rx) = mpsc::channel();
        // 先登记在途表再写出帧，确保并发回包不会早于登记抵达；同时先释放 outbound 锁再获取 writer 锁以保持严格锁序。
        let id = {
            let mut out = self
                .outbound
                .lock()
                .map_err(|_| RpcError::internal("在途请求表锁已损坏"))?;
            if out.closed || self.closing.load(Ordering::Acquire) {
                return Err(RpcError::session_closed("会话已关闭"));
            }
            let id = out
                .ids
                .next_id()
                .ok_or_else(|| RpcError::internal("请求 id 已耗尽"))?;
            out.in_flight.insert(id.clone(), tx)?;
            id
        };

        let request = Message::Request(Request {
            id: id.clone(),
            method: method.to_owned(),
            params,
        });
        if let Err(err) = self.send(&request) {
            if let Ok(mut out) = self.outbound.lock() {
                let _ = out.in_flight.remove(&id);
            }
            return Err(RpcError::session_closed(err.to_string()));
        }

        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // 超时不计为重复响应；若迟到响应稍后再到达，complete 将自动递增计数。
                if let Ok(mut out) = self.outbound.lock() {
                    let _ = out.in_flight.remove(&id);
                }
                Err(RpcError::timeout(Some(id.as_str().to_owned())))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(RpcError::session_closed("等待响应通道断开"))
            }
        }
    }

    fn notify_host(&self, method: &str, params: Value) -> Result<(), SdkError> {
        if self.closing.load(Ordering::Acquire) {
            return Err(SdkError::Protocol("会话已关闭".to_owned()));
        }
        self.send(&Message::Notification(Notification {
            method: method.to_owned(),
            params,
        }))
    }
}

trait HostTransport: Send + Sync + 'static {
    fn snapshot_negotiated(&self) -> NegotiatedState;
    fn call_host(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError>;
    fn notify_host(&self, method: &str, params: Value) -> Result<(), SdkError>;
    fn default_timeout(&self) -> Duration;
    fn record_diag(&self, event: DiagnosticEvent);
}

impl<W: Write + Send + 'static> HostTransport for SessionShared<W> {
    fn snapshot_negotiated(&self) -> NegotiatedState {
        SessionShared::snapshot_negotiated(self)
    }

    fn call_host(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        SessionShared::call_host(self, method, params, timeout)
    }

    fn notify_host(&self, method: &str, params: Value) -> Result<(), SdkError> {
        SessionShared::notify_host(self, method, params)
    }

    fn default_timeout(&self) -> Duration {
        self.default_call_timeout
    }

    fn record_diag(&self, event: DiagnosticEvent) {
        SessionShared::record_diag(self, event);
    }
}

/// 注入给插件回调的线程安全会话上下文，用于反向调用宿主、上报进度与检查取消。
#[derive(Clone)]
pub struct PluginContext {
    transport: Arc<dyn HostTransport>,
    cancel_token: CancelToken,
}

impl PluginContext {
    fn new(transport: Arc<dyn HostTransport>, cancel_token: CancelToken) -> Self {
        Self {
            transport,
            cancel_token,
        }
    }

    /// 返回当前请求的协作式取消令牌。
    pub fn cancel_token(&self) -> &CancelToken {
        &self.cancel_token
    }

    /// 查询当前请求是否已收到取消信号。
    pub fn is_cancelled(&self) -> bool {
        self.cancel_token.is_cancelled()
    }

    /// 返回握手建立的会话标识。
    pub fn session_id(&self) -> Option<String> {
        self.transport.snapshot_negotiated().session_id
    }

    /// 返回协商后的插件协议版本。
    pub fn negotiated_protocol(&self) -> Option<ProtocolVersion> {
        self.transport.snapshot_negotiated().protocol
    }

    /// 返回协商后的 UI Schema 版本。
    pub fn negotiated_ui_schema(&self) -> Option<ProtocolVersion> {
        self.transport.snapshot_negotiated().ui_schema
    }

    /// 返回握手交集后生效的能力列表。
    pub fn negotiated_capabilities(&self) -> Vec<String> {
        self.transport.snapshot_negotiated().capabilities
    }

    /// 判断当前会话是否已协商支持指定能力。
    pub fn has_capability(&self, capability: &str) -> bool {
        self.transport
            .snapshot_negotiated()
            .capabilities
            .iter()
            .any(|item| item == capability)
    }

    /// 以默认超时向宿主发起 `service.invoke` 反向调用。
    pub fn invoke_service(
        &self,
        service: impl Into<String>,
        requires: impl Into<String>,
        input: Value,
    ) -> Result<Value, RpcError> {
        let params = ServiceInvokeParams {
            service: service.into(),
            requires: requires.into(),
            input,
            timeout_ms: None,
            call_chain: Vec::new(),
        };
        self.invoke_service_with_options(params, self.transport.default_timeout())
    }

    /// 携带完整调用参数与指定超时向宿主发起 `service.invoke`。
    pub fn invoke_service_with_options(
        &self,
        params: ServiceInvokeParams,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let encoded = serde_json::to_value(params)
            .map_err(|err| RpcError::invalid_params(err.to_string(), Some("params".to_owned())))?;
        self.transport
            .call_host(METHOD_SERVICE_INVOKE, encoded, timeout)
    }

    /// 向宿主订阅事件主题并返回订阅标识。
    pub fn subscribe_event(&self, topic: impl Into<String>) -> Result<String, RpcError> {
        let encoded = serde_json::to_value(EventSubscribeParams {
            topic: topic.into(),
        })
        .map_err(|err| RpcError::invalid_params(err.to_string(), Some("topic".to_owned())))?;
        let raw = self.transport.call_host(
            METHOD_EVENT_SUBSCRIBE,
            encoded,
            self.transport.default_timeout(),
        )?;
        let parsed: EventSubscribeResult = serde_json::from_value(raw)
            .map_err(|err| RpcError::internal(format!("无效的订阅回包：{err}")))?;
        Ok(parsed.subscription_id)
    }

    /// 向宿主发布主题事件。
    pub fn publish_event(
        &self,
        topic: impl Into<String>,
        payload: Value,
    ) -> Result<EventPublishResult, RpcError> {
        let encoded = serde_json::to_value(EventPublishParams {
            topic: topic.into(),
            payload,
        })
        .map_err(|err| RpcError::invalid_params(err.to_string(), Some("payload".to_owned())))?;
        let raw = self.transport.call_host(
            METHOD_EVENT_PUBLISH,
            encoded,
            self.transport.default_timeout(),
        )?;
        serde_json::from_value(raw)
            .map_err(|err| RpcError::internal(format!("无效的发布回包：{err}")))
    }

    /// 向宿主发送 `task.progress` 进度通知（无 id，不等待回包）。
    pub fn report_progress(&self, progress: TaskProgressParams) -> Result<(), SdkError> {
        let encoded = serde_json::to_value(progress)
            .map_err(|err| SdkError::Protocol(format!("进度通知序列化失败：{err}")))?;
        self.transport.notify_host(METHOD_TASK_PROGRESS, encoded)
    }

    /// 输出一条脱敏诊断事件到已配置的接收器（绝不写入 `stdout`）。
    pub fn emit_diagnostic(&self, event: DiagnosticEvent) {
        self.transport.record_diag(event);
    }
}

struct WorkerSlotGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for WorkerSlotGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

struct TokenGuard<'a> {
    tokens: &'a Mutex<HashMap<String, CancelToken>>,
    key: String,
}

impl Drop for TokenGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.tokens.lock() {
            map.remove(&self.key);
        }
    }
}

/// 在给定的字节读写流上运行完整的插件协议会话，直至收到 `plugin.shutdown`、EOF 或致命帧错误。
///
/// 读循环永不直接执行插件业务回调，因此所有并发请求均可安全地发起反向 `service.invoke` 并乱序完成。
/// 函数返回前会取消在途令牌、唤醒等待中的反向调用并等待所有已派发工作线程退出。
pub fn run_session<R, W, H>(
    mut reader: R,
    writer: W,
    handler: Arc<H>,
    config: SessionConfig,
) -> Result<SessionReport, SdkError>
where
    R: Read,
    W: Write + Send + 'static,
    H: PluginHandler,
{
    let max_frame_bytes = config.max_frame_bytes.max(1);
    let max_workers = config.max_concurrent_requests.max(1);
    let max_outbound = config.max_outbound_in_flight.max(1);
    let meta = handler.metadata();

    let shared = Arc::new(SessionShared {
        writer: Mutex::new(writer),
        max_frame_bytes,
        default_call_timeout: config.default_call_timeout,
        diagnostic_sink: config.diagnostic_sink,
        negotiated: Mutex::new(NegotiatedState::default()),
        lifecycle: Mutex::new(LifecycleState::Uninitialized),
        outbound: Mutex::new(OutboundState {
            ids: IdGenerator::new(Direction::Plugin),
            in_flight: InFlightTable::new("uninitialized", Direction::Plugin, max_outbound),
            closed: false,
        }),
        active_tokens: Mutex::new(HashMap::new()),
        seen_host_ids: Mutex::new(HashSet::new()),
        active_workers: AtomicUsize::new(0),
        closing: AtomicBool::new(false),
    });

    let mut decoder = FrameDecoder::with_max_frame_bytes(max_frame_bytes);
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut shutdown_requested = false;
    let mut fatal_err: Option<SdkError> = None;

    'read: loop {
        // 及时回收已结束的工作线程句柄，避免长会话积累。
        reap_finished_workers(&mut workers);

        let read_len = match reader.read(&mut chunk) {
            Ok(0) => {
                if decoder.has_buffered_data() {
                    fatal_err = Some(SdkError::Codec(CodecError::InvalidMessage(
                        "流结束时存在未完成的协议帧".to_owned(),
                    )));
                }
                break 'read;
            }
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                fatal_err = Some(SdkError::Io(err));
                break 'read;
            }
        };

        let lines = match decoder.push(&chunk[..read_len]) {
            Ok(lines) => lines,
            Err(err @ CodecError::FrameTooLarge { .. }) => {
                let _ = shared.send(&Message::Response(Response::err_null(
                    RpcError::invalid_request(err.to_string()),
                )));
                shared.record_diag(DiagnosticEvent::new(
                    DiagnosticLevel::Error,
                    "rpc.frame",
                    Some(-32600),
                    None,
                    err.to_string(),
                ));
                fatal_err = Some(SdkError::Codec(err));
                break 'read;
            }
            Err(CodecError::EmptyFrame) => {
                let _ = shared.send(&Message::Response(Response::err_null(
                    RpcError::invalid_request("空协议帧"),
                )));
                continue;
            }
            Err(err) => {
                fatal_err = Some(SdkError::Codec(err));
                break 'read;
            }
        };

        for line in lines {
            match decode_line_classified(&line) {
                IncomingFrameClass::Message(Message::Response(resp)) => {
                    handle_incoming_response(&shared, resp);
                }
                IncomingFrameClass::Message(Message::Notification(note)) => {
                    handle_incoming_notification(
                        &shared,
                        &handler,
                        &mut workers,
                        max_workers,
                        note,
                    );
                }
                IncomingFrameClass::Message(Message::Request(req)) => {
                    let should_stop = handle_incoming_request(
                        &shared,
                        &handler,
                        &meta,
                        &mut workers,
                        max_workers,
                        req,
                    );
                    if should_stop {
                        shutdown_requested = true;
                        break 'read;
                    }
                }
                IncomingFrameClass::MalformedRequest { id, error } => {
                    shared.record_diag(DiagnosticEvent::new(
                        DiagnosticLevel::Warn,
                        "rpc.decode",
                        Some(error.code),
                        id.as_request_id().map(|rid| rid.as_str().to_owned()),
                        error.message.clone(),
                    ));
                    let _ = shared.send(&Message::Response(Response {
                        id,
                        outcome: nexora_protocol::ResponseOutcome::Error(error),
                    }));
                }
                IncomingFrameClass::MalformedResponse { reason } => {
                    // 损坏的响应只能计数与记诊断，严禁回包防止触发响应循环。
                    if let Ok(mut out) = shared.outbound.lock() {
                        out.in_flight.record_malformed_response();
                    }
                    shared.record_diag(DiagnosticEvent::new(
                        DiagnosticLevel::Warn,
                        "rpc.response",
                        None,
                        None,
                        reason,
                    ));
                }
            }
        }
    }

    shared.closing.store(true, Ordering::Release);
    shared.set_lifecycle(LifecycleState::ShuttingDown);
    shared.cancel_all_active();
    shared.fail_all_outbound("会话已结束");

    for handle in workers {
        let _ = handle.join();
    }

    if let Some(err) = fatal_err {
        return Err(err);
    }

    let negotiated = shared.snapshot_negotiated();
    let metrics = shared.snapshot_metrics();
    Ok(SessionReport {
        session_id: negotiated.session_id,
        negotiated_protocol: negotiated.protocol,
        negotiated_ui_schema: negotiated.ui_schema,
        metrics,
        shutdown_requested,
    })
}

fn reap_finished_workers(workers: &mut Vec<JoinHandle<()>>) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i].is_finished() {
            let handle = workers.swap_remove(i);
            let _ = handle.join();
        } else {
            i += 1;
        }
    }
}

fn handle_incoming_response<W: Write + Send + 'static>(
    shared: &Arc<SessionShared<W>>,
    response: Response,
) {
    let Some(id) = response.id.as_request_id().cloned() else {
        if let Ok(mut out) = shared.outbound.lock() {
            out.in_flight.record_malformed_response();
        }
        shared.record_diag(DiagnosticEvent::new(
            DiagnosticLevel::Warn,
            "rpc.response",
            None,
            None,
            "收到 null id 的响应消息，已忽略",
        ));
        return;
    };

    let waiter = shared
        .outbound
        .lock()
        .ok()
        .and_then(|mut out| out.in_flight.complete(&id));
    if let Some(tx) = waiter {
        let _ = tx.send(response.into_result());
    } else {
        shared.record_diag(DiagnosticEvent::new(
            DiagnosticLevel::Info,
            "rpc.response",
            None,
            Some(id.as_str().to_owned()),
            "丢弃迟到或重复的响应",
        ));
    }
}

fn handle_incoming_notification<W, H>(
    shared: &Arc<SessionShared<W>>,
    handler: &Arc<H>,
    workers: &mut Vec<JoinHandle<()>>,
    max_workers: usize,
    note: Notification,
) where
    W: Write + Send + 'static,
    H: PluginHandler,
{
    if note.method != METHOD_EVENT_DELIVER {
        if let Ok(mut out) = shared.outbound.lock() {
            out.in_flight.record_unknown_notification();
        }
        shared.record_diag(DiagnosticEvent::new(
            DiagnosticLevel::Info,
            "rpc.notification",
            None,
            None,
            format!("忽略未知通知：{}", note.method),
        ));
        return;
    }

    let params: EventDeliverParams = match serde_json::from_value(note.params) {
        Ok(p) => p,
        Err(err) => {
            shared.record_diag(DiagnosticEvent::new(
                DiagnosticLevel::Warn,
                "rpc.notification",
                Some(-32602),
                None,
                format!("event.deliver 参数无效：{err}"),
            ));
            return;
        }
    };

    if !try_acquire_worker_slot(&shared.active_workers, max_workers) {
        shared.record_diag(DiagnosticEvent::new(
            DiagnosticLevel::Warn,
            "rpc.notification",
            Some(-32008),
            None,
            "工作线程已满，丢弃 event.deliver 通知",
        ));
        return;
    }

    let shared_clone = Arc::clone(shared);
    let handler_clone = Arc::clone(handler);
    let handle = thread::spawn(move || {
        let _slot = WorkerSlotGuard {
            counter: &shared_clone.active_workers,
        };
        let transport: Arc<dyn HostTransport> = Arc::clone(&shared_clone) as Arc<dyn HostTransport>;
        let ctx = PluginContext::new(transport, CancelToken::new());
        handler_clone.on_event(&ctx, params);
    });
    workers.push(handle);
}

fn handle_incoming_request<W, H>(
    shared: &Arc<SessionShared<W>>,
    handler: &Arc<H>,
    meta: &PluginMetadata,
    workers: &mut Vec<JoinHandle<()>>,
    max_workers: usize,
    req: Request,
) -> bool
where
    W: Write + Send + 'static,
    H: PluginHandler,
{
    // 宿主发起的请求必须使用 h-<正整数> 前缀且会话内不重复。
    if req.id.direction() != Some(Direction::Host) {
        send_error(
            shared,
            req.id,
            RpcError::invalid_request("宿主请求 id 必须使用 h-<正整数> 前缀"),
        );
        return false;
    }
    let inserted = shared
        .seen_host_ids
        .lock()
        .map(|mut set| set.insert(req.id.as_str().to_owned()))
        .unwrap_or(false);
    if !inserted {
        send_error(
            shared,
            req.id,
            RpcError::invalid_request("重复的宿主请求 id"),
        );
        return false;
    }

    if req.method == METHOD_PLUGIN_SHUTDOWN {
        shared.closing.store(true, Ordering::Release);
        shared.set_lifecycle(LifecycleState::ShuttingDown);
        shared.cancel_all_active();
        send_ok(shared, req.id, EmptyObject {});
        return true;
    }

    if req.method == METHOD_TASK_CANCEL {
        let params: TaskCancelParams = match parse_params(req.params) {
            Ok(p) => p,
            Err(err) => {
                send_error(shared, req.id, err);
                return false;
            }
        };
        let accepted = shared
            .active_tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(&params.task_id).cloned())
            .map(|token| {
                token.cancel();
                true
            })
            .unwrap_or(false);
        send_ok(shared, req.id, TaskCancelResult { accepted });
        return false;
    }

    let state = shared.lifecycle();
    match req.method.as_str() {
        METHOD_PLUGIN_INITIALIZE => {
            if state != LifecycleState::Uninitialized {
                send_error(
                    shared,
                    req.id,
                    RpcError::invalid_request("plugin.initialize 只能在未初始化状态调用一次"),
                );
                return false;
            }
            handle_initialize(shared, meta, req.id, req.params);
            false
        }
        METHOD_PLUGIN_CAPABILITIES => {
            if state == LifecycleState::Uninitialized {
                send_error(
                    shared,
                    req.id,
                    RpcError::invalid_request("尚未完成 plugin.initialize 握手"),
                );
                return false;
            }
            let negotiated = shared.snapshot_negotiated();
            send_ok(
                shared,
                req.id,
                CapabilitiesResult {
                    capabilities: negotiated.capabilities,
                    services: meta.services.clone(),
                },
            );
            false
        }
        METHOD_PLUGIN_ACTIVATE => {
            if state != LifecycleState::Initialized && state != LifecycleState::Deactivated {
                send_error(
                    shared,
                    req.id,
                    RpcError::invalid_request("当前状态不允许调用 plugin.activate"),
                );
                return false;
            }
            let params: ActivateParams = match parse_params(req.params) {
                Ok(p) => p,
                Err(err) => {
                    send_error(shared, req.id, err);
                    return false;
                }
            };
            spawn_request_worker(
                shared,
                handler,
                workers,
                max_workers,
                req.id,
                move |h, ctx, s| match h.activate(ctx, params) {
                    Ok(()) => {
                        s.set_lifecycle(LifecycleState::Active);
                        Ok(json!({}))
                    }
                    Err(err) => Err(err),
                },
            );
            false
        }
        METHOD_PLUGIN_DEACTIVATE => {
            if state != LifecycleState::Active {
                send_error(
                    shared,
                    req.id,
                    RpcError::invalid_request("当前状态不允许调用 plugin.deactivate"),
                );
                return false;
            }
            let params: DeactivateParams = match parse_params(req.params) {
                Ok(p) => p,
                Err(err) => {
                    send_error(shared, req.id, err);
                    return false;
                }
            };
            spawn_request_worker(
                shared,
                handler,
                workers,
                max_workers,
                req.id,
                move |h, ctx, s| {
                    let res = h.deactivate(ctx, params);
                    s.set_lifecycle(LifecycleState::Deactivated);
                    res.map(|()| json!({}))
                },
            );
            false
        }
        METHOD_VIEW_RENDER => {
            if !ensure_active(shared, state, &req.id) {
                return false;
            }
            let params: ViewRenderParams = match parse_params(req.params) {
                Ok(p) => p,
                Err(err) => {
                    send_error(shared, req.id, err);
                    return false;
                }
            };
            spawn_request_worker(
                shared,
                handler,
                workers,
                max_workers,
                req.id,
                move |h, ctx, _| h.render_view(ctx, params),
            );
            false
        }
        METHOD_VIEW_EVENT => {
            if !ensure_active(shared, state, &req.id) {
                return false;
            }
            let params: ViewEventParams = match parse_params(req.params) {
                Ok(p) => p,
                Err(err) => {
                    send_error(shared, req.id, err);
                    return false;
                }
            };
            spawn_request_worker(
                shared,
                handler,
                workers,
                max_workers,
                req.id,
                move |h, ctx, _| h.handle_view_event(ctx, params),
            );
            false
        }
        METHOD_COMMAND_EXECUTE => {
            if !ensure_active(shared, state, &req.id) {
                return false;
            }
            let params: CommandExecuteParams = match parse_params(req.params) {
                Ok(p) => p,
                Err(err) => {
                    send_error(shared, req.id, err);
                    return false;
                }
            };
            spawn_request_worker(
                shared,
                handler,
                workers,
                max_workers,
                req.id,
                move |h, ctx, _| h.execute_command(ctx, params),
            );
            false
        }
        METHOD_SERVICE_INVOKE => {
            if !ensure_active(shared, state, &req.id) {
                return false;
            }
            let params: ServiceInvokeParams = match parse_params(req.params) {
                Ok(p) => p,
                Err(err) => {
                    send_error(shared, req.id, err);
                    return false;
                }
            };
            spawn_request_worker(
                shared,
                handler,
                workers,
                max_workers,
                req.id,
                move |h, ctx, _| h.invoke_service(ctx, params),
            );
            false
        }
        other => {
            send_error(shared, req.id, RpcError::method_not_found(other));
            false
        }
    }
}

fn ensure_active<W: Write + Send + 'static>(
    shared: &Arc<SessionShared<W>>,
    state: LifecycleState,
    id: &RequestId,
) -> bool {
    if state == LifecycleState::Active {
        return true;
    }
    send_error(
        shared,
        id.clone(),
        RpcError::invalid_request("插件尚未激活或已停用"),
    );
    false
}

fn handle_initialize<W: Write + Send + 'static>(
    shared: &Arc<SessionShared<W>>,
    meta: &PluginMetadata,
    id: RequestId,
    raw_params: Value,
) {
    let params: InitializeParams = match parse_params(raw_params) {
        Ok(p) => p,
        Err(err) => {
            send_error(shared, id, err);
            return;
        }
    };
    if params.session.trim().is_empty() {
        send_error(
            shared,
            id,
            RpcError::invalid_params("session 不能为空", Some("session".to_owned())),
        );
        return;
    }
    let Some(protocol) = ProtocolVersion::negotiate(params.protocol, meta.protocol) else {
        send_error(
            shared,
            id,
            RpcError::version_incompatible(
                format!(
                    "宿主协议 {} 与插件协议 {} 主版本不兼容",
                    params.protocol, meta.protocol
                ),
                Some("protocol".to_owned()),
            ),
        );
        return;
    };
    let Some(ui_schema) = ProtocolVersion::negotiate(params.ui_schema, meta.ui_schema) else {
        send_error(
            shared,
            id,
            RpcError::version_incompatible(
                format!(
                    "宿主 UI Schema {} 与插件 {} 主版本不兼容",
                    params.ui_schema, meta.ui_schema
                ),
                Some("ui_schema".to_owned()),
            ),
        );
        return;
    };

    // 协商能力不得超出宿主授权与插件声明的交集。
    let allowed: HashSet<&str> = params.capabilities.iter().map(String::as_str).collect();
    let capabilities: Vec<String> = meta
        .capabilities
        .iter()
        .filter(|cap| allowed.contains(cap.as_str()))
        .cloned()
        .collect();

    if let Ok(mut neg) = shared.negotiated.lock() {
        *neg = NegotiatedState {
            session_id: Some(params.session.clone()),
            protocol: Some(protocol),
            ui_schema: Some(ui_schema),
            capabilities: capabilities.clone(),
        };
    }
    shared.set_lifecycle(LifecycleState::Initialized);

    send_ok(
        shared,
        id,
        InitializeResult {
            plugin_id: meta.plugin_id.clone(),
            protocol,
            ui_schema,
            capabilities,
        },
    );
}

fn spawn_request_worker<W, H, F>(
    shared: &Arc<SessionShared<W>>,
    handler: &Arc<H>,
    workers: &mut Vec<JoinHandle<()>>,
    max_workers: usize,
    id: RequestId,
    work: F,
) where
    W: Write + Send + 'static,
    H: PluginHandler,
    F: FnOnce(&H, &PluginContext, &SessionShared<W>) -> Result<Value, RpcError> + Send + 'static,
{
    if !try_acquire_worker_slot(&shared.active_workers, max_workers) {
        send_error(shared, id, RpcError::queue_full("并发请求数已达上限"));
        return;
    }

    let token = CancelToken::new();
    let key = id.as_str().to_owned();
    if let Ok(mut tokens) = shared.active_tokens.lock() {
        tokens.insert(key.clone(), token.clone());
    }

    let shared_clone = Arc::clone(shared);
    let handler_clone = Arc::clone(handler);
    let handle = thread::spawn(move || {
        let _slot = WorkerSlotGuard {
            counter: &shared_clone.active_workers,
        };
        let _token_guard = TokenGuard {
            tokens: &shared_clone.active_tokens,
            key,
        };
        let transport: Arc<dyn HostTransport> = Arc::clone(&shared_clone) as Arc<dyn HostTransport>;
        let ctx = PluginContext::new(transport, token);
        match work(handler_clone.as_ref(), &ctx, shared_clone.as_ref()) {
            Ok(result) => {
                let _ = shared_clone.send(&Message::Response(Response::ok(id, result)));
            }
            Err(err) => {
                let _ =
                    shared_clone.send(&Message::Response(Response::err(ResponseId::Id(id), err)));
            }
        }
    });
    workers.push(handle);
}

fn try_acquire_worker_slot(counter: &AtomicUsize, limit: usize) -> bool {
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current >= limit {
            return false;
        }
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
}

fn parse_params<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value)
        .map_err(|err| RpcError::invalid_params(err.to_string(), Some("params".to_owned())))
}

fn send_ok<W: Write + Send + 'static, T: Serialize>(
    shared: &Arc<SessionShared<W>>,
    id: RequestId,
    payload: T,
) {
    match serde_json::to_value(payload) {
        Ok(val) => {
            let _ = shared.send(&Message::Response(Response::ok(id, val)));
        }
        Err(err) => {
            send_error(shared, id, RpcError::internal(err.to_string()));
        }
    }
}

fn send_error<W: Write + Send + 'static>(
    shared: &Arc<SessionShared<W>>,
    id: RequestId,
    error: RpcError,
) {
    let _ = shared.send(&Message::Response(Response::err(ResponseId::Id(id), error)));
}
