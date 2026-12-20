//! 声明式 UI Schema 1.0 结构、白名单授权与安全限额校验。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fmt;

/// 当前支持的 UI Schema 版本号。
pub const UI_SCHEMA_VERSION: &str = "1.0";
/// 默认允许的最大节点嵌套深度（根 `page` 计为第 1 层）。
pub const MAX_DEPTH: usize = 16;
/// 默认允许的单页最大节点总数（含根 `page`）。
pub const MAX_NODES: usize = 500;
/// 列宽最小值（像素）。
pub const MIN_COLUMN_WIDTH: u32 = 60;
/// 列宽最大值（像素）。
pub const MAX_COLUMN_WIDTH: u32 = 800;

/// 页面校验的资源边界限制。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaLimits {
    /// 允许的最大嵌套深度（至少 1）。
    pub max_depth: usize,
    /// 允许的页面总节点数（至少 1）。
    pub max_nodes: usize,
}

impl Default for SchemaLimits {
    fn default() -> Self {
        Self {
            max_depth: MAX_DEPTH,
            max_nodes: MAX_NODES,
        }
    }
}

/// 由宿主注入的命令与数据源授权白名单。
///
/// 插件不得自行扩权；任何未在白名单登记的 `action` 或 `data_source` 都会被校验器拒绝。
#[derive(Clone, Debug, Default)]
pub struct SchemaAllowlist {
    allowed_commands: HashSet<String>,
    allowed_data_sources: HashSet<String>,
}

impl SchemaAllowlist {
    /// 创建空白名单。
    pub fn new() -> Self {
        Self::default()
    }

    /// 允许页面按钮绑定指定命令标识。
    pub fn allow_command(&mut self, command: impl Into<String>) {
        self.allowed_commands.insert(command.into());
    }

    /// 允许表格绑定指定数据源服务标识。
    pub fn allow_data_source(&mut self, source: impl Into<String>) {
        self.allowed_data_sources.insert(source.into());
    }

    /// 判断命令是否获准使用。
    pub fn is_command_allowed(&self, command: &str) -> bool {
        self.allowed_commands.contains(command)
    }

    /// 判断数据源是否获准使用。
    pub fn is_data_source_allowed(&self, source: &str) -> bool {
        self.allowed_data_sources.contains(source)
    }
}

/// 校验失败分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationErrorKind {
    InvalidType,
    MissingField,
    UnknownNodeType,
    NestedPage,
    DepthLimitExceeded,
    NodeLimitExceeded,
    DuplicateId,
    EmptyIdentifier,
    UnauthorizedCommand,
    UnauthorizedDataSource,
    EmptyColumns,
    DuplicateColumnKey,
    InvalidColumnWidth,
    InvalidRow,
}

/// 携带精确 JSON 字段路径与可读原因的校验错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    /// 出错字段路径（如 `"children[0].type"`）。
    pub path: String,
    /// 错误分类。
    pub kind: ValidationErrorKind,
    /// 面向用户与日志的简短中文说明。
    pub message: String,
}

impl ValidationError {
    /// 构造一条校验错误。
    pub fn new(
        path: impl Into<String>,
        kind: ValidationErrorKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

impl std::error::Error for ValidationError {}

/// 已通过校验的页面根节点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSchema {
    /// 页面标题。
    pub title: String,
    /// 顶层子节点列表。
    pub children: Vec<UiNode>,
}

/// 声明式 UI 节点集合（首版严格限定 `toolbar`、`button`、`table`、`text`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiNode {
    /// 工具栏容器。
    Toolbar(ToolbarNode),
    /// 动作按钮。
    Button(ButtonNode),
    /// 动态数据表格。
    Table(TableNode),
    /// 静态说明文本。
    Text(TextNode),
}

/// 工具栏节点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolbarNode {
    /// 可选页内唯一标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 子控件列表。
    pub children: Vec<UiNode>,
}

/// 动作按钮节点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonNode {
    /// 页内唯一控件标识。
    pub id: String,
    /// 显示标签。
    pub label: String,
    /// 映射的已授权命令标识。
    pub action: String,
}

/// 动态表格列定义。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableColumn {
    /// 行数据对象字段键名。
    pub key: String,
    /// 列标题。
    pub title: String,
    /// 可选列宽（像素，限定 `60..=800`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
}

