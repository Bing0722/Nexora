//! 主窗口壳层与工作区页面（概览 / 后台任务 / 运行日志）。
//! - 顶栏精简为品牌与版本胶囊 + 更新徽标 + 快捷外观浮层；
//! - 侧栏折叠按钮位于左侧导航栏顶部工作区行，支持平滑伸缩与选中胶囊滑动动画。

use super::{Entry, Workstation, copy, kit, theme};
use gpui_kit::{
    assets::IconName as Glyph,
    base::motion::Transition,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, TitleBar, WindowExt,
        animation::ease_out_cubic,
        button::{Button, ButtonVariants},
        h_flex,
        kbd::Kbd,
        popover::Popover,
        scroll::ScrollableElement as _,
        tab::TabBar,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{BackdropStyle, Command, Job, Page, Preferences, ThemePreset};
use nexora_core::{Level, Release};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TaskFilter {
    #[default]
    All,
    Success,
    Failed,
}

impl TaskFilter {
    fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Success => 1,
            Self::Failed => 2,
        }
    }

    fn from_index(ix: usize) -> Self {
        match ix {
            1 => Self::Success,
            2 => Self::Failed,
            _ => Self::All,
        }
    }

    fn matches(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Success => entry.success,
            Self::Failed => !entry.success,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LogFilter {
    #[default]
    All,
    Info,
    Warning,
    Error,
    Unlogged,
}

impl LogFilter {
    fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Info => 1,
            Self::Warning => 2,
            Self::Error => 3,
            Self::Unlogged => 4,
        }
    }

    fn from_index(ix: usize) -> Self {
        match ix {
            1 => Self::Info,
            2 => Self::Warning,
            3 => Self::Error,
            4 => Self::Unlogged,
            _ => Self::All,
        }
    }

    fn matches(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Info => entry.job.level(entry.success) == Level::Info,
            Self::Warning => entry.job.level(entry.success) == Level::Warning,
            Self::Error => entry.job.level(entry.success) == Level::Error,
            Self::Unlogged => entry.logged == Some(false),
        }
    }
}

fn page_icon(page: Page) -> Glyph {
    match page {
        Page::Overview => Glyph::LayoutDashboard,
        Page::Packages => Glyph::Package,
        Page::Plugins => Glyph::Blocks,
        Page::Tasks => Glyph::ListChecks,
        Page::Logs => Glyph::ScrollText,
        Page::Settings => Glyph::Settings,
    }
}

fn page_index(page: Page) -> usize {
    match page {
        Page::Overview => 0,
        Page::Packages => 1,
        Page::Plugins => 2,
        Page::Tasks => 3,
        Page::Logs => 4,
        Page::Settings => 0,
    }
}

