//! 多提供者软件包管理工作区（当前交付 `npm`，预留 `cargo` / `vcpkg` / `winget` 独立面板结构）。
//!
//! 交互设计：
//! - 顶部三行固定单行高度（禁止换行），切换 Node.js 版本、多选或运行操作时表格零跳动、零挤压；
//! - 环境栏支持单行胶囊或窄窗/多路径自动下拉切换，完整路径收纳至 `路径详情` 浮层；
//! - 方案 B 极简全宽通透 `DataTable`（无斑马纹、无竖线、48px 行高、左固定勾选列、右固定 `⋯` 操作列）；
//! - 右键菜单与行尾 `⋯` 下拉菜单共用同一命令构建器，双击行或点详情打开右侧滑出 `Sheet`。

use crate::{Workstation, copy, kit, packages_dialogs::BatchPreviewItem, theme};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, Size as ComponentSize,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
        popover::Popover,
        scroll::ScrollableElement as _,
        tab::TabBar,
        table::{Column, DataTable, TableDelegate, TableEvent, TableState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{
    Command, Job, NpmInstallation, PackageBatchMutationItem, PackageMutationKind,
    PackageOutdatedEntry, PackageQueryError, PackageQueryResult, PackageSnapshot,
    SnapshotStorageError,
};
use nexora_ui_schema::{
    PageSchema, SchemaLimits, TableColumn, TableRow, UiNode, ValidationError, ValidationErrorKind,
    default_packages_allowlist, default_packages_sample_data_json, default_packages_schema_json,
    format_cell_value, parse_table_data, validate_page,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// 软件包提供者标识（每个来源拥有独立的视图区域与命令语义）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PackageProviderId {
    #[default]
    Npm,
}

/// 视图 Schema 的当前来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SchemaSource {
    BuiltinSample,
    ExternalFile,
}

/// 软件包表格数据的当前来源与落盘状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DataOrigin {
    SampleFallback,
    CachedSnapshot {
        generation: u64,
        collected_at: String,
    },
    LiveSnapshot {
        generation: u64,
        collected_at: String,
        persisted: bool,
    },
}

/// 右键菜单与行尾 `⋯` 下拉菜单共用的单行操作元数据。
#[derive(Clone, Debug)]
struct RowActionMeta {
    row_id: String,
    name: String,
    version: String,
    install_path: String,
    npm_bin: Option<String>,
    installation_id: String,
    latest_ver: Option<String>,
    can_mutate: bool,
    can_open_dir: bool,
}

impl RowActionMeta {
    fn from_row(
        row: &TableRow,
        outdated_map: &HashMap<(String, String), String>,
        english: bool,
        mutating: bool,
    ) -> Self {
        let (name, _) = format_cell_value(row.cells.get("name"), copy::unknown_value(english));
        let (version, _) =
            format_cell_value(row.cells.get("version"), copy::unknown_value(english));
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
        let latest_ver = outdated_map
            .get(&(installation_id.clone(), name.clone()))
            .cloned();
        let can_mutate = npm_bin.is_some() && !mutating;
        let can_open_dir = !install_path.is_empty();
        Self {
            row_id: row.id.clone(),
            name,
            version,
            install_path,
            npm_bin,
            installation_id,
            latest_ver,
            can_mutate,
            can_open_dir,
        }
    }
}

