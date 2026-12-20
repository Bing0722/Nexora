//! 可信 Rust 示例插件进程：通过 `nexora-sdk` 在 `stdio` 上提供两行固定包数据。
//!
//! 仅供里程碑 `0.1.x` 第 2 步验证真实进程适配、反向服务降级与各类故障回收。

use nexora_sdk::nexora_protocol::{
    ErrorCode, PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams,
    UI_SCHEMA_VERSION, ViewRenderParams,
};
use nexora_sdk::{
    PluginContext, PluginHandler, PluginMetadata, SessionConfig, StderrDiagnosticSink, run_session,
};
use serde_json::{Value, json};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct PackageSamplePlugin {
    plugin_id: String,
    stderr_flood: bool,
}

impl PluginHandler for PackageSamplePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: self.plugin_id.clone(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["view.render".to_owned(), "service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: "packages.list".to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec!["provider.npm.list".to_owned()],
            }],
        }
    }

    fn render_view(
        &self,
        _ctx: &PluginContext,
        params: ViewRenderParams,
    ) -> Result<Value, RpcError> {
        if params.view != "packages" {
            return Err(RpcError::invalid_params(
                "未知视图标识",
                Some("view".to_owned()),
            ));
        }
        Ok(json!({
            "type": "page",
            "title": "软件包管理",
            "children": [{
                "type": "table",
                "data_source": "packages.list",
                "columns": [
                    { "key": "name", "title": "软件名称" },
                    { "key": "version", "title": "版本" },
                    { "key": "source", "title": "来源" },
                    { "key": "runtime", "title": "运行时" }
                ]
            }]
        }))
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        if params.service != "packages.list" {
            return Err(RpcError::service_unavailable(params.service));
        }

        match params.input.get("fault").and_then(Value::as_str) {
            Some("hang") => {
                let deadline = Instant::now() + Duration::from_secs(30);
                while Instant::now() < deadline {
                    if ctx.is_cancelled() {
                        return Err(RpcError::cancelled(Some("packages.list".to_owned())));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                return Err(RpcError::timeout(None));
            }
            Some("crash") => {
                std::process::exit(42);
            }
            Some("stdout-noise") => {
                let stdout = std::io::stdout();
                let mut handle = stdout.lock();
                let _ = handle.write_all(b"WARN stray log on stdout\n");
                let _ = handle.flush();
                return Ok(json!({ "rows": [] }));
            }
            _ => {}
        }

        if self.stderr_flood
            || params
                .input
                .get("stderr_flood")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            let stderr = std::io::stderr();
            let mut handle = stderr.lock();
            for idx in 0..200 {
                let _ = writeln!(handle, "sample-diagnostic line={idx}");
            }
            let _ = handle.flush();
        }

        let mut warnings = Vec::new();
        let runtime_value = if params
            .input
            .get("query_runtime")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            match ctx.invoke_service("runtime.node.list", "^1.0", json!({})) {
                Ok(val) => val,
                Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                    warnings.push("runtime_unavailable");
                    Value::Null
                }
                Err(err) => return Err(err),
            }
        } else {
            Value::Null
        };

        Ok(json!({
            "rows": [
                {
                    "id": "npm:global:typescript",
                    "name": "typescript",
                    "version": "5.8.2",
                    "source": "npm",
                    "runtime": runtime_value.clone()
                },
                {
                    "id": "npm:global:pnpm",
                    "name": "pnpm",
                    "version": "10.6.0",
                    "source": "npm",
                    "runtime": runtime_value
                }
            ],
            "warnings": warnings,
            "next_cursor": null
        }))
    }
}

fn main() {
    let mut stdout_noise_on_start = false;
    let mut stderr_flood = false;
    let mut plugin_id = "nexora.example.package-sample".to_owned();

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--fault=stdout-noise" => stdout_noise_on_start = true,
            "--fault=stderr-flood" => stderr_flood = true,
            "--fault=spoof-id" => plugin_id = "nexora.spoofed.other".to_owned(),
            _ => {}
        }
    }

    if stdout_noise_on_start {
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        let _ = handle.write_all(b"DEBUG stray stdout log before handshake\n");
        let _ = handle.flush();
    }

    let handler = Arc::new(PackageSamplePlugin {
        plugin_id,
        stderr_flood,
    });
    let config = SessionConfig {
        diagnostic_sink: Arc::new(StderrDiagnosticSink),
        ..Default::default()
    };

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    if let Err(err) = run_session(stdin.lock(), stdout, handler, config) {
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        let _ = writeln!(handle, "sample-plugin session error: {err}");
        std::process::exit(1);
    }
}
