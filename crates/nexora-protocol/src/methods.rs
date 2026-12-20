//! 协议方法名常量、强类型载荷结构与服务调用环守卫。

use crate::error::RpcError;
use crate::version::ProtocolVersion;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 握手与版本协商方法。
pub const METHOD_PLUGIN_INITIALIZE: &str = "plugin.initialize";
/// 查询插件能力与提供服务清单。
pub const METHOD_PLUGIN_CAPABILITIES: &str = "plugin.capabilities";
/// 激活插件。
pub const METHOD_PLUGIN_ACTIVATE: &str = "plugin.activate";
/// 停用插件业务。
pub const METHOD_PLUGIN_DEACTIVATE: &str = "plugin.deactivate";
/// 结束插件会话并准备退出进程。
pub const METHOD_PLUGIN_SHUTDOWN: &str = "plugin.shutdown";
/// 请求插件返回声明式界面描述。
pub const METHOD_VIEW_RENDER: &str = "view.render";
/// 向插件提交视图交互事件。
pub const METHOD_VIEW_EVENT: &str = "view.event";
/// 执行已注册命令。
pub const METHOD_COMMAND_EXECUTE: &str = "command.execute";
/// 按服务 ID 与 semver 约束调用服务。
pub const METHOD_SERVICE_INVOKE: &str = "service.invoke";
/// 任务进度通知（无 id，不回包）。
pub const METHOD_TASK_PROGRESS: &str = "task.progress";
/// 请求取消任务。
pub const METHOD_TASK_CANCEL: &str = "task.cancel";
/// 订阅事件主题。
pub const METHOD_EVENT_SUBSCRIBE: &str = "event.subscribe";
/// 发布事件到主题。
pub const METHOD_EVENT_PUBLISH: &str = "event.publish";
/// 宿主向订阅者投递事件通知（无 id，不回包）。
pub const METHOD_EVENT_DELIVER: &str = "event.deliver";

/// 空 JSON 对象载荷 `{}`（用于 `plugin.activate` / `plugin.shutdown` 等响应）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmptyObject {}

/// `plugin.initialize` 请求参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitializeParams {
    /// 宿主支持的插件协议版本。
    pub protocol: ProtocolVersion,
    /// 宿主支持的 UI Schema 版本。
    pub ui_schema: ProtocolVersion,
    /// 本次宿主分配的会话标识。
    pub session: String,
    /// 宿主声明并授权给本插件的能力集合。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

/// `plugin.initialize` 响应结果。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitializeResult {
    /// 插件稳定反向域名标识。
    pub plugin_id: String,
    /// 协商后生效的插件协议版本。
    pub protocol: ProtocolVersion,
    /// 协商后生效的 UI Schema 版本。
    pub ui_schema: ProtocolVersion,
    /// 双方均支持且被接受的能力交集。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

/// 对外提供的服务描述。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceDescriptor {
    /// 稳定服务标识（如 `"packages.list"`）。
    pub id: String,
    /// 服务语义版本（semver）。
    pub version: String,
    /// 调用该服务所需的权限标识。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
}

/// `plugin.capabilities` 响应结果。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitiesResult {
    /// 当前会话生效的能力标识列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// 当前插件提供的服务列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ServiceDescriptor>,
}

/// `plugin.activate` 请求参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivateParams {
    /// 激活原因（如 `"onView:packages"`）。
    pub reason: String,
}

/// `plugin.deactivate` 请求参数。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeactivateParams {
    /// 可选停用原因说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `view.render` 请求参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRenderParams {
    /// 视图标识。
    pub view: String,
    /// 可选视图代次号，用于丢弃过期渲染结果。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

/// `view.event` 请求参数。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewEventParams {
    /// 视图标识。
    pub view: String,
    /// 控件标识。
    pub control: String,
    /// 动作名称。
    pub action: String,
    /// 已校验的动作载荷。
    #[serde(default)]
    pub payload: Value,
    /// 可选视图代次号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

/// `command.execute` 请求参数。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandExecuteParams {
    /// 命令标识。
    pub command: String,
    /// 命令参数。
    #[serde(default)]
    pub args: Value,
    /// 写操作幂等关联标识；超时后调用方必须先查询该操作结果。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
}

/// `service.invoke` 请求参数。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServiceInvokeParams {
    /// 目标服务标识。
    pub service: String,
    /// 兼容的 semver 版本范围。
    pub requires: String,
    /// 调用输入参数。
    #[serde(default)]
    pub input: Value,
    /// 可选剩余超时预算（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// 调用链上已经过且未返回的服务标识列表，用于检测调用环。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
}

/// `task.progress` 通知参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskProgressParams {
    /// 关联任务或请求标识。
    pub task_id: String,
    /// 单调递增序号，用于合并进度与检测缺口。
    pub seq: u64,
    /// 阶段标识。
    pub stage: String,
    /// 已完成计数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<u64>,
    /// 总计数（未知时省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// 可选脱敏进度说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// `task.cancel` 请求参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCancelParams {
    /// 待取消的任务或请求标识。
    pub task_id: String,
}

/// `task.cancel` 响应结果。
///
/// `accepted: true` 仅代表已受理取消信号，不代表任务已经停止。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCancelResult {
    /// 是否受理了取消请求。
    pub accepted: bool,
}

/// `event.subscribe` 请求参数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSubscribeParams {
    /// 事件主题名。
    pub topic: String,
}

/// `event.subscribe` 响应结果。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSubscribeResult {
    /// 宿主分配的订阅标识。
    pub subscription_id: String,
}

/// `event.publish` 请求参数。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventPublishParams {
    /// 事件主题名。
    pub topic: String,
    /// 事件载荷。
    #[serde(default)]
    pub payload: Value,
}

/// `event.publish` 响应结果。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPublishResult {
    /// 宿主是否受理了发布请求。
    pub accepted: bool,
    /// 主题内单调递增事件序号（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

/// `event.deliver` 通知参数。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventDeliverParams {
    /// 事件主题名。
    pub topic: String,
    /// 事件所属会话标识。
    pub session: String,
    /// 主题与会话内单调递增序号；发现缺口时订阅者应重读快照。
    pub seq: u64,
    /// 事件载荷。
    #[serde(default)]
    pub payload: Value,
}

/// 纯数据服务调用环守卫。
///
/// 每次转发服务调用前调用 [`Self::enter`]；若目标服务已在链中，返回 `-32004 Call cycle detected`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallChain {
    services: Vec<String>,
}

impl CallChain {
    /// 创建空调用链。
    pub const fn new() -> Self {
        Self {
            services: Vec::new(),
        }
    }

    /// 由已有调用链切片恢复守卫。
    pub fn from_vec(services: Vec<String>) -> Self {
        Self { services }
    }

    /// 只读借用当前调用链。
    pub fn as_slice(&self) -> &[String] {
        &self.services
    }

    /// 判断指定服务是否已存在于调用链中。
    pub fn contains(&self, service: &str) -> bool {
        self.services.iter().any(|s| s == service)
    }

    /// 尝试进入下一个服务，并返回追加后的新调用链。
    ///
    /// 若形成调用环则返回不可自动重试的 `-32004` 错误。
    pub fn enter(&self, service: &str) -> Result<Self, RpcError> {
        if self.contains(service) {
            return Err(RpcError::call_cycle(service));
        }
        let mut next = self.services.clone();
        next.push(service.to_owned());
        Ok(Self { services: next })
    }
}
