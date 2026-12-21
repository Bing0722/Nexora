use nexora_core::{
    CommandContribution, PluginKind, PluginManifest, PluginRegistry, RuntimeKind,
    ServiceContribution, ViewContribution,
};
use nexora_host::{HostError, PluginHost};
use nexora_plugin_environment::{EnvironmentManagerPlugin, PLUGIN_ID as ENV_PLUGIN_ID};
use nexora_plugin_packages::{
    COMMAND_PACKAGES_REFRESH, PLUGIN_ID as PACKAGES_PLUGIN_ID, PackageManagerPlugin,
    SERVICE_PACKAGES_INSTALL, SERVICE_PACKAGES_LIST, SERVICE_PACKAGES_OUTDATED,
    SERVICE_PACKAGES_UNINSTALL, SERVICE_PACKAGES_UPGRADE, VIEW_PACKAGES,
};
use nexora_plugin_runtime::{
    PLUGIN_ID as RUNTIME_PLUGIN_ID, RuntimeManagerPlugin, SidecarVersionProbe,
};
use nexora_protocol::{ErrorCode, PROTOCOL_VERSION, UI_SCHEMA_VERSION};
use nexora_provider_cargo::{
    CargoCommandRunner, CargoProviderPlugin, PLUGIN_ID as CARGO_PLUGIN_ID,
};
use nexora_provider_npm::{NpmCommandRunner, NpmProviderPlugin, PLUGIN_ID as NPM_PLUGIN_ID};
use nexora_provider_pnpm::{PLUGIN_ID as PNPM_PLUGIN_ID, PnpmCommandRunner, PnpmProviderPlugin};
use nexora_provider_vcpkg::{
    PLUGIN_ID as VCPKG_PLUGIN_ID, VcpkgCommandRunner, VcpkgProviderPlugin,
};
use nexora_provider_winget::{
    PLUGIN_ID as WINGET_PLUGIN_ID, WingetCommandRunner, WingetProviderPlugin,
};
use nexora_runtime_builtin::BuiltinRuntime;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 退出作用域时自动删除的合成测试目录（仅删除本测试创建的唯一目录）。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("nexora-step5-{label}-{pid}-{seq}"));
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
    // 放入 .bin 干扰项，采集时必须忽略。
    write_file(&nm.join(".bin").join("tsc"), "shim");
    for (name, pkg_ver) in packages {
        let pkg_dir = nm.join(name);
        let body = json!({ "name": name, "version": pkg_ver }).to_string();
        write_file(&pkg_dir.join("package.json"), &body);
    }
}

fn create_orphan_npm_prefix(root: &Path, packages: &[(&str, &str)]) {
    fs::create_dir_all(root).expect("创建孤儿 npm 目录失败");
    #[cfg(windows)]
    write_file(&root.join("npm.cmd"), "synthetic");
    #[cfg(not(windows))]
    write_file(&root.join("npm"), "synthetic");
    let nm = root.join("node_modules");
    fs::create_dir_all(&nm).expect("创建 node_modules 失败");
    for (name, pkg_ver) in packages {
        let pkg_dir = nm.join(name);
        let body = json!({ "name": name, "version": pkg_ver }).to_string();
        write_file(&pkg_dir.join("package.json"), &body);
    }
}

fn env_manifest() -> PluginManifest {
    PluginManifest {
        id: ENV_PLUGIN_ID.to_owned(),
        name: "Environment Manager".to_owned(),
        version: "0.1.0".to_owned(),
        kind: PluginKind::Feature,
        protocol: PROTOCOL_VERSION,
        ui_schema: UI_SCHEMA_VERSION,
        runtime: RuntimeKind::Builtin,
        activation_events: vec!["onService:env.path.resolve".to_owned()],
        allowed_services: Vec::new(),
        views: Vec::new(),
        commands: Vec::new(),
        services: vec![ServiceContribution {
            id: "env.path.resolve".to_owned(),
            version: "1.0.0".to_owned(),
        }],
    }
}

fn runtime_manifest() -> PluginManifest {
    PluginManifest {
        id: RUNTIME_PLUGIN_ID.to_owned(),
        name: "Runtime Manager".to_owned(),
        version: "0.1.0".to_owned(),
        kind: PluginKind::Feature,
        protocol: PROTOCOL_VERSION,
        ui_schema: UI_SCHEMA_VERSION,
        runtime: RuntimeKind::Builtin,
        activation_events: vec!["onService:runtime.node.list".to_owned()],
        allowed_services: vec!["env.path.resolve".to_owned()],
        views: Vec::new(),
        commands: Vec::new(),
        services: vec![ServiceContribution {
            id: "runtime.node.list".to_owned(),
            version: "1.0.0".to_owned(),
        }],
    }
}

fn npm_manifest() -> PluginManifest {
    PluginManifest {
        id: NPM_PLUGIN_ID.to_owned(),
        name: "npm Provider".to_owned(),
        version: "0.1.0".to_owned(),
        kind: PluginKind::Provider,
        protocol: PROTOCOL_VERSION,
        ui_schema: UI_SCHEMA_VERSION,
        runtime: RuntimeKind::Builtin,
        activation_events: vec!["onService:provider.npm.list".to_owned()],
        allowed_services: vec![
            "runtime.node.list".to_owned(),
            "env.path.resolve".to_owned(),
        ],
        views: Vec::new(),
        commands: Vec::new(),
        services: vec![
            ServiceContribution {
                id: "provider.npm.list".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.npm.outdated".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.npm.install".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.npm.uninstall".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.npm.upgrade".to_owned(),
                version: "1.0.0".to_owned(),
            },
        ],
    }
}

fn pnpm_manifest() -> PluginManifest {
    PluginManifest {
        id: PNPM_PLUGIN_ID.to_owned(),
        name: "pnpm Provider".to_owned(),
        version: "0.1.0".to_owned(),
        kind: PluginKind::Provider,
        protocol: PROTOCOL_VERSION,
        ui_schema: UI_SCHEMA_VERSION,
        runtime: RuntimeKind::Builtin,
        activation_events: vec!["onService:provider.pnpm.list".to_owned()],
        allowed_services: vec![
            "env.path.resolve".to_owned(),
            "runtime.node.list".to_owned(),
        ],
        views: Vec::new(),
        commands: Vec::new(),
        services: vec![
            ServiceContribution {
                id: "provider.pnpm.list".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.pnpm.outdated".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.pnpm.install".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.pnpm.uninstall".to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: "provider.pnpm.upgrade".to_owned(),
                version: "1.0.0".to_owned(),
            },
        ],
    }
}

