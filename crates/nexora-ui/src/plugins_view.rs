//! 插件管理工作区页面：展示已登记的业务插件与提供者，支持搜索筛选、启停切换与跳转单插件设置。

use super::{Workstation, copy, kit, theme};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::Button,
        h_flex,
        input::{Input, InputEvent, InputState},
        switch::Switch,
        tab::TabBar,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{PluginKind, PluginRuntimeInfo};

/// 插件列表分类筛选。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PluginFilter {
    #[default]
    All,
    Feature,
    Provider,
}

impl PluginFilter {
    fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Feature => 1,
            Self::Provider => 2,
        }
    }

    fn from_index(ix: usize) -> Self {
        match ix {
            1 => Self::Feature,
            2 => Self::Provider,
            _ => Self::All,
        }
    }

    fn matches(self, kind: PluginKind) -> bool {
        match self {
            Self::All => true,
            Self::Feature => kind == PluginKind::Feature,
            Self::Provider => kind == PluginKind::Provider,
        }
    }
}

/// 插件页状态（列表快照、筛选与搜索框实体）。
pub(super) struct PluginsViewState {
    pub(super) items: Vec<PluginRuntimeInfo>,
    pub(super) filter: PluginFilter,
    pub(super) search_query: String,
    pub(super) search_input: Entity<InputState>,
    _search_sub: Subscription,
}

impl PluginsViewState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workstation>) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(copy::plugin_search_placeholder(false))
        });
        let search_sub = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let next = input.read(cx).value().trim().to_ascii_lowercase();
                if this.plugins_state.search_query != next {
                    this.plugins_state.search_query = next;
                    cx.notify();
                }
            }
        });
        Self {
            items: Vec::new(),
            filter: PluginFilter::All,
            search_query: String::new(),
            search_input,
            _search_sub: search_sub,
        }
    }

    pub(super) fn sync_locale(
        &mut self,
        english: bool,
        window: &mut Window,
        cx: &mut Context<Workstation>,
    ) {
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(copy::plugin_search_placeholder(english), window, cx);
        });
    }

    pub(super) fn filtered_items(&self) -> Vec<&PluginRuntimeInfo> {
        self.items
            .iter()
            .filter(|info| self.filter.matches(info.kind))
            .filter(|info| {
                if self.search_query.is_empty() {
                    return true;
                }
                let q = self.search_query.as_str();
                info.name.to_ascii_lowercase().contains(q)
                    || info.plugin_id.to_ascii_lowercase().contains(q)
                    || info
                        .services
                        .iter()
                        .any(|s| s.to_ascii_lowercase().contains(q))
            })
            .collect()
    }
}

pub(super) fn plugin_state_meta(state_label: &str, english: bool) -> (&'static str, kit::Tone) {
    match state_label {
        "active" => (copy::plugin_state_active(english), kit::Tone::Success),
        "starting" => (copy::plugin_state_starting(english), kit::Tone::Info),
        "deactivating" => (copy::plugin_state_stopping(english), kit::Tone::Warning),
        "disabled" => (copy::plugin_state_disabled(english), kit::Tone::Neutral),
        "stopped" => (copy::plugin_state_stopped(english), kit::Tone::Neutral),
        "failed" => (copy::plugin_state_failed(english), kit::Tone::Danger),
        _ => (copy::plugin_state_standby(english), kit::Tone::Info),
    }
}

pub(super) fn plugin_kind_label(kind: PluginKind, english: bool) -> &'static str {
    match kind {
        PluginKind::Feature => copy::plugin_kind_feature(english),
        PluginKind::Provider => copy::plugin_kind_provider(english),
    }
}

