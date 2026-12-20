//! GPUI 实体只持有页面与会话快照。入口负责后台工作线程的生命周期。
mod view;
use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};
use nexora_core::{Command, Commands, Event, Job, Page, Preferences, Receipt, Receiver};
use std::{collections::VecDeque, time::UNIX_EPOCH};

pub fn run(commands: Commands, events: Receiver<Event>) {
    application().with_assets(assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1040.), px(700.)), cx)),
            window_min_size: Some(size(px(760.), px(540.))),
            ..Default::default()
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
        let listener = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            commands,
            focus,
            page: Page::Overview,
            prefs: Preferences::default(),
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
        this.apply_theme(cx);
        this.send(Command::Run(Job::Load), cx);
        this
    }

    fn apply_theme(&self, cx: &mut App) {
        let dark = self.prefs.dark;
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );
        Theme::update(cx, |t| {
            t.font_size = px(16.);
            t.radius = px(8.);
            t.colors.primary = hsla(0.65, 0.76, if dark { 0.73 } else { 0.55 }, 1.);
            t.colors.primary_hover = hsla(0.65, 0.76, if dark { 0.78 } else { 0.50 }, 1.);
            t.colors.primary_active = hsla(0.65, 0.76, if dark { 0.68 } else { 0.45 }, 1.);
            t.colors.sidebar = hsla(0.64, 0.24, if dark { 0.115 } else { 0.968 }, 1.);
            t.colors.sidebar_accent = t.colors.primary.opacity(if dark { 0.19 } else { 0.11 });
        });
    }

    fn send(&mut self, cmd: Command, cx: &mut Context<Self>) {
        self.rejected = false;
        match self.commands.dispatch(cmd) {
            Ok(Receipt::Opened(page)) => self.page = page,
            Ok(Receipt::Queued(id)) => match cmd {
                Command::Run(Job::Save(_)) => self.saving = Some(id),
                Command::Run(Job::Check) => self.checking = Some(id),
                _ => {}
            },
            Err(_) => self.rejected = true,
        }
        cx.notify();
    }

    fn change(&mut self, prefs: Preferences, cx: &mut Context<Self>) {
        if !self.ready || self.prefs == prefs {
            return;
        }
        self.prefs = prefs;
        self.apply_theme(cx);
        self.send(Command::Run(Job::Save(prefs)), cx);
        if self.rejected {
            self.settings_error = true;
            self.saving = None;
        }
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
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
                            self.apply_theme(cx);
                        }
                    }
                    // 旧保存回执只进入历史，不能覆盖刚切换的主题或语言。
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
