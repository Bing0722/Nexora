//! Nexora pnpm 全局包管理 Provider（`nexora.provider-pnpm`）。
//!
//! - 只读能力：`provider.pnpm.list`、`provider.pnpm.outdated`。
//! - 写操作：`provider.pnpm.install`、`provider.pnpm.uninstall`、`provider.pnpm.upgrade`
//!   均强制要求 `confirmed: true`、严格校验包名与版本规范、直接调用可执行文件（禁止拼接 shell）。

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
pub const PLUGIN_ID: &str = "nexora.provider-pnpm";
/// pnpm 全局包枚举服务标识。
pub const SERVICE_PROVIDER_PNPM_LIST: &str = "provider.pnpm.list";
/// pnpm 全局包可升级版本检查服务标识。
pub const SERVICE_PROVIDER_PNPM_OUTDATED: &str = "provider.pnpm.outdated";
/// pnpm 全局包安装服务标识（需显式确认）。
pub const SERVICE_PROVIDER_PNPM_INSTALL: &str = "provider.pnpm.install";
/// pnpm 全局包卸载服务标识（需显式确认）。
pub const SERVICE_PROVIDER_PNPM_UNINSTALL: &str = "provider.pnpm.uninstall";
/// pnpm 全局包升级服务标识（需显式确认）。
pub const SERVICE_PROVIDER_PNPM_UPGRADE: &str = "provider.pnpm.upgrade";

const MAX_PACKAGE_JSON_BYTES: u64 = 256 * 1024;
const MAX_CMD_OUTPUT_BYTES: u64 = 512 * 1024;
const MAX_PACKAGE_NAME_LEN: usize = 214;
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const OUTDATED_TIMEOUT: Duration = Duration::from_secs(20);
const MUTATION_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// pnpm 命令执行器契约（便于无副作用测试替换）。
pub trait PnpmCommandRunner: Send + Sync + 'static {
    /// 读取指定 `pnpm` 可执行文件的版本（不含前导 `v`）。
    fn version(&self, pnpm_bin: &Path) -> Option<String>;

    /// 查询指定 `pnpm` 对应的全局 `node_modules` 根目录（如 `%LOCALAPPDATA%\pnpm\global\5\node_modules`）。
    fn global_root(&self, pnpm_bin: &Path) -> Option<PathBuf>;

    /// 执行 `pnpm outdated -g --format json`，返回解析后的 JSON 值。
    fn outdated_json(&self, pnpm_bin: &Path, timeout: Duration) -> Result<Value, String>;

    /// 执行受确认的 pnpm 全局写操作（`add -g` / `remove -g`）。
    fn run_mutation(
        &self,
        pnpm_bin: &Path,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String>;
}

/// 空执行器（默认用于纯文件系统测试，避免触发任何真实 `pnpm` 子进程）。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopPnpmRunner;

impl PnpmCommandRunner for NoopPnpmRunner {
    fn version(&self, _pnpm_bin: &Path) -> Option<String> {
        None
    }

    fn global_root(&self, _pnpm_bin: &Path) -> Option<PathBuf> {
        None
    }

    fn outdated_json(&self, _pnpm_bin: &Path, _timeout: Duration) -> Result<Value, String> {
        Err("当前模式未启用实时 pnpm 命令执行器".to_owned())
    }

    fn run_mutation(
        &self,
        _pnpm_bin: &Path,
        _args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        Err("当前模式未启用实时 pnpm 命令执行器".to_owned())
    }
}

/// pnpm 提供者运行时可热更新配置（代理与用户自定义目录）。
#[derive(Clone, Debug, Default)]
pub struct PnpmRuntimeConfig {
    /// 可选 HTTP/HTTPS/SOCKS5 代理地址（仅注入子进程环境变量）。
    pub proxy: Option<String>,
    /// 用户显式指定的额外 pnpm 目录列表。
    pub custom_dirs: Vec<String>,
}

/// 直接调用系统 `pnpm` 的执行器（不经 shell 拼接、Windows 隐藏控制台窗口）。
#[derive(Clone, Debug, Default)]
pub struct SystemPnpmRunner {
    config: Arc<RwLock<PnpmRuntimeConfig>>,
}

impl SystemPnpmRunner {
    fn with_config(config: Arc<RwLock<PnpmRuntimeConfig>>) -> Self {
        Self { config }
    }

