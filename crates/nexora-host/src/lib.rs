//! Nexora 插件宿主（`nexora-host`）。
//!
//! 负责管理所有已登记插件的生命周期、单写入者按需并发激活合并、双向服务路由
//! （授权、semver 约束、调用环检测与剩余预算传递）及统一优雅关停回收。

use nexora_core::{PluginManifest, PluginRegistry, RuntimeKind};
use nexora_protocol::{
    ActivateParams, CallChain, DeactivateParams, Direction, EmptyObject, IdGenerator,
    InFlightTable, IncomingFrameClass, InitializeParams, InitializeResult, METHOD_COMMAND_EXECUTE,
    METHOD_PLUGIN_ACTIVATE, METHOD_PLUGIN_DEACTIVATE, METHOD_PLUGIN_INITIALIZE,
    METHOD_PLUGIN_SHUTDOWN, METHOD_SERVICE_INVOKE, METHOD_VIEW_RENDER, Message, PROTOCOL_VERSION,
    Request, Response, ResponseId, RpcError, ServiceInvokeParams, UI_SCHEMA_VERSION,
    ViewRenderParams,
};
pub use nexora_runtime::{LaunchSpec, PluginRuntime, RuntimeError, RuntimeEvent, RuntimeSession};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

/// 宿主调用与生命周期管理错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    /// 未找到目标插件、视图、命令或服务。
    NotFound(String),
    /// 缺少对应载体的运行时适配器（如未装配进程运行时）。
    RuntimeUnavailable(String),
    /// 底层运行时错误。
    Runtime(RuntimeError),
    /// 协议或路由 RPC 错误。
    Rpc(RpcError),
    /// 宿主正在关停，已停止受理新调用。
    ShuttingDown,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(detail) => write!(f, "未找到目标：{detail}"),
            Self::RuntimeUnavailable(detail) => write!(f, "运行时不可用：{detail}"),
            Self::Runtime(err) => write!(f, "{err}"),
            Self::Rpc(err) => write!(f, "{err}"),
            Self::ShuttingDown => f.write_str("宿主正在关停，不再受理新请求"),
        }
    }
}

impl std::error::Error for HostError {}

impl From<RuntimeError> for HostError {
    fn from(value: RuntimeError) -> Self {
        Self::Runtime(value)
    }
}

impl From<RpcError> for HostError {
    fn from(value: RpcError) -> Self {
        Self::Rpc(value)
    }
}

impl HostError {
    fn into_rpc_error(self, fallback_service: &str) -> RpcError {
        match self {
            Self::Rpc(err) => err,
            Self::NotFound(_) => RpcError::service_unavailable(fallback_service),
            Self::RuntimeUnavailable(detail) => RpcError::session_closed(detail),
            Self::Runtime(RuntimeError::Rpc(err)) => err,
            Self::Runtime(RuntimeError::Timeout { .. }) => RpcError::timeout(None),
            Self::Runtime(other) => RpcError::session_closed(other.to_string()),
            Self::ShuttingDown => RpcError::session_closed("宿主正在关停"),
        }
    }
}

/// 插件生命周期状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginLifecycleState {
    Standby,
    Starting,
    Active,
    Deactivating,
    Stopped,
    Disabled,
    Failed(String),
}

/// 面向 UI / CLI 的只读插件状态快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSnapshot {
    /// 插件 ID。
    pub plugin_id: String,
    /// 可读名称。
    pub name: String,
    /// 插件版本号。
    pub version: String,
    /// 插件类型（业务插件 / 提供者）。
    pub kind: nexora_core::PluginKind,
    /// 当前是否处于启用状态。
    pub enabled: bool,
    /// 贡献的服务 ID 列表。
    pub services: Vec<String>,
    /// 当前生命周期状态。
    pub state: PluginLifecycleState,
    /// 累计成功激活次数。
    pub activation_count: u64,
    /// 当前活跃会话 ID（如有）。
    pub active_session_id: Option<String>,
}