/// 动态表格节点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableNode {
    /// 页内唯一标识（当页面仅有一张表时可回退为 `data_source`）。
    pub id: String,
    /// 获准的数据源服务标识。
    pub data_source: String,
    /// 列定义列表（非空，键名表内唯一）。
    pub columns: Vec<TableColumn>,
}

/// 说明文本节点。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextNode {
    /// 可选页内唯一标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 文本内容。
    pub content: String,
}

struct Validator<'a> {
    allowlist: &'a SchemaAllowlist,
    limits: SchemaLimits,
    table_count: usize,
    node_count: usize,
    seen_ids: HashSet<String>,
}

/// 校验原始 JSON 是否符合 UI Schema 1.0 契约、限额与授权白名单。
///
/// 校验失败时仅返回携带字段路径与原因的 [`ValidationError`]，调用方应只隔离当前视图。
pub fn validate_page(
    raw: &Value,
    allowlist: &SchemaAllowlist,
    limits: SchemaLimits,
) -> Result<PageSchema, ValidationError> {
    let limits = SchemaLimits {
        max_depth: limits.max_depth.max(1),
        max_nodes: limits.max_nodes.max(1),
    };
    let obj = raw.as_object().ok_or_else(|| {
        ValidationError::new(
            "",
            ValidationErrorKind::InvalidType,
            "根节点必须是 JSON 对象",
        )
    })?;

    let node_type = require_non_empty_str(obj, "type", "type")?;
    if node_type != "page" {
        return Err(ValidationError::new(
            "type",
            ValidationErrorKind::InvalidType,
            format!("根节点 type 必须为 \"page\"，实际为 \"{node_type}\""),
        ));
    }

    let title = require_non_empty_str(obj, "title", "title")?;
    let children_val = obj.get("children").ok_or_else(|| {
        ValidationError::new(
            "children",
            ValidationErrorKind::MissingField,
            "缺少 children 数组",
        )
    })?;
    let children_arr = children_val.as_array().ok_or_else(|| {
        ValidationError::new(
            "children",
            ValidationErrorKind::InvalidType,
            "children 必须是数组",
        )
    })?;

    let mut validator = Validator {
        allowlist,
        limits,
        table_count: count_tables(children_arr),
        node_count: 1,
        seen_ids: HashSet::new(),
    };
    if validator.node_count > validator.limits.max_nodes {
        return Err(ValidationError::new(
            "",
            ValidationErrorKind::NodeLimitExceeded,
            format!("节点数超过上限 {}", validator.limits.max_nodes),
        ));
    }

    let mut children = Vec::with_capacity(children_arr.len());
    for (idx, item) in children_arr.iter().enumerate() {
        let path = format!("children[{idx}]");
        children.push(validator.validate_node(item, &path, 2)?);
    }

    Ok(PageSchema { title, children })
}

