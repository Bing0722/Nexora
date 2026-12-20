use nexora_core::{
    PluginKind, PluginManifest, PluginRegistry, RuntimeKind, ServiceContribution, ViewContribution,
};
use nexora_host::{HostError, PluginHost, PluginLifecycleState};
use nexora_protocol::{
    ActivateParams, ErrorCode, PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams,
    UI_SCHEMA_VERSION, ViewRenderParams,
};
use nexora_runtime_builtin::{BuiltinRuntime, TrustedPackagesModule, TrustedRuntimeStubModule};
use nexora_sdk::{PluginContext, PluginHandler, PluginMetadata};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct SlowActivatePlugin {
    activates: Arc<AtomicUsize>,
}

impl PluginHandler for SlowActivatePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: "nexora.test.slow".to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["view.render".to_owned()],
            services: Vec::new(),
        }
    }

    fn activate(&self, _ctx: &PluginContext, _params: ActivateParams) -> Result<(), RpcError> {
        self.activates.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(Duration::from_millis(120));
        Ok(())
    }

    fn render_view(
        &self,
        _ctx: &PluginContext,
        params: ViewRenderParams,
    ) -> Result<Value, RpcError> {
        Ok(json!({ "type": "page", "title": params.view, "children": [] }))
    }
}

struct CyclePlugin {
    id: &'static str,
    service: &'static str,
    calls: &'static str,
}