/// 统一构建单行软件包命令菜单（右键菜单与行尾 `⋯` 下拉菜单共用）。
fn build_row_action_menu(
    menu: PopupMenu,
    meta: RowActionMeta,
    view: WeakEntity<Workstation>,
    english: bool,
) -> PopupMenu {
    let upgrade_label = match meta.latest_ver.as_deref() {
        Some(ver) => copy::pkg_upgrade_to_btn(ver, english),
        None => copy::pkg_upgrade_btn(english).to_owned(),
    };

    let view_detail = view.clone();
    let row_id_detail = meta.row_id;
    let view_open = view.clone();
    let path_open = meta.install_path;

    let view_up = view.clone();
    let npm_up = meta.npm_bin.clone();
    let name_up = meta.name.clone();
    let ver_up = meta.version.clone();
    let latest_up = meta.latest_ver;
    let inst_up = meta.installation_id.clone();

    let view_un = view;
    let npm_un = meta.npm_bin;
    let name_un = meta.name;
    let ver_un = meta.version;
    let inst_un = meta.installation_id;

    menu.item(
        PopupMenuItem::new(copy::pkg_menu_details(english))
            .icon(Glyph::Info)
            .on_click(move |_, w, cx| {
                let _ = view_detail.update(cx, |this, cx| {
                    this.open_package_detail_sheet(row_id_detail.clone(), w, cx);
                });
            }),
    )
    .item(
        PopupMenuItem::new(copy::pkg_menu_open_location(english))
            .icon(Glyph::FolderOpen)
            .disabled(!meta.can_open_dir)
            .on_click(move |_, w, cx| {
                let _ = view_open.update(cx, |this, cx| {
                    this.open_package_location(path_open.clone(), w, cx);
                });
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(upgrade_label)
            .icon(Glyph::ArrowUp)
            .disabled(!meta.can_mutate)
            .on_click(move |_, w, cx| {
                if let Some(ref bin) = npm_up {
                    let _ = view_up.update(cx, |this, cx| {
                        this.open_upgrade_package_dialog(
                            name_up.clone(),
                            ver_up.clone(),
                            latest_up.clone(),
                            inst_up.clone(),
                            bin.clone(),
                            w,
                            cx,
                        );
                    });
                }
            }),
    )
    .item(
        PopupMenuItem::new(copy::pkg_uninstall_btn(english))
            .icon(Glyph::Trash)
            .danger()
            .disabled(!meta.can_mutate)
            .on_click(move |_, w, cx| {
                if let Some(ref bin) = npm_un {
                    let _ = view_un.update(cx, |this, cx| {
                        this.open_uninstall_package_dialog(
                            name_un.clone(),
                            ver_un.clone(),
                            inst_un.clone(),
                            bin.clone(),
                            w,
                            cx,
                        );
                    });
                }
            }),
    )
}

/// 驱动 GPUI Kit `DataTable` 的左固定勾选列 + 动态数据列 + 右固定 `⋯` 操作列。
pub(super) struct DynamicTableDelegate {
    view: Option<WeakEntity<Workstation>>,
    columns: Vec<TableColumn>,
    rows: Vec<TableRow>,
    checked_ids: HashSet<String>,
    outdated_map: HashMap<(String, String), String>,
    unknown_label: SharedString,
    english: bool,
    mutating: bool,
    has_active_filters: bool,
    querying: bool,
}

impl DynamicTableDelegate {
    pub(super) fn new(
        view: Option<WeakEntity<Workstation>>,
        columns: Vec<TableColumn>,
        rows: Vec<TableRow>,
        unknown_label: SharedString,
    ) -> Self {
        Self {
            view,
            columns,
            rows,
            checked_ids: HashSet::new(),
            outdated_map: HashMap::new(),
            unknown_label,
            english: false,
            mutating: false,
            has_active_filters: false,
            querying: false,
        }
    }

    /// 原地更新列定义、行数据与勾选状态，并返回旧选中领域 ID 在新数据中的行索引。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_update(
        &mut self,
        columns: Vec<TableColumn>,
        rows: Vec<TableRow>,
        checked_ids: HashSet<String>,
        outdated_map: HashMap<(String, String), String>,
        unknown_label: SharedString,
        english: bool,
        mutating: bool,
        has_active_filters: bool,
        querying: bool,
        selected_id: Option<&str>,
    ) -> Option<usize> {
        self.columns = columns;
        self.rows = rows;
        self.checked_ids = checked_ids;
        self.outdated_map = outdated_map;
        self.unknown_label = unknown_label;
        self.english = english;
        self.mutating = mutating;
        self.has_active_filters = has_active_filters;
        self.querying = querying;
        selected_id.and_then(|id| self.rows.iter().position(|row| row.id == id))
    }

    pub(super) fn row_id(&self, row_ix: usize) -> Option<&str> {
        self.rows.get(row_ix).map(|row| row.id.as_str())
    }

    fn default_column_width(key: &str) -> f32 {
        match key {
            "name" => 240.,
            "version" => 116.,
            "latest" => 136.,
            "source" => 112.,
            "runtime" => 156.,
            "install_path" => 300.,
            _ => 160.,
        }
    }

    fn actions_col_ix(&self) -> usize {
        self.columns.len() + 1
    }

    fn data_column(&self, col_ix: usize) -> Option<&TableColumn> {
        col_ix.checked_sub(1).and_then(|ix| self.columns.get(ix))
    }
}

impl TableDelegate for DynamicTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len() + 2
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        if col_ix == 0 {
            return Column::new("__select", "")
                .width(px(48.))
                .min_width(px(48.))
                .max_width(px(48.))
                .resizable(false)
                .fixed_left()
                .paddings(Edges {
                    top: px(0.),
                    right: px(4.),
                    bottom: px(0.),
                    left: px(16.),
                });
        }
        if col_ix == self.actions_col_ix() {
            return Column::new("__actions", "")
                .width(px(48.))
                .min_width(px(48.))
                .max_width(px(48.))
                .resizable(false)
                .fixed_right()
                .paddings(Edges {
                    top: px(0.),
                    right: px(12.),
                    bottom: px(0.),
                    left: px(4.),
                });
        }
        let Some(col) = self.data_column(col_ix) else {
            return Column::new("", "");
        };
        let width = col
            .width
            .map(|w| w as f32)
            .unwrap_or_else(|| Self::default_column_width(&col.key));
        Column::new(col.key.clone(), col.title.clone())
            .width(px(width))
            .min_width(px(72.))
            .max_width(px(800.))
            .resizable(true)
            .paddings(Edges {
                top: px(0.),
                right: px(16.),
                bottom: px(0.),
                left: px(16.),
            })
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix == 0 {
            let visible_count = self.rows.len();
            let checked_visible = self
                .rows
                .iter()
                .filter(|r| self.checked_ids.contains(&r.id))
                .count();
            let all_checked = visible_count > 0 && checked_visible == visible_count;
            let partial = checked_visible > 0 && !all_checked;
            let view = self.view.clone();
            let en = self.english;
            return div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Checkbox::new("pkg-select-all")
                        .accessibility_label(copy::pkg_select_all_label(en))
                        .checked(all_checked)
                        .indeterminate(partial)
                        .disabled(visible_count == 0)
                        .on_click(move |checked, _, cx| {
                            if let Some(ref view) = view {
                                let want_all = *checked;
                                let _ = view.update(cx, |this, cx| {
                                    this.toggle_all_visible_packages(want_all, cx);
                                });
                            }
                        }),
                )
                .into_any_element();
        }
        if col_ix == self.actions_col_ix() {
            return div().w_full().into_any_element();
        }
        let title = self
            .data_column(col_ix)
            .map(|c| c.title.clone())
            .unwrap_or_default();
        div()
            .w_full()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().table_head_foreground)
            .truncate()
            .child(title)
            .into_any_element()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix == 0 {
            let row_id = self.rows.get(row_ix).map(|r| r.id.clone());
            let checked = row_id
                .as_ref()
                .is_some_and(|id| self.checked_ids.contains(id));
            let view = self.view.clone();
            return div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Checkbox::new(("pkg-row-cb", row_ix))
                        .checked(checked)
                        .on_click(move |next, _, cx| {
                            if let (Some(view), Some(id)) = (&view, &row_id) {
                                let id = id.clone();
                                let next = *next;
                                let _ = view.update(cx, |this, cx| {
                                    this.set_package_checked(id, next, cx);
                                });
                            }
                        }),
                )
                .into_any_element();
        }

        if col_ix == self.actions_col_ix() {
            let Some(row) = self.rows.get(row_ix) else {
                return div().w_full().into_any_element();
            };
            let Some(view) = self.view.clone() else {
                return div().w_full().into_any_element();
            };
            let en = self.english;
            let meta = RowActionMeta::from_row(row, &self.outdated_map, en, self.mutating);
            let t = cx.theme();
            return div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new(("pkg-row-more", row_ix))
                        .ghost()
                        .xsmall()
                        .icon(
                            Icon::new(Glyph::Ellipsis)
                                .small()
                                .text_color(t.muted_foreground),
                        )
                        .accessibility_label(copy::pkg_row_actions_label(en))
                        .tooltip(copy::pkg_row_actions_label(en))
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                            build_row_action_menu(menu, meta.clone(), view.clone(), en)
                        }),
                )
                .into_any_element();
        }

        let t = cx.theme();
        let col = self.data_column(col_ix);
        let col_key = col.map(|c| c.key.as_str());
        let row_opt = self.rows.get(row_ix);
        let (text, is_unknown) = match (row_opt, col) {
            (Some(row), Some(col)) => {
                format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref())
            }
            _ => (self.unknown_label.to_string(), true),
        };

        // 方案 B：包名列采用主行名称 + 次行 CLI 命令（回退为描述），保持双行通透呼吸感。
        if col_key == Some("name") {
            let secondary = row_opt.and_then(|row| {
                let bins_text = row
                    .cells
                    .get("bins")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty());
                if let Some(bins) = bins_text {
                    return Some((bins, true));
                }
                row.cells
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|desc| (desc.to_owned(), false))
            });
            return v_flex()
                .w_full()
                .min_w_0()
                .justify_center()
                .gap_0p5()
                .child(
                    div()
                        .w_full()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_unknown {
                            t.muted_foreground
                        } else {
                            t.foreground
                        })
                        .truncate()
                        .child(text),
                )
                .when_some(secondary, |col_el, (sub_text, is_bins)| {
                    col_el.child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .when(is_bins, |d| d.font_family(t.mono_font_family.clone()))
                            .truncate()
                            .child(sub_text),
                    )
                })
                .into_any_element();
        }

        // 最新版本列：发现可升级版本时以语义琥珀色胶囊呈现，绝不使用硬编码色值。
        if col_key == Some("latest") {
            if text.starts_with("↑ ") {
                let (fg, bg) = kit::tone_colors(kit::Tone::Warning, cx);
                return h_flex()
                    .w_full()
                    .items_center()
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_full()
                            .bg(bg)
                            .border_1()
                            .border_color(fg.opacity(0.28))
                            .font_family(t.mono_font_family.clone())
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .truncate()
                            .child(text),
                    )
                    .into_any_element();
            }
            let is_current = text == copy::pkg_latest_current(self.english);
            return div()
                .w_full()
                .text_xs()
                .text_color(if is_current {
                    t.muted_foreground
                } else {
                    t.muted_foreground.opacity(0.75)
                })
                .truncate()
                .child(text)
                .into_any_element();
        }

        // 所属运行时列：非未知时使用柔和中性胶囊区分不同 Node 环境。
        if col_key == Some("runtime") {
            if !is_unknown {
                return h_flex()
                    .w_full()
                    .items_center()
                    .child(
                        div()
                            .max_w_full()
                            .px_2()
                            .py_0p5()
                            .rounded_full()
                            .bg(t.secondary.opacity(0.75))
                            .border_1()
                            .border_color(t.border.opacity(0.65))
                            .text_xs()
                            .text_color(t.foreground)
                            .truncate()
                            .child(text),
                    )
                    .into_any_element();
            }
            return div()
                .w_full()
                .text_xs()
                .text_color(t.muted_foreground)
                .truncate()
                .child(text)
                .into_any_element();
        }

        let is_mono = matches!(col_key, Some("install_path" | "version"));
        let color = if is_unknown || col_key == Some("install_path") {
            t.muted_foreground
        } else {
            t.foreground
        };
        div()
            .w_full()
            .text_sm()
            .when(is_mono, |d| {
                d.font_family(t.mono_font_family.clone()).text_xs()
            })
            .truncate()
            .text_color(color)
            .child(text)
            .into_any_element()
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let Some(row) = self.rows.get(row_ix) else {
            return menu;
        };
        let Some(view) = self.view.clone() else {
            return menu;
        };
        let meta = RowActionMeta::from_row(row, &self.outdated_map, self.english, self.mutating);
        build_row_action_menu(menu, meta, view, self.english)
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let t = cx.theme();
        let en = self.english;
        let view = self.view.clone();
        let (icon, message, show_clear) = if self.querying {
            (Glyph::Package, copy::pkg_scanning_empty(en), false)
        } else if self.has_active_filters {
            (Glyph::SearchX, copy::pkg_empty_filtered(en), true)
        } else {
            (Glyph::PackageX, copy::pkg_empty_none(en), false)
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .child(
                div()
                    .size_10()
                    .rounded_full()
                    .bg(t.secondary.opacity(0.7))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).text_color(t.muted_foreground)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(t.muted_foreground)
                    .child(message),
            )
            .when(show_clear, |col| {
                col.child(
                    Button::new("pkg-empty-clear-filters")
                        .outline()
                        .small()
                        .label(copy::pkg_clear_filters(en))
                        .on_click(move |_, w, cx| {
                            if let Some(ref view) = view {
                                let _ = view.update(cx, |this, cx| {
                                    this.clear_package_filters(w, cx);
                                });
                            }
                        }),
                )
            })
            .into_any_element()
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        if col_ix == 0 || col_ix == self.actions_col_ix() {
            return None;
        }
        let row = self.rows.get(row_ix)?;
        let col = self.data_column(col_ix)?;
        let (text, _) = format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref());
        Some(SharedString::from(text))
    }
}

