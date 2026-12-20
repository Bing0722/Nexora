//! Nexora vcpkg 软件包管理 Provider（`nexora.provider-vcpkg`）。
//!
//! - 只读能力：`provider.vcpkg.list`（纯文件解析 `installed/vcpkg/status` 与 `ports/*/vcpkg.json`，
//!   绝不触发 `vcpkg` 自动下载工具）、`provider.vcpkg.outdated`（对比已装版本与本地 port 清单版本）。
//! - 写操作：`provider.vcpkg.install`、`provider.vcpkg.uninstall`、`provider.vcpkg.upgrade`
//!   均强制要求 `confirmed: true`、严格校验 port 规范、直接调用 `vcpkg`（禁止拼接 shell）。

use nexora_sdk::nexora_protocol::{
    ErrorCode, PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams,
    UI_SCHEMA_VERSION,
};
use nexora_sdk::{PluginContext, PluginHandler, PluginMetadata};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// 插件稳定标识。
pub const PLUGIN_ID: &str = "nexora.provider-vcpkg";
/// vcpkg 包枚举服务标识。
pub const SERVICE_PROVIDER_VCPKG_LIST: &str = "provider.vcpkg.list";
/// vcpkg 可升级版本检查服务标识。
pub const SERVICE_PROVIDER_VCPKG_OUTDATED: &str = "provider.vcpkg.outdated";
/// vcpkg 安装服务标识（需显式确认）。
pub const SERVICE_PROVIDER_VCPKG_INSTALL: &str = "provider.vcpkg.install";
/// vcpkg 卸载服务标识（需显式确认）。
pub const SERVICE_PROVIDER_VCPKG_UNINSTALL: &str = "provider.vcpkg.uninstall";
/// vcpkg 升级服务标识（需显式确认）。
pub const SERVICE_PROVIDER_VCPKG_UPGRADE: &str = "provider.vcpkg.upgrade";

const MAX_STATUS_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PORT_JSON_BYTES: u64 = 256 * 1024;
const MAX_CMD_OUTPUT_BYTES: u64 = 512 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const MUTATION_TIMEOUT: Duration = Duration::from_secs(300);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// vcpkg 提供者运行时可热更新配置（代理与用户自定义目录）。
#[derive(Clone, Debug, Default)]
pub struct VcpkgRuntimeConfig {
    /// 可选 HTTP/HTTPS/SOCKS5 代理地址（仅注入子进程环境变量）。
    pub proxy: Option<String>,
    /// 用户显式指定的额外 `VCPKG_ROOT` 或 `installed` 目录列表。
    pub custom_dirs: Vec<String>,
}

/// vcpkg 命令执行器契约（便于无副作用测试替换）。
pub trait VcpkgCommandRunner: Send + Sync + 'static {
    /// 读取指定 `vcpkg` 可执行文件的版本标识。
    fn version(&self, vcpkg_bin: &Path) -> Option<String>;

    /// 执行受确认的 vcpkg 写操作（`install` / `upgrade --no-dry-run` / `remove`）。
    fn run_mutation(
        &self,
        vcpkg_bin: &Path,
        vcpkg_root: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String>;
}

/// 空执行器（默认用于纯文件系统测试，避免触发任何真实 `vcpkg` 子进程）。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopVcpkgRunner;

impl VcpkgCommandRunner for NoopVcpkgRunner {
    fn version(&self, _vcpkg_bin: &Path) -> Option<String> {
        None
    }

    fn run_mutation(
        &self,
        _vcpkg_bin: &Path,
        _vcpkg_root: Option<&Path>,
        _args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        Err("当前模式未启用实时 vcpkg 命令执行器".to_owned())
    }
}

/// 直接调用系统 `vcpkg` 的执行器（不经 shell 拼接、Windows 隐藏控制台窗口）。
#[derive(Clone, Debug, Default)]
pub struct SystemVcpkgRunner {
    config: Arc<RwLock<VcpkgRuntimeConfig>>,
}

impl SystemVcpkgRunner {
    fn with_config(config: Arc<RwLock<VcpkgRuntimeConfig>>) -> Self {
        Self { config }
    }

