//! 基于 `nexora-ui-schema` 与 GPUI Kit `DataTable` 的 npm 软件包管理工作区。
//!
//! 功能：
//! - 展示自动检测到的多套 Node.js / npm 路径与前缀切换（活动 PATH / 其他路径 / 独立前缀）；
//! - 实时搜索过滤、可升级版本筛选与列定义热刷新（`./views/packages.json`）；
//! - 选中包展示详情与操作栏，并通过居中确认弹窗提交安装、升级与卸载命令。

use crate::{Workstation, copy, kit};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputEvent, InputState},
        tab::TabBar,
        table::{Column, DataTable, TableDelegate, TableEvent, TableState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{
    Command, Job, NpmInstallation, PackageMutationKind, PackageOutdatedEntry, PackageQueryError,
    PackageQueryResult, PackageSnapshot, SnapshotStorageError,
};
use nexora_ui_schema::{
    PageSchema, SchemaLimits, TableColumn, TableNode, TableRow, UiNode, ValidationError,
    ValidationErrorKind, default_packages_allowlist, default_packages_sample_data_json,
    default_packages_schema_json, format_cell_value, parse_table_data, validate_page,
};
use serde_json::Value;
use std::collections::HashMap;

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

/// 驱动 GPUI Kit `DataTable` 的动态列与行代理。
pub(super) struct DynamicTableDelegate {
    columns: Vec<TableColumn>,
    rows: Vec<TableRow>,
    unknown_label: SharedString,
}

impl DynamicTableDelegate {
    pub(super) fn new(
        columns: Vec<TableColumn>,
        rows: Vec<TableRow>,
        unknown_label: SharedString,
    ) -> Self {
        Self {
            columns,
            rows,
            unknown_label,
        }
    }

    /// 原地更新列定义与行数据，并返回旧选中领域 ID 在新数据中的行索引。
    pub(super) fn apply_update(
        &mut self,
        columns: Vec<TableColumn>,
        rows: Vec<TableRow>,
        unknown_label: SharedString,
        selected_id: Option<&str>,
    ) -> Option<usize> {
        self.columns = columns;
        self.rows = rows;
        self.unknown_label = unknown_label;
        selected_id.and_then(|id| self.rows.iter().position(|row| row.id == id))
    }

    pub(super) fn row_id(&self, row_ix: usize) -> Option<&str> {
        self.rows.get(row_ix).map(|row| row.id.as_str())
    }

    pub(super) fn row_by_id(&self, id: &str) -> Option<&TableRow> {
        self.rows.iter().find(|row| row.id == id)
    }

    fn default_column_width(key: &str) -> f32 {
        match key {
            "name" => 200.,
            "version" => 110.,
            "latest" => 130.,
            "source" => 110.,
            "runtime" => 150.,
            "install_path" => 260.,
            _ => 160.,
        }
    }
}

impl TableDelegate for DynamicTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        let Some(col) = self.columns.get(col_ix) else {
            return Column::new("", "");
        };
        let width = col
            .width
            .map(|w| w as f32)
            .unwrap_or_else(|| Self::default_column_width(&col.key));
        Column::new(col.key.clone(), col.title.clone())
            .width(px(width))
            .min_width(px(60.))
            .max_width(px(800.))
            .resizable(true)
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let title = self
            .columns
            .get(col_ix)
            .map(|c| c.title.clone())
            .unwrap_or_default();
        div()
            .w_full()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().table_head_foreground)
            .truncate()
            .child(title)
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let t = cx.theme();
        let col_key = self.columns.get(col_ix).map(|c| c.key.as_str());
        let (text, is_unknown) = match (self.rows.get(row_ix), self.columns.get(col_ix)) {
            (Some(row), Some(col)) => {
                format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref())
            }
            _ => (self.unknown_label.to_string(), true),
        };
        let is_upgrade_badge = col_key == Some("latest") && text.starts_with("↑ ");
        let is_mono = matches!(col_key, Some("install_path" | "version" | "latest"));
        let color = if is_upgrade_badge {
            t.warning
        } else if is_unknown {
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
            .when(is_upgrade_badge, |d| d.font_weight(FontWeight::MEDIUM))
            .truncate()
            .text_color(color)
            .child(text)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        let row = self.rows.get(row_ix)?;
        let col = self.columns.get(col_ix)?;
        let (text, _) = format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref());
        Some(SharedString::from(text))
    }
}

/// 软件包声明式视图状态、多路径环境清单与虚拟化 `DataTable` 句柄。
pub(super) struct PackagesSchemaState {
    pub(super) table_state: Entity<TableState<DynamicTableDelegate>>,
    pub(super) search_input: Entity<InputState>,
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