/// 软件包声明式视图状态、多路径环境清单、勾选集合与虚拟化 `DataTable` 句柄。
pub(super) struct PackagesSchemaState {
    pub(super) table_state: Entity<TableState<DynamicTableDelegate>>,
    pub(super) search_input: Entity<InputState>,
    pub(super) active_provider: PackageProviderId,
    pub(super) source: SchemaSource,
    pub(super) origin: DataOrigin,
    pub(super) generation: u64,
    pub(super) data_generation: u64,
    pub(super) outdated_generation: u64,
    pub(super) mutation_generation: u64,
    pub(super) loading: bool,
    pub(super) querying: bool,
    pub(super) checking_outdated: bool,
    pub(super) outdated_checked_once: bool,
    pub(super) mutating: bool,
    pub(super) manual_refresh: bool,
    pub(super) manual_query: bool,
    pub(super) has_live_scanned: bool,
    pub(super) page: Result<PageSchema, ValidationError>,
    pub(super) data_rows: Vec<TableRow>,
    pub(super) installations: Vec<NpmInstallation>,
    pub(super) outdated_map: HashMap<(String, String), String>,
    pub(super) checked_row_ids: HashSet<String>,
    pub(super) selected_installation_id: Option<String>,
    pub(super) install_target_id: Option<String>,
    pub(super) search_query: String,
    pub(super) outdated_only: bool,
    pub(super) warnings: Vec<String>,
    pub(super) last_updated: Option<String>,
    pub(super) io_error: Option<String>,
    pub(super) query_error: Option<String>,
    pub(super) storage_error: Option<String>,
    pub(super) host_disconnected: bool,
    pub(super) selected_row_id: Option<String>,
    _table_sub: Subscription,
    _search_sub: Subscription,
    pub(super) _dialog_input_sub: Option<Subscription>,
}

impl PackagesSchemaState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workstation>) -> Self {
        let allowlist = default_packages_allowlist();
        let page = validate_page(
            &default_packages_schema_json(),
            &allowlist,
            SchemaLimits::default(),
        );
        let data = parse_table_data(&default_packages_sample_data_json()).unwrap_or_else(|_| {
            nexora_ui_schema::TableDataPage {
                rows: Vec::new(),
                warnings: Vec::new(),
                next_cursor: None,
            }
        });
        let initial_cols = page
            .as_ref()
            .ok()
            .and_then(first_table_columns)
            .unwrap_or_default();
        let data_rows = data.rows;
        let warnings = data.warnings;

