//! 多提供者软件包管理工作区（支持 `npm` / `pnpm` / `cargo` / `vcpkg` / `winget` 独立面板结构）。
//!
//! 交互设计：
//! - 顶部三行固定单行高度（禁止换行），切换 Node.js 版本、多选或运行操作时表格零跳动、零挤压；
//! - 环境栏支持下拉切换，完整路径收纳至 `路径详情` 浮层；
//! - 方案 B 极简全宽通透 `DataTable`（无斑马纹、无竖线、48px 行高、按需显示的左固定勾选列、右固定 `⋯` 操作列）；
//! - 右键菜单与行尾 `⋯` 下拉菜单共用同一命令构建器，双击行或点详情打开右侧滑出 `Sheet`。

use crate::{Workstation, copy, kit, packages_dialogs::BatchPreviewItem};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, Size as ComponentSize,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        clipboard::Clipboard,
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
        popover::Popover,
        scroll::ScrollableElement as _,
        spinner::Spinner,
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

/// 软件包提供者标识（每个来源拥有独立的视图状态、路径栏与命令语义）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PackageProviderId {
    #[default]
    Npm,
    Pnpm,
    Cargo,
    Vcpkg,
    Winget,
}

impl PackageProviderId {
    pub(super) const ALL: [Self; 5] = [
        Self::Npm,
        Self::Pnpm,
        Self::Cargo,
        Self::Vcpkg,
        Self::Winget,
    ];

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::Npm => nexora_core::PACKAGE_PROVIDER_NPM,
            Self::Pnpm => nexora_core::PACKAGE_PROVIDER_PNPM,
            Self::Cargo => nexora_core::PACKAGE_PROVIDER_CARGO,
            Self::Vcpkg => nexora_core::PACKAGE_PROVIDER_VCPKG,
            Self::Winget => nexora_core::PACKAGE_PROVIDER_WINGET,
        }
    }

    pub(super) const fn plugin_id(self) -> &'static str {
        match self {
            Self::Npm => "nexora.provider-npm",
            Self::Pnpm => "nexora.provider-pnpm",
            Self::Cargo => "nexora.provider-cargo",
            Self::Vcpkg => "nexora.provider-vcpkg",
            Self::Winget => "nexora.provider-winget",
        }
    }

    pub(super) fn from_plugin_id(plugin_id: &str) -> Option<Self> {
        match plugin_id {
            "nexora.provider-npm" => Some(Self::Npm),
            "nexora.provider-pnpm" => Some(Self::Pnpm),
            "nexora.provider-cargo" => Some(Self::Cargo),
            "nexora.provider-vcpkg" => Some(Self::Vcpkg),
            "nexora.provider-winget" => Some(Self::Winget),
            _ => None,
        }
    }

    pub(super) const fn display_name(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Cargo => "cargo",
            Self::Vcpkg => "vcpkg",
            Self::Winget => "winget",
        }
    }

    pub(super) fn from_source(source: &str) -> Self {
        match source {
            nexora_core::PACKAGE_PROVIDER_PNPM => Self::Pnpm,
            nexora_core::PACKAGE_PROVIDER_CARGO => Self::Cargo,
            nexora_core::PACKAGE_PROVIDER_VCPKG => Self::Vcpkg,
            nexora_core::PACKAGE_PROVIDER_WINGET => Self::Winget,
            _ => Self::Npm,
        }
    }

    pub(super) fn install_cmd_preview(self, spec: &str) -> String {
        match self {
            Self::Npm => format!("npm install -g {spec}"),
            Self::Pnpm => format!("pnpm add -g {spec}"),
            Self::Cargo => format!("cargo install {spec}"),
            Self::Vcpkg => format!("vcpkg install {spec}"),
            Self::Winget => format!("winget install --id {spec} --exact"),
        }
    }

    pub(super) fn upgrade_cmd_preview(self, name: &str, target: &str) -> String {
        match self {
            Self::Npm => format!("npm install -g {name}@{target}"),
            Self::Pnpm => format!("pnpm add -g {name}@{target}"),
            Self::Cargo => {
                if target == "latest" {
                    format!("cargo install --force {name}")
                } else {
                    format!("cargo install --force --version {target} {name}")
                }
            }
            Self::Vcpkg => "vcpkg upgrade --no-dry-run".to_owned(),
            Self::Winget => format!("winget upgrade --id {name} --exact"),
        }
    }

    pub(super) fn uninstall_cmd_preview(self, name: &str) -> String {
        match self {
            Self::Npm => format!("npm uninstall -g {name}"),
            Self::Pnpm => format!("pnpm remove -g {name}"),
            Self::Cargo => format!("cargo uninstall {name}"),
            Self::Vcpkg => format!("vcpkg remove {name}"),
            Self::Winget => format!("winget uninstall --id {name} --exact"),
        }
    }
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
    selecting: bool,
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
            selecting: false,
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
        self.columns.len() + usize::from(self.selecting)
    }

    fn data_column(&self, col_ix: usize) -> Option<&TableColumn> {
        col_ix
            .checked_sub(usize::from(self.selecting))
            .and_then(|ix| self.columns.get(ix))
    }

    fn render_checkbox_cell(&self, row_ix: usize) -> AnyElement {
        let Some(row) = self.rows.get(row_ix) else {
            return div().into_any_element();
        };
        let row_id = row.id.clone();
        let checked = self.checked_ids.contains(&row_id);
        let view = self.view.clone();
        let start = view.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                // 单击由 Checkbox 自身处理，跨行拖动仍可从勾选列起步。
                if let Some(view) = &start {
                    let _ = view.update(cx, |this, _| this.begin_package_drag(row_ix, true));
                }
                cx.stop_propagation()
            })
            .child(
                Checkbox::new(SharedString::from(format!("pkg-row-cb-{row_id}")))
                    .checked(checked)
                    .on_click(move |next, _, cx| {
                        if let Some(view) = &view {
                            let id = row_id.clone();
                            let next = *next;
                            let _ = view.update(cx, |this, cx| {
                                this.set_package_checked(id, next, cx);
                            });
                        }
                    }),
            )
            .into_any_element()
    }

    fn render_row_actions_cell(&self, row_ix: usize, cx: &App) -> AnyElement {
        let Some(row) = self.rows.get(row_ix) else {
            return div().w_full().into_any_element();
        };
        let Some(view) = self.view.clone() else {
            return div().w_full().into_any_element();
        };
        let en = self.english;
        let meta = RowActionMeta::from_row(row, &self.outdated_map, en, self.mutating);
        let t = cx.theme();
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new(SharedString::from(format!("pkg-row-more-{}", row.id)))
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
            .into_any_element()
    }

    fn render_name_cell(
        &self,
        row_opt: Option<&TableRow>,
        text: String,
        is_unknown: bool,
        cx: &App,
    ) -> AnyElement {
        let t = cx.theme();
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
        v_flex()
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
            .into_any_element()
    }

    fn render_latest_cell(&self, text: String, cx: &App) -> AnyElement {
        let t = cx.theme();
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
        div()
            .w_full()
            .text_xs()
            .text_color(if is_current {
                t.muted_foreground
            } else {
                t.muted_foreground.opacity(0.75)
            })
            .truncate()
            .child(text)
            .into_any_element()
    }

    fn render_runtime_cell(&self, text: String, is_unknown: bool, cx: &App) -> AnyElement {
        let t = cx.theme();
        if !is_unknown {
            return h_flex()
                .w_full()
                .items_center()
                .child(
                    div()
                        .max_w_full()
                        .text_xs()
                        .text_color(t.muted_foreground)
                        .truncate()
                        .child(text),
                )
                .into_any_element();
        }
        div()
            .w_full()
            .text_xs()
            .text_color(t.muted_foreground)
            .truncate()
            .child(text)
            .into_any_element()
    }
    fn cell_content(&self, row_ix: usize, col_ix: usize, cx: &App) -> AnyElement {
        if self.selecting && col_ix == 0 {
            return self.render_checkbox_cell(row_ix);
        }
        if col_ix == self.actions_col_ix() {
            return self.render_row_actions_cell(row_ix, cx);
        }

        let col = self.data_column(col_ix);
        let col_key = col.map(|c| c.key.as_str());
        let row_opt = self.rows.get(row_ix);
        let (text, is_unknown) = match (row_opt, col) {
            (Some(row), Some(col)) => {
                format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref())
            }
            _ => (self.unknown_label.to_string(), true),
        };

        // 方案 B：按列职责委托至独立小函数，避免调试构建下单个渲染帧栈过大。
        if col_key == Some("name") {
            return self.render_name_cell(row_opt, text, is_unknown, cx);
        }
        if col_key == Some("latest") {
            return self.render_latest_cell(text, cx);
        }
        if col_key == Some("runtime") {
            return self.render_runtime_cell(text, is_unknown, cx);
        }

        let t = cx.theme();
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
}

