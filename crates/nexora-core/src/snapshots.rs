//! 软件包快照数据契约、持久化错误分类及后台插件宿主桥接。
//!
//! UI 仅持有 [`PackagesHost`] 命令句柄与事件接收端，
//! 实际查询、升级检查、受确认写操作与关停均运行在独立的 `nexora-host` 后台线程中。

use async_channel::{Receiver, Sender, TrySendError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 默认软件包来源标识。
pub const DEFAULT_PACKAGES_SOURCE: &str = "npm";
/// npm 提供者稳定标识。
pub const PACKAGE_PROVIDER_NPM: &str = "npm";
/// pnpm 提供者稳定标识。
pub const PACKAGE_PROVIDER_PNPM: &str = "pnpm";
/// Cargo 提供者稳定标识。
pub const PACKAGE_PROVIDER_CARGO: &str = "cargo";
/// vcpkg 提供者稳定标识。
pub const PACKAGE_PROVIDER_VCPKG: &str = "vcpkg";
/// WinGet 提供者稳定标识。
pub const PACKAGE_PROVIDER_WINGET: &str = "winget";
/// 默认软件包作用域标识。
pub const DEFAULT_PACKAGES_SCOPE: &str = "global";

fn default_provider_npm() -> String {
    PACKAGE_PROVIDER_NPM.to_owned()
}

const HOST_QUEUE_CAPACITY: usize = 8;
const HOST_EVENTS_CAPACITY: usize = 32;
const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(45);
const DEFAULT_OUTDATED_TIMEOUT: Duration = Duration::from_secs(60);
// 覆盖最长 300 秒的工具执行时限，并为插件激活、探测和回包留出余量。
const DEFAULT_MUTATION_TIMEOUT: Duration = Duration::from_secs(330);

/// 已检测到的单个 npm / Node.js 安装路径元数据。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpmInstallation {
    /// 稳定安装标识（如 `"node:20.19.0:nodejs"` 或 `"pnpm:10.28.0"`）。
    pub id: String,
    /// 所属提供者标识（`"npm"` / `"pnpm"`；兼容旧版 v2 快照默认 `"npm"`）。
    #[serde(default = "default_provider_npm")]
    pub provider: String,
    /// 面向界面的简短展示名称。
    pub label: String,
    /// 关联 Node.js 版本（未知时为 `None`）。
    #[serde(default)]
    pub node_version: Option<String>,
    /// Node.js 可执行文件路径。
    #[serde(default)]
    pub node_bin: Option<String>,
    /// npm 可执行文件路径。
    #[serde(default)]
    pub npm_bin: Option<String>,
    /// npm 全局前缀目录。
    #[serde(default)]
    pub prefix: String,
    /// npm 全局 `node_modules` 目录。
    #[serde(default)]
    pub global_node_modules: String,
    /// 在 `PATH` 中的优先级索引（未命中 `PATH` 时为 `None`）。
    #[serde(default)]
    pub path_index: Option<u64>,
    /// 是否为当前 `PATH` 生效的首要实例。
    #[serde(default)]
    pub active: bool,
    /// 发现来源（`"path"` / `"discovered"` / `"extra_root"`）。
    #[serde(default)]
    pub source: String,
    /// 该前缀下已扫描到的全局包数量。
    #[serde(default)]
    pub package_count: usize,
}

/// 单个可持久化的软件包查询快照。
#[derive(Clone, Debug, PartialEq)]
pub struct PackageSnapshot {
    /// 来源标识（如 `"npm"`）。
    pub source: String,
    /// 作用域标识（如 `"global"`）。
    pub scope: String,
    /// 采集代次号（单调递增；落盘成功后以数据库确认代次为准）。
    pub generation: u64,
    /// 采集时刻（UTC 毫秒时间戳）。
    pub collected_at_ms: u64,
    /// 规范化表格行数据（每行必须含页内唯一非空字符串 `id`）。
    pub rows: Vec<Value>,
    /// 本次检测到的全部 npm 安装环境与路径列表。
    pub installations: Vec<NpmInstallation>,
    /// 局部降级警告列表（如 `"runtime_unavailable"`）。
    pub warnings: Vec<String>,
}

