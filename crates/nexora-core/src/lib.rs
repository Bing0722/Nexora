//! 内置工作站命令、插件注册表与安全自更新协调。UI 只提交意图，本地 IO 与网络更新分别由独立后台线程持有。
mod registry;
mod releases;
mod snapshots;
mod updater;

pub use async_channel::Receiver;
use async_channel::{Sender, TrySendError};
pub use registry::{
    CommandContribution, PluginKind, PluginManifest, PluginRegistry, RegistryError, RuntimeKind,
    ServiceContribution, ServiceRoute, ViewContribution,
};
pub use releases::{REPOSITORY, Release, ReleaseInfo, UpdateWorker, Updates, start_updates};
pub use snapshots::{
    DEFAULT_PACKAGES_SCOPE, DEFAULT_PACKAGES_SOURCE, NpmInstallation, PACKAGE_PROVIDER_CARGO,
    PACKAGE_PROVIDER_NPM, PACKAGE_PROVIDER_PNPM, PACKAGE_PROVIDER_VCPKG, PACKAGE_PROVIDER_WINGET,
    PackageBatchMutationItem, PackageHostEvent, PackageMutationKind, PackageMutationRequest,
    PackageOutdatedEntry, PackageQueryError, PackageQueryExecutor, PackageQueryResult,
    PackageSnapshot, PackagesHost, PackagesHostWorker, PluginRuntimeInfo, SnapshotStorageError,
    open_local_directory, start_packages_host,
};
use std::{collections::BTreeMap, io, thread, time::SystemTime};
pub use updater::{PendingInstall, UpdateFailure, cleanup_stale_updates};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Packages,
    Plugins,
    Tasks,
    Logs,
    Settings,
}

impl Page {
    pub fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Packages => "packages",
            Self::Plugins => "plugins",
            Self::Tasks => "tasks",
            Self::Logs => "logs",
            Self::Settings => "settings",
        }
    }
}

/// 内置语义主题预设标识。纯数据枚举，具体调色由 UI 主题引擎派生。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreset {
    /// 跟随系统浅色或深色外观，分别映射到 `Frost` 或 `Obsidian`。
    System,
    /// 深碳黑曜石（默认主题）。
    #[default]
    Obsidian,
    /// 极光深海青。
    Aurora,
    /// 云霜瓷白（浅色主题）。
    Frost,
    /// 暮紫晶境。
    Amethyst,
    /// 暖砂晨曦（浅色主题）。
    Sand,
}

impl ThemePreset {
    /// 全部主题预设，按设置面板展示顺序排列。
    pub const ALL: [Self; 6] = [
        Self::System,
        Self::Obsidian,
        Self::Aurora,
        Self::Frost,
        Self::Amethyst,
        Self::Sand,
    ];

    /// 返回写入 `settings.toml` 的稳定标识。
    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Obsidian => "obsidian",
            Self::Aurora => "aurora",
            Self::Frost => "frost",
            Self::Amethyst => "amethyst",
            Self::Sand => "sand",
        }
    }

    /// 解析配置中的主题标识，向后兼容旧版 `"dark"` 与 `"light"`。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "obsidian" | "dark" => Some(Self::Obsidian),
            "aurora" => Some(Self::Aurora),
            "frost" | "light" => Some(Self::Frost),
            "amethyst" => Some(Self::Amethyst),
            "sand" => Some(Self::Sand),
            _ => None,
        }
    }
}

/// 窗口与表面材质样式。具体合成能力由平台后端与 UI 材质层决定。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackdropStyle {
    /// 液态玻璃（默认材质）：主卡片斜向折射高光，浮层保持高密度磨砂。
    #[default]
    LiquidGlass,
    /// 半透明磨砂亚克力材质。
    Acrylic,
    /// Windows 11 原生云母材质。
    Mica,
    /// Windows 11 深层云母材质。
    MicaAlt,
    /// 纯色不透明基线材质。
    Opaque,
}

impl BackdropStyle {
    /// 全部材质选项，按设置面板分段控件顺序排列。
    pub const ALL: [Self; 5] = [
        Self::LiquidGlass,
        Self::Acrylic,
        Self::Mica,
        Self::MicaAlt,
        Self::Opaque,
    ];