impl TableDelegate for DynamicTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.actions_col_ix() + 1
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        if self.selecting && col_ix == 0 {
            return Column::new("__select", "")
                .width(px(48.))
                .min_width(px(48.))
                .max_width(px(48.))
                .resizable(false)
                .fixed_left()
                .paddings(Edges {
                    top: px(0.),
                    right: px(12.),
                    bottom: px(0.),
                    left: px(12.),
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
        if self.selecting && col_ix == 0 {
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

    fn render_tr(
        &mut self,
        row_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let (Some(row), Some(view)) = (self.rows.get(row_ix), self.view.clone()) else {
            return div().id(("pkg-empty-row", row_ix));
        };
        let start = view.clone();
        let finish = view.clone();
        div()
            .id(SharedString::from(format!("pkg-row-{}", row.id)))
            .when(self.checked_ids.contains(&row.id), |row| {
                row.bg(cx.theme().primary.opacity(0.10))
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = start.update(cx, |this, _| this.begin_package_drag(row_ix, false));
            })
            .on_mouse_move(move |event, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    let _ = view.update(cx, |this, cx| this.extend_package_drag(row_ix, cx));
                }
            })
            // DataTable 的点击处理会停止冒泡，必须先在捕获阶段结束本次手势。
            .capture_any_mouse_up(move |event, _, cx| {
                if event.button == MouseButton::Left {
                    let _ = finish.update(cx, |this, cx| this.finish_package_drag(row_ix, cx));
                }
            })
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        // 表格只给外层单元格分配行高，内容必须占满它，才能相对整行居中。
        h_flex()
            .size_full()
            .child(self.cell_content(row_ix, col_ix, cx))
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
        let view_dir = self.view.clone();
        let (icon, message, show_clear, show_pick_dir) = if self.querying {
            (Glyph::Package, copy::pkg_scanning_empty(en), false, false)
        } else if self.has_active_filters {
            (Glyph::SearchX, copy::pkg_empty_filtered(en), true, false)
        } else {
            (Glyph::PackageX, copy::pkg_empty_none(en), false, true)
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
            .when(show_pick_dir, |col| {
                col.child(
                    Button::new("pkg-empty-pick-dir")
                        .outline()
                        .small()
                        .icon(Icon::new(Glyph::FolderPlus).small())
                        .label(copy::plugin_browse_dir_btn(en))
                        .on_click(move |_, w, cx| {
                            if let Some(ref view) = view_dir {
                                let _ = view.update(cx, |this, cx| {
                                    let pid = this.packages.active_provider.plugin_id().to_owned();
                                    this.browse_and_add_plugin_dir(pid, w, cx);
                                });
                            }
                        }),
                )
            })
            .into_any_element()
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        if col_ix == self.actions_col_ix() {
            return None;
        }
        let row = self.rows.get(row_ix)?;
        let col = self.data_column(col_ix)?;
        let (text, _) = format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref());
        Some(SharedString::from(text))
    }
}

/// 单个软件包提供者的独立数据与界面交互状态。
pub(super) struct ProviderPackagesData {
    pub(super) origin: DataOrigin,
    pub(super) data_generation: u64,
    pub(super) outdated_generation: u64,
    pub(super) mutation_generation: u64,
    pub(super) progress: Option<MutationProgress>,
    pub(super) querying: bool,
    pub(super) checking_outdated: bool,
    pub(super) outdated_checked_once: bool,
    pub(super) mutating: bool,
    pub(super) manual_query: bool,
    pub(super) has_live_scanned: bool,
    pub(super) data_rows: Vec<TableRow>,
    pub(super) installations: Vec<NpmInstallation>,
    pub(super) outdated_map: HashMap<(String, String), String>,
    selecting: bool,
    pub(super) checked_row_ids: HashSet<String>,
    pub(super) selected_installation_id: Option<String>,
    pub(super) install_target_id: Option<String>,
    pub(super) search_query: String,
    pub(super) outdated_only: bool,
    pub(super) warnings: Vec<String>,
    pub(super) last_updated: Option<String>,
    pub(super) query_error: Option<String>,
    mutation_error: Option<String>,
    pub(super) storage_error: Option<String>,
    pub(super) selected_row_id: Option<String>,
}

/// 保留原始字段以便执行中切换语言，排队时尚无当前项。
pub(super) struct MutationProgress {
    pub(super) kind: PackageMutationKind,
    pub(super) target: String,
    pub(super) current: usize,
    pub(super) total: usize,
}

impl ProviderPackagesData {
    pub(super) fn accepts_mutation(&self, generation: u64) -> bool {
        self.mutating && self.mutation_generation == generation
    }

    fn new(data_rows: Vec<TableRow>, warnings: Vec<String>) -> Self {
        Self {
            origin: DataOrigin::SampleFallback,
            data_generation: 0,
            outdated_generation: 0,
            mutation_generation: 0,
            progress: None,
            querying: false,
            checking_outdated: false,
            outdated_checked_once: false,
            mutating: false,
            manual_query: false,
            has_live_scanned: false,
            data_rows,
            installations: Vec::new(),
            outdated_map: HashMap::new(),
            selecting: false,
            checked_row_ids: HashSet::new(),
            selected_installation_id: None,
            install_target_id: None,
            search_query: String::new(),
            outdated_only: false,
            warnings,
            last_updated: None,
            query_error: None,
            mutation_error: None,
            storage_error: None,
            selected_row_id: None,
        }
    }

    fn empty_live() -> Self {
        Self::new(Vec::new(), Vec::new())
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
        self.progress = None;
        self.mutation_generation = self.mutation_generation.wrapping_add(1);
        self.mutation_generation
    }

    pub(super) fn total_packages(&self) -> usize {
        self.installations.iter().map(|i| i.package_count).sum()
    }

    pub(super) fn outdated_count_for_current_env(&self) -> usize {
        count_outdated_for_env(&self.outdated_map, self.selected_installation_id.as_deref())
    }

    pub(super) fn has_active_filters(&self) -> bool {
        !self.search_query.is_empty()
            || self.outdated_only
            || self.selected_installation_id.is_some()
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

    /// 过滤并返回当前可见的已勾选行（筛选隐藏的行绝不参与批量操作）。
    fn visible_checked_items(&self, english: bool) -> Vec<BatchPreviewItem> {
        self.build_visible_rows(english)
            .into_iter()
            .filter(|r| self.checked_row_ids.contains(&r.id))
            .filter_map(|row| {
                let npm_bin = package_executable(&row)?.to_owned();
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
}

/// 数量与确认框必须使用同一个可操作条件，缺少可执行文件时不下发写入。
fn package_executable(row: &TableRow) -> Option<&str> {
    row.cells
        .get("npm_bin")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// 行号只在这一次按下到松开之间有效；可见行变化时必须丢弃手势。
struct PackageDrag {
    anchor: usize,
    tip: Option<usize>,
    before: HashSet<String>,
    checkbox: bool,
}

impl PackageDrag {
    /// 以按下时的勾选为基准，快速跨行也包含中间所有可见项。
    fn extend(&mut self, end: usize, rows: &[TableRow]) -> Option<HashSet<String>> {
        if self.tip.unwrap_or(self.anchor) == end {
            return None;
        }
        let range = rows.get(self.anchor.min(end)..=self.anchor.max(end))?;
        self.tip = Some(end);
        let mut selected = self.before.clone();
        selected.extend(range.iter().map(|row| row.id.clone()));
        Some(selected)
    }
}

/// 软件包声明式视图状态、多提供者数据槽位（`npm` / `pnpm` / `cargo` / `vcpkg` / `winget`）与虚拟化 `DataTable` 句柄。
pub(super) struct PackagesSchemaState {
    drag: Option<PackageDrag>,
    pub(super) table_state: Entity<TableState<DynamicTableDelegate>>,
    pub(super) search_input: Entity<InputState>,
    pub(super) active_provider: PackageProviderId,
    pub(super) source: SchemaSource,
    pub(super) generation: u64,
    pub(super) loading: bool,
    pub(super) manual_refresh: bool,
    pub(super) page: Result<PageSchema, ValidationError>,
    pub(super) npm: ProviderPackagesData,
    pub(super) pnpm: ProviderPackagesData,
    pub(super) cargo: ProviderPackagesData,
    pub(super) vcpkg: ProviderPackagesData,
    pub(super) winget: ProviderPackagesData,
    pub(super) io_error: Option<String>,
    pub(super) host_disconnected: bool,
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
                    this.packages.active_mut().selected_row_id = next_id;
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
                if this.packages.active().search_query != next {
                    this.packages.active_mut().search_query = next;
                    this.packages.rebuild_visible_table(this.prefs.english, cx);
                    cx.notify();
                }
            }
        });

        Self {
            drag: None,
            table_state,
            search_input,
            active_provider: PackageProviderId::Npm,
            source: SchemaSource::BuiltinSample,
            generation: 0,
            loading: false,
            manual_refresh: false,
            page,
            npm: ProviderPackagesData::new(data_rows, warnings),
            pnpm: ProviderPackagesData::empty_live(),
            cargo: ProviderPackagesData::empty_live(),
            vcpkg: ProviderPackagesData::empty_live(),
            winget: ProviderPackagesData::empty_live(),
            io_error: None,
            host_disconnected: false,
            _table_sub: table_sub,
            _search_sub: search_sub,
            _dialog_input_sub: None,
        }
    }

    pub(super) fn provider(&self, id: PackageProviderId) -> &ProviderPackagesData {
        match id {
            PackageProviderId::Npm => &self.npm,
            PackageProviderId::Pnpm => &self.pnpm,
            PackageProviderId::Cargo => &self.cargo,
            PackageProviderId::Vcpkg => &self.vcpkg,
            PackageProviderId::Winget => &self.winget,
        }
    }

    pub(super) fn provider_mut(&mut self, id: PackageProviderId) -> &mut ProviderPackagesData {
        match id {
            PackageProviderId::Npm => &mut self.npm,
            PackageProviderId::Pnpm => &mut self.pnpm,
            PackageProviderId::Cargo => &mut self.cargo,
            PackageProviderId::Vcpkg => &mut self.vcpkg,
            PackageProviderId::Winget => &mut self.winget,
        }
    }

    pub(super) fn active(&self) -> &ProviderPackagesData {
        self.provider(self.active_provider)
    }

    pub(super) fn active_mut(&mut self) -> &mut ProviderPackagesData {
        self.provider_mut(self.active_provider)
    }

    pub(super) fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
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
        for slot in [
            &mut self.npm,
            &mut self.pnpm,
            &mut self.cargo,
            &mut self.vcpkg,
            &mut self.winget,
        ] {
            slot.querying = false;
            slot.checking_outdated = false;
            slot.progress = None;
            slot.mutating = false;
        }
    }

    pub(super) fn set_storage_error(&mut self, detail: String) {
        self.active_mut().storage_error = Some(detail);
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
        let active = self.active();
        let rows = active.build_visible_rows(english);
        let checked = active.checked_row_ids.clone();
        let outdated = active.outdated_map.clone();
        let mutating = active.mutating;
        let has_active_filters = active.has_active_filters();
        let querying = active.querying;
        let selected = active.selected_row_id.clone();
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

    /// 将启动时读取到的 SQLite 缓存快照应用到对应提供者（仅在尚未收到实时扫描前覆盖）。
    pub(super) fn apply_loaded_snapshot(
        &mut self,
        provider: PackageProviderId,
        result: Result<Option<PackageSnapshot>, SnapshotStorageError>,
        english: bool,
        cx: &mut Context<Workstation>,
    ) {
        let is_active = self.active_provider == provider;
        let slot = self.provider_mut(provider);
        if slot.has_live_scanned {
            return;
        }
        let mut updated = false;
        match result {
            Ok(Some(snapshot)) => {
                slot.storage_error = None;
                let parsed = match parse_table_data(&snapshot.to_table_payload_json()) {
                    Ok(page) => page,
                    Err(err) => {
                        slot.storage_error = Some(err.message);
                        return;
                    }
                };
                let collected_at = format_utc_hms(snapshot.collected_at_ms);
                slot.data_rows = parsed.rows;
                slot.installations = snapshot.installations;
                slot.warnings = parsed.warnings;
                slot.last_updated = Some(collected_at.clone());
                slot.origin = DataOrigin::CachedSnapshot {
                    generation: snapshot.generation,
                    collected_at,
                };
                updated = true;
            }
            Ok(None) => {
                slot.storage_error = None;
            }
            Err(err) => {
                slot.storage_error = Some(err.to_string());
            }
        }
        if updated && is_active {
            self.rebuild_visible_table(english, cx);
        }
    }

    /// 处理后台宿主返回的实时采集结果，丢弃过期代次并保持旧快照不闪烁。
    pub(super) fn apply_live_query_result(
        &mut self,
        provider: PackageProviderId,
        result: PackageQueryResult,
        english: bool,
        cx: &mut Context<Workstation>,
    ) -> Option<Result<PackageSnapshot, PackageQueryError>> {
        let is_active = self.active_provider == provider;
        let slot = self.provider_mut(provider);
        if result.generation < slot.data_generation {
            return None;
        }
        slot.querying = false;
        let manual = std::mem::take(&mut slot.manual_query);
        match result.payload {
            Ok(snapshot) => {
                let parsed = match parse_table_data(&snapshot.to_table_payload_json()) {
                    Ok(page) => page,
                    Err(err) => {
                        slot.query_error = Some(err.message.clone());
                        return Some(Err(PackageQueryError::Failed(err.message)));
                    }
                };
                slot.has_live_scanned = true;
                slot.query_error = None;
                if manual {
                    slot.mutation_error = None;
                }
                let collected_at = format_utc_hms(snapshot.collected_at_ms);
                let valid_ids: HashSet<String> = parsed.rows.iter().map(|r| r.id.clone()).collect();
                slot.checked_row_ids.retain(|id| valid_ids.contains(id));
                slot.data_rows = parsed.rows;
                slot.installations = snapshot.installations.clone();
                if let Some(ref sel) = slot.selected_installation_id
                    && !slot.installations.iter().any(|i| &i.id == sel)
                {
                    slot.selected_installation_id = None;
                }
                slot.warnings = parsed.warnings;
                slot.last_updated = Some(collected_at.clone());
                slot.origin = DataOrigin::LiveSnapshot {
                    generation: snapshot.generation,
                    collected_at,
                    persisted: false,
                };
                if is_active {
                    self.rebuild_visible_table(english, cx);
                }
                Some(Ok(snapshot))
            }
            Err(err) => {
                slot.query_error = Some(err.to_string());
                Some(Err(err))
            }
        }
    }

    /// 应用可升级版本检查结果并原地刷新 `latest` 列。
    pub(super) fn apply_outdated_result(
        &mut self,
        provider: PackageProviderId,
        generation: u64,
        result: Result<(Vec<PackageOutdatedEntry>, Vec<String>), PackageQueryError>,
        english: bool,
        cx: &mut Context<Workstation>,
    ) -> Option<bool> {
        let is_active = self.active_provider == provider;
        let slot = self.provider_mut(provider);
        if generation < slot.outdated_generation {
            return None;
        }
        slot.checking_outdated = false;
        match result {
            Ok((entries, _warnings)) => {
                slot.outdated_checked_once = true;
                slot.outdated_map.clear();
                for entry in entries {
                    if let Some(latest) = entry.latest {
                        slot.outdated_map
                            .insert((entry.installation_id, entry.name), latest);
                    }
                }
                if is_active {
                    self.rebuild_visible_table(english, cx);
                }
                Some(true)
            }
            Err(err) => {
                slot.query_error = Some(err.to_string());
                Some(false)
            }
        }
    }

    /// 处理 SQLite 快照提交回执；仅在事务提交成功后标记为已落盘。
    pub(super) fn apply_saved_snapshot(
        &mut self,
        provider: PackageProviderId,
        request_generation: u64,
        result: Result<u64, SnapshotStorageError>,
    ) {
        let slot = self.provider_mut(provider);
        match result {
            Ok(committed_gen) => {
                slot.storage_error = None;
                if let DataOrigin::LiveSnapshot {
                    generation,
                    persisted,
                    ..
                } = &mut slot.origin
                    && *generation == request_generation
                {
                    *generation = committed_gen;
                    *persisted = true;
                }
            }
            Err(err) => {
                slot.storage_error = Some(err.to_string());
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
                self.active_mut().last_updated = Some(at);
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
                self.active_mut().last_updated = Some(at);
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
        self.drag = None;
        let selecting = self.active().selecting;
        let restored = self.table_state.update(cx, |table, cx| {
            table.delegate_mut().selecting = selecting;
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
            self.active_mut().selected_row_id = None;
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
    pub(super) fn switch_packages_provider(
        &mut self,
        target: PackageProviderId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.packages.active_provider == target {
            return;
        }
        self.packages.active_provider = target;
        let query = self.packages.active().search_query.clone();
        self.packages.search_input.update(cx, |input, cx| {
            input.set_value(query, window, cx);
        });
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if self.ready
            && !self.packages.active().has_live_scanned
            && !self.packages.active().querying
        {
            self.refresh_provider_packages(target, false, window, cx);
        }
        cx.notify();
    }

    pub(super) fn clear_package_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slot = self.packages.active_mut();
        slot.search_query.clear();
        slot.outdated_only = false;
        slot.selected_installation_id = None;
        self.packages.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        cx.notify();
    }

    fn begin_package_drag(&mut self, row: usize, checkbox: bool) {
        self.packages.drag = Some(PackageDrag {
            anchor: row,
            tip: None,
            before: self.packages.active().checked_row_ids.clone(),
            checkbox,
        });
    }

    fn extend_package_drag(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.packages.drag else {
            return;
        };
        let rows = &self.packages.table_state.read(cx).delegate().rows;
        if let Some(ids) = drag.extend(row, rows) {
            let slot = self.packages.active_mut();
            slot.selecting = true;
            slot.checked_row_ids = ids;
            self.sync_package_checks(cx);
        }
    }

    fn finish_package_drag(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(drag) = self.packages.drag.take() else {
            return;
        };
        if drag.tip.is_none()
            && !drag.checkbox
            && drag.anchor == row
            && self.packages.active().selecting
            && let Some(id) = self
                .packages
                .table_state
                .read(cx)
                .delegate()
                .row_id(row)
                .map(str::to_owned)
        {
            let checked = !self.packages.active().checked_row_ids.contains(&id);
            self.set_package_checked(id, checked, cx);
        }
    }

    /// 仅勾选变化时不重新筛选或重建整张表，避免拖动中重置滚动位置。
    fn sync_package_checks(&self, cx: &mut Context<Self>) {
        let active = self.packages.active();
        self.packages.table_state.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.checked_ids.clone_from(&active.checked_row_ids);
            if delegate.selecting != active.selecting {
                delegate.selecting = active.selecting;
                table.refresh(cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn set_package_checked(
        &mut self,
        row_id: String,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        let slot = self.packages.active_mut();
        if checked {
            slot.checked_row_ids.insert(row_id);
        } else {
            slot.checked_row_ids.remove(&row_id);
        }
        self.sync_package_checks(cx);
    }

    pub(super) fn toggle_all_visible_packages(&mut self, select_all: bool, cx: &mut Context<Self>) {
        let visible_ids: Vec<String> = self
            .packages
            .active()
            .build_visible_rows(self.prefs.english)
            .into_iter()
            .map(|r| r.id)
            .collect();
        let slot = self.packages.active_mut();
        if select_all {
            for id in visible_ids {
                slot.checked_row_ids.insert(id);
            }
        } else {
            for id in visible_ids {
                slot.checked_row_ids.remove(&id);
            }
        }
        self.sync_package_checks(cx);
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
        let active = self.packages.active_provider;
        self.refresh_provider_packages(active, manual, window, cx);
    }

    pub(super) fn refresh_provider_packages(
        &mut self,
        provider: PackageProviderId,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let data_gen = {
            let slot = self.packages.provider_mut(provider);
            let data_gen = slot.next_data_generation();
            slot.querying = true;
            slot.manual_query = manual;
            data_gen
        };
        match self.packages_host.request_refresh(provider.id(), data_gen) {
            Ok(()) => {}
            Err(PackageQueryError::Busy) => {
                let msg = copy::packages_query_busy(self.prefs.english);
                let slot = self.packages.provider_mut(provider);
                slot.querying = false;
                slot.manual_query = false;
                slot.query_error = Some(msg.to_owned());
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
                let err_text = err.to_string();
                let is_shutdown = matches!(err, PackageQueryError::ShuttingDown);
                let slot = self.packages.provider_mut(provider);
                slot.querying = false;
                slot.manual_query = false;
                slot.query_error = Some(err_text);
                if is_shutdown {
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
        let provider = self.packages.active_provider;
        let (generation, filter) = {
            let slot = self.packages.provider_mut(provider);
            if slot.checking_outdated || slot.mutating {
                return;
            }
            let generation = slot.next_outdated_generation();
            slot.checking_outdated = true;
            (generation, slot.selected_installation_id.clone())
        };
        if let Err(err) =
            self.packages_host
                .request_check_outdated(provider.id(), generation, filter)
        {
            let slot = self.packages.provider_mut(provider);
            slot.checking_outdated = false;
            slot.query_error = Some(err.to_string());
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
        let provider = self.packages.active_provider;
        let (target_id, npm_bin, generation) = {
            let slot = self.packages.provider_mut(provider);
            let Some(target_id) = slot.install_target_id.clone() else {
                return false;
            };
            let Some(inst) = slot.installations.iter().find(|i| i.id == target_id) else {
                return false;
            };
            let Some(npm_bin) = inst.npm_bin.clone() else {
                return false;
            };
            let generation = slot.next_mutation_generation();
            slot.mutation_error = None;
            slot.mutating = true;
            (target_id, npm_bin, generation)
        };
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) =
            self.packages_host
                .request_install(provider.id(), generation, target_id, npm_bin, spec)
        {
            let slot = self.packages.provider_mut(provider);
            slot.progress = None;
            slot.mutating = false;
            slot.mutation_error = Some(err.to_string());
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
        let provider = self.packages.active_provider;
        let generation = {
            let slot = self.packages.provider_mut(provider);
            let generation = slot.next_mutation_generation();
            slot.mutation_error = None;
            slot.mutating = true;
            generation
        };
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) = self.packages_host.request_upgrade(
            provider.id(),
            generation,
            installation_id,
            npm_bin,
            name,
            target_version,
        ) {
            let slot = self.packages.provider_mut(provider);
            slot.progress = None;
            slot.mutating = false;
            slot.mutation_error = Some(err.to_string());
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
        let provider = self.packages.active_provider;
        let generation = {
            let slot = self.packages.provider_mut(provider);
            let generation = slot.next_mutation_generation();
            slot.mutation_error = None;
            slot.mutating = true;
            generation
        };
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) = self.packages_host.request_uninstall(
            provider.id(),
            generation,
            installation_id,
            npm_bin,
            name,
        ) {
            let slot = self.packages.provider_mut(provider);
            slot.progress = None;
            slot.mutating = false;
            slot.mutation_error = Some(err.to_string());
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
        let provider = self.packages.active_provider;
        let generation = {
            let slot = self.packages.provider_mut(provider);
            let generation = slot.next_mutation_generation();
            slot.mutation_error = None;
            slot.mutating = true;
            generation
        };
        self.packages.rebuild_visible_table(self.prefs.english, cx);
        if let Err(err) =
            self.packages_host
                .request_batch_mutation(provider.id(), generation, kind, items)
        {
            let slot = self.packages.provider_mut(provider);
            slot.progress = None;
            slot.mutating = false;
            slot.mutation_error = Some(err.to_string());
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_mutation_finished(
        &mut self,
        provider: PackageProviderId,
        kind: PackageMutationKind,
        target: String,
        installation_id: String,
        result: Result<String, PackageQueryError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        let is_active = self.packages.active_provider == provider;
        let slot = self.packages.provider_mut(provider);
        slot.progress = None;
        slot.mutating = false;
        match result {
            Ok(_) => {
                if matches!(
                    kind,
                    PackageMutationKind::Uninstall | PackageMutationKind::Upgrade
                ) {
                    slot.outdated_map.remove(&(installation_id, target));
                }
                crate::toast::push(
                    window,
                    cx,
                    crate::toast::ToastKind::Success,
                    self.prefs.toast_placement,
                    copy::page_title(nexora_core::Page::Packages, en),
                    copy::pkg_mutation_ok(en),
                );
                self.refresh_provider_packages(provider, false, window, cx);
            }
            Err(err) => {
                let message = if matches!(err, PackageQueryError::Timeout) {
                    copy::pkg_mutation_timeout(en).to_owned()
                } else {
                    format!("{} ({err})", copy::pkg_mutation_failed(en))
                };
                let message = format!("{target} · {message}");
                slot.mutation_error = Some(message.clone());
                if is_active {
                    self.packages.rebuild_visible_table(en, cx);
                }
                crate::toast::push(
                    window,
                    cx,
                    crate::toast::ToastKind::Error,
                    self.prefs.toast_placement,
                    copy::page_title(nexora_core::Page::Packages, en),
                    message,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_batch_mutation_finished(
        &mut self,
        provider: PackageProviderId,
        total: usize,
        succeeded: usize,
        failed: Vec<(String, String)>,
        succeeded_keys: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let en = self.prefs.english;
        let slot = self.packages.provider_mut(provider);
        slot.progress = None;
        slot.mutating = false;
        for key in succeeded_keys {
            slot.outdated_map.remove(&key);
        }
        if failed.is_empty() {
            slot.selecting = false;
            slot.checked_row_ids.clear();
            if provider == self.packages.active_provider {
                self.sync_package_checks(cx);
            }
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
            slot.mutation_error = Some(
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
        self.refresh_provider_packages(provider, false, window, cx);
    }

    pub(super) fn packages_page(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;

        let title = match &state.page {
            Ok(schema) => schema.title.clone(),
            Err(_) => copy::page_title(nexora_core::Page::Packages, en).to_owned(),
        };

        if !self.prefs.is_plugin_enabled("nexora.package-manager") {
            return v_flex().flex_1().min_h_0().gap_3().child(
                kit::surface_card(cx)
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_8()
                    .gap_3()
                    .child(
                        div()
                            .size_11()
                            .rounded_full()
                            .bg(t.secondary.opacity(0.75))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(Glyph::Power).text_color(t.muted_foreground)),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(copy::pkg_manager_disabled_title(en)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(t.muted_foreground)
                            .child(copy::pkg_manager_disabled_desc(en)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .mt_1()
                            .child(
                                Button::new("pkg-manager-enable-now")
                                    .primary()
                                    .small()
                                    .icon(Icon::new(Glyph::Power).small())
                                    .label(copy::pkg_manager_enable_btn(en))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.toggle_plugin_enabled(
                                            "nexora.package-manager".to_owned(),
                                            true,
                                            w,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("pkg-manager-goto-plugins")
                                    .outline()
                                    .small()
                                    .label(copy::pkg_goto_plugins_btn(en))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.send(Command::Open(nexora_core::Page::Plugins), w, cx);
                                    })),
                            ),
                    ),
            );
        }

        let enabled_providers: Vec<PackageProviderId> = PackageProviderId::ALL
            .into_iter()
            .filter(|p| self.prefs.is_plugin_enabled(p.plugin_id()))
            .collect();
        if enabled_providers.is_empty() {
            return v_flex().flex_1().min_h_0().gap_3().child(
                kit::surface_card(cx)
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_8()
                    .gap_3()
                    .child(
                        div()
                            .size_11()
                            .rounded_full()
                            .bg(t.secondary.opacity(0.75))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(Glyph::PackageX).text_color(t.muted_foreground)),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(copy::pkg_all_providers_disabled_title(en)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(t.muted_foreground)
                            .child(copy::pkg_all_providers_disabled_desc(en)),
                    )
                    .child(
                        Button::new("pkg-providers-goto-plugins")
                            .primary()
                            .small()
                            .label(copy::pkg_goto_plugins_btn(en))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.send(Command::Open(nexora_core::Page::Plugins), w, cx);
                            })),
                    ),
            );
        }

        let effective_provider = if enabled_providers.contains(&state.active_provider) {
            state.active_provider
        } else {
            enabled_providers[0]
        };
        let active = state.provider(effective_provider);
        let selected_tab_ix = enabled_providers
            .iter()
            .position(|&p| p == effective_provider)
            .unwrap_or(0);
        let tabs_for_click = enabled_providers.clone();

        let (origin_label, origin_tone) = match &active.origin {
            DataOrigin::SampleFallback => (copy::data_origin_sample(en), kit::Tone::Info),
            DataOrigin::CachedSnapshot { .. } => (copy::data_origin_cached(en), kit::Tone::Warning),
            DataOrigin::LiveSnapshot {
                persisted: false, ..
            } => (copy::data_origin_live_saving(en), kit::Tone::Info),
            DataOrigin::LiveSnapshot {
                persisted: true, ..
            } => (copy::data_origin_live_saved(en), kit::Tone::Success),
        };

        let active_shimmer = if active.mutating {
            None
        } else if active.checking_outdated {
            Some(copy::pkg_checking_updates(en))
        } else if active.querying {
            Some(copy::pkg_scanning_empty(en))
        } else {
            None
        };

        // 让扫描数量只在环境选择器变化，避免异步刷新移动来源标签。
        let header = h_flex()
            .h(rems(2.25))
            .flex_none()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .font_family(crate::theme::display_font_family(cx))
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .when(active.mutating, |row| {
                        let mut row = row.child(Spinner::new().small().color(t.primary));
                        if let Some(progress) = &active.progress {
                            if progress.total > 1 {
                                row =
                                    row.child(
                                        div().flex_none().text_xs().text_color(t.primary).child(
                                            format!("{}/{}", progress.current, progress.total),
                                        ),
                                    );
                            }
                            row.child(
                                div()
                                    .flex_none()
                                    .text_sm()
                                    .child(copy::pkg_operation(progress.kind, en)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(progress.target.clone()),
                            )
                        } else {
                            row.child(div().text_sm().child(copy::pkg_queued(en)))
                        }
                    })
                    .when(
                        !active.mutating && (!narrow || active_shimmer.is_none()),
                        |row| {
                            row.child(
                                kit::StatusPill::new("packages-origin-pill", origin_label)
                                    .tone(origin_tone),
                            )
                        },
                    )
                    .when_some(active_shimmer, |row, hint| {
                        row.child(kit::ShimmerHint::new(hint))
                    })
                    .when(
                        !active.mutating && !narrow && active_shimmer.is_none(),
                        |row| {
                            row.when_some(active.last_updated.as_ref(), |row, ts| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(format!("{ts} UTC")),
                                )
                            })
                        },
                    ),
            )
            .child(self.render_package_actions(narrow, cx));

        let navigation = h_flex()
            .h(rems(2.25))
            .flex_none()
            .gap_3()
            .justify_between()
            .child(
                div().min_w_0().child(
                    TabBar::new("packages-provider-tabs")
                        .underline()
                        .small()
                        .selected_index(selected_tab_ix)
                        .children(enabled_providers.iter().map(|p| p.display_name()))
                        .on_click(cx.listener(move |this, ix: &usize, w, cx| {
                            if let Some(&target) = tabs_for_click.get(*ix) {
                                this.switch_packages_provider(target, w, cx);
                            }
                        })),
                ),
            )
            .child(
                div().flex_1().min_w(rems(6.)).max_w(rems(18.)).child(
                    Input::new(&state.search_input)
                        .small()
                        .cleanable(true)
                        .prefix(
                            Icon::new(Glyph::Search)
                                .small()
                                .text_color(t.muted_foreground),
                        ),
                ),
            );
        let outdated_count = active.outdated_count_for_current_env();
        let scope = h_flex()
            .h(rems(2.25))
            .flex_none()
            .gap_2()
            .child(self.render_env_context_bar(narrow, cx))
            .child(
                div().flex_none().child(
                    TabBar::new("packages-filter-tabs")
                        .segmented()
                        .small()
                        .selected_index(if active.outdated_only { 1 } else { 0 })
                        .child(copy::pkg_filter_all(en))
                        .child(copy::pkg_filter_outdated(outdated_count, en))
                        .on_click(cx.listener(|this, ix: &usize, _, cx| {
                            let want_outdated = *ix == 1;
                            if this.packages.active().outdated_only != want_outdated {
                                this.packages.active_mut().outdated_only = want_outdated;
                                this.packages.rebuild_visible_table(this.prefs.english, cx);
                                cx.notify();
                            }
                        })),
                ),
            );
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(header)
            .child(navigation)
            .child(scope)
            .child(self.render_npm_provider_workspace(cx))
    }

    fn render_package_actions(&self, narrow: bool, cx: &Context<Self>) -> AnyElement {
        let en = self.prefs.english;
        let state = &self.packages;
        let active = state.active();

        let has_writable_env = active.installations.iter().any(|i| i.npm_bin.is_some());
        let busy_any = active.querying || active.mutating;
        if active.selecting {
            // 仅在打开确认框时构造命令预览，拖动时只统计当前可见的目标。
            let rows = &state.table_state.read(cx).delegate().rows;
            let count = rows
                .iter()
                .filter(|r| {
                    active.checked_row_ids.contains(&r.id) && package_executable(r).is_some()
                })
                .count();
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
                        .accessibility_label(copy::pkg_upgrade_btn(en))
                        .when(narrow, |b| b.tooltip(copy::pkg_upgrade_btn(en)))
                        .when(!narrow, |b| b.label(copy::pkg_upgrade_btn(en)))
                        .disabled(count == 0 || !self.ready || active.mutating)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_batch_mutation_dialog(
                                PackageMutationKind::Upgrade,
                                this.packages
                                    .active()
                                    .visible_checked_items(this.prefs.english),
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
                        .accessibility_label(copy::pkg_uninstall_btn(en))
                        .when(narrow, |b| b.tooltip(copy::pkg_uninstall_btn(en)))
                        .when(!narrow, |b| b.label(copy::pkg_uninstall_btn(en)))
                        .disabled(count == 0 || !self.ready || active.mutating)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_batch_mutation_dialog(
                                PackageMutationKind::Uninstall,
                                this.packages
                                    .active()
                                    .visible_checked_items(this.prefs.english),
                                w,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("packages-clear-selection-btn")
                        .ghost()
                        .small()
                        .icon(Icon::new(Glyph::X).small())
                        .accessibility_label(copy::pkg_clear_selection(en))
                        .tooltip(copy::pkg_clear_selection(en))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.packages.drag = None;
                            let slot = this.packages.active_mut();
                            slot.selecting = false;
                            slot.checked_row_ids.clear();
                            this.sync_package_checks(cx);
                        })),
                )
                .into_any_element()
        } else {
            let refresh_btn = {
                let btn = Button::new("packages-refresh-btn")
                    .ghost()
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
                        .accessibility_label(copy::pkg_check_updates_btn(en))
                        .when(narrow, |b| b.tooltip(copy::pkg_check_updates_btn(en)))
                        .when(!narrow, |b| b.label(copy::pkg_check_updates_btn(en)))
                        .disabled(
                            !self.ready
                                || !has_writable_env
                                || active.checking_outdated
                                || active.mutating,
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.check_packages_outdated(w, cx);
                        })),
                )
                .child(refresh_btn)
                .child(
                    Button::new("packages-select-btn")
                        .ghost()
                        .small()
                        .icon(Icon::new(Glyph::ListChecks).small())
                        .label(copy::pkg_select(en))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.packages.active_mut().selecting = true;
                            this.sync_package_checks(cx);
                        })),
                )
                .into_any_element()
        }
    }

    fn render_npm_provider_workspace(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;
        let active = state.active();

        let mut root = v_flex().flex_1().min_h_0().gap_3();
        // 仅真实故障与警告展示紧凑单行横幅，日常扫描/操作状态统一收进顶栏扫光，避免挤压表格。
        if state.host_disconnected {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                copy::packages_host_disconnected(en),
            )));
        }

        if let Some(ref store_err) = active.storage_error {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                format!("{}：{store_err}", copy::snapshot_storage_error_prefix(en)),
            )));
        }

        if let Some(ref error) = active.mutation_error {
            root = root.child(div().flex_none().child(kit::StatusBanner::new(
                kit::Tone::Danger,
                Glyph::TriangleAlert,
                error.clone(),
            )));
        }
        if let Some(ref query_err) = active.query_error {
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
                if !active.warnings.is_empty() {
                    let msg = if active.warnings.iter().any(|w| w == "runtime_unavailable") {
                        copy::runtime_unavailable_warning(en)
                    } else if active.warnings.iter().any(|w| w == "orphan_npm_prefix") {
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

    fn render_env_selector(
        &self,
        active_inst: Option<&NpmInstallation>,
        total_pkgs: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;
        let active = state.active();
        let selected_id = active.selected_installation_id.as_deref();

        let trigger_label = match active_inst {
            Some(inst) => format!("{} ({})", inst.label, inst.package_count),
            None => format!("{} ({total_pkgs})", copy::pkg_env_all(en)),
        };
        let menu_installations = active.installations.clone();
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
                    .child(div().max_w(rems(8.)).truncate().child(trigger_label))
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
                                this.packages.active_mut().selected_installation_id = None;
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
                    let badge = env_badge_label(inst, en);
                    let view_item = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(format!(
                            "{} · {} ({})",
                            inst.label, badge, inst.package_count
                        ))
                        .checked(is_selected)
                        .on_click(move |_, _, cx| {
                            let _ = view_item.update(cx, |this, cx| {
                                this.packages.active_mut().selected_installation_id =
                                    Some(id_clone.clone());
                                this.packages.rebuild_visible_table(this.prefs.english, cx);
                                cx.notify();
                            });
                        }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn render_paths_popover(
        &self,
        active_inst: Option<&NpmInstallation>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let en = self.prefs.english;
        let provider = self.packages.active_provider;
        let active = self.packages.active();
        let popover_envs: Vec<NpmInstallation> = match active_inst {
            Some(inst) => vec![inst.clone()],
            None => active.installations.clone(),
        };
        let view_for_popover = cx.weak_entity();
        let view_for_add_dir = cx.weak_entity();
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
            let view_add = view_for_add_dir.clone();
            v_flex()
                // 给常见 WindowsApps 路径的文件名和复制按钮留出空间。
                .w(rems(34.))
                .max_h(rems(22.))
                .overflow_y_scrollbar()
                .p_3()
                .gap_3()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.foreground)
                                .child(copy::pkg_paths_popover_title_for(
                                    provider.display_name(),
                                    en,
                                )),
                        )
                        .child(
                            Button::new("popover-add-custom-dir")
                                .ghost()
                                .xsmall()
                                .flex_none()
                                .icon(Icon::new(Glyph::FolderPlus).xsmall())
                                .label(copy::plugin_browse_dir_btn(en))
                                .on_click(move |_, w, cx| {
                                    let _ = view_add.update(cx, |this, cx| {
                                        this.browse_and_add_plugin_dir(
                                            provider.plugin_id().to_owned(),
                                            w,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
                .children(popover_envs.iter().map(|inst| {
                    render_popover_env_card(provider, inst, en, view_for_popover.clone(), cx)
                }))
        })
    }

    /// 第 2 行（固定单行高度）：环境切换胶囊/下拉 + 单行截断路径概览 + 路径详情浮层 + 打开目录。
    fn render_env_context_bar(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let provider = self.packages.active_provider;
        let active = self.packages.active();

        let bar = h_flex().flex_1().min_w_0().gap_2();
        if active.installations.is_empty() {
            let pid_browse = provider.plugin_id().to_owned();
            let pid_settings = provider.plugin_id().to_owned();
            return bar
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(t.muted_foreground)
                        .truncate()
                        .child(copy::pkg_no_installations_for(provider.display_name(), en)),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Button::new("pkg-env-pick-dir")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(Glyph::FolderPlus).xsmall())
                                .accessibility_label(copy::plugin_browse_dir_btn(en))
                                .when(narrow, |b| b.tooltip(copy::plugin_browse_dir_btn(en)))
                                .when(!narrow, |b| b.label(copy::plugin_browse_dir_btn(en)))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.browse_and_add_plugin_dir(pid_browse.clone(), w, cx);
                                })),
                        )
                        .child(
                            Button::new("pkg-env-plugin-settings")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(Glyph::Settings).xsmall())
                                .accessibility_label(copy::pkg_plugin_settings_btn(en))
                                .when(narrow, |b| b.tooltip(copy::pkg_plugin_settings_btn(en)))
                                .when(!narrow, |b| b.label(copy::pkg_plugin_settings_btn(en)))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.open_plugin_settings(pid_settings.clone(), w, cx);
                                })),
                        ),
                );
        }

        let selected_id = active.selected_installation_id.as_deref();
        let active_inst =
            selected_id.and_then(|id| active.installations.iter().find(|i| i.id == id));
        bar.child(self.render_env_selector(active_inst, active.total_packages(), cx))
            .child(self.render_paths_popover(active_inst, cx))
            .when_some(active_inst, |row, inst| {
                let dir_to_open = inst.global_node_modules.clone();
                row.child(
                    Button::new("pkg-env-open-dir")
                        .ghost()
                        .xsmall()
                        .flex_none()
                        .icon(Icon::new(Glyph::FolderOpen).xsmall())
                        .accessibility_label(copy::pkg_open_dir_btn(en))
                        .when(narrow, |b| b.tooltip(copy::pkg_open_dir_btn(en)))
                        .when(!narrow, |b| b.label(copy::pkg_open_dir_btn(en)))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_package_location(dir_to_open.clone(), w, cx);
                        })),
                )
            })
    }

    fn render_schema_table(&self, cx: &Context<Self>) -> Div {
        kit::surface_card(cx).flex_1().min_h_0().child(
            div()
                .flex_1()
                .min_h_0()
                .capture_any_mouse_down(cx.listener(|this, _, _, _| this.packages.drag = None))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.packages.drag = None),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.packages.drag = None),
                )
                .child(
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

fn env_badge_label(inst: &NpmInstallation, english: bool) -> &'static str {
    if inst.provider != nexora_core::PACKAGE_PROVIDER_NPM || inst.source == "custom" {
        if inst.active {
            copy::pkg_env_active_badge(english)
        } else {
            copy::pkg_env_secondary_badge(english)
        }
    } else if inst.node_version.is_none() {
        copy::pkg_env_orphan_badge(english)
    } else if inst.active {
        copy::pkg_env_active_badge(english)
    } else {
        copy::pkg_env_secondary_badge(english)
    }
}

