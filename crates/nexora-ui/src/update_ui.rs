//! 顶栏更新徽标（悬停预览）与居中磨砂软件更新弹窗（ADR-013）。

use super::{Workstation, copy, kit, toast};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Icon, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        h_flex,
        hover_card::HoverCard,
        link::Link,
        progress::Progress,
        scroll::ScrollableElement as _,
        tag::Tag,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{Preferences, Release, UpdateFailure};
use std::time::Duration;

/// 过滤发布说明中的 SHA-256 校验行，提取悬停卡简短摘要。
pub(super) fn concise_release_notes(notes: &str, max_lines: usize, english: bool) -> String {
    let lines: Vec<&str> = notes
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && {
                let lower = line
                    .trim_start_matches(['-', '*', ' '])
                    .to_ascii_lowercase();
                !lower.starts_with("zip sha-256:")
                    && !lower.starts_with("zip sha256:")
                    && !lower.starts_with("nexora.exe sha-256:")
                    && !lower.starts_with("nexora.exe sha256:")
            }
        })
        .take(max_lines)
        .collect();
    if lines.is_empty() {
        copy::update_no_notes(english).to_owned()
    } else {
        lines.join("\n")
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn download_percent(downloaded: u64, total: Option<u64>) -> Option<f32> {
    let total = total.filter(|&n| n > 0)?;
    Some(((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32)
}

pub(super) fn update_failure_copy(reason: UpdateFailure, english: bool) -> &'static str {
    match reason {
        UpdateFailure::Network => copy::update_err_network(english),
        UpdateFailure::UntrustedSource => copy::update_err_source(english),
        UpdateFailure::MissingDigest => copy::update_err_digest(english),
        UpdateFailure::ChecksumMismatch => copy::update_err_checksum(english),
        UpdateFailure::InvalidPackage => copy::update_err_package(english),
        UpdateFailure::DiskWrite => copy::update_err_disk(english),
    }
}

struct BadgeMeta {
    tone: kit::Tone,
    icon: Glyph,
    label: String,
    card_title: String,
    pulse: bool,
}

fn classify_badge(status: &Release, english: bool) -> Option<BadgeMeta> {
    match status {
        Release::Available(info) => Some(BadgeMeta {
            tone: kit::Tone::Info,
            icon: Glyph::ArrowUp,
            label: format!("v{}", info.version),
            card_title: copy::update_dialog_title(&info.version, english),
            pulse: true,
        }),
        Release::Downloading {
            info,
            downloaded,
            total,
        } => {
            let label = match download_percent(*downloaded, *total) {
                Some(pct) => format!("{}%", pct.floor() as u32),
                None => format_bytes(*downloaded),
            };
            Some(BadgeMeta {
                tone: kit::Tone::Info,
                icon: Glyph::Download,
                label,
                card_title: copy::update_dialog_title(&info.version, english),
                pulse: false,
            })
        }
        Release::Verifying(info) => Some(BadgeMeta {
            tone: kit::Tone::Info,
            icon: Glyph::Shield,
            label: copy::update_verifying_short(english).to_owned(),
            card_title: copy::update_dialog_title(&info.version, english),
            pulse: false,
        }),
        Release::Ready { info, .. } => Some(BadgeMeta {
            tone: kit::Tone::Success,
            icon: Glyph::CircleArrowUp,
            label: copy::update_ready_short(english).to_owned(),
            card_title: copy::update_ready_title(&info.version, english),
            pulse: true,
        }),
        Release::UpdateError { info, .. } => Some(BadgeMeta {
            tone: kit::Tone::Danger,
            icon: Glyph::CircleAlert,
            label: copy::update_failed_short(english).to_owned(),
            card_title: copy::update_dialog_title(&info.version, english),
            pulse: false,
        }),
        _ => None,
    }
}

impl Workstation {
    /// 顶栏更新状态徽标：外层阻止 `MouseDown` 冒泡以免被 `TitleBar` 识别为拖拽。
    pub(super) fn render_title_update_badge(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let en = self.prefs.english;
        let meta = classify_badge(&self.release, en)?;
        let info = self.release.info()?.clone();
        let (fg, bg) = kit::tone_colors(meta.tone, cx);
        let summary = concise_release_notes(&info.notes, 4, en);
        let size_label = info.asset_size.map(format_bytes);
        let status_line = match &self.release {
            Release::Available(info) if info.can_auto_install() => copy::update_hover_download(en),
            Release::Available(_) => copy::update_hover_manual(en),
            Release::Downloading { .. } => copy::update_downloading_label(en),
            Release::Verifying(_) => copy::update_verifying_hint(en),
            Release::Ready { .. } => copy::update_hover_restart(en),
            Release::UpdateError { reason, .. } => update_failure_copy(*reason, en),
            _ => "",
        };

        let dot = if meta.pulse {
            div()
                .size_1p5()
                .rounded_full()
                .bg(fg)
                .with_animation(
                    "title-update-pulse",
                    Animation::new(Duration::from_millis(1600)).repeat(),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::TAU).sin() * 0.35 + 0.65;
                        el.opacity(wave)
                    },
                )
                .into_any_element()
        } else {
            div().size_1p5().rounded_full().bg(fg).into_any_element()
        };

        let trigger = div()
            .id("title-update-badge")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, w, cx| {
                this.open_update_dialog(w, cx);
            }))
            .child(
                Tag::custom(bg, fg, fg.opacity(0.30))
                    .xsmall()
                    .rounded_full()
                    .px_2()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(dot)
                            .child(Icon::new(meta.icon).xsmall().text_color(fg))
                            .child(meta.label),
                    ),
            );

        let badge = kit::apply_elevated_surface(
            HoverCard::new("title-update-hover")
                .anchor(Anchor::TopRight)
                .open_delay(Duration::from_millis(180))
                .close_delay(Duration::from_millis(150))
                .trigger_style(StyleRefinement::default().flex_none())
                .trigger(trigger),
            cx,
        )
        .content(move |_, _, cx| {
            let t = cx.theme();
            let (accent_fg, _) = kit::tone_colors(meta.tone, cx);
            v_flex()
                .w(rems(21.))
                .p_3()
                .gap_2()
                .text_xs()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .child(Icon::new(meta.icon).small().text_color(accent_fg))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.foreground)
                                        .truncate()
                                        .child(meta.card_title.clone()),
                                ),
                        )
                        .when_some(size_label.clone(), |hdr, size| {
                            hdr.child(div().flex_none().text_color(t.muted_foreground).child(size))
                        }),
                )
                .child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(t.border)
                        .text_color(t.secondary_foreground)
                        .child(summary.clone()),
                )
                .when(!status_line.is_empty(), |card| {
                    card.child(
                        div()
                            .pt_0p5()
                            .text_color(accent_fg)
                            .font_weight(FontWeight::MEDIUM)
                            .child(status_line),
                    )
                })
        });

        Some(badge.into_any_element())
    }

    /// 打开高可读磨砂「软件更新」居中弹窗。
    pub(super) fn open_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let view = cx.weak_entity();
        let updates = self.updates.clone();
        window.open_dialog(cx, move |dialog, w, cx| {
            let Some(entity) = view.upgrade() else {
                return dialog;
            };
            let prefs = entity.read(cx).prefs;
            let en = prefs.english;
            let status = updates.snapshot();
            let Some(info) = status.info().cloned() else {
                return kit::apply_overlay_surface(
                    dialog
                        .centered()
                        .close_button(true)
                        .keyboard(true)
                        .overlay_closable(true)
                        .title(copy::section_updates(en))
                        .w(w.rem_size() * 30.),
                    cx,
                )
                .child(div().text_sm().child(copy::update_up_to_date(en)))
                .footer(
                    h_flex().justify_end().child(
                        Button::new("update-empty-close")
                            .outline()
                            .label(copy::close(en))
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    ),
                );
            };

            let t = cx.theme();
            let mono = t.mono_font_family.clone();
            let can_auto = info.can_auto_install();
            let notes_text = if info.notes.trim().is_empty() {
                copy::update_no_notes(en).to_owned()
            } else {
                info.notes.clone()
            };
            let version_pair = format!("v{} → v{}", env!("CARGO_PKG_VERSION"), info.version);
            let auto_dl = prefs.auto_download_updates;

            let view_auto = view.clone();
            let view_err = view.clone();
            let updates_dl = updates.clone();
            let updates_cancel = updates.clone();
            let updates_install = updates.clone();

            kit::apply_overlay_surface(
                dialog
                    .centered()
                    .close_button(true)
                    .keyboard(true)
                    .overlay_closable(true)
                    .title(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(Glyph::CircleArrowUp).small().text_color(t.info))
                            .child(copy::update_dialog_title(&info.version, en)),
                    )
                    .w(w.rem_size() * 35.),
                cx,
            )
            .child(
                v_flex()
                    .gap_3p5()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2p5()
                            .px_3()
                            .py_2p5()
                            .rounded_md()
                            .bg(t.secondary.opacity(0.45))
                            .border_1()
                            .border_color(t.border)
                            .child(kit::app_mark(30., cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(info.title.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(t.muted_foreground)
                                            .child(div().font_family(mono).child(version_pair))
                                            .when_some(info.asset_size, |row, size| {
                                                row.child(format_bytes(size))
                                            }),
                                    ),
                            )
                            .when(can_auto, |bar| {
                                bar.child(
                                    kit::StatusPill::new(
                                        "update-sha-pill",
                                        copy::update_sha_verified(en),
                                    )
                                    .tone(kit::Tone::Success)
                                    .icon(Glyph::Shield),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.secondary_foreground)
                                    .child(copy::update_notes_heading(en)),
                            )
                            .child(
                                div()
                                    .max_h(rems(10.))
                                    .overflow_hidden()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(t.border)
                                    .bg(t.secondary.opacity(0.30))
                                    .child(
                                        v_flex()
                                            .id("update-notes-scroll")
                                            .max_h(rems(10.))
                                            .overflow_y_scrollbar()
                                            .p_3()
                                            .text_xs()
                                            .text_color(t.foreground)
                                            .child(notes_text),
                                    ),
                            ),
                    )
                    .when_some(render_progress_panel(&status, en, cx), |body, panel| {
                        body.child(panel)
                    })
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .pt_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.secondary_foreground)
                                    .child(copy::update_auto_download(en)),
                            )
                            .child(
                                kit::styled_switch("update-dlg-auto-dl", auto_dl, cx).on_change(
                                    move |checked, w, cx| {
                                        let enabled = *checked;
                                        let _ = view_auto.update(cx, |this, cx| {
                                            this.change(
                                                Preferences {
                                                    auto_download_updates: enabled,
                                                    ..this.prefs
                                                },
                                                w,
                                                cx,
                                            );
                                            if enabled
                                                && let Release::Available(ref avail) = this.release
                                                && avail.can_auto_install()
                                            {
                                                this.updates.download();
                                            }
                                        });
                                        w.refresh();
                                    },
                                ),
                            ),
                    ),
            )
            .footer(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        Link::new("update-dialog-release-page")
                            .href(info.page_url.clone())
                            .child(copy::update_open_page(en)),
                    )
                    .child(match &status {
                        Release::Available(avail) if avail.can_auto_install() => h_flex()
                            .gap_2()
                            .child(
                                Button::new("update-later")
                                    .outline()
                                    .label(copy::update_later(en))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            )
                            .child(
                                Button::new("update-start-download")
                                    .primary()
                                    .icon(Icon::new(Glyph::Download).small())
                                    .label(copy::update_download_now(en))
                                    .on_click(move |_, w, _| {
                                        updates_dl.download();
                                        w.refresh();
                                    }),
                            )
                            .into_any_element(),
                        Release::Downloading { .. } => h_flex()
                            .gap_2()
                            .child(
                                Button::new("update-cancel-download")
                                    .outline()
                                    .label(copy::update_cancel(en))
                                    .on_click(move |_, w, _| {
                                        updates_cancel.cancel_download();
                                        w.refresh();
                                    }),
                            )
                            .child(
                                Button::new("update-background")
                                    .primary()
                                    .label(copy::update_continue_bg(en))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            )
                            .into_any_element(),
                        Release::Verifying(_) => Button::new("update-verifying-bg")
                            .outline()
                            .label(copy::update_continue_bg(en))
                            .on_click(|_, w, cx| w.close_dialog(cx))
                            .into_any_element(),
                        Release::Ready { .. } => h_flex()
                            .gap_2()
                            .child(
                                Button::new("update-install-later")
                                    .outline()
                                    .label(copy::update_later(en))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            )
                            .child(
                                Button::new("update-restart-install")
                                    .primary()
                                    .icon(Icon::new(Glyph::RefreshCw).small())
                                    .label(copy::update_restart_install(en))
                                    .on_click(move |_, w, cx| {
                                        match updates_install.prepare_install() {
                                            Ok(()) => {
                                                w.close_dialog(cx);
                                                cx.quit();
                                            }
                                            Err(reason) => {
                                                let _ = view_err.update(cx, |this, cx| {
                                                    toast::push(
                                                        w,
                                                        cx,
                                                        toast::ToastKind::Error,
                                                        this.prefs.toast_placement,
                                                        copy::update_failed_short(
                                                            this.prefs.english,
                                                        ),
                                                        update_failure_copy(
                                                            reason,
                                                            this.prefs.english,
                                                        ),
                                                    );
                                                });
                                            }
                                        }
                                    }),
                            )
                            .into_any_element(),
                        Release::UpdateError { .. } => h_flex()
                            .gap_2()
                            .child(
                                Button::new("update-err-close")
                                    .outline()
                                    .label(copy::close(en))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            )
                            .child(
                                Button::new("update-retry-download")
                                    .primary()
                                    .icon(Icon::new(Glyph::RotateCw).small())
                                    .label(copy::update_retry(en))
                                    .on_click(move |_, w, _| {
                                        updates_dl.download();
                                        w.refresh();
                                    }),
                            )
                            .into_any_element(),
                        _ => Button::new("update-manual-close")
                            .outline()
                            .label(copy::close(en))
                            .on_click(|_, w, cx| w.close_dialog(cx))
                            .into_any_element(),
                    }),
            )
        });
    }
}

