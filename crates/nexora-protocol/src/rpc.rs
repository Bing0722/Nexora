//! JSON-RPC 2.0 双向单消息信封、请求标识与入站分类定义。

use crate::error::RpcError;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value};
use std::fmt;

/// 协议版本号常量（JSON-RPC 字段固定为 `"2.0"`）。
pub const JSONRPC_VERSION: &str = "2.0";

/// 请求发起方向，决定单调递增的请求 ID 前缀。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// 宿主发起的请求（前缀 `"h-"`）。
    Host,
    /// 插件反向发起的请求（前缀 `"p-"`）。
    Plugin,
}

impl Direction {
    /// 返回该方向对应的请求 ID 前缀。
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Host => "h-",
            Self::Plugin => "p-",
        }
    }
}

/// 非空字符串形式的请求标识。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(String);

impl RequestId {
    /// 校验并构造非空请求标识；空字符串或纯空白返回 `None`。
    pub fn new(raw: impl Into<String>) -> Option<Self> {
        let s = raw.into();
        if s.trim().is_empty() {
            return None;
        }
        Some(Self(s))
    }

    /// 以字符串切片借用请求标识。
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// 解析请求标识的发起方向。
    ///
    /// 仅当格式严格匹配 `"h-<正整数>"` 或 `"p-<正整数>"`（无前导零）时返回对应方向。
    pub fn direction(&self) -> Option<Direction> {
        for dir in [Direction::Host, Direction::Plugin] {
            if let Some(suffix) = self.0.strip_prefix(dir.prefix()) {
                if !suffix.is_empty()
                    && !suffix.starts_with('0')
                    && suffix.bytes().all(|b| b.is_ascii_digit())
                    && suffix.parse::<u64>().ok().is_some_and(|n| n >= 1)
                {
                    return Some(dir);
                }
                return None;
            }
        }
        None
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for RequestId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Serialize for RequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RequestId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).ok_or_else(|| de::Error::custom("请求 id 必须为非空字符串"))
    }
}

/// 会话内单调递增、永不复用的请求 ID 生成器。
#[derive(Clone, Debug)]
pub struct IdGenerator {
    direction: Direction,
    next: u64,
}

impl IdGenerator {
    /// 创建一个从 `1` 开始计数的生成器。
    pub const fn new(direction: Direction) -> Self {
        Self { direction, next: 1 }
    }

    /// 分配下一个唯一的请求 ID。
    ///
    /// 达到 `u64::MAX` 后返回 `None`，避免发生回绕导致 ID 复用。
    pub fn next_id(&mut self) -> Option<RequestId> {
        let current = self.next;
        self.next = self.next.checked_add(1)?;
        Some(RequestId(format!("{}{current}", self.direction.prefix())))
    }
}

/// 响应消息携带的标识：正常为 [`RequestId`]，无法确认请求 ID 的错误响应为 `Null`。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ResponseId {
    /// 对应请求的字符串标识。
    Id(RequestId),
    /// 无法确定原请求 ID 时使用的 JSON `null`。
    Null,
}

impl ResponseId {
    /// 返回关联的请求 ID 引用（`Null` 时返回 `None`）。
    pub const fn as_request_id(&self) -> Option<&RequestId> {
        match self {
            Self::Id(id) => Some(id),
            Self::Null => None,
        }
    }
}

impl From<RequestId> for ResponseId {
    fn from(id: RequestId) -> Self {
        Self::Id(id)
    }
}

impl Serialize for ResponseId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Id(id) => id.serialize(serializer),
            Self::Null => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for ResponseId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::Null => Ok(Self::Null),
            Value::String(s) => RequestId::new(s)
                .map(Self::Id)
                .ok_or_else(|| de::Error::custom("响应 id 字符串不能为空")),
            _ => Err(de::Error::custom("响应 id 必须为非空字符串或 null")),
        }
    }
}

/// 需要对方回包的 JSON-RPC 请求消息。
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// 请求唯一标识（宿主用 `h-*`，插件用 `p-*`）。
    pub id: RequestId,
    /// 方法名。
    pub method: String,
    /// 方法参数（省略时默认空对象 `{}`）。
    pub params: Value,
}

/// 不需要回包的 JSON-RPC 通知消息。
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    /// 通知方法名。
    pub method: String,
    /// 通知参数（省略时默认空对象 `{}`）。
    pub params: Value,
}

/// 响应消息的二选一载荷。
#[derive(Clone, Debug, PartialEq)]
pub enum ResponseOutcome {
    /// 成功结果。
    Result(Value),
    /// 错误对象。
    Error(RpcError),
}

/// JSON-RPC 响应消息。
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    /// 回显的请求标识；无法确认原请求 ID 的错误响应为 [`ResponseId::Null`]。
    pub id: ResponseId,
    /// 结果或错误（严格二选一）。
    pub outcome: ResponseOutcome,
}

impl Response {
    /// 构造成功响应。
    pub fn ok(id: RequestId, result: Value) -> Self {
        Self {
            id: ResponseId::Id(id),
            outcome: ResponseOutcome::Result(result),
        }
    }

    /// 构造错误响应。
    pub fn err(id: ResponseId, error: RpcError) -> Self {
        Self {
            id,
            outcome: ResponseOutcome::Error(error),
        }
    }

    /// 构造 `id: null` 的错误响应（用于无法确定原请求 ID 的解析或格式错误）。
    pub fn err_null(error: RpcError) -> Self {
        Self {
            id: ResponseId::Null,
            outcome: ResponseOutcome::Error(error),
        }
    }

