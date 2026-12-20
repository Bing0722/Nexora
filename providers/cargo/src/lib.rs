//! Nexora Cargo 全局二进制包管理 Provider（`nexora.provider-cargo`）。
//!
//! - 只读能力：`provider.cargo.list`（解析 `.crates2.json`）、`provider.cargo.outdated`（`cargo search --limit 1`）。
//! - 写操作：`provider.cargo.install`、`provider.cargo.uninstall`、`provider.cargo.upgrade`
//!   均强制要求 `confirmed: true`、严格校验 crate 名与版本规范、直接调用 `cargo`（禁止拼接 shell）。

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
pub const PLUGIN_ID: &str = "nexora.provider-cargo";
/// Cargo 全局包枚举服务标识。
pub const SERVICE_PROVIDER_CARGO_LIST: &str = "provider.cargo.list";
/// Cargo 全局包可升级版本检查服务标识。
pub const SERVICE_PROVIDER_CARGO_OUTDATED: &str = "provider.cargo.outdated";
/// Cargo 全局包安装服务标识（需显式确认）。
pub const SERVICE_PROVIDER_CARGO_INSTALL: &str = "provider.cargo.install";
/// Cargo 全局包卸载服务标识（需显式确认）。
pub const SERVICE_PROVIDER_CARGO_UNINSTALL: &str = "provider.cargo.uninstall";
/// Cargo 全局包升级服务标识（需显式确认）。
pub const SERVICE_PROVIDER_CARGO_UPGRADE: &str = "provider.cargo.upgrade";

const MAX_CRATES2_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CMD_OUTPUT_BYTES: u64 = 512 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const OUTDATED_TOTAL_BUDGET: Duration = Duration::from_secs(20);
const MUTATION_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Cargo 提供者运行时可热更新配置（代理与用户自定义目录）。
#[derive(Clone, Debug, Default)]
pub struct CargoRuntimeConfig {
    /// 可选 HTTP/HTTPS/SOCKS5 代理地址（仅注入子进程环境变量）。
    pub proxy: Option<String>,
    /// 用户显式指定的额外 `CARGO_HOME` 或 `bin` 目录列表。
    pub custom_dirs: Vec<String>,
}

/// Cargo 命令执行器契约（便于无副作用测试替换）。
pub trait CargoCommandRunner: Send + Sync + 'static {
    /// 读取指定 `cargo` 可执行文件的版本（不含前缀 `cargo `）。
    fn version(&self, cargo_bin: &Path) -> Option<String>;

    /// 查询指定 crate 在索引中的最新版本。
    fn latest_version(
        &self,
        cargo_bin: &Path,
        crate_name: &str,
        timeout: Duration,
    ) -> Result<Option<String>, String>;

    /// 执行受确认的 Cargo 全局写操作（`install` / `uninstall` / `upgrade`）。
    fn run_mutation(
        &self,
        cargo_bin: &Path,
        cargo_home: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String>;
}

/// 空执行器（默认用于纯文件系统测试，避免触发任何真实 `cargo` 子进程）。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopCargoRunner;

impl CargoCommandRunner for NoopCargoRunner {
    fn version(&self, _cargo_bin: &Path) -> Option<String> {
        None
    }

    fn latest_version(
        &self,
        _cargo_bin: &Path,
        _crate_name: &str,
        _timeout: Duration,
    ) -> Result<Option<String>, String> {
        Err("当前模式未启用实时 cargo 命令执行器".to_owned())
    }

    fn run_mutation(
        &self,
        _cargo_bin: &Path,
        _cargo_home: Option<&Path>,
        _args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        Err("当前模式未启用实时 cargo 命令执行器".to_owned())
    }
}

/// 直接调用系统 `cargo` 的执行器（不经 shell 拼接、Windows 隐藏控制台窗口）。
#[derive(Clone, Debug, Default)]
pub struct SystemCargoRunner {
    config: Arc<RwLock<CargoRuntimeConfig>>,
}

impl SystemCargoRunner {
    fn with_config(config: Arc<RwLock<CargoRuntimeConfig>>) -> Self {
        Self { config }
    }

