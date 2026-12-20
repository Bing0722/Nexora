//! Nexora 声明式 UI Schema 1.0 纯数据模型、限额校验与表格数据格式化。
//!
//! 本 crate 不依赖 GPUI、文件 IO 或任何操作系统接口，供宿主校验、插件 SDK 与桌面视图复用。

mod data;
mod schema;

pub use data::{
    TableDataPage, TableRow, default_packages_sample_data_json, format_cell_value, parse_table_data,
};
pub use schema::{
    ButtonNode, MAX_COLUMN_WIDTH, MAX_DEPTH, MAX_NODES, MIN_COLUMN_WIDTH, PageSchema,
    SchemaAllowlist, SchemaLimits, TableColumn, TableNode, TextNode, ToolbarNode,
    UI_SCHEMA_VERSION, UiNode, ValidationError, ValidationErrorKind, default_packages_allowlist,
    default_packages_schema_json, validate_page,
};