impl Workstation {
    pub(super) fn plugins_page(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.plugins_state;
        let total = state.items.len();
        let enabled_count = state
            .items
            .iter()
            .filter(|p| self.prefs.is_plugin_enabled(&p.plugin_id))
            .count();
        let filtered = state.filtered_items();

        let header = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .font_family(theme::display_font_family(cx))
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.foreground)
                                    .child(copy::page_title(nexora_core::Page::Plugins, en)),
                            )
                            .child(
                                kit::StatusPill::new(
                                    "plugins-enabled-count",
                                    copy::plugin_enabled_summary(enabled_count, total, en),
                                )
                                .tone(kit::Tone::Neutral),
                            ),
                    )
                    .child(
                        Button::new("plugins-refresh-btn")
                            .outline()
                            .small()
                            .icon(Icon::new(Glyph::RotateCw).small())
                            .label(copy::pkg_refresh_btn(en))
                            .disabled(!self.ready)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.packages_host.request_list_plugins();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        div().flex_1().min_w(rems(12.)).max_w(rems(20.)).child(
                            Input::new(&state.search_input)
                                .small()
                                .cleanable(true)
                                .prefix(
                                    Icon::new(Glyph::Search)
                                        .small()
                                        .text_color(t.muted_foreground),
                                ),
                        ),
                    )
                    .child(
                        TabBar::new("plugins-filter-tabs")
                            .segmented()
                            .small()
                            .selected_index(state.filter.index())
                            .child(copy::plugin_filter_all(en))
                            .child(copy::plugin_filter_feature(en))
                            .child(copy::plugin_filter_provider(en))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                this.plugins_state.filter = PluginFilter::from_index(*ix);
                                cx.notify();
                            })),
                    ),
            );

        let body: AnyElement = if filtered.is_empty() {
            kit::surface_card(cx)
                .p_8()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .size_10()
                        .rounded_full()
                        .bg(t.secondary.opacity(0.7))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(Glyph::Blocks).text_color(t.muted_foreground)),
                )
                .child(div().text_sm().text_color(t.muted_foreground).child(
                    if state.items.is_empty() {
                        copy::plugin_empty_none(en)
                    } else {
                        copy::plugin_empty_filtered(en)
                    },
                ))
                .into_any_element()
        } else {
            v_flex()
                .gap_2p5()
                .children(
                    filtered
                        .into_iter()
                        .map(|info| self.render_plugin_card(info, cx)),
                )
                .into_any_element()
        };

        v_flex().gap_4().child(header).child(body)
    }

    fn render_plugin_card(&self, info: &PluginRuntimeInfo, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let cfg = self.prefs.plugin_settings(&info.plugin_id);
        let enabled = cfg.enabled;
        let (state_text, state_tone) = if !enabled {
            plugin_state_meta("disabled", en)
        } else {
            plugin_state_meta(&info.state_label, en)
        };
        let kind_label = plugin_kind_label(info.kind, en);
        let id_for_settings = info.plugin_id.clone();
        let id_for_toggle = info.plugin_id.clone();
        let custom_dir_count = cfg.custom_dirs.len();
        let has_proxy = cfg.proxy.is_some();

        kit::surface_card(cx)
            .px_4()
            .py_3p5()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size_9()
                                    .flex_none()
                                    .rounded(t.radius)
                                    .bg(t.secondary.opacity(0.75))
                                    .border_1()
                                    .border_color(t.border.opacity(0.7))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(if info.kind == PluginKind::Provider {
                                            Glyph::Package
                                        } else {
                                            Glyph::Blocks
                                        })
                                        .small()
                                        .text_color(
                                            if enabled {
                                                t.primary
                                            } else {
                                                t.muted_foreground
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if enabled {
                                                        t.foreground
                                                    } else {
                                                        t.muted_foreground
                                                    })
                                                    .child(info.name.clone()),
                                            )
                                            .child(
                                                kit::StatusPill::new(
                                                    SharedString::from(format!(
                                                        "plugin-kind-{}",
                                                        info.plugin_id
                                                    )),
                                                    kind_label,
                                                )
                                                .tone(kit::Tone::Neutral),
                                            )
                                            .child(
                                                kit::StatusPill::new(
                                                    SharedString::from(format!(
                                                        "plugin-state-{}",
                                                        info.plugin_id
                                                    )),
                                                    state_text,
                                                )
                                                .tone(state_tone),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2p5()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .font_family(t.mono_font_family.clone())
                                                    .text_xs()
                                                    .text_color(t.muted_foreground)
                                                    .child(format!(
                                                        "{} · v{}",
                                                        info.plugin_id, info.version
                                                    )),
                                            )
                                            .when(has_proxy, |row| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(t.muted_foreground)
                                                        .child(copy::plugin_proxy_configured(en)),
                                                )
                                            })
                                            .when(custom_dir_count > 0, |row| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(t.muted_foreground)
                                                        .child(copy::plugin_custom_dirs_badge(
                                                            custom_dir_count,
                                                            en,
                                                        )),
                                                )
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap_3()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "plugin-settings-btn-{}",
                                    info.plugin_id
                                )))
                                .outline()
                                .small()
                                .icon(Icon::new(Glyph::Settings).xsmall())
                                .label(copy::plugin_settings_btn(en))
                                .on_click(cx.listener(
                                    move |this, _, w, cx| {
                                        this.open_plugin_settings(id_for_settings.clone(), w, cx);
                                    },
                                )),
                            )
                            .child(
                                Switch::new(SharedString::from(format!(
                                    "plugin-toggle-{}",
                                    info.plugin_id
                                )))
                                .checked(enabled)
                                .disabled(!self.ready)
                                .accessibility_label(info.name.clone())
                                .on_click(cx.listener(
                                    move |this, checked: &bool, w, cx| {
                                        this.toggle_plugin_enabled(
                                            id_for_toggle.clone(),
                                            *checked,
                                            w,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            )
            .when_some(info.failure_detail.clone(), |col, detail| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(t.danger)
                        .pl(rems(3.))
                        .child(detail),
                )
            })
    }
}
