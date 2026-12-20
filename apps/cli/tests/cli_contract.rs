use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nexora-cli-step5-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("创建临时测试目录失败");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("创建父目录失败");
    }
    fs::write(path, content).expect("写入测试文件失败");
}

fn create_synthetic_node(root: &Path, version: &str, packages: &[(&str, &str)]) {
    fs::create_dir_all(root).expect("创建 Node 目录失败");
    #[cfg(windows)]
    {
        write_file(&root.join("node.exe"), "synthetic");
        write_file(&root.join("npm.cmd"), "synthetic");
    }
    #[cfg(not(windows))]
    {
        write_file(&root.join("node"), "synthetic");
        write_file(&root.join("npm"), "synthetic");
    }
    write_file(&root.join(".nexora-node-version"), &format!("v{version}\n"));
    let nm = root.join("node_modules");
    fs::create_dir_all(&nm).expect("创建 node_modules 失败");
    for (name, pkg_ver) in packages {
        write_file(
            &nm.join(name).join("package.json"),
            &json!({ "name": name, "version": pkg_ver }).to_string(),
        );
    }
}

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

#[test]
fn cli_live_mode_queries_dual_node_fixtures_and_degrades_without_runtime() {
    let tmp = TempDir::new("live");
    let node20 = tmp.path().join("node-v20");
    let node22 = tmp.path().join("node-v22");
    create_synthetic_node(&node20, "20.19.0", &[("@biomejs/biome", "1.9.4")]);
    create_synthetic_node(&node22, "22.14.0", &[("typescript", "5.9.0")]);

    let node20_s = node20.to_str().expect("utf8 路径");
    let node22_s = node22.to_str().expect("utf8 路径");

    let plugins_out = Command::new(cli_bin())
        .args(["plugins", "--live"])
        .output()
        .unwrap();
    assert!(plugins_out.status.success());
    let plugins: Value = serde_json::from_slice(&plugins_out.stdout).unwrap();
    let plugin_list = plugins.as_array().unwrap();
    assert_eq!(plugin_list.len(), 8);
    assert!(
        plugin_list
            .iter()
            .any(|p| p["plugin_id"] == "nexora.provider-pnpm")
    );
    assert!(
        plugin_list
            .iter()
            .any(|p| p["plugin_id"] == "nexora.provider-cargo")
    );
    assert!(
        plugin_list
            .iter()
            .any(|p| p["plugin_id"] == "nexora.provider-vcpkg")
    );
    assert!(
        plugin_list
            .iter()
            .any(|p| p["plugin_id"] == "nexora.provider-winget")
    );

    let live_out = Command::new(cli_bin())
        .args([
            "invoke",
            "packages.list",
            "--live",
            "--path-dir",
            node20_s,
            "--path-dir",
            node22_s,
        ])
        .output()
        .unwrap();
    assert!(
        live_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&live_out.stderr)
    );
    let live: Value = serde_json::from_slice(&live_out.stdout).unwrap();
    assert_eq!(live["warnings"].as_array().unwrap().len(), 0);
    let rows = live["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "@biomejs/biome");
    assert_eq!(rows[0]["runtime_id"], "node:20.19.0:node-v20");
    assert_eq!(rows[0]["active"], true);
    assert_eq!(rows[1]["name"], "typescript");
    assert_eq!(rows[1]["runtime_id"], "node:22.14.0:node-v22");
    assert_eq!(rows[1]["active"], false);

    let degraded_out = Command::new(cli_bin())
        .args([
            "invoke",
            "packages.list",
            "--live",
            "--no-runtime",
            "--path-dir",
            node20_s,
            "--path-dir",
            node22_s,
        ])
        .output()
        .unwrap();
    assert!(degraded_out.status.success());
    let degraded: Value = serde_json::from_slice(&degraded_out.stdout).unwrap();
    let warnings = degraded["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w == "runtime_unavailable"));
    for row in degraded["rows"].as_array().unwrap() {
        assert!(row["runtime"].is_null());
        assert!(row["runtime_id"].is_null());
        assert_eq!(row["attribution"], "unknown");
    }
}