impl Workstation {
    /// 直接读取各来源的活动代次，切换页面或来源时不复制执行状态。
    fn running_tasks(&self) -> Vec<(&'static str, String, String, Option<f32>)> {
        let en = self.prefs.english;
        let mut rows = Vec::new();
        for provider in super::schema_view::PackageProviderId::ALL {
            let slot = self.packages.provider(provider);
            if !slot.mutating {
                continue;
            }
            let id = provider.id();
            if let Some(p) = &slot.progress {
                let (status, pct) = if p.total > 1 {
                    let done = p.current.saturating_sub(1);
                    (
                        format!("{done}/{}", p.total),
                        Some(100. * done as f32 / p.total as f32),
                    )
                } else {
                    (copy::running(en).into(), None)
                };
                rows.push((
                    id,
                    format!("{id} · {} {}", copy::pkg_operation(p.kind, en), p.target),
                    status,
                    pct,
                ));
            } else {
                rows.push((id, id.to_string(), copy::pkg_queued(en).into(), None));
            }
        }
        match &self.release {
            Release::Downloading {
                info,
                downloaded,
                total,
            } => {
                let pct = super::update_ui::download_percent(*downloaded, *total);
                rows.push((
                    "self-update",
                    format!("Nexora {}", info.version),
                    pct.map_or_else(
                        || copy::update_downloading_label(en).into(),
                        |p| format!("{p:.0}%"),
                    ),
                    pct,
                ));
            }
            Release::Verifying(info) => rows.push((
                "self-update",
                format!("Nexora {}", info.version),
                copy::update_verifying_short(en).into(),
                None,
            )),
            _ => {}
        }
        rows
    }
    fn progress_rows(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = cx.theme();
        self.running_tasks()
            .into_iter()
            .map(|(id, title, status, pct)| {
                v_flex()
                    .id(SharedString::from(format!("active-{id}")))
                    .px_5()
                    .py_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(t.border.opacity(0.6))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .child(div().text_xs().text_color(t.primary).child(status)),
                    )
                    .child(
                        gpui_kit::component::progress::Progress::new(SharedString::from(format!(
                            "progress-{id}"
                        )))
                        .loading(pct.is_none())
                        .color(t.chart_1)
                        .value(pct.unwrap_or_default()),
                    )
                    .into_any_element()
            })
            .collect()
    }
    fn check_button(&self, id: &'static str, compact: bool, cx: &Context<Self>) -> Button {
        let en = self.prefs.english;
        // 仅当任务持续超过延迟门限时才切换至「检查中…」，消除瞬时本地检查的闪屏抖动。
        let show_busy = self.checking_visible;
        let label = if show_busy {
            copy::checking(en)
        } else {
            copy::job_label(&Job::Check, en)
        };
        let mut btn = Button::new(id)
            .outline()
            .small()
            .icon(Icon::new(Glyph::FolderCheck).small())
            .disabled(!self.ready || self.checking.is_some())
            .accessibility_label(label)
            .on_click(cx.listener(|this, _, w, cx| this.send(Command::Run(Job::Check), w, cx)));
        if compact {
            btn = btn.tooltip(label);
        } else {
            btn = btn.label(label);
        }
        btn
    }

    fn quick_appearance_popover(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let en = self.prefs.english;
        let prefs = self.prefs.clone();
        let theme_ix = ThemePreset::ALL
            .iter()
            .position(|&p| p == prefs.theme)
            .unwrap_or(1);
        let backdrop_ix = BackdropStyle::ALL
            .iter()
            .position(|&b| b == prefs.backdrop)
            .unwrap_or(0);

        // 外层拦截 MouseDown 防止 Windows TitleBar 拖拽区吞掉按钮点击。
        div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                kit::apply_elevated_surface(
                    Popover::new("quick-appearance")
                        .anchor(Anchor::TopRight)
                        .arrow(true)
                        .trigger(
                            Button::new("quick-appearance-btn")
                                .ghost()
                                .small()
                                .icon(Icon::new(Glyph::Palette).small())
                                .accessibility_label(copy::quick_appearance(en))
                                .tooltip(copy::quick_appearance(en)),
                        ),
                    cx,
                )
                .content(move |_, _, cx| {
                    let t = cx.theme();
                    let view_theme = view.clone();
                    let view_backdrop = view.clone();
                    let view_settings = view.clone();
                    v_flex()
                        .w(rems(23.))
                        .p_3()
                        .gap_3()
                        .text_sm()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(copy::quick_appearance(en)),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(copy::theme_label(en)),
                                )
                                .child(
                                    h_flex().flex_wrap().gap_1p5().children(
                                        ThemePreset::ALL.into_iter().enumerate().map(
                                            |(ix, preset)| {
                                                let selected = ix == theme_ix;
                                                let v = view_theme.clone();
                                                Button::new(SharedString::from(format!(
                                                    "quick-theme-{}",
                                                    preset.id()
                                                )))
                                                .small()
                                                .when(selected, |b| b.primary())
                                                .when(!selected, |b| b.outline())
                                                .label(copy::theme_name(preset, en))
                                                .on_click(move |_, w, cx| {
                                                    let _ = v.update(cx, |this, cx| {
                                                        let next = Preferences {
                                                            theme: preset,
                                                            ..this.prefs.clone()
                                                        };
                                                        this.change(next, w, cx);
                                                    });
                                                })
                                            },
                                        ),
                                    ),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(copy::backdrop_label(en)),
                                )
                                .child(
                                    TabBar::new("quick-backdrop")
                                        .segmented()
                                        .small()
                                        .selected_index(backdrop_ix)
                                        .children(
                                            BackdropStyle::ALL
                                                .into_iter()
                                                .map(|b| copy::backdrop_name(b, en)),
                                        )
                                        .on_click(move |ix: &usize, w, cx| {
                                            if let Some(&backdrop) = BackdropStyle::ALL.get(*ix) {
                                                let _ = view_backdrop.update(cx, |this, cx| {
                                                    let next = Preferences {
                                                        backdrop,
                                                        ..this.prefs.clone()
                                                    };
                                                    this.change(next, w, cx);
                                                });
                                            }
                                        }),
                                ),
                        )
                        .child(
                            div().pt_2().border_t_1().border_color(t.border).child(
                                Button::new("quick-open-settings")
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .icon(Icon::new(Glyph::SlidersHorizontal).xsmall())
                                    .label(copy::open_full_settings(en))
                                    .on_click(move |_, w, cx| {
                                        let _ = view_settings.update(cx, |this, cx| {
                                            this.send(Command::Open(Page::Settings), w, cx);
                                        });
                                    }),
                            ),
                        )
                }),
            )
    }

    fn render_title_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;

        TitleBar::new().h_10().child(
            h_flex()
                .flex_1()
                .min_w_0()
                .px_2()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .child(kit::app_mark(20., cx))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Nexora"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_full()
                                .bg(t.muted.opacity(0.65))
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                        ),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .items_center()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .when(self.checking_visible, |row| {
                            row.child(kit::ShimmerHint::new(copy::running(en)))
                        })
                        .when_some(self.render_title_update_badge(cx), |row, badge| {
                            row.child(badge)
                        })
                        .child(self.quick_appearance_popover(cx)),
                ),
        )
    }

    fn nav_item(
        &self,
        page: Page,
        selected: bool,
        show_labels: bool,
        badge: Option<String>,
        alert_dot: bool,
        cx: &Context<Self>,
    ) -> Button {
        let t = cx.theme();
        let en = self.prefs.english;
        let label = copy::page_title(page, en);
        let is_settings = page == Page::Settings;

        let mut btn = Button::new(SharedString::from(format!("nav-{}", page.id())))
            .ghost()
            .h_9()
            .w_full()
            .accessibility_label(label)
            .when(is_settings && selected, |b| {
                b.bg(t.sidebar_accent).text_color(t.foreground)
            })
            .when(!show_labels, |b| b.tooltip(label).px_0())
            .when(show_labels, |b| b.px_2p5())
            .on_click(cx.listener(move |this, _, w, cx| {
                this.send(Command::Open(page), w, cx);
            }));

        if !show_labels {
            btn = btn.child(
                h_flex()
                    .w_full()
                    .justify_center()
                    .items_center()
                    .relative()
                    .child(Icon::new(page_icon(page)).small().text_color(if selected {
                        t.primary
                    } else {
                        t.muted_foreground
                    }))
                    .when(alert_dot, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_2()
                                .size_1p5()
                                .rounded_full()
                                .bg(t.danger),
                        )
                    }),
            );
        } else {
            btn = btn.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2p5()
                    .child(Icon::new(page_icon(page)).small().text_color(if selected {
                        t.primary
                    } else {
                        t.muted_foreground
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(label),
                    )
                    .when(alert_dot, |row| {
                        row.child(div().size_1p5().rounded_full().bg(t.danger))
                    })
                    .when_some(badge, |row, count| {
                        row.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_full()
                                .bg(t.muted)
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(count),
                        )
                    }),
            );
        }
        btn
    }

    fn render_sidebar(
        &self,
        settings_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let en = self.prefs.english;
        let collapsed = self.sidebar_collapsed;
        let target_open = if collapsed { 0.0_f32 } else { 1.0_f32 };
        let open_ratio = self
            .sidebar_anim
            .sample(
                target_open,
                Transition::new(Duration::from_millis(220)),
                window,
                cx,
            )
            .value
            .clamp(0.0, 1.0);
        let nav_offset = self
            .nav_anim
            .sample(
                page_index(self.page) as f32,
                Transition::new(Duration::from_millis(200)),
                window,
                cx,
            )
            .value;

        let t = cx.theme();
        let show_labels = open_ratio > 0.55;
        let sidebar_width = rems(3.75 + 9.75 * open_ratio);
        let recipe = cx
            .global::<theme::Palette>()
            .surface(theme::SurfaceTier::Sidebar);
        let count = self.running_tasks().len();
        let task_count = (count > 0).then(|| count.to_string());

        let toggle_btn = Button::new("sidebar-toggle")
            .ghost()
            .small()
            .icon(
                Icon::new(if collapsed {
                    Glyph::PanelLeftOpen
                } else {
                    Glyph::PanelLeftClose
                })
                .small(),
            )
            .accessibility_label(copy::toggle_sidebar(en, collapsed))
            .tooltip(copy::toggle_sidebar(en, collapsed))
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar_collapsed = !this.sidebar_collapsed;
                cx.notify();
            }));

        v_flex()
            .w(sidebar_width)
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(recipe.bg)
            .p_2p5()
            .gap_1()
            .child(
                div().mb_2().child(
                    self.check_button("sidebar-check", !show_labels, cx)
                        .w_full(),
                ),
            )
            // 折叠按钮置于侧栏工作区标题行，完全脱离 TitleBar 系统拖拽区域。
            .child(if show_labels {
                h_flex()
                    .h_7()
                    .mb_0p5()
                    .px_2p5()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted_foreground)
                            .truncate()
                            .child(copy::workspace_group(en)),
                    )
                    .child(toggle_btn)
                    .into_any_element()
            } else {
                h_flex()
                    .h_7()
                    .mb_0p5()
                    .justify_center()
                    .items_center()
                    .child(toggle_btn)
                    .into_any_element()
            })
            .child(
                v_flex()
                    .relative()
                    .gap_1()
                    // 平滑滑动的圆角玻璃选中胶囊（不绘制左侧竖条）。
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(rems(nav_offset * 2.5))
                            .h_9()
                            .rounded_md()
                            .bg(t.sidebar_accent)
                            .when(settings_open, |el| el.opacity(0.35)),
                    )
                    .children(
                        self.commands
                            .pages()
                            .iter()
                            .copied()
                            .filter(|&p| p != Page::Settings)
                            .map(|p| {
                                let badge =
                                    (p == Page::Tasks).then(|| task_count.clone()).flatten();
                                let alert_dot = p == Page::Logs && self.log_error;
                                let selected = !settings_open && self.page == p;
                                self.nav_item(p, selected, show_labels, badge, alert_dot, cx)
                            }),
                    ),
            )
            .child(div().flex_1())
            .child(self.nav_item(Page::Settings, settings_open, show_labels, None, false, cx))
    }

    fn overview_page(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let display_family = theme::display_font_family(cx);
        let recent_check = self.history.iter().find(|e| e.job == Job::Check);
        let (status_tone, status_label, status_icon, message) = if self.checking_visible {
            (
                kit::Tone::Info,
                copy::running(en),
                Glyph::Activity,
                copy::portable_pending(en),
            )
        } else {
            match recent_check.map(|e| e.success) {
                Some(true) => (
                    kit::Tone::Success,
                    copy::status_success(en),
                    Glyph::CircleCheck,
                    copy::portable_ready(en),
                ),
                Some(false) => (
                    kit::Tone::Danger,
                    copy::status_failed(en),
                    Glyph::CircleX,
                    copy::portable_failed(en),
                ),
                None => (
                    kit::Tone::Neutral,
                    copy::portable_edition(en),
                    Glyph::HardDrive,
                    copy::portable_pending(en),
                ),
            }
        };

        let hero = kit::surface_card(cx).p_6().child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_5()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_4()
                        .items_center()
                        .child(kit::app_mark(52., cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .gap_2p5()
                                        .items_center()
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .font_family(display_family)
                                                .text_2xl()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(
                                                    cx.global::<theme::Palette>().hero_number,
                                                )
                                                .child(copy::hero_title(en)),
                                        )
                                        .child(
                                            kit::StatusPill::new("hero-status", status_label)
                                                .tone(status_tone)
                                                .icon(status_icon)
                                                .pulse(self.checking_visible),
                                        ),
                                )
                                // 固定单行截断，防止状态文案切换时引发整页纵向跳动。
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(t.muted_foreground)
                                        .truncate()
                                        .child(message),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2p5()
                        .child(
                            Button::new("hero-check")
                                .primary()
                                .icon(Icon::new(Glyph::FolderCheck).small())
                                .label(if self.checking_visible {
                                    copy::checking(en)
                                } else {
                                    copy::job_label(&Job::Check, en)
                                })
                                .disabled(!self.ready || self.checking.is_some())
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.send(Command::Run(Job::Check), w, cx);
                                })),
                        )
                        .child(
                            Button::new("hero-settings")
                                .outline()
                                .icon(Icon::new(Glyph::Settings).small())
                                .label(copy::page_title(Page::Settings, en))
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.send(Command::Open(Page::Settings), w, cx);
                                })),
                        ),
                ),
        );

        let kpis = [
            kit::MetricCard::new(
                Glyph::Palette,
                copy::kpi_theme(en),
                copy::theme_name(self.prefs.theme, en),
            )
            .accent(true),
            kit::MetricCard::new(
                Glyph::Sparkles,
                copy::kpi_material(en),
                copy::backdrop_name(self.prefs.backdrop, en),
            ),
            kit::MetricCard::new(
                Glyph::Globe,
                copy::kpi_language(en),
                if en { "English" } else { "简体中文" },
            ),
            kit::MetricCard::new(
                Glyph::ListChecks,
                copy::kpi_session_tasks(en),
                (self.tasks.len() + self.running_tasks().len()).to_string(),
            ),
        ];
        let kpi_grid = if narrow {
            let mut it = kpis.into_iter();
            v_flex()
                .gap_3()
                .child(h_flex().gap_3().children(it.by_ref().take(2)))
                .child(h_flex().gap_3().children(it))
                .into_any_element()
        } else {
            h_flex().gap_3().children(kpis).into_any_element()
        };

        let recent_card = kit::surface_card(cx)
            .flex_1()
            .min_w_0()
            .child(
                h_flex()
                    .h_12()
                    .px_5()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(copy::recent_tasks(en)),
                    )
                    .child(
                        Button::new("overview-view-all")
                            .ghost()
                            .small()
                            .accessibility_label(copy::view_all(en))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(copy::view_all(en))
                                    .child(Icon::new(Glyph::ChevronRight).xsmall()),
                            )
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.send(Command::Open(Page::Tasks), w, cx);
                            })),
                    ),
            )
            .children(self.progress_rows(cx))
            .when(
                self.tasks.is_empty() && self.running_tasks().is_empty(),
                |card| {
                    card.child(
                        div()
                            .px_5()
                            .py_6()
                            .border_t_1()
                            .border_color(t.border.opacity(0.6))
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(copy::no_records(en)),
                    )
                },
            )
            .children(self.tasks.iter().take(5).map(|e| {
                let (tone, label, icon) = if e.success {
                    (
                        kit::Tone::Success,
                        copy::status_success(en),
                        Glyph::CircleCheck,
                    )
                } else {
                    (kit::Tone::Danger, copy::status_failed(en), Glyph::CircleX)
                };
                h_flex()
                    .h_11()
                    .px_5()
                    .gap_3()
                    .border_t_1()
                    .border_color(t.border.opacity(0.6))
                    .child(
                        Icon::new(icon)
                            .small()
                            .text_color(kit::tone_colors(tone, cx).0),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(copy::entry_label(&e.job, en)),
                    )
                    .child(
                        kit::StatusPill::new(("ov-status", e.id), label)
                            .tone(tone)
                            .icon(icon),
                    )
                    .child(
                        div()
                            .w(rems(5.2))
                            .text_right()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(format!("{} UTC", e.time)),
                    )
            }));

        let rules = [
            (Glyph::Folder, copy::rule_single_dir(en)),
            (Glyph::Database, copy::rule_settings_schema(en)),
            (Glyph::RefreshCw, copy::rule_log_rotate(en)),
            (Glyph::ShieldCheck, copy::rule_no_secrets(en)),
        ];
        let rules_card = kit::surface_card(cx)
            .flex_1()
            .min_w_0()
            .child(
                h_flex().h_12().px_5().items_center().child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(copy::workspace_rules(en)),
                ),
            )
            .child(
                v_flex()
                    .px_5()
                    .py_3()
                    .gap_2p5()
                    .border_t_1()
                    .border_color(t.border.opacity(0.6))
                    .children(rules.into_iter().map(|(icon, text)| {
                        h_flex()
                            .gap_2p5()
                            .items_center()
                            .text_xs()
                            .text_color(t.secondary_foreground)
                            .child(Icon::new(icon).xsmall().text_color(t.primary))
                            .child(div().flex_1().min_w_0().child(text))
                    })),
            )
            .child(
                v_flex()
                    .px_5()
                    .py_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(t.border.opacity(0.6))
                    .children(["Ctrl+,", "Ctrl+B", "F5"].into_iter().map(|key| {
                        h_flex()
                            .justify_between()
                            .items_center()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(t.muted_foreground)
                                    .child(copy::shortcut_desc(en, key)),
                            )
                            .child(Kbd::label(key))
                    })),
            );

        let lower = if narrow {
            v_flex()
                .gap_4()
                .child(recent_card)
                .child(rules_card)
                .into_any_element()
        } else {
            h_flex()
                .gap_4()
                .items_stretch()
                .child(recent_card)
                .child(rules_card)
                .into_any_element()
        };

        v_flex().gap_5().child(hero).child(kpi_grid).child(lower)
    }

    fn tasks_page(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let mono = t.mono_font_family.clone();
        let total = self.tasks.len() + self.running_tasks().len();
        let ok_count = self.tasks.iter().filter(|e| e.success).count();
        let fail_count = self.tasks.len() - ok_count;
        let filtered: Vec<&Entry> = self
            .tasks
            .iter()
            .filter(|e| self.task_filter.matches(e))
            .collect();

        let header = h_flex()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        kit::StatusPill::new("tasks-total", format!("{total}"))
                            .tone(kit::Tone::Neutral),
                    )
                    .child(
                        kit::StatusPill::new(
                            "tasks-ok",
                            format!("{} {ok_count}", copy::status_success(en)),
                        )
                        .tone(kit::Tone::Success)
                        .icon(Glyph::CircleCheck),
                    )
                    .when(fail_count > 0, |row| {
                        row.child(
                            kit::StatusPill::new(
                                "tasks-fail",
                                format!("{} {fail_count}", copy::status_failed(en)),
                            )
                            .tone(kit::Tone::Danger)
                            .icon(Glyph::CircleX),
                        )
                    })
                    .child(
                        div()
                            .ml_1()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(copy::tasks_hint(en)),
                    ),
            )
            .child(
                h_flex().gap_2().items_center().child(
                    TabBar::new("tasks-filter")
                        .segmented()
                        .small()
                        .selected_index(self.task_filter.index())
                        .children([
                            copy::filter_all(en),
                            copy::status_success(en),
                            copy::status_failed(en),
                        ])
                        .on_click(cx.listener(|this, ix: &usize, _, cx| {
                            this.task_filter = TaskFilter::from_index(*ix);
                            cx.notify();
                        })),
                ),
            );

        let table = kit::surface_card(cx)
            .child(
                h_flex()
                    .h_10()
                    .px_5()
                    .gap_3()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted_foreground)
                    .child(div().w(rems(3.5)).child("#ID"))
                    .child(div().flex_1().child(copy::page_title(Page::Tasks, en)))
                    .child(div().w(rems(6.5)).child(copy::col_status(en)))
                    .child(div().w(rems(5.5)).text_right().child("UTC")),
            )
            .when(self.task_filter == TaskFilter::All, |card| {
                card.children(self.progress_rows(cx))
            })
            .when(
                filtered.is_empty()
                    && (self.task_filter != TaskFilter::All || self.running_tasks().is_empty()),
                |card| {
                    card.child(
                        v_flex()
                            .py_10()
                            .gap_3()
                            .items_center()
                            .border_t_1()
                            .border_color(t.border.opacity(0.6))
                            .child(div().text_xs().text_color(t.muted_foreground).child(
                                if self.tasks.is_empty() && self.running_tasks().is_empty() {
                                    copy::no_records(en)
                                } else {
                                    copy::no_filtered_records(en)
                                },
                            ))
                            .when(self.task_filter != TaskFilter::All, |col| {
                                col.child(
                                    Button::new("tasks-reset-filter")
                                        .outline()
                                        .small()
                                        .label(copy::reset_filter(en))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.task_filter = TaskFilter::All;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                },
            )
            .children(filtered.into_iter().map(|e| {
                let (tone, label, icon) = if e.success {
                    (
                        kit::Tone::Success,
                        copy::status_success(en),
                        Glyph::CircleCheck,
                    )
                } else {
                    (kit::Tone::Danger, copy::status_failed(en), Glyph::CircleX)
                };
                h_flex()
                    .id(("task-row", e.id))
                    .h_12()
                    .px_5()
                    .gap_3()
                    .border_t_1()
                    .border_color(t.border.opacity(0.6))
                    .child(
                        div()
                            .w(rems(3.5))
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(format!("#{}", e.id)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(copy::entry_label(&e.job, en)),
                    )
                    .child(
                        h_flex().w(rems(6.5)).child(
                            kit::StatusPill::new(("task-pill", e.id), label)
                                .tone(tone)
                                .icon(icon),
                        ),
                    )
                    .child(
                        div()
                            .w(rems(5.5))
                            .text_right()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(e.time.clone()),
                    )
            }));

        v_flex().gap_4().child(header).child(table)
    }

    fn logs_page(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let mono = t.mono_font_family.clone();
        let filtered: Vec<&Entry> = self
            .history
            .iter()
            .filter(|e| self.log_filter.matches(e))
            .collect();

        let header = h_flex()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap_3()
            .child(
                kit::StatusPill::new("logs-spec", copy::logs_spec(en))
                    .tone(kit::Tone::Neutral)
                    .icon(Glyph::ScrollText),
            )
            .child(
                TabBar::new("logs-filter")
                    .segmented()
                    .small()
                    .selected_index(self.log_filter.index())
                    .children([
                        copy::filter_all(en),
                        copy::level_label(Level::Info, en),
                        copy::level_label(Level::Warning, en),
                        copy::level_label(Level::Error, en),
                        copy::status_unlogged(en),
                    ])
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.log_filter = LogFilter::from_index(*ix);
                        cx.notify();
                    })),
            );

        let stream = kit::surface_card(cx)
            .child(
                h_flex()
                    .h_10()
                    .px_5()
                    .gap_3()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted_foreground)
                    .child(div().w(rems(5.5)).child("UTC"))
                    .child(div().flex_1().child(copy::page_title(Page::Logs, en)))
                    .child(div().w(rems(6.5)).child(copy::tr(en, "等级", "Level")))
                    .child(div().w(rems(5.5)).text_right().child(copy::col_file(en))),
            )
            .when(filtered.is_empty(), |card| {
                card.child(
                    v_flex()
                        .py_10()
                        .gap_3()
                        .items_center()
                        .border_t_1()
                        .border_color(t.border.opacity(0.6))
                        .child(div().text_xs().text_color(t.muted_foreground).child(
                            if self.history.is_empty() {
                                copy::no_records(en)
                            } else {
                                copy::no_filtered_records(en)
                            },
                        ))
                        .when(self.log_filter != LogFilter::All, |col| {
                            col.child(
                                Button::new("logs-reset-filter")
                                    .outline()
                                    .small()
                                    .label(copy::reset_filter(en))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.log_filter = LogFilter::All;
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .children(filtered.into_iter().map(|e| {
                let level = e.job.level(e.success);
                let label = copy::level_label(level, en);
                let (tone, icon) = match level {
                    Level::Info => (kit::Tone::Info, Glyph::CircleCheck),
                    Level::Warning => (kit::Tone::Warning, Glyph::CircleAlert),
                    Level::Error => (kit::Tone::Danger, Glyph::CircleX),
                };
                h_flex()
                    .id(("log-row", e.id))
                    .h_11()
                    .px_5()
                    .gap_3()
                    .border_t_1()
                    .border_color(t.border.opacity(0.6))
                    .child(
                        div()
                            .w(rems(5.5))
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(e.time.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(mono.clone())
                            .text_xs()
                            .truncate()
                            .child(if e.sources.is_empty() {
                                copy::entry_label(&e.job, en)
                            } else {
                                format!(
                                    "{} · {}",
                                    copy::job_label(&e.job, en),
                                    e.sources.join(", ")
                                )
                            }),
                    )
                    .child(
                        h_flex().w(rems(6.5)).child(
                            kit::StatusPill::new(("log-pill", e.id), label)
                                .tone(tone)
                                .icon(icon),
                        ),
                    )
                    .child(
                        div()
                            .w(rems(5.5))
                            .text_right()
                            .text_xs()
                            .text_color(if e.logged != Some(false) {
                                t.muted_foreground
                            } else {
                                t.warning
                            })
                            .child(if e.logged.is_none() {
                                "…"
                            } else if e.logged == Some(true) {
                                "OK"
                            } else {
                                copy::status_unlogged(en)
                            }),
                    )
            }));

        v_flex().gap_4().child(header).child(stream)
    }
}

impl Render for Workstation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings_open = window.has_active_dialog(cx);
        let sidebar = self.render_sidebar(settings_open, window, cx);
        let t = cx.theme();
        let en = self.prefs.english;
        let narrow = window.viewport_size().width < px(920.);

        let content = match self.page {
            Page::Overview => self.overview_page(narrow, cx),
            Page::Packages => self.packages_page(narrow, cx),
            Page::Plugins => self.plugins_page(cx),
            Page::Tasks => self.tasks_page(cx),
            Page::Logs => self.logs_page(cx),
            Page::Settings => self.overview_page(narrow, cx),
        };

        // 切页轻柔淡入上浮过渡动画，提升连续切换的流畅质感。
        let animated_content = content.with_animation(
            SharedString::from(format!("page-fade-{}", self.page_epoch)),
            Animation::new(Duration::from_millis(180)).with_easing(ease_out_cubic),
            |el, delta| el.opacity(delta).mt(px((1.0 - delta) * 6.0)),
        );

        let is_table_page = self.page == Page::Packages;
        let stage_body = v_flex()
            .id(SharedString::from(format!("stage-{}", self.page.id())))
            .flex_1()
            .min_h_0()
            .when(is_table_page, |d| d.px_5().py_4().gap_3())
            .when(!is_table_page, |d| d.p_6().gap_4())
            .when(self.rejected, |col| {
                col.child(kit::StatusBanner::new(
                    kit::Tone::Warning,
                    Glyph::CircleAlert,
                    copy::err_rejected(en),
                ))
            })
            .when(self.settings_error, |col| {
                col.child(kit::StatusBanner::new(
                    kit::Tone::Danger,
                    Glyph::CircleAlert,
                    copy::err_settings_session_only(en),
                ))
            })
            .when(self.log_error, |col| {
                col.child(kit::StatusBanner::new(
                    kit::Tone::Warning,
                    Glyph::CircleAlert,
                    copy::err_log_write(en),
                ))
            })
            .child(animated_content);

        let stage = kit::stage_surface(cx)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .mr_2()
            .mb_2()
            .mt_1()
            .child(if is_table_page {
                stage_body.into_any_element()
            } else {
                stage_body.overflow_y_scrollbar().into_any_element()
            });

        v_flex()
            .relative()
            .size_full()
            .key_context("Nexora")
            .track_focus(&self.focus)
            .bg(t.background)
            .text_color(t.foreground)
            .font(theme::ui_font(cx))
            .text_sm()
            .on_action(cx.listener(|this, _: &super::OpenOverview, w, cx| {
                this.send(Command::Open(Page::Overview), w, cx);
            }))
            .on_action(cx.listener(|this, _: &super::OpenPackages, w, cx| {
                this.send(Command::Open(Page::Packages), w, cx);
            }))
            .on_action(cx.listener(|this, _: &super::OpenPlugins, w, cx| {
                this.send(Command::Open(Page::Plugins), w, cx);
            }))
            .on_action(cx.listener(|this, _: &super::OpenTasks, w, cx| {
                this.send(Command::Open(Page::Tasks), w, cx);
            }))
            .on_action(cx.listener(|this, _: &super::OpenLogs, w, cx| {
                this.send(Command::Open(Page::Logs), w, cx);
            }))
            .on_action(cx.listener(|this, _: &super::OpenSettings, w, cx| {
                this.send(Command::Open(Page::Settings), w, cx);
            }))
            .on_action(cx.listener(|this, _: &super::ToggleSidebar, _, cx| {
                this.sidebar_collapsed = !this.sidebar_collapsed;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &super::CheckPortable, w, cx| {
                if this.ready && this.checking.is_none() {
                    this.send(Command::Run(Job::Check), w, cx);
                }
            }))
            .children(kit::ambient_backdrop(cx))
            .child(self.render_title_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_stretch()
                    .child(sidebar)
                    .child(stage),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, LogFilter, TaskFilter};
    use nexora_core::Job;

    fn sample(id: u64, success: bool, logged: bool) -> Entry {
        Entry {
            id,
            sources: vec![],
            seen: std::time::Instant::now(),
            job: Job::Check,
            time: "12:00:00".into(),
            success,
            logged: Some(logged),
        }
    }

    #[test]
    fn snapshot_groups_keep_failures_and_new_scans() {
        let mut history = std::collections::VecDeque::new();
        for (id, source, ok) in [
            (1, "npm", true),
            (2, "cargo", true),
            (3, "npm", true),
            (4, "pnpm", false),
        ] {
            let mut entry = sample(id, ok, true);
            entry.job = Job::SavePackageSnapshot(id);
            entry.sources.push(source.into());
            crate::push_snapshot_log(&mut history, entry);
        }
        assert_eq!(history.len(), 3);
        assert_eq!(history[2].sources, ["npm", "cargo"]);
        assert!(!history[0].success);
    }
    #[test]
    fn task_and_log_filters_match_expected_entries() {
        let ok = sample(1, true, true);
        let fail = sample(2, false, true);
        let unlogged = sample(3, true, false);
        let mut warning = sample(4, false, true);
        warning.job = Job::SavePackageSnapshot(1);
        assert!(LogFilter::Warning.matches(&warning));
        assert!(!LogFilter::Error.matches(&warning));
        assert!(!LogFilter::Warning.matches(&fail));

        assert!(TaskFilter::All.matches(&ok) && TaskFilter::All.matches(&fail));
        assert!(TaskFilter::Success.matches(&ok) && !TaskFilter::Success.matches(&fail));
        assert!(TaskFilter::Failed.matches(&fail) && !TaskFilter::Failed.matches(&ok));

        assert!(LogFilter::All.matches(&unlogged));
        assert!(LogFilter::Info.matches(&ok) && !LogFilter::Info.matches(&fail));
        assert!(LogFilter::Error.matches(&fail) && !LogFilter::Error.matches(&ok));
        assert!(LogFilter::Unlogged.matches(&unlogged) && !LogFilter::Unlogged.matches(&ok));
    }
}
