//! 软件包操作弹窗与详情侧层：安装 / 升级 / 卸载确认弹窗、批量操作确认弹窗与右侧详情 `Sheet`。
//!
//! 所有写操作均在此显式展示目标包管理器可执行文件路径、影响包列表与命令摘要，
//! 只有用户点击确认按钮（或按 Enter 提交安装）后才向后台宿主发出写命令。

use crate::{Workstation, copy, kit};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        clipboard::Clipboard,
        h_flex,
        input::{Input, InputEvent, InputState},
        link::Link,
        scroll::ScrollableElement as _,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{NpmInstallation, PackageBatchMutationItem, PackageMutationKind};
use nexora_ui_schema::format_cell_value;
use serde_json::Value;

/// 批量确认弹窗中展示的单个包摘要。
#[derive(Clone, Debug)]
pub(super) struct BatchPreviewItem {
    pub(super) installation_id: String,
    pub(super) npm_bin: String,
    pub(super) name: String,
    pub(super) current_version: String,
    pub(super) target_version: Option<String>,
}

impl Workstation {
    /// 打开当前提供者的全局软件包安装弹窗（支持多环境路径选择）。
    pub(super) fn open_install_package_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let active = self.packages.active();
        let installations = active.installations.clone();
        if installations.is_empty() {
            return;
        }

        let default_inst_id = active
            .selected_installation_id
            .clone()
            .filter(|id| {
                installations
                    .iter()
                    .any(|i| &i.id == id && i.npm_bin.is_some())
            })
            .or_else(|| {
                installations
                    .iter()
                    .find(|i| i.active && i.npm_bin.is_some())
                    .or_else(|| installations.iter().find(|i| i.npm_bin.is_some()))
                    .map(|i| i.id.clone())
            })
            .unwrap_or_else(|| installations[0].id.clone());

        self.packages.active_mut().install_target_id = Some(default_inst_id);
        let en = self.prefs.english;
        let input_state = cx.new(|cx| {
            InputState::new(window, cx).placeholder(copy::pkg_install_spec_placeholder(en))
        });
        input_state.read(cx).focus_handle(cx).focus(window, cx);