    fn build_command(pnpm_bin: &Path, args: &[String], proxy: Option<&str>) -> Command {
        let mut cmd = if cfg!(windows)
            && pnpm_bin
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        {
            // 若命中 .cmd 包装器，优先检查同级无后缀原生二进制或通过 cmd.exe /C 安全传递参数。
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(pnpm_bin);
            c
        } else {
            Command::new(pnpm_bin)
        };
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(proxy_url) = proxy {
            for key in [
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "http_proxy",
                "https_proxy",
                "npm_config_proxy",
                "npm_config_https_proxy",
            ] {
                cmd.env(key, proxy_url);
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    }

    fn execute(
        &self,
        pnpm_bin: &Path,
        args: &[String],
        timeout: Duration,
    ) -> Result<(Option<i32>, String, String), String> {
        let proxy = self.config.read().ok().and_then(|cfg| cfg.proxy.clone());
        let mut cmd = Self::build_command(pnpm_bin, args, proxy.as_deref());
        let mut child = cmd.spawn().map_err(|err| format!("无法启动 pnpm：{err}"))?;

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
                            "pnpm 命令执行超时，请手动确认实际状态（禁止自动重试）".to_owned()
                        );
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("等待 pnpm 退出失败：{err}"));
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

impl PnpmCommandRunner for SystemPnpmRunner {
    fn version(&self, pnpm_bin: &Path) -> Option<String> {
        let args = vec!["--version".to_owned()];
        let (code, stdout, _) = self.execute(pnpm_bin, &args, PROBE_TIMEOUT).ok()?;
        if code != Some(0) {
            return None;
        }
        parse_semver_line(&stdout)
    }

    fn global_root(&self, pnpm_bin: &Path) -> Option<PathBuf> {
        let args = vec!["root".to_owned(), "-g".to_owned()];
        let (code, stdout, _) = self.execute(pnpm_bin, &args, PROBE_TIMEOUT).ok()?;
        if code != Some(0) {
            return None;
        }
        let trimmed = stdout.lines().rev().find(|l| !l.trim().is_empty())?.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }

    fn outdated_json(&self, pnpm_bin: &Path, timeout: Duration) -> Result<Value, String> {
        let args = vec![
            "outdated".to_owned(),
            "-g".to_owned(),
            "--format".to_owned(),
            "json".to_owned(),
        ];
        let (code, stdout, stderr) = self.execute(pnpm_bin, &args, timeout)?;
        // pnpm outdated 在存在可升级包时按约定返回退出码 1。
        if !matches!(code, Some(0) | Some(1)) {
            return Err(summarize_command_error(&stderr, &stdout, code));
        }
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str::<Value>(trimmed)
            .map_err(|err| format!("解析 pnpm outdated 输出失败：{err}"))
    }

    fn run_mutation(
        &self,
        pnpm_bin: &Path,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        let (code, stdout, stderr) = self.execute(pnpm_bin, args, timeout)?;
        if code == Some(0) {
            let line = stdout
                .lines()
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

fn parse_semver_line(raw: &str) -> Option<String> {
    let line = raw.lines().find(|l| !l.trim().is_empty())?.trim();
    let without_v = line.strip_prefix('v').unwrap_or(line);
    let core = without_v.split(['-', '+']).next()?;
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
    Some(without_v.to_owned())
}

fn summarize_command_error(stderr: &str, stdout: &str, code: Option<i32>) -> String {
    let pick = |text: &str| {
        text.lines()
            .map(str::trim)
            .find(|line| line.contains("ERR_PNPM") || line.contains("ERR!") || !line.is_empty())
            .map(|line| line.chars().take(240).collect::<String>())
    };
    pick(stderr)
        .or_else(|| pick(stdout))
        .unwrap_or_else(|| format!("pnpm 退出码 {:?}", code))
}

/// pnpm 全局包管理 Provider。
#[derive(Clone)]
pub struct PnpmProviderPlugin {
    runner: Arc<dyn PnpmCommandRunner>,
    scan_common_roots: bool,
    config: Arc<RwLock<PnpmRuntimeConfig>>,
}

impl Default for PnpmProviderPlugin {
    fn default() -> Self {
        Self {
            runner: Arc::new(NoopPnpmRunner),
            scan_common_roots: false,
            config: Arc::new(RwLock::new(PnpmRuntimeConfig::default())),
        }
    }
}

impl PnpmProviderPlugin {
    /// 创建启用真实 [`SystemPnpmRunner`] 并扫描常见目录的 pnpm Provider。
    pub fn system() -> Self {
        let config = Arc::new(RwLock::new(PnpmRuntimeConfig::default()));
        Self {
            runner: Arc::new(SystemPnpmRunner::with_config(Arc::clone(&config))),
            scan_common_roots: true,
            config,
        }
    }

    /// 创建使用自定义 [`PnpmCommandRunner`] 的 pnpm Provider（保持测试隔离，不扫描本机常见目录）。
    pub fn with_runner(runner: Arc<dyn PnpmCommandRunner>) -> Self {
        Self {
            runner,
            scan_common_roots: false,
            config: Arc::new(RwLock::new(PnpmRuntimeConfig::default())),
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
struct PnpmCandidate {
    pnpm_bin: PathBuf,
    path_index: Option<u64>,
    active: bool,
    source: String,
}

#[derive(Clone, Debug)]
struct DiscoveredInstallation {
    id: String,
    label: String,
    pnpm_version: Option<String>,
    node_version: Option<String>,
    node_bin: Option<String>,
    pnpm_bin: String,
    prefix: PathBuf,
    global_node_modules: PathBuf,
    path_index: Option<u64>,
    active: bool,
    source: String,
}

#[derive(Clone, Debug)]
struct ScannedPackage {
    name: String,
    version: Option<String>,
    install_path: String,
    description: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    bins: Vec<String>,
}

#[derive(Clone, Debug)]
struct CollectedRow {
    sort_path_index: u64,
    name: String,
    version: Option<String>,
    value: Value,
}

impl PluginHandler for PnpmProviderPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_PNPM_LIST.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec![
                        "env.path.resolve".to_owned(),
                        "runtime.node.list".to_owned(),
                    ],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_PNPM_OUTDATED.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec![
                        "env.path.resolve".to_owned(),
                        "runtime.node.list".to_owned(),
                    ],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_PNPM_INSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_PNPM_UNINSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_PNPM_UPGRADE.to_owned(),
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
            SERVICE_PROVIDER_PNPM_LIST => self.handle_list(ctx),
            SERVICE_PROVIDER_PNPM_OUTDATED => self.handle_outdated(ctx, &params.input),
            SERVICE_PROVIDER_PNPM_INSTALL => self.handle_install(&params.input),
            SERVICE_PROVIDER_PNPM_UNINSTALL => self.handle_uninstall(&params.input),
            SERVICE_PROVIDER_PNPM_UPGRADE => self.handle_upgrade(&params.input),
            _ => Err(RpcError::service_unavailable(params.service)),
        }
    }
}

impl PnpmProviderPlugin {
    fn discover_installations(
        &self,
        ctx: &PluginContext,
    ) -> Result<(Vec<DiscoveredInstallation>, Vec<String>), RpcError> {
        let mut warnings = Vec::new();
        let mut seen_warnings = HashSet::new();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut active_node_ver: Option<String> = None;
        let mut active_node_bin: Option<String> = None;
        match ctx.invoke_service("runtime.node.list", "^1.0", json!({})) {
            Ok(val) => {
                if let Some(runtimes) = val.get("runtimes").and_then(Value::as_array) {
                    let chosen = runtimes
                        .iter()
                        .find(|r| r.get("active").and_then(Value::as_bool) == Some(true))
                        .or_else(|| runtimes.first());
                    if let Some(rt) = chosen {
                        active_node_ver = rt
                            .get("version")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);
                        active_node_bin = rt
                            .get("node_bin")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("runtime_unavailable");
            }
            Err(err) => return Err(err),
        }

        let mut candidates = Vec::new();
        let mut seen_dirs = HashSet::new();
        let mut env_service_available = false;

        match ctx.invoke_service("env.path.resolve", "^1.0", json!({ "names": ["pnpm"] })) {
            Ok(val) => {
                env_service_available = true;
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        if entry.get("name").and_then(Value::as_str) != Some("pnpm") {
                            continue;
                        }
                        let Some(path_raw) = entry.get("path").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(dir_raw) = entry.get("dir").and_then(Value::as_str) else {
                            continue;
                        };
                        let dir_key = normalize_path_key(Path::new(dir_raw));
                        if !seen_dirs.insert(dir_key) {
                            continue;
                        }
                        let path_index = entry.get("path_index").and_then(Value::as_u64);
                        let active = entry
                            .get("active")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        candidates.push(PnpmCandidate {
                            pnpm_bin: PathBuf::from(path_raw),
                            path_index,
                            active,
                            source: "path".to_owned(),
                        });
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("env_unavailable");
            }
            Err(err) => return Err(err),
        }

        if self.scan_common_roots {
            for dir in discover_common_pnpm_dirs() {
                let dir_key = normalize_path_key(&dir);
                if seen_dirs.contains(&dir_key) {
                    continue;
                }
                if let Some(pnpm_bin) = find_pnpm_executable(&dir) {
                    seen_dirs.insert(dir_key);
                    candidates.push(PnpmCandidate {
                        pnpm_bin,
                        path_index: None,
                        active: false,
                        source: "discovered".to_owned(),
                    });
                }
            }
        }

        let custom_dirs = self
            .config
            .read()
            .map(|c| c.custom_dirs.clone())
            .unwrap_or_default();
        let mut custom_direct_roots: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        for raw_dir in custom_dirs {
            let dir = PathBuf::from(raw_dir.trim());
            if !dir.is_dir() {
                continue;
            }
            let dir_key = normalize_path_key(&dir);
            if let Some(pnpm_bin) = find_pnpm_executable(&dir) {
                if seen_dirs.insert(dir_key) {
                    candidates.push(PnpmCandidate {
                        pnpm_bin,
                        path_index: None,
                        active: false,
                        source: "custom".to_owned(),
                    });
                }
            } else if let Some(nm_path) = resolve_custom_pnpm_modules_dir(&dir) {
                custom_direct_roots.push((nm_path, None));
            }
        }

        if !env_service_available && candidates.is_empty() && custom_direct_roots.is_empty() {
            return Err(RpcError::service_unavailable(SERVICE_PROVIDER_PNPM_LIST));
        }

        let mut by_root: HashMap<String, DiscoveredInstallation> = HashMap::new();
        let mut used_ids = HashSet::new();
        for (idx, cand) in candidates.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let Some(global_nm) = self.runner.global_root(&cand.pnpm_bin) else {
                continue;
            };
            let root_key = normalize_path_key(&global_nm);
            if let Some(existing) = by_root.get_mut(&root_key) {
                existing.active |= cand.active;
                existing.path_index = match (existing.path_index, cand.path_index) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                continue;
            }
            let pnpm_version = self.runner.version(&cand.pnpm_bin);
            let prefix = global_nm
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| global_nm.clone());
            let label = match pnpm_version.as_deref() {
                Some(ver) => format!("pnpm {ver}"),
                None => "pnpm".to_owned(),
            };
            let id = make_unique_installation_id(pnpm_version.as_deref(), idx, &mut used_ids);
            by_root.insert(
                root_key,
                DiscoveredInstallation {
                    id,
                    label,
                    pnpm_version,
                    node_version: active_node_ver.clone(),
                    node_bin: active_node_bin.clone(),
                    pnpm_bin: cand.pnpm_bin.to_string_lossy().into_owned(),
                    prefix,
                    global_node_modules: global_nm,
                    path_index: cand.path_index,
                    active: cand.active,
                    source: cand.source,
                },
            );
        }

        for (idx, (global_nm, pnpm_bin)) in custom_direct_roots.into_iter().enumerate() {
            let root_key = normalize_path_key(&global_nm);
            if by_root.contains_key(&root_key) {
                continue;
            }
            let prefix = global_nm
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| global_nm.clone());
            let id = make_unique_installation_id(Some("custom"), idx, &mut used_ids);
            by_root.insert(
                root_key,
                DiscoveredInstallation {
                    id,
                    label: "pnpm (自定义)".to_owned(),
                    pnpm_version: None,
                    node_version: active_node_ver.clone(),
                    node_bin: active_node_bin.clone(),
                    pnpm_bin: pnpm_bin
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    prefix,
                    global_node_modules: global_nm,
                    path_index: None,
                    active: false,
                    source: "custom".to_owned(),
                },
            );
        }

        let mut list: Vec<DiscoveredInstallation> = by_root.into_values().collect();
        list.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok((list, warnings))
    }

    fn handle_list(&self, ctx: &PluginContext) -> Result<Value, RpcError> {
        let (discovered, mut warnings) = self.discover_installations(ctx)?;
        let mut seen_warnings: HashSet<String> = warnings.iter().cloned().collect();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut used_ids = HashSet::new();
        let mut collected = Vec::new();
        let mut installations = Vec::new();

        for (root_idx, inst) in discovered.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let (packages, had_skipped_meta) =
                scan_pnpm_node_modules_dir(&inst.global_node_modules, ctx)?;
            if had_skipped_meta {
                push_warning("package_metadata_skipped");
            }

            let runtime_label = match inst.pnpm_version.as_deref() {
                Some(ver) => Value::String(format!("pnpm@{ver}")),
                None => Value::String("pnpm".to_owned()),
            };
            let runtime_id = Value::String(inst.id.clone());

            let pnpm_bin_json = if !inst.pnpm_bin.is_empty() {
                Value::String(inst.pnpm_bin.clone())
            } else {
                Value::Null
            };
            installations.push(json!({
                "id": inst.id,
                "provider": "pnpm",
                "label": inst.label,
                "node_version": inst.node_version,
                "node_bin": inst.node_bin,
                "npm_bin": pnpm_bin_json.clone(),
                "prefix": inst.prefix.to_string_lossy().into_owned(),
                "global_node_modules": inst.global_node_modules.to_string_lossy().into_owned(),
                "path_index": inst.path_index,
                "active": inst.active,
                "source": inst.source,
                "package_count": packages.len()
            }));

            for pkg in packages {
                let id = make_unique_row_id(&inst.id, &pkg.name, root_idx, &mut used_ids);
                let version_val = pkg
                    .version
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null);
                let row = json!({
                    "id": id,
                    "name": pkg.name,
                    "version": version_val,
                    "source": "pnpm",
                    "runtime": runtime_label.clone(),
                    "runtime_id": runtime_id.clone(),
                    "installation_id": inst.id.clone(),
                    "npm_bin": pnpm_bin_json.clone(),
                    "install_path": pkg.install_path,
                    "description": pkg.description,
                    "license": pkg.license,
                    "homepage": pkg.homepage,
                    "bins": pkg.bins,
                    "attribution": "matched",
                    "path_index": inst.path_index,
                    "active": inst.active
                });
                collected.push(CollectedRow {
                    sort_path_index: inst.path_index.unwrap_or(u64::MAX),
                    name: pkg.name,
                    version: pkg.version,
                    value: row,
                });
            }
        }

        collected.sort_by(|a, b| {
            a.sort_path_index
                .cmp(&b.sort_path_index)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| {
                    a.version
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b.version.as_deref().unwrap_or(""))
                })
        });

