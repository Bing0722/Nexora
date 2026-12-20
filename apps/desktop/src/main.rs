#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod single_instance;

use nexora_core::{
    CommandContribution, DEFAULT_PACKAGES_SCOPE, NpmInstallation, PackageMutationKind,
    PackageMutationRequest, PackageOutdatedEntry, PackageQueryError, PackageQueryExecutor,
    PackageSnapshot, PluginKind, PluginManifest, PluginRegistry, PluginRuntimeInfo, PluginSettings,
    RuntimeKind, ServiceContribution, ViewContribution,
};
use nexora_host::{HostError, PluginHost, PluginLifecycleState};
use nexora_plugin_environment::{EnvironmentManagerPlugin, PLUGIN_ID as ENV_PLUGIN_ID};
use nexora_plugin_packages::{
    COMMAND_PACKAGES_REFRESH, PLUGIN_ID as PACKAGES_PLUGIN_ID, PackageManagerPlugin,
    SERVICE_PACKAGES_INSTALL, SERVICE_PACKAGES_LIST, SERVICE_PACKAGES_OUTDATED,
    SERVICE_PACKAGES_UNINSTALL, SERVICE_PACKAGES_UPGRADE, VIEW_PACKAGES,
};
use nexora_plugin_runtime::{PLUGIN_ID as RUNTIME_PLUGIN_ID, RuntimeManagerPlugin};
use nexora_protocol::{ErrorCode, PROTOCOL_VERSION, UI_SCHEMA_VERSION};
use nexora_provider_cargo::{CargoProviderPlugin, PLUGIN_ID as CARGO_PLUGIN_ID};
use nexora_provider_npm::{NpmProviderPlugin, PLUGIN_ID as NPM_PLUGIN_ID};
use nexora_provider_pnpm::{PLUGIN_ID as PNPM_PLUGIN_ID, PnpmProviderPlugin};
use nexora_provider_vcpkg::{PLUGIN_ID as VCPKG_PLUGIN_ID, VcpkgProviderPlugin};
use nexora_provider_winget::{PLUGIN_ID as WINGET_PLUGIN_ID, WingetProviderPlugin};
use nexora_runtime_builtin::BuiltinRuntime;
use nexora_runtime_process::ProcessRuntime;
use serde_json::json;
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::{Builder, Handle, Runtime};

/// 桌面端只读插件宿主执行器（运行在独立多线程 Tokio 运行时上，不接触 GPUI 线程）。
struct DesktopPackagesExecutor {
    host: PluginHost,
    handle: Handle,
    npm_plugin: Arc<NpmProviderPlugin>,
    pnpm_plugin: Arc<PnpmProviderPlugin>,
    cargo_plugin: Arc<CargoProviderPlugin>,
    vcpkg_plugin: Arc<VcpkgProviderPlugin>,
    winget_plugin: Arc<WingetProviderPlugin>,
    runtime: Mutex<Option<Runtime>>,
}

impl DesktopPackagesExecutor {
    fn new() -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("nexora-host-rt")
            .enable_all()
            .build()?;
        let handle = runtime.handle().clone();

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
            })
            .map_err(|err| io::Error::other(err.to_string()))?;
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
            })
            .map_err(|err| io::Error::other(err.to_string()))?;
        let npm_plugin = Arc::new(NpmProviderPlugin::system());
        builtin.register_handler(NPM_PLUGIN_ID, Arc::clone(&npm_plugin) as _);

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
            })
            .map_err(|err| io::Error::other(err.to_string()))?;
        let pnpm_plugin = Arc::new(PnpmProviderPlugin::system());
        builtin.register_handler(PNPM_PLUGIN_ID, Arc::clone(&pnpm_plugin) as _);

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
            .map_err(|err| io::Error::other(err.to_string()))?;
        let cargo_plugin = Arc::new(CargoProviderPlugin::system());
        builtin.register_handler(CARGO_PLUGIN_ID, Arc::clone(&cargo_plugin) as _);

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
            .map_err(|err| io::Error::other(err.to_string()))?;
        let vcpkg_plugin = Arc::new(VcpkgProviderPlugin::system());
        builtin.register_handler(VCPKG_PLUGIN_ID, Arc::clone(&vcpkg_plugin) as _);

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
            .map_err(|err| io::Error::other(err.to_string()))?;
        let winget_plugin = Arc::new(WingetProviderPlugin::system());
        builtin.register_handler(WINGET_PLUGIN_ID, Arc::clone(&winget_plugin) as _);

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
            .map_err(|err| io::Error::other(err.to_string()))?;
        builtin.register_handler(ENV_PLUGIN_ID, Arc::new(EnvironmentManagerPlugin::system()));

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
            .map_err(|err| io::Error::other(err.to_string()))?;
        builtin.register_handler(RUNTIME_PLUGIN_ID, Arc::new(RuntimeManagerPlugin::system()));

        let host = PluginHost::new(
            registry,
            Some(Arc::new(builtin)),
            Some(Arc::new(ProcessRuntime)),
        );
        Ok(Self {
            host,
            handle,
            npm_plugin,
            pnpm_plugin,
            cargo_plugin,
            vcpkg_plugin,
            winget_plugin,
            runtime: Mutex::new(Some(runtime)),
        })
    }
}