enum SessionCmd {
    Call {
        method: String,
        params: Value,
        reply: oneshot::Sender<Result<Value, HostError>>,
    },
    SendRaw(Message),
    Shutdown {
        grace: Duration,
        done: oneshot::Sender<()>,
    },
}

struct ActiveSession {
    session_id: String,
    pid: Option<u32>,
    cmd_tx: mpsc::Sender<SessionCmd>,
}

impl ActiveSession {
    async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, HostError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(SessionCmd::Call {
                method: method.to_owned(),
                params,
                reply: reply_tx,
            })
            .await
            .map_err(|_| HostError::Rpc(RpcError::session_closed("插件会话通道已断开")))?;

        match tokio::time::timeout(timeout, reply_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(HostError::Rpc(RpcError::session_closed(
                "插件响应通道已关闭",
            ))),
            Err(_) => Err(HostError::Runtime(RuntimeError::Timeout {
                stage: "host.call",
            })),
        }
    }

    async fn shutdown(&self, grace: Duration) {
        let (done_tx, done_rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SessionCmd::Shutdown {
                grace,
                done: done_tx,
            })
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(grace + Duration::from_secs(2), done_rx).await;
        }
    }
}

type StartReceiver = watch::Receiver<Option<Result<Arc<ActiveSession>, HostError>>>;

struct PluginSlot {
    state: PluginLifecycleState,
    disabled: bool,
    activation_count: u64,
    active: Option<Arc<ActiveSession>>,
    starting: Option<StartReceiver>,
}

impl Default for PluginSlot {
    fn default() -> Self {
        Self {
            state: PluginLifecycleState::Standby,
            disabled: false,
            activation_count: 0,
            active: None,
            starting: None,
        }
    }
}

struct HostInner {
    registry: PluginRegistry,
    builtin_runtime: Option<Arc<dyn PluginRuntime>>,
    process_runtime: Option<Arc<dyn PluginRuntime>>,
    slots: Mutex<HashMap<String, PluginSlot>>,
    next_session_id: AtomicU64,
    shutting_down: AtomicBool,
}

/// 可跨线程克隆的微内核插件宿主句柄。
#[derive(Clone)]
pub struct PluginHost {
    inner: Arc<HostInner>,
}

impl PluginHost {
    /// 以插件清单注册表与可选运行时适配器创建宿主。
    pub fn new(
        registry: PluginRegistry,
        builtin_runtime: Option<Arc<dyn PluginRuntime>>,
        process_runtime: Option<Arc<dyn PluginRuntime>>,
    ) -> Self {
        let mut slots = HashMap::new();
        for manifest in registry.plugins() {
            slots.insert(manifest.id.clone(), PluginSlot::default());
        }
        Self {
            inner: Arc::new(HostInner {
                registry,
                builtin_runtime,
                process_runtime,
                slots: Mutex::new(slots),
                next_session_id: AtomicU64::new(1),
                shutting_down: AtomicBool::new(false),
            }),
        }
    }

    /// 返回当前全部已登记插件的只读状态快照。
    pub fn plugin_snapshots(&self) -> Vec<PluginSnapshot> {
        let slots = self.inner.slots.lock().ok();
        self.inner
            .registry
            .plugins()
            .into_iter()
            .map(|manifest| {
                let slot = slots.as_ref().and_then(|map| map.get(&manifest.id));
                PluginSnapshot {
                    plugin_id: manifest.id.clone(),
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    kind: manifest.kind,
                    enabled: slot.map(|s| !s.disabled).unwrap_or(true),
                    services: manifest.services.iter().map(|s| s.id.clone()).collect(),
                    state: slot
                        .map(|s| s.state.clone())
                        .unwrap_or(PluginLifecycleState::Standby),
                    activation_count: slot.map(|s| s.activation_count).unwrap_or(0),
                    active_session_id: slot
                        .and_then(|s| s.active.as_ref().map(|a| a.session_id.clone())),
                }
            })
            .collect()
    }

