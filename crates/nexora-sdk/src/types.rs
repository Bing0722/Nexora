//! 插件 SDK 公共类型、诊断接口、取消令牌与处理器契约。

use crate::session::PluginContext;
use nexora_protocol::{
    ActivateParams, CodecError, CommandExecuteParams, DeactivateParams, EventDeliverParams,
    ProtocolVersion, RpcError, ServiceDescriptor, ServiceInvokeParams, SessionMetrics,
    ViewEventParams, ViewRenderParams,
};
use serde::Serialize;
use serde_json::Value;
use std::fmt;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// SDK 会话运行期间的错误类型。
#[derive(Debug)]
pub enum SdkError {
    /// 帧切分或编解码错误（如无换行超长帧）。
    Codec(CodecError),
    /// 底层读写通道 IO 错误。
    Io(std::io::Error),
    /// 协议状态机或会话配置错误。
    Protocol(String),
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(err) => write!(f, "{err}"),
            Self::Io(err) => write!(f, "会话 IO 错误：{err}"),
            Self::Protocol(reason) => write!(f, "协议错误：{reason}"),
        }
    }
}

impl std::error::Error for SdkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Codec(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Protocol(_) => None,
        }
    }
}

impl From<CodecError> for SdkError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl From<std::io::Error> for SdkError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// 结构化诊断级别。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticLevel {
    /// 常规生命周期与调试信息。
    Info,
    /// 可恢复异常或降级提醒。
    Warn,
    /// 会话或业务错误。
    Error,
}

/// 脱敏的结构化诊断事件（严禁写入 `stdout`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiagnosticEvent {
    /// 诊断级别。
    pub level: DiagnosticLevel,
    /// 阶段标识（如 `"sdk.initialize"`、`"rpc.decode"`）。
    pub stage: String,
    /// 关联协议错误码（如有）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// 脱敏关联标识（如请求 ID 或会话 ID）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// 脱敏简短说明。
    pub message: String,
}

impl DiagnosticEvent {
    /// 构造一条诊断事件。
    pub fn new(
        level: DiagnosticLevel,
        stage: impl Into<String>,
        code: Option<i32>,
        correlation_id: Option<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            level,
            stage: stage.into(),
            code,
            correlation_id,
            message: message.into(),
        }
    }
}

/// 诊断输出接收器，必须线程安全且绝不污染协议 `stdout`。
pub trait DiagnosticSink: Send + Sync + 'static {
    /// 记录一条脱敏诊断事件。
    fn record(&self, event: DiagnosticEvent);
}

/// 丢弃所有诊断事件的空实现（默认用于无窗口测试）。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopDiagnosticSink;

impl DiagnosticSink for NoopDiagnosticSink {
    fn record(&self, _event: DiagnosticEvent) {}
}

/// 将脱敏诊断以单行 JSON 写入进程 `stderr` 的默认接收器。
#[derive(Clone, Copy, Debug, Default)]
pub struct StderrDiagnosticSink;

impl DiagnosticSink for StderrDiagnosticSink {
    fn record(&self, event: DiagnosticEvent) {
        if let Ok(mut line) = serde_json::to_vec(&event) {
            line.push(b'\n');
            let stderr = std::io::stderr();
            let mut handle = stderr.lock();
            let _ = handle.write_all(&line);
            let _ = handle.flush();
        }
    }
}

/// 插件静态元数据与能力声明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginMetadata {
    /// 稳定反向域名标识（如 `"nexora.package-manager"`）。
    pub plugin_id: String,
    /// 插件支持的协议版本。
    pub protocol: ProtocolVersion,
    /// 插件支持的 UI Schema 版本。
    pub ui_schema: ProtocolVersion,
    /// 插件声明支持的能力标识列表。
    pub capabilities: Vec<String>,
    /// 插件对外提供的服务描述列表。
    pub services: Vec<ServiceDescriptor>,
}

/// 可跨线程共享的协作式取消令牌。
///
/// 取消受理仅置位标记，具体处理器应定期检查 [`Self::is_cancelled`] 并尽快返回 `-32006`。
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    /// 创建未取消的新令牌。
    pub fn new() -> Self {
        Self::default()
    }

    /// 触发取消信号（幂等）。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// 查询是否已收到取消信号。
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// 会话运行配置。
#[derive(Clone)]
pub struct SessionConfig {
    /// 单帧字节上限（默认 1 MiB）。
    pub max_frame_bytes: usize,
    /// 最大并发入站业务工作线程数。
    pub max_concurrent_requests: usize,
    /// 插件向宿主发起的最大同时在途反向请求数。
    pub max_outbound_in_flight: usize,
    /// 反向调用宿主的默认超时时长。
    pub default_call_timeout: Duration,
    /// 诊断输出接收器。
    pub diagnostic_sink: Arc<dyn DiagnosticSink>,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            max_frame_bytes: nexora_protocol::MAX_FRAME_BYTES,
            max_concurrent_requests: 16,
            max_outbound_in_flight: 64,
            default_call_timeout: Duration::from_secs(10),
            diagnostic_sink: Arc::new(NoopDiagnosticSink),
        }
    }
}

/// 会话结束时返回的摘要报告。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionReport {
    /// 握手建立的宿主会话标识（未完成握手时为 `None`）。
    pub session_id: Option<String>,
    /// 协商生效的插件协议版本。
    pub negotiated_protocol: Option<ProtocolVersion>,
    /// 协商生效的 UI Schema 版本。
    pub negotiated_ui_schema: Option<ProtocolVersion>,
    /// 异常消息计数快照。
    pub metrics: SessionMetrics,
    /// 是否通过 `plugin.shutdown` 正常发起结束。
    pub shutdown_requested: bool,
}

/// 插件业务处理器契约。
///
/// 实现必须为 `Send + Sync + 'static`，因为多个请求可能在有界工作线程中并发执行，
/// 且 `on_event` 与业务方法共享同一实例引用。
pub trait PluginHandler: Send + Sync + 'static {
    /// 返回插件静态元数据与能力声明。
    fn metadata(&self) -> PluginMetadata;

    /// 插件激活钩子（默认无操作）。
    fn activate(&self, _ctx: &PluginContext, _params: ActivateParams) -> Result<(), RpcError> {
        Ok(())
    }

    /// 插件停用钩子（默认无操作）。
    fn deactivate(&self, _ctx: &PluginContext, _params: DeactivateParams) -> Result<(), RpcError> {
        Ok(())
    }

    /// 返回声明式视图描述（默认返回 `-32601 Method not found`）。
    fn render_view(
        &self,
        _ctx: &PluginContext,
        _params: ViewRenderParams,
    ) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(
            nexora_protocol::METHOD_VIEW_RENDER,
        ))
    }

    /// 处理视图交互事件（默认返回 `-32601 Method not found`）。
    fn handle_view_event(
        &self,
        _ctx: &PluginContext,
        _params: ViewEventParams,
    ) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(
            nexora_protocol::METHOD_VIEW_EVENT,
        ))
    }

    /// 执行插件命令（默认返回 `-32601 Method not found`）。
    fn execute_command(
        &self,
        _ctx: &PluginContext,
        _params: CommandExecuteParams,
    ) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(
            nexora_protocol::METHOD_COMMAND_EXECUTE,
        ))
    }

    /// 提供服务调用（默认返回 `-32001 Service unavailable`）。
    fn invoke_service(
        &self,
        _ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        Err(RpcError::service_unavailable(params.service))
    }

    /// 接收宿主投递的主题事件通知（默认无操作）。
    fn on_event(&self, _ctx: &PluginContext, _params: EventDeliverParams) {}
}
