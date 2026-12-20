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
    DEFAULT_PACKAGES_SCOPE, DEFAULT_PACKAGES_SOURCE, NpmInstallation, PACKAGE_PROVIDER_NPM,
    PACKAGE_PROVIDER_PNPM, PackageBatchMutationItem, PackageHostEvent, PackageMutationKind,
    PackageMutationRequest, PackageOutdatedEntry, PackageQueryError, PackageQueryExecutor,
    PackageQueryResult, PackageSnapshot, PackagesHost, PackagesHostWorker, SnapshotStorageError,
    open_local_directory, start_packages_host,
};
use std::{io, thread, time::SystemTime};
pub use updater::{PendingInstall, UpdateFailure, cleanup_stale_updates};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Packages,
    Tasks,
    Logs,
    Settings,
}

impl Page {
    pub fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Packages => "packages",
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

/// 工作站会话与便携配置共用的用户偏好快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub theme: ThemePreset,
    pub backdrop: BackdropStyle,
    pub english: bool,
    pub toast_placement: ToastPlacement,
    pub auto_check_updates: bool,
    pub auto_download_updates: bool,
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
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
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

#[derive(Debug, Clone, Copy)]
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
    /// 软件包快照事务性提交结果（成功时携带数据库确认的代次号）。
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

pub fn start(mut storage: impl Storage) -> io::Result<(Commands, Receiver<Event>, Worker)> {
    let (queue, jobs) = async_channel::bounded::<WorkItem>(64);
    let (events, receiver) = async_channel::bounded(128);
    let output = events.clone();
    let handle = thread::Builder::new()
        .name("nexora-io".into())
        .spawn(move || {
            let mut current = Preferences::default();
            while let Ok(item) = jobs.recv_blocking() {
                let id = item.id;
                let job = item.job;
                let _ = output.send_blocking(Event::Started(id, job));
                match job {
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
                            Some(snapshot) => storage.save_package_snapshot(snapshot),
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
                        let result = match job {
                            Job::Load => storage.load(),
                            Job::Save(p) => storage.save(p).map(|_| p),
                            Job::Check => storage.check().map(|_| current),
                            _ => unreachable!(),
                        };
                        if let Ok(p) = result.as_ref() {
                            current = *p;
                        }
                        let at = SystemTime::now();
                        let logged = storage.record(at, job, result.is_ok()).is_ok();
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
        assert_eq!(commands.dispatch(check), Ok(Receipt::Queued(1)));
        assert_eq!(commands.dispatch(check), Err(Rejected::Busy));
        jobs.try_recv().unwrap();
        assert_eq!(commands.dispatch(check), Ok(Receipt::Queued(2)));
    }

    struct Memory(Preferences);
    impl Storage for Memory {
        fn load(&mut self) -> io::Result<Preferences> {
            Ok(self.0)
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
    fn ordered_jobs_survive_failure() {
        let (mut commands, rx, worker) = start(Memory(Preferences::default())).unwrap();
        let p = Preferences {
            theme: ThemePreset::Aurora,
            backdrop: BackdropStyle::Acrylic,
            english: true,
            toast_placement: ToastPlacement::BottomRight,
            auto_check_updates: false,
            auto_download_updates: true,
        };
        for (index, job) in [Job::Save(p), Job::Check, Job::Load]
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
            }
        );
    }
}