impl PackageQueryExecutor for DesktopPackagesExecutor {
    fn query_packages(
        &self,
        provider: &str,
        generation: u64,
        timeout: Duration,
    ) -> Result<PackageSnapshot, PackageQueryError> {
        let out = self
            .handle
            .block_on(self.host.invoke_service(
                SERVICE_PACKAGES_LIST,
                "^1.0",
                json!({ "provider": provider }),
                timeout,
            ))
            .map_err(map_host_error)?;

        let rows = out
            .get("rows")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let installations: Vec<NpmInstallation> = out
            .get("installations")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let warnings = out
            .get("warnings")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let collected_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        Ok(PackageSnapshot {
            source: provider.to_owned(),
            scope: DEFAULT_PACKAGES_SCOPE.to_owned(),
            generation,
            collected_at_ms,
            rows,
            installations,
            warnings,
        })
    }

    fn check_outdated(
        &self,
        provider: &str,
        installation_id: Option<&str>,
        timeout: Duration,
    ) -> Result<(Vec<PackageOutdatedEntry>, Vec<String>), PackageQueryError> {
        let input = match installation_id {
            Some(id) if !id.is_empty() => {
                json!({ "provider": provider, "installation_id": id })
            }
            _ => json!({ "provider": provider }),
        };
        let out = self
            .handle
            .block_on(
                self.host
                    .invoke_service(SERVICE_PACKAGES_OUTDATED, "^1.0", input, timeout),
            )
            .map_err(map_host_error)?;
        let entries: Vec<PackageOutdatedEntry> = out
            .get("updates")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let warnings = out
            .get("warnings")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok((entries, warnings))
    }

    fn run_mutation(
        &self,
        request: &PackageMutationRequest,
        timeout: Duration,
    ) -> Result<String, PackageQueryError> {
        let (service, input) = match request.kind {
            PackageMutationKind::Install => (
                SERVICE_PACKAGES_INSTALL,
                json!({
                    "provider": request.provider,
                    "npm_bin": request.npm_bin,
                    "pnpm_bin": request.npm_bin,
                    "cargo_bin": request.npm_bin,
                    "vcpkg_bin": request.npm_bin,
                    "winget_bin": request.npm_bin,
                    "spec": request.target,
                    "confirmed": true
                }),
            ),
            PackageMutationKind::Uninstall => (
                SERVICE_PACKAGES_UNINSTALL,
                json!({
                    "provider": request.provider,
                    "npm_bin": request.npm_bin,
                    "pnpm_bin": request.npm_bin,
                    "cargo_bin": request.npm_bin,
                    "vcpkg_bin": request.npm_bin,
                    "winget_bin": request.npm_bin,
                    "name": request.target,
                    "confirmed": true
                }),
            ),
            PackageMutationKind::Upgrade => (
                SERVICE_PACKAGES_UPGRADE,
                json!({
                    "provider": request.provider,
                    "npm_bin": request.npm_bin,
                    "pnpm_bin": request.npm_bin,
                    "cargo_bin": request.npm_bin,
                    "vcpkg_bin": request.npm_bin,
                    "winget_bin": request.npm_bin,
                    "name": request.target,
                    "target_version": request.target_version,
                    "confirmed": true
                }),
            ),
        };
        let out = self
            .handle
            .block_on(self.host.invoke_service(service, "^1.0", input, timeout))
            .map_err(map_host_error)?;
        Ok(out
            .get("summary")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("ok")
            .to_owned())
    }

    fn list_plugins(&self) -> Vec<PluginRuntimeInfo> {
        self.host
            .plugin_snapshots()
            .into_iter()
            .map(|snap| {
                let (state_label, failure_detail) = match snap.state {
                    PluginLifecycleState::Standby => ("standby", None),
                    PluginLifecycleState::Starting => ("starting", None),
                    PluginLifecycleState::Active => ("active", None),
                    PluginLifecycleState::Deactivating => ("deactivating", None),
                    PluginLifecycleState::Stopped => ("stopped", None),
                    PluginLifecycleState::Disabled => ("disabled", None),
                    PluginLifecycleState::Failed(msg) => ("failed", Some(msg)),
                };
                let is_pkg_provider = snap.plugin_id == NPM_PLUGIN_ID
                    || snap.plugin_id == PNPM_PLUGIN_ID
                    || snap.plugin_id == CARGO_PLUGIN_ID
                    || snap.plugin_id == VCPKG_PLUGIN_ID
                    || snap.plugin_id == WINGET_PLUGIN_ID;
                PluginRuntimeInfo {
                    plugin_id: snap.plugin_id,
                    name: snap.name,
                    version: snap.version,
                    kind: snap.kind,
                    enabled: snap.enabled,
                    state_label: state_label.to_owned(),
                    failure_detail,
                    activation_count: snap.activation_count,
                    services: snap.services,
                    supports_proxy: is_pkg_provider,
                    supports_custom_dirs: is_pkg_provider,
                }
            })
            .collect()
    }