        let table_sub = cx.subscribe(&table_state, |this, table, event: &TableEvent, cx| {
            if let TableEvent::SelectRow(ix) = event {
                let next_id = table.read(cx).delegate().row_id(*ix).map(str::to_owned);
                this.packages.selected_row_id = next_id;
                cx.notify();
            }
        });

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

    pub(super) fn sync_locale(&mut self, english: bool, cx: &mut Context<Workstation>) {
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

    pub(super) fn outdated_count(&self) -> usize {
        self.outdated_map.len()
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
        let selected = self.selected_row_id.clone();
        self.update_table(cols, rows, unknown, selected.as_deref(), cx);
    }

    fn build_visible_rows(&self, english: bool) -> Vec<TableRow> {
        let inst_filter = self.selected_installation_id.as_deref();
        let query = self.search_query.as_str();
        let mut out = Vec::new();
        for row in &self.data_rows {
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
            let latest_opt = self
                .outdated_map
                .get(&(inst_key.to_owned(), name.to_owned()))
                .cloned();
            if self.outdated_only && latest_opt.is_none() {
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
                None if self.outdated_checked_once => {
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

    fn update_table(
        &mut self,
        cols: Vec<TableColumn>,
        rows: Vec<TableRow>,
        unknown: SharedString,
        selected_id: Option<&str>,
        cx: &mut Context<Workstation>,
    ) {
        let restored = self.table_state.update(cx, |table, cx| {
            let next_ix = table
                .delegate_mut()
                .apply_update(cols, rows, unknown, selected_id);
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
        if let Err(err) = self
            .packages_host
            .request_install(generation, target_id, npm_bin, spec)
        {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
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
        if let Err(err) = self.packages_host.request_upgrade(
            generation,
            installation_id,
            npm_bin,
            name,
            target_version,
        ) {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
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
        if let Err(err) =
            self.packages_host
                .request_uninstall(generation, installation_id, npm_bin, name)
        {
            self.packages.mutating = false;
            self.packages.query_error = Some(err.to_string());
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
                // 写操作完成后清除对应包的旧升级提示并自动重新扫描真实状态。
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

    pub(super) fn packages_page(&self, cx: &Context<Self>) -> Div {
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

        let has_writable_env = state.installations.iter().any(|i| i.npm_bin.is_some());
        let busy_any = state.querying || state.mutating;

        let header = kit::surface_card(cx)
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_family(crate::theme::display_font_family(cx))
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.foreground)
                                    .child(title),
                            )
                            .child(
                                kit::StatusPill::new("packages-mgr-pill", "npm")
                                    .tone(kit::Tone::Info),
                            )
                            .child(
                                kit::StatusPill::new("packages-origin-pill", origin_label)
                                    .tone(origin_tone),
                            )
                            .when_some(state.last_updated.as_ref(), |row, ts| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(format!("{ts} UTC")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("packages-install-btn")
                                    .primary()
                                    .small()
                                    .icon(Icon::new(Glyph::Plus).small())
                                    .label(copy::pkg_install_btn(en))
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
                            .child(
                                Button::new("packages-refresh-btn")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(Glyph::RotateCw).small())
                                    .label(copy::pkg_refresh_btn(en))
                                    .disabled(!self.ready || state.loading || busy_any)
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.refresh_packages_all(true, w, cx);
                                    })),
                            ),
                    ),
            )
            .child(self.render_installations_strip(cx));

        let mut root = v_flex().flex_1().min_h_0().gap_3().child(header);

        if state.mutating {
            root = root.child(kit::StatusBanner::new(
                kit::Tone::Info,
                Glyph::Terminal,
                copy::pkg_mutating_busy(en),
            ));
        }

        if state.host_disconnected {
            root = root.child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                copy::packages_host_disconnected(en),
            ));
        }

        if let Some(ref store_err) = state.storage_error {
            root = root.child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                format!("{}：{store_err}", copy::snapshot_storage_error_prefix(en)),
            ));
        }

        if let Some(ref query_err) = state.query_error {
            root = root.child(kit::StatusBanner::new(
                kit::Tone::Danger,
                Glyph::TriangleAlert,
                format!("{} ({query_err})", copy::packages_query_failed(en)),
            ));
        }

        if let Some(ref io_err) = state.io_error {
            root = root.child(kit::StatusBanner::new(
                kit::Tone::Warning,
                Glyph::TriangleAlert,
                format!("{} ({io_err})", copy::schema_io_error(en)),
            ));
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
                    root = root.child(kit::StatusBanner::new(
                        kit::Tone::Warning,
                        Glyph::TriangleAlert,
                        msg,
                    ));
                }

                // 搜索框 + 全部/可升级筛选栏。
                let filter_bar = h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        div().w(rems(18.)).max_w_full().child(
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
                        TabBar::new("packages-filter-tabs")
                            .segmented()
                            .small()
                            .selected_index(if state.outdated_only { 1 } else { 0 })
                            .child(copy::pkg_filter_all(en))
                            .child(copy::pkg_filter_outdated(state.outdated_count(), en))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                let want_outdated = *ix == 1;
                                if this.packages.outdated_only != want_outdated {
                                    this.packages.outdated_only = want_outdated;
                                    this.packages.rebuild_visible_table(this.prefs.english, cx);
                                    cx.notify();
                                }
                            })),
                    );
                root = root.child(filter_bar);

                // 渲染 Schema 中的表格（忽略重复的默认刷新按钮工具栏，主操作已收口于顶部）。
                for (ix, node) in schema.children.iter().enumerate() {
                    if let UiNode::Table(table) = node {
                        root = root.child(self.render_schema_table(table, cx));
                    } else if let UiNode::Text(_) = node {
                        root = root.child(self.render_schema_node(node, ix, cx));
                    } else if let UiNode::Toolbar(tb) = node
                        && tb.children.iter().any(|c| matches!(c, UiNode::Table(_)))
                    {
                        root = root.child(self.render_schema_node(node, ix, cx));
                    }
                }

                if let Some(bar) = self.render_selected_package_bar(cx) {
                    root = root.child(bar);
                }
                root
            }
        }
    }

    fn render_installations_strip(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;

        if state.installations.is_empty() {
            return v_flex().gap_1().child(
                div()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(copy::pkg_no_installations(en)),
            );
        }

        let selected_id = state.selected_installation_id.as_deref();
        let active_inst =
            selected_id.and_then(|id| state.installations.iter().find(|i| i.id == id));

        let pills = h_flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child({
                let is_all = selected_id.is_none();
                let total_pkgs: usize = state.installations.iter().map(|i| i.package_count).sum();
                let btn = Button::new("pkg-env-all")
                    .xsmall()
                    .label(format!("{} ({total_pkgs})", copy::pkg_env_all(en)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.packages.selected_installation_id = None;
                        this.packages.rebuild_visible_table(this.prefs.english, cx);
                        cx.notify();
                    }));
                if is_all { btn.primary() } else { btn.outline() }
            })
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
            }));

        let path_summary = match active_inst {
            Some(inst) => h_flex()
                .items_center()
                .gap_3()
                .flex_wrap()
                .text_xs()
                .text_color(t.muted_foreground)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(Icon::new(Glyph::Terminal).xsmall())
                        .child(div().font_family(t.mono_font_family.clone()).child(format!(
                            "{}: {}",
                            copy::pkg_npm_path_label(en),
                            inst.npm_bin.as_deref().unwrap_or(copy::unknown_value(en))
                        ))),
                )
                .when_some(inst.node_bin.as_ref(), |row, node_bin| {
                    row.child(
                        div()
                            .font_family(t.mono_font_family.clone())
                            .child(format!("{}: {node_bin}", copy::pkg_node_path_label(en))),
                    )
                })
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(Icon::new(Glyph::FolderOpen).xsmall())
                        .child(div().font_family(t.mono_font_family.clone()).child(format!(
                            "{}: {}",
                            copy::pkg_prefix_path_label(en),
                            inst.global_node_modules
                        ))),
                ),
            None => h_flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(t.muted_foreground)
                .child(Icon::new(Glyph::Layers).xsmall())
                .child(format!(
                    "{} · {}",
                    copy::pkg_paths_detected(state.installations.len(), en),
                    copy::packages_query_note(en)
                )),
        };

        v_flex().gap_2().child(pills).child(path_summary)
    }

    fn render_selected_package_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;
        let sel_id = state.selected_row_id.as_ref()?;
        let row = state.table_state.read(cx).delegate().row_by_id(sel_id)?;

        let (name, _) = format_cell_value(row.cells.get("name"), copy::unknown_value(en));
        let (version, _) = format_cell_value(row.cells.get("version"), copy::unknown_value(en));
        let (install_path, _) =
            format_cell_value(row.cells.get("install_path"), copy::unknown_value(en));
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
        let latest_ver = state
            .outdated_map
            .get(&(installation_id.clone(), name.clone()))
            .cloned();

        let can_mutate = npm_bin.is_some() && !state.mutating;
        let upgrade_label = match latest_ver.as_deref() {
            Some(ver) => copy::pkg_upgrade_to_btn(ver, en),
            None => copy::pkg_upgrade_btn(en).to_owned(),
        };

        let npm_for_up = npm_bin.clone();
        let name_for_up = name.clone();
        let ver_for_up = version.clone();
        let latest_for_up = latest_ver.clone();
        let inst_for_up = installation_id.clone();

        let npm_for_un = npm_bin.clone();
        let name_for_un = name.clone();
        let ver_for_un = version.clone();
        let inst_for_un = installation_id.clone();

        Some(
            kit::surface_card(cx).px_4().py_3().child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .flex_wrap()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_sm()
                                            .text_color(t.foreground)
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .font_family(t.mono_font_family.clone())
                                            .text_xs()
                                            .text_color(t.muted_foreground)
                                            .child(version),
                                    )
                                    .when_some(latest_ver, |row_el, ver| {
                                        row_el.child(
                                            kit::StatusPill::new(
                                                "sel-pkg-upgrade-pill",
                                                format!("↑ {ver}"),
                                            )
                                            .tone(kit::Tone::Warning),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(t.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(t.muted_foreground)
                                    .truncate()
                                    .child(if npm_bin.is_some() {
                                        install_path
                                    } else {
                                        copy::pkg_missing_npm_bin(en).to_owned()
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("sel-pkg-upgrade-btn")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(Glyph::ArrowUp).small())
                                    .label(upgrade_label)
                                    .disabled(!can_mutate)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        if let Some(ref bin) = npm_for_up {
                                            this.open_upgrade_package_dialog(
                                                name_for_up.clone(),
                                                ver_for_up.clone(),
                                                latest_for_up.clone(),
                                                inst_for_up.clone(),
                                                bin.clone(),
                                                w,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                Button::new("sel-pkg-uninstall-btn")
                                    .danger()
                                    .small()
                                    .icon(Icon::new(Glyph::Trash).small())
                                    .label(copy::pkg_uninstall_btn(en))
                                    .disabled(!can_mutate)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        if let Some(ref bin) = npm_for_un {
                                            this.open_uninstall_package_dialog(
                                                name_for_un.clone(),
                                                ver_for_un.clone(),
                                                inst_for_un.clone(),
                                                bin.clone(),
                                                w,
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    ),
            ),
        )
    }

    fn render_schema_node(&self, node: &UiNode, index: usize, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        match node {
            UiNode::Toolbar(toolbar) => h_flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .children(
                    toolbar
                        .children
                        .iter()
                        .enumerate()
                        .map(|(child_ix, child)| {
                            self.render_schema_node(child, index * 100 + child_ix + 1, cx)
                        }),
                )
                .into_any_element(),
            UiNode::Button(button) => {
                let id = SharedString::from(format!("schema-btn-{}-{index}", button.id));
                let is_refresh = button.action == "packages.refresh";
                let mut el = Button::new(id)
                    .outline()
                    .small()
                    .label(button.label.clone());
                if is_refresh {
                    el = el
                        .icon(Icon::new(Glyph::RotateCw).small())
                        .disabled(!self.ready || self.packages.loading || self.packages.querying)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.refresh_packages_all(true, w, cx);
                        }));
                }
                el.into_any_element()
            }
            UiNode::Text(text) => div()
                .text_xs()
                .text_color(t.muted_foreground)
                .child(text.content.clone())
                .into_any_element(),
            UiNode::Table(table) => self.render_schema_table(table, cx).into_any_element(),
        }
    }

    fn render_schema_table(&self, table: &TableNode, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let col_count = table.columns.len();
        let row_count = self.packages.table_state.read(cx).delegate().rows.len();
        let source_badge = match self.packages.source {
            SchemaSource::BuiltinSample => copy::schema_source_builtin(en),
            SchemaSource::ExternalFile => copy::schema_source_file(en),
        };
        kit::surface_card(cx)
            .flex_1()
            .min_h(px(220.))
            .child(
                h_flex()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(t.border)
                    .justify_between()
                    .items_center()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(
                        div()
                            .font_family(t.mono_font_family.clone())
                            .child(format!("{source_badge} · {row_count}")),
                    )
                    .child(copy::schema_columns_count(col_count, en)),
            )
            .child(
                div().flex_1().min_h_0().child(
                    DataTable::new(&self.packages.table_state)
                        .stripe(true)
                        .bordered(true)
                        .small(),
                ),
            )
    }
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
            SharedString::from("未知"),
            Some("npm:global:typescript"),
        );
        assert_eq!(next_ix, Some(1));
        assert_eq!(delegate.columns.len(), 2);
        assert_eq!(delegate.columns[0].title, "版本");

        let removed_ix = delegate.apply_update(
            delegate.columns.clone(),
            vec![initial_rows[1].clone()],
            SharedString::from("未知"),
            Some("npm:global:typescript"),
        );
        assert_eq!(removed_ix, None);
    }
}