        let rows: Vec<Value> = collected.into_iter().map(|item| item.value).collect();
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

        let (installations, mut warnings) = self.discover_installations(ctx)?;
        let mut updates = Vec::new();
        let mut checked_bins = HashSet::new();

        for inst in installations {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            if let Some(target) = filter_id
                && inst.id != target
            {
                continue;
            }
            // pnpm 全局目录尚未创建 package.json 时表示 0 个全局包，避免误报 ERR_PNPM_NO_IMPORTER_MANIFEST_FOUND。
            if !inst.prefix.join("package.json").is_file() {
                continue;
            }
            let pnpm_path = PathBuf::from(&inst.pnpm_bin);
            let bin_key = normalize_path_key(&pnpm_path);
            if !checked_bins.insert(bin_key) {
                continue;
            }
            match self.runner.outdated_json(&pnpm_path, OUTDATED_TIMEOUT) {
                Ok(Value::Object(map)) => {
                    for (name, meta) in map {
                        let current = meta
                            .get("current")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let wanted = meta
                            .get("wanted")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let latest = meta
                            .get("latest")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if latest.is_some() {
                            updates.push(json!({
                                "installation_id": inst.id.clone(),
                                "name": name,
                                "current": current,
                                "wanted": wanted,
                                "latest": latest
                            }));
                        }
                    }
                }
                Ok(_) => warnings.push(format!("outdated_invalid_output:{}", inst.id)),
                Err(reason) => warnings.push(format!("outdated_failed:{}:{reason}", inst.id)),
            }
        }