    fn execute(
        &self,
        cargo_bin: &Path,
        cargo_home: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<(Option<i32>, String, String), String> {
        let proxy = self.config.read().ok().and_then(|cfg| cfg.proxy.clone());
        let mut cmd = Command::new(cargo_bin);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(home) = cargo_home {
            cmd.env("CARGO_HOME", home);
        }
        if let Some(proxy_url) = proxy {
            for key in [
                "CARGO_HTTP_PROXY",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "http_proxy",
                "https_proxy",
            ] {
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
            .map_err(|err| format!("无法启动 cargo：{err}"))?;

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
                            "cargo 命令执行超时，请手动确认实际状态（禁止自动重试）".to_owned()
                        );
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("等待 cargo 退出失败：{err}"));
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

impl CargoCommandRunner for SystemCargoRunner {
    fn version(&self, cargo_bin: &Path) -> Option<String> {
        let args = vec!["--version".to_owned()];
        let (code, stdout, _) = self.execute(cargo_bin, None, &args, PROBE_TIMEOUT).ok()?;
        if code != Some(0) {
            return None;
        }
        parse_cargo_version_line(&stdout)
    }

    fn latest_version(
        &self,
        cargo_bin: &Path,
        crate_name: &str,
        timeout: Duration,
    ) -> Result<Option<String>, String> {
        validate_crate_name(crate_name).map_err(|err| err.to_string())?;
        let args = vec![
            "search".to_owned(),
            "--limit".to_owned(),
            "1".to_owned(),
            "--".to_owned(),
            crate_name.to_owned(),
        ];
        let (code, stdout, stderr) = self.execute(cargo_bin, None, &args, timeout)?;
        if code != Some(0) {
            return Err(summarize_command_error(&stderr, &stdout, code));
        }
        Ok(parse_cargo_search_latest(&stdout, crate_name))
    }

    fn run_mutation(
        &self,
        cargo_bin: &Path,
        cargo_home: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        let (code, stdout, stderr) = self.execute(cargo_bin, cargo_home, args, timeout)?;
        if code == Some(0) {
            let line = stderr
                .lines()
                .chain(stdout.lines())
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
        .unwrap_or_else(|| format!("cargo 退出码 {:?}", code))
}

fn parse_cargo_version_line(raw: &str) -> Option<String> {
    let line = raw.lines().find(|l| !l.trim().is_empty())?.trim();
    let rest = line.strip_prefix("cargo ")?;
    let token = rest.split_whitespace().next()?;
    let core = token.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if [major, minor, patch]
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(token.to_owned())
}

fn parse_cargo_search_latest(stdout: &str, crate_name: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some((name, rest)) = trimmed.split_once('=') else {
            continue;
        };
        if name.trim() != crate_name {
            continue;
        }
        let rest = rest.trim();
        if let Some(quoted) = rest.strip_prefix('"')
            && let Some(end) = quoted.find('"')
        {
            let ver = &quoted[..end];
            if !ver.is_empty() {
                return Some(ver.to_owned());
            }
        }
    }
    None
}

/// Cargo 全局包管理 Provider。
#[derive(Clone)]
pub struct CargoProviderPlugin {
    runner: Arc<dyn CargoCommandRunner>,
    scan_common_roots: bool,
    config: Arc<RwLock<CargoRuntimeConfig>>,
}

impl Default for CargoProviderPlugin {
    fn default() -> Self {
        Self {
            runner: Arc::new(NoopCargoRunner),
            scan_common_roots: false,
            config: Arc::new(RwLock::new(CargoRuntimeConfig::default())),
        }
    }
}

impl CargoProviderPlugin {
    /// 创建启用真实 [`SystemCargoRunner`] 并扫描常见目录的 Cargo Provider。
    pub fn system() -> Self {
        let config = Arc::new(RwLock::new(CargoRuntimeConfig::default()));
        Self {
            runner: Arc::new(SystemCargoRunner::with_config(Arc::clone(&config))),
            scan_common_roots: true,
            config,
        }
    }

    /// 创建使用自定义 [`CargoCommandRunner`] 的 Cargo Provider（保持测试隔离）。
    pub fn with_runner(runner: Arc<dyn CargoCommandRunner>) -> Self {
        Self {
            runner,
            scan_common_roots: false,
            config: Arc::new(RwLock::new(CargoRuntimeConfig::default())),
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
struct DiscoveredCargoHome {
    id: String,
    label: String,
    cargo_version: Option<String>,
    cargo_bin: Option<PathBuf>,
    cargo_home: PathBuf,
    bin_dir: PathBuf,
    path_index: Option<u64>,
    active: bool,
    source: String,
}

#[derive(Clone, Debug)]
struct InstalledCrate {
    name: String,
    version: String,
    source_desc: Option<String>,
    is_registry: bool,
    bins: Vec<String>,
}

impl PluginHandler for CargoProviderPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_CARGO_LIST.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec!["env.path.resolve".to_owned()],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_CARGO_OUTDATED.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec!["env.path.resolve".to_owned()],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_CARGO_INSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_CARGO_UNINSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_CARGO_UPGRADE.to_owned(),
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
            SERVICE_PROVIDER_CARGO_LIST => self.handle_list(ctx),
            SERVICE_PROVIDER_CARGO_OUTDATED => self.handle_outdated(ctx, &params.input),
            SERVICE_PROVIDER_CARGO_INSTALL => self.handle_install(&params.input),
            SERVICE_PROVIDER_CARGO_UNINSTALL => self.handle_uninstall(&params.input),
            SERVICE_PROVIDER_CARGO_UPGRADE => self.handle_upgrade(&params.input),
            _ => Err(RpcError::service_unavailable(params.service)),
        }
    }
}

impl CargoProviderPlugin {
    fn discover_installations(
        &self,
        ctx: &PluginContext,
    ) -> Result<(Vec<DiscoveredCargoHome>, Vec<String>), RpcError> {
        let mut warnings = Vec::new();
        let mut seen_warnings = HashSet::new();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut by_home: HashMap<String, DiscoveredCargoHome> = HashMap::new();
        let mut used_ids = HashSet::new();
        let mut env_service_available = false;

        let mut upsert = |cargo_home: PathBuf,
                          cargo_bin: Option<PathBuf>,
                          path_index: Option<u64>,
                          active: bool,
                          source: &str| {
            let key = normalize_path_key(&cargo_home);
            if let Some(existing) = by_home.get_mut(&key) {
                existing.active |= active;
                if existing.cargo_bin.is_none() {
                    existing.cargo_bin = cargo_bin;
                }
                existing.path_index = match (existing.path_index, path_index) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                return;
            }
            let cargo_version = cargo_bin
                .as_deref()
                .and_then(|bin| self.runner.version(bin));
            let bin_dir = {
                let candidate = cargo_home.join("bin");
                if candidate.is_dir() {
                    candidate
                } else {
                    cargo_home.clone()
                }
            };
            let label = match cargo_version.as_deref() {
                Some(ver) => format!("Cargo {ver}"),
                None if source == "custom" => "Cargo (自定义)".to_owned(),
                None => "Cargo".to_owned(),
            };
            let idx = by_home.len();
            let base = if source == "custom" {
                "cargo:custom".to_owned()
            } else {
                format!("cargo:{}", cargo_version.as_deref().unwrap_or("default"))
            };
            let id = make_unique_id(&base, idx, &mut used_ids);
            by_home.insert(
                key,
                DiscoveredCargoHome {
                    id,
                    label,
                    cargo_version,
                    cargo_bin,
                    cargo_home,
                    bin_dir,
                    path_index,
                    active,
                    source: source.to_owned(),
                },
            );
        };

        match ctx.invoke_service("env.path.resolve", "^1.0", json!({ "names": ["cargo"] })) {
            Ok(val) => {
                env_service_available = true;
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        if entry.get("name").and_then(Value::as_str) != Some("cargo") {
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
                        let dir = Path::new(dir_raw);
                        let home = derive_cargo_home_from_bin_dir(dir, self.scan_common_roots);
                        upsert(
                            home,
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
            for home in discover_common_cargo_homes() {
                let bin = find_cargo_executable(&home);
                upsert(home, bin, None, false, "discovered");
            }
        }

        let custom_dirs = self
            .config
            .read()
            .map(|c| c.custom_dirs.clone())
            .unwrap_or_default();
        for raw_dir in custom_dirs {
            let dir = PathBuf::from(raw_dir.trim());
            if let Some(home) = resolve_custom_cargo_home(&dir) {
                let bin = find_cargo_executable(&home);
                upsert(home, bin, None, false, "custom");
            }
        }

        if !env_service_available && by_home.is_empty() {
            return Err(RpcError::service_unavailable(SERVICE_PROVIDER_CARGO_LIST));
        }

        let mut list: Vec<DiscoveredCargoHome> = by_home.into_values().collect();
        list.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok((list, warnings))
    }

    fn handle_list(&self, ctx: &PluginContext) -> Result<Value, RpcError> {
        let (homes, warnings) = self.discover_installations(ctx)?;
        let mut installations = Vec::new();
        let mut rows = Vec::new();
        let mut used_row_ids = HashSet::new();

        for (root_idx, home) in homes.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let crates = read_crates2_file(&home.cargo_home.join(".crates2.json"));
            let cargo_bin_json = match home.cargo_bin.as_ref() {
                Some(bin) => Value::String(bin.to_string_lossy().into_owned()),
                None => Value::Null,
            };
            let runtime_label = match home.cargo_version.as_deref() {
                Some(ver) => format!("cargo@{ver}"),
                None => "cargo".to_owned(),
            };

            installations.push(json!({
                "id": home.id,
                "provider": "cargo",
                "label": home.label,
                "node_version": Value::Null,
                "node_bin": Value::Null,
                "npm_bin": cargo_bin_json.clone(),
                "prefix": home.cargo_home.to_string_lossy().into_owned(),
                "global_node_modules": home.bin_dir.to_string_lossy().into_owned(),
                "path_index": home.path_index,
                "active": home.active,
                "source": home.source,
                "package_count": crates.len()
            }));

            for pkg in crates {
                let row_id = make_unique_id(
                    &format!("cargo:global:{}:{}", home.id, pkg.name),
                    root_idx,
                    &mut used_row_ids,
                );
                let install_path = pkg
                    .bins
                    .first()
                    .map(|b| home.bin_dir.join(b))
                    .unwrap_or_else(|| home.bin_dir.clone());
                rows.push(json!({
                    "id": row_id,
                    "name": pkg.name,
                    "version": pkg.version,
                    "source": "cargo",
                    "runtime": runtime_label.clone(),
                    "runtime_id": home.id.clone(),
                    "installation_id": home.id.clone(),
                    "npm_bin": cargo_bin_json.clone(),
                    "install_path": install_path.to_string_lossy().into_owned(),
                    "description": pkg.source_desc,
                    "license": Value::Null,
                    "homepage": Value::Null,
                    "bins": pkg.bins,
                    "attribution": "matched",
                    "path_index": home.path_index,
                    "active": home.active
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
        let (homes, mut warnings) = self.discover_installations(ctx)?;
        let mut updates = Vec::new();
        let deadline = Instant::now() + OUTDATED_TOTAL_BUDGET;

        for home in homes {
            if let Some(target) = filter_id
                && home.id != target
            {
                continue;
            }
            let Some(ref cargo_bin) = home.cargo_bin else {
                continue;
            };
            let crates = read_crates2_file(&home.cargo_home.join(".crates2.json"));
            for pkg in crates {
                if !pkg.is_registry {
                    continue;
                }
                if ctx.is_cancelled() {
                    return Err(RpcError::cancelled(None));
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    warnings.push("outdated_timeout".to_owned());
                    break;
                }
                match self
                    .runner
                    .latest_version(cargo_bin, &pkg.name, rem.min(SEARCH_TIMEOUT))
                {
                    Ok(Some(latest)) if latest != pkg.version => {
                        updates.push(json!({
                            "installation_id": home.id,
                            "name": pkg.name,
                            "current": pkg.version,
                            "wanted": Value::Null,
                            "latest": latest
                        }));
                    }
                    Ok(_) => {}
                    Err(_) => {
                        warnings.push("outdated_check_failed".to_owned());
                    }
                }
            }
        }

        warnings.sort();
        warnings.dedup();
        Ok(json!({ "updates": updates, "warnings": warnings }))
    }

    fn handle_install(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let cargo_bin = require_cargo_bin(input)?;
        let raw_spec = input
            .get("spec")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少包规范 spec", Some("spec".into())))?;
        let (name, version) = validate_crate_spec(raw_spec)?;
        let mut args = vec!["install".to_owned()];
        if let Some(ver) = version {
            args.push("--version".to_owned());
            args.push(ver.to_owned());
        }
        args.push("--".to_owned());
        args.push(name.to_owned());
        let summary = self
            .runner
            .run_mutation(&cargo_bin, None, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }

    fn handle_upgrade(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let cargo_bin = require_cargo_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少包名 name", Some("name".into())))?;
        validate_crate_name(name)?;
        let target_version = input
            .get("target_version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(ver) = target_version {
            validate_version(ver)?;
        }
        let mut args = vec!["install".to_owned(), "--force".to_owned()];
        if let Some(ver) = target_version {
            args.push("--version".to_owned());
            args.push(ver.to_owned());
        }
        args.push("--".to_owned());
        args.push(name.to_owned());
        let summary = self
            .runner
            .run_mutation(&cargo_bin, None, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }

    fn handle_uninstall(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let cargo_bin = require_cargo_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少包名 name", Some("name".into())))?;
        validate_crate_name(name)?;
        let args = vec!["uninstall".to_owned(), "--".to_owned(), name.to_owned()];
        let summary = self
            .runner
            .run_mutation(&cargo_bin, None, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }
}

fn require_confirmed(input: &Value) -> Result<(), RpcError> {
    if input.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(RpcError::permission_denied(
            Some("cargo".to_owned()),
            "写操作需要用户显式确认 (confirmed=true)",
        ));
    }
    Ok(())
}

fn require_cargo_bin(input: &Value) -> Result<PathBuf, RpcError> {
    let raw = input
        .get("cargo_bin")
        .or_else(|| input.get("npm_bin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            RpcError::invalid_params("缺少 cargo 可执行文件路径", Some("cargo_bin".into()))
        })?;
    Ok(PathBuf::from(raw))
}

/// 严格校验 crate 名称（字母开头，仅含 ASCII 字母、数字、`-`、`_`，最长 64 字符）。
pub fn validate_crate_name(name: &str) -> Result<(), RpcError> {
    if name.is_empty() || name.len() > 64 {
        return Err(RpcError::invalid_params(
            "crate 名称长度非法",
            Some("name".into()),
        ));
    }
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|b| b.is_ascii_alphabetic()) {
        return Err(RpcError::invalid_params(
            "crate 名称必须以英文字母开头",
            Some("name".into()),
        ));
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(RpcError::invalid_params(
            "crate 名称含非法字符",
            Some("name".into()),
        ));
    }
    Ok(())
}

fn validate_version(ver: &str) -> Result<(), RpcError> {
    if ver.is_empty()
        || ver.len() > 64
        || ver.starts_with('-')
        || !ver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
    {
        return Err(RpcError::invalid_params(
            "版本号含非法字符",
            Some("version".into()),
        ));
    }
    Ok(())
}

/// 校验安装规范（`name` 或 `name@version`）。
pub fn validate_crate_spec(spec: &str) -> Result<(&str, Option<&str>), RpcError> {
    if spec.starts_with('-') || spec.contains("..") || spec.contains(':') {
        return Err(RpcError::invalid_params(
            "禁止传递选项、协议地址或路径跳转",
            Some("spec".into()),
        ));
    }
    match spec.split_once('@') {
        Some((name, ver)) => {
            validate_crate_name(name)?;
            validate_version(ver)?;
            Ok((name, Some(ver)))
        }
        None => {
            validate_crate_name(spec)?;
            Ok((spec, None))
        }
    }
}

fn derive_cargo_home_from_bin_dir(dir: &Path, allow_env: bool) -> PathBuf {
    let is_bin = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
    if is_bin && let Some(parent) = dir.parent() {
        return parent.to_path_buf();
    }
    if allow_env
        && let Some(env_home) = std::env::var_os("CARGO_HOME")
        && !env_home.is_empty()
    {
        return PathBuf::from(env_home);
    }
    dir.to_path_buf()
}

fn discover_common_cargo_homes() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if !p.as_os_str().is_empty() && p.is_dir() && seen.insert(normalize_path_key(&p)) {
            out.push(p);
        }
    };
    if let Some(home) = std::env::var_os("CARGO_HOME") {
        push(PathBuf::from(home));
    }
    #[cfg(windows)]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        push(PathBuf::from(profile).join(".cargo"));
    }
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME") {
        push(PathBuf::from(home).join(".cargo"));
    }
    out
}

fn resolve_custom_cargo_home(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    if dir.join(".crates2.json").is_file() || find_cargo_executable(dir).is_some() {
        return Some(dir.to_path_buf());
    }
    let is_bin = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
    if is_bin && let Some(parent) = dir.parent() {
        return Some(parent.to_path_buf());
    }
    None
}

fn find_cargo_executable(cargo_home: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["cargo.exe", "cargo"];
    #[cfg(not(windows))]
    let names = ["cargo"];
    for base in [cargo_home.join("bin"), cargo_home.to_path_buf()] {
        for name in names {
            let p = base.join(name);
            if fs::metadata(&p).is_ok_and(|m| m.is_file()) {
                return Some(p);
            }
        }
    }
    None
}

fn read_crates2_file(path: &Path) -> Vec<InstalledCrate> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > MAX_CRATES2_BYTES {
        return Vec::new();
    }
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_crates2_json(&content)
}

fn parse_crates2_json(raw: &str) -> Vec<InstalledCrate> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(installs) = value.get("installs").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, entry) in installs {
        let mut parts = key.splitn(3, ' ');
        let (Some(name), Some(version)) = (parts.next(), parts.next()) else {
            continue;
        };
        let source_raw = parts.next().unwrap_or("").trim();
        let is_registry = source_raw.starts_with("(registry+");
        let source_desc = if source_raw.contains("crates.io-index") {
            Some("crates.io".to_owned())
        } else if source_raw.starts_with("(git+") {
            Some("git".to_owned())
        } else if source_raw.starts_with("(path+") {
            Some("local path".to_owned())
        } else if !source_raw.is_empty() {
            Some(
                source_raw
                    .trim_matches(['(', ')'])
                    .chars()
                    .take(80)
                    .collect(),
            )
        } else {
            None
        };
        let bins = entry
            .get("bins")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(InstalledCrate {
            name: name.to_owned(),
            version: version.to_owned(),
            source_desc,
            is_registry,
            bins,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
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
    fn validates_crate_names_specs_and_parses_crates2_json() {
        assert!(validate_crate_spec("ripgrep").is_ok());
        assert_eq!(
            validate_crate_spec("cargo-binstall@1.19.1").unwrap(),
            ("cargo-binstall", Some("1.19.1"))
        );
        for bad in [
            "",
            "-foo",
            "123abc",
            "foo && calc",
            "../evil",
            "path:./local",
            "foo@--force",
        ] {
            assert!(validate_crate_spec(bad).is_err(), "应拒绝非法规范：{bad}");
        }

        let sample = r#"{
          "installs": {
            "cargo-update 20.0.0 (registry+https://github.com/rust-lang/crates.io-index)": {
              "bins": ["cargo-install-update.exe", "cargo-install-update-config.exe"]
            },
            "my-local 0.1.0 (path+file:///D:/dev/my-local)": {
              "bins": ["my-local.exe"]
            }
          }
        }"#;
        let parsed = parse_crates2_json(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "cargo-update");
        assert_eq!(parsed[0].version, "20.0.0");
        assert!(parsed[0].is_registry);
        assert_eq!(parsed[0].source_desc.as_deref(), Some("crates.io"));
        assert_eq!(parsed[1].name, "my-local");
        assert!(!parsed[1].is_registry);
        assert_eq!(parsed[1].source_desc.as_deref(), Some("local path"));
    }

    #[test]
    fn parses_cargo_version_and_search_latest_line() {
        assert_eq!(
            parse_cargo_version_line("cargo 1.100.1 (3acc79c0c 2026-11-05)\n"),
            Some("1.100.1".to_owned())
        );
        assert_eq!(parse_cargo_version_line("not cargo"), None);

        let search_out = "cargo-binstall = \"1.20.0\"    # Binary installation for rust projects\n";
        assert_eq!(
            parse_cargo_search_latest(search_out, "cargo-binstall"),
            Some("1.20.0".to_owned())
        );
        assert_eq!(parse_cargo_search_latest(search_out, "cargo-bin"), None);
    }

    #[test]
    fn custom_dir_resolves_cargo_home_and_updates_runtime_config() {
        let dir = std::env::temp_dir().join(format!("nexora-cargo-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(dir.join(".crates2.json"), r#"{"installs":{}}"#).unwrap();

        assert_eq!(resolve_custom_cargo_home(&dir), Some(dir.clone()));
        assert_eq!(resolve_custom_cargo_home(&bin), Some(dir.clone()));

        let plugin = CargoProviderPlugin::default();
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