        let view = cx.weak_entity();
        let sub_input = input_state.clone();
        let sub_view = view.clone();
        self.packages._dialog_input_sub = Some(cx.subscribe_in(
            &input_state,
            window,
            move |_, _, event: &InputEvent, w, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let spec = sub_input.read(cx).value().trim().to_owned();
                    if !spec.is_empty() {
                        let _ = sub_view.update(cx, |this, cx| {
                            if this.submit_install_package(spec, w, cx) {
                                w.close_dialog(cx);
                            }
                        });
                    }
                }
            },
        ));

        let dialog_input = input_state.clone();
        let dialog_view = view.clone();
        window.open_dialog(cx, move |dialog, w, cx| {
            let dialog = kit::apply_overlay_surface(
                dialog
                    .centered()
                    .overlay(true)
                    .overlay_closable(true)
                    .keyboard(true)
                    .close_button(false)
                    .w(w.rem_size() * 34.)
                    .p_5(),
                cx,
            );
            let input_for_content = dialog_input.clone();
            let view_for_content = dialog_view.clone();
            dialog.content(move |content, _w, cx| {
                let rendered = view_for_content.update(cx, |this, cx| {
                    this.render_install_dialog_body(&input_for_content, cx)
                        .into_any_element()
                });
                content.children(rendered.ok())
            })
        });
        cx.notify();
    }

    fn render_install_dialog_body(
        &self,
        input_state: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let provider = self.packages.active_provider;
        let active = self.packages.active();
        let installations = &active.installations;
        let selected_id = active.install_target_id.as_deref();
        let selected_inst: Option<&NpmInstallation> = selected_id
            .and_then(|id| installations.iter().find(|i| i.id == id))
            .or_else(|| installations.first());
        let current_spec = input_state.read(cx).value();
        let spec_trimmed = current_spec.trim();
        let can_submit = !spec_trimmed.is_empty()
            && !active.mutating
            && selected_inst.is_some_and(|i| i.npm_bin.is_some());

        let preview_cmd = if spec_trimmed.is_empty() {
            provider.install_cmd_preview("<package>")
        } else {
            provider.install_cmd_preview(spec_trimmed)
        };

        let env_buttons = h_flex().gap_2().flex_wrap().children(
            installations
                .iter()
                .filter(|inst| inst.npm_bin.is_some())
                .map(|inst| {
                    let id_clone = inst.id.clone();
                    let active = selected_inst.is_some_and(|s| s.id == inst.id);
                    let label = if inst.active {
                        format!("{} ({})", inst.label, copy::pkg_env_active_badge(en))
                    } else {
                        inst.label.clone()
                    };
                    let btn = Button::new(SharedString::from(format!("install-env-{}", inst.id)))
                        .small()
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.packages.active_mut().install_target_id = Some(id_clone.clone());
                            cx.notify();
                        }));
                    if active { btn.primary() } else { btn.outline() }
                }),
        );

        let input_for_click = input_state.clone();
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(Glyph::Package).small().text_color(t.primary))
                            .child(
                                div()
                                    .font_family(crate::theme::display_font_family(cx))
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(copy::pkg_install_dialog_title_for(
                                        provider.display_name(),
                                        en,
                                    )),
                            ),
                    )
                    .child(
                        Button::new("install-dialog-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(Glyph::X).small())
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    ),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted_foreground)
                            .child(copy::pkg_install_spec_label(en)),
                    )
                    .child(
                        Input::new(input_state).small().cleanable(true).prefix(
                            Icon::new(Glyph::Search)
                                .small()
                                .text_color(t.muted_foreground),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted_foreground)
                            .child(copy::pkg_target_env_label_for(provider.display_name(), en)),
                    )
                    .child(env_buttons)
                    .when_some(selected_inst, |col, inst| {
                        col.child(
                            kit::surface_card(cx)
                                .p_2p5()
                                .gap_1()
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(t.mono_font_family.clone())
                                        .text_color(t.foreground)
                                        .truncate()
                                        .child(format!(
                                            "{}: {}",
                                            copy::pkg_bin_path_label(provider.display_name(), en),
                                            inst.npm_bin.as_deref().unwrap_or("-")
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family(t.mono_font_family.clone())
                                        .text_color(t.muted_foreground)
                                        .truncate()
                                        .child(format!(
                                            "{}: {}",
                                            copy::pkg_prefix_path_label(en),
                                            inst.global_node_modules
                                        )),
                                ),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted_foreground)
                            .child(copy::pkg_command_preview_label(en)),
                    )
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(t.radius)
                            .border_1()
                            .border_color(t.border)
                            .bg(t.muted)
                            .font_family(t.mono_font_family.clone())
                            .text_xs()
                            .text_color(t.foreground)
                            .child(preview_cmd),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("install-dialog-cancel")
                            .outline()
                            .small()
                            .label(copy::pkg_cancel(en))
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    )
                    .child(
                        Button::new("install-dialog-confirm")
                            .primary()
                            .small()
                            .disabled(!can_submit)
                            .label(copy::pkg_confirm_install(en))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                let spec = input_for_click.read(cx).value().trim().to_owned();
                                if this.submit_install_package(spec, w, cx) {
                                    w.close_dialog(cx);
                                }
                            })),
                    ),
            )
    }

    /// 打开升级确认弹窗。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_upgrade_package_dialog(
        &mut self,
        name: String,
        current_ver: String,
        latest_ver: Option<String>,
        installation_id: String,
        npm_bin: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let view = cx.weak_entity();
        let en = self.prefs.english;
        let provider = self.packages.active_provider;
        let target_label = latest_ver.as_deref().unwrap_or("latest");
        let cmd_preview = provider.upgrade_cmd_preview(&name, target_label);
        let detail = format!("{name}: {current_ver} → {target_label}");

        window.open_dialog(cx, move |dialog, w, cx| {
            let dialog = kit::apply_overlay_surface(
                dialog
                    .centered()
                    .overlay(true)
                    .overlay_closable(true)
                    .keyboard(true)
                    .close_button(false)
                    .w(w.rem_size() * 31.)
                    .p_5(),
                cx,
            );
            let view = view.clone();
            let name = name.clone();
            let latest_ver = latest_ver.clone();
            let installation_id = installation_id.clone();
            let npm_bin = npm_bin.clone();
            let cmd_preview = cmd_preview.clone();
            let detail = detail.clone();
            dialog.content(move |content, _w, cx| {
                let t = cx.theme();
                let view_ok = view.clone();
                let name_ok = name.clone();
                let latest_ok = latest_ver.clone();
                let inst_ok = installation_id.clone();
                let npm_ok = npm_bin.clone();
                content.child(
                    v_flex()
                        .gap_4()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(Glyph::CircleArrowUp)
                                        .small()
                                        .text_color(t.primary),
                                )
                                .child(
                                    div()
                                        .font_family(crate::theme::display_font_family(cx))
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(copy::pkg_upgrade_dialog_title(en)),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.foreground)
                                .child(detail.clone()),
                        )
                        .child(
                            div()
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .truncate()
                                .child(format!(
                                    "{}: {npm_bin}",
                                    copy::pkg_bin_path_label(provider.display_name(), en)
                                )),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(t.radius)
                                .border_1()
                                .border_color(t.border)
                                .bg(t.muted)
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .child(cmd_preview.clone()),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("upgrade-cancel")
                                        .outline()
                                        .small()
                                        .label(copy::pkg_cancel(en))
                                        .on_click(|_, w, cx| w.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("upgrade-confirm")
                                        .primary()
                                        .small()
                                        .label(copy::pkg_confirm_upgrade(en))
                                        .on_click(move |_, w, cx| {
                                            let _ = view_ok.update(cx, |this, cx| {
                                                this.submit_upgrade_package(
                                                    inst_ok.clone(),
                                                    npm_ok.clone(),
                                                    name_ok.clone(),
                                                    latest_ok.clone(),
                                                    w,
                                                    cx,
                                                );
                                            });
                                            w.close_dialog(cx);
                                        }),
                                ),
                        ),
                )
            })
        });
    }

    /// 打开卸载确认弹窗。
    pub(super) fn open_uninstall_package_dialog(
        &mut self,
        name: String,
        version: String,
        installation_id: String,
        npm_bin: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let view = cx.weak_entity();
        let en = self.prefs.english;
        let provider = self.packages.active_provider;
        let cmd_preview = provider.uninstall_cmd_preview(&name);
        let headline = format!("{name} ({version})");

        window.open_dialog(cx, move |dialog, w, cx| {
            let dialog = kit::apply_overlay_surface(
                dialog
                    .centered()
                    .overlay(true)
                    .overlay_closable(true)
                    .keyboard(true)
                    .close_button(false)
                    .w(w.rem_size() * 31.)
                    .p_5(),
                cx,
            );
            let view = view.clone();
            let name = name.clone();
            let installation_id = installation_id.clone();
            let npm_bin = npm_bin.clone();
            let cmd_preview = cmd_preview.clone();
            let headline = headline.clone();
            dialog.content(move |content, _w, cx| {
                let t = cx.theme();
                let view_ok = view.clone();
                let name_ok = name.clone();
                let inst_ok = installation_id.clone();
                let npm_ok = npm_bin.clone();
                content.child(
                    v_flex()
                        .gap_4()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(Icon::new(Glyph::Trash).small().text_color(t.danger))
                                .child(
                                    div()
                                        .font_family(crate::theme::display_font_family(cx))
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(copy::pkg_uninstall_dialog_title(en)),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.foreground)
                                .child(headline.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(copy::pkg_uninstall_warn_for(provider.display_name(), en)),
                        )
                        .child(
                            div()
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .truncate()
                                .child(format!(
                                    "{}: {npm_bin}",
                                    copy::pkg_bin_path_label(provider.display_name(), en)
                                )),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(t.radius)
                                .border_1()
                                .border_color(t.border)
                                .bg(t.muted)
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .child(cmd_preview.clone()),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("uninstall-cancel")
                                        .outline()
                                        .small()
                                        .label(copy::pkg_cancel(en))
                                        .on_click(|_, w, cx| w.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("uninstall-confirm")
                                        .danger()
                                        .small()
                                        .label(copy::pkg_confirm_uninstall(en))
                                        .on_click(move |_, w, cx| {
                                            let _ = view_ok.update(cx, |this, cx| {
                                                this.submit_uninstall_package(
                                                    inst_ok.clone(),
                                                    npm_ok.clone(),
                                                    name_ok.clone(),
                                                    w,
                                                    cx,
                                                );
                                            });
                                            w.close_dialog(cx);
                                        }),
                                ),
                        ),
                )
            })
        });
    }

    /// 打开批量升级或批量卸载确认弹窗。
    pub(super) fn open_batch_mutation_dialog(
        &mut self,
        kind: PackageMutationKind,
        items: Vec<BatchPreviewItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() || window.has_active_dialog(cx) {
            return;
        }
        let en = self.prefs.english;
        let provider = self.packages.active_provider;
        let is_uninstall = matches!(kind, PackageMutationKind::Uninstall);
        let title = if is_uninstall {
            copy::pkg_batch_uninstall_title(en)
        } else {
            copy::pkg_batch_upgrade_title(en)
        };
        let confirm_label = if is_uninstall {
            copy::pkg_confirm_batch_uninstall(en)
        } else {
            copy::pkg_confirm_batch_upgrade(en)
        };
        let view = cx.weak_entity();

        window.open_dialog(cx, move |dialog, w, cx| {
            let dialog = kit::apply_overlay_surface(
                dialog
                    .centered()
                    .overlay(true)
                    .overlay_closable(true)
                    .keyboard(true)
                    .close_button(false)
                    .w(w.rem_size() * 34.)
                    .p_5(),
                cx,
            );
            let view = view.clone();
            let items = items.clone();
            dialog.content(move |content, _w, cx| {
                let t = cx.theme();
                let preview_count = items.len().min(8);
                let remaining = items.len().saturating_sub(preview_count);
                let list = v_flex()
                    .gap_1p5()
                    .children(items.iter().take(preview_count).map(|item| {
                        let ver_text = if is_uninstall {
                            item.current_version.clone()
                        } else {
                            format!(
                                "{} → {}",
                                item.current_version,
                                item.target_version.as_deref().unwrap_or("latest")
                            )
                        };
                        h_flex()
                            .justify_between()
                            .items_center()
                            .px_2p5()
                            .py_1p5()
                            .rounded(t.radius)
                            .bg(t.muted)
                            .text_xs()
                            .gap_3()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.foreground)
                                    .truncate()
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family(t.mono_font_family.clone())
                                    .text_color(t.muted_foreground)
                                    .child(ver_text),
                            )
                    }))
                    .when(remaining > 0, |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .px_1()
                                .child(copy::pkg_batch_more_items(remaining, en)),
                        )
                    });

                let view_ok = view.clone();
                let payload_items: Vec<PackageBatchMutationItem> = items
                    .iter()
                    .map(|i| PackageBatchMutationItem {
                        provider: provider.id().to_owned(),
                        installation_id: i.installation_id.clone(),
                        npm_bin: i.npm_bin.clone(),
                        name: i.name.clone(),
                        target_version: i.target_version.clone(),
                    })
                    .collect();

                let confirm_btn = Button::new("batch-confirm")
                    .small()
                    .label(confirm_label)
                    .on_click(move |_, w, cx| {
                        let _ = view_ok.update(cx, |this, cx| {
                            this.submit_batch_mutation(kind, payload_items.clone(), w, cx);
                        });
                        w.close_dialog(cx);
                    });
                let confirm_btn = if is_uninstall {
                    confirm_btn.danger()
                } else {
                    confirm_btn.primary()
                };

                content.child(
                    v_flex()
                        .gap_4()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(if is_uninstall {
                                        Glyph::Trash
                                    } else {
                                        Glyph::CircleArrowUp
                                    })
                                    .small()
                                    .text_color(if is_uninstall { t.danger } else { t.primary }),
                                )
                                .child(
                                    div()
                                        .font_family(crate::theme::display_font_family(cx))
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                ),
                        )
                        .when(is_uninstall, |col| {
                            col.child(
                                div().text_xs().text_color(t.muted_foreground).child(
                                    copy::pkg_uninstall_warn_for(provider.display_name(), en),
                                ),
                            )
                        })
                        .child(list)
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("batch-cancel")
                                        .outline()
                                        .small()
                                        .label(copy::pkg_cancel(en))
                                        .on_click(|_, w, cx| w.close_dialog(cx)),
                                )
                                .child(confirm_btn),
                        ),
                )
            })
        });
    }

    /// 打开右侧软件包详情 `Sheet`。
    pub(super) fn open_package_detail_sheet(
        &mut self,
        row_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let provider = self.packages.active_provider;
        let active = self.packages.active();
        let Some(row) = active.data_rows.iter().find(|r| r.id == row_id).cloned() else {
            return;
        };
        let en = self.prefs.english;
        let (name, _) = format_cell_value(row.cells.get("name"), copy::unknown_value(en));
        let (version, _) = format_cell_value(row.cells.get("version"), copy::unknown_value(en));
        let (runtime, _) = format_cell_value(row.cells.get("runtime"), copy::unknown_value(en));
        let install_path = row
            .cells
            .get("install_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let npm_bin = row
            .cells
            .get("npm_bin")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let installation_id = row
            .cells
            .get("installation_id")
            .or_else(|| row.cells.get("runtime_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let description = row
            .cells
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let license = row
            .cells
            .get("license")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let homepage = row
            .cells
            .get("homepage")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            .map(str::to_owned);
        let bins: Vec<String> = row
            .cells
            .get("bins")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let latest_ver = active
            .outdated_map
            .get(&(installation_id.clone(), name.clone()))
            .cloned();
        let outdated_checked = active.outdated_checked_once;
        let mutating = active.mutating;
        let can_mutate = npm_bin.is_some() && !mutating;
        let can_open_dir = !install_path.is_empty();
        let version_badge = if version.starts_with('v') || version == copy::unknown_value(en) {
            version.clone()
        } else {
            format!("v{version}")
        };
        let has_upgrade = latest_ver.is_some();

        let view = cx.weak_entity();
        let copy_row_id = row_id;
        window.open_sheet(cx, move |sheet, _w, cx| {
            let t = cx.theme();
            let view_open = view.clone();
            let view_up = view.clone();
            let view_un = view.clone();

            let path_for_open = install_path.clone();
            let npm_for_up = npm_bin.clone();
            let name_for_up = name.clone();
            let ver_for_up = version.clone();
            let latest_for_up = latest_ver.clone();
            let inst_for_up = installation_id.clone();

            let npm_for_un = npm_bin.clone();
            let name_for_un = name.clone();
            let ver_for_un = version.clone();
            let inst_for_un = installation_id.clone();

            let body = v_flex()
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .gap_4()
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .font_family(crate::theme::display_font_family(cx))
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.foreground)
                                .child(name.clone()),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    kit::StatusPill::new("sheet-pkg-ver", version_badge.clone())
                                        .tone(kit::Tone::Info),
                                )
                                .when_some(license.clone(), |row_el, lic| {
                                    row_el.child(
                                        kit::StatusPill::new("sheet-pkg-lic", lic)
                                            .tone(kit::Tone::Neutral),
                                    )
                                })
                                .when_some(latest_ver.clone(), |row_el, latest| {
                                    row_el.child(
                                        kit::StatusPill::new(
                                            "sheet-pkg-latest",
                                            format!("↑ {latest}"),
                                        )
                                        .tone(kit::Tone::Warning),
                                    )
                                })
                                .when(latest_ver.is_none() && outdated_checked, |row_el| {
                                    row_el.child(
                                        kit::StatusPill::new(
                                            "sheet-pkg-current",
                                            copy::pkg_latest_current(en),
                                        )
                                        .tone(kit::Tone::Success),
                                    )
                                }),
                        ),
                )
                .child(detail_section(
                    copy::pkg_detail_description(en),
                    div()
                        .text_sm()
                        .text_color(if description.is_some() {
                            t.foreground
                        } else {
                            t.muted_foreground
                        })
                        .child(
                            description
                                .clone()
                                .unwrap_or_else(|| copy::pkg_detail_no_description(en).into()),
                        )
                        .into_any_element(),
                    cx,
                ))
                .when(!bins.is_empty(), |col| {
                    col.child(detail_section(
                        copy::pkg_detail_bins(en),
                        h_flex()
                            .gap_1p5()
                            .flex_wrap()
                            .children(bins.iter().map(|bin| {
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(t.radius)
                                    .bg(t.muted)
                                    .font_family(t.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(t.foreground)
                                    .child(bin.clone())
                            }))
                            .into_any_element(),
                        cx,
                    ))
                })
                .child(
                    v_flex()
                        .pt_3()
                        .border_t_1()
                        .border_color(t.border)
                        .gap_3()
                        .child(detail_section(
                            copy::pkg_detail_runtime(en),
                            div()
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .text_color(t.foreground)
                                .child(runtime.clone())
                                .into_any_element(),
                            cx,
                        ))
                        .when_some(npm_bin.clone(), |col, bin| {
                            col.child(detail_section(
                                copy::pkg_bin_path_label(provider.display_name(), en),
                                detail_path_box(
                                    SharedString::from(format!("sheet-copy-npm-{copy_row_id}")),
                                    bin.clone(),
                                    Some(bin),
                                    en,
                                    cx,
                                ),
                                cx,
                            ))
                        })
                        .child(detail_section(
                            copy::pkg_detail_install_path(en),
                            detail_path_box(
                                SharedString::from(format!("sheet-copy-install-{copy_row_id}")),
                                if install_path.is_empty() {
                                    copy::unknown_value(en).to_owned()
                                } else {
                                    install_path.clone()
                                },
                                (!install_path.is_empty()).then(|| install_path.clone()),
                                en,
                                cx,
                            ),
                            cx,
                        ))
                        .when_some(homepage.clone(), |col, url| {
                            col.child(detail_section(
                                copy::pkg_detail_homepage(en),
                                Link::new("sheet-pkg-homepage")
                                    .href(url.clone())
                                    .child(url)
                                    .into_any_element(),
                                cx,
                            ))
                        }),
                );

            let upgrade_label = match latest_ver.as_deref() {
                Some(ver) => copy::pkg_upgrade_to_btn(ver, en),
                None => copy::pkg_upgrade_btn(en).to_owned(),
            };
            let upgrade_btn = {
                let btn = Button::new("sheet-upgrade")
                    .small()
                    .icon(Icon::new(Glyph::ArrowUp).small())
                    .label(upgrade_label)
                    .disabled(!can_mutate)
                    .on_click(move |_, w, cx| {
                        if let Some(ref bin) = npm_for_up {
                            w.close_sheet(cx);
                            let _ = view_up.update(cx, |this, cx| {
                                this.open_upgrade_package_dialog(
                                    name_for_up.clone(),
                                    ver_for_up.clone(),
                                    latest_for_up.clone(),
                                    inst_for_up.clone(),
                                    bin.clone(),
                                    w,
                                    cx,
                                );
                            });
                        }
                    });
                if has_upgrade {
                    btn.primary()
                } else {
                    btn.outline()
                }
            };
            let footer = h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    Button::new("sheet-open-dir")
                        .outline()
                        .small()
                        .icon(Icon::new(Glyph::FolderOpen).small())
                        .label(copy::pkg_menu_open_location(en))
                        .disabled(!can_open_dir)
                        .on_click(move |_, w, cx| {
                            let _ = view_open.update(cx, |this, cx| {
                                this.open_package_location(path_for_open.clone(), w, cx);
                            });
                        }),
                )
                .child(
                    h_flex().gap_2().child(upgrade_btn).child(
                        Button::new("sheet-uninstall")
                            .danger()
                            .small()
                            .icon(Icon::new(Glyph::Trash).small())
                            .label(copy::pkg_uninstall_btn(en))
                            .disabled(!can_mutate)
                            .on_click(move |_, w, cx| {
                                if let Some(ref bin) = npm_for_un {
                                    w.close_sheet(cx);
                                    let _ = view_un.update(cx, |this, cx| {
                                        this.open_uninstall_package_dialog(
                                            name_for_un.clone(),
                                            ver_for_un.clone(),
                                            inst_for_un.clone(),
                                            bin.clone(),
                                            w,
                                            cx,
                                        );
                                    });
                                }
                            }),
                    ),
                );

            sheet
                .title(copy::pkg_detail_sheet_title(en))
                .size(px(420.))
                .overlay(true)
                .overlay_closable(true)
                .child(body)
                .footer(footer)
        });
    }
}

fn detail_section(label: impl Into<SharedString>, content: AnyElement, cx: &App) -> Div {
    let t = cx.theme();
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.muted_foreground)
                .child(label.into()),
        )
        .child(content)
}

fn detail_path_box(
    id: SharedString,
    display: String,
    copy_value: Option<String>,
    en: bool,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(t.radius)
        .bg(t.secondary.opacity(0.55))
        .border_1()
        .border_color(t.border)
        .child(
            // 路径在盘符处容易被自动断行，滚动区域只包含原文，复制按钮保持可见。
            h_flex()
                .flex_1()
                .min_w_0()
                .overflow_x_scrollbar()
                .id(format!("path-scroll-{id}"))
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .font_family(t.mono_font_family.clone())
                        .text_xs()
                        .text_color(t.foreground)
                        .child(display),
                ),
        )
        .when_some(copy_value, |row, val| {
            row.child(
                div().flex_none().child(
                    Clipboard::new(id)
                        .xsmall()
                        .value(val)
                        .accessibility_label(copy::pkg_copy_path_tooltip(en))
                        .tooltip(copy::pkg_copy_path_tooltip(en)),
                ),
            )
        })
        .into_any_element()
}