        Ok(json!({
            "updates": updates,
            "warnings": warnings
        }))
    }

    fn handle_install(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmation(SERVICE_PROVIDER_PNPM_INSTALL, input)?;
        let pnpm_bin = require_existing_pnpm_bin(input)?;
        let spec = input
            .get("spec")
            .or_else(|| input.get("name"))
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("缺少安装包名称 spec", Some("spec".into())))?;
        validate_package_spec(spec)?;

        let args = vec![
            "add".to_owned(),
            "-g".to_owned(),
            "--".to_owned(),
            spec.to_owned(),
        ];
        let summary = self
            .runner
            .run_mutation(&pnpm_bin, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({
            "ok": true,
            "action": "install",
            "target": spec,
            "summary": summary
        }))
    }

    fn handle_uninstall(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmation(SERVICE_PROVIDER_PNPM_UNINSTALL, input)?;
        let pnpm_bin = require_existing_pnpm_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("缺少待卸载包名 name", Some("name".into())))?;
        validate_package_name(name)?;

        let args = vec![
            "remove".to_owned(),
            "-g".to_owned(),
            "--".to_owned(),
            name.to_owned(),
        ];
        let summary = self
            .runner
            .run_mutation(&pnpm_bin, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({
            "ok": true,
            "action": "uninstall",
            "target": name,
            "summary": summary
        }))
    }

    fn handle_upgrade(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmation(SERVICE_PROVIDER_PNPM_UPGRADE, input)?;
        let pnpm_bin = require_existing_pnpm_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("缺少待升级包名 name", Some("name".into())))?;
        validate_package_name(name)?;

        let target_spec = match input
            .get("target_version")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            Some(ver) => {
                let combined = format!("{name}@{ver}");
                validate_package_spec(&combined)?;
                combined
            }
            None => format!("{name}@latest"),
        };

        let args = vec![
            "add".to_owned(),
            "-g".to_owned(),
            "--".to_owned(),
            target_spec.clone(),
        ];
        let summary = self
            .runner
            .run_mutation(&pnpm_bin, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({
            "ok": true,
            "action": "upgrade",
            "target": target_spec,
            "summary": summary
        }))
    }
}