impl PackageSnapshot {
    /// 转换为 `nexora-ui-schema` 所需的分页表格 JSON 结构。
    pub fn to_table_payload_json(&self) -> Value {
        json!({
            "rows": self.rows,
            "installations": self.installations,
            "warnings": self.warnings,
            "next_cursor": null
        })
    }
}

/// 单个全局包的可升级版本检测结果。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageOutdatedEntry {
    /// 所属 npm 安装环境标识。
    pub installation_id: String,
    /// 包名。
    pub name: String,
    /// 当前安装版本。
    #[serde(default)]
    pub current: Option<String>,
    /// 语义范围推荐版本。
    #[serde(default)]
    pub wanted: Option<String>,
    /// 远端最新版本。
    #[serde(default)]
    pub latest: Option<String>,
}

/// 软件包写操作类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageMutationKind {
    /// 安装全局包。
    Install,
    /// 卸载全局包。
    Uninstall,
    /// 升级全局包。
    Upgrade,
}

/// 已获界面显式确认的 npm 全局包写操作请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageMutationRequest {
    /// 所属提供者标识（`"npm"` / `"pnpm"`）。
    pub provider: String,
    /// 操作类型。
    pub kind: PackageMutationKind,
    /// 目标安装环境标识。
    pub installation_id: String,
    /// 目标包管理器可执行文件路径。
    pub npm_bin: String,
    /// 包名或安装包规范（如 `typescript` 或 `@biomejs/biome@1.9.4`）。
    pub target: String,
    /// 升级目标版本（为空则升至 `latest`）。
    pub target_version: Option<String>,
}

/// 批量写操作中的单个目标包条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageBatchMutationItem {
    /// 所属提供者标识（`"npm"` / `"pnpm"`）。
    pub provider: String,
    /// 目标安装环境标识。
    pub installation_id: String,
    /// 目标包管理器可执行文件路径。
    pub npm_bin: String,
    /// 包名。
    pub name: String,
    /// 升级目标版本（卸载时忽略）。
    pub target_version: Option<String>,
}

/// 安全打开本地目录（校验目录存在后直接拉起文件管理器，禁止拼接 shell）。
pub fn open_local_directory(path: &std::path::Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("目录路径为空".to_owned());
    }
    let meta = std::fs::metadata(path).map_err(|err| format!("无法访问目录：{err}"))?;
    if !meta.is_dir() {
        return Err("目标路径不是文件夹".to_owned());
    }
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map_err(|err| format!("无法打开资源管理器：{err}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|err| format!("无法打开目录：{err}"))?;
        Ok(())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|err| format!("无法打开目录：{err}"))?;
        Ok(())
    }
}

/// 快照存储层错误分类（区分可重试、只读、损坏、未来版本与迁移失败）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotStorageError {
    /// 数据库 `user_version` 高于当前程序支持的版本；禁止写入与静默重建。
    FutureSchemaVersion { found: u32, supported: u32 },
    /// 数据库文件损坏或结构缺失；保留原文件等待人工恢复。
    Corrupted(String),
    /// 迁移失败并已回滚；若已生成升级前备份则附带备份位置。
    MigrationFailed {
        from: u32,
        to: u32,
        backup_path: Option<String>,
        detail: String,
    },
    /// 数据库忙或锁冲突（可重试）。
    RetryableBusy(String),
    /// 目录只读或空间不足导致无法持久化。
    ReadOnly(String),
    /// 待提交快照不满足约束（如缺少行 ID 或存在重复行 ID）。
    Validation(String),
    /// 其他底层 IO 错误。
    Io(String),
}