    fn execute(
        &self,
        vcpkg_bin: &Path,
        vcpkg_root: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<(Option<i32>, String, String), String> {
        let proxy = self.config.read().ok().and_then(|cfg| cfg.proxy.clone());
        let mut cmd = Command::new(vcpkg_bin);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(root) = vcpkg_root {
            cmd.env("VCPKG_ROOT", root);
        }
        if let Some(proxy_url) = proxy {
            for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
                cmd.env(key, &proxy_url);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("无法启动 vcpkg：{err}"))?;

        let stdout_handle = child.stdout.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.take(MAX_CMD_OUTPUT_BYTES).read_to_end(&mut buf);
                String::from_utf8_lossy(&buf).into_owned()
            })
        });
        let stderr_handle = child.stderr.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.take(MAX_CMD_OUTPUT_BYTES).read_to_end(&mut buf);
                String::from_utf8_lossy(&buf).into_owned()
            })
        });

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(
                            "vcpkg 命令执行超时，请手动确认实际状态（禁止自动重试）".to_owned()
                        );
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("等待 vcpkg 退出失败：{err}"));
                }
            }
        };

        let stdout = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        Ok((status.code(), stdout, stderr))
    }
}

impl VcpkgCommandRunner for SystemVcpkgRunner {
    fn version(&self, vcpkg_bin: &Path) -> Option<String> {
        let args = vec!["version".to_owned()];
        let (code, stdout, _) = self.execute(vcpkg_bin, None, &args, PROBE_TIMEOUT).ok()?;
        if code != Some(0) {
            return None;
        }
        parse_vcpkg_version_line(&stdout)
    }

    fn run_mutation(
        &self,
        vcpkg_bin: &Path,
        vcpkg_root: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        let (code, stdout, stderr) = self.execute(vcpkg_bin, vcpkg_root, args, timeout)?;
        if code == Some(0) {
            let line = stdout
                .lines()
                .chain(stderr.lines())
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("completed")
                .trim();
            Ok(line.chars().take(200).collect())
        } else {
            Err(summarize_command_error(&stderr, &stdout, code))
        }
    }
}

fn summarize_command_error(stderr: &str, stdout: &str, code: Option<i32>) -> String {
    let pick = |text: &str| {
        text.lines()
            .map(str::trim)
            .find(|line| line.starts_with("error:") || !line.is_empty())
            .map(|line| line.chars().take(240).collect::<String>())
    };
    pick(stderr)
        .or_else(|| pick(stdout))
        .unwrap_or_else(|| format!("vcpkg 退出码 {:?}", code))
}

fn parse_vcpkg_version_line(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("vcpkg package management program version ") {
            let token = rest.split_whitespace().next()?;
            if token.len() >= 10
                && token.as_bytes()[4] == b'-'
                && token.as_bytes()[7] == b'-'
                && token[..4].bytes().all(|b| b.is_ascii_digit())
            {
                return Some(token[..10].to_owned());
            }
            return Some(token.chars().take(24).collect());
        }
    }
    None
}

/// vcpkg 软件包管理 Provider。
#[derive(Clone)]
pub struct VcpkgProviderPlugin {
    runner: Arc<dyn VcpkgCommandRunner>,
    scan_common_roots: bool,
    config: Arc<RwLock<VcpkgRuntimeConfig>>,
}

impl Default for VcpkgProviderPlugin {
    fn default() -> Self {
        Self {
            runner: Arc::new(NoopVcpkgRunner),
            scan_common_roots: false,
            config: Arc::new(RwLock::new(VcpkgRuntimeConfig::default())),
        }
    }
}

impl VcpkgProviderPlugin {
    /// 创建启用真实 [`SystemVcpkgRunner`] 并扫描常见目录的 vcpkg Provider。
    pub fn system() -> Self {
        let config = Arc::new(RwLock::new(VcpkgRuntimeConfig::default()));
        Self {
            runner: Arc::new(SystemVcpkgRunner::with_config(Arc::clone(&config))),
            scan_common_roots: true,
            config,
        }
    }

    /// 创建使用自定义 [`VcpkgCommandRunner`] 的 vcpkg Provider（保持测试隔离）。
    pub fn with_runner(runner: Arc<dyn VcpkgCommandRunner>) -> Self {
        Self {
            runner,
            scan_common_roots: false,
            config: Arc::new(RwLock::new(VcpkgRuntimeConfig::default())),
        }
    }