    /// 按视图 ID 解析贡献者、按需激活并请求声明式视图 JSON。
    pub async fn open_view(&self, view_id: &str, timeout: Duration) -> Result<Value, HostError> {
        let manifest = self
            .inner
            .registry
            .resolve_view(view_id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("视图 \"{view_id}\"")))?;
        let deadline = Instant::now() + timeout;
        let session = self
            .ensure_active(
                &manifest.id,
                format!("onView:{view_id}"),
                remaining(deadline),
            )
            .await?;
        let params = serde_json::to_value(ViewRenderParams {
            view: view_id.to_owned(),
            generation: None,
        })
        .map_err(|err| HostError::Rpc(RpcError::invalid_params(err.to_string(), None)))?;
        session
            .call(METHOD_VIEW_RENDER, params, remaining(deadline))
            .await
    }

    /// 按命令 ID 解析贡献者、按需激活并执行命令。
    pub async fn execute_command(
        &self,
        command_id: &str,
        args: Value,
        operation_id: Option<String>,
        timeout: Duration,
    ) -> Result<Value, HostError> {
        let manifest = self
            .inner
            .registry
            .resolve_command(command_id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("命令 \"{command_id}\"")))?;
        let deadline = Instant::now() + timeout;
        let session = self
            .ensure_active(
                &manifest.id,
                format!("onCommand:{command_id}"),
                remaining(deadline),
            )
            .await?;
        let params = serde_json::to_value(nexora_protocol::CommandExecuteParams {
            command: command_id.to_owned(),
            args,
            operation_id,
        })
        .map_err(|err| HostError::Rpc(RpcError::invalid_params(err.to_string(), None)))?;
        session
            .call(METHOD_COMMAND_EXECUTE, params, remaining(deadline))
            .await
    }

    /// 由宿主外部入口按服务 ID、semver 范围发起服务调用。
    pub async fn invoke_service(
        &self,
        service_id: &str,
        requires: &str,
        input: Value,
        timeout: Duration,
    ) -> Result<Value, HostError> {
        self.invoke_service_internal(None, service_id, requires, input, CallChain::new(), timeout)
            .await
    }

    /// 内部跨插件路由入口（携带调用方身份、调用链与缩短后的剩余预算）。
    fn invoke_service_internal<'a>(
        &'a self,
        caller_id: Option<&'a str>,
        service_id: &'a str,
        requires: &'a str,
        input: Value,
        chain: CallChain,
        timeout: Duration,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, HostError>> + Send + 'a>>
    {
        Box::pin(async move {
            if self.inner.shutting_down.load(Ordering::Acquire) {
                return Err(HostError::ShuttingDown);
            }
            let route = self
                .inner
                .registry
                .resolve_service(caller_id, service_id, requires, &chain)?;
            let deadline = Instant::now() + timeout;
            let session = self
                .ensure_active(
                    &route.plugin_id,
                    format!("onService:{service_id}"),
                    remaining(deadline),
                )
                .await?;
            let rem = remaining(deadline);
            let params = serde_json::to_value(ServiceInvokeParams {
                service: service_id.to_owned(),
                requires: requires.to_owned(),
                input,
                timeout_ms: Some(rem.as_millis() as u64),
                call_chain: route.next_chain.as_slice().to_vec(),
            })
            .map_err(|err| HostError::Rpc(RpcError::invalid_params(err.to_string(), None)))?;
            session.call(METHOD_SERVICE_INVOKE, params, rem).await
        })
    }

    /// 启用或禁用单个插件；禁用时立即停止接收新调用并回收活跃会话。
    pub async fn set_plugin_enabled(
        &self,
        plugin_id: &str,
        enabled: bool,
        grace: Duration,
    ) -> Result<(), HostError> {
        if self.inner.registry.manifest(plugin_id).is_none() {
            return Err(HostError::NotFound(format!("插件 \"{plugin_id}\"")));
        }

        if enabled {
            if let Ok(mut slots) = self.inner.slots.lock()
                && let Some(slot) = slots.get_mut(plugin_id)
            {
                slot.disabled = false;
                if matches!(slot.state, PluginLifecycleState::Disabled) {
                    slot.state = PluginLifecycleState::Standby;
                }
            }
            return Ok(());
        }

        let (active, starting) = {
            let mut slots = self
                .inner
                .slots
                .lock()
                .map_err(|_| HostError::Rpc(RpcError::internal("宿主状态锁已损坏")))?;
            let slot = slots
                .get_mut(plugin_id)
                .ok_or_else(|| HostError::NotFound(format!("插件 \"{plugin_id}\"")))?;
            slot.disabled = true;
            slot.state = PluginLifecycleState::Deactivating;
            (slot.active.take(), slot.starting.take())
        };

        if let Some(session) = active {
            let _ = session
                .call(
                    METHOD_PLUGIN_DEACTIVATE,
                    serde_json::to_value(DeactivateParams::default()).unwrap_or(Value::Null),
                    grace,
                )
                .await;
            let _ = session
                .call(
                    METHOD_PLUGIN_SHUTDOWN,
                    serde_json::to_value(EmptyObject {}).unwrap_or(Value::Null),
                    grace,
                )
                .await;
            session.shutdown(grace).await;
        }
        if let Some(mut rx) = starting
            && let Ok(Ok(late_session)) = tokio::time::timeout(grace, async {
                loop {
                    if let Some(res) = rx.borrow().clone() {
                        return res;
                    }
                    if rx.changed().await.is_err() {
                        return Err(HostError::ShuttingDown);
                    }
                }
            })
            .await
        {
            late_session.shutdown(grace).await;
        }

        if let Ok(mut slots) = self.inner.slots.lock()
            && let Some(slot) = slots.get_mut(plugin_id)
        {
            slot.state = PluginLifecycleState::Disabled;
            slot.active = None;
            slot.starting = None;
        }
        Ok(())
    }

    /// 停用并回收单个插件会话。
    pub async fn deactivate_plugin(
        &self,
        plugin_id: &str,
        grace: Duration,
    ) -> Result<(), HostError> {
        let active = {
            let mut slots = self
                .inner
                .slots
                .lock()
                .map_err(|_| HostError::Rpc(RpcError::internal("宿主状态锁已损坏")))?;
            let slot = slots
                .get_mut(plugin_id)
                .ok_or_else(|| HostError::NotFound(format!("插件 \"{plugin_id}\"")))?;
            slot.state = PluginLifecycleState::Deactivating;
            slot.active.take()
        };

        if let Some(session) = active {
            let _ = session
                .call(
                    METHOD_PLUGIN_DEACTIVATE,
                    serde_json::to_value(DeactivateParams::default()).unwrap_or(Value::Null),
                    grace,
                )
                .await;
            let _ = session
                .call(
                    METHOD_PLUGIN_SHUTDOWN,
                    serde_json::to_value(EmptyObject {}).unwrap_or(Value::Null),
                    grace,
                )
                .await;
            session.shutdown(grace).await;
        }

        if let Ok(mut slots) = self.inner.slots.lock()
            && let Some(slot) = slots.get_mut(plugin_id)
        {
            slot.state = PluginLifecycleState::Stopped;
            slot.starting = None;
        }
        Ok(())
    }

    /// 返回当前仍由宿主托管的活跃子进程 PID 列表（供关停与零残留测试校验）。
    pub fn active_process_ids(&self) -> Vec<u32> {
        let Ok(slots) = self.inner.slots.lock() else {
            return Vec::new();
        };
        slots
            .values()
            .filter_map(|slot| slot.active.as_ref().and_then(|s| s.pid))
            .collect()
    }

    /// 停止受理新请求并有界并发回收全部活跃及启动中插件会话。
    pub async fn shutdown_all(&self, grace: Duration) {
        self.inner.shutting_down.store(true, Ordering::Release);
        let deadline = Instant::now() + grace;

        let (sessions, starting): (Vec<(String, Arc<ActiveSession>)>, Vec<StartReceiver>) = {
            let Ok(mut slots) = self.inner.slots.lock() else {
                return;
            };
            let mut active_list = Vec::new();
            let mut starting_list = Vec::new();
            for (id, slot) in slots.iter_mut() {
                slot.state = PluginLifecycleState::Deactivating;
                if let Some(rx) = slot.starting.take() {
                    starting_list.push(rx);
                }
                if let Some(session) = slot.active.take() {
                    active_list.push((id.clone(), session));
                }
            }
            (active_list, starting_list)
        };

        // 并发关停所有活跃会话并共享同一截止期限，防止慢插件将总退出耗时成倍放大。
        let mut join_set = tokio::task::JoinSet::new();
        for (id, session) in sessions {
            let host = self.clone();
            join_set.spawn(async move {
                let rpc_grace = remaining(deadline).min(grace / 2);
                if !rpc_grace.is_zero() {
                    let _ = session
                        .call(
                            METHOD_PLUGIN_DEACTIVATE,
                            serde_json::to_value(DeactivateParams::default())
                                .unwrap_or(Value::Null),
                            rpc_grace,
                        )
                        .await;
                    let shutdown_rpc = remaining(deadline).min(rpc_grace);
                    if !shutdown_rpc.is_zero() {
                        let _ = session
                            .call(
                                METHOD_PLUGIN_SHUTDOWN,
                                serde_json::to_value(EmptyObject {}).unwrap_or(Value::Null),
                                shutdown_rpc,
                            )
                            .await;
                    }
                }
                session.shutdown(remaining(deadline)).await;
                if let Ok(mut slots) = host.inner.slots.lock()
                    && let Some(slot) = slots.get_mut(&id)
                {
                    slot.state = PluginLifecycleState::Stopped;
                }
            });
        }
        while join_set.join_next().await.is_some() {}

        // 等待已发起的启动任务收敛，确保关停期间刚拉起的子进程也被回收完毕。
        for mut rx in starting {
            let rem = remaining(deadline).max(Duration::from_millis(100));
            let wait_res = tokio::time::timeout(rem, async {
                loop {
                    if let Some(res) = rx.borrow().clone() {
                        return res;
                    }
                    if rx.changed().await.is_err() {
                        return Err(HostError::ShuttingDown);
                    }
                }
            })
            .await;
            if let Ok(Ok(late_session)) = wait_res {
                late_session.shutdown(Duration::from_millis(200)).await;
            }
        }

        if let Ok(mut slots) = self.inner.slots.lock() {
            for slot in slots.values_mut() {
                if matches!(slot.state, PluginLifecycleState::Deactivating) {
                    slot.state = PluginLifecycleState::Stopped;
                }
            }
        }
    }

    /// 合并同一插件的并发启动请求；单个等待者取消不会中断宿主托管的激活任务。
    async fn ensure_active(
        &self,
        plugin_id: &str,
        reason: String,
        timeout: Duration,
    ) -> Result<Arc<ActiveSession>, HostError> {
        if self.inner.shutting_down.load(Ordering::Acquire) {
            return Err(HostError::ShuttingDown);
        }
        let manifest = self
            .inner
            .registry
            .manifest(plugin_id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("插件 \"{plugin_id}\"")))?;

        let mut rx = {
            let mut slots = self
                .inner
                .slots
                .lock()
                .map_err(|_| HostError::Rpc(RpcError::internal("宿主状态锁已损坏")))?;
            let slot = slots.entry(plugin_id.to_owned()).or_default();

            if slot.disabled {
                return Err(HostError::Rpc(RpcError::service_unavailable(format!(
                    "插件 \"{plugin_id}\" 已禁用"
                ))));
            }
            if let Some(active) = slot.active.clone() {
                return Ok(active);
            }
            if let Some(existing_rx) = slot.starting.clone() {
                existing_rx
            } else {
                let (tx, rx) = watch::channel(None);
                slot.state = PluginLifecycleState::Starting;
                slot.starting = Some(rx.clone());

                let host = self.clone();
                let startup_timeout = timeout.max(Duration::from_secs(5));
                // 由宿主任务独立持有启动流程，确保某个调用者超时取消不会波及其他并发等待者。
                tokio::spawn(async move {
                    let result = host
                        .activate_new_session(manifest, reason, startup_timeout)
                        .await;
                    let target_id = match &result {
                        Ok(s) => s.plugin_id.clone(),
                        Err((_, pid)) => pid.clone(),
                    };
                    let final_result = match result {
                        Ok(session_wrap) => {
                            let late_shutdown = if let Ok(mut slots) = host.inner.slots.lock() {
                                let disabled = slots.get(&target_id).is_some_and(|s| s.disabled);
                                if host.inner.shutting_down.load(Ordering::Acquire) || disabled {
                                    if let Some(slot) = slots.get_mut(&target_id) {
                                        slot.state = if disabled {
                                            PluginLifecycleState::Disabled
                                        } else {
                                            PluginLifecycleState::Stopped
                                        };
                                        slot.active = None;
                                        slot.starting = None;
                                    }
                                    true
                                } else {
                                    if let Some(slot) = slots.get_mut(&target_id) {
                                        slot.state = PluginLifecycleState::Active;
                                        slot.activation_count =
                                            slot.activation_count.saturating_add(1);
                                        slot.active = Some(Arc::clone(&session_wrap.active));
                                        slot.starting = None;
                                    }
                                    false
                                }
                            } else {
                                host.inner.shutting_down.load(Ordering::Acquire)
                            };
                            if late_shutdown {
                                session_wrap
                                    .active
                                    .shutdown(Duration::from_millis(500))
                                    .await;
                                Err(HostError::ShuttingDown)
                            } else {
                                Ok(session_wrap.active)
                            }
                        }
                        Err((err, _)) => {
                            if let Ok(mut slots) = host.inner.slots.lock()
                                && let Some(slot) = slots.get_mut(&target_id)
                            {
                                slot.state = PluginLifecycleState::Failed(err.to_string());
                                slot.active = None;
                                slot.starting = None;
                            }
                            Err(err)
                        }
                    };
                    let _ = tx.send(Some(final_result));
                });

                rx
            }
        };

        let wait_fut = async move {
            loop {
                if let Some(res) = rx.borrow().clone() {
                    return res;
                }
                if rx.changed().await.is_err() {
                    return Err(HostError::Rpc(RpcError::session_closed("启动通知通道关闭")));
                }
            }
        };

        match tokio::time::timeout(timeout, wait_fut).await {
            Ok(res) => res,
            Err(_) => Err(HostError::Runtime(RuntimeError::Timeout {
                stage: "plugin.activate",
            })),
        }
    }

    async fn activate_new_session(
        &self,
        manifest: PluginManifest,
        reason: String,
        timeout: Duration,
    ) -> Result<ActivatedBundle, (HostError, String)> {
        let plugin_id = manifest.id.clone();
        let runtime = match &manifest.runtime {
            RuntimeKind::Builtin => self.inner.builtin_runtime.clone(),
            RuntimeKind::Process { .. } => self.inner.process_runtime.clone(),
        }
        .ok_or_else(|| {
            (
                HostError::RuntimeUnavailable(format!("插件 \"{plugin_id}\" 缺少对应运行时")),
                plugin_id.clone(),
            )
        })?;

        let seq = self.inner.next_session_id.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("s{seq}");
        let mut spec = match &manifest.runtime {
            RuntimeKind::Builtin => LaunchSpec::new(&plugin_id, &session_id, "builtin"),
            RuntimeKind::Process {
                executable,
                args,
                working_dir,
            } => {
                let mut s = LaunchSpec::new(&plugin_id, &session_id, executable);
                s.args = args.clone();
                s.working_dir = working_dir.clone();
                s
            }
        };
        spec.env.clear();

        let runtime_session = runtime
            .spawn(spec)
            .await
            .map_err(|err| (HostError::Runtime(err), plugin_id.clone()))?;

        let pid = runtime_session.process_id();
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let active = Arc::new(ActiveSession {
            session_id: session_id.clone(),
            pid,
            cmd_tx: cmd_tx.clone(),
        });

        let pump_host = self.clone();
        let pump_plugin_id = plugin_id.clone();
        tokio::spawn(run_session_pump(
            pump_host,
            pump_plugin_id,
            session_id,
            runtime_session,
            cmd_tx,
            cmd_rx,
        ));

        let deadline = Instant::now() + timeout;
        let init_params = serde_json::to_value(InitializeParams {
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            session: active.session_id.clone(),
            capabilities: vec![
                "view.render".to_owned(),
                "command.execute".to_owned(),
                "service.invoke".to_owned(),
            ],
        })
        .map_err(|err| {
            (
                HostError::Rpc(RpcError::internal(err.to_string())),
                plugin_id.clone(),
            )
        })?;

        let init_raw = match active
            .call(METHOD_PLUGIN_INITIALIZE, init_params, remaining(deadline))
            .await
        {
            Ok(raw) => raw,
            Err(err) => {
                active.shutdown(Duration::ZERO).await;
                return Err((err, plugin_id));
            }
        };
        let init: InitializeResult = match serde_json::from_value(init_raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                active.shutdown(Duration::ZERO).await;
                return Err((
                    HostError::Runtime(RuntimeError::ProtocolViolation(err.to_string())),
                    plugin_id,
                ));
            }
        };
        if init.plugin_id != plugin_id {
            active.shutdown(Duration::ZERO).await;
            return Err((
                HostError::Runtime(RuntimeError::IdentityMismatch {
                    expected: plugin_id.clone(),
                    actual: init.plugin_id,
                }),
                plugin_id,
            ));
        }

        let activate_params = serde_json::to_value(ActivateParams { reason }).map_err(|err| {
            (
                HostError::Rpc(RpcError::internal(err.to_string())),
                plugin_id.clone(),
            )
        })?;
        if let Err(err) = active
            .call(METHOD_PLUGIN_ACTIVATE, activate_params, remaining(deadline))
            .await
        {
            active.shutdown(Duration::ZERO).await;
            return Err((err, plugin_id));
        }

        Ok(ActivatedBundle { plugin_id, active })
    }
}

