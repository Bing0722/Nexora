use nexora_protocol::{PROTOCOL_VERSION, RpcError, ServiceInvokeParams};
use nexora_runtime::{LaunchSpec, PluginRuntime, RuntimeError};
use nexora_runtime_process::{ProcessHostClient, ProcessRuntime};
use serde_json::json;
use std::time::Duration;

const PLUGIN_ID: &str = "nexora.example.package-sample";

fn sample_bin() -> &'static str {
    env!("CARGO_BIN_EXE_package-sample-plugin")
}

async fn spawn_client(session_id: &str, args: &[&str]) -> ProcessHostClient {
    let mut spec = LaunchSpec::new(PLUGIN_ID, session_id, sample_bin());
    spec.args = args.iter().map(|s| (*s).to_owned()).collect();
    let session = ProcessRuntime.spawn(spec).await.unwrap();
    ProcessHostClient::new(session)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetches_two_fixed_package_rows_and_degrades_reverse_call_over_stdio() {
    let mut client = spawn_client("s-happy", &[]).await;
    assert!(client.process_id().is_some());

    let init = client
        .initialize(
            vec!["view.render".to_owned(), "service.invoke".to_owned()],
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(init.plugin_id, PLUGIN_ID);
    assert_eq!(init.protocol, PROTOCOL_VERSION);

    client
        .activate("onView:packages", Duration::from_secs(5))
        .await
        .unwrap();

    let view = client
        .render_view("packages", Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(view["type"], "page");
    assert_eq!(view["children"][0]["data_source"], "packages.list");

    let mut saw_reverse = false;
    let res = client
        .invoke_service(
            ServiceInvokeParams {
                service: "packages.list".to_owned(),
                requires: "^1.0".to_owned(),
                input: json!({ "provider": "npm", "scope": "global", "query_runtime": true }),
                timeout_ms: None,
                call_chain: Vec::new(),
            },
            Duration::from_secs(5),
            |req| {
                assert_eq!(req.id.as_str(), "p-1");
                assert_eq!(req.params["service"], "runtime.node.list");
                saw_reverse = true;
                Err(RpcError::service_unavailable("runtime.node.list"))
            },
        )
        .await
        .unwrap();

    assert!(saw_reverse);
    let rows = res["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], "npm:global:typescript");
    assert_eq!(rows[0]["version"], "5.8.2");
    assert!(rows[0]["runtime"].is_null());
    assert_eq!(rows[1]["id"], "npm:global:pnpm");
    assert_eq!(rows[1]["version"], "10.6.0");
    assert!(rows[1]["runtime"].is_null());
    assert_eq!(res["warnings"], json!(["runtime_unavailable"]));

    let exit = client
        .shutdown(Duration::from_secs(2), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(exit.exit_code, Some(0));
    assert!(!exit.terminated_by_host);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaims_process_on_timeout_and_allows_fresh_session() {
    let mut client = spawn_client("s-hang", &[]).await;
    client
        .initialize(vec!["service.invoke".to_owned()], Duration::from_secs(5))
        .await
        .unwrap();
    client
        .activate("onView:packages", Duration::from_secs(5))
        .await
        .unwrap();

    let err = client
        .invoke_service(
            ServiceInvokeParams {
                service: "packages.list".to_owned(),
                requires: "^1.0".to_owned(),
                input: json!({ "fault": "hang" }),
                timeout_ms: None,
                call_chain: Vec::new(),
            },
            Duration::from_millis(250),
            |req| Err(RpcError::service_unavailable(req.method)),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RuntimeError::Timeout {
            stage: "service.invoke"
        }
    ));
    let exit = client.last_exit().expect("timeout must reclaim process");
    assert!(exit.terminated_by_host);

    // 回收后立即拉起新会话仍可正常工作。
    let mut fresh = spawn_client("s-fresh", &[]).await;
    fresh
        .initialize(vec!["service.invoke".to_owned()], Duration::from_secs(5))
        .await
        .unwrap();
    fresh
        .activate("onView:packages", Duration::from_secs(5))
        .await
        .unwrap();
    let res = fresh
        .invoke_service(
            ServiceInvokeParams {
                service: "packages.list".to_owned(),
                requires: "^1.0".to_owned(),
                input: json!({}),
                timeout_ms: None,
                call_chain: Vec::new(),
            },
            Duration::from_secs(5),
            |req| Err(RpcError::service_unavailable(req.method)),
        )
        .await
        .unwrap();
    assert_eq!(res["rows"].as_array().unwrap().len(), 2);
    let fresh_exit = fresh
        .shutdown(Duration::from_secs(2), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(fresh_exit.exit_code, Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaims_process_on_unexpected_exit() {
    let mut client = spawn_client("s-crash", &[]).await;
    client
        .initialize(vec!["service.invoke".to_owned()], Duration::from_secs(5))
        .await
        .unwrap();
    client
        .activate("onView:packages", Duration::from_secs(5))
        .await
        .unwrap();

    let err = client
        .invoke_service(
            ServiceInvokeParams {
                service: "packages.list".to_owned(),
                requires: "^1.0".to_owned(),
                input: json!({ "fault": "crash" }),
                timeout_ms: None,
                call_chain: Vec::new(),
            },
            Duration::from_secs(5),
            |req| Err(RpcError::service_unavailable(req.method)),
        )
        .await
        .unwrap_err();
    match err {
        RuntimeError::ProcessExited(info) => {
            assert_eq!(info.exit_code, Some(42));
            assert!(!info.terminated_by_host);
        }
        other => panic!("expected ProcessExited(42), got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaims_process_on_stdout_log_contamination() {
    // 1) 启动握手前污染 stdout。
    let mut startup_dirty = spawn_client("s-noise-start", &["--fault=stdout-noise"]).await;
    let err = startup_dirty
        .initialize(vec!["view.render".to_owned()], Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::ProtocolViolation(_)));
    assert!(startup_dirty.last_exit().is_some());

    // 2) 会话运行途中向 stdout 写入非 JSON 日志。
    let mut mid_dirty = spawn_client("s-noise-mid", &[]).await;
    mid_dirty
        .initialize(vec!["service.invoke".to_owned()], Duration::from_secs(5))
        .await
        .unwrap();
    mid_dirty
        .activate("onView:packages", Duration::from_secs(5))
        .await
        .unwrap();

    let err = mid_dirty
        .invoke_service(
            ServiceInvokeParams {
                service: "packages.list".to_owned(),
                requires: "^1.0".to_owned(),
                input: json!({ "fault": "stdout-noise" }),
                timeout_ms: None,
                call_chain: Vec::new(),
            },
            Duration::from_secs(5),
            |req| Err(RpcError::service_unavailable(req.method)),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::ProtocolViolation(_)));
    assert!(mid_dirty.last_exit().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_spoofed_plugin_identity_and_reclaims() {
    let mut client = spawn_client("s-spoof", &["--fault=spoof-id"]).await;
    let err = client
        .initialize(vec!["view.render".to_owned()], Duration::from_secs(5))
        .await
        .unwrap_err();
    match err {
        RuntimeError::IdentityMismatch { expected, actual } => {
            assert_eq!(expected, PLUGIN_ID);
            assert_eq!(actual, "nexora.spoofed.other");
        }
        other => panic!("expected IdentityMismatch, got {other:?}"),
    }
    assert!(client.last_exit().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drains_stderr_flood_without_blocking_stdio_query() {
    let mut client = spawn_client("s-stderr", &["--fault=stderr-flood"]).await;
    client
        .initialize(vec!["service.invoke".to_owned()], Duration::from_secs(5))
        .await
        .unwrap();
    client
        .activate("onView:packages", Duration::from_secs(5))
        .await
        .unwrap();

    let res = client
        .invoke_service(
            ServiceInvokeParams {
                service: "packages.list".to_owned(),
                requires: "^1.0".to_owned(),
                input: json!({}),
                timeout_ms: None,
                call_chain: Vec::new(),
            },
            Duration::from_secs(5),
            |req| Err(RpcError::service_unavailable(req.method)),
        )
        .await
        .unwrap();
    assert_eq!(res["rows"].as_array().unwrap().len(), 2);

    let exit = client
        .shutdown(Duration::from_secs(2), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(exit.exit_code, Some(0));
    assert!(!exit.terminated_by_host);
    // 200 行 stderr 超过默认 64 行环形缓冲上限，必须丢弃旧行并保留尾部摘要。
    assert!(exit.stderr_lines_dropped > 0);
    assert_eq!(exit.stderr_tail.len(), 64);
}