    /// 热更新代理地址与用户指定的额外目录列表。
    pub fn update_runtime_config(&self, proxy: Option<String>, custom_dirs: Vec<String>) {
        if let Ok(mut cfg) = self.config.write() {
            cfg.proxy = proxy;
            cfg.custom_dirs = custom_dirs;
        }
    }
}

#[derive(Clone, Debug)]
struct DiscoveredVcpkgRoot {
    id: String,
    label: String,
    vcpkg_bin: Option<PathBuf>,
    vcpkg_root: PathBuf,
    installed_dir: PathBuf,
    path_index: Option<u64>,
    active: bool,
    source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstalledPort {
    package: String,
    triplet: String,
    version: String,
    description: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct PortManifestMeta {
    latest_version: Option<String>,
    description: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
}

impl PluginHandler for VcpkgProviderPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_VCPKG_LIST.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec!["env.path.resolve".to_owned()],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_VCPKG_OUTDATED.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec!["env.path.resolve".to_owned()],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_VCPKG_INSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_VCPKG_UNINSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_VCPKG_UPGRADE.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
            ],
        }
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        match params.service.as_str() {
            SERVICE_PROVIDER_VCPKG_LIST => self.handle_list(ctx),
            SERVICE_PROVIDER_VCPKG_OUTDATED => self.handle_outdated(ctx, &params.input),
            SERVICE_PROVIDER_VCPKG_INSTALL => self.handle_install(&params.input),
            SERVICE_PROVIDER_VCPKG_UNINSTALL => self.handle_uninstall(&params.input),
            SERVICE_PROVIDER_VCPKG_UPGRADE => self.handle_upgrade(&params.input),
            _ => Err(RpcError::service_unavailable(params.service)),
        }
    }
}

impl VcpkgProviderPlugin {
    fn discover_installations(
        &self,
        ctx: &PluginContext,
    ) -> Result<(Vec<DiscoveredVcpkgRoot>, Vec<String>), RpcError> {
        let mut warnings = Vec::new();
        let mut seen_warnings = HashSet::new();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut by_root: HashMap<String, DiscoveredVcpkgRoot> = HashMap::new();
        let mut used_ids = HashSet::new();
        let mut env_service_available = false;

        let mut upsert = |vcpkg_root: PathBuf,
                          vcpkg_bin: Option<PathBuf>,
                          path_index: Option<u64>,
                          active: bool,
                          source: &str| {
            let key = normalize_path_key(&vcpkg_root);
            if let Some(existing) = by_root.get_mut(&key) {
                existing.active |= active;
                if existing.vcpkg_bin.is_none() {
                    existing.vcpkg_bin = vcpkg_bin;
                }
                existing.path_index = match (existing.path_index, path_index) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                return;
            }
            let vcpkg_version = vcpkg_bin
                .as_deref()
                .and_then(|bin| self.runner.version(bin));
            let installed_dir = {
                let candidate = vcpkg_root.join("installed");
                if candidate.is_dir() {
                    candidate
                } else {
                    vcpkg_root.clone()
                }
            };
            let label = match vcpkg_version.as_deref() {
                Some(ver) => format!("vcpkg {ver}"),
                None if source == "custom" => "vcpkg (自定义)".to_owned(),
                None => "vcpkg".to_owned(),
            };
            let idx = by_root.len();
            let base = if source == "custom" {
                "vcpkg:custom".to_owned()
            } else {
                format!("vcpkg:{}", vcpkg_version.as_deref().unwrap_or("default"))
            };
            let id = make_unique_id(&base, idx, &mut used_ids);
            by_root.insert(
                key,
                DiscoveredVcpkgRoot {
                    id,
                    label,
                    vcpkg_bin,
                    vcpkg_root,
                    installed_dir,
                    path_index,
                    active,
                    source: source.to_owned(),
                },
            );
        };

        match ctx.invoke_service("env.path.resolve", "^1.0", json!({ "names": ["vcpkg"] })) {
            Ok(val) => {
                env_service_available = true;
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        if entry.get("name").and_then(Value::as_str) != Some("vcpkg") {
                            continue;
                        }
                        let Some(path_raw) = entry.get("path").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(dir_raw) = entry.get("dir").and_then(Value::as_str) else {
                            continue;
                        };
                        let path_index = entry.get("path_index").and_then(Value::as_u64);
                        let active = entry
                            .get("active")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        upsert(
                            PathBuf::from(dir_raw),
                            Some(PathBuf::from(path_raw)),
                            path_index,
                            active,
                            "path",
                        );
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("env_unavailable");
            }
            Err(err) => return Err(err),
        }

        if self.scan_common_roots {
            for root in discover_common_vcpkg_roots() {
                let bin = find_vcpkg_executable(&root);
                upsert(root, bin, None, false, "discovered");
            }
        }

        let custom_dirs = self
            .config
            .read()
            .map(|c| c.custom_dirs.clone())
            .unwrap_or_default();
        for raw_dir in custom_dirs {
            let dir = PathBuf::from(raw_dir.trim());
            if let Some(root) = resolve_custom_vcpkg_root(&dir) {
                let bin = find_vcpkg_executable(&root);
                upsert(root, bin, None, false, "custom");
            }
        }

        if !env_service_available && by_root.is_empty() {
            return Err(RpcError::service_unavailable(SERVICE_PROVIDER_VCPKG_LIST));
        }

        let mut list: Vec<DiscoveredVcpkgRoot> = by_root.into_values().collect();
        list.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok((list, warnings))
    }

