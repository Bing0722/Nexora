//! 面向宿主的轻量级进程会话客户端。
//!
//! 封装握手、身份校验、激活、视图渲染、带反向调用的服务调用与失败自动回收。

use nexora_protocol::{
    ActivateParams, DeactivateParams, Direction, EmptyObject, IdGenerator, InFlightTable,
    IncomingFrameClass, InitializeParams, InitializeResult, METHOD_PLUGIN_ACTIVATE,
    METHOD_PLUGIN_DEACTIVATE, METHOD_PLUGIN_INITIALIZE, METHOD_PLUGIN_SHUTDOWN,
    METHOD_SERVICE_INVOKE, METHOD_VIEW_RENDER, Message, PROTOCOL_VERSION, ProtocolVersion, Request,
    RequestId, Response, ResponseId, RpcError, ServiceInvokeParams, SessionMetrics,
    UI_SCHEMA_VERSION, ViewRenderParams,
};
use nexora_runtime::{ProcessExitInfo, RuntimeError, RuntimeEvent, RuntimeSession};
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

/// 封装单个 [`RuntimeSession`] 的宿主侧调用客户端。
///
/// 在超时、协议故障或身份不匹配时自动强制终止并回收子进程。
pub struct ProcessHostClient {
    session: Box<dyn RuntimeSession>,
    ids: IdGenerator,
    in_flight: InFlightTable<()>,
    negotiated_protocol: Option<ProtocolVersion>,
    negotiated_ui_schema: Option<ProtocolVersion>,
    negotiated_capabilities: Vec<String>,
    last_exit: Option<ProcessExitInfo>,
}

impl ProcessHostClient {
    /// 以已启动的运行时会话创建客户端。
    pub fn new(session: Box<dyn RuntimeSession>) -> Self {
        let session_id = session.session_id().to_owned();
        Self {
            session,
            ids: IdGenerator::new(Direction::Host),
            in_flight: InFlightTable::new(session_id, Direction::Host, 16),
            negotiated_protocol: None,
            negotiated_ui_schema: None,
            negotiated_capabilities: Vec::new(),
            last_exit: None,
        }
    }

    /// 返回当前会话标识。
    pub fn session_id(&self) -> &str {
        self.session.session_id()
    }

    /// 返回期望的插件标识。
    pub fn plugin_id(&self) -> &str {
        self.session.plugin_id()
    }

    /// 返回子进程 PID（如有）。
    pub fn process_id(&self) -> Option<u32> {
        self.session.process_id()
    }

    /// 返回异常消息计数快照。
    pub fn metrics(&self) -> SessionMetrics {
        self.in_flight.metrics()
    }

    /// 返回最近一次记录的进程退出与回收信息。
    pub fn last_exit(&self) -> Option<&ProcessExitInfo> {
        self.last_exit.as_ref()
    }

    /// 返回协商生效的插件协议版本。
    pub fn negotiated_protocol(&self) -> Option<ProtocolVersion> {
        self.negotiated_protocol
    }

    /// 返回协商生效的能力集合。
    pub fn negotiated_capabilities(&self) -> &[String] {
        &self.negotiated_capabilities
    }

    /// 执行 `plugin.initialize` 握手并核对插件身份与协议版本。
    ///
    /// 若身份不匹配、版本不兼容、超时或发生协议故障，立即强制回收子进程。
    pub async fn initialize(
        &mut self,
        capabilities: Vec<String>,
        timeout: Duration,
    ) -> Result<InitializeResult, RuntimeError> {
        let params = serde_json::to_value(InitializeParams {
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            session: self.session.session_id().to_owned(),
            capabilities,
        })
        .map_err(|err| RuntimeError::SendFailed(err.to_string()))?;

        let raw = self
            .request_with_deadline(
                METHOD_PLUGIN_INITIALIZE,
                params,
                timeout,
                "plugin.initialize",
                |req| {
                    Err(RpcError::invalid_request(format!(
                        "握手阶段拒绝反向调用：{}",
                        req.method
                    )))
                },
            )
            .await?;

        let result: InitializeResult = match serde_json::from_value(raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.reclaim_now().await;
                return Err(RuntimeError::ProtocolViolation(format!(
                    "握手响应结构无效：{err}"
                )));
            }
        };