impl Validator<'_> {
    fn visit_node(&mut self, path: &str, depth: usize) -> Result<(), ValidationError> {
        if depth > self.limits.max_depth {
            return Err(ValidationError::new(
                path,
                ValidationErrorKind::DepthLimitExceeded,
                format!("嵌套深度超过上限 {}", self.limits.max_depth),
            ));
        }
        self.node_count += 1;
        if self.node_count > self.limits.max_nodes {
            return Err(ValidationError::new(
                path,
                ValidationErrorKind::NodeLimitExceeded,
                format!("页面节点总数超过上限 {}", self.limits.max_nodes),
            ));
        }
        Ok(())
    }

    fn register_id(&mut self, id: &str, path: &str) -> Result<(), ValidationError> {
        if id.trim().is_empty() {
            return Err(ValidationError::new(
                path,
                ValidationErrorKind::EmptyIdentifier,
                "控件 id 不能为空",
            ));
        }
        if !self.seen_ids.insert(id.to_owned()) {
            return Err(ValidationError::new(
                path,
                ValidationErrorKind::DuplicateId,
                format!("页面内存在重复 id \"{id}\""),
            ));
        }
        Ok(())
    }

    fn validate_node(
        &mut self,
        raw: &Value,
        path: &str,
        depth: usize,
    ) -> Result<UiNode, ValidationError> {
        self.visit_node(path, depth)?;
        let obj = raw.as_object().ok_or_else(|| {
            ValidationError::new(
                path,
                ValidationErrorKind::InvalidType,
                "节点必须是 JSON 对象",
            )
        })?;
        let type_path = format!("{path}.type");
        let node_type = require_non_empty_str(obj, "type", &type_path)?;

        match node_type.as_str() {
            "page" => Err(ValidationError::new(
                type_path,
                ValidationErrorKind::NestedPage,
                "禁止在页面内部嵌套 page 节点",
            )),
            "toolbar" => {
                let id = optional_non_empty_str(obj, "id", &format!("{path}.id"))?;
                if let Some(ref raw_id) = id {
                    self.register_id(raw_id, &format!("{path}.id"))?;
                }
                let children_path = format!("{path}.children");
                let arr = obj
                    .get("children")
                    .ok_or_else(|| {
                        ValidationError::new(
                            &children_path,
                            ValidationErrorKind::MissingField,
                            "toolbar 缺少 children 数组",
                        )
                    })?
                    .as_array()
                    .ok_or_else(|| {
                        ValidationError::new(
                            &children_path,
                            ValidationErrorKind::InvalidType,
                            "toolbar.children 必须是数组",
                        )
                    })?;
                let mut children = Vec::with_capacity(arr.len());
                for (idx, child) in arr.iter().enumerate() {
                    let child_path = format!("{children_path}[{idx}]");
                    children.push(self.validate_node(child, &child_path, depth + 1)?);
                }
                Ok(UiNode::Toolbar(ToolbarNode { id, children }))
            }
            "button" => {
                let id_path = format!("{path}.id");
                let id = require_non_empty_str(obj, "id", &id_path)?;
                self.register_id(&id, &id_path)?;
                let label = require_non_empty_str(obj, "label", &format!("{path}.label"))?;
                let action_path = format!("{path}.action");
                let action = require_non_empty_str(obj, "action", &action_path)?;
                if !self.allowlist.is_command_allowed(&action) {
                    return Err(ValidationError::new(
                        action_path,
                        ValidationErrorKind::UnauthorizedCommand,
                        format!("未授权的命令 \"{action}\""),
                    ));
                }
                Ok(UiNode::Button(ButtonNode { id, label, action }))
            }
            "table" => {
                let source_path = format!("{path}.data_source");
                let data_source = require_non_empty_str(obj, "data_source", &source_path)?;
                if !self.allowlist.is_data_source_allowed(&data_source) {
                    return Err(ValidationError::new(
                        source_path,
                        ValidationErrorKind::UnauthorizedDataSource,
                        format!("未授权的数据源 \"{data_source}\""),
                    ));
                }
                let id_path = format!("{path}.id");
                let id = match obj.get("id") {
                    Some(_) => require_non_empty_str(obj, "id", &id_path)?,
                    // 规范约定：仅当页面内只有一张表时，允许省略 id 并回退为 data_source。
                    None if self.table_count == 1 => data_source.clone(),
                    None => {
                        return Err(ValidationError::new(
                            id_path,
                            ValidationErrorKind::MissingField,
                            "页面包含多张表格时每张表都必须提供唯一 id",
                        ));
                    }
                };
                self.register_id(&id, &id_path)?;

                let cols_path = format!("{path}.columns");
                let cols_arr = obj
                    .get("columns")
                    .ok_or_else(|| {
                        ValidationError::new(
                            &cols_path,
                            ValidationErrorKind::MissingField,
                            "table 缺少 columns 数组",
                        )
                    })?
                    .as_array()
                    .ok_or_else(|| {
                        ValidationError::new(
                            &cols_path,
                            ValidationErrorKind::InvalidType,
                            "table.columns 必须是数组",
                        )
                    })?;
                if cols_arr.is_empty() {
                    return Err(ValidationError::new(
                        cols_path,
                        ValidationErrorKind::EmptyColumns,
                        "表格至少需要定义一列",
                    ));
                }

                let mut seen_keys = HashSet::new();
                let mut columns = Vec::with_capacity(cols_arr.len());
                for (idx, col_val) in cols_arr.iter().enumerate() {
                    let col_path = format!("{cols_path}[{idx}]");
                    let col_obj = col_val.as_object().ok_or_else(|| {
                        ValidationError::new(
                            &col_path,
                            ValidationErrorKind::InvalidType,
                            "列定义必须是 JSON 对象",
                        )
                    })?;
                    let key_path = format!("{col_path}.key");
                    let key = require_non_empty_str(col_obj, "key", &key_path)?;
                    if !seen_keys.insert(key.clone()) {
                        return Err(ValidationError::new(
                            key_path,
                            ValidationErrorKind::DuplicateColumnKey,
                            format!("表格内存在重复列 key \"{key}\""),
                        ));
                    }
                    let title =
                        require_non_empty_str(col_obj, "title", &format!("{col_path}.title"))?;
                    let width = match col_obj.get("width") {
                        None | Some(Value::Null) => None,
                        Some(raw_w) => {
                            let w_path = format!("{col_path}.width");
                            let w = raw_w.as_u64().ok_or_else(|| {
                                ValidationError::new(
                                    &w_path,
                                    ValidationErrorKind::InvalidColumnWidth,
                                    "列宽必须为非负整数",
                                )
                            })?;
                            let Ok(w_u32) = u32::try_from(w) else {
                                return Err(ValidationError::new(
                                    w_path,
                                    ValidationErrorKind::InvalidColumnWidth,
                                    format!(
                                        "列宽必须在 {MIN_COLUMN_WIDTH}..={MAX_COLUMN_WIDTH} 像素范围内"
                                    ),
                                ));
                            };
                            if !(MIN_COLUMN_WIDTH..=MAX_COLUMN_WIDTH).contains(&w_u32) {
                                return Err(ValidationError::new(
                                    w_path,
                                    ValidationErrorKind::InvalidColumnWidth,
                                    format!(
                                        "列宽必须在 {MIN_COLUMN_WIDTH}..={MAX_COLUMN_WIDTH} 像素范围内"
                                    ),
                                ));
                            }
                            Some(w_u32)
                        }
                    };
                    columns.push(TableColumn { key, title, width });
                }

                Ok(UiNode::Table(TableNode {
                    id,
                    data_source,
                    columns,
                }))
            }
            "text" => {
                let id = optional_non_empty_str(obj, "id", &format!("{path}.id"))?;
                if let Some(ref raw_id) = id {
                    self.register_id(raw_id, &format!("{path}.id"))?;
                }
                let content = require_non_empty_str(obj, "content", &format!("{path}.content"))?;
                Ok(UiNode::Text(TextNode { id, content }))
            }
            other => Err(ValidationError::new(
                type_path,
                ValidationErrorKind::UnknownNodeType,
                format!("不支持的节点类型 \"{other}\""),
            )),
        }
    }
}

