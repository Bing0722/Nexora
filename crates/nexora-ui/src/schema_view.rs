//! 基于 `nexora-ui-schema` 与 GPUI Kit `DataTable` 的声明式动态视图。
//!
//! 职责边界：
//! - 严格校验来自便携目录 `./views/packages.json` 或内置示例的页面 Schema；
//! - 非法 Schema 仅在当前视图隔离展示字段路径与可读原因，绝不影响其他工作区页面；
//! - 数据或列刷新时按稳定领域 ID 恢复选中行，且不抢占窗口焦点。

use crate::{Workstation, copy, kit};
use gpui_kit::{
    assets::IconName as Glyph,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::Button,
        h_flex,
        table::{Column, DataTable, TableDelegate, TableEvent, TableState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use nexora_core::{Command, Job};
use nexora_ui_schema::{
    PageSchema, SchemaLimits, TableColumn, TableNode, TableRow, UiNode, ValidationError,
    ValidationErrorKind, default_packages_allowlist, default_packages_sample_data_json,
    default_packages_schema_json, format_cell_value, parse_table_data, validate_page,
};

/// 视图 Schema 的当前来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SchemaSource {
    BuiltinSample,
    ExternalFile,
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
            "name" => 220.,
            "version" => 120.,
            "source" => 120.,
            "runtime" => 180.,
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
        let (text, is_unknown) = match (self.rows.get(row_ix), self.columns.get(col_ix)) {
            (Some(row), Some(col)) => {
                format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref())
            }
            _ => (self.unknown_label.to_string(), true),
        };
        div()
            .w_full()
            .text_sm()
            .truncate()
            .text_color(if is_unknown {
                t.muted_foreground
            } else {
                t.foreground
            })
            .child(text)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        let row = self.rows.get(row_ix)?;
        let col = self.columns.get(col_ix)?;
        let (text, _) = format_cell_value(row.cells.get(&col.key), self.unknown_label.as_ref());
        Some(SharedString::from(text))
    }
}

/// 软件包声明式视图状态与虚拟化 `DataTable` 句柄。
pub(super) struct PackagesSchemaState {
    pub(super) table_state: Entity<TableState<DynamicTableDelegate>>,
    pub(super) source: SchemaSource,
    pub(super) generation: u64,
    pub(super) loading: bool,
    pub(super) manual_refresh: bool,
    pub(super) page: Result<PageSchema, ValidationError>,
    pub(super) sample_rows: Vec<TableRow>,
    pub(super) warnings: Vec<String>,
    pub(super) last_updated: Option<String>,
    pub(super) io_error: Option<String>,
    pub(super) selected_row_id: Option<String>,
    _table_sub: Subscription,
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
        let sample_rows = data.rows;
        let warnings = data.warnings;

        let delegate = DynamicTableDelegate::new(
            initial_cols,
            sample_rows.clone(),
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

        Self {
            table_state,
            source: SchemaSource::BuiltinSample,
            generation: 0,
            loading: false,
            manual_refresh: false,
            page,
            sample_rows,
            warnings,
            last_updated: None,
            io_error: None,
            selected_row_id: None,
            _table_sub: table_sub,
        }
    }

