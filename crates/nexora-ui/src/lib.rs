//! GPUI 实体只持有页面与会话快照。入口负责后台工作线程的生命周期。
mod copy;
mod kit;
mod settings;
mod theme;
mod view;

use gpui_kit::{
    component::{TitleBar, WindowExt},
    *,
};
use nexora_core::{
    Command, Commands, Event, Job, Page, Preferences, Receipt, Receiver, ThemePreset,
};
use settings::SettingsSection;
use std::{collections::VecDeque, time::UNIX_EPOCH};
use view::{LogFilter, TaskFilter};

gpui_kit::actions!(
    nexora,
    [
        OpenOverview,
        OpenTasks,
        OpenLogs,
        OpenSettings,
        ToggleSidebar,
        CheckPortable,
    ]
);

pub fn run(commands: Commands, events: Receiver<Event>) {
    application().with_assets(assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        component::set_locale("zh-CN");
        cx.bind_keys([
            KeyBinding::new("ctrl-1", OpenOverview, Some("Nexora")),
            KeyBinding::new("ctrl-2", OpenTasks, Some("Nexora")),
            KeyBinding::new("ctrl-3", OpenLogs, Some("Nexora")),
            KeyBinding::new("ctrl-4", OpenSettings, Some("Nexora")),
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
            cx.new(|cx| Workstation::new(commands, events, window, cx))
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

struct Entry {
    id: u64,
    job: Job,
    time: String,
    success: bool,
    logged: bool,
}

struct Workstation {
    commands: Commands,
    focus: FocusHandle,
    page: Page,
    prefs: Preferences,
    settings_section: SettingsSection,
    sidebar_collapsed: bool,
    task_filter: TaskFilter,
    log_filter: LogFilter,
    ready: bool,
    saving: Option<u64>,
    checking: Option<u64>,
    active: Option<(u64, Job)>,
    rejected: bool,
    settings_error: bool,
    log_error: bool,
    history: VecDeque<Entry>,
    _events: Task<()>,
}

impl Workstation {
    fn new(
        commands: Commands,
        events: Receiver<Event>,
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
        // 当处于「跟随系统」主题时，系统深浅切换后立即重新派生主题令牌。
        cx.observe_window_appearance(window, |this, w, cx| {
            if this.prefs.theme == ThemePreset::System {
                theme::sync(&this.prefs, w, cx);
                cx.notify();
            }
        })
        .detach();
        let mut this = Self {
            commands,
            focus,
            page: Page::Overview,
            prefs: Preferences::default(),
            settings_section: SettingsSection::default(),
            sidebar_collapsed: false,
            task_filter: TaskFilter::default(),
            log_filter: LogFilter::default(),
            ready: false,
            saving: None,
            checking: None,
            active: None,
            rejected: false,
            settings_error: false,
            log_error: false,
            history: VecDeque::new(),
            _events: listener,
        };
        theme::sync(&this.prefs, window, cx);
        this.send(Command::Run(Job::Load), window, cx);
        this
    }

    fn send(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.rejected = false;
        match self.commands.dispatch(cmd) {
            Ok(Receipt::Opened(Page::Settings)) => self.open_settings_dialog(window, cx),
            Ok(Receipt::Opened(page)) => {
                if window.has_active_dialog(cx) {
                    window.close_dialog(cx);
                }
                self.page = page;
            }
            Ok(Receipt::Queued(id)) => match cmd {
                Command::Run(Job::Save(_)) => self.saving = Some(id),
                Command::Run(Job::Check) => self.checking = Some(id),
                _ => {}
            },
            Err(_) => self.rejected = true,
        }
        cx.notify();
    }

    fn change(&mut self, prefs: Preferences, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready || self.prefs == prefs {
            return;
        }
        self.prefs = prefs;
        theme::sync(&self.prefs, window, cx);
        self.send(Command::Run(Job::Save(prefs)), window, cx);
        if self.rejected {
            self.settings_error = true;
            self.saving = None;
        }
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Started(id, job) => self.active = Some((id, job)),
            Event::Finished {
                id,
                job,
                at,
                result,
                logged,
            } => {
                self.active = None;
                self.log_error = !logged;
                match job {
                    Job::Load => {
                        self.ready = true;
                        self.settings_error = result.is_err();
                        if let Ok(p) = &result {
                            self.prefs = *p;
                            theme::sync(&self.prefs, window, cx);
                        }
                    }
                    // 旧保存回执只进入历史，不能覆盖刚切换的主题、材质或语言。
                    Job::Save(_) if self.saving == Some(id) => {
                        self.saving = None;
                        self.settings_error = result.is_err();
                    }
                    Job::Check if self.checking == Some(id) => self.checking = None,
                    _ => {}
                }
                let s = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                self.history.push_front(Entry {
                    id,
                    job,
                    time: format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60),
                    success: result.is_ok(),
                    logged,
                });
                self.history.truncate(50);
            }
        }
        cx.notify();
    }
}