fn packages_manifest() -> PluginManifest {
    PluginManifest {
        id: PACKAGES_PLUGIN_ID.to_owned(),
        name: "Package Manager".to_owned(),
        version: "0.1.0".to_owned(),
        kind: PluginKind::Feature,
        protocol: PROTOCOL_VERSION,
        ui_schema: UI_SCHEMA_VERSION,
        runtime: RuntimeKind::Builtin,
        activation_events: vec![
            format!("onView:{VIEW_PACKAGES}"),
            format!("onService:{SERVICE_PACKAGES_LIST}"),
        ],
        allowed_services: vec![
            "provider.npm.list".to_owned(),
            "provider.npm.outdated".to_owned(),
            "provider.npm.install".to_owned(),
            "provider.npm.uninstall".to_owned(),
            "provider.npm.upgrade".to_owned(),
            "provider.pnpm.list".to_owned(),
            "provider.pnpm.outdated".to_owned(),
            "provider.pnpm.install".to_owned(),
            "provider.pnpm.uninstall".to_owned(),
            "provider.pnpm.upgrade".to_owned(),
            "provider.cargo.list".to_owned(),
            "provider.cargo.outdated".to_owned(),
            "provider.cargo.install".to_owned(),
            "provider.cargo.uninstall".to_owned(),
            "provider.cargo.upgrade".to_owned(),
            "provider.vcpkg.list".to_owned(),
            "provider.vcpkg.outdated".to_owned(),
            "provider.vcpkg.install".to_owned(),
            "provider.vcpkg.uninstall".to_owned(),
            "provider.vcpkg.upgrade".to_owned(),
            "provider.winget.list".to_owned(),
            "provider.winget.outdated".to_owned(),
            "provider.winget.install".to_owned(),
            "provider.winget.uninstall".to_owned(),
            "provider.winget.upgrade".to_owned(),
        ],
        views: vec![ViewContribution {
            id: VIEW_PACKAGES.to_owned(),
            title: "软件包管理".to_owned(),
        }],
        commands: vec![CommandContribution {
            id: COMMAND_PACKAGES_REFRESH.to_owned(),
            title: "刷新软件包".to_owned(),
        }],
        services: vec![
            ServiceContribution {
                id: SERVICE_PACKAGES_LIST.to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: SERVICE_PACKAGES_OUTDATED.to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: SERVICE_PACKAGES_INSTALL.to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: SERVICE_PACKAGES_UNINSTALL.to_owned(),
                version: "1.0.0".to_owned(),
            },
            ServiceContribution {
                id: SERVICE_PACKAGES_UPGRADE.to_owned(),
                version: "1.0.0".to_owned(),
            },
        ],
    }
}

fn build_host_with_runners(
    path_dirs: Option<Vec<PathBuf>>,
    with_runtime: bool,
    npm_runner: Option<Arc<dyn NpmCommandRunner>>,
    pnpm_runner: Option<Arc<dyn PnpmCommandRunner>>,
) -> PluginHost {
    let mut registry = PluginRegistry::new();
    let builtin = BuiltinRuntime::new();

    registry.register(packages_manifest()).expect("注册包插件");
    builtin.register_handler(PACKAGES_PLUGIN_ID, Arc::new(PackageManagerPlugin));

    registry.register(npm_manifest()).expect("注册 npm 插件");
    let npm = match npm_runner {
        Some(r) => NpmProviderPlugin::with_runner(r),
        None => NpmProviderPlugin::default(),
    };
    builtin.register_handler(NPM_PLUGIN_ID, Arc::new(npm));

    if let Some(r) = pnpm_runner {
        registry.register(pnpm_manifest()).expect("注册 pnpm 插件");
        builtin.register_handler(PNPM_PLUGIN_ID, Arc::new(PnpmProviderPlugin::with_runner(r)));
    }

    if let Some(dirs) = path_dirs {
        registry.register(env_manifest()).expect("注册环境插件");
        builtin.register_handler(
            ENV_PLUGIN_ID,
            Arc::new(EnvironmentManagerPlugin::with_path_entries(dirs)),
        );
    }

    if with_runtime {
        registry
            .register(runtime_manifest())
            .expect("注册运行时插件");
        builtin.register_handler(
            RUNTIME_PLUGIN_ID,
            Arc::new(RuntimeManagerPlugin::with_probe(Arc::new(
                SidecarVersionProbe,
            ))),
        );
    }

    PluginHost::new(registry, Some(Arc::new(builtin)), None)
}

fn build_host_with_runner(
    path_dirs: Option<Vec<PathBuf>>,
    with_runtime: bool,
    runner: Option<Arc<dyn NpmCommandRunner>>,
) -> PluginHost {
    build_host_with_runners(path_dirs, with_runtime, runner, None)
}

fn build_host(path_dirs: Option<Vec<PathBuf>>, with_runtime: bool) -> PluginHost {
    build_host_with_runner(path_dirs, with_runtime, None)
}

#[derive(Default)]
struct RecordingRunner {
    calls: Mutex<Vec<Vec<String>>>,
}

impl NpmCommandRunner for RecordingRunner {
    fn global_root(&self, _npm_bin: &Path, _node_dir: Option<&Path>) -> Option<PathBuf> {
        None
    }

    fn outdated_json(
        &self,
        _npm_bin: &Path,
        _node_dir: Option<&Path>,
        _timeout: Duration,
    ) -> Result<Value, String> {
        Ok(json!({
            "typescript": {
                "current": "5.8.2",
                "wanted": "5.8.3",
                "latest": "5.9.0"
            }
        }))
    }

    fn run_mutation(
        &self,
        _npm_bin: &Path,
        _node_dir: Option<&Path>,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        // 模拟慢下载，跨过原先 SDK 和宿主的双重 10 秒限制，不启动真实包管理器。
        if args.last().is_some_and(|spec| spec == "typescript@5.9.0") {
            std::thread::sleep(Duration::from_millis(10_200));
        }
        self.calls.lock().expect("lock").push(args.to_vec());
        Ok("ok".to_owned())
    }
}