impl fmt::Display for SnapshotStorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FutureSchemaVersion { found, supported } => {
                write!(f, "数据库版本过新（v{found} > 支持的 v{supported}）")
            }
            Self::Corrupted(detail) => write!(f, "数据库已损坏或结构异常：{detail}"),
            Self::MigrationFailed {
                from,
                to,
                backup_path,
                detail,
            } => match backup_path {
                Some(path) => {
                    write!(
                        f,
                        "数据库迁移失败（v{from}→v{to}，已备份至 {path}）：{detail}"
                    )
                }
                None => write!(f, "数据库迁移失败（v{from}→v{to}）：{detail}"),
            },
            Self::RetryableBusy(detail) => write!(f, "数据库繁忙：{detail}"),
            Self::ReadOnly(detail) => write!(f, "数据库只读或不可写：{detail}"),
            Self::Validation(detail) => write!(f, "快照校验失败：{detail}"),
            Self::Io(detail) => write!(f, "数据库 IO 错误：{detail}"),
        }
    }
}

impl std::error::Error for SnapshotStorageError {}

/// 后台宿主执行软件包操作时的失败分类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageQueryError {
    /// 上游服务不可用（如 `-32001`）。
    ServiceUnavailable,
    /// 插件宿主通道已断开。
    Disconnected,
    /// 请求超时。
    Timeout,
    /// 宿主正在关停，停止受理新请求。
    ShuttingDown,
    /// 请求队列已满。
    Busy,
    /// 其他错误说明。
    Failed(String),
}

impl fmt::Display for PackageQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServiceUnavailable => f.write_str("采集服务不可用"),
            Self::Disconnected => f.write_str("插件宿主连接已断开"),
            Self::Timeout => f.write_str("请求超时"),
            Self::ShuttingDown => f.write_str("宿主正在关停"),
            Self::Busy => f.write_str("任务队列已满"),
            Self::Failed(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for PackageQueryError {}

/// 单次软件包采集回执（携代次号供 UI 丢弃乱序过期结果）。
#[derive(Clone, Debug)]
pub struct PackageQueryResult {
    /// 所属提供者标识（`"npm"` / `"pnpm"`）。
    pub provider: String,
    /// 对应的请求代次号。
    pub generation: u64,
    /// 完成时刻（UTC 毫秒时间戳）。
    pub collected_at_ms: u64,
    /// 查询结果或分类错误。
    pub payload: Result<PackageSnapshot, PackageQueryError>,
}

/// 面向 UI 的插件运行状态与配置能力摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginRuntimeInfo {
    /// 插件稳定标识。
    pub plugin_id: String,
    /// 可读名称。
    pub name: String,
    /// 插件版本。
    pub version: String,
    /// 插件分类（业务插件 / 提供者）。
    pub kind: crate::PluginKind,
    /// 用户配置的启用状态。
    pub enabled: bool,
    /// 生命周期状态键（`"standby"` / `"starting"` / `"active"` / `"deactivating"` / `"stopped"` / `"disabled"` / `"failed"`）。
    pub state_label: String,
    /// 启动或运行失败时的脱敏原因说明。
    pub failure_detail: Option<String>,
    /// 累计成功激活次数。
    pub activation_count: u64,
    /// 贡献的服务标识列表。
    pub services: Vec<String>,
    /// 是否支持独立网络代理配置。
    pub supports_proxy: bool,
    /// 是否支持用户自定义搜索目录。
    pub supports_custom_dirs: bool,
}

/// 后台宿主发往 UI 的统一软件包事件。
#[derive(Clone, Debug)]
pub enum PackageHostEvent {
    /// 插件列表或生命周期状态已更新。
    PluginsUpdated(Vec<PluginRuntimeInfo>),
    /// 全量列表刷新完成。
    Refreshed(PackageQueryResult),
    /// 可升级版本检查完成。
    OutdatedChecked {
        /// 所属提供者标识。
        provider: String,
        /// 请求代次号。
        generation: u64,
        /// 检查结果（包含最新条目与可选告警）。
        result: Result<(Vec<PackageOutdatedEntry>, Vec<String>), PackageQueryError>,
    },
    /// 后台即将调用单项命令，当前位置从 1 开始，不代表已完成数量。
    MutationStarted {
        provider: String,
        generation: u64,
        kind: PackageMutationKind,
        target: String,
        current: usize,
        total: usize,
    },
    /// 安装 / 升级 / 卸载写操作完成。
    MutationFinished {
        /// 所属提供者标识。
        provider: String,
        /// 请求代次号。
        generation: u64,
        /// 操作类型。
        kind: PackageMutationKind,
        /// 目标包名或规范。
        target: String,
        /// 目标安装环境标识。
        installation_id: String,
        /// 结果摘要或错误。
        result: Result<String, PackageQueryError>,
    },
    /// 批量升级或批量卸载完成。
    BatchMutationFinished {
        /// 所属提供者标识。
        provider: String,
        /// 请求代次号。
        generation: u64,
        /// 批量操作类型。
        kind: PackageMutationKind,
        /// 总目标数。
        total: usize,
        /// 成功数。
        succeeded: usize,
        /// 失败条目 `(包名, 错误说明)`。
        failed: Vec<(String, String)>,
        /// 成功条目的 `(installation_id, name)` 键，供 UI 精确清理勾选与旧升级角标。
        succeeded_keys: Vec<(String, String)>,
    },
}