    fn handle_list(&self, ctx: &PluginContext) -> Result<Value, RpcError> {
        let (roots, warnings) = self.discover_installations(ctx)?;
        let mut installations = Vec::new();
        let mut rows = Vec::new();
        let mut used_row_ids = HashSet::new();

        for (root_idx, root) in roots.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let status_path = root
                .vcpkg_root
                .join("installed")
                .join("vcpkg")
                .join("status");
            let ports = read_vcpkg_status_file(&status_path);
            let vcpkg_bin_json = match root.vcpkg_bin.as_ref() {
                Some(bin) => Value::String(bin.to_string_lossy().into_owned()),
                None => Value::Null,
            };

            installations.push(json!({
                "id": root.id,
                "provider": "vcpkg",
                "label": root.label,
                "node_version": Value::Null,
                "node_bin": Value::Null,
                "npm_bin": vcpkg_bin_json.clone(),
                "prefix": root.vcpkg_root.to_string_lossy().into_owned(),
                "global_node_modules": root.installed_dir.to_string_lossy().into_owned(),
                "path_index": root.path_index,
                "active": root.active,
                "source": root.source,
                "package_count": ports.len()
            }));

            for port in ports {
                let meta = read_port_manifest(&root.vcpkg_root, &port.package);
                let full_name = format!("{}:{}", port.package, port.triplet);
                let row_id = make_unique_id(
                    &format!("vcpkg:global:{}:{full_name}", root.id),
                    root_idx,
                    &mut used_row_ids,
                );
                let triplet_dir = root.vcpkg_root.join("installed").join(&port.triplet);
                let install_path = if triplet_dir.is_dir() {
                    triplet_dir
                } else {
                    root.installed_dir.clone()
                };
                rows.push(json!({
                    "id": row_id,
                    "name": full_name,
                    "version": port.version,
                    "source": "vcpkg",
                    "runtime": port.triplet,
                    "runtime_id": root.id.clone(),
                    "installation_id": root.id.clone(),
                    "npm_bin": vcpkg_bin_json.clone(),
                    "install_path": install_path.to_string_lossy().into_owned(),
                    "description": meta.description.or(port.description),
                    "license": meta.license,
                    "homepage": meta.homepage,
                    "bins": [],
                    "attribution": "matched",
                    "path_index": root.path_index,
                    "active": root.active
                }));
            }
        }

