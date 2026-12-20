//! Nexora 最小无窗口插件 SDK。
//!
//! 本 crate 仅依赖 [`nexora_protocol`] 与标准库，不链接宿主、UI 或异步运行时，
//! 为插件作者提供协议握手、生命周期状态机、有界并发分发、反向服务调用、
//! 协作式取消与脱敏诊断接口。

mod session;
mod types;

pub use nexora_protocol;
pub use nexora_ui_schema;
pub use session::{PluginContext, run_session};
pub use types::{
    CancelToken, DiagnosticEvent, DiagnosticLevel, DiagnosticSink, NoopDiagnosticSink,
    PluginHandler, PluginMetadata, SdkError, SessionConfig, SessionReport, StderrDiagnosticSink,
};