fn require_confirmation(service: &str, input: &Value) -> Result<(), RpcError> {
    if input.get("confirmed").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(RpcError::permission_denied(
            Some(service.to_owned()),
            "写操作必须先经用户显式确认",
        ))
    }
}

fn require_existing_pnpm_bin(input: &Value) -> Result<PathBuf, RpcError> {
    let raw = input
        .get("pnpm_bin")
        .or_else(|| input.get("npm_bin"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            RpcError::invalid_params("缺少目标 pnpm 可执行文件路径", Some("pnpm_bin".into()))
        })?;
    let path = PathBuf::from(raw);
    if !fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return Err(RpcError::invalid_params(
            "指定的 pnpm 可执行文件不存在",
            Some("pnpm_bin".into()),
        ));
    }
    Ok(path)
}

/// 严格校验 pnpm 包名（支持 `@scope/name`，拒绝选项前缀、空白与 shell 元字符）。
pub fn validate_package_name(name: &str) -> Result<(), RpcError> {
    if name.is_empty() || name.len() > MAX_PACKAGE_NAME_LEN {
        return Err(RpcError::invalid_params(
            "包名长度非法",
            Some("name".into()),
        ));
    }
    if name.starts_with('-') || name.starts_with('.') || name.contains("..") {
        return Err(RpcError::invalid_params(
            "包名禁止以连字符/点开头或包含路径跳转",
            Some("name".into()),
        ));
    }
    if let Some(rest) = name.strip_prefix('@') {
        let Some((scope, pkg)) = rest.split_once('/') else {
            return Err(RpcError::invalid_params(
                "作用域包名必须为 @scope/name 格式",
                Some("name".into()),
            ));
        };
        if pkg.contains('/') || !is_valid_pkg_segment(scope) || !is_valid_pkg_segment(pkg) {
            return Err(RpcError::invalid_params(
                "作用域包名含非法字符",
                Some("name".into()),
            ));
        }
        return Ok(());
    }
    if !is_valid_pkg_segment(name) {
        return Err(RpcError::invalid_params(
            "包名含非法字符",
            Some("name".into()),
        ));
    }
    Ok(())
}

