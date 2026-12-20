//! Nexora 无窗口命令行入口（`nexora-cli`）。
//!
//! 直接复用与桌面端相同的 `nexora-core` 注册表、`nexora-host` 宿主、
//! 运行时适配器及 `nexora-ui-schema` 校验层，不依赖任何图形库。

use nexora_core::{
    CommandContribution, PluginKind, PluginManifest, PluginRegistry, RuntimeKind,
    ServiceContribution, ViewContribution,
};
use nexora_host::{PluginHost, PluginLifecycleState};
use nexora_plugin_environment::{EnvironmentManagerPlugin, PLUGIN_ID as ENV_PLUGIN_ID};
use nexora_plugin_packages::{
    COMMAND_PACKAGES_REFRESH, PLUGIN_ID as PACKAGES_PLUGIN_ID, PackageManagerPlugin,
    SERVICE_PACKAGES_LIST, SERVICE_PACKAGES_OUTDATED, VIEW_PACKAGES,
};
use nexora_plugin_runtime::{
    NodeVersionProbe, PLUGIN_ID as RUNTIME_PLUGIN_ID, RuntimeManagerPlugin, SidecarVersionProbe,
    SystemNodeProbe,
};
use nexora_protocol::{PROTOCOL_VERSION, UI_SCHEMA_VERSION};
use nexora_provider_cargo::{CargoProviderPlugin, PLUGIN_ID as CARGO_PLUGIN_ID};
use nexora_provider_npm::{NpmProviderPlugin, PLUGIN_ID as NPM_PLUGIN_ID};
use nexora_provider_pnpm::{PLUGIN_ID as PNPM_PLUGIN_ID, PnpmProviderPlugin};
use nexora_provider_vcpkg::{PLUGIN_ID as VCPKG_PLUGIN_ID, VcpkgProviderPlugin};
use nexora_provider_winget::{PLUGIN_ID as WINGET_PLUGIN_ID, WingetProviderPlugin};
use nexora_runtime_builtin::{BuiltinRuntime, TrustedPackagesModule, TrustedRuntimeStubModule};
use nexora_runtime_process::ProcessRuntime;
use nexora_ui_schema::{SchemaLimits, default_packages_allowlist, validate_page};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

struct CliNodeProbe;

impl NodeVersionProbe for CliNodeProbe {
    fn probe_version(&self, executable: &Path) -> Option<String> {
        // 显式目录模式优先读取 sidecar 版本标记，未命中再回退到直接执行 node --version。
        SidecarVersionProbe
            .probe_version(executable)
            .or_else(|| SystemNodeProbe.probe_version(executable))
    }
}

fn build_live_host(path_dirs: Vec<PathBuf>, no_runtime: bool) -> Result<PluginHost, String> {
    let mut registry = PluginRegistry::new();
    let builtin = BuiltinRuntime::new();

    registry
        .register(PluginManifest {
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
                "provider.pnpm.list".to_owned(),
                "provider.pnpm.outdated".to_owned(),
                "provider.cargo.list".to_owned(),
                "provider.cargo.outdated".to_owned(),
                "provider.vcpkg.list".to_owned(),
                "provider.vcpkg.outdated".to_owned(),
                "provider.winget.list".to_owned(),
                "provider.winget.outdated".to_owned(),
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
            ],
        })
        .map_err(|err| err.to_string())?;
    builtin.register_handler(PACKAGES_PLUGIN_ID, Arc::new(PackageManagerPlugin));

    registry
        .register(PluginManifest {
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
            ],
        })
        .map_err(|err| err.to_string())?;
    let npm_plugin = if path_dirs.is_empty() {
        NpmProviderPlugin::system()
    } else {
        NpmProviderPlugin::default()
    };
    builtin.register_handler(NPM_PLUGIN_ID, Arc::new(npm_plugin));

    registry
        .register(PluginManifest {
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
            ],
        })
        .map_err(|err| format!("注册 pnpm Provider 失败：{err}"))?;
    let pnpm_plugin = if path_dirs.is_empty() {
        PnpmProviderPlugin::system()
    } else {
        PnpmProviderPlugin::default()
    };
    builtin.register_handler(PNPM_PLUGIN_ID, Arc::new(pnpm_plugin));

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
            ],
        })
        .map_err(|err| format!("注册 cargo Provider 失败：{err}"))?;
    let cargo_plugin = if path_dirs.is_empty() {
        CargoProviderPlugin::system()
    } else {
        CargoProviderPlugin::default()
    };
    builtin.register_handler(CARGO_PLUGIN_ID, Arc::new(cargo_plugin));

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
            ],
        })
        .map_err(|err| format!("注册 vcpkg Provider 失败：{err}"))?;
    let vcpkg_plugin = if path_dirs.is_empty() {
        VcpkgProviderPlugin::system()
    } else {
        VcpkgProviderPlugin::default()
    };
    builtin.register_handler(VCPKG_PLUGIN_ID, Arc::new(vcpkg_plugin));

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
            ],
        })
        .map_err(|err| format!("注册 winget Provider 失败：{err}"))?;
    let winget_plugin = if path_dirs.is_empty() {
        WingetProviderPlugin::system()
    } else {
        WingetProviderPlugin::default()
    };
    builtin.register_handler(WINGET_PLUGIN_ID, Arc::new(winget_plugin));

    let using_fixed_paths = !path_dirs.is_empty();
    let env_plugin = if using_fixed_paths {
        EnvironmentManagerPlugin::with_path_entries(path_dirs)
    } else {
        EnvironmentManagerPlugin::system()
    };
    registry
        .register(PluginManifest {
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
        })
        .map_err(|err| err.to_string())?;
    builtin.register_handler(ENV_PLUGIN_ID, Arc::new(env_plugin));

    if !no_runtime {
        let runtime_plugin = if using_fixed_paths {
            RuntimeManagerPlugin::with_probe(Arc::new(CliNodeProbe))
        } else {
            RuntimeManagerPlugin::system()
        };
        registry
            .register(PluginManifest {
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
            })
            .map_err(|err| err.to_string())?;
        builtin.register_handler(RUNTIME_PLUGIN_ID, Arc::new(runtime_plugin));
    }

    Ok(PluginHost::new(registry, Some(Arc::new(builtin)), None))
}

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
        PluginLifecycleState::Disabled => "disabled",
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

fn parse_flag_values(args: &[String], name: &str) -> Result<Vec<String>, String> {
    let mut values = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("参数 {name} 缺少取值"))?;
            values.push(val.clone());
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok(values)
}

async fn run(args: Vec<String>) -> Result<String, String> {
    let Some(cmd) = args.first() else {
        return Err(
            "用法：nexora-cli <plugins | view <id> | invoke <service_id>> [--live [--path-dir <dir>]... [--no-runtime]] [--with-runtime-stub] [--process-plugin <path>]".to_owned(),
        );
    };
    let live = args.iter().any(|a| a == "--live");
    let no_runtime = args.iter().any(|a| a == "--no-runtime");
    let path_dirs: Vec<PathBuf> = parse_flag_values(&args, "--path-dir")?
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let with_runtime_stub = args.iter().any(|a| a == "--with-runtime-stub");
    let process_plugin = parse_flag_value(&args, "--process-plugin")?.map(PathBuf::from);

    let host = if live {
        build_live_host(path_dirs, no_runtime)?
    } else {
        build_host(with_runtime_stub, process_plugin)?
    };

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