fn render_progress_panel(status: &Release, english: bool, cx: &App) -> Option<AnyElement> {
    let t = cx.theme();
    match status {
        Release::Available(info) if !info.can_auto_install() => Some(
            kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::Info,
                copy::update_manual_only(english),
            )
            .into_any_element(),
        ),
        Release::Downloading {
            downloaded, total, ..
        } => {
            let pct = download_percent(*downloaded, *total);
            let done_s = format_bytes(*downloaded);
            let detail = match (total, pct) {
                (Some(tot), Some(p)) => {
                    format!("{done_s} / {} ({}%)", format_bytes(*tot), p.floor() as u32)
                }
                _ => done_s,
            };
            Some(
                v_flex()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(t.muted_foreground)
                                    .child(copy::update_downloading_label(english)),
                            )
                            .child(div().text_color(t.foreground).child(detail)),
                    )
                    .child(
                        Progress::new("update-pkg-progress")
                            .loading(pct.is_none())
                            .color(t.chart_1)
                            .value(pct.unwrap_or_default()),
                    )
                    .into_any_element(),
            )
        }
        Release::Verifying(_) => {
            Some(kit::ShimmerHint::new(copy::update_verifying_hint(english)).into_any_element())
        }
        Release::Ready { .. } => Some(
            kit::StatusBanner::new(
                kit::Tone::Success,
                Glyph::CircleCheck,
                copy::update_ready_banner(english),
            )
            .into_any_element(),
        ),
        Release::UpdateError { reason, .. } => Some(
            kit::StatusBanner::new(
                kit::Tone::Danger,
                Glyph::CircleAlert,
                update_failure_copy(*reason, english),
            )
            .into_any_element(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{concise_release_notes, download_percent, format_bytes};

    #[test]
    fn formats_bytes_progress_and_cleans_release_notes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(download_percent(50, Some(100)), Some(50.0));
        assert_eq!(download_percent(50, Some(0)), None);
        assert_eq!(download_percent(50, None), None);

        let notes = "新增通知系统\n修复侧栏折叠\n- ZIP SHA-256: abc\n- Nexora.exe SHA-256: def";
        assert_eq!(
            concise_release_notes(notes, 4, false),
            "新增通知系统\n修复侧栏折叠"
        );
    }
}