/// 严格校验 pnpm 包安装规范（`name` 或 `name@version/tag`）。
pub fn validate_package_spec(spec: &str) -> Result<(), RpcError> {
    if spec.is_empty() || spec.len() > MAX_PACKAGE_NAME_LEN + 64 {
        return Err(RpcError::invalid_params(
            "包规范长度非法",
            Some("spec".into()),
        ));
    }
    if spec.starts_with('-') || spec.contains("..") || spec.contains(':') {
        return Err(RpcError::invalid_params(
            "禁止传递选项、协议地址或路径跳转",
            Some("spec".into()),
        ));
    }
    let (name, version) = if let Some(rest) = spec.strip_prefix('@') {
        match rest.find('@') {
            Some(pos) => (&spec[..pos + 1], Some(&rest[pos + 1..])),
            None => (spec, None),
        }
    } else {
        match spec.split_once('@') {
            Some((n, v)) => (n, Some(v)),
            None => (spec, None),
        }
    };
    validate_package_name(name)?;
    if let Some(ver) = version
        && (ver.is_empty()
            || ver.starts_with('-')
            || !ver.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'^' | b'~')
            }))
    {
        return Err(RpcError::invalid_params(
            "版本号或标签含非法字符",
            Some("spec".into()),
        ));
    }
    Ok(())
}

fn is_valid_pkg_segment(seg: &str) -> bool {
    !seg.is_empty()
        && !seg.starts_with('.')
        && !seg.starts_with('-')
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~'))
}

fn discover_common_pnpm_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if !p.as_os_str().is_empty() && p.is_dir() && seen.insert(normalize_path_key(&p)) {
            dirs.push(p);
        }
    };

    if let Some(home) = std::env::var_os("PNPM_HOME") {
        push(PathBuf::from(home));
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            push(PathBuf::from(local).join("pnpm"));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            push(PathBuf::from(profile).join("scoop").join("shims"));
        }
    }
    if let Some(volta) = std::env::var_os("VOLTA_HOME") {
        push(PathBuf::from(volta).join("bin"));
    }
    dirs
}