/// 注入给后台宿主线程的软件包操作执行器契约。
pub trait PackageQueryExecutor: Send + Sync + 'static {
    /// 执行一次只读软件包查询并返回快照。
    fn query_packages(
        &self,
        provider: &str,
        generation: u64,
        timeout: Duration,
    ) -> Result<PackageSnapshot, PackageQueryError>;

    /// 检查指定（或全部）安装环境的可升级包版本。
    fn check_outdated(
        &self,
        _provider: &str,
        _installation_id: Option<&str>,
        _timeout: Duration,
    ) -> Result<(Vec<PackageOutdatedEntry>, Vec<String>), PackageQueryError> {
        Err(PackageQueryError::ServiceUnavailable)
    }

    /// 执行已获确认的全局包写操作。
    fn run_mutation(
        &self,
        _request: &PackageMutationRequest,
        _timeout: Duration,
    ) -> Result<String, PackageQueryError> {
        Err(PackageQueryError::ServiceUnavailable)
    }

    /// 通知底层宿主停止受理并回收子进程（必须可在请求进行中并发调用）。
    fn shutdown(&self, grace: Duration);

    /// 返回当前已登记插件的运行状态与能力快照。
    fn list_plugins(&self) -> Vec<PluginRuntimeInfo> {
        Vec::new()
    }

    /// 将最新插件配置（启停状态、代理与自定义目录）同步到底层宿主与提供者。
    fn apply_plugin_configs(
        &self,
        _configs: &std::collections::BTreeMap<String, crate::PluginSettings>,
    ) -> Vec<PluginRuntimeInfo> {
        self.list_plugins()
    }
}

enum HostRequest {
    ListPlugins,
    ApplyPluginConfigs(std::collections::BTreeMap<String, crate::PluginSettings>),
    Refresh {
        provider: String,
        generation: u64,
    },
    CheckOutdated {
        provider: String,
        generation: u64,
        installation_id: Option<String>,
    },
    Mutate {
        generation: u64,
        request: PackageMutationRequest,
    },
    BatchMutate {
        provider: String,
        generation: u64,
        kind: PackageMutationKind,
        items: Vec<PackageBatchMutationItem>,
    },
}

/// 交给 UI 线程使用的可克隆宿主命令句柄。
#[derive(Clone)]
pub struct PackagesHost {
    queue: Sender<HostRequest>,
    shutting_down: Arc<AtomicBool>,
}

impl PackagesHost {
    /// 请求刷新当前全部已登记插件的运行状态快照。
    pub fn request_list_plugins(&self) -> Result<(), PackageQueryError> {
        self.send(HostRequest::ListPlugins)
    }

    /// 推送最新插件配置到底层宿主与各提供者并回传更新后的状态列表。
    pub fn apply_plugin_configs(
        &self,
        configs: std::collections::BTreeMap<String, crate::PluginSettings>,
    ) -> Result<(), PackageQueryError> {
        self.send(HostRequest::ApplyPluginConfigs(configs))
    }

