//! 内置页面共享同一套路由和命令。所有可见文本从这里选择语言。
use super::*;
use gpui_kit::{
    assets::IconName as I,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::FluentBuilder,
};

fn row() -> Div {
    div().flex().items_center()
}
fn col() -> Div {
    div().flex().flex_col()
}
fn icon(i: I, n: f32) -> Icon {
    Icon::new(i).with_size(px(n))
}
fn panel(t: &Theme) -> Div {
    col()
        .rounded_xl()
        .border_1()
        .border_color(t.border)
        .bg(t.background)
        .overflow_hidden()
        .flex_shrink_0()
}

impl Workstation {
    fn tr(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.prefs.english { en } else { zh }
    }
    fn title(&self, p: Page) -> (&'static str, I) {
        match p {
            Page::Overview => (self.tr("概览", "Overview"), I::LayoutDashboard),
            Page::Tasks => (self.tr("后台任务", "Tasks"), I::ListChecks),
            Page::Logs => (self.tr("运行日志", "Logs"), I::ScrollText),
            Page::Settings => (self.tr("设置", "Settings"), I::Settings),
        }
    }
    fn action(&self, job: Job) -> &'static str {
        match job {
            Job::Load => self.tr("加载工作站配置", "Load preferences"),
            Job::Check => self.tr("检查便携目录", "Check portable folder"),
            Job::Save(_) => self.tr("保存偏好设置", "Save preferences"),
        }
    }
    fn nav(&self, page: Page, cx: &Context<Self>) -> Button {
        let t = cx.theme();
        let (label, symbol) = self.title(page);
        let selected = self.page == page;
        Button::new(page.id())
            .ghost()
            .w_full()
            .h_10()
            .accessibility_label(label)
            .when(selected, |b| b.bg(t.sidebar_accent).text_color(t.primary))
            .child(
                row()
                    .w_full()
                    .gap_3()
                    .child(icon(symbol, 18.))
                    .child(label)
                    .when(selected, |d| {
                        d.font_weight(FontWeight::SEMIBOLD)
                            .child(div().flex_1())
                            .child(div().size_1p5().rounded_full().bg(t.primary))
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.send(Command::Open(page), cx)))
    }

    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        col()
            .w(px(206.))
            .h_full()
            .flex_shrink_0()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.sidebar_border)
            .p_4()
            .gap_1()
            .child(
                row()
                    .px_2()
                    .h_16()
                    .mb_4()
                    .gap_3()
                    .child(
                        row()
                            .size_9()
                            .justify_center()
                            .rounded_lg()
                            .bg(t.primary)
                            .text_color(t.primary_foreground)
                            .child(icon(I::Layers, 22.)),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_xl()
                            .child("Nexora"),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .mb_2()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(self.tr("工作区", "Workspace")),
            )
            .children(
                self.commands
                    .pages()
                    .iter()
                    .copied()
                    .filter(|&p| p != Page::Settings)
                    .map(|p| self.nav(p, cx)),
            )
            .child(div().flex_1())
            .child(self.nav(Page::Settings, cx))
            .child(
                row()
                    .mt_3()
                    .pt_4()
                    .px_3()
                    .border_t_1()
                    .border_color(t.sidebar_border)
                    .justify_between()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(self.tr("轻量版", "Portable"))
                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
            )
    }

    fn check_button(&self, cx: &Context<Self>) -> Button {
        Button::new("portable-check")
            .outline()
            .icon(icon(I::FolderCheck, 16.))
            .label(if self.checking.is_some() {
                self.tr("检查中…", "Checking…")
            } else {
                self.action(Job::Check)
            })
            .disabled(!self.ready || self.checking.is_some())
            .on_click(cx.listener(|this, _, _, cx| this.send(Command::Run(Job::Check), cx)))
    }

    fn overview(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let bright = hsla(0., 0., 1., 1.);
        let recent = self.history.iter().find(|e| e.job == Job::Check);
        let message = match recent.map(|e| e.success) {
            None => self.tr(
                "设置和日志随程序一起保存。",
                "Settings and logs stay beside the app.",
            ),
            Some(true) => self.tr(
                "配置有效，程序目录可读写。",
                "Settings are valid. The folder is writable.",
            ),
            Some(false) => self.tr(
                "请检查配置文件和目录写入权限。",
                "Check settings and folder permissions.",
            ),
        };
        let banner = row()
            .relative()
            .overflow_hidden()
            .flex_shrink_0()
            .rounded_xl()
            .p_6()
            .h(px(180.))
            .bg(linear_gradient(
                115.,
                linear_color_stop(hsla(0.64, 0.67, 0.43, 1.), 0.),
                linear_color_stop(hsla(0.72, 0.72, 0.61, 1.), 1.),
            ))
            .children([110., 166., 222., 278., 334.].map(|size| {
                div()
                    .absolute()
                    .size(px(size))
                    .right(px(102. - size / 2.))
                    .top(px(90. - size / 2.))
                    .rounded_full()
                    .border_1()
                    .border_color(bright.opacity(0.21))
            }))
            .child(
                row()
                    .absolute()
                    .right(px(64.))
                    .size(px(76.))
                    .rounded_2xl()
                    .justify_center()
                    .bg(bright.opacity(0.15))
                    .border_1()
                    .border_color(bright.opacity(0.36))
                    .text_color(bright)
                    .child(icon(I::Layers, 42.)),
            )
            .child(
                col()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .text_color(bright)
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child(self.tr("便携工作站", "Portable workspace")),
                    )
                    .child(div().text_color(bright.opacity(0.9)).child(message))
                    .child(
                        div()
                            .mt_3()
                            .text_color(t.foreground)
                            .child(self.check_button(cx)),
                    ),
            );
        col()
            .gap_5()
            .child(banner)
            .child(
                row().gap_4().children(
                    [
                        (
                            I::Palette,
                            self.tr("外观", "Appearance"),
                            if self.prefs.dark {
                                self.tr("深色", "Dark")
                            } else {
                                self.tr("浅色", "Light")
                            },
                        ),
                        (
                            I::Globe,
                            self.tr("语言", "Language"),
                            if self.prefs.english {
                                "English"
                            } else {
                                "简体中文"
                            },
                        ),
                        (
                            I::HardDrive,
                            self.tr("数据位置", "Storage"),
                            self.tr("程序目录", "App folder"),
                        ),
                    ]
                    .into_iter()
                    .map(|(symbol, key, value)| {
                        panel(t)
                            .flex_1()
                            .p_4()
                            .gap_2()
                            .child(
                                row()
                                    .text_color(t.muted_foreground)
                                    .text_sm()
                                    .gap_2()
                                    .child(icon(symbol, 16.))
                                    .child(key),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_base()
                                    .child(value),
                            )
                    }),
                ),
            )
            .child(self.records(false, true, cx))
    }

    fn records(&self, logs: bool, short: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let mut list = panel(t).child(
            row()
                .h(px(56.))
                .px_5()
                .justify_between()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if short {
                            self.tr("最近任务", "Recent tasks")
                        } else {
                            self.tr("本次会话", "This session")
                        }),
                )
                .when(short, |d| {
                    d.child(
                        Button::new("all")
                            .ghost()
                            .small()
                            .label(self.tr("查看全部", "View all"))
                            .icon(icon(I::ArrowRight, 15.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(Command::Open(Page::Tasks), cx)
                            })),
                    )
                })
                .when(!short, |d| {
                    d.child(div().text_xs().text_color(t.muted_foreground).child("UTC"))
                }),
        );
        if !logs && let Some((_, job)) = self.active {
            list = list.child(
                row()
                    .gap_3()
                    .px_5()
                    .h_12()
                    .child(icon(I::Activity, 16.))
                    .child(self.action(job))
                    .child(self.tr("运行中", "Running")),
            );
        }
        for e in self.history.iter().take(if short { 3 } else { 50 }) {
            let (label, color, symbol) = if e.success {
                (self.tr("成功", "Success"), t.success, I::CircleCheck)
            } else {
                (self.tr("失败", "Failed"), t.danger, I::CircleX)
            };
            let name = if logs {
                match e.job {
                    Job::Check => "portable.check",
                    Job::Save(_) => "settings.save",
                    Job::Load => "settings.load",
                }
            } else {
                self.action(e.job)
            };
            list = list.child(
                row()
                    .id(("event", e.id))
                    .border_t_1()
                    .border_color(t.border)
                    .h_12()
                    .px_5()
                    .gap_3()
                    .child(icon(symbol, 17.).text_color(color))
                    .child(name)
                    .when(logs && !e.logged, |d| {
                        d.child(self.tr("未写入", "Not logged"))
                    })
                    .child(div().flex_1())
                    .child(div().text_sm().child(label))
                    .child(
                        div()
                            .text_color(t.muted_foreground)
                            .text_sm()
                            .child(if short {
                                format!("{} UTC", e.time)
                            } else {
                                e.time.clone()
                            }),
                    ),
            );
        }
        list
    }
    fn choice(
        &self,
        id: &'static str,
        label: &'static str,
        symbol: I,
        prefs: Preferences,
        cx: &Context<Self>,
    ) -> Button {
        let selected = prefs == self.prefs;
        Button::new(id)
            .label(label)
            .icon(icon(if selected { I::Check } else { symbol }, 16.))
            .disabled(!self.ready)
            .map(|b| if selected { b.primary() } else { b.outline() })
            .on_click(cx.listener(move |this, _, _, cx| this.change(prefs, cx)))
    }
    fn settings(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let p = self.prefs;
        let line = |symbol, label: &'static str| {
            row()
                .p_5()
                .gap_3()
                .child(icon(symbol, 19.).text_color(t.primary))
                .child(label)
                .child(div().flex_1())
        };
        col()
            .gap_5()
            .child(
                panel(t)
                    .child(
                        line(I::Palette, self.tr("主题", "Theme"))
                            .child(self.choice(
                                "light",
                                self.tr("浅色", "Light"),
                                I::Sun,
                                Preferences { dark: false, ..p },
                                cx,
                            ))
                            .child(self.choice(
                                "dark",
                                self.tr("深色", "Dark"),
                                I::Moon,
                                Preferences { dark: true, ..p },
                                cx,
                            )),
                    )
                    .child(
                        line(I::Languages, self.tr("界面语言", "Language"))
                            .border_t_1()
                            .border_color(t.border)
                            .child(self.choice(
                                "zh",
                                "简体中文",
                                I::Globe,
                                Preferences {
                                    english: false,
                                    ..p
                                },
                                cx,
                            ))
                            .child(self.choice(
                                "en",
                                "English",
                                I::Globe,
                                Preferences { english: true, ..p },
                                cx,
                            )),
                    ),
            )
            .child(
                panel(t)
                    .p_5()
                    .gap_3()
                    .child(
                        row()
                            .gap_2()
                            .child(icon(I::Folder, 18.))
                            .child(self.tr("便携数据", "Portable data")),
                    )
                    .child(div().text_color(t.muted_foreground).child(self.tr(
                        "以下文件保存在 Nexora 程序所在目录。",
                        "These files stay in the Nexora application folder.",
                    )))
                    .child("settings.toml")
                    .child("logs/nexora.log"),
            )
            .when(self.saving.is_some(), |d| {
                d.child(self.tr("正在保存…", "Saving…"))
            })
    }
}