        rows.sort_by(|a, b| {
            let ap = a["path_index"].as_u64().unwrap_or(u64::MAX);
            let bp = b["path_index"].as_u64().unwrap_or(u64::MAX);
            ap.cmp(&bp).then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["name"].as_str().unwrap_or(""))
            })
        });

        Ok(json!({
            "rows": rows,
            "installations": installations,
            "warnings": warnings,
            "next_cursor": null
        }))
    }

    fn handle_outdated(&self, ctx: &PluginContext, input: &Value) -> Result<Value, RpcError> {
        let filter_id = input
            .get("installation_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let (roots, warnings) = self.discover_installations(ctx)?;
        let mut updates = Vec::new();

        for root in roots {
            if let Some(target) = filter_id
                && root.id != target
            {
                continue;
            }
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let status_path = root
                .vcpkg_root
                .join("installed")
                .join("vcpkg")
                .join("status");
            let ports = read_vcpkg_status_file(&status_path);
            for port in ports {
                let meta = read_port_manifest(&root.vcpkg_root, &port.package);
                if let Some(latest) = meta.latest_version
                    && latest != port.version
                {
                    updates.push(json!({
                        "installation_id": root.id,
                        "name": format!("{}:{}", port.package, port.triplet),
                        "current": port.version,
                        "wanted": Value::Null,
                        "latest": latest
                    }));
                }
            }
        }

        Ok(json!({ "updates": updates, "warnings": warnings }))
    }

    fn handle_install(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let vcpkg_bin = require_vcpkg_bin(input)?;
        let spec = input
            .get("spec")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少 port 规范 spec", Some("spec".into())))?;
        validate_vcpkg_spec(spec)?;
        let vcpkg_root = vcpkg_bin.parent();
        let args = vec!["install".to_owned(), spec.to_owned()];
        let summary = self
            .runner
            .run_mutation(&vcpkg_bin, vcpkg_root, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }

    fn handle_upgrade(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let vcpkg_bin = require_vcpkg_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少 port 名称 name", Some("name".into())))?;
        validate_vcpkg_spec(name)?;
        let vcpkg_root = vcpkg_bin.parent();
        let args = vec!["upgrade".to_owned(), "--no-dry-run".to_owned()];
        let summary = self
            .runner
            .run_mutation(&vcpkg_bin, vcpkg_root, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }

    fn handle_uninstall(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let vcpkg_bin = require_vcpkg_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少 port 名称 name", Some("name".into())))?;
        validate_vcpkg_spec(name)?;
        let vcpkg_root = vcpkg_bin.parent();
        let args = vec!["remove".to_owned(), name.to_owned()];
        let summary = self
            .runner
            .run_mutation(&vcpkg_bin, vcpkg_root, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }
}

fn require_confirmed(input: &Value) -> Result<(), RpcError> {
    if input.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(RpcError::permission_denied(
            Some("vcpkg".to_owned()),
            "写操作需要用户显式确认 (confirmed=true)",
        ));
    }
    Ok(())
}

fn require_vcpkg_bin(input: &Value) -> Result<PathBuf, RpcError> {
    let raw = input
        .get("vcpkg_bin")
        .or_else(|| input.get("npm_bin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            RpcError::invalid_params("缺少 vcpkg 可执行文件路径", Some("vcpkg_bin".into()))
        })?;
    Ok(PathBuf::from(raw))
}

/// 严格校验 vcpkg port 规范（`name`、`name:triplet` 或 `name[feat1,feat2]:triplet`）。
pub fn validate_vcpkg_spec(spec: &str) -> Result<(), RpcError> {
    if spec.is_empty()
        || spec.len() > 128
        || spec.starts_with('-')
        || spec.contains("..")
        || spec.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(RpcError::invalid_params(
            "vcpkg port 规范非法",
            Some("spec".into()),
        ));
    }
    let (pkg_and_features, triplet) = match spec.split_once(':') {
        Some((left, right)) => (left, Some(right)),
        None => (spec, None),
    };
    if let Some(t) = triplet
        && (t.is_empty() || !is_vcpkg_ident(t))
    {
        return Err(RpcError::invalid_params(
            "vcpkg triplet 非法",
            Some("spec".into()),
        ));
    }
    if let Some((pkg, rest)) = pkg_and_features.split_once('[') {
        let Some(features) = rest.strip_suffix(']') else {
            return Err(RpcError::invalid_params(
                "vcpkg features 语法非法",
                Some("spec".into()),
            ));
        };
        if !is_vcpkg_ident(pkg) || features.is_empty() {
            return Err(RpcError::invalid_params(
                "vcpkg port 名称或 features 非法",
                Some("spec".into()),
            ));
        }
        if !features.split(',').all(is_vcpkg_ident) {
            return Err(RpcError::invalid_params(
                "vcpkg feature 名称非法",
                Some("spec".into()),
            ));
        }
    } else if !is_vcpkg_ident(pkg_and_features) {
        return Err(RpcError::invalid_params(
            "vcpkg port 名称非法",
            Some("spec".into()),
        ));
    }
    Ok(())
}

fn is_vcpkg_ident(seg: &str) -> bool {
    !seg.is_empty()
        && !seg.starts_with('-')
        && seg.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
}

fn discover_common_vcpkg_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if !p.as_os_str().is_empty() && is_vcpkg_root(&p) && seen.insert(normalize_path_key(&p)) {
            out.push(p);
        }
    };
    if let Some(root) = std::env::var_os("VCPKG_ROOT") {
        push(PathBuf::from(root));
    }
    #[cfg(windows)]
    {
        for fixed in [r"C:\vcpkg", r"D:\vcpkg", r"D:\Tools\vcpkg"] {
            push(PathBuf::from(fixed));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            push(PathBuf::from(profile).join("vcpkg"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            push(PathBuf::from(local).join("vcpkg"));
        }
    }
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME") {
        push(PathBuf::from(home).join("vcpkg"));
    }
    out
}