struct ActivatedBundle {
    plugin_id: String,
    active: Arc<ActiveSession>,
}

fn remaining(deadline: Instant) -> Duration {
    deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1))
}

async fn run_session_pump(
    host: PluginHost,
    plugin_id: String,
    session_id: String,
    mut session: Box<dyn RuntimeSession>,
    cmd_tx: mpsc::Sender<SessionCmd>,
    mut cmd_rx: mpsc::Receiver<SessionCmd>,
) {
    let mut ids = IdGenerator::new(Direction::Host);
    let mut in_flight: InFlightTable<oneshot::Sender<Result<Value, HostError>>> =
        InFlightTable::new(&session_id, Direction::Host, 64);

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(SessionCmd::Call { method, params, reply }) => {
                        let Some(id) = ids.next_id() else {
                            let _ = reply.send(Err(HostError::Rpc(RpcError::internal("请求 id 已耗尽"))));
                            continue;
                        };
                        if let Err(err) = in_flight.insert(id.clone(), reply) {
                            let _ = in_flight.remove(&id).map(|tx| tx.send(Err(HostError::Rpc(err))));
                            continue;
                        }
                        if let Err(err) = session.send(Message::Request(Request {
                            id: id.clone(),
                            method,
                            params,
                        })).await
                            && let Some(tx) = in_flight.remove(&id)
                        {
                            let _ = tx.send(Err(HostError::Runtime(err)));
                        }
                    }
                    Some(SessionCmd::SendRaw(msg)) => {
                        let _ = session.send(msg).await;
                    }
                    Some(SessionCmd::Shutdown { grace, done }) => {
                        let _ = session.terminate(grace).await;
                        fail_pending(&mut in_flight, "会话已关停");
                        let _ = done.send(());
                        break;
                    }
                    None => {
                        let _ = session.terminate(Duration::ZERO).await;
                        fail_pending(&mut in_flight, "会话句柄已释放");
                        break;
                    }
                }
            }
            maybe_evt = session.recv() => {
                match maybe_evt {
                    Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Response(resp)))) => {
                        if let Some(rid) = resp.id.as_request_id() {
                            if let Some(tx) = in_flight.complete(rid) {
                                let _ = tx.send(resp.into_result().map_err(HostError::Rpc));
                            }
                        } else {
                            in_flight.record_malformed_response();
                        }
                    }
                    Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Request(req)))) => {
                        // 反向请求异步派发，严禁阻塞本泵继续读取下游响应。
                        let rev_host = host.clone();
                        let rev_caller = plugin_id.clone();
                        let rev_tx = cmd_tx.clone();
                        tokio::spawn(async move {
                            let reply_id = req.id.clone();
                            let reply = handle_reverse_request(rev_host, rev_caller, req).await;
                            let resp = match reply {
                                Ok(val) => Response::ok(reply_id, val),
                                Err(err) => Response::err(ResponseId::Id(reply_id), err),
                            };
                            let _ = rev_tx.send(SessionCmd::SendRaw(Message::Response(resp))).await;
                        });
                    }
                    Some(RuntimeEvent::Frame(IncomingFrameClass::MalformedRequest { id, error })) => {
                        let _ = session.send(Message::Response(Response::err(id, error))).await;
                    }
                    Some(RuntimeEvent::Frame(IncomingFrameClass::MalformedResponse { .. })) => {
                        in_flight.record_malformed_response();
                    }
                    Some(RuntimeEvent::Frame(IncomingFrameClass::Message(Message::Notification(_)))) => {
                        in_flight.record_unknown_notification();
                    }
                    Some(RuntimeEvent::StderrLine(_)) => {}
                    Some(RuntimeEvent::ProtocolFault { reason }) => {
                        let _ = session.terminate(Duration::ZERO).await;
                        fail_pending(&mut in_flight, &reason);
                        mark_plugin_failed(&host, &plugin_id, reason);
                        break;
                    }
                    Some(RuntimeEvent::Exited(_)) | None => {
                        fail_pending(&mut in_flight, "插件会话已退出");
                        mark_plugin_stopped(&host, &plugin_id);
                        break;
                    }
                }
            }
        }
    }
}