#[tokio::test]
async fn dual_nodejs_traces_exact_package_ownership_and_path_priority() {
    let tmp = TempDir::new("dual");
    let node20 = tmp.path().join("node-v20");
    let node22 = tmp.path().join("node-v22");
    create_synthetic_node(
        &node20,
        "20.19.0",
        &[("typescript", "5.8.2"), ("@biomejs/biome", "1.9.4")],
    );
    create_synthetic_node(
        &node22,
        "22.14.0",
        &[("typescript", "5.9.0"), ("pnpm", "10.6.0")],
    );

    let host = build_host(Some(vec![node20, node22]), true);
    let out = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("查询双 Node.js 应成功");

    assert_eq!(out["warnings"].as_array().expect("warnings 数组").len(), 0);
    let rows = out["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 4, "应恰好返回 4 个包并忽略 .bin");

    // 按 (path_index, name, version) 排序后顺序确定。
    assert_eq!(rows[0]["name"], "@biomejs/biome");
    assert_eq!(rows[0]["version"], "1.9.4");
    assert_eq!(rows[0]["runtime_id"], "node:20.19.0:node-v20");
    assert_eq!(rows[0]["runtime"], "node@20.19.0");
    assert_eq!(rows[0]["attribution"], "matched");
    assert_eq!(rows[0]["path_index"], 0);
    assert_eq!(rows[0]["active"], true);

    assert_eq!(rows[1]["name"], "typescript");
    assert_eq!(rows[1]["version"], "5.8.2");
    assert_eq!(rows[1]["runtime_id"], "node:20.19.0:node-v20");
    assert_eq!(rows[1]["path_index"], 0);
    assert_eq!(rows[1]["active"], true);

    assert_eq!(rows[2]["name"], "pnpm");
    assert_eq!(rows[2]["version"], "10.6.0");
    assert_eq!(rows[2]["runtime_id"], "node:22.14.0:node-v22");
    assert_eq!(rows[2]["path_index"], 1);
    assert_eq!(rows[2]["active"], false);

    assert_eq!(rows[3]["name"], "typescript");
    assert_eq!(rows[3]["version"], "5.9.0");
    assert_eq!(rows[3]["runtime_id"], "node:22.14.0:node-v22");
    assert_eq!(rows[3]["runtime"], "node@22.14.0");
    assert_eq!(rows[3]["path_index"], 1);
    assert_eq!(rows[3]["active"], false);

    let unique_ids: HashSet<&str> = rows
        .iter()
        .map(|r| r["id"].as_str().expect("id 字符串"))
        .collect();
    assert_eq!(unique_ids.len(), 4, "重复包名在不同运行时下必须具有唯一 ID");

    // 确认所有插件均通过按需激活只启动了一次。
    for snap in host.plugin_snapshots() {
        assert_eq!(
            snap.activation_count, 1,
            "插件 {} 应仅激活一次",
            snap.plugin_id
        );
    }

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn missing_runtime_service_never_misattributes_packages() {
    let tmp = TempDir::new("no-runtime");
    let node20 = tmp.path().join("node-v20");
    let node22 = tmp.path().join("node-v22");
    create_synthetic_node(&node20, "20.19.0", &[("typescript", "5.8.2")]);
    create_synthetic_node(&node22, "22.14.0", &[("pnpm", "10.6.0")]);

    let host = build_host(Some(vec![node20, node22]), false);
    let out = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("缺少 runtime 服务时应降级返回");

    let warnings: Vec<&str> = out["warnings"]
        .as_array()
        .expect("warnings 数组")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        warnings.contains(&"runtime_unavailable"),
        "应包含 runtime_unavailable 警告：{warnings:?}"
    );

    let rows = out["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert!(row["runtime"].is_null(), "禁止虚构 runtime 归属");
        assert!(row["runtime_id"].is_null(), "禁止虚构 runtime_id 归属");
        assert_eq!(row["attribution"], "unknown");
    }

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn orphan_npm_prefix_without_matching_node_marks_runtime_unknown() {
    let tmp = TempDir::new("orphan");
    let node20 = tmp.path().join("node-v20");
    let orphan = tmp.path().join("orphan-npm");
    create_synthetic_node(&node20, "20.19.0", &[("typescript", "5.8.2")]);
    create_orphan_npm_prefix(&orphan, &[("eslint", "9.20.0")]);

    let host = build_host(Some(vec![node20, orphan]), true);
    let out = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("含孤儿 npm 前缀时应成功返回并显式标记未知");

    let warnings: Vec<&str> = out["warnings"]
        .as_array()
        .expect("warnings 数组")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        warnings.contains(&"orphan_npm_prefix"),
        "应报告 orphan_npm_prefix：{warnings:?}"
    );

    let rows = out["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 2);

    let ts = rows
        .iter()
        .find(|r| r["name"] == "typescript")
        .expect("typescript 行");
    assert_eq!(ts["runtime_id"], "node:20.19.0:node-v20");
    assert_eq!(ts["attribution"], "matched");

    let eslint = rows
        .iter()
        .find(|r| r["name"] == "eslint")
        .expect("eslint 行");
    assert!(eslint["runtime"].is_null());
    assert!(eslint["runtime_id"].is_null());
    assert_eq!(eslint["attribution"], "unknown");
    assert!(
        eslint["id"]
            .as_str()
            .expect("id")
            .starts_with("npm:global:unknown:orphan-npm:")
    );

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn unreachable_providers_return_error_instead_of_fake_empty_list() {
    // 场景 A：runtime 和 environment 均缺失。
    let host_none = build_host(None, false);
    let err_none = host_none
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect_err("所有上游不可用时禁止返回空成功");
    assert!(
        matches!(err_none, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::ServiceUnavailable),
        "预期 -32001，实际：{err_none:?}"
    );
    host_none.shutdown_all(Duration::from_secs(2)).await;

    // 场景 B：仅注册 runtime，缺少 environment，两者最终都无法访问数据源。
    let host_no_env = build_host(None, true);
    let err_no_env = host_no_env
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect_err("env 缺失导致 runtime 退化为空时禁止返回伪空成功");
    assert!(
        matches!(err_no_env, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::ServiceUnavailable),
        "预期 -32001，实际：{err_no_env:?}"
    );
    host_no_env.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn environment_service_rejects_path_traversal_and_never_exposes_other_env_vars() {
    let tmp = TempDir::new("env-sec");
    let node20 = tmp.path().join("node-v20");
    create_synthetic_node(&node20, "20.19.0", &[]);

    let host = build_host(Some(vec![node20]), false);

    for bad_input in [
        json!({ "names": ["../node"] }),
        json!({ "names": [r"C:\Windows\System32\cmd.exe"] }),
        json!({ "names": [] }),
    ] {
        let err = host
            .invoke_service(
                "env.path.resolve",
                "^1.0",
                bad_input,
                Duration::from_secs(5),
            )
            .await
            .expect_err("非法 names 必须被拒绝");
        assert!(
            matches!(err, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::InvalidParams),
            "预期 -32602，实际：{err:?}"
        );
    }

    let ok = host
        .invoke_service(
            "env.path.resolve",
            "^1.0",
            json!({ "names": ["node"] }),
            Duration::from_secs(5),
        )
        .await
        .expect("合法 bare 名称应成功");
    let obj = ok.as_object().expect("结果必须是对象");
    assert_eq!(obj.len(), 1, "只允许包含 entries 字段");
    assert!(obj.contains_key("entries"));
    assert_eq!(obj["entries"].as_array().expect("entries 数组").len(), 1);

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn outdated_and_confirmed_mutations_route_safely_per_installation() {
    let tmp = TempDir::new("mutations");
    let node20 = tmp.path().join("node-v20");
    let node22 = tmp.path().join("node-v22");
    create_synthetic_node(&node20, "20.19.0", &[("typescript", "5.8.2")]);
    create_synthetic_node(&node22, "22.14.0", &[("pnpm", "10.6.0")]);

    let runner = Arc::new(RecordingRunner::default());
    let host = build_host_with_runner(
        Some(vec![node20.clone(), node22.clone()]),
        true,
        Some(runner.clone()),
    );

    let list_out = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("list 应返回 installations");
    let installations = list_out["installations"]
        .as_array()
        .expect("installations 数组");
    assert_eq!(installations.len(), 2);
    assert_eq!(installations[0]["id"], "node:20.19.0:node-v20");
    assert_eq!(installations[0]["package_count"], 1);
    assert_eq!(installations[1]["id"], "node:22.14.0:node-v22");

    let outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({ "installation_id": "node:20.19.0:node-v20" }),
            Duration::from_secs(5),
        )
        .await
        .expect("outdated 应成功");
    let updates = outdated["updates"].as_array().expect("updates 数组");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["name"], "typescript");
    assert_eq!(updates[0]["latest"], "5.9.0");

    let npm_bin = installations[0]["npm_bin"].as_str().expect("npm_bin");

    // 未确认写操作必须被拒绝（-32003）。
    let denied = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "npm_bin": npm_bin, "spec": "eslint", "confirmed": false }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("未确认写操作必须拒绝");
    assert!(
        matches!(denied, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::PermissionDenied)
    );

    // 恶意参数必须被拒绝（-32602）。
    let bad_spec = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "npm_bin": npm_bin, "spec": "--registry=https://evil", "confirmed": true }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("非法 spec 必须拒绝");
    assert!(
        matches!(bad_spec, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::InvalidParams)
    );

    // 经确认的 install / upgrade / uninstall 应通过 `--` 安全传参。
    host.invoke_service(
        SERVICE_PACKAGES_INSTALL,
        "^1.0",
        json!({ "npm_bin": npm_bin, "spec": "@biomejs/biome@1.9.4", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("install 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UPGRADE,
        "^1.0",
        json!({ "npm_bin": npm_bin, "name": "typescript", "target_version": "5.9.0", "confirmed": true }),
        Duration::from_secs(20),
    )
    .await
    .expect("upgrade 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UNINSTALL,
        "^1.0",
        json!({ "npm_bin": npm_bin, "name": "typescript", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("uninstall 应成功");

    let recorded = runner.calls.lock().expect("lock").clone();
    assert_eq!(recorded.len(), 3);
    assert_eq!(
        recorded[0],
        vec![
            "install",
            "-g",
            "--no-audit",
            "--no-fund",
            "--",
            "@biomejs/biome@1.9.4"
        ]
    );
    assert_eq!(
        recorded[1],
        vec![
            "install",
            "-g",
            "--no-audit",
            "--no-fund",
            "--",
            "typescript@5.9.0"
        ]
    );
    assert_eq!(recorded[2], vec!["uninstall", "-g", "--", "typescript"]);

    host.shutdown_all(Duration::from_secs(2)).await;
}

struct FixedGlobalRootRunner {
    global_root: PathBuf,
}

impl NpmCommandRunner for FixedGlobalRootRunner {
    fn global_root(&self, _npm_bin: &Path, _node_dir: Option<&Path>) -> Option<PathBuf> {
        Some(self.global_root.clone())
    }

    fn outdated_json(
        &self,
        _npm_bin: &Path,
        _node_dir: Option<&Path>,
        _timeout: Duration,
    ) -> Result<Value, String> {
        Ok(json!({
            "npm": { "current": "11.6.2", "wanted": "11.7.0", "latest": "11.7.0" },
            "corepack": { "current": "0.34.2", "wanted": "0.35.0", "latest": "0.35.0" },
            "typescript": { "current": "5.8.2", "wanted": "5.9.0", "latest": "5.9.0" }
        }))
    }

    fn run_mutation(
        &self,
        _npm_bin: &Path,
        _node_dir: Option<&Path>,
        _args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        Ok("ok".to_owned())
    }
}

#[tokio::test]
async fn separated_global_prefix_ignores_node_bundled_dir_and_avoids_false_orphan() {
    let tmp = TempDir::new("separated-prefix");
    let node24 = tmp.path().join("nvm4w-nodejs");
    // 模拟 Windows nvm4w / MSI：Node 目录内含内置 npm / corepack，用户全局包在独立目录。
    create_synthetic_node(
        &node24,
        "24.11.1",
        &[("npm", "11.6.2"), ("corepack", "0.34.2")],
    );
    let user_global_nm = tmp.path().join("user-global").join("node_modules");
    write_file(
        &user_global_nm.join("typescript").join("package.json"),
        &json!({ "name": "typescript", "version": "5.8.2" }).to_string(),
    );
    write_file(
        &user_global_nm.join("pnpm").join("package.json"),
        &json!({ "name": "pnpm", "version": "10.6.0" }).to_string(),
    );

    let runner = Arc::new(FixedGlobalRootRunner {
        global_root: user_global_nm,
    });
    let host = build_host_with_runner(Some(vec![node24]), true, Some(runner));

    let out = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("分离式全局前缀查询应成功");

    assert_eq!(
        out["warnings"].as_array().expect("warnings 数组").len(),
        0,
        "已归属 Node 运行时目录绝不能误报 orphan_npm_prefix：{out}"
    );
    let installations = out["installations"].as_array().expect("installations 数组");
    assert_eq!(installations.len(), 1, "只应保留 1 个 Node 24.11.1 环境");
    assert_eq!(installations[0]["label"], "Node 24.11.1");

    let names: Vec<&str> = out["rows"]
        .as_array()
        .expect("rows 数组")
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert_eq!(names, vec!["pnpm", "typescript"]);

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn colocated_node_root_excludes_bundled_npm_and_corepack() {
    let tmp = TempDir::new("colocated-bundled");
    let node20 = tmp.path().join("node-v20");
    create_synthetic_node(
        &node20,
        "20.19.0",
        &[
            ("npm", "10.8.2"),
            ("corepack", "0.31.0"),
            ("typescript", "5.8.2"),
        ],
    );

    let runner = Arc::new(FixedGlobalRootRunner {
        global_root: node20.join("node_modules"),
    });
    let host = build_host_with_runner(Some(vec![node20]), true, Some(runner));

    let out = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("单目录 Node 安装查询应成功");

    assert_eq!(out["warnings"].as_array().expect("warnings 数组").len(), 0);
    let names: Vec<&str> = out["rows"]
        .as_array()
        .expect("rows 数组")
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert_eq!(names, vec!["typescript"]);

    let outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("outdated 查询应成功");
    let outdated_names: Vec<&str> = outdated["updates"]
        .as_array()
        .expect("updates 数组")
        .iter()
        .filter_map(|u| u["name"].as_str())
        .collect();
    assert_eq!(outdated_names, vec!["typescript"]);

    host.shutdown_all(Duration::from_secs(2)).await;
}

struct RecordingPnpmRunner {
    global_root: PathBuf,
    outdated_calls: Mutex<usize>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl PnpmCommandRunner for RecordingPnpmRunner {
    fn version(&self, _pnpm_bin: &Path) -> Option<String> {
        Some("10.28.0".to_owned())
    }

    fn global_root(&self, _pnpm_bin: &Path) -> Option<PathBuf> {
        Some(self.global_root.clone())
    }

    fn outdated_json(&self, _pnpm_bin: &Path, _timeout: Duration) -> Result<Value, String> {
        *self.outdated_calls.lock().expect("lock") += 1;
        Ok(json!({
            "tsx": {
                "current": "4.19.0",
                "latest": "4.20.0",
                "wanted": "4.19.3"
            }
        }))
    }

    fn run_mutation(
        &self,
        _pnpm_bin: &Path,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        self.calls.lock().expect("lock").push(args.to_vec());
        Ok("ok".to_owned())
    }
}

#[tokio::test]
async fn pnpm_provider_lists_checks_outdated_and_runs_confirmed_mutations() {
    let tmp = TempDir::new("pnpm-e2e");
    let pnpm_dir = tmp.path().join("pnpm-home");
    fs::create_dir_all(&pnpm_dir).expect("创建 pnpm 目录");
    #[cfg(windows)]
    write_file(&pnpm_dir.join("pnpm.cmd"), "synthetic");
    #[cfg(not(windows))]
    write_file(&pnpm_dir.join("pnpm"), "synthetic");

    let global_prefix = pnpm_dir.join("global").join("5");
    let global_root = global_prefix.join("node_modules");

    let runner = Arc::new(RecordingPnpmRunner {
        global_root: global_root.clone(),
        outdated_calls: Mutex::new(0),
        calls: Mutex::new(Vec::new()),
    });
    let host = build_host_with_runners(Some(vec![pnpm_dir]), true, None, Some(runner.clone()));

    // 未知提供者必须返回 InvalidParams。
    let bad_provider = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({ "provider": "unknown-provider" }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("未知提供者必须被拒绝");
    assert!(
        matches!(bad_provider, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::InvalidParams)
    );

    // 场景 1：尚未创建 global/5 目录时仍保留 pnpm 安装条目（0 个包），且跳过 outdated 命令避免 ERR_PNPM_NO_IMPORTER_MANIFEST_FOUND。
    let initial = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({ "provider": "pnpm" }),
            Duration::from_secs(5),
        )
        .await
        .expect("空 pnpm 环境查询应成功");
    let insts = initial["installations"]
        .as_array()
        .expect("installations 数组");
    assert_eq!(insts.len(), 1);
    assert_eq!(insts[0]["provider"], "pnpm");
    assert_eq!(insts[0]["package_count"], 0);
    assert_eq!(initial["rows"].as_array().expect("rows 数组").len(), 0);

    let skip_outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({ "provider": "pnpm" }),
            Duration::from_secs(5),
        )
        .await
        .expect("缺少 package.json 时 outdated 应安全跳过");
    assert_eq!(
        skip_outdated["updates"]
            .as_array()
            .expect("updates 数组")
            .len(),
        0
    );
    assert_eq!(*runner.outdated_calls.lock().expect("lock"), 0);

    // 场景 2：创建 global/5/package.json 与全局包（同时放入 .bin/.pnpm 干扰项）。
    write_file(
        &global_prefix.join("package.json"),
        r#"{"dependencies":{}}"#,
    );
    write_file(&global_root.join(".bin").join("tsx"), "shim");
    write_file(&global_root.join(".pnpm").join("store"), "internal");
    write_file(
        &global_root.join("tsx").join("package.json"),
        &json!({ "name": "tsx", "version": "4.19.0" }).to_string(),
    );
    write_file(
        &global_root.join("@antfu").join("ni").join("package.json"),
        &json!({ "name": "@antfu/ni", "version": "0.24.0" }).to_string(),
    );

    let listed = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({ "provider": "pnpm" }),
            Duration::from_secs(5),
        )
        .await
        .expect("pnpm 列表查询应成功");
    let rows = listed["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 2, "应忽略 .bin 与 .pnpm 目录");
    assert_eq!(rows[0]["name"], "@antfu/ni");
    assert!(
        rows[0]["id"]
            .as_str()
            .expect("id")
            .starts_with("pnpm:global:")
    );
    assert_eq!(rows[1]["name"], "tsx");

    let outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({ "provider": "pnpm" }),
            Duration::from_secs(5),
        )
        .await
        .expect("pnpm outdated 应成功");
    let updates = outdated["updates"].as_array().expect("updates 数组");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["name"], "tsx");
    assert_eq!(updates[0]["latest"], "4.20.0");
    assert_eq!(*runner.outdated_calls.lock().expect("lock"), 1);

    let pnpm_bin = insts[0]["npm_bin"].as_str().expect("pnpm_bin");

    // 未确认写操作必须被拒绝。
    let denied = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "provider": "pnpm", "pnpm_bin": pnpm_bin, "spec": "eslint", "confirmed": false }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("未确认 pnpm 写操作必须拒绝");
    assert!(
        matches!(denied, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::PermissionDenied)
    );

    // 非法参数必须被拒绝。
    let bad_spec = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "provider": "pnpm", "pnpm_bin": pnpm_bin, "spec": "--global-dir=C:/evil", "confirmed": true }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("非法 pnpm spec 必须拒绝");
    assert!(
        matches!(bad_spec, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::InvalidParams)
    );

    // 已确认写操作使用 add -g -- / remove -g --。
    host.invoke_service(
        SERVICE_PACKAGES_INSTALL,
        "^1.0",
        json!({ "provider": "pnpm", "pnpm_bin": pnpm_bin, "spec": "@antfu/ni@0.24.0", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("pnpm install 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UPGRADE,
        "^1.0",
        json!({ "provider": "pnpm", "pnpm_bin": pnpm_bin, "name": "tsx", "target_version": "4.20.0", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("pnpm upgrade 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UNINSTALL,
        "^1.0",
        json!({ "provider": "pnpm", "pnpm_bin": pnpm_bin, "name": "tsx", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("pnpm uninstall 应成功");

    let recorded = runner.calls.lock().expect("lock").clone();
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0], vec!["add", "-g", "--", "@antfu/ni@0.24.0"]);
    assert_eq!(recorded[1], vec!["add", "-g", "--", "tsx@4.20.0"]);
    assert_eq!(recorded[2], vec!["remove", "-g", "--", "tsx"]);

    host.shutdown_all(Duration::from_secs(2)).await;
}

struct RecordingCargoRunner {
    calls: Mutex<Vec<Vec<String>>>,
}

impl CargoCommandRunner for RecordingCargoRunner {
    fn version(&self, _cargo_bin: &Path) -> Option<String> {
        Some("1.100.1".to_owned())
    }

    fn latest_version(
        &self,
        _cargo_bin: &Path,
        crate_name: &str,
        _timeout: Duration,
    ) -> Result<Option<String>, String> {
        if crate_name == "cargo-binstall" {
            Ok(Some("1.20.0".to_owned()))
        } else {
            Ok(Some("20.0.0".to_owned()))
        }
    }

    fn run_mutation(
        &self,
        _cargo_bin: &Path,
        _cargo_home: Option<&Path>,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        self.calls.lock().expect("lock").push(args.to_vec());
        Ok("ok".to_owned())
    }
}

#[tokio::test]
async fn cargo_provider_lists_crates2_checks_outdated_and_runs_confirmed_mutations() {
    let tmp = TempDir::new("cargo-e2e");
    let cargo_home = tmp.path().join("cargo-home");
    let bin_dir = cargo_home.join("bin");
    fs::create_dir_all(&bin_dir).expect("创建 cargo bin 目录");
    #[cfg(windows)]
    write_file(&bin_dir.join("cargo.exe"), "synthetic");
    #[cfg(not(windows))]
    write_file(&bin_dir.join("cargo"), "synthetic");

    let crates2 = json!({
        "installs": {
            "cargo-binstall 1.19.1 (registry+https://github.com/rust-lang/crates.io-index)": {
                "bins": ["cargo-binstall.exe"]
            },
            "cargo-update 20.0.0 (registry+https://github.com/rust-lang/crates.io-index)": {
                "bins": ["cargo-install-update.exe"]
            }
        }
    });
    write_file(&cargo_home.join(".crates2.json"), &crates2.to_string());

    let mut registry = PluginRegistry::new();
    let builtin = BuiltinRuntime::new();
    registry.register(packages_manifest()).expect("注册包插件");
    builtin.register_handler(PACKAGES_PLUGIN_ID, Arc::new(PackageManagerPlugin));
    registry.register(env_manifest()).expect("注册环境插件");
    builtin.register_handler(
        ENV_PLUGIN_ID,
        Arc::new(EnvironmentManagerPlugin::with_path_entries(vec![bin_dir])),
    );
    registry
        .register(PluginManifest {
            id: CARGO_PLUGIN_ID.to_owned(),
            name: "Cargo Provider".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onService:provider.cargo.list".to_owned()],
            allowed_services: vec!["env.path.resolve".to_owned()],
            views: Vec::new(),
            commands: Vec::new(),
            services: vec![
                ServiceContribution {
                    id: "provider.cargo.list".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.cargo.outdated".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.cargo.install".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.cargo.uninstall".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.cargo.upgrade".to_owned(),
                    version: "1.0.0".to_owned(),
                },
            ],
        })
        .expect("注册 cargo 插件");
    let runner = Arc::new(RecordingCargoRunner {
        calls: Mutex::new(Vec::new()),
    });
    builtin.register_handler(
        CARGO_PLUGIN_ID,
        Arc::new(CargoProviderPlugin::with_runner(runner.clone())),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    let listed = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({ "provider": "cargo" }),
            Duration::from_secs(5),
        )
        .await
        .expect("cargo list 应成功");
    let rows = listed["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "cargo-binstall");
    assert_eq!(rows[0]["version"], "1.19.1");
    assert_eq!(rows[1]["name"], "cargo-update");

    let outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({ "provider": "cargo" }),
            Duration::from_secs(5),
        )
        .await
        .expect("cargo outdated 应成功");
    let updates = outdated["updates"].as_array().expect("updates 数组");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["name"], "cargo-binstall");
    assert_eq!(updates[0]["latest"], "1.20.0");

    let cargo_bin = listed["installations"][0]["npm_bin"]
        .as_str()
        .expect("cargo_bin");
    let denied = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "provider": "cargo", "cargo_bin": cargo_bin, "spec": "ripgrep", "confirmed": false }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("未确认 cargo 写操作必须拒绝");
    assert!(
        matches!(denied, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::PermissionDenied)
    );

    host.invoke_service(
        SERVICE_PACKAGES_INSTALL,
        "^1.0",
        json!({ "provider": "cargo", "cargo_bin": cargo_bin, "spec": "ripgrep@14.1.0", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("cargo install 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UPGRADE,
        "^1.0",
        json!({ "provider": "cargo", "cargo_bin": cargo_bin, "name": "cargo-binstall", "target_version": "1.20.0", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("cargo upgrade 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UNINSTALL,
        "^1.0",
        json!({ "provider": "cargo", "cargo_bin": cargo_bin, "name": "cargo-update", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("cargo uninstall 应成功");

    let recorded = runner.calls.lock().expect("lock").clone();
    assert_eq!(
        recorded,
        vec![
            vec!["install", "--version", "14.1.0", "--", "ripgrep"],
            vec![
                "install",
                "--force",
                "--version",
                "1.20.0",
                "--",
                "cargo-binstall"
            ],
            vec!["uninstall", "--", "cargo-update"],
        ]
    );

    host.shutdown_all(Duration::from_secs(2)).await;
}

struct RecordingVcpkgRunner {
    calls: Mutex<Vec<Vec<String>>>,
}

impl VcpkgCommandRunner for RecordingVcpkgRunner {
    fn version(&self, _vcpkg_bin: &Path) -> Option<String> {
        Some("2026-10-29".to_owned())
    }

    fn run_mutation(
        &self,
        _vcpkg_bin: &Path,
        _vcpkg_root: Option<&Path>,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        self.calls.lock().expect("lock").push(args.to_vec());
        Ok("ok".to_owned())
    }
}

#[tokio::test]
async fn vcpkg_provider_lists_status_checks_port_updates_and_runs_confirmed_mutations() {
    let tmp = TempDir::new("vcpkg-e2e");
    let vcpkg_root = tmp.path().join("vcpkg");
    fs::create_dir_all(&vcpkg_root).expect("创建 vcpkg 根目录");
    write_file(&vcpkg_root.join(".vcpkg-root"), "");
    #[cfg(windows)]
    write_file(&vcpkg_root.join("vcpkg.exe"), "synthetic");
    #[cfg(not(windows))]
    write_file(&vcpkg_root.join("vcpkg"), "synthetic");

    let status = "\
Package: fmt\n\
Version: 12.1.0\n\
Architecture: x64-windows\n\
Status: install ok installed\n\
\n\
Package: fmt\n\
Feature: extra\n\
Architecture: x64-windows\n\
Status: install ok installed\n\
\n\
Package: zlib\n\
Version: 1.3.1\n\
Architecture: x64-windows\n\
Status: install ok installed\n";
    write_file(
        &vcpkg_root.join("installed").join("vcpkg").join("status"),
        status,
    );
    write_file(
        &vcpkg_root.join("ports").join("fmt").join("vcpkg.json"),
        &json!({ "name": "fmt", "version": "12.2.1", "license": "MIT" }).to_string(),
    );
    write_file(
        &vcpkg_root.join("ports").join("zlib").join("vcpkg.json"),
        &json!({ "name": "zlib", "version": "1.3.1", "license": "Zlib" }).to_string(),
    );

    let mut registry = PluginRegistry::new();
    let builtin = BuiltinRuntime::new();
    registry.register(packages_manifest()).expect("注册包插件");
    builtin.register_handler(PACKAGES_PLUGIN_ID, Arc::new(PackageManagerPlugin));
    registry.register(env_manifest()).expect("注册环境插件");
    builtin.register_handler(
        ENV_PLUGIN_ID,
        Arc::new(EnvironmentManagerPlugin::with_path_entries(vec![
            vcpkg_root,
        ])),
    );
    registry
        .register(PluginManifest {
            id: VCPKG_PLUGIN_ID.to_owned(),
            name: "vcpkg Provider".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onService:provider.vcpkg.list".to_owned()],
            allowed_services: vec!["env.path.resolve".to_owned()],
            views: Vec::new(),
            commands: Vec::new(),
            services: vec![
                ServiceContribution {
                    id: "provider.vcpkg.list".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.vcpkg.outdated".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.vcpkg.install".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.vcpkg.uninstall".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.vcpkg.upgrade".to_owned(),
                    version: "1.0.0".to_owned(),
                },
            ],
        })
        .expect("注册 vcpkg 插件");
    let runner = Arc::new(RecordingVcpkgRunner {
        calls: Mutex::new(Vec::new()),
    });
    builtin.register_handler(
        VCPKG_PLUGIN_ID,
        Arc::new(VcpkgProviderPlugin::with_runner(runner.clone())),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    let listed = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({ "provider": "vcpkg" }),
            Duration::from_secs(5),
        )
        .await
        .expect("vcpkg list 应成功");
    let rows = listed["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 2, "应跳过 feature 子条目");
    assert_eq!(rows[0]["name"], "fmt:x64-windows");
    assert_eq!(rows[0]["version"], "12.1.0");
    assert_eq!(rows[1]["name"], "zlib:x64-windows");

    let outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({ "provider": "vcpkg" }),
            Duration::from_secs(5),
        )
        .await
        .expect("vcpkg outdated 应成功");
    let updates = outdated["updates"].as_array().expect("updates 数组");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["name"], "fmt:x64-windows");
    assert_eq!(updates[0]["latest"], "12.2.1");

    let vcpkg_bin = listed["installations"][0]["npm_bin"]
        .as_str()
        .expect("vcpkg_bin");
    let denied = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "provider": "vcpkg", "vcpkg_bin": vcpkg_bin, "spec": "nlohmann-json:x64-windows", "confirmed": false }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("未确认 vcpkg 写操作必须拒绝");
    assert!(
        matches!(denied, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::PermissionDenied)
    );

    host.invoke_service(
        SERVICE_PACKAGES_INSTALL,
        "^1.0",
        json!({ "provider": "vcpkg", "vcpkg_bin": vcpkg_bin, "spec": "nlohmann-json:x64-windows", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("vcpkg install 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UPGRADE,
        "^1.0",
        json!({ "provider": "vcpkg", "vcpkg_bin": vcpkg_bin, "name": "fmt:x64-windows", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("vcpkg upgrade 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UNINSTALL,
        "^1.0",
        json!({ "provider": "vcpkg", "vcpkg_bin": vcpkg_bin, "name": "zlib:x64-windows", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("vcpkg uninstall 应成功");

    let recorded = runner.calls.lock().expect("lock").clone();
    assert_eq!(
        recorded,
        vec![
            vec!["install", "nlohmann-json:x64-windows"],
            vec!["upgrade", "--no-dry-run"],
            vec!["remove", "zlib:x64-windows"],
        ]
    );

    host.shutdown_all(Duration::from_secs(2)).await;
}

struct RecordingWingetRunner {
    calls: Mutex<Vec<Vec<String>>>,
}

impl WingetCommandRunner for RecordingWingetRunner {
    fn version(&self, _winget_bin: &Path) -> Option<String> {
        Some("1.30.320".to_owned())
    }

    fn list_table(&self, _winget_bin: &Path, _timeout: Duration) -> Result<String, String> {
        Ok("\
名称               ID                 版本      可用\n\
-------------------------------------------------------\n\
7-Zip              7zip.7zip          26.01     26.06\n\
Git                Git.Git            2.56.0.4\n\
2 个软件包已安装。\n"
            .to_owned())
    }

    fn upgrade_table(&self, _winget_bin: &Path, _timeout: Duration) -> Result<String, String> {
        Ok("\
名称               ID                 版本      可用\n\
-------------------------------------------------------\n\
7-Zip              7zip.7zip          26.01     26.06\n\
1 个升级可用。\n"
            .to_owned())
    }

    fn run_mutation(
        &self,
        _winget_bin: &Path,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        self.calls.lock().expect("lock").push(args.to_vec());
        Ok("ok".to_owned())
    }
}

#[tokio::test]
async fn winget_provider_lists_checks_upgrades_and_runs_confirmed_mutations() {
    let tmp = TempDir::new("winget-e2e");
    let winget_dir = tmp.path().join("WindowsApps");
    fs::create_dir_all(&winget_dir).expect("创建 winget 目录");
    #[cfg(windows)]
    write_file(&winget_dir.join("winget.exe"), "synthetic");
    #[cfg(not(windows))]
    write_file(&winget_dir.join("winget"), "synthetic");

    let mut registry = PluginRegistry::new();
    let builtin = BuiltinRuntime::new();
    registry.register(packages_manifest()).expect("注册包插件");
    builtin.register_handler(PACKAGES_PLUGIN_ID, Arc::new(PackageManagerPlugin));
    registry.register(env_manifest()).expect("注册环境插件");
    builtin.register_handler(
        ENV_PLUGIN_ID,
        Arc::new(EnvironmentManagerPlugin::with_path_entries(vec![
            winget_dir,
        ])),
    );
    registry
        .register(PluginManifest {
            id: WINGET_PLUGIN_ID.to_owned(),
            name: "WinGet Provider".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onService:provider.winget.list".to_owned()],
            allowed_services: vec!["env.path.resolve".to_owned()],
            views: Vec::new(),
            commands: Vec::new(),
            services: vec![
                ServiceContribution {
                    id: "provider.winget.list".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.winget.outdated".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.winget.install".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.winget.uninstall".to_owned(),
                    version: "1.0.0".to_owned(),
                },
                ServiceContribution {
                    id: "provider.winget.upgrade".to_owned(),
                    version: "1.0.0".to_owned(),
                },
            ],
        })
        .expect("注册 winget 插件");
    let runner = Arc::new(RecordingWingetRunner {
        calls: Mutex::new(Vec::new()),
    });
    builtin.register_handler(
        WINGET_PLUGIN_ID,
        Arc::new(WingetProviderPlugin::with_runner(runner.clone())),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    let listed = host
        .invoke_service(
            SERVICE_PACKAGES_LIST,
            "^1.0",
            json!({ "provider": "winget" }),
            Duration::from_secs(5),
        )
        .await
        .expect("winget list 应成功");
    let rows = listed["rows"].as_array().expect("rows 数组");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "7zip.7zip");
    assert_eq!(rows[0]["version"], "26.01");
    assert_eq!(rows[1]["name"], "Git.Git");

    let outdated = host
        .invoke_service(
            SERVICE_PACKAGES_OUTDATED,
            "^1.0",
            json!({ "provider": "winget" }),
            Duration::from_secs(5),
        )
        .await
        .expect("winget outdated 应成功");
    let updates = outdated["updates"].as_array().expect("updates 数组");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["name"], "7zip.7zip");
    assert_eq!(updates[0]["latest"], "26.06");

    let winget_bin = listed["installations"][0]["npm_bin"]
        .as_str()
        .expect("winget_bin");
    let denied = host
        .invoke_service(
            SERVICE_PACKAGES_INSTALL,
            "^1.0",
            json!({ "provider": "winget", "winget_bin": winget_bin, "spec": "BurntSushi.ripgrep", "confirmed": false }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("未确认 winget 写操作必须拒绝");
    assert!(
        matches!(denied, HostError::Rpc(ref rpc) if rpc.error_code() == ErrorCode::PermissionDenied)
    );

    host.invoke_service(
        SERVICE_PACKAGES_INSTALL,
        "^1.0",
        json!({ "provider": "winget", "winget_bin": winget_bin, "spec": "BurntSushi.ripgrep@14.1.1", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("winget install 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UPGRADE,
        "^1.0",
        json!({ "provider": "winget", "winget_bin": winget_bin, "name": "7zip.7zip", "target_version": "26.06", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("winget upgrade 应成功");
    host.invoke_service(
        SERVICE_PACKAGES_UNINSTALL,
        "^1.0",
        json!({ "provider": "winget", "winget_bin": winget_bin, "name": "Git.Git", "confirmed": true }),
        Duration::from_secs(5),
    )
    .await
    .expect("winget uninstall 应成功");

    let recorded = runner.calls.lock().expect("lock").clone();
    assert_eq!(
        recorded,
        vec![
            vec![
                "install",
                "--id",
                "BurntSushi.ripgrep",
                "--exact",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
                "--version",
                "14.1.1",
            ],
            vec![
                "upgrade",
                "--id",
                "7zip.7zip",
                "--exact",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
                "--version",
                "26.06",
            ],
            vec![
                "uninstall",
                "--id",
                "Git.Git",
                "--exact",
                "--disable-interactivity",
            ],
        ]
    );

    host.shutdown_all(Duration::from_secs(2)).await;
}