fn is_vcpkg_root(dir: &Path) -> bool {
    dir.is_dir()
        && (dir.join(".vcpkg-root").exists()
            || find_vcpkg_executable(dir).is_some()
            || dir.join("installed").join("vcpkg").join("status").is_file())
}

fn resolve_custom_vcpkg_root(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    if is_vcpkg_root(dir) {
        return Some(dir.to_path_buf());
    }
    if dir.join("vcpkg").join("status").is_file()
        && let Some(parent) = dir.parent()
    {
        return Some(parent.to_path_buf());
    }
    None
}

fn find_vcpkg_executable(root: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["vcpkg.exe", "vcpkg"];
    #[cfg(not(windows))]
    let names = ["vcpkg"];
    names
        .iter()
        .map(|name| root.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file()))
}

fn read_vcpkg_status_file(path: &Path) -> Vec<InstalledPort> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > MAX_STATUS_BYTES {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_vcpkg_status(&raw)
}

fn parse_vcpkg_status(raw: &str) -> Vec<InstalledPort> {
    let mut ports = Vec::new();
    let normalized = raw.replace("\r\n", "\n");
    for stanza in normalized.split("\n\n") {
        let mut package: Option<String> = None;
        let mut version: Option<String> = None;
        let mut port_version: u64 = 0;
        let mut triplet: Option<String> = None;
        let mut status: Option<String> = None;
        let mut description: Option<String> = None;
        let mut has_feature = false;

        for line in stanza.lines() {
            let Some((key, val)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim();
            let val = val.trim();
            match key {
                "Package" => package = Some(val.to_owned()),
                "Version" => version = Some(val.to_owned()),
                "Port-Version" => port_version = val.parse::<u64>().unwrap_or(0),
                "Architecture" => triplet = Some(val.to_owned()),
                "Status" => status = Some(val.to_owned()),
                "Feature" => has_feature = true,
                "Description" if !val.is_empty() => {
                    description = Some(val.chars().take(240).collect());
                }
                _ => {}
            }
        }

        if has_feature {
            continue;
        }
        let is_installed = status
            .as_deref()
            .is_some_and(|s| s.split_whitespace().any(|tok| tok == "installed"));
        if !is_installed {
            continue;
        }
        let (Some(package), Some(ver), Some(triplet)) = (package, version, triplet) else {
            continue;
        };
        let formatted_ver = if port_version > 0 {
            format!("{ver}#{port_version}")
        } else {
            ver
        };
        ports.push(InstalledPort {
            package,
            triplet,
            version: formatted_ver,
            description,
        });
    }
    ports.sort_by(|a, b| {
        a.package
            .cmp(&b.package)
            .then_with(|| a.triplet.cmp(&b.triplet))
    });
    ports
}

fn read_port_manifest(vcpkg_root: &Path, package: &str) -> PortManifestMeta {
    let manifest_path = vcpkg_root.join("ports").join(package).join("vcpkg.json");
    let Ok(meta) = fs::metadata(&manifest_path) else {
        return PortManifestMeta::default();
    };
    if !meta.is_file() || meta.len() > MAX_PORT_JSON_BYTES {
        return PortManifestMeta::default();
    }
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return PortManifestMeta::default();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return PortManifestMeta::default();
    };
    let base_ver = val
        .get("version")
        .or_else(|| val.get("version-semver"))
        .or_else(|| val.get("version-date"))
        .or_else(|| val.get("version-string"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let port_ver = val.get("port-version").and_then(Value::as_u64).unwrap_or(0);
    let latest_version = base_ver.map(|v| {
        if port_ver > 0 {
            format!("{v}#{port_ver}")
        } else {
            v.to_owned()
        }
    });
    let description = match val.get("description") {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            Some(s.trim().chars().take(240).collect())
        }
        Some(Value::Array(arr)) => arr
            .first()
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(240).collect()),
        _ => None,
    };
    let license = val
        .get("license")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect());
    let homepage = val
        .get("homepage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(|s| s.chars().take(200).collect());

    PortManifestMeta {
        latest_version,
        description,
        license,
        homepage,
    }
}