    /// 非阻塞提交一次按代次标记的软件包刷新请求。
    pub fn request_refresh(
        &self,
        provider: &str,
        generation: u64,
    ) -> Result<(), PackageQueryError> {
        self.send(HostRequest::Refresh {
            provider: provider.to_owned(),
            generation,
        })
    }

    /// 非阻塞提交一次可升级版本检查请求。
    pub fn request_check_outdated(
        &self,
        provider: &str,
        generation: u64,
        installation_id: Option<String>,
    ) -> Result<(), PackageQueryError> {
        self.send(HostRequest::CheckOutdated {
            provider: provider.to_owned(),
            generation,
            installation_id,
        })
    }

    /// 非阻塞提交一次已获用户确认的安装请求。
    pub fn request_install(
        &self,
        provider: &str,
        generation: u64,
        installation_id: String,
        npm_bin: String,
        spec: String,
    ) -> Result<(), PackageQueryError> {
        self.send(HostRequest::Mutate {
            generation,
            request: PackageMutationRequest {
                provider: provider.to_owned(),
                kind: PackageMutationKind::Install,
                installation_id,
                npm_bin,
                target: spec,
                target_version: None,
            },
        })
    }

    /// 非阻塞提交一次已获用户确认的卸载请求。
    pub fn request_uninstall(
        &self,
        provider: &str,
        generation: u64,
        installation_id: String,
        npm_bin: String,
        name: String,
    ) -> Result<(), PackageQueryError> {
        self.send(HostRequest::Mutate {
            generation,
            request: PackageMutationRequest {
                provider: provider.to_owned(),
                kind: PackageMutationKind::Uninstall,
                installation_id,
                npm_bin,
                target: name,
                target_version: None,
            },
        })
    }

    /// 非阻塞提交一次已获用户确认的升级请求。
    pub fn request_upgrade(
        &self,
        provider: &str,
        generation: u64,
        installation_id: String,
        npm_bin: String,
        name: String,
        target_version: Option<String>,
    ) -> Result<(), PackageQueryError> {
        self.send(HostRequest::Mutate {
            generation,
            request: PackageMutationRequest {
                provider: provider.to_owned(),
                kind: PackageMutationKind::Upgrade,
                installation_id,
                npm_bin,
                target: name,
                target_version,
            },
        })
    }

    /// 非阻塞提交一次已获用户确认的批量升级或批量卸载请求。
    pub fn request_batch_mutation(
        &self,
        provider: &str,
        generation: u64,
        kind: PackageMutationKind,
        items: Vec<PackageBatchMutationItem>,
    ) -> Result<(), PackageQueryError> {
        if items.is_empty() {
            return Err(PackageQueryError::Failed("未选择任何软件包".to_owned()));
        }
        self.send(HostRequest::BatchMutate {
            provider: provider.to_owned(),
            generation,
            kind,
            items,
        })
    }

    fn send(&self, req: HostRequest) -> Result<(), PackageQueryError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(PackageQueryError::ShuttingDown);
        }
        self.queue.try_send(req).map_err(|err| match err {
            TrySendError::Full(_) => PackageQueryError::Busy,
            TrySendError::Closed(_) => PackageQueryError::ShuttingDown,
        })
    }
}

/// 由应用入口持有的宿主后台线程所有权句柄。
pub struct PackagesHostWorker {
    queue: Sender<HostRequest>,
    events: Sender<PackageHostEvent>,
    shutting_down: Arc<AtomicBool>,
    executor: Arc<dyn PackageQueryExecutor>,
    handle: thread::JoinHandle<()>,
}

impl PackagesHostWorker {
    /// 停止受理新请求，触发底层宿主有界关停并等待工作线程退出。
    pub fn shutdown(self, grace: Duration) -> thread::Result<()> {
        self.shutting_down.store(true, Ordering::Release);
        self.queue.close();
        self.executor.shutdown(grace);
        self.events.close();
        self.handle.join()
    }
}

