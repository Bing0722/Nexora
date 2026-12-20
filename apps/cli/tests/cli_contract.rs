use serde_json::Value;
use std::process::Command;

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_nexora-cli")
}

#[test]
fn cli_lists_plugins_renders_validated_view_and_routes_services() {
    let plugins_out = Command::new(cli_bin()).arg("plugins").output().unwrap();
    assert!(plugins_out.status.success());
    let plugins: Value = serde_json::from_slice(&plugins_out.stdout).unwrap();
    assert_eq!(plugins.as_array().unwrap().len(), 1);
    assert_eq!(plugins[0]["plugin_id"], "nexora.builtin.packages");

    let view_out = Command::new(cli_bin())
        .args(["view", "packages"])
        .output()
        .unwrap();
    assert!(view_out.status.success());
    let view: Value = serde_json::from_slice(&view_out.stdout).unwrap();
    assert_eq!(view["title"], "软件包管理");

    let degraded_out = Command::new(cli_bin())
        .args(["invoke", "packages.list"])
        .output()
        .unwrap();
    assert!(degraded_out.status.success());
    let degraded: Value = serde_json::from_slice(&degraded_out.stdout).unwrap();
    assert_eq!(degraded["rows"].as_array().unwrap().len(), 2);
    assert!(degraded["rows"][0]["runtime"].is_null());
    assert_eq!(degraded["warnings"][0], "runtime_unavailable");

    let routed_out = Command::new(cli_bin())
        .args(["invoke", "packages.list", "--with-runtime-stub"])
        .output()
        .unwrap();
    assert!(routed_out.status.success());
    let routed: Value = serde_json::from_slice(&routed_out.stdout).unwrap();
    assert_eq!(routed["rows"][0]["runtime"]["version"], "22.14.0");
    assert_eq!(routed["warnings"].as_array().unwrap().len(), 0);
}