        let delegate = DynamicTableDelegate::new(
            Some(cx.weak_entity()),
            initial_cols,
            data_rows.clone(),
            SharedString::from(copy::unknown_value(false)),
        );
        let table_state = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .col_selectable(false)
                .row_selectable(true)
                .sortable(false)
                .col_movable(false)
                .col_resizable(true)
                .row_header(false)
        });

        let table_sub = cx.subscribe_in(
            &table_state,
            window,
            |this, table, event: &TableEvent, w, cx| match event {
                TableEvent::SelectRow(ix) => {
                    let next_id = table.read(cx).delegate().row_id(*ix).map(str::to_owned);
                    this.packages.selected_row_id = next_id;
                    cx.notify();
                }
                TableEvent::DoubleClickedRow(ix) => {
                    if let Some(row_id) = table.read(cx).delegate().row_id(*ix).map(str::to_owned) {
                        this.open_package_detail_sheet(row_id, w, cx);
                    }
                }
                _ => {}
            },
        );

        let search_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(copy::pkg_search_placeholder(false)));
        let search_sub = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let next = input.read(cx).value().trim().to_ascii_lowercase();
                if this.packages.search_query != next {
                    this.packages.search_query = next;
                    this.packages.rebuild_visible_table(this.prefs.english, cx);
                    cx.notify();
                }
            }
        });

        Self {
            table_state,
            search_input,
            active_provider: PackageProviderId::Npm,
            source: SchemaSource::BuiltinSample,
            origin: DataOrigin::SampleFallback,
            generation: 0,
            data_generation: 0,
            outdated_generation: 0,
            mutation_generation: 0,
            loading: false,
            querying: false,
            checking_outdated: false,
            outdated_checked_once: false,
            mutating: false,
            manual_refresh: false,
            manual_query: false,
            has_live_scanned: false,
            page,
            data_rows,
            installations: Vec::new(),
            outdated_map: HashMap::new(),
            checked_row_ids: HashSet::new(),
            selected_installation_id: None,
            install_target_id: None,
            search_query: String::new(),
            outdated_only: false,
            warnings,
            last_updated: None,
            io_error: None,
            query_error: None,
            storage_error: None,
            host_disconnected: false,
            selected_row_id: None,
            _table_sub: table_sub,
            _search_sub: search_sub,
            _dialog_input_sub: None,
        }
    }

    pub(super) fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(super) fn next_data_generation(&mut self) -> u64 {
        self.data_generation = self.data_generation.wrapping_add(1);
        self.data_generation
    }

    pub(super) fn next_outdated_generation(&mut self) -> u64 {
        self.outdated_generation = self.outdated_generation.wrapping_add(1);
        self.outdated_generation
    }

    pub(super) fn next_mutation_generation(&mut self) -> u64 {
        self.mutation_generation = self.mutation_generation.wrapping_add(1);
        self.mutation_generation
    }

    pub(super) fn sync_locale(
        &mut self,
        english: bool,
        window: &mut Window,
        cx: &mut Context<Workstation>,
    ) {
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(copy::pkg_search_placeholder(english), window, cx);
        });
        self.rebuild_visible_table(english, cx);
    }

    pub(super) fn mark_host_disconnected(&mut self) {
        self.host_disconnected = true;
        self.querying = false;
        self.checking_outdated = false;
        self.mutating = false;
    }

    pub(super) fn set_storage_error(&mut self, detail: String) {
        self.storage_error = Some(detail);
    }

    pub(super) fn outdated_count_for_current_env(&self) -> usize {
        count_outdated_for_env(&self.outdated_map, self.selected_installation_id.as_deref())
    }

    pub(super) fn has_active_filters(&self) -> bool {
        !self.search_query.is_empty()
            || self.outdated_only
            || self.selected_installation_id.is_some()
    }

    /// 过滤并返回当前可见的已勾选行（筛选隐藏的行绝不参与批量操作）。
    pub(super) fn visible_checked_items(&self, english: bool) -> Vec<BatchPreviewItem> {
        self.build_visible_rows(english)
            .into_iter()
            .filter(|r| self.checked_row_ids.contains(&r.id))
            .filter_map(|row| {
                let npm_bin = row
                    .cells
                    .get("npm_bin")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)?;
                let installation_id = row
                    .cells
                    .get("installation_id")
                    .or_else(|| row.cells.get("runtime_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let (name, _) =
                    format_cell_value(row.cells.get("name"), copy::unknown_value(english));
                let (current_version, _) =
                    format_cell_value(row.cells.get("version"), copy::unknown_value(english));
                let target_version = self
                    .outdated_map
                    .get(&(installation_id.clone(), name.clone()))
                    .cloned();
                Some(BatchPreviewItem {
                    installation_id,
                    npm_bin,
                    name,
                    current_version,
                    target_version,
                })
            })
            .collect()
    }

    /// 过滤并合并 `latest` 可升级状态后原地刷新虚拟表格（保持领域 ID 选中且不抢焦点）。
    pub(super) fn rebuild_visible_table(&mut self, english: bool, cx: &mut Context<Workstation>) {
        let cols = self
            .page
            .as_ref()
            .ok()
            .and_then(first_table_columns)
            .unwrap_or_default();
        let unknown = SharedString::from(copy::unknown_value(english));
        let rows = self.build_visible_rows(english);
        let checked = self.checked_row_ids.clone();
        let outdated = self.outdated_map.clone();
        let mutating = self.mutating;
        let has_active_filters = self.has_active_filters();
        let querying = self.querying;
        let selected = self.selected_row_id.clone();
        self.update_table(
            cols,
            rows,
            checked,
            outdated,
            unknown,
            english,
            mutating,
            has_active_filters,
            querying,
            selected.as_deref(),
            cx,
        );
    }

    fn build_visible_rows(&self, english: bool) -> Vec<TableRow> {
        filter_visible_rows(
            &self.data_rows,
            self.selected_installation_id.as_deref(),
            &self.search_query,
            self.outdated_only,
            self.outdated_checked_once,
            &self.outdated_map,
            english,
        )
    }

    /// 将启动时读取到的 SQLite 缓存快照应用到表格（仅在尚未收到实时扫描前覆盖）。
    pub(super) fn apply_loaded_snapshot(
        &mut self,
        result: Result<Option<PackageSnapshot>, SnapshotStorageError>,
        english: bool,
        cx: &mut Context<Workstation>,
    ) {
        if self.has_live_scanned {
            return;
        }
        match result {
            Ok(Some(snapshot)) => {
                self.storage_error = None;
                let parsed = match parse_table_data(&snapshot.to_table_payload_json()) {
                    Ok(page) => page,
                    Err(err) => {
                        self.storage_error = Some(err.message);
                        return;
                    }
                };
                let collected_at = format_utc_hms(snapshot.collected_at_ms);
                self.data_rows = parsed.rows;
                self.installations = snapshot.installations;
                self.warnings = parsed.warnings;
                self.last_updated = Some(collected_at.clone());
                self.origin = DataOrigin::CachedSnapshot {
                    generation: snapshot.generation,
                    collected_at,
                };
                self.rebuild_visible_table(english, cx);
            }
            Ok(None) => {
                self.storage_error = None;
            }
            Err(err) => {
                self.storage_error = Some(err.to_string());
            }
        }
    }

    /// 处理后台宿主返回的实时采集结果，丢弃过期代次并保持旧快照不闪烁。
    pub(super) fn apply_live_query_result(
        &mut self,
        result: PackageQueryResult,
        english: bool,
        cx: &mut Context<Workstation>,
    ) -> Option<Result<PackageSnapshot, PackageQueryError>> {
        if result.generation < self.data_generation {
            return None;
        }
        self.querying = false;
        self.manual_query = false;
        match result.payload {
            Ok(snapshot) => {
                let parsed = match parse_table_data(&snapshot.to_table_payload_json()) {
                    Ok(page) => page,
                    Err(err) => {
                        self.query_error = Some(err.message.clone());
                        return Some(Err(PackageQueryError::Failed(err.message)));
                    }
                };
                self.has_live_scanned = true;
                self.query_error = None;
                let collected_at = format_utc_hms(snapshot.collected_at_ms);
                let valid_ids: HashSet<String> = parsed.rows.iter().map(|r| r.id.clone()).collect();
                self.checked_row_ids.retain(|id| valid_ids.contains(id));
                self.data_rows = parsed.rows;
                self.installations = snapshot.installations.clone();
                if let Some(ref sel) = self.selected_installation_id
                    && !self.installations.iter().any(|i| &i.id == sel)
                {
                    self.selected_installation_id = None;
                }
                self.warnings = parsed.warnings;
                self.last_updated = Some(collected_at.clone());
                self.origin = DataOrigin::LiveSnapshot {
                    generation: snapshot.generation,
                    collected_at,
                    persisted: false,
                };
                self.rebuild_visible_table(english, cx);
                Some(Ok(snapshot))
            }
            Err(err) => {
                self.query_error = Some(err.to_string());
                Some(Err(err))
            }
        }
    }

    /// 应用可升级版本检查结果并原地刷新 `latest` 列。
    pub(super) fn apply_outdated_result(
        &mut self,
        generation: u64,
        result: Result<(Vec<PackageOutdatedEntry>, Vec<String>), PackageQueryError>,
        english: bool,
        cx: &mut Context<Workstation>,
    ) -> Option<bool> {
        if generation < self.outdated_generation {
            return None;
        }
        self.checking_outdated = false;
        match result {
            Ok((entries, _warnings)) => {
                self.outdated_checked_once = true;
                self.outdated_map.clear();
                for entry in entries {
                    if let Some(latest) = entry.latest {
                        self.outdated_map
                            .insert((entry.installation_id, entry.name), latest);
                    }
                }
                self.rebuild_visible_table(english, cx);
                Some(true)
            }
            Err(err) => {
                self.query_error = Some(err.to_string());
                Some(false)
            }
        }
    }

    /// 处理 SQLite 快照提交回执；仅在事务提交成功后标记为已落盘。
    pub(super) fn apply_saved_snapshot(
        &mut self,
        request_generation: u64,
        result: Result<u64, SnapshotStorageError>,
    ) {
        match result {
            Ok(committed_gen) => {
                self.storage_error = None;
                if let DataOrigin::LiveSnapshot {
                    generation,
                    persisted,
                    ..
                } = &mut self.origin
                    && *generation == request_generation
                {
                    *generation = committed_gen;
                    *persisted = true;
                }
            }
            Err(err) => {
                self.storage_error = Some(err.to_string());
            }
        }
    }

    /// 处理后台线程返回的新 Schema 文本，丢弃旧代次并仅在当前视图隔离校验错误。
    pub(super) fn apply_loaded_schema(
        &mut self,
        generation: u64,
        raw_json: Result<Option<String>, String>,
        at: String,
        english: bool,
        cx: &mut Context<Workstation>,
    ) -> Option<bool> {
        if generation < self.generation {
            return None;
        }
        self.loading = false;
        let allowlist = default_packages_allowlist();

        match raw_json {
            Err(io_err) => {
                self.io_error = Some(io_err);
                Some(false)
            }
            Ok(Some(text)) => {
                self.io_error = None;
                self.source = SchemaSource::ExternalFile;
                self.last_updated = Some(at);
                let parsed_value: Result<Value, _> = serde_json::from_str(&text);
                let validated = match parsed_value {
                    Ok(value) => validate_page(&value, &allowlist, SchemaLimits::default()),
                    Err(err) => Err(ValidationError::new(
                        "$",
                        ValidationErrorKind::InvalidType,
                        format!("JSON 解析失败：{err}"),
                    )),
                };
                match validated {
                    Ok(schema) => {
                        self.page = Ok(schema);
                        self.rebuild_visible_table(english, cx);
                        Some(true)
                    }
                    Err(err) => {
                        self.page = Err(err);
                        Some(false)
                    }
                }
            }
            Ok(None) => {
                self.io_error = None;
                self.source = SchemaSource::BuiltinSample;
                self.last_updated = Some(at);
                let validated = validate_page(
                    &default_packages_schema_json(),
                    &allowlist,
                    SchemaLimits::default(),
                );
                self.page = validated;
                if self.page.is_ok() {
                    self.rebuild_visible_table(english, cx);
                }
                Some(true)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_table(
        &mut self,
        cols: Vec<TableColumn>,
        rows: Vec<TableRow>,
        checked_ids: HashSet<String>,
        outdated_map: HashMap<(String, String), String>,
        unknown: SharedString,
        english: bool,
        mutating: bool,
        has_active_filters: bool,
        querying: bool,
        selected_id: Option<&str>,
        cx: &mut Context<Workstation>,
    ) {
        let restored = self.table_state.update(cx, |table, cx| {
            let next_ix = table.delegate_mut().apply_update(
                cols,
                rows,
                checked_ids,
                outdated_map,
                unknown,
                english,
                mutating,
                has_active_filters,
                querying,
                selected_id,
            );
            table.refresh(cx);
            if let Some(ix) = next_ix {
                table.set_selected_row(ix, cx);
            } else {
                table.clear_selection(cx);
            }
            next_ix
        });
        if restored.is_none() {
            self.selected_row_id = None;
        }
    }
}

fn count_outdated_for_env(
    outdated_map: &HashMap<(String, String), String>,
    selected_installation_id: Option<&str>,
) -> usize {
    match selected_installation_id {
        Some(target_id) => outdated_map
            .keys()
            .filter(|(inst_id, _)| inst_id == target_id)
            .count(),
        None => outdated_map.len(),
    }
}

fn filter_visible_rows(
    data_rows: &[TableRow],
    inst_filter: Option<&str>,
    query: &str,
    outdated_only: bool,
    outdated_checked_once: bool,
    outdated_map: &HashMap<(String, String), String>,
    english: bool,
) -> Vec<TableRow> {
    let mut out = Vec::new();
    for row in data_rows {
        if let Some(target_inst) = inst_filter {
            let row_inst = row
                .cells
                .get("installation_id")
                .or_else(|| row.cells.get("runtime_id"))
                .and_then(Value::as_str);
            if row_inst != Some(target_inst) {
                continue;
            }
        }
        let name = row.cells.get("name").and_then(Value::as_str).unwrap_or("");
        let inst_key = row
            .cells
            .get("installation_id")
            .or_else(|| row.cells.get("runtime_id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let latest_opt = outdated_map
            .get(&(inst_key.to_owned(), name.to_owned()))
            .cloned();
        if outdated_only && latest_opt.is_none() {
            continue;
        }
        if !query.is_empty() {
            let version = row
                .cells
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("");
            let path = row
                .cells
                .get("install_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let runtime = row
                .cells
                .get("runtime")
                .and_then(Value::as_str)
                .unwrap_or("");
            let matched = name.to_ascii_lowercase().contains(query)
                || version.to_ascii_lowercase().contains(query)
                || path.to_ascii_lowercase().contains(query)
                || runtime.to_ascii_lowercase().contains(query);
            if !matched {
                continue;
            }
        }
        let mut cells = row.cells.clone();
        let latest_cell = match latest_opt {
            Some(ver) => Value::String(format!("↑ {ver}")),
            None if outdated_checked_once => {
                Value::String(copy::pkg_latest_current(english).to_owned())
            }
            None => Value::String(copy::pkg_latest_unchecked(english).to_owned()),
        };
        cells.insert("latest".to_owned(), latest_cell);
        out.push(TableRow {
            id: row.id.clone(),
            cells,
        });
    }
    out
}

fn first_table_columns(page: &PageSchema) -> Option<Vec<TableColumn>> {
    for node in &page.children {
        match node {
            UiNode::Table(table) => return Some(table.columns.clone()),
            UiNode::Toolbar(toolbar) => {
                for child in &toolbar.children {
                    if let UiNode::Table(table) = child {
                        return Some(table.columns.clone());
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn format_utc_hms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

impl Workstation {
    pub(super) fn clear_package_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.packages.search_query.clear();
        self.packages.outdated_only = false;
        self.packages.selected_installation_id = None;
        self.packages.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        cx.notify();
    }

    pub(super) fn set_package_checked(
        &mut self,
        row_id: String,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if checked {
            self.packages.checked_row_ids.insert(row_id);
        } else {
            self.packages.checked_row_ids.remove(&row_id);
        }
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        cx.notify();
    }

    pub(super) fn toggle_all_visible_packages(&mut self, select_all: bool, cx: &mut Context<Self>) {
        let visible_ids: Vec<String> = self
            .packages
            .build_visible_rows(self.prefs.english)
            .into_iter()
            .map(|r| r.id)
            .collect();
        if select_all {
            for id in visible_ids {
                self.packages.checked_row_ids.insert(id);
            }
        } else {
            for id in visible_ids {
                self.packages.checked_row_ids.remove(&id);
            }
        }
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        cx.notify();
    }

    pub(super) fn open_package_location(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = nexora_core::open_local_directory(Path::new(&path)) {
            let en = self.prefs.english;
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Error,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, en),
                format!("{} ({err})", copy::pkg_open_dir_failed(en)),
            );
        }
    }

    pub(super) fn refresh_packages_schema(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.packages.next_generation();
        self.packages.loading = true;
        self.packages.manual_refresh = manual;
        self.send(Command::Run(Job::LoadViewSchema(generation)), window, cx);
    }

    pub(super) fn refresh_packages_all(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_packages_schema(manual, window, cx);
        let data_gen = self.packages.next_data_generation();
        self.packages.querying = true;
        self.packages.manual_query = manual;
        match self.packages_host.request_refresh(data_gen) {
            Ok(()) => {}
            Err(PackageQueryError::Busy) => {
                self.packages.querying = false;
                self.packages.manual_query = false;
                let msg = copy::packages_query_busy(self.prefs.english);
                self.packages.query_error = Some(msg.to_owned());
                if manual {
                    crate::toast::push(
                        window,
                        cx,
                        crate::toast::ToastKind::Warning,
                        self.prefs.toast_placement,
                        copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                        msg,
                    );
                }
            }
            Err(err) => {
                self.packages.querying = false;
                self.packages.manual_query = false;
                self.packages.query_error = Some(err.to_string());
                if matches!(err, PackageQueryError::ShuttingDown) {
                    self.packages.mark_host_disconnected();
                }
                if manual {
                    crate::toast::push(
                        window,
                        cx,
                        crate::toast::ToastKind::Error,
                        self.prefs.toast_placement,
                        copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                        copy::packages_query_failed(self.prefs.english),
                    );
                }
            }
        }
        cx.notify();
    }

    pub(super) fn check_packages_outdated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.packages.checking_outdated || self.packages.mutating {
            return;
        }
        let generation = self.packages.next_outdated_generation();
        self.packages.checking_outdated = true;
        let filter = self.packages.selected_installation_id.clone();
        if let Err(err) = self
            .packages_host
            .request_check_outdated(generation, filter)
        {
            self.packages.checking_outdated = false;
            self.packages.query_error = Some(err.to_string());
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Error,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                copy::pkg_outdated_failed(self.prefs.english),
            );
        }
        cx.notify();
    }

    pub(super) fn submit_install_package(
        &mut self,
        spec: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target_id) = self.packages.install_target_id.clone() else {
            return false;
        };
        let Some(inst) = self
            .packages
            .installations
            .iter()
            .find(|i| i.id == target_id)
        else {
            return false;
        };
        let Some(npm_bin) = inst.npm_bin.clone() else {
            return false;
        };
        let generation = self.packages.next_mutation_generation();
        self.packages.mutating = true;
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) = self
            .packages_host
            .request_install(generation, target_id, npm_bin, spec)
        {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
            self.packages.rebuild_visible_table(self.prefs.english, cx);
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Error,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                copy::pkg_mutation_failed(self.prefs.english),
            );
            cx.notify();
            return false;
        }
        cx.notify();
        true
    }

    pub(super) fn submit_upgrade_package(
        &mut self,
        installation_id: String,
        npm_bin: String,
        name: String,
        target_version: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.packages.next_mutation_generation();
        self.packages.mutating = true;
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) = self.packages_host.request_upgrade(
            generation,
            installation_id,
            npm_bin,
            name,
            target_version,
        ) {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
            self.packages.rebuild_visible_table(self.prefs.english, cx);
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Error,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                copy::pkg_mutation_failed(self.prefs.english),
            );
        }
        cx.notify();
    }

    pub(super) fn submit_uninstall_package(
        &mut self,
        installation_id: String,
        npm_bin: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.packages.next_mutation_generation();
        self.packages.mutating = true;
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) =
            self.packages_host
                .request_uninstall(generation, installation_id, npm_bin, name)
        {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
            self.packages.rebuild_visible_table(self.prefs.english, cx);
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Error,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                copy::pkg_mutation_failed(self.prefs.english),
            );
        }
        cx.notify();
    }

    pub(super) fn submit_batch_mutation(
        &mut self,
        kind: PackageMutationKind,
        items: Vec<PackageBatchMutationItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.packages.next_mutation_generation();
        self.packages.mutating = true;
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) = self
            .packages_host
            .request_batch_mutation(generation, kind, items)
        {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
            self.packages.rebuild_visible_table(self.prefs.english, cx);
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Error,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, self.prefs.english),
                copy::pkg_mutation_failed(self.prefs.english),
            );
        }
        cx.notify();
    }

    pub(super) fn handle_mutation_finished(
        &mut self,
        kind: PackageMutationKind,
        target: String,
        installation_id: String,
        result: Result<String, PackageQueryError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        self.packages.mutating = false;
        match result {
            Ok(_) => {
                if matches!(
                    kind,
                    PackageMutationKind::Uninstall | PackageMutationKind::Upgrade
                ) {
                    self.packages
                        .outdated_map
                        .remove(&(installation_id, target));
                }
                crate::toast::push(
                    window,
                    cx,
                    crate::toast::ToastKind::Success,
                    self.prefs.toast_placement,
                    copy::page_title(nexora_core::Page::Packages, en),
                    copy::pkg_mutation_ok(en),
                );
                self.refresh_packages_all(false, window, cx);
            }
            Err(err) => {
                self.packages.query_error = Some(err.to_string());
                self.packages.rebuild_visible_table(en, cx);
                crate::toast::push(
                    window,
                    cx,
                    crate::toast::ToastKind::Error,
                    self.prefs.toast_placement,
                    copy::page_title(nexora_core::Page::Packages, en),
                    format!("{} ({err})", copy::pkg_mutation_failed(en)),
                );
            }
        }
    }

    pub(super) fn handle_batch_mutation_finished(
        &mut self,
        total: usize,
        succeeded: usize,
        failed: Vec<(String, String)>,
        succeeded_keys: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        self.packages.mutating = false;
        for key in succeeded_keys {
            self.packages.outdated_map.remove(&key);
        }
        if failed.is_empty() {
            self.packages.checked_row_ids.clear();
            crate::toast::push(
                window,
                cx,
                crate::toast::ToastKind::Success,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, en),
                copy::pkg_batch_done_ok(succeeded, total, en),
            );
        } else {
            let kind = if succeeded > 0 {
                crate::toast::ToastKind::Warning
            } else {
                crate::toast::ToastKind::Error
            };
            self.packages.query_error = Some(
                failed
                    .iter()
                    .take(2)
                    .map(|(n, e)| format!("{n}: {e}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            );
            crate::toast::push(
                window,
                cx,
                kind,
                self.prefs.toast_placement,
                copy::page_title(nexora_core::Page::Packages, en),
                copy::pkg_batch_done_partial(succeeded, total, failed.len(), en),
            );
        }
        self.refresh_packages_all(false, window, cx);
    }

    pub(super) fn packages_page(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;

        let title = match &state.page {
            Ok(schema) => schema.title.clone(),
            Err(_) => copy::page_title(nexora_core::Page::Packages, en).to_owned(),
        };
        let (origin_label, origin_tone) = match &state.origin {
            DataOrigin::SampleFallback => (copy::data_origin_sample(en), kit::Tone::Info),
            DataOrigin::CachedSnapshot { .. } => (copy::data_origin_cached(en), kit::Tone::Warning),
            DataOrigin::LiveSnapshot {
                persisted: false, ..
            } => (copy::data_origin_live_saving(en), kit::Tone::Info),
            DataOrigin::LiveSnapshot {
                persisted: true, ..
            } => (copy::data_origin_live_saved(en), kit::Tone::Success),
        };

        let total_npm_pkgs: usize = state.installations.iter().map(|i| i.package_count).sum();
        let active_shimmer = if state.mutating {
            Some(copy::pkg_mutating_busy(en))
        } else if state.checking_outdated {
            Some(copy::pkg_checking_updates(en))
        } else if state.querying {
            Some(copy::pkg_scanning_empty(en))
        } else {
            None
        };

        // 第 1 行（固定单行高度，禁止换行）：标题 + 提供者 TabBar + 扫光运行态 + 快照状态。
        let provider_header = h_flex()
            .h(rems(2.25))
            .flex_none()
            .justify_between()
            .items_center()
            .gap_3()
            .overflow_hidden()
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::theme::display_font_family(cx))
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.foreground)
                            .child(title),
                    )
                    .child(
                        TabBar::new("packages-provider-tabs")
                            .segmented()
                            .small()
                            .selected_index(match state.active_provider {
                                PackageProviderId::Npm => 0,
                            })
                            .child(copy::pkg_provider_npm_tab(total_npm_pkgs))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                if *ix == 0 {
                                    this.packages.active_provider = PackageProviderId::Npm;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2p5()
                    .when_some(active_shimmer, |row, hint| {
                        row.child(kit::ShimmerHint::new(hint))
                    })
                    .child(
                        kit::StatusPill::new("packages-origin-pill", origin_label)
                            .tone(origin_tone),
                    )
                    .when(!narrow && active_shimmer.is_none(), |row| {
                        if let Some(ts) = state.last_updated.as_ref() {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(t.muted_foreground)
                                    .child(format!("{ts} UTC")),
                            )
                        } else {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(t.muted_foreground)
                                    .child(copy::pkg_hint_interactions(en)),
                            )
                        }
                    }),
            );

        let body = match state.active_provider {
            PackageProviderId::Npm => self.render_npm_provider_workspace(narrow, cx),
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(provider_header)
            .child(body)
    }

    fn render_npm_provider_workspace(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;

        let has_writable_env = state.installations.iter().any(|i| i.npm_bin.is_some());
        let busy_any = state.querying || state.mutating;
        let checked_visible = state.visible_checked_items(en);
        let has_checked = !checked_visible.is_empty();
        let outdated_count = state.outdated_count_for_current_env();

        // 第 3 行（固定单行高度，禁止换行）：搜索 / 筛选 / 主操作（或批量操作）。
        let toolbar = h_flex()
            .h(rems(2.25))
            .flex_none()
            .justify_between()
            .items_center()
            .gap_3()
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w(rems(9.)).max_w(rems(18.)).child(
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
                        div().flex_none().child(
                            TabBar::new("packages-filter-tabs")
                                .segmented()
                                .small()
                                .selected_index(if state.outdated_only { 1 } else { 0 })
                                .child(copy::pkg_filter_all(en))
                                .child(copy::pkg_filter_outdated(outdated_count, en))
                                .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                    let want_outdated = *ix == 1;
                                    if this.packages.outdated_only != want_outdated {
                                        this.packages.outdated_only = want_outdated;
                                        this.packages.rebuild_visible_table(this.prefs.english, cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                    ),
            )
            .child(if has_checked {
                let count = checked_visible.len();
                let up_items = checked_visible.clone();
                let un_items = checked_visible;
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        kit::StatusPill::new(
                            "packages-selected-pill",
                            copy::pkg_selected_count(count, en),
                        )
                        .tone(kit::Tone::Info),
                    )
                    .child(
                        Button::new("packages-batch-upgrade-btn")
                            .outline()
                            .small()
                            .icon(Icon::new(Glyph::ArrowUp).small())
                            .label(copy::pkg_batch_upgrade_btn(count, en))
                            .disabled(!self.ready || state.mutating)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.open_batch_mutation_dialog(
                                    PackageMutationKind::Upgrade,
                                    up_items.clone(),
                                    w,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("packages-batch-uninstall-btn")
                            .danger()
                            .small()
                            .icon(Icon::new(Glyph::Trash).small())
                            .label(copy::pkg_batch_uninstall_btn(count, en))
                            .disabled(!self.ready || state.mutating)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.open_batch_mutation_dialog(
                                    PackageMutationKind::Uninstall,
                                    un_items.clone(),
                                    w,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("packages-clear-selection-btn")
                            .ghost()
                            .small()
                            .label(copy::pkg_clear_selection(en))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.packages.checked_row_ids.clear();
                                this.packages.rebuild_visible_table(this.prefs.english, cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            } else {
                let refresh_btn = {
                    let btn = Button::new("packages-refresh-btn")
                        .outline()
                        .small()
                        .icon(Icon::new(Glyph::RotateCw).small())
                        .accessibility_label(copy::pkg_refresh_btn(en))
                        .disabled(!self.ready || state.loading || busy_any)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.refresh_packages_all(true, w, cx);
                        }));
                    if narrow {
                        btn.tooltip(copy::pkg_refresh_btn(en))
                    } else {
                        btn.label(copy::pkg_refresh_btn(en))
                    }
                };
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("packages-install-btn")
                            .primary()
                            .small()
                            .icon(Icon::new(Glyph::Plus).small())
                            .label(if narrow {
                                copy::pkg_install_short_btn(en)
                            } else {
                                copy::pkg_install_btn(en)
                            })
                            .disabled(!self.ready || !has_writable_env || busy_any)
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.open_install_package_dialog(w, cx);
                            })),
                    )
                    .child(
                        Button::new("packages-outdated-btn")
                            .outline()
                            .small()
                            .icon(Icon::new(Glyph::CircleArrowUp).small())
                            .label(if state.checking_outdated {
                                copy::pkg_checking_updates(en)
                            } else {
                                copy::pkg_check_updates_btn(en)
                            })
                            .disabled(
                                !self.ready
                                    || !has_writable_env
                                    || state.checking_outdated
                                    || state.mutating,
                            )
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.check_packages_outdated(w, cx);
                            })),
                    )
                    .child(refresh_btn)
                    .into_any_element()
            });

        let mut root = v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(self.render_env_context_bar(narrow, cx))
            .child(toolbar);

        // 仅真实故障与警告展示紧凑单行横幅，日常扫描/操作状态统一收进顶栏扫光，避免挤压表格。
        if state.host_disconnected {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                copy::packages_host_disconnected(en),
            )));
        }

        if let Some(ref store_err) = state.storage_error {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                format!("{}：{store_err}", copy::snapshot_storage_error_prefix(en)),
            )));
        }

        if let Some(ref query_err) = state.query_error {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Danger,
                Glyph::TriangleAlert,
                format!("{} ({query_err})", copy::packages_query_failed(en)),
            )));
        }

        if let Some(ref io_err) = state.io_error {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                format!("{} ({io_err})", copy::schema_io_error(en)),
            )));
        }

        match &state.page {
            Err(err) => {
                let error_card =
                    kit::surface_card(cx)
                        .p_5()
                        .gap_3()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .text_color(t.danger)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(Icon::new(Glyph::TriangleAlert).small())
                                .child(copy::schema_invalid_title(en)),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_xs().text_color(t.muted_foreground).child(
                                    format!("{}: {}", copy::schema_error_path(en), err.path),
                                ))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(t.foreground)
                                        .child(err.message.clone()),
                                ),
                        )
                        .child(
                            h_flex().child(
                                Button::new("schema-reload-after-error")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(Glyph::RotateCw).small())
                                    .label(copy::schema_reload(en))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.refresh_packages_all(true, w, cx);
                                    })),
                            ),
                        );
                root.child(error_card)
            }
            Ok(schema) => {
                if !state.warnings.is_empty() {
                    let msg = if state.warnings.iter().any(|w| w == "runtime_unavailable") {
                        copy::runtime_unavailable_warning(en)
                    } else if state.warnings.iter().any(|w| w == "orphan_npm_prefix") {
                        copy::orphan_prefix_warning(en)
                    } else {
                        copy::schema_partial_warning(en)
                    };
                    root = root.child(div().flex_none().child(kit::StatusBanner::new(
                        kit::Tone::Warning,
                        Glyph::TriangleAlert,
                        msg,
                    )));
                }

                if schema
                    .children
                    .iter()
                    .any(|n| matches!(n, UiNode::Table(_)))
                {
                    root = root.child(self.render_schema_table(cx));
                }
                root
            }
        }
    }

    /// 第 2 行（固定单行高度）：环境切换胶囊/下拉 + 单行截断路径概览 + 路径详情浮层 + 打开目录。
    fn render_env_context_bar(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let palette = cx.global::<theme::Palette>();
        let en = self.prefs.english;
        let state = &self.packages;

        let bar = h_flex()
            .h(rems(2.25))
            .flex_none()
            .px_3()
            .rounded(palette.control_radius)
            .bg(t.secondary.opacity(0.45))
            .border_1()
            .border_color(t.border.opacity(0.65))
            .justify_between()
            .items_center()
            .gap_3()
            .overflow_hidden();

        if state.installations.is_empty() {
            return bar.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .truncate()
                    .child(copy::pkg_no_installations(en)),
            );
        }

        let selected_id = state.selected_installation_id.as_deref();
        let active_inst =
            selected_id.and_then(|id| state.installations.iter().find(|i| i.id == id));
        let total_pkgs: usize = state.installations.iter().map(|i| i.package_count).sum();

        let left_selector: AnyElement = if !narrow && state.installations.len() <= 3 {
            let all_btn = {
                let btn = Button::new("pkg-env-all")
                    .xsmall()
                    .flex_none()
                    .label(format!("{} ({total_pkgs})", copy::pkg_env_all(en)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.packages.selected_installation_id = None;
                        this.packages.rebuild_visible_table(this.prefs.english, cx);
                        cx.notify();
                    }));
                if selected_id.is_none() {
                    btn.primary()
                } else {
                    btn.outline()
                }
            };
            h_flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .child(all_btn)
                .children(state.installations.iter().map(|inst| {
                    let id_clone = inst.id.clone();
                    let is_selected = selected_id == Some(inst.id.as_str());
                    let badge = if inst.node_version.is_none() {
                        copy::pkg_env_orphan_badge(en)
                    } else if inst.active {
                        copy::pkg_env_active_badge(en)
                    } else {
                        copy::pkg_env_secondary_badge(en)
                    };
                    let btn = Button::new(SharedString::from(format!("pkg-env-{}", inst.id)))
                        .xsmall()
                        .flex_none()
                        .label(format!(
                            "{} · {} ({})",
                            inst.label, badge, inst.package_count
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.packages.selected_installation_id = Some(id_clone.clone());
                            this.packages.rebuild_visible_table(this.prefs.english, cx);
                            cx.notify();
                        }));
                    if is_selected {
                        btn.primary()
                    } else {
                        btn.outline()
                    }
                }))
                .into_any_element()
        } else {
            let trigger_label = match active_inst {
                Some(inst) => format!("{} ({})", inst.label, inst.package_count),
                None => format!("{} ({total_pkgs})", copy::pkg_env_all(en)),
            };
            let menu_installations = state.installations.clone();
            let current_selected = selected_id.map(str::to_owned);
            let view = cx.weak_entity();
            Button::new("pkg-env-dropdown")
                .outline()
                .xsmall()
                .flex_none()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(Icon::new(Glyph::Layers).xsmall())
                        .child(trigger_label)
                        .child(
                            Icon::new(Glyph::ChevronDown)
                                .xsmall()
                                .text_color(t.muted_foreground),
                        ),
                )
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                    let view_all = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(format!("{} ({total_pkgs})", copy::pkg_env_all(en)))
                            .checked(current_selected.is_none())
                            .on_click(move |_, _, cx| {
                                let _ = view_all.update(cx, |this, cx| {
                                    this.packages.selected_installation_id = None;
                                    this.packages.rebuild_visible_table(this.prefs.english, cx);
                                    cx.notify();
                                });
                            }),
                    );
                    if !menu_installations.is_empty() {
                        menu = menu.separator();
                    }
                    for inst in &menu_installations {
                        let id_clone = inst.id.clone();
                        let is_selected = current_selected.as_deref() == Some(inst.id.as_str());
                        let badge = if inst.node_version.is_none() {
                            copy::pkg_env_orphan_badge(en)
                        } else if inst.active {
                            copy::pkg_env_active_badge(en)
                        } else {
                            copy::pkg_env_secondary_badge(en)
                        };
                        let view_item = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!(
                                "{} · {} ({})",
                                inst.label, badge, inst.package_count
                            ))
                            .checked(is_selected)
                            .on_click(move |_, _, cx| {
                                let _ = view_item.update(cx, |this, cx| {
                                    this.packages.selected_installation_id = Some(id_clone.clone());
                                    this.packages.rebuild_visible_table(this.prefs.english, cx);
                                    cx.notify();
                                });
                            }),
                        );
                    }
                    menu
                })
                .into_any_element()
        };

        let path_hint = match active_inst {
            Some(inst) => inst
                .npm_bin
                .clone()
                .unwrap_or_else(|| inst.global_node_modules.clone()),
            None => copy::pkg_paths_detected(state.installations.len(), en),
        };

        let popover_envs: Vec<NpmInstallation> = match active_inst {
            Some(inst) => vec![inst.clone()],
            None => state.installations.clone(),
        };
        let view_for_popover = cx.weak_entity();
        let paths_popover =
            kit::apply_elevated_surface(
                Popover::new("pkg-paths-popover")
                    .anchor(Anchor::TopRight)
                    .arrow(true)
                    .trigger(
                        Button::new("pkg-paths-popover-btn")
                            .ghost()
                            .xsmall()
                            .flex_none()
                            .icon(Icon::new(Glyph::Terminal).xsmall())
                            .label(copy::pkg_paths_popover_btn(en)),
                    ),
                cx,
            )
            .content(move |_, _, cx| {
                let t = cx.theme();
                v_flex()
                    .w(rems(30.))
                    .max_h(rems(22.))
                    .overflow_y_scrollbar()
                    .p_3()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.foreground)
                            .child(copy::pkg_paths_popover_title(en)),
                    )
                    .children(popover_envs.iter().map(|inst| {
                        let badge = if inst.node_version.is_none() {
                            copy::pkg_env_orphan_badge(en)
                        } else if inst.active {
                            copy::pkg_env_active_badge(en)
                        } else {
                            copy::pkg_env_secondary_badge(en)
                        };
                        let dir = inst.global_node_modules.clone();
                        let view_open = view_for_popover.clone();
                        let npm_text = inst
                            .npm_bin
                            .clone()
                            .unwrap_or_else(|| copy::unknown_value(en).to_owned());
                        let node_text = inst.node_bin.clone();
                        let prefix_text = inst.global_node_modules.clone();
                        v_flex()
                            .p_2p5()
                            .rounded(t.radius)
                            .bg(t.secondary.opacity(0.5))
                            .border_1()
                            .border_color(t.border)
                            .gap_1p5()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.foreground)
                                                    .child(inst.label.clone()),
                                            )
                                            .child(
                                                kit::StatusPill::new(
                                                    SharedString::from(format!(
                                                        "popover-env-badge-{}",
                                                        inst.id
                                                    )),
                                                    badge,
                                                )
                                                .tone(if inst.active {
                                                    kit::Tone::Info
                                                } else {
                                                    kit::Tone::Neutral
                                                }),
                                            ),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "popover-open-dir-{}",
                                            inst.id
                                        )))
                                        .ghost()
                                        .xsmall()
                                        .flex_none()
                                        .icon(Icon::new(Glyph::FolderOpen).xsmall())
                                        .label(copy::pkg_open_dir_btn(en))
                                        .on_click(
                                            move |_, w, cx| {
                                                let _ = view_open.update(cx, |this, cx| {
                                                    this.open_package_location(dir.clone(), w, cx);
                                                });
                                            },
                                        ),
                                    ),
                            )
                            .child(popover_path_row(copy::pkg_npm_path_label(en), npm_text, cx))
                            .when_some(node_text, |col, node_bin| {
                                col.child(popover_path_row(
                                    copy::pkg_node_path_label(en),
                                    node_bin,
                                    cx,
                                ))
                            })
                            .child(popover_path_row(
                                copy::pkg_prefix_path_label(en),
                                prefix_text,
                                cx,
                            ))
                    }))
            });

        let right_controls = h_flex()
            .flex_1()
            .min_w_0()
            .justify_end()
            .items_center()
            .gap_2()
            .when(!narrow, |row| {
                row.child(
                    div()
                        .min_w_0()
                        .max_w(rems(20.))
                        .font_family(t.mono_font_family.clone())
                        .text_xs()
                        .text_color(t.muted_foreground)
                        .truncate()
                        .child(path_hint),
                )
            })
            .child(paths_popover)
            .when_some(active_inst, |row, inst| {
                let dir_to_open = inst.global_node_modules.clone();
                row.child(
                    Button::new("pkg-env-open-dir")
                        .ghost()
                        .xsmall()
                        .flex_none()
                        .icon(Icon::new(Glyph::FolderOpen).xsmall())
                        .label(copy::pkg_open_dir_btn(en))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_package_location(dir_to_open.clone(), w, cx);
                        })),
                )
            });

        bar.child(left_selector).child(right_controls)
    }

    fn render_schema_table(&self, cx: &Context<Self>) -> Div {
        kit::surface_card(cx).flex_1().min_h_0().child(
            div().flex_1().min_h_0().child(
                DataTable::new(&self.packages.table_state)
                    .with_size(ComponentSize::Size(px(48.)))
                    .header_row_height(px(38.))
                    .stripe(false)
                    .bordered(false)
                    .fixed_cols_border(false),
            ),
        )
    }
}