    pub(super) fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(super) fn sync_locale(&mut self, english: bool, cx: &mut Context<Workstation>) {
        let unknown = SharedString::from(copy::unknown_value(english));
        let cols = self
            .page
            .as_ref()
            .ok()
            .and_then(first_table_columns)
            .unwrap_or_default();
        let rows = self.sample_rows.clone();
        let selected = self.selected_row_id.clone();
        self.update_table(cols, rows, unknown, selected.as_deref(), cx);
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
                // 读取失败时保留上次有效快照与时间戳，仅提示当前 IO 错误。
                self.io_error = Some(io_err);
                Some(false)
            }
            Ok(Some(text)) => {
                self.io_error = None;
                self.source = SchemaSource::ExternalFile;
                self.last_updated = Some(at);
                let parsed_value: Result<serde_json::Value, _> = serde_json::from_str(&text);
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
                        let cols = first_table_columns(&schema).unwrap_or_default();
                        let rows = self.sample_rows.clone();
                        let selected = self.selected_row_id.clone();
                        let unknown = SharedString::from(copy::unknown_value(english));
                        self.update_table(cols, rows, unknown, selected.as_deref(), cx);
                        self.page = Ok(schema);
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
                if let Ok(ref schema) = validated {
                    let cols = first_table_columns(schema).unwrap_or_default();
                    let rows = self.sample_rows.clone();
                    let selected = self.selected_row_id.clone();
                    let unknown = SharedString::from(copy::unknown_value(english));
                    self.update_table(cols, rows, unknown, selected.as_deref(), cx);
                }
                self.page = validated;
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
        // 仅更新代理与刷新视图，不调用任何 focus 方法，确保数据刷新不抢走用户输入焦点。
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

    pub(super) fn packages_page(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let en = self.prefs.english;
        let state = &self.packages;

        let title = match &state.page {
            Ok(schema) => schema.title.clone(),
            Err(_) => copy::page_title(nexora_core::Page::Packages, en).to_owned(),
        };
        let (source_label, source_tone) = match state.source {
            SchemaSource::BuiltinSample => (copy::schema_source_builtin(en), kit::Tone::Info),
            SchemaSource::ExternalFile => (copy::schema_source_file(en), kit::Tone::Success),
        };

        let header = kit::surface_card(cx)
            .p_5()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .font_family(crate::theme::display_font_family(cx))
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.foreground)
                                    .child(title),
                            )
                            .child(
                                kit::StatusPill::new("packages-source-pill", source_label)
                                    .tone(source_tone),
                            ),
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
                div()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(copy::packages_preview_note(en)),
            );

        let mut root = v_flex().flex_1().min_h_0().gap_3().child(header);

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
                                        this.refresh_packages_schema(true, w, cx);
                                    })),
                            ),
                        );
                root.child(error_card)
            }
            Ok(schema) => {
                if !state.warnings.is_empty() {
                    let msg = if state.warnings.iter().any(|w| w == "runtime_unavailable") {
                        copy::runtime_unavailable_warning(en)
                    } else {
                        copy::schema_partial_warning(en)
                    };
                    root = root.child(kit::StatusBanner::new(
                        kit::Tone::Warning,
                        Glyph::TriangleAlert,
                        msg,
                    ));
                }

                for (ix, node) in schema.children.iter().enumerate() {
                    root = root.child(self.render_schema_node(node, ix, cx));
                }

                if let Some(ref sel_id) = state.selected_row_id
                    && let Some(row) = state.table_state.read(cx).delegate().row_by_id(sel_id)
                {
                    let (name, _) =
                        format_cell_value(row.cells.get("name"), copy::unknown_value(en));
                    let (runtime, _) =
                        format_cell_value(row.cells.get("runtime"), copy::unknown_value(en));
                    root = root.child(
                        kit::surface_card(cx).px_4().py_2p5().child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .text_xs()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.foreground)
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .font_family(t.mono_font_family.clone())
                                                .text_color(t.muted_foreground)
                                                .truncate()
                                                .child(row.id.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_color(t.muted_foreground)
                                        .child(format!("{}: {runtime}", copy::runtime_field(en))),
                                ),
                        ),
                    );
                }
                root
            }
        }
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
                        .disabled(!self.ready || self.packages.loading)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.refresh_packages_schema(true, w, cx);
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
                            .child(format!("{} · {}", table.id, table.data_source)),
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

        // 重排列与变更列后，仍按领域 ID 精确找回选中行索引。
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

        // 若目标行已移除，则返回 None。
        let removed_ix = delegate.apply_update(
            delegate.columns.clone(),
            vec![initial_rows[1].clone()],
            SharedString::from("未知"),
            Some("npm:global:typescript"),
        );
        assert_eq!(removed_ix, None);
    }
}