    /// 返回写入 `settings.toml` 的稳定标识。
    pub fn id(self) -> &'static str {
        match self {
            Self::LiquidGlass => "liquid-glass",
            Self::Acrylic => "acrylic",
            Self::Mica => "mica",
            Self::MicaAlt => "mica-alt",
            Self::Opaque => "opaque",
        }
    }

    /// 解析配置中的材质标识。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "liquid-glass" => Some(Self::LiquidGlass),
            "acrylic" => Some(Self::Acrylic),
            "mica" => Some(Self::Mica),
            "mica-alt" => Some(Self::MicaAlt),
            "opaque" => Some(Self::Opaque),
            _ => None,
        }
    }
}

/// 应用内通知显示方位。纯数据枚举，具体锚点由 UI 层映射。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastPlacement {
    TopLeft,
    TopCenter,
    #[default]
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl ToastPlacement {
    /// 全部通知方位，按设置面板分段控件顺序排列。
    pub const ALL: [Self; 6] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    /// 返回写入 `settings.toml` 的稳定标识。
    pub fn id(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopCenter => "top-center",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomCenter => "bottom-center",
            Self::BottomRight => "bottom-right",
        }
    }

    /// 解析配置中的通知方位标识。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "top-left" => Some(Self::TopLeft),
            "top-center" => Some(Self::TopCenter),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-center" => Some(Self::BottomCenter),
            "bottom-right" => Some(Self::BottomRight),
            _ => None,
        }
    }

    /// 对应 `ALL` 中的索引。
    pub fn index(self) -> usize {
        match self {
            Self::TopLeft => 0,
            Self::TopCenter => 1,
            Self::TopRight => 2,
            Self::BottomLeft => 3,
            Self::BottomCenter => 4,
            Self::BottomRight => 5,
        }
    }

    /// 从索引还原方位，越界时回落为默认右上角。
    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }
}

/// 单个插件的可持久化用户配置（启停状态、网络代理与自定义搜索目录）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSettings {
    /// 是否启用该插件（默认启用）。
    pub enabled: bool,
    /// 可选网络代理地址（仅允许 `http://` / `https://` / `socks5://` / `socks5h://`，禁止内嵌账号密码）。
    pub proxy: Option<String>,
    /// 用户显式指定的额外本地目录列表（自动去重并忽略空白项）。
    pub custom_dirs: Vec<String>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            proxy: None,
            custom_dirs: Vec::new(),
        }
    }
}

/// 校验插件网络代理地址；空白返回 `Ok(None)`，拒绝内嵌凭据或非法协议。
pub fn validate_proxy_url(raw: &str) -> Result<Option<String>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 256 {
        return Err("代理地址过长（最多 256 个字符）");
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("代理地址不能包含空白或控制字符");
    }
    if trimmed.contains('@') {
        return Err("代理地址暂不支持内嵌账号密码");
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("socks5://"))
        .or_else(|| trimmed.strip_prefix("socks5h://"))
        .ok_or("代理地址需以 http://、https://、socks5:// 或 socks5h:// 开头")?;
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err("代理地址缺少主机名");
    }
    Ok(Some(trimmed.to_owned()))
}

/// 规范化自定义目录列表（去除首尾空白、过滤非法控制字符并按原顺序去重）。
pub fn normalize_custom_dirs(dirs: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in dirs {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.contains('\0')
            || trimmed.contains('\r')
            || trimmed.contains('\n')
        {
            continue;
        }
        let already = out.iter().any(|existing: &String| {
            if cfg!(windows) {
                existing.eq_ignore_ascii_case(trimmed)
            } else {
                existing == trimmed
            }
        });
        if !already {
            out.push(trimmed.to_owned());
        }
        if out.len() >= 32 {
            break;
        }
    }
    out
}