    /// 转换为标准 `Result<Value, RpcError>`。
    pub fn into_result(self) -> Result<Value, RpcError> {
        match self.outcome {
            ResponseOutcome::Result(value) => Ok(value),
            ResponseOutcome::Error(error) => Err(error),
        }
    }
}

/// 单行传输的 JSON-RPC 2.0 消息（不支持批处理数组）。
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// 请求消息。
    Request(Request),
    /// 通知消息。
    Notification(Notification),
    /// 响应消息。
    Response(Response),
}

impl Serialize for Message {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = Map::new();
        map.insert(
            "jsonrpc".to_owned(),
            Value::String(JSONRPC_VERSION.to_owned()),
        );
        match self {
            Self::Request(req) => {
                let id_val = serde_json::to_value(&req.id).map_err(serde::ser::Error::custom)?;
                map.insert("id".to_owned(), id_val);
                map.insert("method".to_owned(), Value::String(req.method.clone()));
                map.insert("params".to_owned(), req.params.clone());
            }
            Self::Notification(note) => {
                map.insert("method".to_owned(), Value::String(note.method.clone()));
                map.insert("params".to_owned(), note.params.clone());
            }
            Self::Response(resp) => {
                let id_val = serde_json::to_value(&resp.id).map_err(serde::ser::Error::custom)?;
                map.insert("id".to_owned(), id_val);
                match &resp.outcome {
                    ResponseOutcome::Result(value) => {
                        map.insert("result".to_owned(), value.clone());
                    }
                    ResponseOutcome::Error(err) => {
                        let err_val =
                            serde_json::to_value(err).map_err(serde::ser::Error::custom)?;
                        map.insert("error".to_owned(), err_val);
                    }
                }
            }
        }
        Value::Object(map).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        parse_message_value(value).map_err(de::Error::custom)
    }
}

/// 从已解析的 JSON 值严格校验并构造 [`Message`]。
pub(crate) fn parse_message_value(value: Value) -> Result<Message, String> {
    let Value::Object(mut map) = value else {
        return Err("协议消息必须为单个 JSON 对象（不支持批处理数组）".to_owned());
    };

    match map.remove("jsonrpc") {
        Some(Value::String(ver)) if ver == JSONRPC_VERSION => {}
        _ => return Err("缺少或无效的 jsonrpc 字段（必须为 \"2.0\"）".to_owned()),
    }

    let has_method = map.contains_key("method");
    let has_result = map.contains_key("result");
    let has_error = map.contains_key("error");

    if has_method {
        if has_result || has_error {
            return Err("请求或通知消息不得包含 result 或 error 字段".to_owned());
        }
        let method = match map.remove("method") {
            Some(Value::String(m)) if !m.trim().is_empty() => m,
            _ => return Err("method 字段必须为非空字符串".to_owned()),
        };
        let params = map
            .remove("params")
            .unwrap_or_else(|| Value::Object(Map::new()));
        if !matches!(params, Value::Object(_) | Value::Array(_)) {
            return Err("params 字段必须为 JSON 对象或数组".to_owned());
        }
        return match map.remove("id") {
            None => Ok(Message::Notification(Notification { method, params })),
            Some(Value::String(raw_id)) => {
                let id =
                    RequestId::new(raw_id).ok_or_else(|| "请求 id 必须为非空字符串".to_owned())?;
                Ok(Message::Request(Request { id, method, params }))
            }
            Some(_) => Err("请求 id 必须为非空字符串".to_owned()),
        };
    }

    // 不含 method 字段时按响应消息校验，必须包含 id 且 result/error 严格二选一。
    let id = match map.remove("id") {
        Some(Value::String(raw_id)) => {
            ResponseId::Id(RequestId::new(raw_id).ok_or_else(|| "响应 id 不能为空".to_owned())?)
        }
        Some(Value::Null) => ResponseId::Null,
        _ => return Err("响应消息缺少有效的 id 字段".to_owned()),
    };

    match (map.remove("result"), map.remove("error")) {
        (Some(result), None) => {
            if matches!(id, ResponseId::Null) {
                return Err("成功响应不得使用 null id".to_owned());
            }
            Ok(Message::Response(Response {
                id,
                outcome: ResponseOutcome::Result(result),
            }))
        }
        (None, Some(error_val)) => {
            let error: RpcError = serde_json::from_value(error_val)
                .map_err(|err| format!("响应 error 对象无效：{err}"))?;
            Ok(Message::Response(Response {
                id,
                outcome: ResponseOutcome::Error(error),
            }))
        }
        (Some(_), Some(_)) => Err("响应消息不得同时包含 result 与 error".to_owned()),
        (None, None) => Err("响应消息必须包含 result 或 error 字段之一".to_owned()),
    }
}

/// 面向接收循环的帧分类结果，防止损坏的响应触发无限错误回包循环。
#[derive(Clone, Debug, PartialEq)]
pub enum IncomingFrameClass {
    /// 合法消息。
    Message(Message),
    /// 损坏的请求或不可解析的帧，允许按 `id` 回送对应错误。
    MalformedRequest {
        /// 若原对象含合法非空字符串 `id` 则保留，否则为 [`ResponseId::Null`]。
        id: ResponseId,
        /// 需要回送的协议错误。
        error: RpcError,
    },
    /// 损坏的响应帧；只能计数与记诊断，严禁向对端回包。
    MalformedResponse {
        /// 脱敏原因说明。
        reason: String,
    },
}