fn render_popover_env_card(
    provider: PackageProviderId,
    inst: &NpmInstallation,
    en: bool,
    view_open: WeakEntity<Workstation>,
    cx: &App,
) -> Div {
    let t = cx.theme();
    let badge = env_badge_label(inst, en);
    let dir = inst.global_node_modules.clone();
    let npm_copy = inst.npm_bin.clone();
    let npm_text = npm_copy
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
                                SharedString::from(format!("popover-env-badge-{}", inst.id)),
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
                    Button::new(SharedString::from(format!("popover-open-dir-{}", inst.id)))
                        .ghost()
                        .xsmall()
                        .flex_none()
                        .icon(Icon::new(Glyph::FolderOpen).xsmall())
                        .label(copy::pkg_open_dir_btn(en))
                        .on_click(move |_, w, cx| {
                            let _ = view_open.update(cx, |this, cx| {
                                this.open_package_location(dir.clone(), w, cx);
                            });
                        }),
                ),
        )
        .child(popover_path_row(
            SharedString::from(format!("popover-copy-npm-{}", inst.id)),
            copy::pkg_bin_path_label(provider.display_name(), en),
            npm_text,
            npm_copy,
            en,
            cx,
        ))
        .when_some(node_text, |col, node_bin| {
            col.child(popover_path_row(
                SharedString::from(format!("popover-copy-node-{}", inst.id)),
                copy::pkg_node_path_label(en),
                node_bin.clone(),
                Some(node_bin),
                en,
                cx,
            ))
        })
        .child(popover_path_row(
            SharedString::from(format!("popover-copy-prefix-{}", inst.id)),
            copy::pkg_prefix_path_label(en),
            prefix_text.clone(),
            Some(prefix_text),
            en,
            cx,
        ))
}