fn count_tables(nodes: &[Value]) -> usize {
    let mut total = 0;
    for node in nodes {
        let Some(obj) = node.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("table") {
            total += 1;
        }
        if let Some(children) = obj.get("children").and_then(Value::as_array) {
            total += count_tables(children);
        }
    }
    total
}

fn require_non_empty_str(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    path: &str,
) -> Result<String, ValidationError> {
    let val = obj.get(field).ok_or_else(|| {
        ValidationError::new(
            path,
            ValidationErrorKind::MissingField,
            format!("缺少 {field} 字段"),
        )
    })?;
    let s = val.as_str().ok_or_else(|| {
        ValidationError::new(
            path,
            ValidationErrorKind::InvalidType,
            format!("{field} 字段必须是字符串"),
        )
    })?;
    if s.trim().is_empty() {
        return Err(ValidationError::new(
            path,
            ValidationErrorKind::EmptyIdentifier,
            format!("{field} 字段不能为空"),
        ));
    }
    Ok(s.to_owned())
}

fn optional_non_empty_str(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    path: &str,
) -> Result<Option<String>, ValidationError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => require_non_empty_str(obj, field, path).map(Some),
    }
}

/// 返回内置软件包示例视图的默认命令与数据源授权白名单。
pub fn default_packages_allowlist() -> SchemaAllowlist {
    let mut allowlist = SchemaAllowlist::new();
    allowlist.allow_command("packages.refresh");
    allowlist.allow_data_source("packages.list");
    allowlist
}

/// 返回内置软件包示例视图的默认 Schema JSON。
pub fn default_packages_schema_json() -> Value {
    json!({
        "type": "page",
        "title": "软件包管理",
        "children": [
            {
                "type": "toolbar",
                "id": "packages-toolbar",
                "children": [
                    {
                        "type": "button",
                        "id": "refresh",
                        "label": "刷新",
                        "action": "packages.refresh"
                    }
                ]
            },
            {
                "type": "table",
                "id": "installed",
                "data_source": "packages.list",
                "columns": [
                    { "key": "name", "title": "软件名称", "width": 240 },
                    { "key": "version", "title": "当前版本", "width": 116 },
                    { "key": "latest", "title": "最新版本", "width": 136 },
                    { "key": "runtime", "title": "所属运行时", "width": 156 },
                    { "key": "install_path", "title": "安装路径", "width": 300 }
                ]
            }
        ]
    })
}
