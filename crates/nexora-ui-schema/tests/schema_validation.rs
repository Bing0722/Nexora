use nexora_ui_schema::{
    MAX_DEPTH, MAX_NODES, SchemaAllowlist, SchemaLimits, UiNode, ValidationErrorKind,
    default_packages_allowlist, default_packages_sample_data_json, default_packages_schema_json,
    format_cell_value, parse_table_data, validate_page,
};
use serde_json::json;

#[test]
fn validates_default_packages_and_docs_and_protocol_fixture() {
    let allowlist = default_packages_allowlist();
    let default_page = validate_page(
        &default_packages_schema_json(),
        &allowlist,
        SchemaLimits::default(),
    )
    .unwrap();
    assert_eq!(default_page.title, "软件包管理");
    assert_eq!(default_page.children.len(), 2);

    // 校验协议固定样例中的 view.render 响应（无显式 table id，单表应自动回退为 data_source）。
    let fixture = include_str!("../../nexora-protocol/tests/fixtures/open_packages_page.jsonl");
    let line6 = fixture.lines().nth(5).unwrap();
    let rpc: serde_json::Value = serde_json::from_str(line6).unwrap();
    let parsed = validate_page(&rpc["result"], &allowlist, SchemaLimits::default()).unwrap();
    match &parsed.children[0] {
        UiNode::Table(table) => {
            assert_eq!(table.id, "packages.list");
            assert_eq!(table.columns.len(), 1);
            assert_eq!(table.columns[0].key, "name");
        }
        other => panic!("expected table node, got {other:?}"),
    }
}

#[test]
fn rejects_unknown_node_nested_page_duplicate_id_and_unauthorized_targets() {
    let allowlist = default_packages_allowlist();

    let unknown = json!({
        "type": "page",
        "title": "坏页面",
        "children": [{ "type": "script", "content": "alert(1)" }]
    });
    let err = validate_page(&unknown, &allowlist, SchemaLimits::default()).unwrap_err();
    assert_eq!(err.path, "children[0].type");
    assert_eq!(err.kind, ValidationErrorKind::UnknownNodeType);

    let nested = json!({
        "type": "page",
        "title": "嵌套",
        "children": [{ "type": "page", "title": "内层", "children": [] }]
    });
    let err = validate_page(&nested, &allowlist, SchemaLimits::default()).unwrap_err();
    assert_eq!(err.kind, ValidationErrorKind::NestedPage);

    let dup_id = json!({
        "type": "page",
        "title": "重复",
        "children": [
            { "type": "button", "id": "same", "label": "刷新", "action": "packages.refresh" },
            { "type": "text", "id": "same", "content": "说明" }
        ]
    });
    let err = validate_page(&dup_id, &allowlist, SchemaLimits::default()).unwrap_err();
    assert_eq!(err.path, "children[1].id");
    assert_eq!(err.kind, ValidationErrorKind::DuplicateId);

    let bad_cmd = json!({
        "type": "page",
        "title": "越权命令",
        "children": [
            { "type": "button", "id": "run", "label": "执行", "action": "system.exec" }
        ]
    });
    let err = validate_page(&bad_cmd, &allowlist, SchemaLimits::default()).unwrap_err();
    assert_eq!(err.path, "children[0].action");
    assert_eq!(err.kind, ValidationErrorKind::UnauthorizedCommand);

    let bad_source = json!({
        "type": "page",
        "title": "越权数据源",
        "children": [{
            "type": "table",
            "id": "t1",
            "data_source": "secrets.list",
            "columns": [{ "key": "name", "title": "名称" }]
        }]
    });
    let err = validate_page(&bad_source, &allowlist, SchemaLimits::default()).unwrap_err();
    assert_eq!(err.path, "children[0].data_source");
    assert_eq!(err.kind, ValidationErrorKind::UnauthorizedDataSource);
}