        if result.plugin_id != self.session.plugin_id() {
            let expected = self.session.plugin_id().to_owned();
            let actual = result.plugin_id;
            self.reclaim_now().await;
            return Err(RuntimeError::IdentityMismatch { expected, actual });
        }
        if ProtocolVersion::negotiate(PROTOCOL_VERSION, result.protocol).is_none() {
            self.reclaim_now().await;
            return Err(RuntimeError::VersionIncompatible(format!(
                "协议版本 {} 不兼容宿主 {}",
                result.protocol, PROTOCOL_VERSION
            )));
        }
        if ProtocolVersion::negotiate(UI_SCHEMA_VERSION, result.ui_schema).is_none() {
            self.reclaim_now().await;
            return Err(RuntimeError::VersionIncompatible(format!(
                "UI Schema 版本 {} 不兼容宿主 {}",
                result.ui_schema, UI_SCHEMA_VERSION
            )));
        }

        self.negotiated_protocol = Some(result.protocol);
        self.negotiated_ui_schema = Some(result.ui_schema);
        self.negotiated_capabilities = result.capabilities.clone();
        Ok(result)
    }

    /// 激活插件业务。
    pub async fn activate(
        &mut self,
        reason: impl Into<String>,
        timeout: Duration,
    ) -> Result<(), RuntimeError> {
        let params = serde_json::to_value(ActivateParams {
            reason: reason.into(),
        })
        .map_err(|err| RuntimeError::SendFailed(err.to_string()))?;
        let _ = self
            .request_with_deadline(
                METHOD_PLUGIN_ACTIVATE,
                params,
                timeout,
                "plugin.activate",
                |req| Err(RpcError::service_unavailable(req.method)),
            )
            .await?;
        Ok(())
    }

    /// 请求插件返回声明式视图 JSON。
    pub async fn render_view(
        &mut self,
        view: impl Into<String>,
        timeout: Duration,
    ) -> Result<Value, RuntimeError> {
        let params = serde_json::to_value(ViewRenderParams {
            view: view.into(),
            generation: None,
        })
        .map_err(|err| RuntimeError::SendFailed(err.to_string()))?;
        self.request_with_deadline(METHOD_VIEW_RENDER, params, timeout, "view.render", |req| {
            Err(RpcError::service_unavailable(req.method))
        })
        .await
    }

    /// 调用插件提供的服务，并在等待期间处理插件发起的反向请求。
    pub async fn invoke_service<F>(
        &mut self,
        params: ServiceInvokeParams,
        timeout: Duration,
        on_reverse: F,
    ) -> Result<Value, RuntimeError>
    where
        F: FnMut(Request) -> Result<Value, RpcError>,
    {
        let encoded = serde_json::to_value(params)
            .map_err(|err| RuntimeError::SendFailed(err.to_string()))?;
        self.request_with_deadline(
            METHOD_SERVICE_INVOKE,
            encoded,
            timeout,
            "service.invoke",
            on_reverse,
        )
        .await
    }

    /// 尽力执行 `plugin.deactivate` 与 `plugin.shutdown` 优雅关停，超时后强制回收子进程。
    pub async fn shutdown(
        &mut self,
        deactivate_timeout: Duration,
        exit_grace: Duration,
    ) -> Result<ProcessExitInfo, RuntimeError> {
        if self.last_exit.is_none() {
            if let Ok(params) = serde_json::to_value(DeactivateParams::default()) {
                let _ = self
                    .request_best_effort(METHOD_PLUGIN_DEACTIVATE, params, deactivate_timeout)
                    .await;
            }
            if self.last_exit.is_none()
                && let Ok(params) = serde_json::to_value(EmptyObject {})
            {
                let _ = self
                    .request_best_effort(METHOD_PLUGIN_SHUTDOWN, params, deactivate_timeout)
                    .await;
            }
        }
        let info = self.session.terminate(exit_grace).await?;
        self.last_exit = Some(info.clone());
        Ok(info)
    }

    async fn reclaim_now(&mut self) {
        if self.last_exit.is_none()
            && let Ok(info) = self.session.terminate(Duration::ZERO).await
        {
            self.last_exit = Some(info);
        }
    }

    async fn request_best_effort(&mut self, method: &str, params: Value, timeout: Duration) {
        let Some(id) = self.ids.next_id() else {
            return;
        };
        if self.in_flight.insert(id.clone(), ()).is_err() {
            return;
        }
        if self
            .session
            .send(Message::Request(Request {
                id: id.clone(),
                method: method.to_owned(),
                params,
            }))
            .await
            .is_err()
        {
            let _ = self.in_flight.remove(&id);
            return;
        }

        let deadline = Instant::now() + timeout;
        loop {
            let Ok(maybe_evt) = tokio::time::timeout_at(deadline, self.session.recv()).await else {
                let _ = self.in_flight.remove(&id);
                return;
            };
            match maybe_evt {
                Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Response(resp)))) => {
                    if resp.id.as_request_id() == Some(&id) {
                        let _ = self.in_flight.complete(&id);
                        return;
                    }
                    if let Some(other) = resp.id.as_request_id() {
                        let _ = self.in_flight.complete(other);
                    }
                }
                Some(RuntimeEvent::Exited(info)) => {
                    let _ = self.in_flight.remove(&id);
                    self.last_exit = Some(info);
                    return;
                }
                Some(RuntimeEvent::ProtocolFault { .. }) | None => {
                    let _ = self.in_flight.remove(&id);
                    return;
                }
                Some(_) => {}
            }
        }
    }

    async fn request_with_deadline<F>(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        stage: &'static str,
        mut on_reverse: F,
    ) -> Result<Value, RuntimeError>
    where
        F: FnMut(Request) -> Result<Value, RpcError>,
    {
        if let Some(info) = self.last_exit.clone() {
            return Err(RuntimeError::ProcessExited(info));
        }

        let id = self
            .ids
            .next_id()
            .ok_or_else(|| RuntimeError::SendFailed("宿主请求 id 已耗尽".to_owned()))?;
        self.in_flight.insert(id.clone(), ())?;

        if let Err(err) = self
            .session
            .send(Message::Request(Request {
                id: id.clone(),
                method: method.to_owned(),
                params,
            }))
            .await
        {
            let _ = self.in_flight.remove(&id);
            self.reclaim_now().await;
            return Err(err);
        }

        let deadline = Instant::now() + timeout;
        loop {
            let Ok(maybe_evt) = tokio::time::timeout_at(deadline, self.session.recv()).await else {
                let _ = self.in_flight.remove(&id);
                self.reclaim_now().await;
                return Err(RuntimeError::Timeout { stage });
            };

            match maybe_evt {
                Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Response(resp)))) => {
                    if let Some(rid) = resp.id.as_request_id() {
                        if rid == &id {
                            let _ = self.in_flight.complete(&id);
                            return resp.into_result().map_err(RuntimeError::Rpc);
                        }
                        let _ = self.in_flight.complete(rid);
                    } else {
                        self.in_flight.record_malformed_response();
                    }
                }
                Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Request(req)))) => {
                    let reply_id: RequestId = req.id.clone();
                    let reply = match on_reverse(req) {
                        Ok(val) => Response::ok(reply_id, val),
                        Err(err) => Response::err(ResponseId::Id(reply_id), err),
                    };
                    if let Err(err) = self.session.send(Message::Response(reply)).await {
                        let _ = self.in_flight.remove(&id);
                        self.reclaim_now().await;
                        return Err(err);
                    }
                }
                Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Notification(
                    _,
                )))) => {
                    self.in_flight.record_unknown_notification();
                }
                Some(RuntimeEvent::Frame(IncomingFrameClass::MalformedResponse { .. })) => {
                    // 损坏响应只计数，严禁回包触发循环。
                    self.in_flight.record_malformed_response();
                }
                Some(RuntimeEvent::Frame(IncomingFrameClass::MalformedRequest {
                    id: bad_id,
                    error,
                })) => {
                    let _ = self
                        .session
                        .send(Message::Response(Response::err(bad_id, error)))
                        .await;
                }
                Some(RuntimeEvent::ProtocolFault { reason }) => {
                    let _ = self.in_flight.remove(&id);
                    self.reclaim_now().await;
                    return Err(RuntimeError::ProtocolViolation(reason));
                }
                Some(RuntimeEvent::StderrLine(_)) => {}
                Some(RuntimeEvent::Exited(info)) => {
                    let _ = self.in_flight.remove(&id);
                    self.last_exit = Some(info.clone());
                    return Err(RuntimeError::ProcessExited(info));
                }
                None => {
                    let _ = self.in_flight.remove(&id);
                    self.reclaim_now().await;
                    let info = self.last_exit.clone().unwrap_or_default();
                    return Err(RuntimeError::ProcessExited(info));
                }
            }
        }
    }
}
