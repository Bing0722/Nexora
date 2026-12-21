//! GPUI 实体只持有页面与会话快照。入口负责后台 IO 与更新线程的生命周期。
mod copy;
mod kit;
mod packages_dialogs;
mod plugins_view;
mod schema_view;
mod settings;
mod theme;
mod toast;
mod update_ui;
mod view;

use gpui_kit::{
    base::motion::TransitionState,
    component::{TitleBar, WindowExt, input::InputState},
    *,
};
use nexora_core::{
    Activity, Command, Commands, Event, Job, PACKAGE_PROVIDER_CARGO, PACKAGE_PROVIDER_NPM,
    PACKAGE_PROVIDER_PNPM, PACKAGE_PROVIDER_VCPKG, PACKAGE_PROVIDER_WINGET, PackageHostEvent,
    PackageQueryResult, PackagesHost, Page, Preferences, Receipt, Receiver, Release, ThemePreset,
    Updates, validate_proxy_url,
};
use settings::SettingsSection;
use std::{
    collections::VecDeque,
    time::{Duration, UNIX_EPOCH},
};
use view::{LogFilter, TaskFilter};

gpui_kit::actions!(
    nexora,
    [
        OpenOverview,
        OpenPackages,
        OpenPlugins,
        OpenTasks,
        OpenLogs,
        OpenSettings,
        ToggleSidebar,
        CheckPortable,
    ]
);