#[test]
fn enforces_depth_and_node_limits() {
    let allowlist = SchemaAllowlist::new();

    // 构造深度恰好 16（允许）与 17（拒绝）。
    let make_nested = |total_depth: usize| {
        let mut node = json!({ "type": "text", "content": "leaf" });
        for _ in 2..total_depth {
            node = json!({ "type": "toolbar", "children": [node] });
        }
        json!({ "type": "page", "title": "深度测试", "children": [node] })
    };
    assert!(validate_page(&make_nested(MAX_DEPTH), &allowlist, SchemaLimits::default()).is_ok());
    let err = validate_page(
        &make_nested(MAX_DEPTH + 1),
        &allowlist,
        SchemaLimits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind, ValidationErrorKind::DepthLimitExceeded);

    // 构造节点总数恰好 500（允许）与 501（拒绝）。
    let make_wide = |total_nodes: usize| {
        let children: Vec<_> = (0..(total_nodes - 1))
            .map(|i| json!({ "type": "text", "content": format!("item-{i}") }))
            .collect();
        json!({ "type": "page", "title": "数量测试", "children": children })
    };
    assert!(validate_page(&make_wide(MAX_NODES), &allowlist, SchemaLimits::default()).is_ok());
    let err = validate_page(
        &make_wide(MAX_NODES + 1),
        &allowlist,
        SchemaLimits::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind, ValidationErrorKind::NodeLimitExceeded);
}

#[test]
fn enforces_table_id_columns_and_width_rules() {
    let allowlist = default_packages_allowlist();

    // 多张表省略 id 时必须拒绝。
    let multi_no_id = json!({
        "type": "page",
        "title": "多表",
        "children": [
            { "type": "table", "data_source": "packages.list", "columns": [{ "key": "name", "title": "名称" }] },
            { "type": "table", "data_source": "packages.list", "columns": [{ "key": "name", "title": "名称" }] }
        ]
    });
    let err = validate_page(&multi_no_id, &allowlist, SchemaLimits::default()).unwrap_err();
    assert_eq!(err.kind, ValidationErrorKind::MissingField);

    let empty_cols = json!({
        "type": "page",
        "title": "空列",
        "children": [{ "type": "table", "id": "t1", "data_source": "packages.list", "columns": [] }]
    });
    assert_eq!(
        validate_page(&empty_cols, &allowlist, SchemaLimits::default())
            .unwrap_err()
            .kind,
        ValidationErrorKind::EmptyColumns
    );

    let dup_key = json!({
        "type": "page",
        "title": "重复列",
        "children": [{
            "type": "table",
            "id": "t1",
            "data_source": "packages.list",
            "columns": [
                { "key": "name", "title": "A" },
                { "key": "name", "title": "B" }
            ]
        }]
    });
    assert_eq!(
        validate_page(&dup_key, &allowlist, SchemaLimits::default())
            .unwrap_err()
            .kind,
        ValidationErrorKind::DuplicateColumnKey
    );

    let bad_width = json!({
        "type": "page",
        "title": "坏列宽",
        "children": [{
            "type": "table",
            "id": "t1",
            "data_source": "packages.list",
            "columns": [{ "key": "name", "title": "A", "width": 20 }]
        }]
    });
    assert_eq!(
        validate_page(&bad_width, &allowlist, SchemaLimits::default())
            .unwrap_err()
            .kind,
        ValidationErrorKind::InvalidColumnWidth
    );
}

#[test]
fn parses_table_data_and_formats_missing_or_null_values_as_unknown() {
    let page = parse_table_data(&default_packages_sample_data_json()).unwrap();
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[0].id, "npm:global:typescript");
    assert_eq!(page.warnings, vec!["runtime_unavailable".to_owned()]);

    assert_eq!(format_cell_value(None, "未知"), ("未知".to_owned(), true));
    assert_eq!(
        format_cell_value(Some(&json!(null)), "未知"),
        ("未知".to_owned(), true)
    );
    assert_eq!(
        format_cell_value(Some(&json!("  ")), "未知"),
        ("未知".to_owned(), true)
    );
    assert_eq!(
        format_cell_value(Some(&json!("5.8.2")), "未知"),
        ("5.8.2".to_owned(), false)
    );

    let dup_rows = json!({
        "rows": [
            { "id": "same", "name": "a" },
            { "id": "same", "name": "b" }
        ]
    });
    assert_eq!(
        parse_table_data(&dup_rows).unwrap_err().kind,
        ValidationErrorKind::DuplicateId
    );

    let missing_id = json!({ "rows": [{ "name": "a" }] });
    assert_eq!(
        parse_table_data(&missing_id).unwrap_err().kind,
        ValidationErrorKind::InvalidRow
    );
}