    fn apply_plugin_configs(
        &self,
        configs: &BTreeMap<String, PluginSettings>,
    ) -> Vec<PluginRuntimeInfo> {
        let npm_cfg = configs.get(NPM_PLUGIN_ID).cloned().unwrap_or_default();
        self.npm_plugin
            .update_runtime_config(npm_cfg.proxy, npm_cfg.custom_dirs);

        let pnpm_cfg = configs.get(PNPM_PLUGIN_ID).cloned().unwrap_or_default();
        self.pnpm_plugin
            .update_runtime_config(pnpm_cfg.proxy, pnpm_cfg.custom_dirs);

        let cargo_cfg = configs.get(CARGO_PLUGIN_ID).cloned().unwrap_or_default();
        self.cargo_plugin
            .update_runtime_config(cargo_cfg.proxy, cargo_cfg.custom_dirs);

        let vcpkg_cfg = configs.get(VCPKG_PLUGIN_ID).cloned().unwrap_or_default();
        self.vcpkg_plugin
            .update_runtime_config(vcpkg_cfg.proxy, vcpkg_cfg.custom_dirs);

        let winget_cfg = configs.get(WINGET_PLUGIN_ID).cloned().unwrap_or_default();
        self.winget_plugin
            .update_runtime_config(winget_cfg.proxy, winget_cfg.custom_dirs);

        let snapshots = self.host.plugin_snapshots();
        for snap in snapshots {
            let want_enabled = configs.get(&snap.plugin_id).is_none_or(|c| c.enabled);
            if snap.enabled != want_enabled {
                let _ = self.handle.block_on(self.host.set_plugin_enabled(
                    &snap.plugin_id,
                    want_enabled,
                    Duration::from_secs(2),
                ));
            }
        }
        self.list_plugins()
    }

    fn shutdown(&self, grace: Duration) {
        self.handle.block_on(self.host.shutdown_all(grace));
        if let Ok(mut guard) = self.runtime.lock()
            && let Some(rt) = guard.take()
        {
            rt.shutdown_timeout(Duration::from_millis(500));
        }
    }
}

fn map_host_error(err: HostError) -> PackageQueryError {
    match err {
        HostError::ShuttingDown => PackageQueryError::ShuttingDown,
        HostError::NotFound(_) => PackageQueryError::ServiceUnavailable,
        HostError::Rpc(rpc) => match rpc.error_code() {
            ErrorCode::ServiceUnavailable => PackageQueryError::ServiceUnavailable,
            ErrorCode::Timeout => PackageQueryError::Timeout,
            ErrorCode::SessionClosed => PackageQueryError::Disconnected,
            _ => PackageQueryError::Failed(rpc.to_string()),
        },
        HostError::Runtime(rt_err) => {
            if matches!(rt_err, nexora_host::RuntimeError::Timeout { .. }) {
                PackageQueryError::Timeout
            } else {
                PackageQueryError::Failed(rt_err.to_string())
            }
        }
        other => PackageQueryError::Failed(other.to_string()),
    }
}

fn main() -> io::Result<()> {
    let instance_guard = match single_instance::acquire_default()? {
        single_instance::AcquireOutcome::Acquired(guard) => guard,
        single_instance::AcquireOutcome::AlreadyRunning => {
            single_instance::activate_existing_window(single_instance::MAIN_WINDOW_TITLE);
            return Ok(());
        }
    };
    let storage = nexora_storage::Portable::beside_executable()?;
    let root = storage.root().to_path_buf();
    nexora_core::cleanup_stale_updates(&root);
    let (commands, events, worker) = nexora_core::start(storage)?;
    let (updates, update_events, update_worker) =
        nexora_core::start_updates(root.join("updates"), env!("CARGO_PKG_VERSION"))?;
    let executor = DesktopPackagesExecutor::new()?;
    let (packages_host, packages_events, packages_worker) =
        nexora_core::start_packages_host(executor)?;
    nexora_ui::run(
        commands,
        events,
        updates,
        update_events,
        packages_host,
        packages_events,
    );
    // 退出顺序：先停插件宿主并回收子进程，再排空配置/快照事务并关闭 state.db，
    // 释放单实例互斥体后再按需拉起更新接力脚本重启新版本。
    let _ = packages_worker.shutdown(Duration::from_secs(3));
    worker
        .shutdown()
        .map_err(|_| io::Error::other("IO worker stopped"))?;
    drop(instance_guard);
    let _ = update_worker.shutdown_and_apply()?;
    Ok(())
}
