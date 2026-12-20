//! JSON-RPC 2.0 标准错误码、Nexora 应用错误码及编解码错误类型。

use serde::{Deserialize, Serialize};
use std::fmt;

/// 标准 JSON-RPC 2.0 与 Nexora 插件协议错误码。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// `-32700`：JSON 解析失败或无效 UTF-8。
    ParseError,
    /// `-32600`：不符合协议子集的无效请求（含批处理、空 id、错方向 id 等）。
    InvalidRequest,
    /// `-32601`：未知方法。
    MethodNotFound,
    /// `-32602`：方法参数非法。
    InvalidParams,
    /// `-32603`：内部错误。
    InternalError,
    /// `-32001`：服务不可用（可降级或提示安装提供者）。
    ServiceUnavailable,
    /// `-32002`：协议、Schema 或服务版本不兼容。
    VersionIncompatible,
    /// `-32003`：权限不足。
    PermissionDenied,
    /// `-32004`：检测到服务调用环。
    CallCycle,
    /// `-32005`：请求超时；写操作禁止盲目自动重试。
    Timeout,
    /// `-32006`：请求已取消；写操作禁止盲目自动重试。
    Cancelled,
    /// `-32007`：会话已断开。
    SessionClosed,
    /// `-32008`：在途请求队列已满。
    QueueFull,
    /// 未知扩展错误码（向前兼容）。
    Custom(i32),
}

impl ErrorCode {
    /// 返回线路上的数值错误码。
    pub const fn code(self) -> i32 {
        match self {
            Self::ParseError => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
            Self::InternalError => -32603,
            Self::ServiceUnavailable => -32001,
            Self::VersionIncompatible => -32002,
            Self::PermissionDenied => -32003,
            Self::CallCycle => -32004,
            Self::Timeout => -32005,
            Self::Cancelled => -32006,
            Self::SessionClosed => -32007,
            Self::QueueFull => -32008,
            Self::Custom(code) => code,
        }
    }

    /// 由数值错误码构造语义枚举。
    pub const fn from_code(code: i32) -> Self {
        match code {
            -32700 => Self::ParseError,
            -32600 => Self::InvalidRequest,
            -32601 => Self::MethodNotFound,
            -32602 => Self::InvalidParams,
            -32603 => Self::InternalError,
            -32001 => Self::ServiceUnavailable,
            -32002 => Self::VersionIncompatible,
            -32003 => Self::PermissionDenied,
            -32004 => Self::CallCycle,
            -32005 => Self::Timeout,
            -32006 => Self::Cancelled,
            -32007 => Self::SessionClosed,
            -32008 => Self::QueueFull,
            other => Self::Custom(other),
        }
    }

    /// 返回标准英文短消息。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::ParseError => "Parse error",
            Self::InvalidRequest => "Invalid Request",
            Self::MethodNotFound => "Method not found",
            Self::InvalidParams => "Invalid params",
            Self::InternalError => "Internal error",
            Self::ServiceUnavailable => "Service unavailable",
            Self::VersionIncompatible => "Version incompatible",
            Self::PermissionDenied => "Permission denied",
            Self::CallCycle => "Call cycle detected",
            Self::Timeout => "Request timed out",
            Self::Cancelled => "Request cancelled",
            Self::SessionClosed => "Session closed",
            Self::QueueFull => "Queue full",
            Self::Custom(_) => "Application error",
        }
    }

    /// 判断该错误是否允许调用方在一般场景下安全重试。
    ///
    /// 超时与取消无法证明副作用未发生，按协议约束返回 `false`；
    /// 协议错误、权限不足、调用环、版本不兼容同样返回 `false`。
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::SessionClosed | Self::QueueFull)
    }
}

/// 脱敏的错误附加数据。
///
/// 禁止写入环境变量、凭据、本机个人路径或堆栈信息。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorData {
    /// 关联服务标识（如 `"runtime.node.list"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// 出错字段名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// 脱敏关联标识（如操作 ID 或会话 ID）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// 脱敏的简短补充说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// JSON-RPC 2.0 错误对象。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    /// 数值错误码。
    pub code: i32,
    /// 简短错误说明。
    pub message: String,
    /// 可选脱敏附加字段（装箱以缩小 `Result<_, RpcError>` 栈体积，JSON 线格式不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Box<ErrorData>>,
}