impl Render for Workstation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let content = match self.page {
            Page::Overview => self.overview(cx),
            Page::Settings => self.settings(cx),
            Page::Tasks => self.records(false, false, cx),
            Page::Logs => self.records(true, false, cx),
        };
        row()
            .size_full()
            .track_focus(&self.focus)
            .bg(t.background)
            .text_color(t.foreground)
            .text_sm()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.control
                    && let Some(page) = shortcut(&event.keystroke.key)
                {
                    this.send(Command::Open(page), cx);
                }
            }))
            .child(self.sidebar(cx))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        row()
                            .px_8()
                            .h_20()
                            .flex_shrink_0()
                            .justify_between()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.title(self.page).0),
                            )
                            .when(self.page == Page::Tasks, |d| d.child(self.check_button(cx)))
                            .when(self.page == Page::Overview, |d| {
                                d.child(
                                    Button::new("theme")
                                        .ghost()
                                        .icon(icon(
                                            if self.prefs.dark { I::Sun } else { I::Moon },
                                            18.,
                                        ))
                                        .tooltip(self.tr("切换主题", "Toggle theme"))
                                        .disabled(!self.ready)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.change(
                                                Preferences {
                                                    dark: !this.prefs.dark,
                                                    ..this.prefs
                                                },
                                                cx,
                                            )
                                        })),
                                )
                            }),
                    )
                    .when(self.rejected, |d| {
                        d.child(div().px_8().pb_3().text_color(t.danger).child(
                            self.tr("未受理，请稍后重试。", "Not accepted. Try again later."),
                        ))
                    })
                    .when(self.settings_error, |d| {
                        d.child(div().px_8().pb_3().text_color(t.danger).child(self.tr(
                            "设置仅在本次生效，请检查配置和写入权限。",
                            "Session only. Check settings and write access.",
                        )))
                    })
                    .when(self.log_error, |d| {
                        d.child(
                            div()
                                .px_8()
                                .pb_3()
                                .text_color(t.danger)
                                .child(self.tr("日志写入失败", "Could not save logs")),
                        )
                    })
                    .child(
                        col()
                            .id(SharedString::from(format!("content-{}", self.page.id())))
                            .overflow_y_scroll()
                            .flex_1()
                            .min_h_0()
                            .px_8()
                            .pb_8()
                            .child(content),
                    ),
            )
    }
}

/// 快捷键按稳定路由解析，注册顺序和本地化标题不参与匹配。
fn shortcut(key: &str) -> Option<Page> {
    match key {
        "1" => Some(Page::Overview),
        "2" => Some(Page::Tasks),
        "3" => Some(Page::Logs),
        "4" => Some(Page::Settings),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Page, shortcut};
    #[test]
    fn shortcuts_match_sidebar_order() {
        assert_eq!(
            ["1", "2", "3", "4"].map(shortcut),
            [
                Some(Page::Overview),
                Some(Page::Tasks),
                Some(Page::Logs),
                Some(Page::Settings)
            ]
        );
        assert_eq!(shortcut("5"), None);
    }
}
