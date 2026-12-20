//! 居中确认弹窗：全局 npm 包安装、升级与卸载。
//!
//! 所有写操作均在此显式展示目标 `npm` 可执行文件路径、前缀目录与完整命令预览，
//! 只有用户点击确认按钮（或按 Enter 提交安装）后才向后台宿主发出写命令。

use crate::{Workstation, copy, kit};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::NpmInstallation;

impl Workstation {
    /// 打开全局 npm 软件包安装弹窗（支持多环境路径选择）。
    pub(super) fn open_install_package_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let installations = self.packages.installations.clone();
        if installations.is_empty() {
            return;
        }

        // 默认选中当前筛选环境；若为「全部环境」则优先选 active PATH 实例。
        let default_inst_id = self
            .packages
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

        self.packages.install_target_id = Some(default_inst_id);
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
        let installations = &self.packages.installations;
        let selected_id = self.packages.install_target_id.as_deref();
        let selected_inst: Option<&NpmInstallation> = selected_id
            .and_then(|id| installations.iter().find(|i| i.id == id))
            .or_else(|| installations.first());
        let current_spec = input_state.read(cx).value();
        let spec_trimmed = current_spec.trim();
        let can_submit = !spec_trimmed.is_empty()
            && !self.packages.mutating
            && selected_inst.is_some_and(|i| i.npm_bin.is_some());

        let preview_cmd = if spec_trimmed.is_empty() {
            "npm install -g <package>".to_owned()
        } else {
            format!("npm install -g {spec_trimmed}")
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
                            this.packages.install_target_id = Some(id_clone.clone());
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
                                    .child(copy::pkg_install_dialog_title(en)),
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
                            .child(copy::pkg_target_env_label(en)),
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
                                            copy::pkg_npm_path_label(en),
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
        let target_label = latest_ver.as_deref().unwrap_or("latest");
        let cmd_preview = format!("npm install -g {name}@{target_label}");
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
                                .child(format!("{}: {npm_bin}", copy::pkg_npm_path_label(en))),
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
        let cmd_preview = format!("npm uninstall -g {name}");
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
                                .child(copy::pkg_uninstall_warn(en)),
                        )
                        .child(
                            div()
                                .font_family(t.mono_font_family.clone())
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .truncate()
                                .child(format!("{}: {npm_bin}", copy::pkg_npm_path_label(en))),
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
}