/// 工作站会话与便携配置共用的用户偏好快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub theme: ThemePreset,
    pub backdrop: BackdropStyle,
    pub english: bool,
    pub toast_placement: ToastPlacement,
    pub auto_check_updates: bool,
    pub auto_download_updates: bool,
    /// 按插件 ID 索引的独立插件配置（仅保存非默认项）。
    pub plugins: BTreeMap<String, PluginSettings>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemePreset::default(),
            backdrop: BackdropStyle::default(),
            english: false,
            toast_placement: ToastPlacement::default(),
            auto_check_updates: true,
            auto_download_updates: false,
            plugins: BTreeMap::new(),
        }
    }
}

impl Preferences {
    /// 读取指定插件的配置；未单独配置时返回默认值。
    pub fn plugin_settings(&self, plugin_id: &str) -> PluginSettings {
        self.plugins.get(plugin_id).cloned().unwrap_or_default()
    }

    /// 判断指定插件当前是否处于启用状态。
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.plugins.get(plugin_id).is_none_or(|cfg| cfg.enabled)
    }

    /// 规范化并写入单个插件配置；若与默认状态一致则移除冗余条目。
    pub fn set_plugin_settings(&mut self, plugin_id: &str, mut settings: PluginSettings) {
        settings.custom_dirs = normalize_custom_dirs(settings.custom_dirs);
        settings.proxy = settings
            .proxy
            .and_then(|p| validate_proxy_url(&p).ok().flatten());
        if settings == PluginSettings::default() {
            self.plugins.remove(plugin_id);
        } else {
            self.plugins.insert(plugin_id.to_owned(), settings);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    Package(PackageMutationKind, String),
    Update(String),
    UpdateStopped,
    UpdateCheck,
    PackageCheck,
    Refresh,
}
impl Activity {
    pub fn is_task(&self) -> bool {
        matches!(self, Self::Package(..) | Self::Update(_))
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// 只记录已经结束的操作，绝不再次执行。
    Record(Activity, bool),
    Load,
    Save(Preferences),
    Check,
    /// 按指定视图代次号加载便携目录 `./views/packages.json` 声明式视图。
    LoadViewSchema(u64),
    /// 从 `./state.db` 加载指定来源最近一次已提交的软件包快照。
    LoadPackageSnapshot(&'static str),
    /// 将指定代次的软件包快照事务性写入 `./state.db`。
    SavePackageSnapshot(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}
impl Job {
    pub fn level(&self, success: bool) -> Level {
        if success {
            Level::Info
        } else if matches!(
            self,
            Self::LoadPackageSnapshot(_)
                | Self::SavePackageSnapshot(_)
                | Self::Record(
                    Activity::UpdateCheck | Activity::PackageCheck | Activity::Refresh,
                    _
                )
        ) {
            Level::Warning
        } else {
            Level::Error
        }
    }
    pub fn code(&self) -> &'static str {
        use PackageMutationKind::*;
        match self {
            Self::Record(activity, _) => match activity {
                Activity::Package(Install, _) => "package.install",
                Activity::Package(Upgrade, _) => "package.upgrade",
                Activity::Package(Uninstall, _) => "package.uninstall",
                Activity::Update(_) => "update.prepare",
                Activity::UpdateStopped => "update.stopped",
                Activity::UpdateCheck => "update.check",
                Activity::PackageCheck => "package.check",
                Activity::Refresh => "package.refresh",
            },
            Self::Load => "settings.load",
            Self::Save(_) => "settings.save",
            Self::Check => "portable.check",
            Self::LoadViewSchema(_) => "view.schema.load",
            Self::LoadPackageSnapshot(_) => "snapshot.load",
            Self::SavePackageSnapshot(_) => "snapshot.save",
        }
    }
}
#[derive(Debug, Clone)]
pub enum Command {
    Open(Page),
    Run(Job),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Receipt {
    Opened(Page),
    Queued(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    UnknownPage,
    Busy,
    Stopped,
}

#[derive(Debug)]
pub enum Event {
    Recorded {
        id: u64,
        logged: bool,
    },
    Started(u64, Job),
    Finished {
        id: u64,
        job: Job,
        at: SystemTime,
        result: io::Result<Preferences>,
        logged: bool,
    },
    /// 声明式视图 JSON 读取完成回执（携代次号供 UI 丢弃过期结果）。
    ViewSchemaLoaded {
        id: u64,
        generation: u64,
        at: SystemTime,
        raw_json: io::Result<Option<String>>,
        logged: bool,
    },
    /// 启动时从 `./state.db` 加载缓存软件包快照的回执。
    PackageSnapshotLoaded {
        id: u64,
        source: &'static str,
        at: SystemTime,
        result: Result<Option<PackageSnapshot>, SnapshotStorageError>,
        logged: bool,
    },
    /// 相同内容直接返回已提交代次。
    SnapshotReused {
        source: String,
        generation: u64,
        committed: u64,
    },
    /// 软件包快照事务性提交结果。
    PackageSnapshotSaved {
        id: u64,
        source: String,
        generation: u64,
        at: SystemTime,
        result: Result<u64, SnapshotStorageError>,
        logged: bool,
    },
}

pub trait Storage: Send + 'static {
    fn load(&mut self) -> io::Result<Preferences>;
    fn save(&mut self, settings: Preferences) -> io::Result<()>;
    fn check(&mut self) -> io::Result<()>;
    /// 仅接收类型化事件，禁止把磁盘路径或设置内容写入日志。
    fn record(&mut self, at: SystemTime, job: Job, success: bool) -> io::Result<()>;
    /// 读取便携根目录 `views/<view_id>.json` 声明式视图；不存在时返回 `Ok(None)`。
    fn load_view_schema(&mut self, _view_id: &str) -> io::Result<Option<String>> {
        Ok(None)
    }
    /// 从 `./state.db` 加载最新可见软件包快照；数据库不存在时返回 `Ok(None)`。
    fn load_package_snapshot(&mut self) -> Result<Option<PackageSnapshot>, SnapshotStorageError> {
        Ok(None)
    }
    /// 从 `./state.db` 按指定提供者来源加载最新可见软件包快照。
    fn load_package_snapshot_for(
        &mut self,
        _source: &str,
    ) -> Result<Option<PackageSnapshot>, SnapshotStorageError> {
        self.load_package_snapshot()
    }
    /// 事务性写入软件包快照并在提交成功后返回确认代次号。
    fn save_package_snapshot(
        &mut self,
        _snapshot: &PackageSnapshot,
    ) -> Result<u64, SnapshotStorageError> {
        Err(SnapshotStorageError::ReadOnly(
            "快照持久化未启用".to_owned(),
        ))
    }
    /// 在工作线程排空全部已入队作业后安全关闭底层连接。
    fn close(&mut self) {}
}

struct WorkItem {
    id: u64,
    job: Job,
    snapshot: Option<PackageSnapshot>,
}

pub struct Commands {
    pages: Vec<Page>,
    queue: Sender<WorkItem>,
    next: u64,
}

impl Commands {
    pub fn register(&mut self, page: Page) -> bool {
        if self.pages.iter().any(|p| p.id() == page.id()) {
            return false;
        }
        self.pages.push(page);
        true
    }
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    pub fn dispatch(&mut self, command: Command) -> Result<Receipt, Rejected> {
        match command {
            Command::Open(page) if self.pages.contains(&page) => Ok(Receipt::Opened(page)),
            Command::Open(_) => Err(Rejected::UnknownPage),
            Command::Run(job) => self.enqueue(job, None),
        }
    }

    /// 将软件包快照提交给单写入者 IO 线程串行持久化。
    pub fn save_package_snapshot(
        &mut self,
        snapshot: PackageSnapshot,
    ) -> Result<Receipt, Rejected> {
        let generation = snapshot.generation;
        self.enqueue(Job::SavePackageSnapshot(generation), Some(snapshot))
    }

    fn enqueue(
        &mut self,
        job: Job,
        snapshot: Option<PackageSnapshot>,
    ) -> Result<Receipt, Rejected> {
        let id = self.next;
        self.queue
            .try_send(WorkItem { id, job, snapshot })
            .map_err(|err| match err {
                TrySendError::Full(_) => Rejected::Busy,
                TrySendError::Closed(_) => Rejected::Stopped,
            })?;
        self.next += 1;
        Ok(Receipt::Queued(id))
    }
}

/// 入口在 GUI 事件循环返回后调用 shutdown，保存队列不会因窗口关闭而丢失。
pub struct Worker {
    queue: Sender<WorkItem>,
    events: Sender<Event>,
    handle: thread::JoinHandle<()>,
}

impl Worker {
    pub fn shutdown(self) -> thread::Result<()> {
        self.queue.close();
        // 事件循环已结束，解除可能被满事件队列阻塞的发送者。
        self.events.close();
        self.handle.join()
    }
}

/// 只比较持久化内容，扫描时间和请求代次属于本次刷新。
fn same_content(a: &PackageSnapshot, b: &PackageSnapshot) -> bool {
    a.source == b.source
        && a.scope == b.scope
        && a.rows == b.rows
        && a.installations == b.installations
        && a.warnings == b.warnings
}

pub fn start(mut storage: impl Storage) -> io::Result<(Commands, Receiver<Event>, Worker)> {
    let (queue, jobs) = async_channel::bounded::<WorkItem>(64);
    let (events, receiver) = async_channel::bounded(128);
    let output = events.clone();
    let handle = thread::Builder::new()
        .name("nexora-io".into())
        .spawn(move || {
            let mut saved = BTreeMap::<(String, String), PackageSnapshot>::new();
            let mut current = Preferences::default();
            while let Ok(item) = jobs.recv_blocking() {
                let id = item.id;
                let job = item.job;
                if let Job::Record(_, success) = job {
                    let logged = storage.record(SystemTime::now(), job, success).is_ok();
                    let _ = output.send_blocking(Event::Recorded { id, logged });
                    continue;
                }
                let _ = output.send_blocking(Event::Started(id, job.clone()));
                match job.clone() {
                    Job::Record(..) => unreachable!(),
                    Job::LoadViewSchema(generation) => {
                        let raw_json = storage.load_view_schema("packages");
                        let at = SystemTime::now();
                        let logged = storage.record(at, job, raw_json.is_ok()).is_ok();
                        let _ = output.send_blocking(Event::ViewSchemaLoaded {
                            id,
                            generation,
                            at,
                            raw_json,
                            logged,
                        });
                    }
                    Job::LoadPackageSnapshot(source) => {
                        let result = storage.load_package_snapshot_for(source);
                        if let Ok(Some(s)) = &result {
                            saved.insert((s.source.clone(), s.scope.clone()), s.clone());
                        }
                        let at = SystemTime::now();
                        let logged = storage.record(at, job, result.is_ok()).is_ok();
                        let _ = output.send_blocking(Event::PackageSnapshotLoaded {
                            id,
                            source,
                            at,
                            result,
                            logged,
                        });
                    }
                    Job::SavePackageSnapshot(generation) => {
                        let source = item
                            .snapshot
                            .as_ref()
                            .map(|s| s.source.clone())
                            .unwrap_or_else(|| DEFAULT_PACKAGES_SOURCE.to_owned());
                        let result = match item.snapshot.as_ref() {
                            Some(snapshot) => {
                                let key = (source.clone(), snapshot.scope.clone());
                                if let Some(old) =
                                    saved.get(&key).filter(|old| same_content(old, snapshot))
                                {
                                    let _ = output.send_blocking(Event::SnapshotReused {
                                        source,
                                        generation,
                                        committed: old.generation,
                                    });
                                    continue;
                                }
                                // 串行队列以事务成功为准，失败后相同内容仍须重试。
                                let result = storage.save_package_snapshot(snapshot);
                                if let Ok(committed) = &result
                                    && let Some(mut s) = item.snapshot
                                {
                                    s.generation = *committed;
                                    saved.insert(key, s);
                                }
                                result
                            }
                            None => Err(SnapshotStorageError::Validation(
                                "缺少待保存的快照载荷".to_owned(),
                            )),
                        };
                        let at = SystemTime::now();
                        let logged = storage.record(at, job, result.is_ok()).is_ok();
                        let _ = output.send_blocking(Event::PackageSnapshotSaved {
                            id,
                            source,
                            generation,
                            at,
                            result,
                            logged,
                        });
                    }
                    Job::Load | Job::Save(_) | Job::Check => {
                        let result = match job.clone() {
                            Job::Load => storage.load(),
                            Job::Save(p) => storage.save(p.clone()).map(|_| p),
                            Job::Check => storage.check().map(|_| current.clone()),
                            _ => unreachable!(),
                        };
                        if let Ok(p) = result.as_ref() {
                            current = p.clone();
                        }
                        let at = SystemTime::now();
                        let logged = storage.record(at, job.clone(), result.is_ok()).is_ok();
                        let _ = output.send_blocking(Event::Finished {
                            id,
                            job,
                            at,
                            result,
                            logged,
                        });
                    }
                }
            }
            // 所有已受理事务排空完成后再安全收尾并关闭底层连接。
            storage.close();
        })?;
    let mut commands = Commands {
        pages: Vec::new(),
        queue: queue.clone(),
        next: 1,
    };
    for page in [
        Page::Overview,
        Page::Packages,
        Page::Plugins,
        Page::Tasks,
        Page::Logs,
        Page::Settings,
    ] {
        commands.register(page);
    }
    Ok((
        commands,
        receiver,
        Worker {
            queue,
            events,
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn snapshot_reuse_only_ignores_scan_metadata() {
        let mut s = crate::PackageSnapshot {
            source: "npm".into(),
            scope: "global".into(),
            generation: 1,
            collected_at_ms: 1,
            rows: vec![],
            warnings: vec![],
            installations: vec![],
        };
        let original = s.clone();
        s.generation += 1;
        s.collected_at_ms += 1;
        assert!(super::same_content(&original, &s));
        s.warnings.push("partial".into());
        assert!(!super::same_content(&original, &s));
        s.warnings.clear();
        s.rows.push(serde_json::json!({"id":"x"}));
        assert!(!super::same_content(&original, &s));
    }
    use super::*;
    #[test]
    fn full_queue_rejects_without_skipping_ids() {
        let (queue, jobs) = async_channel::bounded(1);
        let mut commands = Commands {
            pages: Vec::new(),
            queue,
            next: 1,
        };
        let check = Command::Run(Job::Check);
        assert_eq!(commands.dispatch(check.clone()), Ok(Receipt::Queued(1)));
        assert_eq!(commands.dispatch(check.clone()), Err(Rejected::Busy));
        jobs.try_recv().unwrap();
        assert_eq!(commands.dispatch(check), Ok(Receipt::Queued(2)));
    }

    struct Memory(Preferences);
    impl Storage for Memory {
        fn load(&mut self) -> io::Result<Preferences> {
            Ok(self.0.clone())
        }
        fn save(&mut self, p: Preferences) -> io::Result<()> {
            self.0 = p;
            Ok(())
        }
        fn check(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        fn record(&mut self, _: SystemTime, _: Job, _: bool) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn routing_rejects_duplicates_and_unknown_pages() {
        let (mut commands, _, worker) = start(Memory(Preferences::default())).unwrap();
        assert!(!commands.register(Page::Logs));
        assert_eq!(
            commands.dispatch(Command::Open(Page::Logs)),
            Ok(Receipt::Opened(Page::Logs))
        );
        commands.pages.clear();
        assert_eq!(
            commands.dispatch(Command::Open(Page::Logs)),
            Err(Rejected::UnknownPage)
        );
        worker.shutdown().unwrap();
        assert_eq!(
            commands.dispatch(Command::Run(Job::Check)),
            Err(Rejected::Stopped)
        );
    }

    #[test]
    fn terminal_log_does_not_start_another_task() {
        let (mut commands, rx, worker) = start(Memory(Preferences::default())).unwrap();
        let job = Job::Record(
            Activity::Package(PackageMutationKind::Upgrade, "private".into()),
            true,
        );
        assert_eq!(job.code(), "package.upgrade");
        assert_eq!(commands.dispatch(Command::Run(job)), Ok(Receipt::Queued(1)));
        assert!(matches!(
            rx.recv_blocking(),
            Ok(Event::Recorded {
                id: 1,
                logged: true
            })
        ));
        worker.shutdown().unwrap();
    }
    #[test]
    fn ordered_jobs_survive_failure() {
        let (mut commands, rx, worker) = start(Memory(Preferences::default())).unwrap();
        let p = Preferences {
            theme: ThemePreset::Aurora,
            backdrop: BackdropStyle::Acrylic,
            english: true,
            toast_placement: ToastPlacement::BottomRight,
            auto_check_updates: false,
            auto_download_updates: true,
            plugins: BTreeMap::new(),
        };
        for (index, job) in [Job::Save(p.clone()), Job::Check, Job::Load]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                commands.dispatch(Command::Run(job)),
                Ok(Receipt::Queued(index as u64 + 1))
            );
        }
        for id in 1..=3 {
            assert!(matches!(rx.recv_blocking(),Ok(Event::Started(n,_)) if n==id));
            let Event::Finished { id: n, result, .. } = rx.recv_blocking().unwrap() else {
                panic!()
            };
            assert_eq!(n, id);
            if id == 2 {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), p);
            }
        }
        worker.shutdown().unwrap();
    }

    #[test]
    fn theme_and_backdrop_identifiers_round_trip_with_legacy_aliases() {
        for preset in ThemePreset::ALL {
            assert_eq!(ThemePreset::parse(preset.id()), Some(preset));
        }
        assert_eq!(ThemePreset::parse("dark"), Some(ThemePreset::Obsidian));
        assert_eq!(ThemePreset::parse("light"), Some(ThemePreset::Frost));
        assert_eq!(ThemePreset::parse("neon"), None);

        for backdrop in BackdropStyle::ALL {
            assert_eq!(BackdropStyle::parse(backdrop.id()), Some(backdrop));
        }
        assert_eq!(BackdropStyle::parse("glass"), None);

        for placement in ToastPlacement::ALL {
            assert_eq!(ToastPlacement::parse(placement.id()), Some(placement));
            assert_eq!(ToastPlacement::from_index(placement.index()), placement);
        }
        assert_eq!(ToastPlacement::parse("center"), None);
        assert_eq!(ToastPlacement::from_index(99), ToastPlacement::TopRight);

        assert_eq!(
            Preferences::default(),
            Preferences {
                theme: ThemePreset::Obsidian,
                backdrop: BackdropStyle::LiquidGlass,
                english: false,
                toast_placement: ToastPlacement::TopRight,
                auto_check_updates: true,
                auto_download_updates: false,
                plugins: BTreeMap::new(),
            }
        );
    }

    #[test]
    fn validates_proxy_urls_and_normalizes_plugin_settings() {
        assert_eq!(validate_proxy_url(""), Ok(None));
        assert_eq!(validate_proxy_url("   "), Ok(None));
        assert_eq!(
            validate_proxy_url("http://127.0.0.1:7890"),
            Ok(Some("http://127.0.0.1:7890".to_owned()))
        );
        assert_eq!(
            validate_proxy_url("socks5h://127.0.0.1:1080"),
            Ok(Some("socks5h://127.0.0.1:1080".to_owned()))
        );
        assert!(validate_proxy_url("http://user:pass@127.0.0.1:7890").is_err());
        assert!(validate_proxy_url("ftp://127.0.0.1:21").is_err());
        assert!(validate_proxy_url("http://").is_err());
        assert!(validate_proxy_url("http://127.0.0.1:7890 bad").is_err());

        let mut prefs = Preferences::default();
        prefs.set_plugin_settings(
            "nexora.provider-npm",
            PluginSettings {
                enabled: true,
                proxy: None,
                custom_dirs: vec!["  ".to_owned()],
            },
        );
        assert!(prefs.plugins.is_empty(), "默认配置不应写入冗余条目");
        prefs.set_plugin_settings(
            "nexora.provider-npm",
            PluginSettings {
                enabled: false,
                proxy: Some("http://127.0.0.1:7890".to_owned()),
                custom_dirs: vec![" D:\\node ".to_owned(), "d:\\node".to_owned()],
            },
        );
        assert!(!prefs.is_plugin_enabled("nexora.provider-npm"));
        let saved = prefs.plugin_settings("nexora.provider-npm");
        if cfg!(windows) {
            assert_eq!(saved.custom_dirs, vec!["D:\\node"]);
        }
    }
}