async fn handle_reverse_request(
    host: PluginHost,
    caller_id: String,
    req: Request,
) -> Result<Value, RpcError> {
    if req.method != METHOD_SERVICE_INVOKE {
        return Err(RpcError::method_not_found(req.method));
    }
    let params: ServiceInvokeParams = serde_json::from_value(req.params)
        .map_err(|err| RpcError::invalid_params(err.to_string(), Some("params".to_owned())))?;
    let chain = CallChain::from_vec(params.call_chain);
    // 未指定预算仍按短请求处理，显式长任务也必须有上限，避免无限占用会话。
    let timeout = params
        .timeout_ms
        .map(|ms| Duration::from_millis(ms.min(330_000)))
        .unwrap_or(Duration::from_secs(10));
    host.invoke_service_internal(
        Some(&caller_id),
        &params.service,
        &params.requires,
        params.input,
        chain,
        timeout,
    )
    .await
    .map_err(|err| err.into_rpc_error(&params.service))
}

fn fail_pending(
    in_flight: &mut InFlightTable<oneshot::Sender<Result<Value, HostError>>>,
    reason: &str,
) {
    for (_, tx) in in_flight.drain() {
        let _ = tx.send(Err(HostError::Rpc(RpcError::session_closed(reason))));
    }
}

fn mark_plugin_failed(host: &PluginHost, plugin_id: &str, reason: String) {
    if let Ok(mut slots) = host.inner.slots.lock()
        && let Some(slot) = slots.get_mut(plugin_id)
    {
        slot.active = None;
        slot.starting = None;
        slot.state = PluginLifecycleState::Failed(reason);
    }
}

fn mark_plugin_stopped(host: &PluginHost, plugin_id: &str) {
    if let Ok(mut slots) = host.inner.slots.lock()
        && let Some(slot) = slots.get_mut(plugin_id)
    {
        slot.active = None;
        if !matches!(slot.state, PluginLifecycleState::Failed(_)) {
            slot.state = PluginLifecycleState::Stopped;
        }
    }
}