pub fn run(
    commands: Commands,
    events: Receiver<Event>,
    updates: Updates,
    update_events: Receiver<()>,
    packages_host: PackagesHost,
    packages_events: Receiver<PackageHostEvent>,
) {
    application().with_assets(assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        component::set_locale("zh-CN");
        cx.bind_keys([
            KeyBinding::new("ctrl-1", OpenOverview, Some("Nexora")),
            KeyBinding::new("ctrl-2", OpenPackages, Some("Nexora")),
            KeyBinding::new("ctrl-3", OpenPlugins, Some("Nexora")),
            KeyBinding::new("ctrl-4", OpenTasks, Some("Nexora")),
            KeyBinding::new("ctrl-5", OpenLogs, Some("Nexora")),
            KeyBinding::new("ctrl-,", OpenSettings, Some("Nexora")),
            KeyBinding::new("ctrl-b", ToggleSidebar, Some("Nexora")),
            KeyBinding::new("f5", CheckPortable, Some("Nexora")),
        ]);
        cx.set_global(theme::Palette::default());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1120.), px(720.)), cx)),
            window_min_size: Some(size(px(760.), px(540.))),
            window_background: theme::window_appearance(Preferences::default().backdrop),
            ..TitleBar::window_options()
        };
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("Nexora");
            cx.new(|cx| {
                Workstation::new(
                    commands,
                    events,
                    updates,
                    update_events,
                    packages_host,
                    packages_events,
                    window,
                    cx,
                )
            })
        });
        cx.spawn(async move |cx| {
            if let Err(error) = opening.await {
                eprintln!("Nexora: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

#[derive(Clone)]
struct Entry {
    id: u64,
    job: Job,
    time: String,
    success: bool,
    logged: Option<bool>,
    sources: Vec<String>,
    seen: std::time::Instant,
}

/// 合并同一轮不同来源的成功记录，不能掩盖失败、未落盘或新一轮刷新。
fn push_snapshot_log(history: &mut VecDeque<Entry>, mut entry: Entry) {
    if entry.success
        && entry.logged == Some(true)
        && let Some(i) = history
            .iter()
            .position(|old| old.job.code() == entry.job.code())
    {
        let old = &history[i];
        if old.success
            && old.logged == Some(true)
            && entry.seen.duration_since(old.seen) < Duration::from_secs(15)
            && !old.sources.contains(&entry.sources[0])
        {
            entry.seen = old.seen;
            entry.sources.splice(..0, old.sources.iter().cloned());
            history.remove(i);
        }
    }
    history.push_front(entry);
    history.truncate(50);
}

struct Workstation {
    commands: Commands,
    updates: Updates,
    packages_host: PackagesHost,
    release: Release,
    manual_update_check: bool,
    focus: FocusHandle,
    page: Page,
    page_epoch: u64,
    prefs: Preferences,
    settings_section: SettingsSection,
    settings_plugin_id: Option<String>,
    plugin_proxy_input: Entity<InputState>,
    plugin_dir_input: Entity<InputState>,
    plugin_proxy_error: Option<String>,
    plugins_state: plugins_view::PluginsViewState,
    sidebar_collapsed: bool,
    sidebar_anim: TransitionState<f32>,
    nav_anim: TransitionState<f32>,
    task_filter: TaskFilter,
    log_filter: LogFilter,
    packages: schema_view::PackagesSchemaState,
    ready: bool,
    saving: Option<u64>,
    checking: Option<u64>,
    checking_visible: bool,
    check_hint_epoch: u64,
    tasks: VecDeque<Entry>,
    rejected_id: u64,
    rejected: bool,
    settings_error: bool,
    log_error: bool,
    history: VecDeque<Entry>,
    _events: Task<()>,
    _update_events: Task<()>,
    _packages_events: Task<()>,
}

impl Workstation {
    #[allow(clippy::too_many_arguments)]
    fn new(
        commands: Commands,
        events: Receiver<Event>,
        updates: Updates,
        update_events: Receiver<()>,
        packages_host: PackagesHost,
        packages_events: Receiver<PackageHostEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let window_handle = window.window_handle();
        let listener = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let updated = window_handle
                    .update(cx, |_, w, cx| {
                        this.update(cx, |this, cx| this.receive(event, w, cx))
                    })
                    .and_then(|res| res);
                if updated.is_err() {
                    break;
                }
            }
        });
        let update_window = window.window_handle();
        let update_listener = cx.spawn(async move |this, cx| {
            while update_events.recv().await.is_ok() {
                let updated = update_window
                    .update(cx, |_, w, cx| {
                        this.update(cx, |this, cx| this.receive_update(w, cx))
                    })
                    .and_then(|res| res);
                if updated.is_err() {
                    break;
                }
            }
        });
        let packages_window = window.window_handle();
        let packages_listener = cx.spawn(async move |this, cx| {
            while let Ok(host_event) = packages_events.recv().await {
                let updated = packages_window
                    .update(cx, |_, w, cx| {
                        this.update(cx, |this, cx| this.receive_host_event(host_event, w, cx))
                    })
                    .and_then(|res| res);
                if updated.is_err() {
                    break;
                }
            }
            // 宿主通道意外断开时仅在 UI 上显式标记，绝不冻结主窗口。
            let _ = packages_window.update(cx, |_, _, cx| {
                this.update(cx, |this, cx| {
                    this.packages.mark_host_disconnected();
                    cx.notify();
                })
            });
        });
        // 当处于「跟随系统」主题时，系统深浅切换后立即重新派生主题令牌。
        cx.observe_window_appearance(window, |this, w, cx| {
            if this.prefs.theme == ThemePreset::System {
                theme::sync(&this.prefs, w, cx);
                cx.notify();
            }
        })
        .detach();
        let initial_release = updates.snapshot();
        let packages = schema_view::PackagesSchemaState::new(window, cx);
        let plugins_state = plugins_view::PluginsViewState::new(window, cx);
        let plugin_proxy_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(copy::plugin_proxy_placeholder(false))
        });
        let plugin_dir_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(copy::plugin_dir_placeholder(false)));
        let _ = packages_host.request_list_plugins();
        let mut this = Self {
            commands,
            updates,
            packages_host,
            release: initial_release,
            manual_update_check: false,
            focus,
            page: Page::Overview,
            page_epoch: 0,
            prefs: Preferences::default(),
            settings_section: SettingsSection::default(),
            settings_plugin_id: None,
            plugin_proxy_input,
            plugin_dir_input,
            plugin_proxy_error: None,
            plugins_state,
            sidebar_collapsed: false,
            sidebar_anim: TransitionState::default(),
            nav_anim: TransitionState::default(),
            task_filter: TaskFilter::default(),
            log_filter: LogFilter::default(),
            packages,
            ready: false,
            saving: None,
            checking: None,
            checking_visible: false,
            check_hint_epoch: 0,
            tasks: VecDeque::new(),
            rejected_id: u64::MAX,
            rejected: false,
            settings_error: false,
            log_error: false,
            history: VecDeque::new(),
            _events: listener,
            _update_events: update_listener,
            _packages_events: packages_listener,
        };
        theme::sync(&this.prefs, window, cx);
        this.send(Command::Run(Job::Load), window, cx);
        this
    }

    fn send(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.rejected = false;
        match self.commands.dispatch(cmd.clone()) {
            Ok(Receipt::Opened(Page::Settings)) => self.open_settings_dialog(window, cx),
            Ok(Receipt::Opened(page)) => {
                if window.has_active_dialog(cx) {
                    window.close_dialog(cx);
                }
                if self.page != page {
                    self.page = page;
                    self.page_epoch = self.page_epoch.wrapping_add(1);
                    if page == Page::Packages
                        && self.ready
                        && self.prefs.is_plugin_enabled("nexora.package-manager")
                        && self
                            .prefs
                            .is_plugin_enabled(self.packages.active_provider.plugin_id())
                        && !self.packages.active().querying
                        && !self.packages.active().has_live_scanned
                    {
                        self.refresh_packages_all(false, window, cx);
                    }
                    if page == Page::Plugins {
                        let _ = self.packages_host.request_list_plugins();
                    }
                }
            }
            Ok(Receipt::Queued(id)) => match cmd {
                Command::Run(Job::Save(_)) => self.saving = Some(id),
                Command::Run(Job::Check) => {
                    self.checking = Some(id);
                    // 延迟 150ms 才显示忙碌文案，彻底避免瞬时本地检查造成闪屏抖动。
                    self.checking_visible = false;
                    self.check_hint_epoch = self.check_hint_epoch.wrapping_add(1);
                    let epoch = self.check_hint_epoch;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if this.checking.is_some() && this.check_hint_epoch == epoch {
                                this.checking_visible = true;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                _ => {}
            },
            Err(_) => {
                self.rejected = true;
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Warning,
                    self.prefs.toast_placement,
                    copy::page_title(self.page, self.prefs.english),
                    copy::err_rejected(self.prefs.english),
                );
            }
        }
        cx.notify();
    }

    fn change(&mut self, prefs: Preferences, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready || self.prefs == prefs {
            return;
        }
        if self.prefs.english != prefs.english {
            self.packages.sync_locale(prefs.english, window, cx);
            self.plugins_state.sync_locale(prefs.english, window, cx);
            self.plugin_proxy_input.update(cx, |input, cx| {
                input.set_placeholder(copy::plugin_proxy_placeholder(prefs.english), window, cx);
            });
            self.plugin_dir_input.update(cx, |input, cx| {
                input.set_placeholder(copy::plugin_dir_placeholder(prefs.english), window, cx);
            });
        }
        self.prefs = prefs.clone();
        theme::sync(&self.prefs, window, cx);
        self.send(Command::Run(Job::Save(prefs)), window, cx);
        if self.rejected {
            self.settings_error = true;
            self.saving = None;
        }
    }

    fn check_updates_manual(&mut self, cx: &mut Context<Self>) {
        if self.release.is_busy() {
            return;
        }
        self.manual_update_check = true;
        self.updates.check(self.prefs.auto_download_updates);
        cx.notify();
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Started(..) => return,
            Event::Recorded { id, logged } => {
                self.log_error = !logged;
                if let Some(e) = self.history.iter_mut().find(|e| e.id == id) {
                    e.logged = Some(logged);
                }
            }
            Event::Finished {
                id,
                job,
                at,
                result,
                logged,
            } => {
                self.log_error = !logged;
                let en = self.prefs.english;
                match job {
                    Job::Load => {
                        self.ready = true;
                        self.settings_error = result.is_err();
                        if let Ok(p) = &result {
                            // 仅在加载到的偏好与当前默认不同时同步主题，避免启动时多一次整窗闪刷。
                            if *p != self.prefs {
                                if p.english != self.prefs.english {
                                    self.packages.sync_locale(p.english, window, cx);
                                    self.plugins_state.sync_locale(p.english, window, cx);
                                    self.plugin_proxy_input.update(cx, |input, cx| {
                                        input.set_placeholder(
                                            copy::plugin_proxy_placeholder(p.english),
                                            window,
                                            cx,
                                        );
                                    });
                                    self.plugin_dir_input.update(cx, |input, cx| {
                                        input.set_placeholder(
                                            copy::plugin_dir_placeholder(p.english),
                                            window,
                                            cx,
                                        );
                                    });
                                }
                                self.prefs = p.clone();
                                theme::sync(&self.prefs, window, cx);
                            }
                        }
                        let _ = self
                            .packages_host
                            .apply_plugin_configs(self.prefs.plugins.clone());
                        self.refresh_packages_schema(false, window, cx);
                        self.send(
                            Command::Run(Job::LoadPackageSnapshot(PACKAGE_PROVIDER_NPM)),
                            window,
                            cx,
                        );
                        self.send(
                            Command::Run(Job::LoadPackageSnapshot(PACKAGE_PROVIDER_PNPM)),
                            window,
                            cx,
                        );
                        self.send(
                            Command::Run(Job::LoadPackageSnapshot(PACKAGE_PROVIDER_CARGO)),
                            window,
                            cx,
                        );
                        self.send(
                            Command::Run(Job::LoadPackageSnapshot(PACKAGE_PROVIDER_VCPKG)),
                            window,
                            cx,
                        );
                        self.send(
                            Command::Run(Job::LoadPackageSnapshot(PACKAGE_PROVIDER_WINGET)),
                            window,
                            cx,
                        );
                        let pkg_mgr_enabled =
                            self.prefs.is_plugin_enabled("nexora.package-manager");
                        if pkg_mgr_enabled
                            && self.prefs.is_plugin_enabled("nexora.provider-npm")
                            && !self.packages.npm.has_live_scanned
                        {
                            self.refresh_provider_packages(
                                schema_view::PackageProviderId::Npm,
                                false,
                                window,
                                cx,
                            );
                        }
                        if pkg_mgr_enabled
                            && self.prefs.is_plugin_enabled("nexora.provider-pnpm")
                            && !self.packages.pnpm.has_live_scanned
                        {
                            self.refresh_provider_packages(
                                schema_view::PackageProviderId::Pnpm,
                                false,
                                window,
                                cx,
                            );
                        }
                        if pkg_mgr_enabled
                            && self.prefs.is_plugin_enabled("nexora.provider-cargo")
                            && !self.packages.cargo.has_live_scanned
                        {
                            self.refresh_provider_packages(
                                schema_view::PackageProviderId::Cargo,
                                false,
                                window,
                                cx,
                            );
                        }
                        if pkg_mgr_enabled
                            && self.prefs.is_plugin_enabled("nexora.provider-vcpkg")
                            && !self.packages.vcpkg.has_live_scanned
                        {
                            self.refresh_provider_packages(
                                schema_view::PackageProviderId::Vcpkg,
                                false,
                                window,
                                cx,
                            );
                        }
                        if pkg_mgr_enabled
                            && self.prefs.is_plugin_enabled("nexora.provider-winget")
                            && !self.packages.winget.has_live_scanned
                        {
                            self.refresh_provider_packages(
                                schema_view::PackageProviderId::Winget,
                                false,
                                window,
                                cx,
                            );
                        }
                        if self.prefs.auto_check_updates {
                            self.updates.check(self.prefs.auto_download_updates);
                        }
                    }
                    // 旧保存回执只进入历史，不能覆盖刚切换的偏好。
                    Job::Save(_) if self.saving == Some(id) => {
                        self.saving = None;
                        self.settings_error = result.is_err();
                        if result.is_err() {
                            toast::push(
                                window,
                                cx,
                                toast::ToastKind::Warning,
                                self.prefs.toast_placement,
                                copy::settings_dialog_title(en),
                                copy::err_settings_session_only(en),
                            );
                        }
                    }
                    Job::Check if self.checking == Some(id) => {
                        self.checking = None;
                        self.checking_visible = false;
                        self.check_hint_epoch = self.check_hint_epoch.wrapping_add(1);
                        let (kind, msg) = if result.is_ok() {
                            (toast::ToastKind::Success, copy::portable_ready(en))
                        } else {
                            (toast::ToastKind::Error, copy::portable_failed(en))
                        };
                        toast::push(
                            window,
                            cx,
                            kind,
                            self.prefs.toast_placement,
                            copy::job_label(&Job::Check, en),
                            msg,
                        );
                    }
                    _ => {}
                }
                let s = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                self.history.push_front(Entry {
                    sources: vec![],
                    seen: std::time::Instant::now(),
                    id,
                    job,
                    time: format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60),
                    success: result.is_ok(),
                    logged: Some(logged),
                });
                self.history.truncate(50);
            }
            Event::ViewSchemaLoaded {
                id,
                generation,
                at,
                raw_json,
                logged,
            } => {
                self.log_error = !logged;
                let en = self.prefs.english;
                let s = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                let time = format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60);
                let normalized = raw_json.map_err(|err| err.to_string());
                let applied =
                    self.packages
                        .apply_loaded_schema(generation, normalized, time.clone(), en, cx);
                let success = applied.unwrap_or(true);
                if self.packages.manual_refresh && applied.is_some() {
                    self.packages.manual_refresh = false;
                    let (kind, msg) = if success {
                        (toast::ToastKind::Success, copy::schema_reloaded_ok(en))
                    } else {
                        (toast::ToastKind::Error, copy::schema_invalid_title(en))
                    };
                    toast::push(
                        window,
                        cx,
                        kind,
                        self.prefs.toast_placement,
                        copy::page_title(Page::Packages, en),
                        msg,
                    );
                }
                self.history.push_front(Entry {
                    sources: vec![],
                    seen: std::time::Instant::now(),
                    id,
                    job: Job::LoadViewSchema(generation),
                    time,
                    success,
                    logged: Some(logged),
                });
                self.history.truncate(50);
            }
            Event::PackageSnapshotLoaded {
                id,
                source,
                at,
                result,
                logged,
            } => {
                self.log_error = !logged;
                let en = self.prefs.english;
                let s = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                let time = format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60);
                let success = result.is_ok();
                let provider = schema_view::PackageProviderId::from_source(source);
                self.packages
                    .apply_loaded_snapshot(provider, result, en, cx);
                push_snapshot_log(
                    &mut self.history,
                    Entry {
                        sources: vec![source.to_string()],
                        seen: std::time::Instant::now(),
                        id,
                        job: Job::LoadPackageSnapshot(source),
                        time,
                        success,
                        logged: Some(logged),
                    },
                );
            }
            Event::SnapshotReused {
                source,
                generation,
                committed,
            } => {
                self.packages.apply_saved_snapshot(
                    schema_view::PackageProviderId::from_source(&source),
                    generation,
                    Ok(committed),
                );
            }
            Event::PackageSnapshotSaved {
                id,
                source,
                generation,
                at,
                result,
                logged,
            } => {
                self.log_error = !logged;
                let en = self.prefs.english;
                let s = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                let time = format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60);
                let success = result.is_ok();
                let provider = schema_view::PackageProviderId::from_source(&source);
                self.packages
                    .apply_saved_snapshot(provider, generation, result);
                if !success {
                    toast::push(
                        window,
                        cx,
                        toast::ToastKind::Warning,
                        self.prefs.toast_placement,
                        copy::page_title(Page::Packages, en),
                        copy::snapshot_storage_error_prefix(en),
                    );
                }
                push_snapshot_log(
                    &mut self.history,
                    Entry {
                        sources: vec![source.to_string()],
                        seen: std::time::Instant::now(),
                        id,
                        job: Job::SavePackageSnapshot(generation),
                        time,
                        success,
                        logged: Some(logged),
                    },
                );
            }
        }
        cx.notify();
    }

    /// 先保留终态，再异步确认日志落盘。队列拒绝也不能丢失用户看到的结果。
    fn record_activity(&mut self, activity: Activity, success: bool) {
        let task = activity.is_task();
        // 仅将固定操作码交给文件日志，目标名称只在会话中显示。
        let job = Job::Record(activity, success);
        let (id, logged) = match self.commands.dispatch(Command::Run(job.clone())) {
            Ok(Receipt::Queued(id)) => (id, None),
            _ => {
                self.log_error = true;
                self.rejected_id -= 1;
                (self.rejected_id, Some(false))
            }
        };
        let s = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let entry = Entry {
            sources: vec![],
            seen: std::time::Instant::now(),
            id,
            job,
            time: format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60),
            success,
            logged,
        };
        if task {
            self.tasks.push_front(entry.clone());
            self.tasks.truncate(50);
        }
        self.history.push_front(entry);
        self.history.truncate(50);
    }

    fn receive_host_event(
        &mut self,
        event: PackageHostEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PackageHostEvent::PluginsUpdated(list) => {
                let valid = self
                    .settings_plugin_id
                    .as_deref()
                    .is_some_and(|id| list.iter().any(|p| p.plugin_id == id));
                if !valid {
                    self.settings_plugin_id = list.first().map(|p| p.plugin_id.clone());
                }
                self.plugins_state.items = list;
                cx.notify();
            }
            PackageHostEvent::Refreshed(result) => self.receive_packages(result, window, cx),
            PackageHostEvent::OutdatedChecked {
                provider,
                generation,
                result,
            } => {
                let en = self.prefs.english;
                let provider_id = schema_view::PackageProviderId::from_source(&provider);
                if let Some(ok) =
                    self.packages
                        .apply_outdated_result(provider_id, generation, result, en, cx)
                {
                    self.record_activity(Activity::PackageCheck, ok);
                    let (kind, msg) = if ok {
                        (toast::ToastKind::Success, copy::pkg_outdated_done(en))
                    } else {
                        (toast::ToastKind::Error, copy::pkg_outdated_failed(en))
                    };
                    toast::push(
                        window,
                        cx,
                        kind,
                        self.prefs.toast_placement,
                        copy::page_title(Page::Packages, en),
                        msg,
                    );
                }
                cx.notify();
            }
            PackageHostEvent::MutationStarted {
                provider,
                generation,
                kind,
                target,
                current,
                total,
            } => {
                let id = schema_view::PackageProviderId::from_source(&provider);
                let slot = self.packages.provider_mut(id);
                if slot.accepts_mutation(generation) {
                    slot.progress = Some(schema_view::MutationProgress {
                        kind,
                        target,
                        current,
                        total,
                    });
                    cx.notify();
                }
            }
            PackageHostEvent::MutationFinished {
                provider,
                generation,
                kind,
                target,
                installation_id,
                result,
            } => {
                let provider_id = schema_view::PackageProviderId::from_source(&provider);
                if !self
                    .packages
                    .provider(provider_id)
                    .accepts_mutation(generation)
                {
                    return;
                }
                self.record_activity(
                    Activity::Package(kind, format!("{provider} · {target}")),
                    result.is_ok(),
                );
                self.handle_mutation_finished(
                    provider_id,
                    kind,
                    target,
                    installation_id,
                    result,
                    window,
                    cx,
                );
                cx.notify();
            }
            PackageHostEvent::BatchMutationFinished {
                provider,
                generation,
                total,
                succeeded,
                failed,
                succeeded_keys,
                kind,
            } => {
                let provider_id = schema_view::PackageProviderId::from_source(&provider);
                if !self
                    .packages
                    .provider(provider_id)
                    .accepts_mutation(generation)
                {
                    return;
                }
                self.record_activity(
                    Activity::Package(kind, format!("{provider} · ✓ {succeeded}/{total}")),
                    failed.is_empty() && succeeded == total,
                );
                self.handle_batch_mutation_finished(
                    provider_id,
                    total,
                    succeeded,
                    failed,
                    succeeded_keys,
                    window,
                    cx,
                );
                cx.notify();
            }
        }
    }

    fn receive_packages(
        &mut self,
        result: PackageQueryResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        let provider_id = schema_view::PackageProviderId::from_source(&result.provider);
        let was_manual = self.packages.provider(provider_id).manual_query;
        match self
            .packages
            .apply_live_query_result(provider_id, result, en, cx)
        {
            Some(Ok(snapshot)) => {
                if self.commands.save_package_snapshot(snapshot).is_err() {
                    self.packages
                        .set_storage_error(copy::err_rejected(en).to_owned());
                }
                if was_manual {
                    self.record_activity(Activity::Refresh, true);
                    toast::push(
                        window,
                        cx,
                        toast::ToastKind::Success,
                        self.prefs.toast_placement,
                        copy::page_title(Page::Packages, en),
                        copy::packages_refreshed_ok(en),
                    );
                }
            }
            Some(Err(_)) if was_manual => {
                self.record_activity(Activity::Refresh, false);
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Error,
                    self.prefs.toast_placement,
                    copy::page_title(Page::Packages, en),
                    copy::packages_query_failed(en),
                );
            }
            Some(Err(_)) | None => {}
        }
        cx.notify();
    }

    fn receive_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.updates.snapshot();
        let prev = std::mem::replace(&mut self.release, next.clone());
        let en = self.prefs.english;
        let placement = self.prefs.toast_placement;

        // 下载进度可合并，重复通知只记录一次终态。就绪仅表示已校验，等待重启。
        if next != prev {
            match &next {
                Release::Ready { info, .. } => {
                    self.record_activity(Activity::Update(info.version.clone()), true)
                }
                Release::UpdateError { info, .. } => {
                    self.record_activity(Activity::Update(info.version.clone()), false)
                }
                Release::Failed | Release::Unavailable => {
                    self.record_activity(Activity::UpdateCheck, false)
                }
                Release::Available(_)
                    if matches!(prev, Release::Downloading { .. } | Release::Verifying(_)) =>
                {
                    self.record_activity(Activity::UpdateStopped, true)
                }
                Release::Current | Release::Available(_) => {
                    self.record_activity(Activity::UpdateCheck, true)
                }
                _ => {}
            }
        }
        // 实时刷新打开中的更新详情弹窗或设置弹窗进度条。
        if window.has_active_dialog(cx) {
            window.refresh();
        }

        let view = cx.weak_entity();
        match &next {
            Release::Available(info)
                if !matches!(
                    prev,
                    Release::Available(_)
                        | Release::Downloading { .. }
                        | Release::Verifying(_)
                        | Release::Ready { .. }
                ) =>
            {
                self.manual_update_check = false;
                let title = copy::update_dialog_title(&info.version, en);
                let body = copy::update_hover_download(en);
                toast::push_clickable(
                    window,
                    cx,
                    toast::ToastKind::Info,
                    placement,
                    title,
                    body,
                    move |_, w, cx| {
                        let _ = view.update(cx, |this, cx| this.open_update_dialog(w, cx));
                    },
                );
            }
            Release::Ready { info, .. } if !matches!(prev, Release::Ready { .. }) => {
                self.manual_update_check = false;
                let title = copy::update_ready_title(&info.version, en);
                let body = copy::update_hover_restart(en);
                toast::push_clickable(
                    window,
                    cx,
                    toast::ToastKind::Success,
                    placement,
                    title,
                    body,
                    move |_, w, cx| {
                        let _ = view.update(cx, |this, cx| this.open_update_dialog(w, cx));
                    },
                );
            }
            Release::UpdateError { reason, .. } if !matches!(prev, Release::UpdateError { .. }) => {
                self.manual_update_check = false;
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Error,
                    placement,
                    copy::update_failed_short(en),
                    update_ui::update_failure_copy(*reason, en),
                );
            }
            Release::Current if self.manual_update_check => {
                self.manual_update_check = false;
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Success,
                    placement,
                    copy::section_updates(en),
                    copy::update_up_to_date(en),
                );
            }
            Release::Unavailable if self.manual_update_check => {
                self.manual_update_check = false;
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Info,
                    placement,
                    copy::section_updates(en),
                    copy::update_unavailable(en),
                );
            }
            Release::Failed if self.manual_update_check => {
                self.manual_update_check = false;
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Warning,
                    placement,
                    copy::section_updates(en),
                    copy::update_check_failed(en),
                );
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn sync_settings_plugin_inputs(
        &mut self,
        plugin_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = self.prefs.plugin_settings(plugin_id);
        let proxy_val = cfg.proxy.unwrap_or_default();
        self.plugin_proxy_input.update(cx, |input, cx| {
            input.set_value(proxy_val, window, cx);
        });
        self.plugin_dir_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.plugin_proxy_error = None;
    }

    pub(crate) fn open_plugin_settings(
        &mut self,
        plugin_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_section = SettingsSection::Plugins;
        self.settings_plugin_id = Some(plugin_id.clone());
        self.sync_settings_plugin_inputs(&plugin_id, window, cx);
        if !window.has_active_dialog(cx) {
            self.open_settings_dialog(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_plugin_enabled(
        &mut self,
        plugin_id: String,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        let mut next = self.prefs.clone();
        let mut cfg = next.plugin_settings(&plugin_id);
        cfg.enabled = enabled;
        next.set_plugin_settings(&plugin_id, cfg);
        self.change(next, window, cx);
        let _ = self
            .packages_host
            .apply_plugin_configs(self.prefs.plugins.clone());

        if enabled {
            if plugin_id == "nexora.package-manager" {
                let active = self.packages.active_provider;
                if self.prefs.is_plugin_enabled(active.plugin_id()) {
                    self.refresh_provider_packages(active, false, window, cx);
                }
            } else if let Some(provider) =
                schema_view::PackageProviderId::from_plugin_id(&plugin_id)
                && self.prefs.is_plugin_enabled("nexora.package-manager")
            {
                self.refresh_provider_packages(provider, false, window, cx);
            }
        } else if self.packages.active_provider.plugin_id() == plugin_id
            && let Some(fallback) = schema_view::PackageProviderId::ALL
                .into_iter()
                .find(|p| self.prefs.is_plugin_enabled(p.plugin_id()))
        {
            self.switch_packages_provider(fallback, window, cx);
        }

        toast::push(
            window,
            cx,
            toast::ToastKind::Info,
            self.prefs.toast_placement,
            copy::section_plugins(en),
            if enabled {
                copy::plugin_toggled_enabled(en)
            } else {
                copy::plugin_toggled_disabled(en)
            },
        );
        cx.notify();
    }

    pub(crate) fn apply_plugin_proxy(
        &mut self,
        plugin_id: String,
        raw_proxy: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        match validate_proxy_url(&raw_proxy) {
            Ok(proxy) => {
                self.plugin_proxy_error = None;
                let mut next = self.prefs.clone();
                let mut cfg = next.plugin_settings(&plugin_id);
                cfg.proxy = proxy;
                next.set_plugin_settings(&plugin_id, cfg);
                self.change(next, window, cx);
                let _ = self
                    .packages_host
                    .apply_plugin_configs(self.prefs.plugins.clone());
                toast::push(
                    window,
                    cx,
                    toast::ToastKind::Success,
                    self.prefs.toast_placement,
                    copy::plugin_proxy_title(en),
                    copy::plugin_proxy_saved(en),
                );
            }
            Err(msg) => {
                self.plugin_proxy_error = Some(msg.to_owned());
            }
        }
        cx.notify();
    }

    pub(crate) fn add_plugin_custom_dir(
        &mut self,
        plugin_id: String,
        raw_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return;
        }
        if !std::path::Path::new(trimmed).is_dir() {
            toast::push(
                window,
                cx,
                toast::ToastKind::Warning,
                self.prefs.toast_placement,
                copy::plugin_custom_dirs_title(en),
                copy::plugin_dir_invalid(en),
            );
            return;
        }
        let mut next = self.prefs.clone();
        let mut cfg = next.plugin_settings(&plugin_id);
        cfg.custom_dirs.push(trimmed.to_owned());
        next.set_plugin_settings(&plugin_id, cfg);
        self.change(next, window, cx);
        let _ = self
            .packages_host
            .apply_plugin_configs(self.prefs.plugins.clone());
        self.plugin_dir_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        if let Some(provider) = schema_view::PackageProviderId::from_plugin_id(&plugin_id)
            && self.prefs.is_plugin_enabled("nexora.package-manager")
            && self.prefs.is_plugin_enabled(&plugin_id)
        {
            self.refresh_provider_packages(provider, false, window, cx);
        }
        toast::push(
            window,
            cx,
            toast::ToastKind::Success,
            self.prefs.toast_placement,
            copy::plugin_custom_dirs_title(en),
            copy::plugin_dir_added(en),
        );
        cx.notify();
    }

    pub(crate) fn remove_plugin_custom_dir(
        &mut self,
        plugin_id: String,
        dir: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        let mut next = self.prefs.clone();
        let mut cfg = next.plugin_settings(&plugin_id);
        cfg.custom_dirs.retain(|d| d != &dir);
        next.set_plugin_settings(&plugin_id, cfg);
        self.change(next, window, cx);
        let _ = self
            .packages_host
            .apply_plugin_configs(self.prefs.plugins.clone());
        if let Some(provider) = schema_view::PackageProviderId::from_plugin_id(&plugin_id)
            && self.prefs.is_plugin_enabled("nexora.package-manager")
            && self.prefs.is_plugin_enabled(&plugin_id)
        {
            self.refresh_provider_packages(provider, false, window, cx);
        }
        toast::push(
            window,
            cx,
            toast::ToastKind::Info,
            self.prefs.toast_placement,
            copy::plugin_custom_dirs_title(en),
            copy::plugin_dir_removed(en),
        );
        cx.notify();
    }

    pub(crate) fn browse_and_add_plugin_dir(
        &mut self,
        plugin_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = SharedString::from(copy::plugin_browse_dir_btn(self.prefs.english));
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt),
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(first) = paths.into_iter().next()
            {
                let path_str = first.to_string_lossy().into_owned();
                let _ = window_handle.update(cx, |_, w, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.add_plugin_custom_dir(plugin_id, path_str, w, cx);
                    });
                });
            }
        })
        .detach();
    }
}