fn popover_path_row(
    id: SharedString,
    label: impl Into<SharedString>,
    display: String,
    copy_value: Option<String>,
    en: bool,
    cx: &App,
) -> Div {
    let t = cx.theme();
    v_flex()
        .gap_0p5()
        .child(
            div()
                .text_xs()
                .text_color(t.muted_foreground)
                .child(label.into()),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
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
                }),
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
        assert_eq!(delegate.actions_col_ix(), 2);
        assert_eq!(delegate.data_column(0).unwrap().key, "version");
        delegate.selecting = true;
        assert!(delegate.data_column(0).is_none());
        assert_eq!(delegate.data_column(1).unwrap().key, "version");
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
    fn drag_selects_visible_range_in_both_directions_and_preserves_prior_checks() {
        let rows: Vec<_> = ["a", "c", "d", "e"]
            .into_iter()
            .map(|id| TableRow {
                id: id.into(),
                cells: Default::default(),
            })
            .collect();
        let mut drag = PackageDrag {
            anchor: 1,
            tip: None,
            before: HashSet::from(["hidden".into()]),
            checkbox: false,
        };
        assert!(drag.extend(1, &rows).is_none());
        assert_eq!(
            drag.extend(3, &rows).unwrap(),
            HashSet::from(["hidden".into(), "c".into(), "d".into(), "e".into()])
        );
        assert_eq!(
            drag.extend(0, &rows).unwrap(),
            HashSet::from(["hidden".into(), "a".into(), "c".into()])
        );
        assert_eq!(
            drag.extend(1, &rows).unwrap(),
            HashSet::from(["hidden".into(), "c".into()])
        );
        assert!(drag.extend(4, &rows).is_none());
    }

    #[::core::prelude::v1::test]
    fn progress_requires_current_unfinished_mutation() {
        let mut slot = ProviderPackagesData::empty_live();
        let old = slot.next_mutation_generation();
        slot.mutating = true;
        assert!(slot.accepts_mutation(old));
        let new = slot.next_mutation_generation();
        assert!(!slot.accepts_mutation(old));
        assert!(slot.accepts_mutation(new));
        slot.mutating = false;
        assert!(!slot.accepts_mutation(new));
    }

    #[::core::prelude::v1::test]
    fn batch_actions_follow_visible_selection_without_forgetting_hidden_rows() {
        let rows = ["eslint", "tsx"]
            .into_iter()
            .map(|name| TableRow {
                id: name.into(),
                cells: json!({"name":name, "npm_bin":"npm", "version":"1"})
                    .as_object()
                    .unwrap()
                    .clone(),
            })
            .collect();
        let mut data = ProviderPackagesData::new(rows, vec![]);
        data.checked_row_ids.extend(["eslint".into(), "tsx".into()]);
        data.search_query = "tsx".into();
        let visible = data.visible_checked_items(false);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name, "tsx");
        data.search_query = "missing".into();
        assert!(data.visible_checked_items(false).is_empty());
        data.search_query.clear();
        assert_eq!(data.visible_checked_items(false).len(), 2);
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
