//! 逐行 UTF-8 JSON-RPC 帧编解码与有界增量拆帧器。

use crate::error::{CodecError, RpcError};
use crate::rpc::{IncomingFrameClass, Message, RequestId, ResponseId, parse_message_value};
use serde_json::Value;

/// 默认单帧字节上限（1 MiB）。
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// 将 [`Message`] 序列化为以 LF 结尾的紧凑单行 UTF-8 JSON 帧。
///
/// 使用默认 [`MAX_FRAME_BYTES`] 上限校验。
pub fn encode_frame(message: &Message) -> Result<Vec<u8>, CodecError> {
    encode_frame_with_limit(message, MAX_FRAME_BYTES)
}

/// 使用指定字节上限序列化 [`Message`] 为 LF 结尾的紧凑单行帧。
pub fn encode_frame_with_limit(message: &Message, max_bytes: usize) -> Result<Vec<u8>, CodecError> {
    let mut bytes =
        serde_json::to_vec(message).map_err(|err| CodecError::Serialize(err.to_string()))?;
    // JSON 字符串内换行必须被 serde_json 转义，此处再做防御性核对防止破坏行协议。
    if bytes.iter().any(|b| *b == b'\n' || *b == b'\r') {
        return Err(CodecError::Serialize(
            "序列化输出包含未转义换行符".to_owned(),
        ));
    }
    if bytes.len() >= max_bytes {
        return Err(CodecError::FrameTooLarge { limit: max_bytes });
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// 有界逐行帧解码器，兼容 LF 与 CRLF 并支持拆帧、粘帧。
///
/// 一旦在读取中发现单帧超过上限（即使尚未收到换行符），立即丢弃缓冲并置为 poisoned 状态，
/// 后续 `push` 调用持续返回 [`CodecError::FrameTooLarge`]，要求调用方关闭会话。
#[derive(Clone, Debug)]
pub struct FrameDecoder {
    max_frame_bytes: usize,
    buffer: Vec<u8>,
    poisoned: bool,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameDecoder {
    /// 使用默认 [`MAX_FRAME_BYTES`]（1 MiB）创建解码器。
    pub fn new() -> Self {
        Self::with_max_frame_bytes(MAX_FRAME_BYTES)
    }

    /// 使用自定义单帧字节上限创建解码器（至少 1 字节）。
    pub fn with_max_frame_bytes(max_frame_bytes: usize) -> Self {
        Self {
            max_frame_bytes: max_frame_bytes.max(1),
            buffer: Vec::new(),
            poisoned: false,
        }
    }

    /// 返回当前缓冲中是否存在尚未收到换行结束符的残留字节。
    pub fn has_buffered_data(&self) -> bool {
        !self.buffer.is_empty()
    }

    /// 向解码器投递字节块并返回本批切分出的完整行（不含行尾 LF/CR）。
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, CodecError> {
        if self.poisoned {
            return Err(CodecError::FrameTooLarge {
                limit: self.max_frame_bytes,
            });
        }
        let mut lines = Vec::new();
        for &byte in chunk {
            if byte == b'\n' {
                let mut line = std::mem::take(&mut self.buffer);
                if line.ends_with(b"\r") {
                    line.pop();
                }
                if line.iter().all(u8::is_ascii_whitespace) {
                    self.buffer.clear();
                    return Err(CodecError::EmptyFrame);
                }
                lines.push(line);
                continue;
            }
            // 读取过程中即限长，避免恶意或失控的无换行输出撑爆内存。
            if self.buffer.len() >= self.max_frame_bytes {
                self.buffer.clear();
                self.poisoned = true;
                return Err(CodecError::FrameTooLarge {
                    limit: self.max_frame_bytes,
                });
            }
            self.buffer.push(byte);
        }
        Ok(lines)
    }
}

/// 将单行字节（不含行尾换行符）解码为严格校验的 [`Message`]。
pub fn decode_line(line: &[u8]) -> Result<Message, CodecError> {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Err(CodecError::EmptyFrame);
    }
    let text = std::str::from_utf8(line).map_err(|_| CodecError::InvalidUtf8)?;
    let value: Value =
        serde_json::from_str(text).map_err(|err| CodecError::Parse(err.to_string()))?;
    parse_message_value(value).map_err(CodecError::InvalidMessage)
}

/// 解码单行字节并区分「可回错的请求故障」与「严禁回包的响应故障」。
pub fn decode_line_classified(line: &[u8]) -> IncomingFrameClass {
    if line.iter().all(u8::is_ascii_whitespace) {
        return IncomingFrameClass::MalformedRequest {
            id: ResponseId::Null,
            error: RpcError::invalid_request("空协议帧"),
        };
    }
    let Ok(text) = std::str::from_utf8(line) else {
        return IncomingFrameClass::MalformedRequest {
            id: ResponseId::Null,
            error: RpcError::parse_error("无效的 UTF-8 字节序列"),
        };
    };
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => {
            return IncomingFrameClass::MalformedRequest {
                id: ResponseId::Null,
                error: RpcError::parse_error(err.to_string()),
            };
        }
    };

    // 预先判断对象是否形如响应（无 method 且包含 result 或 error），避免对损坏响应回包触发循环。
    let is_response_like = matches!(
        &value,
        Value::Object(map)
            if !map.contains_key("method")
                && (map.contains_key("result") || map.contains_key("error"))
    );
    let extracted_id = match &value {
        Value::Object(map) => match map.get("id") {
            Some(Value::String(raw)) => {
                RequestId::new(raw.clone()).map_or(ResponseId::Null, ResponseId::Id)
            }
            _ => ResponseId::Null,
        },
        _ => ResponseId::Null,
    };

    match parse_message_value(value) {
        Ok(message) => IncomingFrameClass::Message(message),
        Err(reason) if is_response_like => IncomingFrameClass::MalformedResponse { reason },
        Err(reason) => IncomingFrameClass::MalformedRequest {
            id: extracted_id,
            error: RpcError::invalid_request(reason),
        },
    }
}