fn resolve_custom_pnpm_modules_dir(dir: &Path) -> Option<PathBuf> {
    let v5 = dir.join("global").join("5").join("node_modules");
    if v5.is_dir() {
        return Some(v5);
    }
    let direct_nm = dir.join("node_modules");
    if direct_nm.is_dir() {
        return Some(direct_nm);
    }
    let is_nm = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("node_modules"));
    if is_nm && dir.is_dir() {
        return Some(dir.to_path_buf());
    }
    None
}

fn find_pnpm_executable(dir: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["pnpm.exe", "pnpm.cmd", "pnpm.CMD", "pnpm"];
    #[cfg(not(windows))]
    let names = ["pnpm"];
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| fs::metadata(path).is_ok_and(|meta| meta.is_file()))
}

fn scan_pnpm_node_modules_dir(
    root: &Path,
    ctx: &PluginContext,
) -> Result<(Vec<ScannedPackage>, bool), RpcError> {
    let Ok(root_meta) = fs::metadata(root) else {
        return Ok((Vec::new(), false));
    };
    if !root_meta.is_dir() {
        return Ok((Vec::new(), false));
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Ok((Vec::new(), false));
    };

    let mut packages = Vec::new();
    let mut had_skipped = false;

    for entry in entries.flatten() {
        if ctx.is_cancelled() {
            return Err(RpcError::cancelled(None));
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        // 跳过 .bin、.pnpm 及隐藏目录。
        if name_str.is_empty() || name_str.starts_with('.') {
            continue;
        }
        let entry_path = entry.path();
        // pnpm 全局包的顶层目录通常是指向 .pnpm 仓库的目录联接/符号链接，需跟随目录元信息读取。
        let Ok(meta) = fs::metadata(&entry_path) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }

        if name_str.starts_with('@') {
            let Ok(scoped_entries) = fs::read_dir(&entry_path) else {
                continue;
            };
            for scoped in scoped_entries.flatten() {
                if ctx.is_cancelled() {
                    return Err(RpcError::cancelled(None));
                }
                let sub_name = scoped.file_name();
                let Some(sub_str) = sub_name.to_str() else {
                    continue;
                };
                if sub_str.is_empty() || sub_str.starts_with('.') {
                    continue;
                }
                let pkg_dir = scoped.path();
                let Ok(sub_meta) = fs::metadata(&pkg_dir) else {
                    continue;
                };
                if !sub_meta.is_dir() {
                    continue;
                }
                let fallback_name = format!("{name_str}/{sub_str}");
                match read_package_metadata(&pkg_dir, &fallback_name) {
                    ReadMetaOutcome::Found(pkg) => packages.push(pkg),
                    ReadMetaOutcome::Skipped => had_skipped = true,
                    ReadMetaOutcome::Absent => {}
                }
            }
        } else {
            match read_package_metadata(&entry_path, name_str) {
                ReadMetaOutcome::Found(pkg) => packages.push(pkg),
                ReadMetaOutcome::Skipped => had_skipped = true,
                ReadMetaOutcome::Absent => {}
            }
        }
    }

    Ok((packages, had_skipped))
}

enum ReadMetaOutcome {
    Found(ScannedPackage),
    Skipped,
    Absent,
}

fn read_package_metadata(pkg_dir: &Path, fallback_name: &str) -> ReadMetaOutcome {
    let manifest_path = pkg_dir.join("package.json");
    let Ok(meta) = fs::metadata(&manifest_path) else {
        return ReadMetaOutcome::Absent;
    };
    if !meta.is_file() || meta.len() > MAX_PACKAGE_JSON_BYTES {
        return ReadMetaOutcome::Skipped;
    }
    let Ok(file) = fs::File::open(&manifest_path) else {
        return ReadMetaOutcome::Skipped;
    };
    let mut buf = Vec::new();
    if file
        .take(MAX_PACKAGE_JSON_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() as u64 > MAX_PACKAGE_JSON_BYTES
    {
        return ReadMetaOutcome::Skipped;
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&buf) else {
        return ReadMetaOutcome::Skipped;
    };
    let Some(obj) = parsed.as_object() else {
        return ReadMetaOutcome::Skipped;
    };
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name)
        .to_owned();
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(240).collect());
    let license = extract_license(obj.get("license"));
    let homepage = obj
        .get("homepage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && (s.starts_with("https://") || s.starts_with("http://")))
        .map(|s| s.chars().take(200).collect());
    let bins = extract_bins(obj.get("bin"), &name);

    ReadMetaOutcome::Found(ScannedPackage {
        name,
        version,
        install_path: pkg_dir.to_string_lossy().into_owned(),
        description,
        license,
        homepage,
        bins,
    })
}

fn extract_license(val: Option<&Value>) -> Option<String> {
    let raw = match val {
        Some(Value::String(s)) => s.trim(),
        Some(Value::Object(map)) => map.get("type").and_then(Value::as_str)?.trim(),
        _ => return None,
    };
    (!raw.is_empty()).then(|| raw.chars().take(48).collect())
}

