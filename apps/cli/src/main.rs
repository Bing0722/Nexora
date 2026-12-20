//! Nexora 无窗口命令行入口（`nexora-cli`）。
//!
//! 直接复用与桌面端相同的 `nexora-core` 注册表、`nexora-host` 宿主、
//! 运行时适配器及 `nexora-ui-schema` 校验层，不依赖任何图形库。

use nexora_core::{
    CommandContribution, PluginKind, PluginManifest, PluginRegistry, RuntimeKind,
    ServiceContribution, ViewContribution,
};
use nexora_host::{PluginHost, PluginLifecycleState};
use nexora_protocol::{PROTOCOL_VERSION, UI_SCHEMA_VERSION};
use nexora_runtime_builtin::{BuiltinRuntime, TrustedPackagesModule, TrustedRuntimeStubModule};
use nexora_runtime_process::ProcessRuntime;
use nexora_ui_schema::{SchemaLimits, default_packages_allowlist, validate_page};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

fn build_host(
    with_runtime_stub: bool,
    process_plugin: Option<PathBuf>,
) -> Result<PluginHost, String> {
    let mut registry = PluginRegistry::new();
    let builtin = BuiltinRuntime::new();

    if let Some(exe) = process_plugin {
        registry
            .register(PluginManifest {
                id: "nexora.example.package-sample".to_owned(),
                name: "Package Sample Process Plugin".to_owned(),
                version: "0.1.0".to_owned(),
                kind: PluginKind::Provider,
                protocol: PROTOCOL_VERSION,
                ui_schema: UI_SCHEMA_VERSION,
                runtime: RuntimeKind::Process {
                    executable: exe,
                    args: Vec::new(),
                    working_dir: None,
                },
                activation_events: vec![
                    "onView:packages".to_owned(),
                    "onService:packages.list".to_owned(),
                ],
                allowed_services: vec!["runtime.node.list".to_owned()],
                views: vec![ViewContribution {
                    id: "packages".to_owned(),
                    title: "软件包管理".to_owned(),
                }],
                commands: vec![CommandContribution {
                    id: "packages.refresh".to_owned(),
                    title: "刷新软件包".to_owned(),
                }],
                services: vec![ServiceContribution {
                    id: "packages.list".to_owned(),
                    version: "1.0.0".to_owned(),
                }],
            })
            .map_err(|err| err.to_string())?;
    } else {
        registry
            .register(TrustedPackagesModule::manifest())
            .map_err(|err| err.to_string())?;
        builtin.register_handler(
            TrustedPackagesModule::PLUGIN_ID,
            Arc::new(TrustedPackagesModule),
        );
    }

    if with_runtime_stub {
        registry
            .register(TrustedRuntimeStubModule::manifest())
            .map_err(|err| err.to_string())?;
        builtin.register_handler(
            TrustedRuntimeStubModule::PLUGIN_ID,
            Arc::new(TrustedRuntimeStubModule),
        );
    }

    Ok(PluginHost::new(
        registry,
        Some(Arc::new(builtin)),
        Some(Arc::new(ProcessRuntime)),
    ))
}

fn state_label(state: &PluginLifecycleState) -> &'static str {
    match state {
        PluginLifecycleState::Standby => "standby",
        PluginLifecycleState::Starting => "starting",
        PluginLifecycleState::Active => "active",
        PluginLifecycleState::Deactivating => "deactivating",
        PluginLifecycleState::Stopped => "stopped",
        PluginLifecycleState::Failed(_) => "failed",
    }
}

fn parse_flag_value(args: &[String], name: &str) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("参数 {name} 缺少取值"))?;
            return Ok(Some(val.clone()));
        }
        i += 1;
    }
    Ok(None)
}

async fn run(args: Vec<String>) -> Result<String, String> {
    let Some(cmd) = args.first() else {
        return Err(
            "用法：nexora-cli <plugins | view <id> | invoke <service_id>> [选项]".to_owned(),
        );
    };
    let with_runtime_stub = args.iter().any(|a| a == "--with-runtime-stub");
    let process_plugin = parse_flag_value(&args, "--process-plugin")?.map(PathBuf::from);
    let host = build_host(with_runtime_stub, process_plugin)?;

    let result = match cmd.as_str() {
        "plugins" => {
            let items: Vec<Value> = host
                .plugin_snapshots()
                .into_iter()
                .map(|s| {
                    json!({
                        "plugin_id": s.plugin_id,
                        "name": s.name,
                        "state": state_label(&s.state),
                        "activation_count": s.activation_count,
                    })
                })
                .collect();
            serde_json::to_string_pretty(&items).map_err(|err| err.to_string())
        }
        "view" => {
            let view_id = args
                .get(1)
                .ok_or_else(|| "view 子命令需要提供视图标识".to_owned())?;
            let raw = host
                .open_view(view_id, Duration::from_secs(5))
                .await
                .map_err(|err| err.to_string())?;
            if view_id == "packages" {
                let validated =
                    validate_page(&raw, &default_packages_allowlist(), SchemaLimits::default())
                        .map_err(|err| err.to_string())?;
                serde_json::to_string_pretty(&validated).map_err(|err| err.to_string())
            } else {
                serde_json::to_string_pretty(&raw).map_err(|err| err.to_string())
            }
        }
        "invoke" => {
            let service_id = args
                .get(1)
                .ok_or_else(|| "invoke 子命令需要提供服务标识".to_owned())?;
            let requires =
                parse_flag_value(&args, "--requires")?.unwrap_or_else(|| "^1.0".to_owned());
            let input = match parse_flag_value(&args, "--input")? {
                Some(raw) => serde_json::from_str::<Value>(&raw)
                    .map_err(|err| format!("--input 不是合法 JSON：{err}"))?,
                None => json!({}),
            };
            let out = host
                .invoke_service(service_id, &requires, input, Duration::from_secs(5))
                .await
                .map_err(|err| err.to_string())?;
            serde_json::to_string_pretty(&out).map_err(|err| err.to_string())
        }
        other => Err(format!("未知子命令：{other}")),
    };

    host.shutdown_all(Duration::from_secs(2)).await;
    result
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args).await {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("nexora-cli: {err}");
            ExitCode::FAILURE
        }
    }
}
