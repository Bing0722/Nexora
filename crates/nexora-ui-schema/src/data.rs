//! 表格数据源响应解析与单元格脱敏显示格式化。

use crate::schema::{ValidationError, ValidationErrorKind};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// 单条具备稳定领域标识的表格行。
#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    /// 行级稳定领域 ID（用于选择保持与增量更新）。
    pub id: String,
    /// 行字段键值映射。
    pub cells: Map<String, Value>,
}

/// 经校验的分页表格数据载荷。
#[derive(Clone, Debug, PartialEq)]
pub struct TableDataPage {
    /// 行数据列表（行 ID 页内唯一）。
    pub rows: Vec<TableRow>,
    /// 局部降级警告标识列表（如 `"runtime_unavailable"`）。
    pub warnings: Vec<String>,
    /// 下一页游标（如有）。
    pub next_cursor: Option<String>,
}

/// 解析并校验服务返回的表格数据 JSON。
///
/// 强制要求存在 `rows` 数组，且每行对象携带非空且页内唯一的字符串 `id`。
pub fn parse_table_data(raw: &Value) -> Result<TableDataPage, ValidationError> {
    let obj = raw.as_object().ok_or_else(|| {
        ValidationError::new(
            "",
            ValidationErrorKind::InvalidType,
            "表格数据必须是 JSON 对象",
        )
    })?;
    let rows_arr = obj
        .get("rows")
        .ok_or_else(|| {
            ValidationError::new("rows", ValidationErrorKind::MissingField, "缺少 rows 数组")
        })?
        .as_array()
        .ok_or_else(|| {
            ValidationError::new("rows", ValidationErrorKind::InvalidType, "rows 必须是数组")
        })?;

    let mut seen_ids = HashSet::new();
    let mut rows = Vec::with_capacity(rows_arr.len());
    for (idx, item) in rows_arr.iter().enumerate() {
        let row_path = format!("rows[{idx}]");
        let row_obj = item.as_object().ok_or_else(|| {
            ValidationError::new(
                &row_path,
                ValidationErrorKind::InvalidRow,
                "数据行必须是对象",
            )
        })?;
        let id_path = format!("{row_path}.id");
        let id = row_obj.get("id").and_then(Value::as_str).ok_or_else(|| {
            ValidationError::new(
                &id_path,
                ValidationErrorKind::InvalidRow,
                "数据行缺少字符串 id 字段",
            )
        })?;
        if id.trim().is_empty() {
            return Err(ValidationError::new(
                &id_path,
                ValidationErrorKind::EmptyIdentifier,
                "数据行 id 不能为空",
            ));
        }
        if !seen_ids.insert(id.to_owned()) {
            return Err(ValidationError::new(
                &id_path,
                ValidationErrorKind::DuplicateId,
                format!("数据行存在重复 id \"{id}\""),
            ));
        }
        rows.push(TableRow {
            id: id.to_owned(),
            cells: row_obj.clone(),
        });
    }

    let warnings = obj
        .get("warnings")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let next_cursor = obj
        .get("next_cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    Ok(TableDataPage {
        rows,
        warnings,
        next_cursor,
    })
}

/// 将单元格 JSON 值格式化为单行显示文本，并返回 `(文本, 是否未知)`。
///
/// 缺失字段、`null` 或空白字符串一律标记为未知并使用 `unknown_label` 明确显示。
pub fn format_cell_value(value: Option<&Value>, unknown_label: &str) -> (String, bool) {
    match value {
        None | Some(Value::Null) => (unknown_label.to_owned(), true),
        Some(Value::String(s)) if s.trim().is_empty() => (unknown_label.to_owned(), true),
        Some(Value::String(s)) => (s.clone(), false),
        Some(Value::Bool(b)) => (if *b { "true" } else { "false" }.to_owned(), false),
        Some(Value::Number(n)) => (n.to_string(), false),
        Some(other) => (other.to_string(), false),
    }
}

/// 返回与 `examples/package-sample-plugin` 对齐的两行固定示例包数据。
pub fn default_packages_sample_data_json() -> Value {
    json!({
        "rows": [
            {
                "id": "npm:global:typescript",
                "name": "typescript",
                "version": "5.8.2",
                "source": "npm",
                "runtime": null
            },
            {
                "id": "npm:global:pnpm",
                "name": "pnpm",
                "version": "10.6.0",
                "source": "npm",
                "runtime": null
            }
        ],
        "warnings": ["runtime_unavailable"],
        "next_cursor": null
    })
}