fn make_unique_id(base: &str, idx: usize, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let with_idx = format!("{base}:{idx}");
    if used.insert(with_idx.clone()) {
        return with_idx;
    }
    let mut suffix = 2usize;
    loop {
        let cand = format!("{with_idx}:{suffix}");
        if used.insert(cand.clone()) {
            return cand;
        }
        suffix += 1;
    }
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vcpkg_status_stanzas_skips_features_and_reads_port_manifest() {
        let raw = "\
Package: fmt\n\
Version: 12.1.0\n\
Port-Version: 2\n\
Architecture: x64-windows\n\
Status: install ok installed\n\
Description: Formatting library\n\
\n\
Package: fmt\n\
Feature: extra\n\
Architecture: x64-windows\n\
Status: install ok installed\n\
\n\
Package: removed-pkg\n\
Version: 1.0.0\n\
Architecture: x64-windows\n\
Status: deinstall ok config-files\n";
        let ports = parse_vcpkg_status(raw);
        assert_eq!(ports.len(), 1);
        assert_eq!(ports[0].package, "fmt");
        assert_eq!(ports[0].triplet, "x64-windows");
        assert_eq!(ports[0].version, "12.1.0#2");

        let dir = std::env::temp_dir().join(format!("nexora-vcpkg-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let fmt_dir = dir.join("ports").join("fmt");
        fs::create_dir_all(&fmt_dir).unwrap();
        fs::write(
            fmt_dir.join("vcpkg.json"),
            r#"{"name":"fmt","version":"12.2.1","port-version":1,"license":"MIT","homepage":"https://github.com/fmtlib/fmt","description":["Fast formatting"]}"#,
        )
        .unwrap();
        let meta = read_port_manifest(&dir, "fmt");
        assert_eq!(meta.latest_version.as_deref(), Some("12.2.1#1"));
        assert_eq!(meta.license.as_deref(), Some("MIT"));
        assert_eq!(meta.description.as_deref(), Some("Fast formatting"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_vcpkg_specs_and_version_line() {
        assert!(validate_vcpkg_spec("fmt").is_ok());
        assert!(validate_vcpkg_spec("fmt:x64-windows").is_ok());
        assert!(validate_vcpkg_spec("boost-asio[ssl,core]:x64-windows").is_ok());
        for bad in [
            "",
            "-x",
            "Fmt",
            "fmt:X64",
            "fmt[ssl",
            "fmt && calc",
            "../evil",
        ] {
            assert!(validate_vcpkg_spec(bad).is_err(), "应拒绝非法 spec：{bad}");
        }
        assert_eq!(
            parse_vcpkg_version_line(
                "vcpkg package management program version 2026-10-29-139f2e53438b\n"
            ),
            Some("2026-10-29".to_owned())
        );
    }

    #[test]
    fn custom_dir_resolves_vcpkg_root_and_updates_runtime_config() {
        let dir = std::env::temp_dir().join(format!("nexora-vcpkg-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let installed = dir.join("installed").join("vcpkg");
        fs::create_dir_all(&installed).unwrap();
        fs::write(installed.join("status"), "").unwrap();

        assert_eq!(resolve_custom_vcpkg_root(&dir), Some(dir.clone()));
        assert_eq!(
            resolve_custom_vcpkg_root(&dir.join("installed")),
            Some(dir.clone())
        );

        let plugin = VcpkgProviderPlugin::default();
        plugin.update_runtime_config(
            Some("http://127.0.0.1:7890".to_owned()),
            vec![dir.to_string_lossy().into_owned()],
        );
        let cfg = plugin.config.read().unwrap();
        assert_eq!(cfg.proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(cfg.custom_dirs.len(), 1);
        drop(cfg);

        let _ = fs::remove_dir_all(&dir);
    }
}