impl PluginHandler for CyclePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: self.id.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: self.service.to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec![self.calls.to_owned()],
            }],
        }
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        let opts = ServiceInvokeParams {
            service: self.calls.to_owned(),
            requires: "^1.0".to_owned(),
            input: json!({}),
            timeout_ms: params.timeout_ms,
            call_chain: params.call_chain,
        };
        ctx.invoke_service_with_options(opts, Duration::from_secs(3))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn coalesces_concurrent_activations_and_survives_single_waiter_cancel() {
    let mut registry = PluginRegistry::new();
    registry
        .register(PluginManifest {
            id: "nexora.test.slow".to_owned(),
            name: "Slow".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Feature,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onView:slow".to_owned()],
            allowed_services: Vec::new(),
            views: vec![ViewContribution {
                id: "slow".to_owned(),
                title: "Slow".to_owned(),
            }],
            commands: Vec::new(),
            services: Vec::new(),
        })
        .unwrap();

    let activates = Arc::new(AtomicUsize::new(0));
    let builtin = BuiltinRuntime::new();
    builtin.register_handler(
        "nexora.test.slow",
        Arc::new(SlowActivatePlugin {
            activates: Arc::clone(&activates),
        }),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    // 取消首个等待者不应中断宿主正在进行的激活。
    let h_cancel = host.clone();
    let cancelled_wait = tokio::spawn(async move {
        tokio::time::timeout(
            Duration::from_millis(20),
            h_cancel.open_view("slow", Duration::from_secs(5)),
        )
        .await
    });

    let mut handles = Vec::new();
    for _ in 0..7 {
        let h = host.clone();
        handles.push(tokio::spawn(async move {
            h.open_view("slow", Duration::from_secs(5)).await
        }));
    }

    assert!(cancelled_wait.await.unwrap().is_err());
    for h in handles {
        let val = h.await.unwrap().unwrap();
        assert_eq!(val["title"], "slow");
    }

    assert_eq!(activates.load(Ordering::Acquire), 1);
    let snap = host.plugin_snapshots();
    assert_eq!(snap[0].activation_count, 1);
    assert_eq!(snap[0].state, PluginLifecycleState::Active);
    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn degrades_cleanly_when_optional_dependency_is_missing() {
    let mut registry = PluginRegistry::new();
    registry
        .register(TrustedPackagesModule::manifest())
        .unwrap();

    let builtin = BuiltinRuntime::new();
    builtin.register_handler(
        TrustedPackagesModule::PLUGIN_ID,
        Arc::new(TrustedPackagesModule),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    let res = host
        .invoke_service("packages.list", "^1.0", json!({}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(res["rows"].as_array().unwrap().len(), 2);
    assert!(res["rows"][0]["runtime"].is_null());
    assert_eq!(res["warnings"], json!(["runtime_unavailable"]));

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routes_cross_plugin_service_calls_with_on_demand_activation() {
    let mut registry = PluginRegistry::new();
    registry
        .register(TrustedPackagesModule::manifest())
        .unwrap();
    registry
        .register(TrustedRuntimeStubModule::manifest())
        .unwrap();

    let builtin = BuiltinRuntime::new();
    builtin.register_handler(
        TrustedPackagesModule::PLUGIN_ID,
        Arc::new(TrustedPackagesModule),
    );
    builtin.register_handler(
        TrustedRuntimeStubModule::PLUGIN_ID,
        Arc::new(TrustedRuntimeStubModule),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    let res = host
        .invoke_service("packages.list", "^1.0", json!({}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(res["rows"].as_array().unwrap().len(), 2);
    assert_eq!(res["rows"][0]["runtime"]["version"], "22.14.0");
    assert_eq!(res["warnings"], json!([]));

    for snap in host.plugin_snapshots() {
        assert_eq!(snap.activation_count, 1);
    }

    host.deactivate_plugin(TrustedPackagesModule::PLUGIN_ID, Duration::from_secs(2))
        .await
        .unwrap();
    let pkg = host
        .plugin_snapshots()
        .into_iter()
        .find(|s| s.plugin_id == TrustedPackagesModule::PLUGIN_ID)
        .unwrap();
    assert_eq!(pkg.state, PluginLifecycleState::Stopped);

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enforces_semver_and_cycle_detection_across_plugins() {
    let mut registry = PluginRegistry::new();
    registry
        .register(PluginManifest {
            id: "nexora.test.a".to_owned(),
            name: "A".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onService:svc.a".to_owned()],
            allowed_services: vec!["svc.b".to_owned()],
            views: Vec::new(),
            commands: Vec::new(),
            services: vec![ServiceContribution {
                id: "svc.a".to_owned(),
                version: "1.0.0".to_owned(),
            }],
        })
        .unwrap();
    registry
        .register(PluginManifest {
            id: "nexora.test.b".to_owned(),
            name: "B".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onService:svc.b".to_owned()],
            allowed_services: vec!["svc.a".to_owned()],
            views: Vec::new(),
            commands: Vec::new(),
            services: vec![ServiceContribution {
                id: "svc.b".to_owned(),
                version: "1.0.0".to_owned(),
            }],
        })
        .unwrap();

    let builtin = BuiltinRuntime::new();
    builtin.register_handler(
        "nexora.test.a",
        Arc::new(CyclePlugin {
            id: "nexora.test.a",
            service: "svc.a",
            calls: "svc.b",
        }),
    );
    builtin.register_handler(
        "nexora.test.b",
        Arc::new(CyclePlugin {
            id: "nexora.test.b",
            service: "svc.b",
            calls: "svc.a",
        }),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    // 版本不兼容 -> -32002。
    let ver_err = host
        .invoke_service("svc.a", "^2.0", json!({}), Duration::from_secs(3))
        .await
        .unwrap_err();
    assert!(matches!(
        ver_err,
        HostError::Rpc(ref e) if e.error_code() == ErrorCode::VersionIncompatible
    ));

    // A -> B -> A 循环调用 -> -32004。
    let cycle_err = host
        .invoke_service("svc.a", "^1.0", json!({}), Duration::from_secs(3))
        .await
        .unwrap_err();
    assert!(matches!(
        cycle_err,
        HostError::Rpc(ref e) if e.error_code() == ErrorCode::CallCycle
    ));

    host.shutdown_all(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_plugin_stops_session_rejects_calls_and_reenables_cleanly() {
    let mut registry = PluginRegistry::new();
    registry
        .register(TrustedPackagesModule::manifest())
        .unwrap();
    registry
        .register(TrustedRuntimeStubModule::manifest())
        .unwrap();

    let builtin = BuiltinRuntime::new();
    builtin.register_handler(
        TrustedPackagesModule::PLUGIN_ID,
        Arc::new(TrustedPackagesModule),
    );
    builtin.register_handler(
        TrustedRuntimeStubModule::PLUGIN_ID,
        Arc::new(TrustedRuntimeStubModule),
    );
    let host = PluginHost::new(registry, Some(Arc::new(builtin)), None);

    // 首次调用按需激活。
    let ok = host
        .invoke_service("packages.list", "^1.0", json!({}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(ok["rows"].as_array().unwrap().len(), 2);

    // 禁用后立即停用会话并拒绝后续调用。
    host.set_plugin_enabled(
        TrustedPackagesModule::PLUGIN_ID,
        false,
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    let disabled_snap = host
        .plugin_snapshots()
        .into_iter()
        .find(|s| s.plugin_id == TrustedPackagesModule::PLUGIN_ID)
        .unwrap();
    assert!(!disabled_snap.enabled);
    assert_eq!(disabled_snap.state, PluginLifecycleState::Disabled);
    assert!(disabled_snap.active_session_id.is_none());

    let denied = host
        .invoke_service("packages.list", "^1.0", json!({}), Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(
        denied,
        HostError::Rpc(ref e) if e.error_code() == ErrorCode::ServiceUnavailable
    ));

    // 重新启用后恢复待命并可再次激活。
    host.set_plugin_enabled(
        TrustedPackagesModule::PLUGIN_ID,
        true,
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    let reenabled_snap = host
        .plugin_snapshots()
        .into_iter()
        .find(|s| s.plugin_id == TrustedPackagesModule::PLUGIN_ID)
        .unwrap();
    assert!(reenabled_snap.enabled);
    assert_eq!(reenabled_snap.state, PluginLifecycleState::Standby);

    let ok_again = host
        .invoke_service("packages.list", "^1.0", json!({}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(ok_again["rows"].as_array().unwrap().len(), 2);

    host.shutdown_all(Duration::from_secs(2)).await;
}
