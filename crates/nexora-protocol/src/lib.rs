//! Nexora 插件通信协议（Nexora Plugin Protocol 1.0）。
//!
//! 本 crate 保持纯数据结构与无 IO 编解码，不依赖 UI、平台接口或异步运行时，
//! 供微内核、宿主、运行时适配器及插件 SDK 共享同一套契约。

mod codec;
mod error;
mod methods;
mod rpc;
mod session;
mod version;

pub use codec::{
    FrameDecoder, MAX_FRAME_BYTES, decode_line, decode_line_classified, encode_frame,
    encode_frame_with_limit,
};
pub use error::{CodecError, ErrorCode, ErrorData, RpcError};
pub use methods::{
    ActivateParams, CallChain, CapabilitiesResult, CommandExecuteParams, DeactivateParams,
    EmptyObject, EventDeliverParams, EventPublishParams, EventPublishResult, EventSubscribeParams,
    EventSubscribeResult, InitializeParams, InitializeResult, METHOD_COMMAND_EXECUTE,
    METHOD_EVENT_DELIVER, METHOD_EVENT_PUBLISH, METHOD_EVENT_SUBSCRIBE, METHOD_PLUGIN_ACTIVATE,
    METHOD_PLUGIN_CAPABILITIES, METHOD_PLUGIN_DEACTIVATE, METHOD_PLUGIN_INITIALIZE,
    METHOD_PLUGIN_SHUTDOWN, METHOD_SERVICE_INVOKE, METHOD_TASK_CANCEL, METHOD_TASK_PROGRESS,
    METHOD_VIEW_EVENT, METHOD_VIEW_RENDER, ServiceDescriptor, ServiceInvokeParams,
    TaskCancelParams, TaskCancelResult, TaskProgressParams, ViewEventParams, ViewRenderParams,
};
pub use rpc::{
    Direction, IdGenerator, IncomingFrameClass, JSONRPC_VERSION, Message, Notification, Request,
    RequestId, Response, ResponseId, ResponseOutcome,
};
pub use session::{InFlightTable, SessionMetrics};
pub use version::{ProtocolVersion, matches_version_req, validate_version_req};

/// 当前实现的插件协议版本（`1.0`）。
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::new(1, 0);

/// 当前支持的界面 Schema 版本（`1.0`）。
pub const UI_SCHEMA_VERSION: ProtocolVersion = ProtocolVersion::new(1, 0);
