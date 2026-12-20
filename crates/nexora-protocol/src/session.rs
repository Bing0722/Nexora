//! 在途请求追踪表与协议会话诊断计数。

use crate::error::RpcError;
use crate::rpc::{Direction, RequestId};
use std::collections::HashMap;

/// 会话级异常消息计数器（用于可观测性与回归测试）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionMetrics {
    /// 丢弃的迟到或重复响应次数。
    pub late_or_duplicate_responses: u64,
    /// 收到并忽略的损坏响应次数（不触发错误回包）。
    pub malformed_responses: u64,
    /// 收到并忽略的未知通知次数。
    pub unknown_notifications: u64,
}

/// 绑定单一 `(session_id, direction)` 的有界在途请求表。
///
/// 允许乱序完成；重复 ID、错误方向或超容量写入都会被显式拒绝。
#[derive(Debug)]
pub struct InFlightTable<T> {
    session_id: String,
    direction: Direction,
    max_in_flight: usize,
    entries: HashMap<RequestId, T>,
    metrics: SessionMetrics,
}

impl<T> InFlightTable<T> {
    /// 为指定会话与发起方向创建有界在途表。
    pub fn new(session_id: impl Into<String>, direction: Direction, max_in_flight: usize) -> Self {
        Self {
            session_id: session_id.into(),
            direction,
            max_in_flight: max_in_flight.max(1),
            entries: HashMap::new(),
            metrics: SessionMetrics::default(),
        }
    }

    /// 返回当前表绑定的会话标识。
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// 返回当前表绑定的发起方向。
    pub const fn direction(&self) -> Direction {
        self.direction
    }

    /// 返回当前在途数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 判断当前是否无在途请求。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 登记一个新的在途请求。
    ///
    /// - 请求 ID 方向不符返回 `-32600 Invalid Request`。
    /// - 容量已满返回 `-32008 Queue full`。
    /// - ID 重复返回 `-32600 Invalid Request`。
    pub fn insert(&mut self, id: RequestId, value: T) -> Result<(), RpcError> {
        if id.direction() != Some(self.direction) {
            return Err(RpcError::invalid_request("请求 id 前缀与会话方向不匹配"));
        }
        if self.entries.contains_key(&id) {
            return Err(RpcError::invalid_request("重复的在途请求 id"));
        }
        if self.entries.len() >= self.max_in_flight {
            return Err(RpcError::queue_full("在途请求数已达上限"));
        }
        self.entries.insert(id, value);
        Ok(())
    }

    /// 收到对端响应时完成并移除对应条目；若不存在则记为迟到或重复响应。
    pub fn complete(&mut self, id: &RequestId) -> Option<T> {
        match self.entries.remove(id) {
            Some(value) => Some(value),
            None => {
                self.metrics.late_or_duplicate_responses =
                    self.metrics.late_or_duplicate_responses.saturating_add(1);
                None
            }
        }
    }

    /// 客户端主动移除条目（例如超时或本地取消），不计为重复响应。
    ///
    /// 之后若对端再回送同一 ID 的响应，调用 [`Self::complete`] 将自动记为迟到响应。
    pub fn remove(&mut self, id: &RequestId) -> Option<T> {
        self.entries.remove(id)
    }

    /// 清空并返回所有尚未完成的在途条目（通常在会话关闭时调用）。
    pub fn drain(&mut self) -> Vec<(RequestId, T)> {
        self.entries.drain().collect()
    }

    /// 记录一条损坏的响应（严禁回包）。
    pub fn record_malformed_response(&mut self) {
        self.metrics.malformed_responses = self.metrics.malformed_responses.saturating_add(1);
    }

    /// 记录一条未知通知。
    pub fn record_unknown_notification(&mut self) {
        self.metrics.unknown_notifications = self.metrics.unknown_notifications.saturating_add(1);
    }

    /// 返回当前会话计数快照。
    pub const fn metrics(&self) -> SessionMetrics {
        self.metrics
    }
}
