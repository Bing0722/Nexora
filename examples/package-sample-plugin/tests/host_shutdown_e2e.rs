use nexora_core::{
    CommandContribution, PluginKind, PluginManifest, PluginRegistry, RuntimeKind,
    ServiceContribution, ViewContribution,
};
use nexora_host::{HostError, PluginHost};
use nexora_protocol::{PROTOCOL_VERSION, UI_SCHEMA_VERSION};
use nexora_runtime_process::ProcessRuntime;
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAMPLE_PLUGIN_ID: &str = "nexora.example.package-sample";

fn sample_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_package-sample-plugin"))
}

fn build_sample_host() -> PluginHost {
    let mut registry = PluginRegistry::new();
    registry
        .register(PluginManifest {
            id: SAMPLE_PLUGIN_ID.to_owned(),
            name: "Package Sample Process Plugin".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Process {
                executable: sample_bin(),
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
        .expect("注册示例进程插件失败");

    PluginHost::new(registry, None, Some(Arc::new(ProcessRuntime)))
}

fn process_exists(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .expect("执行 tasklist 检查 PID 失败");
        let text = String::from_utf8_lossy(&out.stdout);
        text.contains(&format!("\"{pid}\""))
    }
    #[cfg(not(windows))]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}

fn wait_until_exited(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_exists(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    !process_exists(pid)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_shutdown_reclaims_active_child_process_with_zero_residue() {
    let host = build_sample_host();
    let res = host
        .invoke_service(
            "packages.list",
            "^1.0",
            json!({ "query_runtime": false }),
            Duration::from_secs(5),
        )
        .await
        .expect("示例进程查询应成功");
    assert_eq!(res["rows"].as_array().expect("rows").len(), 2);

    let pids = host.active_process_ids();
    assert_eq!(pids.len(), 1, "应记录 1 个活跃子进程 PID");
    let pid = pids[0];
    assert!(process_exists(pid), "关停前子进程应存活");

    let start = Instant::now();
    host.shutdown_all(Duration::from_millis(400)).await;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "有界关停耗时过长：{:?}",
        start.elapsed()
    );
    assert!(host.active_process_ids().is_empty());
    assert!(
        wait_until_exited(pid, Duration::from_secs(2)),
        "关停后子进程 PID {pid} 不得残留"
    );

    let err = host
        .invoke_service("packages.list", "^1.0", json!({}), Duration::from_secs(2))
        .await
        .expect_err("关停后必须拒绝新调用");
    assert_eq!(err, HostError::ShuttingDown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_shutdown_during_in_flight_hang_cancels_cleanly_with_zero_residue() {
    let host = build_sample_host();
    // 先激活并确认 PID。
    let _ = host
        .invoke_service(
            "packages.list",
            "^1.0",
            json!({ "query_runtime": false }),
            Duration::from_secs(5),
        )
        .await
        .expect("预激活应成功");
    let pid = host.active_process_ids()[0];
    assert!(process_exists(pid));

    let call_host = host.clone();
    let call_task = tokio::spawn(async move {
        call_host
            .invoke_service(
                "packages.list",
                "^1.0",
                json!({ "fault": "hang" }),
                Duration::from_secs(30),
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    let start = Instant::now();
    host.shutdown_all(Duration::from_millis(300)).await;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "挂起中关停应在有界时间内结束，实际 {:?}",
        start.elapsed()
    );

    let call_res = tokio::time::timeout(Duration::from_secs(2), call_task)
        .await
        .expect("在途调用必须在关停后立即结束")
        .expect("join 失败");
    assert!(call_res.is_err(), "在途挂起调用应返回错误");
    assert!(
        wait_until_exited(pid, Duration::from_secs(2)),
        "关停后挂起子进程 PID {pid} 不得残留"
    );
}