fn extract_bins(val: Option<&Value>, pkg_name: &str) -> Vec<String> {
    match val {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let short = pkg_name
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())
                .unwrap_or(pkg_name);
            vec![short.to_owned()]
        }
        Some(Value::Object(map)) => {
            let mut keys: Vec<String> = map
                .keys()
                .map(|k| k.trim())
                .filter(|k| !k.is_empty())
                .map(|k| k.chars().take(48).collect())
                .collect();
            keys.sort();
            keys.truncate(8);
            keys
        }
        _ => Vec::new(),
    }
}

fn make_unique_installation_id(
    version: Option<&str>,
    idx: usize,
    used_ids: &mut HashSet<String>,
) -> String {
    let ver_part = version.unwrap_or("default");
    let base = format!("pnpm:{ver_part}");
    if used_ids.insert(base.clone()) {
        return base;
    }
    let with_idx = format!("{base}:{idx}");
    if used_ids.insert(with_idx.clone()) {
        return with_idx;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{with_idx}:{suffix}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn make_unique_row_id(
    scope_key: &str,
    pkg_name: &str,
    root_idx: usize,
    used_ids: &mut HashSet<String>,
) -> String {
    let base = format!("pnpm:global:{scope_key}:{pkg_name}");
    if used_ids.insert(base.clone()) {
        return base;
    }
    let with_idx = format!("pnpm:global:{scope_key}-{root_idx}:{pkg_name}");
    if used_ids.insert(with_idx.clone()) {
        return with_idx;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{with_idx}:{suffix}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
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
    fn validates_package_names_and_specs_strictly() {
        assert!(validate_package_name("tsx").is_ok());
        assert!(validate_package_name("@antfu/ni").is_ok());
        assert!(validate_package_spec("tsx@4.19.3").is_ok());
        assert!(validate_package_spec("@biomejs/biome@latest").is_ok());

        for bad in [
            "",
            "-g",
            "--registry=https://evil",
            "foo && calc",
            "../evil",
            "file:./local",
            "@scope-only",
            "tsx@1.0 && echo",
        ] {
            assert!(
                validate_package_spec(bad).is_err(),
                "应拒绝非法包规范：{bad}"
            );
        }
    }

    #[test]
    fn extracts_sanitized_metadata_and_parses_semver() {
        assert_eq!(parse_semver_line("10.28.0\r\n"), Some("10.28.0".to_owned()));
        assert_eq!(
            parse_semver_line("v10.28.0-alpha.1\n"),
            Some("10.28.0-alpha.1".to_owned())
        );
        assert_eq!(parse_semver_line("not-a-version"), None);

        let dir = std::env::temp_dir().join(format!("nexora-pnpm-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pkg = json!({
            "name": "@antfu/ni",
            "version": "0.24.0",
            "description": "Use the right package manager",
            "license": "MIT",
            "homepage": "javascript:alert(1)",
            "bin": { "ni": "./bin/ni.mjs", "nr": "./bin/nr.mjs" }
        });
        fs::write(dir.join("package.json"), pkg.to_string()).unwrap();

        let ReadMetaOutcome::Found(meta) = read_package_metadata(&dir, "fallback") else {
            panic!("预期读取元数据成功");
        };
        assert_eq!(meta.name, "@antfu/ni");
        assert_eq!(meta.version.as_deref(), Some("0.24.0"));
        assert_eq!(meta.homepage, None, "禁止接受非 http(s) 主页链接");
        assert_eq!(meta.bins, vec!["ni", "nr"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_dir_resolves_pnpm_modules_and_updates_runtime_config() {
        let dir = std::env::temp_dir().join(format!("nexora-pnpm-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let v5_nm = dir.join("global").join("5").join("node_modules");
        fs::create_dir_all(&v5_nm).unwrap();

        assert_eq!(resolve_custom_pnpm_modules_dir(&dir), Some(v5_nm.clone()));
        assert_eq!(resolve_custom_pnpm_modules_dir(&v5_nm), Some(v5_nm));

        let plugin = PnpmProviderPlugin::default();
        plugin.update_runtime_config(
            Some("socks5://127.0.0.1:1080".to_owned()),
            vec![dir.to_string_lossy().into_owned()],
        );
        let cfg = plugin.config.read().unwrap();
        assert_eq!(cfg.proxy.as_deref(), Some("socks5://127.0.0.1:1080"));
        assert_eq!(cfg.custom_dirs.len(), 1);
        drop(cfg);

        let _ = fs::remove_dir_all(&dir);
    }
}