impl RpcError {
    /// 以指定错误码和可选附加数据构造错误对象。
    pub fn new(code: ErrorCode, message: impl Into<String>, data: Option<ErrorData>) -> Self {
        Self {
            code: code.code(),
            message: message.into(),
            data: data.map(Box::new),
        }
    }

    /// 返回语义化错误码。
    pub const fn error_code(&self) -> ErrorCode {
        ErrorCode::from_code(self.code)
    }

    /// 构造 `-32700` 解析错误。
    pub fn parse_error(detail: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::ParseError,
            ErrorCode::ParseError.default_message(),
            Some(ErrorData {
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32600` 无效请求错误。
    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::InvalidRequest,
            ErrorCode::InvalidRequest.default_message(),
            Some(ErrorData {
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32601` 未知方法错误。
    pub fn method_not_found(method: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::MethodNotFound,
            ErrorCode::MethodNotFound.default_message(),
            Some(ErrorData {
                field: Some("method".to_owned()),
                detail: Some(method.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32602` 参数非法错误。
    pub fn invalid_params(detail: impl Into<String>, field: Option<String>) -> Self {
        Self::new(
            ErrorCode::InvalidParams,
            ErrorCode::InvalidParams.default_message(),
            Some(ErrorData {
                field,
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32603` 内部错误。
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::InternalError,
            ErrorCode::InternalError.default_message(),
            Some(ErrorData {
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32001` 服务不可用错误。
    pub fn service_unavailable(service: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::ServiceUnavailable,
            ErrorCode::ServiceUnavailable.default_message(),
            Some(ErrorData {
                service: Some(service.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32002` 版本不兼容错误。
    pub fn version_incompatible(detail: impl Into<String>, field: Option<String>) -> Self {
        Self::new(
            ErrorCode::VersionIncompatible,
            ErrorCode::VersionIncompatible.default_message(),
            Some(ErrorData {
                field,
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32003` 权限不足错误。
    pub fn permission_denied(service: Option<String>, detail: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::PermissionDenied,
            ErrorCode::PermissionDenied.default_message(),
            Some(ErrorData {
                service,
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32004` 服务调用环错误。
    pub fn call_cycle(service: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::CallCycle,
            ErrorCode::CallCycle.default_message(),
            Some(ErrorData {
                service: Some(service.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32005` 请求超时错误。
    pub fn timeout(correlation_id: Option<String>) -> Self {
        Self::new(
            ErrorCode::Timeout,
            ErrorCode::Timeout.default_message(),
            correlation_id.map(|id| ErrorData {
                correlation_id: Some(id),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32006` 请求取消错误。
    pub fn cancelled(correlation_id: Option<String>) -> Self {
        Self::new(
            ErrorCode::Cancelled,
            ErrorCode::Cancelled.default_message(),
            correlation_id.map(|id| ErrorData {
                correlation_id: Some(id),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32007` 会话断开错误。
    pub fn session_closed(detail: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::SessionClosed,
            ErrorCode::SessionClosed.default_message(),
            Some(ErrorData {
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }

    /// 构造 `-32008` 队列已满错误。
    pub fn queue_full(detail: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::QueueFull,
            ErrorCode::QueueFull.default_message(),
            Some(ErrorData {
                detail: Some(detail.into()),
                ..ErrorData::default()
            }),
        )
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// 帧切分、UTF-8 校验与消息编解码错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// 单帧字节数超出上限，需立即终止当前会话。
    FrameTooLarge {
        /// 允许的最大帧字节数。
        limit: usize,
    },
    /// 帧不是合法 UTF-8。
    InvalidUtf8,
    /// 收到空行或仅含空白字符的帧。
    EmptyFrame,
    /// JSON 语法解析失败。
    Parse(String),
    /// JSON 合法但不满足协议消息结构约束。
    InvalidMessage(String),
    /// 消息序列化失败或包含未转义换行符。
    Serialize(String),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameTooLarge { limit } => write!(f, "协议帧超出上限（{limit} 字节）"),
            Self::InvalidUtf8 => f.write_str("协议帧不是有效的 UTF-8 编码"),
            Self::EmptyFrame => f.write_str("协议帧为空"),
            Self::Parse(reason) => write!(f, "JSON 解析失败：{reason}"),
            Self::InvalidMessage(reason) => write!(f, "无效的协议消息：{reason}"),
            Self::Serialize(reason) => write!(f, "消息序列化失败：{reason}"),
        }
    }
}

impl std::error::Error for CodecError {}
