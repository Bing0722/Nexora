//! 居中弹出式设置界面：使用 GPUI Kit `Dialog` 管理遮罩、焦点栈与 `Esc` 关闭，
//! 底层工作区视图及其筛选状态保持原样。

use super::{Workstation, copy, kit, theme, toast, update_ui};
use gpui_kit::{
    assets::IconName as Glyph,
    base::motion::{Transition, TransitionState},
    component::{
        ActiveTheme, Disableable, Icon, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        kbd::Kbd,
        link::Link,
        scroll::ScrollableElement as _,
        switch::Switch,
        tab::TabBar,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{
    BackdropStyle, Command, Job, Preferences, REPOSITORY, Release, ThemePreset, ToastPlacement,
};
use std::time::Duration;

/// 设置弹窗左侧导航分区。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsSection {
    #[default]
    Appearance,
    Plugins,
    Language,
    Portable,
    Updates,
    Shortcuts,
}

impl SettingsSection {
    const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Plugins,
        Self::Language,
        Self::Portable,
        Self::Updates,
        Self::Shortcuts,
    ];

    fn index(self) -> usize {
        match self {
            Self::Appearance => 0,
            Self::Plugins => 1,
            Self::Language => 2,
            Self::Portable => 3,
            Self::Updates => 4,
            Self::Shortcuts => 5,
        }
    }

    fn meta(self, english: bool) -> (&'static str, &'static str, Glyph) {
        match self {
            Self::Appearance => (
                "settings-nav-appearance",
                copy::section_appearance(english),
                Glyph::Palette,
            ),
            Self::Plugins => (
                "settings-nav-plugins",
                copy::section_plugins(english),
                Glyph::Blocks,
            ),
            Self::Language => (
                "settings-nav-language",
                copy::section_language(english),
                Glyph::Languages,
            ),
            Self::Portable => (
                "settings-nav-portable",
                copy::section_portable(english),
                Glyph::HardDrive,
            ),
            Self::Updates => (
                "settings-nav-updates",
                copy::section_updates(english),
                Glyph::RotateCw,
            ),
            Self::Shortcuts => (
                "settings-nav-shortcuts",
                copy::section_shortcuts(english),
                Glyph::Keyboard,
            ),
        }
    }
}

/// 根据当前视口尺寸计算居中设置弹窗大小，确保小窗与缩放下仍保留遮罩边距。
fn console_size(view: Size<Pixels>, rem: Pixels, maximized: bool) -> Size<Pixels> {
    let (width, height) = if maximized { (60., 42.) } else { (56., 38.) };
    size(
        (view.width - rem * 3.).max(px(0.)).min(rem * width),
        (view.height - rem * 3.).max(px(0.)).min(rem * height),
    )
}