/// 启动独立 `nexora-host` 后台线程，返回命令句柄、事件接收端及关停句柄。
pub fn start_packages_host(
    executor: impl PackageQueryExecutor,
) -> io::Result<(PackagesHost, Receiver<PackageHostEvent>, PackagesHostWorker)> {
    let (queue, requests) = async_channel::bounded::<HostRequest>(HOST_QUEUE_CAPACITY);
    let (events, receiver) = async_channel::bounded::<PackageHostEvent>(HOST_EVENTS_CAPACITY);
    let shutting_down = Arc::new(AtomicBool::new(false));
    let executor: Arc<dyn PackageQueryExecutor> = Arc::new(executor);

    let worker_exec = Arc::clone(&executor);
    let worker_events = events.clone();
    let worker_stopping = Arc::clone(&shutting_down);
    let handle = thread::Builder::new()
        .name("nexora-host".into())
        .spawn(move || {
            // 单项与批量走同一上报路径，确保排队期间不提前显示“正在升级”。
            let execute = |request: &PackageMutationRequest, generation, current, total| {
                worker_events
                    .send_blocking(PackageHostEvent::MutationStarted {
                        provider: request.provider.clone(),
                        generation,
                        kind: request.kind,
                        target: request.target.clone(),
                        current,
                        total,
                    })
                    .map_err(|_| PackageQueryError::Disconnected)?;
                if worker_stopping.load(Ordering::Acquire) {
                    return Err(PackageQueryError::ShuttingDown);
                }
                worker_exec.run_mutation(request, DEFAULT_MUTATION_TIMEOUT)
            };
            while let Ok(req) = requests.recv_blocking() {
                if worker_stopping.load(Ordering::Acquire) {
                    break;
                }
                let event = match req {
                    HostRequest::ListPlugins => {
                        PackageHostEvent::PluginsUpdated(worker_exec.list_plugins())
                    }
                    HostRequest::ApplyPluginConfigs(configs) => {
                        PackageHostEvent::PluginsUpdated(worker_exec.apply_plugin_configs(&configs))
                    }
                    HostRequest::Refresh {
                        provider,
                        generation,
                    } => {
                        let payload = worker_exec.query_packages(
                            &provider,
                            generation,
                            DEFAULT_QUERY_TIMEOUT,
                        );
                        let collected_at_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64;
                        PackageHostEvent::Refreshed(PackageQueryResult {
                            provider,
                            generation,
                            collected_at_ms,
                            payload,
                        })
                    }
                    HostRequest::CheckOutdated {
                        provider,
                        generation,
                        installation_id,
                    } => {
                        let result = worker_exec.check_outdated(
                            &provider,
                            installation_id.as_deref(),
                            DEFAULT_OUTDATED_TIMEOUT,
                        );
                        PackageHostEvent::OutdatedChecked {
                            provider,
                            generation,
                            result,
                        }
                    }
                    HostRequest::Mutate {
                        generation,
                        request,
                    } => {
                        let result = execute(&request, generation, 1, 1);
                        PackageHostEvent::MutationFinished {
                            provider: request.provider,
                            generation,
                            kind: request.kind,
                            target: request.target,
                            installation_id: request.installation_id,
                            result,
                        }
                    }
                    HostRequest::BatchMutate {
                        provider,
                        generation,
                        kind,
                        items,
                    } => {
                        let total = items.len();
                        let mut succeeded = 0usize;
                        let mut failed = Vec::new();
                        let mut succeeded_keys = Vec::new();
                        for (idx, item) in items.iter().enumerate() {
                            if worker_stopping.load(Ordering::Acquire) {
                                for remain in &items[idx..] {
                                    failed.push((remain.name.clone(), "宿主正在关停".to_owned()));
                                }
                                break;
                            }
                            let req = PackageMutationRequest {
                                provider: item.provider.clone(),
                                kind,
                                installation_id: item.installation_id.clone(),
                                npm_bin: item.npm_bin.clone(),
                                target: item.name.clone(),
                                target_version: item.target_version.clone(),
                            };
                            match execute(&req, generation, idx + 1, total) {
                                Ok(_) => {
                                    succeeded += 1;
                                    succeeded_keys
                                        .push((item.installation_id.clone(), item.name.clone()));
                                }
                                Err(err) => {
                                    failed.push((item.name.clone(), err.to_string()));
                                }
                            }
                        }
                        PackageHostEvent::BatchMutationFinished {
                            provider,
                            generation,
                            kind,
                            total,
                            succeeded,
                            failed,
                            succeeded_keys,
                        }
                    }
                };
                if worker_events.send_blocking(event).is_err() {
                    break;
                }
            }
        })?;

    Ok((
        PackagesHost {
            queue: queue.clone(),
            shutting_down: Arc::clone(&shutting_down),
        },
        receiver,
        PackagesHostWorker {
            queue,
            events,
            shutting_down,
            executor,
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    struct BlockingExecutor {
        entered_tx: mpsc::Sender<()>,
        release_rx: std::sync::Mutex<Option<mpsc::Receiver<()>>>,
        release_tx: std::sync::Mutex<Option<mpsc::Sender<()>>>,
        shutdown_called: AtomicBool,
        fail_next: AtomicBool,
    }

    impl PackageQueryExecutor for BlockingExecutor {
        fn query_packages(
            &self,
            provider: &str,
            generation: u64,
            _timeout: Duration,
        ) -> Result<PackageSnapshot, PackageQueryError> {
            if self.fail_next.load(Ordering::Acquire) {
                return Err(PackageQueryError::Disconnected);
            }
            let _ = self.entered_tx.send(());
            if let Ok(mut guard) = self.release_rx.lock()
                && let Some(rx) = guard.take()
            {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            if self.shutdown_called.load(Ordering::Acquire) {
                return Err(PackageQueryError::ShuttingDown);
            }
            Ok(PackageSnapshot {
                source: provider.to_owned(),
                scope: DEFAULT_PACKAGES_SCOPE.to_owned(),
                generation,
                collected_at_ms: 42,
                rows: Vec::new(),
                installations: Vec::new(),
                warnings: Vec::new(),
            })
        }

        fn shutdown(&self, _grace: Duration) {
            self.shutdown_called.store(true, Ordering::Release);
            if let Ok(mut guard) = self.release_tx.lock() {
                let _ = guard.take();
            }
        }
    }

    #[test]
    fn host_bridge_reports_busy_and_disconnect_errors_without_blocking() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (host, events, worker) = start_packages_host(BlockingExecutor {
            entered_tx,
            release_rx: std::sync::Mutex::new(Some(release_rx)),
            release_tx: std::sync::Mutex::new(Some(release_tx)),
            shutdown_called: AtomicBool::new(false),
            fail_next: AtomicBool::new(true),
        })
        .unwrap();

        host.request_refresh(PACKAGE_PROVIDER_NPM, 1).unwrap();
        let PackageHostEvent::Refreshed(result) = events.recv_blocking().unwrap() else {
            panic!("预期 Refreshed 事件");
        };
        assert_eq!(result.provider, PACKAGE_PROVIDER_NPM);
        assert_eq!(result.generation, 1);
        assert_eq!(result.payload, Err(PackageQueryError::Disconnected));
        assert!(entered_rx.try_recv().is_err());
        worker.shutdown(Duration::from_millis(200)).unwrap();
        assert_eq!(
            host.request_refresh(PACKAGE_PROVIDER_NPM, 2),
            Err(PackageQueryError::ShuttingDown)
        );
    }

    #[test]
    fn host_bridge_rejects_full_queue_and_shuts_down_while_query_in_flight() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (host, _events, worker) = start_packages_host(BlockingExecutor {
            entered_tx,
            release_rx: std::sync::Mutex::new(Some(release_rx)),
            release_tx: std::sync::Mutex::new(Some(release_tx)),
            shutdown_called: AtomicBool::new(false),
            fail_next: AtomicBool::new(false),
        })
        .unwrap();

        host.request_refresh(PACKAGE_PROVIDER_NPM, 1).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        for generation in 2..=HOST_QUEUE_CAPACITY as u64 + 1 {
            host.request_refresh(PACKAGE_PROVIDER_NPM, generation)
                .unwrap();
        }
        assert_eq!(
            host.request_refresh(PACKAGE_PROVIDER_NPM, 99),
            Err(PackageQueryError::Busy)
        );

        let start = Instant::now();
        worker.shutdown(Duration::from_millis(300)).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "关停应在有界时间内结束，实际 {:?}",
            start.elapsed()
        );
    }

    struct PartialBatchExecutor;

    impl PackageQueryExecutor for PartialBatchExecutor {
        fn query_packages(
            &self,
            _provider: &str,
            _generation: u64,
            _timeout: Duration,
        ) -> Result<PackageSnapshot, PackageQueryError> {
            Err(PackageQueryError::ServiceUnavailable)
        }

        fn run_mutation(
            &self,
            request: &PackageMutationRequest,
            _timeout: Duration,
        ) -> Result<String, PackageQueryError> {
            if request.target == "bad-pkg" {
                Err(PackageQueryError::Failed("permission denied".to_owned()))
            } else {
                Ok("ok".to_owned())
            }
        }

        fn shutdown(&self, _grace: Duration) {}
    }

    #[test]
    fn single_upgrade_reports_target_before_completion() {
        let (host, events, worker) = start_packages_host(PartialBatchExecutor).unwrap();
        host.request_upgrade(
            "npm",
            3,
            "node".into(),
            "npm.cmd".into(),
            "tree-sitter-cli".into(),
            None,
        )
        .unwrap();
        assert!(
            matches!(events.recv_blocking().unwrap(),PackageHostEvent::MutationStarted {target, generation:3, current:1,total:1,..} if target=="tree-sitter-cli")
        );
        assert!(matches!(
            events.recv_blocking().unwrap(),
            PackageHostEvent::MutationFinished {
                generation: 3,
                result: Ok(_),
                ..
            }
        ));
        worker.shutdown(Duration::from_millis(200)).unwrap();
    }

    #[test]
    fn host_bridge_aggregates_partial_batch_mutation_results() {
        let (host, events, worker) = start_packages_host(PartialBatchExecutor).unwrap();
        let items = vec![
            PackageBatchMutationItem {
                provider: PACKAGE_PROVIDER_PNPM.to_owned(),
                installation_id: "pnpm:10.28.0".to_owned(),
                npm_bin: "pnpm.cmd".to_owned(),
                name: "typescript".to_owned(),
                target_version: Some("5.9.0".to_owned()),
            },
            PackageBatchMutationItem {
                provider: PACKAGE_PROVIDER_PNPM.to_owned(),
                installation_id: "pnpm:10.28.0".to_owned(),
                npm_bin: "pnpm.cmd".to_owned(),
                name: "bad-pkg".to_owned(),
                target_version: None,
            },
        ];
        host.request_batch_mutation(
            PACKAGE_PROVIDER_PNPM,
            7,
            PackageMutationKind::Upgrade,
            items,
        )
        .unwrap();
        for (index, expected) in ["typescript", "bad-pkg"].iter().enumerate() {
            let PackageHostEvent::MutationStarted {
                provider,
                generation,
                kind,
                target,
                current,
                total,
            } = events.recv_blocking().unwrap()
            else {
                panic!("预期逐项启动通知")
            };
            assert_eq!(provider, PACKAGE_PROVIDER_PNPM);
            assert_eq!(generation, 7);
            assert_eq!(kind, PackageMutationKind::Upgrade);
            assert_eq!(target, *expected);
            assert_eq!((current, total), (index + 1, 2));
        }
        let PackageHostEvent::BatchMutationFinished {
            provider,
            generation,
            kind,
            total,
            succeeded,
            failed,
            succeeded_keys,
        } = events.recv_blocking().unwrap()
        else {
            panic!("预期 BatchMutationFinished");
        };
        assert_eq!(provider, PACKAGE_PROVIDER_PNPM);
        assert_eq!(generation, 7);
        assert_eq!(kind, PackageMutationKind::Upgrade);
        assert_eq!(total, 2);
        assert_eq!(succeeded, 1);
        assert_eq!(
            succeeded_keys,
            vec![("pnpm:10.28.0".to_owned(), "typescript".to_owned())]
        );
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "bad-pkg");
        worker.shutdown(Duration::from_millis(200)).unwrap();
    }
}