fn popover_path_row(label: &'static str, value: String, cx: &App) -> Div {
    let t = cx.theme();
    v_flex()
        .gap_0p5()
        .child(div().text_xs().text_color(t.muted_foreground).child(label))
        .child(
            div()
                .font_family(t.mono_font_family.clone())
                .text_xs()
                .text_color(t.foreground)
                .child(value),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn delegate_updates_columns_and_preserves_selection_by_domain_id() {
        let initial_rows = vec![
            TableRow {
                id: "npm:global:typescript".to_owned(),
                cells: json!({"id":"npm:global:typescript","name":"typescript","version":"5.8.2"})
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            TableRow {
                id: "npm:global:pnpm".to_owned(),
                cells: json!({"id":"npm:global:pnpm","name":"pnpm","version":"10.6.0"})
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        ];
        let mut delegate = DynamicTableDelegate::new(
            None,
            vec![TableColumn {
                key: "name".to_owned(),
                title: "软件名称".to_owned(),
                width: None,
            }],
            initial_rows.clone(),
            SharedString::from("未知"),
        );

        let reordered = vec![initial_rows[1].clone(), initial_rows[0].clone()];
        let next_ix = delegate.apply_update(
            vec![
                TableColumn {
                    key: "version".to_owned(),
                    title: "版本".to_owned(),
                    width: Some(140),
                },
                TableColumn {
                    key: "name".to_owned(),
                    title: "包名".to_owned(),
                    width: None,
                },
            ],
            reordered,
            HashSet::new(),
            HashMap::new(),
            SharedString::from("未知"),
            false,
            false,
            false,
            false,
            Some("npm:global:typescript"),
        );
        assert_eq!(next_ix, Some(1));
        assert_eq!(delegate.columns.len(), 2);
        assert_eq!(delegate.columns.len() + 2, 4);
        assert_eq!(delegate.columns[0].title, "版本");

        let removed_ix = delegate.apply_update(
            delegate.columns.clone(),
            vec![initial_rows[1].clone()],
            HashSet::new(),
            HashMap::new(),
            SharedString::from("未知"),
            false,
            false,
            false,
            false,
            Some("npm:global:typescript"),
        );
        assert_eq!(removed_ix, None);
        assert_eq!(delegate.actions_col_ix(), 3);
    }

    #[::core::prelude::v1::test]
    fn count_outdated_for_env_respects_selected_installation() {
        let mut outdated = HashMap::new();
        outdated.insert(
            ("node:20".to_owned(), "typescript".to_owned()),
            "5.9.0".to_owned(),
        );
        outdated.insert(
            ("node:20".to_owned(), "eslint".to_owned()),
            "9.22.0".to_owned(),
        );
        outdated.insert(
            ("node:22".to_owned(), "tsx".to_owned()),
            "4.20.0".to_owned(),
        );

        assert_eq!(count_outdated_for_env(&outdated, None), 3);
        assert_eq!(count_outdated_for_env(&outdated, Some("node:20")), 2);
        assert_eq!(count_outdated_for_env(&outdated, Some("node:22")), 1);
        assert_eq!(count_outdated_for_env(&outdated, Some("node:18")), 0);
    }

    #[::core::prelude::v1::test]
    fn filter_visible_rows_excludes_hidden_items_by_env_search_and_outdated() {
        let rows = vec![
            TableRow {
                id: "a".to_owned(),
                cells: json!({
                    "id": "a",
                    "installation_id": "node:20",
                    "name": "typescript",
                    "version": "5.8.2",
                    "install_path": "C:/n20/ts"
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            TableRow {
                id: "b".to_owned(),
                cells: json!({
                    "id": "b",
                    "installation_id": "node:22",
                    "name": "pnpm",
                    "version": "10.6.0",
                    "install_path": "C:/n22/pnpm"
                })
                .as_object()
                .unwrap()
                .clone(),
            },
        ];
        let mut outdated = HashMap::new();
        outdated.insert(
            ("node:20".to_owned(), "typescript".to_owned()),
            "5.9.0".to_owned(),
        );

        let env_filtered =
            filter_visible_rows(&rows, Some("node:22"), "", false, true, &outdated, false);
        assert_eq!(env_filtered.len(), 1);
        assert_eq!(env_filtered[0].id, "b");

        let outdated_filtered = filter_visible_rows(&rows, None, "", true, true, &outdated, false);
        assert_eq!(outdated_filtered.len(), 1);
        assert_eq!(outdated_filtered[0].id, "a");
        assert_eq!(
            outdated_filtered[0]
                .cells
                .get("latest")
                .and_then(Value::as_str),
            Some("↑ 5.9.0")
        );

        let search_filtered =
            filter_visible_rows(&rows, None, "pnp", false, false, &outdated, false);
        assert_eq!(search_filtered.len(), 1);
        assert_eq!(search_filtered[0].id, "b");
    }
}