impl Workstation {
    /// 打开居中设置弹窗；已有活动弹窗时不重复叠加。
    pub(super) fn open_settings_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let view = cx.weak_entity();
        let indicator = TransitionState::<f32>::default();
        window.open_dialog(cx, move |dialog, w, cx| {
            let bounds = console_size(w.viewport_size(), w.rem_size(), w.is_maximized());
            let dialog = kit::apply_overlay_surface(
                dialog
                    .centered()
                    .overlay(true)
                    .overlay_closable(true)
                    .keyboard(true)
                    .close_button(false)
                    .w(bounds.width)
                    .h(bounds.height)
                    .p_0()
                    .overflow_hidden(),
                cx,
            );
            let view = view.clone();
            let indicator = indicator.clone();
            dialog.content(move |content, w, cx| {
                let body = view.update(cx, |this, cx| {
                    let offset = indicator
                        .sample(
                            this.settings_section.index() as f32,
                            Transition::new(Duration::from_millis(180)),
                            w,
                            cx,
                        )
                        .value;
                    this.settings_modal(offset, w, cx).into_any_element()
                });
                content.min_h_0().overflow_hidden().children(body.ok())
            })
        });
        cx.notify();
    }

    fn settings_modal(&self, offset: f32, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let active_section = self.settings_section;
        let (_, section_title, _) = active_section.meta(en);
        let sidebar_bg = cx.global::<theme::Palette>().surface_sidebar.opacity(0.55);

        let nav_column = v_flex()
            .w(rems(12.))
            .flex_none()
            .h_full()
            .p_3()
            .gap_1()
            .border_r_1()
            .border_color(t.border)
            .bg(sidebar_bg)
            .child(
                h_flex()
                    .h_10()
                    .px_2p5()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(Glyph::Settings).small().text_color(t.primary))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_base()
                            .child(copy::settings_dialog_title(en)),
                    ),
            )
            .child(
                v_flex()
                    .relative()
                    .mt_1()
                    .gap_1()
                    // 仅使用圆角底色胶囊表达选中状态，不绘制左侧竖条。
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(rems(offset * 2.5))
                            .h_9()
                            .rounded_md()
                            .bg(t.sidebar_accent),
                    )
                    .children(SettingsSection::ALL.map(|section| {
                        let (id, label, icon) = section.meta(en);
                        let selected = section == active_section;
                        Button::new(id)
                            .ghost()
                            .h_9()
                            .w_full()
                            .px_2p5()
                            .accessibility_label(label)
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap_2p5()
                                    .child(Icon::new(icon).small().text_color(if selected {
                                        t.primary
                                    } else {
                                        t.muted_foreground
                                    }))
                                    .child(
                                        div()
                                            .truncate()
                                            .when(selected, |d| {
                                                d.font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.foreground)
                                            })
                                            .child(label),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_section = section;
                                cx.notify();
                            }))
                    })),
            )
            .child(div().flex_1())
            .when(self.saving.is_some(), |col| {
                col.child(
                    div()
                        .px_2p5()
                        .py_1()
                        .child(kit::ShimmerHint::new(copy::saving(en))),
                )
            })
            .child(
                h_flex()
                    .px_2p5()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(t.border)
                    .justify_between()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(copy::portable_edition(en))
                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
            );

        let right_header = h_flex()
            .h_12()
            .flex_none()
            .px_6()
            .justify_between()
            .items_center()
            .border_b_1()
            .border_color(t.border)
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(section_title),
            )
            .child(
                Button::new("settings-close")
                    .ghost()
                    .small()
                    .icon(Icon::new(Glyph::X).small())
                    .accessibility_label(copy::close(en))
                    .tooltip(copy::close(en))
                    .on_click(|_, w, cx| w.close_dialog(cx)),
            );

        let body = v_flex()
            .id(("settings-body", active_section.index()))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .p_6()
            .gap_5()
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
            .child(match active_section {
                SettingsSection::Appearance => {
                    self.settings_appearance(window, cx).into_any_element()
                }
                SettingsSection::Plugins => self.settings_plugins(cx).into_any_element(),
                SettingsSection::Language => self.settings_language(cx).into_any_element(),
                SettingsSection::Portable => self.settings_portable(cx).into_any_element(),
                SettingsSection::Updates => self.settings_updates(cx).into_any_element(),
                SettingsSection::Shortcuts => self.settings_shortcuts(cx).into_any_element(),
            });

        h_flex()
            .size_full()
            .min_h_0()
            .font(theme::ui_font(cx))
            .text_sm()
            .items_stretch()
            .child(nav_column)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(right_header)
                    .child(body),
            )
    }

    fn theme_card(
        &self,
        preset: ThemePreset,
        system_dark: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let selected = self.prefs.theme == preset;
        let preview = theme::preview_colors(preset, system_dark);
        let target_prefs = Preferences {
            theme: preset,
            ..self.prefs.clone()
        };

        Button::new(SharedString::from(format!("theme-preset-{}", preset.id())))
            .ghost()
            .flex_1()
            .min_w_0()
            .h_auto()
            .p_0()
            .rounded_lg()
            .border_1()
            .border_color(if selected { t.primary } else { t.border })
            .bg(if selected {
                t.accent
            } else {
                t.background.opacity(0.35)
            })
            .disabled(!self.ready)
            .accessibility_label(copy::theme_name(preset, en))
            .on_click(cx.listener(move |this, _, w, cx| {
                this.change(target_prefs.clone(), w, cx);
            }))
            .child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2p5()
                    .items_start()
                    // 迷你窗口预览块，直观呈现各主题底色、侧栏与强调色层次。
                    .child(
                        h_flex()
                            .w_full()
                            .h_12()
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(t.border.opacity(0.75))
                            .bg(preview.bg)
                            .child(
                                v_flex()
                                    .w_6()
                                    .h_full()
                                    .p_1p5()
                                    .gap_1()
                                    .bg(preview.sidebar)
                                    .child(div().h_1p5().w_full().rounded_sm().bg(preview.accent))
                                    .child(
                                        div()
                                            .h_1()
                                            .w_3()
                                            .rounded_sm()
                                            .bg(preview.text.opacity(0.35)),
                                    ),
                            )
                            .child(
                                v_flex().flex_1().h_full().p_1p5().gap_1().child(
                                    div()
                                        .flex_1()
                                        .w_full()
                                        .rounded_sm()
                                        .bg(preview.surface)
                                        .p_1()
                                        .flex()
                                        .items_end()
                                        .gap_1()
                                        .child(div().size_2().rounded_full().bg(preview.accent))
                                        .child(
                                            div()
                                                .h_1p5()
                                                .w_6()
                                                .rounded_full()
                                                .bg(preview.chart.opacity(0.85)),
                                        )
                                        .child(
                                            div()
                                                .h_1()
                                                .flex_1()
                                                .rounded_full()
                                                .bg(preview.text.opacity(0.28)),
                                        ),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.foreground)
                                    .truncate()
                                    .child(copy::theme_name(preset, en)),
                            )
                            .when(selected, |row| {
                                row.child(
                                    Icon::new(Glyph::CircleCheck).small().text_color(t.primary),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .truncate()
                            .child(copy::theme_desc(preset, en)),
                    ),
            )
    }

    fn settings_appearance(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let system_dark = theme::is_system_dark(window);
        let backdrop_ix = BackdropStyle::ALL
            .iter()
            .position(|&b| b == self.prefs.backdrop)
            .unwrap_or(0);

        v_flex()
            .gap_5()
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted_foreground)
                            .child(copy::theme_label(en)),
                    )
                    .child(
                        v_flex()
                            .gap_3()
                            .child(
                                h_flex().w_full().gap_3().children(
                                    ThemePreset::ALL[0..3]
                                        .iter()
                                        .copied()
                                        .map(|preset| self.theme_card(preset, system_dark, cx)),
                                ),
                            )
                            .child(
                                h_flex().w_full().gap_3().children(
                                    ThemePreset::ALL[3..6]
                                        .iter()
                                        .copied()
                                        .map(|preset| self.theme_card(preset, system_dark, cx)),
                                ),
                            ),
                    ),
            )
            .child(
                kit::surface_card(cx)
                    .p_4()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(copy::backdrop_label(en)),
                    )
                    .child(
                        TabBar::new("settings-backdrop")
                            .segmented()
                            .small()
                            .selected_index(backdrop_ix)
                            .children(
                                BackdropStyle::ALL
                                    .into_iter()
                                    .map(|b| copy::backdrop_name(b, en)),
                            )
                            .on_click(cx.listener(|this, ix: &usize, w, cx| {
                                if let Some(&backdrop) = BackdropStyle::ALL.get(*ix) {
                                    let next = Preferences {
                                        backdrop,
                                        ..this.prefs.clone()
                                    };
                                    this.change(next, w, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(copy::backdrop_desc(self.prefs.backdrop, en)),
                    ),
            )
            .child(
                kit::surface_card(cx).p_4().gap_3().child(
                    h_flex()
                        .flex_wrap()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(copy::toast_placement_label(en)),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    TabBar::new("settings-toast-placement")
                                        .segmented()
                                        .small()
                                        .selected_index(self.prefs.toast_placement.index())
                                        .children(
                                            ToastPlacement::ALL
                                                .into_iter()
                                                .map(|p| copy::toast_placement_name(p, en)),
                                        )
                                        .on_click(cx.listener(|this, ix: &usize, w, cx| {
                                            let toast_placement = ToastPlacement::from_index(*ix);
                                            let next = Preferences {
                                                toast_placement,
                                                ..this.prefs.clone()
                                            };
                                            this.change(next, w, cx);
                                        })),
                                )
                                .child(
                                    Button::new("settings-test-toast")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(Glyph::Bell).xsmall())
                                        .label(copy::test_toast_label(en))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            let en = this.prefs.english;
                                            toast::push(
                                                w,
                                                cx,
                                                toast::ToastKind::Info,
                                                this.prefs.toast_placement,
                                                copy::test_toast_title(en),
                                                copy::test_toast_body(en),
                                            );
                                        })),
                                ),
                        ),
                ),
            )
    }

    fn settings_updates(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let mono = t.mono_font_family.clone();
        let busy = self.release.is_busy();
        let (pill_tone, pill_text, pill_icon) = match &self.release {
            Release::Idle => (
                kit::Tone::Neutral,
                concat!("v", env!("CARGO_PKG_VERSION")).to_owned(),
                Glyph::Info,
            ),
            Release::Checking => (
                kit::Tone::Info,
                copy::update_checking(en).to_owned(),
                Glyph::RotateCw,
            ),
            Release::Current => (
                kit::Tone::Success,
                copy::update_up_to_date(en).to_owned(),
                Glyph::CircleCheck,
            ),
            Release::Available(info) => (
                kit::Tone::Info,
                copy::update_dialog_title(&info.version, en),
                Glyph::ArrowUp,
            ),
            Release::Downloading {
                downloaded, total, ..
            } => {
                let text = match update_ui::download_percent(*downloaded, *total) {
                    Some(pct) => format!("{}%", pct.floor() as u32),
                    None => update_ui::format_bytes(*downloaded),
                };
                (kit::Tone::Info, text, Glyph::Download)
            }
            Release::Verifying(_) => (
                kit::Tone::Info,
                copy::update_verifying_short(en).to_owned(),
                Glyph::Shield,
            ),
            Release::Ready { info, .. } => (
                kit::Tone::Success,
                copy::update_ready_title(&info.version, en),
                Glyph::CircleArrowUp,
            ),
            Release::UpdateError { .. } => (
                kit::Tone::Danger,
                copy::update_failed_short(en).to_owned(),
                Glyph::CircleAlert,
            ),
            Release::Unavailable => (
                kit::Tone::Neutral,
                copy::update_unavailable(en).to_owned(),
                Glyph::Info,
            ),
            Release::Failed => (
                kit::Tone::Warning,
                copy::update_check_failed(en).to_owned(),
                Glyph::CircleAlert,
            ),
        };
        let has_release_info = self.release.info().is_some();

        v_flex().gap_4().child(
            kit::surface_card(cx)
                .p_5()
                .gap_4()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(copy::update_current_version(en)),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono)
                                                .text_xs()
                                                .text_color(t.muted_foreground)
                                                .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                                        ),
                                )
                                .child(
                                    kit::StatusPill::new("settings-update-status", pill_text)
                                        .tone(pill_tone)
                                        .icon(pill_icon)
                                        .pulse(busy),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .when(has_release_info, |row| {
                                    row.child(
                                        Button::new("settings-open-update-dialog")
                                            .primary()
                                            .small()
                                            .label(copy::update_open_dialog(en))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                w.close_dialog(cx);
                                                this.open_update_dialog(w, cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("settings-check-update")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(Glyph::RotateCw).xsmall())
                                        .label(if busy {
                                            copy::update_checking(en)
                                        } else {
                                            copy::update_check_now(en)
                                        })
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.check_updates_manual(cx);
                                        })),
                                ),
                        ),
                )
                .child(
                    v_flex()
                        .border_t_1()
                        .border_color(t.border)
                        .child(
                            h_flex()
                                .h_11()
                                .justify_between()
                                .items_center()
                                .child(div().text_sm().child(copy::update_auto_check(en)))
                                .child(
                                    kit::styled_switch(
                                        "settings-auto-check-updates",
                                        self.prefs.auto_check_updates,
                                        cx,
                                    )
                                    .on_change(cx.listener(
                                        |this, checked: &bool, w, cx| {
                                            let next = Preferences {
                                                auto_check_updates: *checked,
                                                ..this.prefs.clone()
                                            };
                                            this.change(next, w, cx);
                                        },
                                    )),
                                ),
                        )
                        .child(
                            h_flex()
                                .h_11()
                                .justify_between()
                                .items_center()
                                .border_t_1()
                                .border_color(t.border.opacity(0.6))
                                .child(div().text_sm().child(copy::update_auto_download(en)))
                                .child(
                                    kit::styled_switch(
                                        "settings-auto-download-updates",
                                        self.prefs.auto_download_updates,
                                        cx,
                                    )
                                    .on_change(cx.listener(
                                        |this, checked: &bool, w, cx| {
                                            let next = Preferences {
                                                auto_download_updates: *checked,
                                                ..this.prefs.clone()
                                            };
                                            this.change(next, w, cx);
                                        },
                                    )),
                                ),
                        )
                        .child(
                            h_flex()
                                .h_11()
                                .justify_between()
                                .items_center()
                                .border_t_1()
                                .border_color(t.border.opacity(0.6))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(copy::update_source_label(en)),
                                )
                                .child(
                                    Link::new("settings-update-repo-link")
                                        .href(REPOSITORY)
                                        .child(REPOSITORY),
                                ),
                        ),
                ),
        )
    }

    fn settings_language(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let selected = usize::from(en);

        kit::surface_card(cx).p_5().gap_3().child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_4()
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(copy::section_language(en)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(copy::language_hint(en)),
                        ),
                )
                .child(
                    TabBar::new("settings-language")
                        .segmented()
                        .small()
                        .selected_index(selected)
                        .children(["简体中文", "English"])
                        .on_click(cx.listener(|this, ix: &usize, w, cx| {
                            let english = *ix == 1;
                            let next = Preferences {
                                english,
                                ..this.prefs.clone()
                            };
                            this.change(next, w, cx);
                        })),
                ),
        )
    }

    fn settings_portable(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let mono = t.mono_font_family.clone();
        let recent_check = self.history.iter().find(|e| e.job == Job::Check);
        let (pill_tone, pill_label, pill_icon) = match recent_check.map(|e| e.success) {
            Some(true) => (
                kit::Tone::Success,
                copy::status_success(en),
                Glyph::CircleCheck,
            ),
            Some(false) => (kit::Tone::Danger, copy::status_failed(en), Glyph::CircleX),
            None => (
                kit::Tone::Neutral,
                copy::portable_edition(en),
                Glyph::HardDrive,
            ),
        };
        let files = [
            ("settings.toml", copy::rule_settings_schema(en)),
            ("logs/nexora.log", copy::rule_no_secrets(en)),
            ("logs/nexora.1.log", copy::rule_log_rotate(en)),
        ];

        v_flex().gap_4().child(
            kit::surface_card(cx)
                .p_5()
                .gap_4()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(copy::section_portable(en)),
                                        )
                                        .child(
                                            kit::StatusPill::new(
                                                "settings-portable-status",
                                                pill_label,
                                            )
                                            .tone(pill_tone)
                                            .icon(pill_icon),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(copy::portable_hint(en)),
                                ),
                        )
                        .child(
                            Button::new("settings-portable-check")
                                .outline()
                                .small()
                                .icon(Icon::new(Glyph::FolderCheck).small())
                                .label(if self.checking.is_some() {
                                    copy::checking(en)
                                } else {
                                    copy::job_label(&Job::Check, en)
                                })
                                .disabled(!self.ready || self.checking.is_some())
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.send(Command::Run(Job::Check), w, cx);
                                })),
                        ),
                )
                .child(v_flex().border_t_1().border_color(t.border).children(
                    files.into_iter().enumerate().map(|(ix, (path, note))| {
                        h_flex()
                            .h_11()
                            .gap_3()
                            .justify_between()
                            .when(ix > 0, |r| {
                                r.border_t_1().border_color(t.border.opacity(0.6))
                            })
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Icon::new(Glyph::FileText)
                                            .xsmall()
                                            .text_color(t.muted_foreground),
                                    )
                                    .child(div().font_family(mono.clone()).text_xs().child(path)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.muted_foreground)
                                    .truncate()
                                    .child(note),
                            )
                    }),
                )),
        )
    }

    fn settings_plugins(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let items = &self.plugins_state.items;
        if items.is_empty() {
            return kit::surface_card(cx)
                .p_6()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(t.muted_foreground)
                        .child(copy::plugin_empty_none(en)),
                )
                .into_any_element();
        }
        let selected_id = self
            .settings_plugin_id
            .as_deref()
            .filter(|id| items.iter().any(|p| p.plugin_id == *id))
            .unwrap_or(items[0].plugin_id.as_str());
        let selected = items
            .iter()
            .find(|p| p.plugin_id == selected_id)
            .unwrap_or(&items[0]);
        let cfg = self.prefs.plugin_settings(&selected.plugin_id);
        let (state_text, state_tone) = if !cfg.enabled {
            super::plugins_view::plugin_state_meta("disabled", en)
        } else {
            super::plugins_view::plugin_state_meta(&selected.state_label, en)
        };
        let plugin_id_toggle = selected.plugin_id.clone();
        let plugin_id_proxy_apply = selected.plugin_id.clone();
        let plugin_id_proxy_clear = selected.plugin_id.clone();
        let plugin_id_dir_browse = selected.plugin_id.clone();
        let plugin_id_dir_add = selected.plugin_id.clone();
        let plugin_id_dir_rm = selected.plugin_id.clone();

        let selector = h_flex()
            .flex_wrap()
            .gap_1p5()
            .children(items.iter().map(|p| {
                let pid = p.plugin_id.clone();
                let active = p.plugin_id == selected.plugin_id;
                let enabled = self.prefs.is_plugin_enabled(&p.plugin_id);
                let btn = Button::new(SharedString::from(format!("settings-plugin-pick-{pid}")))
                    .xsmall()
                    .label(if enabled {
                        p.name.clone()
                    } else {
                        format!("{} · {}", p.name, copy::plugin_state_disabled(en))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.settings_plugin_id = Some(pid.clone());
                        this.sync_settings_plugin_inputs(&pid, w, cx);
                        cx.notify();
                    }));
                if active { btn.primary() } else { btn.outline() }
            }));

        let mut card = kit::surface_card(cx).p_5().gap_4().child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(selected.name.clone()),
                                )
                                .child(
                                    kit::StatusPill::new(
                                        "settings-plugin-kind",
                                        super::plugins_view::plugin_kind_label(selected.kind, en),
                                    )
                                    .tone(kit::Tone::Neutral),
                                )
                                .child(
                                    kit::StatusPill::new("settings-plugin-state", state_text)
                                        .tone(state_tone),
                                ),
                        )
                        .child(
                            div()
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(format!("{} · v{}", selected.plugin_id, selected.version)),
                        ),
                )
                .child(
                    Switch::new("settings-plugin-enabled")
                        .checked(cfg.enabled)
                        .disabled(!self.ready)
                        .accessibility_label(selected.name.clone())
                        .on_click(cx.listener(move |this, checked: &bool, w, cx| {
                            this.toggle_plugin_enabled(plugin_id_toggle.clone(), *checked, w, cx);
                        })),
                ),
        );

        if selected.supports_proxy {
            card = card.child(
                v_flex()
                    .pt_4()
                    .border_t_1()
                    .border_color(t.border)
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(copy::plugin_proxy_title(en)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(copy::plugin_proxy_hint(en)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(
                                Input::new(&self.plugin_proxy_input).small().cleanable(true),
                            ))
                            .child(
                                Button::new("settings-plugin-proxy-apply")
                                    .outline()
                                    .small()
                                    .label(copy::plugin_apply_btn(en))
                                    .disabled(!self.ready)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        let raw =
                                            this.plugin_proxy_input.read(cx).value().to_string();
                                        this.apply_plugin_proxy(
                                            plugin_id_proxy_apply.clone(),
                                            raw,
                                            w,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("settings-plugin-proxy-clear")
                                    .ghost()
                                    .small()
                                    .label(copy::plugin_clear_btn(en))
                                    .disabled(!self.ready)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.plugin_proxy_input.update(cx, |input, cx| {
                                            input.set_value("", w, cx);
                                        });
                                        this.apply_plugin_proxy(
                                            plugin_id_proxy_clear.clone(),
                                            String::new(),
                                            w,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .when_some(self.plugin_proxy_error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(t.danger).child(err))
                    }),
            );
        }

        if selected.supports_custom_dirs {
            let dir_rows: AnyElement =
                if cfg.custom_dirs.is_empty() {
                    div()
                        .text_xs()
                        .text_color(t.muted_foreground)
                        .child(copy::plugin_custom_dirs_empty(en))
                        .into_any_element()
                } else {
                    v_flex()
                        .gap_1p5()
                        .children(cfg.custom_dirs.iter().enumerate().map(|(ix, dir)| {
                            let pid = plugin_id_dir_rm.clone();
                            let dir_val = dir.clone();
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_1p5()
                                .rounded(t.radius)
                                .bg(t.secondary.opacity(0.55))
                                .border_1()
                                .border_color(t.border.opacity(0.75))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(t.mono_font_family.clone())
                                        .text_xs()
                                        .truncate()
                                        .child(dir.clone()),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "settings-plugin-dir-rm-{ix}"
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(Glyph::X).xsmall())
                                    .accessibility_label(copy::plugin_remove_dir_tooltip(en))
                                    .tooltip(copy::plugin_remove_dir_tooltip(en))
                                    .disabled(!self.ready)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.remove_plugin_custom_dir(
                                            pid.clone(),
                                            dir_val.clone(),
                                            w,
                                            cx,
                                        );
                                    })),
                                )
                        }))
                        .into_any_element()
                };

            card =
                card.child(
                    v_flex()
                        .pt_4()
                        .border_t_1()
                        .border_color(t.border)
                        .gap_2()
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(copy::plugin_custom_dirs_title(en)),
                                )
                                .child(
                                    Button::new("settings-plugin-dir-browse")
                                        .outline()
                                        .xsmall()
                                        .icon(Icon::new(Glyph::FolderPlus).xsmall())
                                        .label(copy::plugin_browse_dir_btn(en))
                                        .disabled(!self.ready)
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            this.browse_and_add_plugin_dir(
                                                plugin_id_dir_browse.clone(),
                                                w,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(copy::plugin_custom_dirs_hint(en)),
                        )
                        .child(dir_rows)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(
                                    Input::new(&self.plugin_dir_input).small().cleanable(true),
                                ))
                                .child(
                                    Button::new("settings-plugin-dir-add")
                                        .outline()
                                        .small()
                                        .label(copy::plugin_add_btn(en))
                                        .disabled(!self.ready)
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            let raw =
                                                this.plugin_dir_input.read(cx).value().to_string();
                                            this.add_plugin_custom_dir(
                                                plugin_id_dir_add.clone(),
                                                raw,
                                                w,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
        }

        if !selected.supports_proxy && !selected.supports_custom_dirs {
            card = card.child(
                v_flex()
                    .pt_4()
                    .border_t_1()
                    .border_color(t.border)
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(copy::plugin_no_extra_settings(en)),
                    )
                    .when(!selected.services.is_empty(), |col| {
                        col.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.muted_foreground)
                                        .child(copy::plugin_services_title(en)),
                                )
                                .child(h_flex().flex_wrap().gap_1p5().children(
                                    selected.services.iter().map(|svc| {
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded(t.radius)
                                            .bg(t.muted)
                                            .font_family(t.mono_font_family.clone())
                                            .text_xs()
                                            .child(svc.clone())
                                    }),
                                )),
                        )
                    }),
            );
        }

        v_flex()
            .gap_3()
            .child(selector)
            .child(card)
            .into_any_element()
    }

    fn settings_shortcuts(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let shortcuts = [
            "Ctrl+1", "Ctrl+2", "Ctrl+3", "Ctrl+4", "Ctrl+5", "Ctrl+,", "Ctrl+B", "F5", "Esc",
        ];

        kit::surface_card(cx)
            .px_5()
            .py_1()
            .children(shortcuts.into_iter().enumerate().map(|(ix, key)| {
                h_flex()
                    .h_11()
                    .justify_between()
                    .gap_4()
                    .when(ix > 0, |r| {
                        r.border_t_1().border_color(t.border.opacity(0.6))
                    })
                    .child(div().text_sm().child(copy::shortcut_desc(en, key)))
                    .child(Kbd::label(key))
            }))
    }
}
