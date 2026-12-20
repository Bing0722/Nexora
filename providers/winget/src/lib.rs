//! Nexora WinGet 软件包管理 Provider（`nexora.provider-winget`）。
//!
//! - 只读能力：`provider.winget.list`（`winget list --source winget`）、`provider.winget.outdated`
//!   （`winget upgrade --source winget`），使用按 CJK 显示宽度切片的表格解析器兼容中文环境。
//! - 写操作：`provider.winget.install`、`provider.winget.uninstall`、`provider.winget.upgrade`
//!   均强制要求 `confirmed: true`、严格校验包 ID 与版本号、直接调用 `winget`（禁止拼接 shell）。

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
pub const PLUGIN_ID: &str = "nexora.provider-winget";
/// WinGet 软件包枚举服务标识。
pub const SERVICE_PROVIDER_WINGET_LIST: &str = "provider.winget.list";
/// WinGet 可升级版本检查服务标识。
pub const SERVICE_PROVIDER_WINGET_OUTDATED: &str = "provider.winget.outdated";
/// WinGet 安装服务标识（需显式确认）。
pub const SERVICE_PROVIDER_WINGET_INSTALL: &str = "provider.winget.install";
/// WinGet 卸载服务标识（需显式确认）。
pub const SERVICE_PROVIDER_WINGET_UNINSTALL: &str = "provider.winget.uninstall";
/// WinGet 升级服务标识（需显式确认）。
pub const SERVICE_PROVIDER_WINGET_UPGRADE: &str = "provider.winget.upgrade";

const MAX_CMD_OUTPUT_BYTES: u64 = 2 * 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const QUERY_TIMEOUT: Duration = Duration::from_secs(25);
const MUTATION_TIMEOUT: Duration = Duration::from_secs(300);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// WinGet 提供者运行时可热更新配置（代理与用户自定义目录）。
#[derive(Clone, Debug, Default)]
pub struct WingetRuntimeConfig {
    /// 可选 HTTP/HTTPS/SOCKS5 代理地址（同时写入子进程环境变量并传递给 `--proxy`）。
    pub proxy: Option<String>,
    /// 用户显式指定的额外 `winget` 所在目录列表。
    pub custom_dirs: Vec<String>,
}

/// WinGet 命令执行器契约（便于无副作用测试替换）。
pub trait WingetCommandRunner: Send + Sync + 'static {
    /// 读取指定 `winget` 可执行文件的版本（不含前导 `v`）。
    fn version(&self, winget_bin: &Path) -> Option<String>;

    /// 执行 `winget list --source winget` 并返回原始文本输出。
    fn list_table(&self, winget_bin: &Path, timeout: Duration) -> Result<String, String>;

    /// 执行 `winget upgrade --source winget` 并返回原始文本输出。
    fn upgrade_table(&self, winget_bin: &Path, timeout: Duration) -> Result<String, String>;

    /// 执行受确认的 WinGet 写操作（`install` / `upgrade` / `uninstall`）。
    fn run_mutation(
        &self,
        winget_bin: &Path,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String>;
}

/// 空执行器（默认用于纯文件系统测试，避免触发任何真实 `winget` 子进程）。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopWingetRunner;

impl WingetCommandRunner for NoopWingetRunner {
    fn version(&self, _winget_bin: &Path) -> Option<String> {
        None
    }

    fn list_table(&self, _winget_bin: &Path, _timeout: Duration) -> Result<String, String> {
        Err("当前模式未启用实时 winget 命令执行器".to_owned())
    }

    fn upgrade_table(&self, _winget_bin: &Path, _timeout: Duration) -> Result<String, String> {
        Err("当前模式未启用实时 winget 命令执行器".to_owned())
    }

    fn run_mutation(
        &self,
        _winget_bin: &Path,
        _args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        Err("当前模式未启用实时 winget 命令执行器".to_owned())
    }
}

/// 直接调用系统 `winget` 的执行器（不经 shell 拼接、Windows 隐藏控制台窗口）。
#[derive(Clone, Debug, Default)]
pub struct SystemWingetRunner {
    config: Arc<RwLock<WingetRuntimeConfig>>,
}

impl SystemWingetRunner {
    fn with_config(config: Arc<RwLock<WingetRuntimeConfig>>) -> Self {
        Self { config }
    }

    fn proxy(&self) -> Option<String> {
        self.config.read().ok().and_then(|cfg| cfg.proxy.clone())
    }

    fn execute(
        &self,
        winget_bin: &Path,
        args: &[String],
        timeout: Duration,
    ) -> Result<(Option<i32>, String, String), String> {
        let proxy = self.proxy();
        let mut cmd = Command::new(winget_bin);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
            .map_err(|err| format!("无法启动 winget：{err}"))?;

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
                            "winget 命令执行超时，请手动确认实际状态（禁止自动重试）".to_owned()
                        );
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("等待 winget 退出失败：{err}"));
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

    fn push_proxy_flag(&self, args: &mut Vec<String>) {
        if let Some(proxy_url) = self.proxy() {
            args.push("--proxy".to_owned());
            args.push(proxy_url);
        }
    }
}

impl WingetCommandRunner for SystemWingetRunner {
    fn version(&self, winget_bin: &Path) -> Option<String> {
        let args = vec!["--version".to_owned()];
        let (code, stdout, _) = self.execute(winget_bin, &args, PROBE_TIMEOUT).ok()?;
        if code != Some(0) {
            return None;
        }
        parse_winget_version_line(&stdout)
    }

    fn list_table(&self, winget_bin: &Path, timeout: Duration) -> Result<String, String> {
        let mut args = vec![
            "list".to_owned(),
            "--source".to_owned(),
            "winget".to_owned(),
            "--accept-source-agreements".to_owned(),
            "--disable-interactivity".to_owned(),
        ];
        self.push_proxy_flag(&mut args);
        let (code, stdout, stderr) = self.execute(winget_bin, &args, timeout)?;
        if code != Some(0) {
            return Err(summarize_command_error(&stderr, &stdout, code));
        }
        Ok(stdout)
    }

    fn upgrade_table(&self, winget_bin: &Path, timeout: Duration) -> Result<String, String> {
        let mut args = vec![
            "upgrade".to_owned(),
            "--source".to_owned(),
            "winget".to_owned(),
            "--accept-source-agreements".to_owned(),
            "--disable-interactivity".to_owned(),
        ];
        self.push_proxy_flag(&mut args);
        let (code, stdout, stderr) = self.execute(winget_bin, &args, timeout)?;
        if code != Some(0) {
            return Err(summarize_command_error(&stderr, &stdout, code));
        }
        Ok(stdout)
    }

    fn run_mutation(
        &self,
        winget_bin: &Path,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        let mut final_args = args.to_vec();
        if matches!(
            args.first().map(String::as_str),
            Some("install" | "upgrade")
        ) {
            self.push_proxy_flag(&mut final_args);
        }
        let (code, stdout, stderr) = self.execute(winget_bin, &final_args, timeout)?;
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
            .find(|line| !line.is_empty())
            .map(|line| line.chars().take(240).collect::<String>())
    };
    pick(stderr)
        .or_else(|| pick(stdout))
        .unwrap_or_else(|| format!("winget 退出码 {:?}", code))
}

fn parse_winget_version_line(raw: &str) -> Option<String> {
    let line = raw.lines().find(|l| !l.trim().is_empty())?.trim();
    let ver = line.strip_prefix('v').unwrap_or(line);
    let mut parts = ver.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(ver.to_owned())
}

/// WinGet 表格解析后的单条记录。
#[derive(Clone, Debug, PartialEq, Eq)]
struct WingetEntry {
    display_name: String,
    id: String,
    version: String,
    available: Option<String>,
}

fn char_display_width(ch: char) -> usize {
    let code = ch as u32;
    if matches!(
        code,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

fn find_header_columns(header: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut col = 0usize;
    let mut space_run = 0usize;
    let mut in_word = false;

    for ch in header.chars() {
        let w = char_display_width(ch);
        if ch == ' ' {
            space_run += 1;
            if space_run >= 2 {
                in_word = false;
            }
        } else {
            if !in_word {
                starts.push(col);
                in_word = true;
            }
            space_run = 0;
        }
        col += w;
    }
    starts
}

fn slice_by_display_cols(line: &str, start_col: usize, end_col: Option<usize>) -> String {
    let mut out = String::new();
    let mut col = 0usize;
    for ch in line.chars() {
        let w = char_display_width(ch);
        if col + w > start_col {
            if let Some(end) = end_col
                && col >= end
            {
                break;
            }
            out.push(ch);
        }
        col += w;
    }
    out.trim().to_owned()
}

fn clean_spinner_line(raw: &str) -> &str {
    raw.split('\r')
        .map(str::trim_end)
        .rfind(|seg| !seg.trim().is_empty())
        .unwrap_or("")
}

fn parse_winget_table(raw: &str) -> Vec<WingetEntry> {
    let cleaned: Vec<&str> = raw.lines().map(clean_spinner_line).collect();
    let Some(sep_idx) = cleaned.iter().position(|line| {
        let t = line.trim();
        t.len() >= 10 && t.bytes().all(|b| b == b'-')
    }) else {
        return Vec::new();
    };
    let Some(header) = cleaned[..sep_idx]
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty())
    else {
        return Vec::new();
    };
    let cols = find_header_columns(header);
    if cols.len() < 3 {
        return Vec::new();
    }

    let mut entries = Vec::new();
    for line in &cleaned[sep_idx + 1..] {
        if line.trim().is_empty() {
            continue;
        }
        let name = slice_by_display_cols(line, cols[0], Some(cols[1]));
        let id = slice_by_display_cols(line, cols[1], Some(cols[2]));
        let version = slice_by_display_cols(line, cols[2], cols.get(3).copied());
        let available = cols
            .get(3)
            .map(|&s| slice_by_display_cols(line, s, cols.get(4).copied()))
            .filter(|s| !s.is_empty());

        // 跳过结尾汇总行（如 "68 个升级可用。"）及缺少有效包 ID/版本的行。
        if id.is_empty() || id.chars().any(char::is_whitespace) || version.is_empty() {
            continue;
        }
        entries.push(WingetEntry {
            display_name: if name.is_empty() { id.clone() } else { name },
            id,
            version,
            available,
        });
    }
    entries
}

/// WinGet 软件包管理 Provider。
#[derive(Clone)]
pub struct WingetProviderPlugin {
    runner: Arc<dyn WingetCommandRunner>,
    scan_common_roots: bool,
    config: Arc<RwLock<WingetRuntimeConfig>>,
}

impl Default for WingetProviderPlugin {
    fn default() -> Self {
        Self {
            runner: Arc::new(NoopWingetRunner),
            scan_common_roots: false,
            config: Arc::new(RwLock::new(WingetRuntimeConfig::default())),
        }
    }
}

impl WingetProviderPlugin {
    /// 创建启用真实 [`SystemWingetRunner`] 并扫描常见目录的 WinGet Provider。
    pub fn system() -> Self {
        let config = Arc::new(RwLock::new(WingetRuntimeConfig::default()));
        Self {
            runner: Arc::new(SystemWingetRunner::with_config(Arc::clone(&config))),
            scan_common_roots: true,
            config,
        }
    }

    /// 创建使用自定义 [`WingetCommandRunner`] 的 WinGet Provider（保持测试隔离）。
    pub fn with_runner(runner: Arc<dyn WingetCommandRunner>) -> Self {
        Self {
            runner,
            scan_common_roots: false,
            config: Arc::new(RwLock::new(WingetRuntimeConfig::default())),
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
struct DiscoveredWinget {
    id: String,
    label: String,
    winget_bin: PathBuf,
    winget_dir: PathBuf,
    path_index: Option<u64>,
    active: bool,
    source: String,
}

impl PluginHandler for WingetProviderPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_WINGET_LIST.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec!["env.path.resolve".to_owned()],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_WINGET_OUTDATED.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec!["env.path.resolve".to_owned()],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_WINGET_INSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_WINGET_UNINSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_WINGET_UPGRADE.to_owned(),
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
            SERVICE_PROVIDER_WINGET_LIST => self.handle_list(ctx),
            SERVICE_PROVIDER_WINGET_OUTDATED => self.handle_outdated(ctx, &params.input),
            SERVICE_PROVIDER_WINGET_INSTALL => self.handle_install(&params.input),
            SERVICE_PROVIDER_WINGET_UNINSTALL => self.handle_uninstall(&params.input),
            SERVICE_PROVIDER_WINGET_UPGRADE => self.handle_upgrade(&params.input),
            _ => Err(RpcError::service_unavailable(params.service)),
        }
    }
}

impl WingetProviderPlugin {
    fn discover_installations(
        &self,
        ctx: &PluginContext,
    ) -> Result<(Vec<DiscoveredWinget>, Vec<String>), RpcError> {
        let mut warnings = Vec::new();
        let mut seen_warnings = HashSet::new();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut by_bin: HashMap<String, DiscoveredWinget> = HashMap::new();
        let mut used_ids = HashSet::new();
        let mut env_service_available = false;

        let mut upsert =
            |winget_bin: PathBuf, path_index: Option<u64>, active: bool, source: &str| {
                let key = normalize_path_key(&winget_bin);
                if let Some(existing) = by_bin.get_mut(&key) {
                    existing.active |= active;
                    existing.path_index = match (existing.path_index, path_index) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                    return;
                }
                let version = self.runner.version(&winget_bin);
                let winget_dir = winget_bin
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| winget_bin.clone());
                let label = match version.as_deref() {
                    Some(ver) => format!("WinGet {ver}"),
                    None if source == "custom" => "WinGet (自定义)".to_owned(),
                    None => "WinGet".to_owned(),
                };
                let idx = by_bin.len();
                let base = if source == "custom" {
                    "winget:custom".to_owned()
                } else {
                    format!("winget:{}", version.as_deref().unwrap_or("default"))
                };
                let id = make_unique_id(&base, idx, &mut used_ids);
                by_bin.insert(
                    key,
                    DiscoveredWinget {
                        id,
                        label,
                        winget_bin,
                        winget_dir,
                        path_index,
                        active,
                        source: source.to_owned(),
                    },
                );
            };

        match ctx.invoke_service("env.path.resolve", "^1.0", json!({ "names": ["winget"] })) {
            Ok(val) => {
                env_service_available = true;
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        if entry.get("name").and_then(Value::as_str) != Some("winget") {
                            continue;
                        }
                        let Some(path_raw) = entry.get("path").and_then(Value::as_str) else {
                            continue;
                        };
                        let path_index = entry.get("path_index").and_then(Value::as_u64);
                        let active = entry
                            .get("active")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        upsert(PathBuf::from(path_raw), path_index, active, "path");
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("env_unavailable");
            }
            Err(err) => return Err(err),
        }

        if self.scan_common_roots {
            #[cfg(windows)]
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                let dir = PathBuf::from(local).join("Microsoft").join("WindowsApps");
                if let Some(bin) = find_winget_executable(&dir) {
                    upsert(bin, None, false, "discovered");
                }
            }
        }

        let custom_dirs = self
            .config
            .read()
            .map(|c| c.custom_dirs.clone())
            .unwrap_or_default();
        for raw_dir in custom_dirs {
            let dir = PathBuf::from(raw_dir.trim());
            if let Some(bin) = find_winget_executable(&dir) {
                upsert(bin, None, false, "custom");
            }
        }

        if !env_service_available && by_bin.is_empty() {
            return Err(RpcError::service_unavailable(SERVICE_PROVIDER_WINGET_LIST));
        }

        let mut list: Vec<DiscoveredWinget> = by_bin.into_values().collect();
        list.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok((list, warnings))
    }

    fn handle_list(&self, ctx: &PluginContext) -> Result<Value, RpcError> {
        let (installs, mut warnings) = self.discover_installations(ctx)?;
        let mut installations = Vec::new();
        let mut rows = Vec::new();
        let mut used_row_ids = HashSet::new();

        for (root_idx, inst) in installs.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let entries = match self.runner.list_table(&inst.winget_bin, QUERY_TIMEOUT) {
                Ok(raw) => parse_winget_table(&raw),
                Err(_) => {
                    warnings.push("winget_list_failed".to_owned());
                    Vec::new()
                }
            };
            let bin_str = inst.winget_bin.to_string_lossy().into_owned();
            let dir_str = inst.winget_dir.to_string_lossy().into_owned();

            installations.push(json!({
                "id": inst.id,
                "provider": "winget",
                "label": inst.label,
                "node_version": Value::Null,
                "node_bin": Value::Null,
                "npm_bin": bin_str,
                "prefix": dir_str,
                "global_node_modules": dir_str,
                "path_index": inst.path_index,
                "active": inst.active,
                "source": inst.source,
                "package_count": entries.len()
            }));

            for entry in entries {
                let row_id = make_unique_id(
                    &format!("winget:global:{}:{}", inst.id, entry.id),
                    root_idx,
                    &mut used_row_ids,
                );
                rows.push(json!({
                    "id": row_id,
                    "name": entry.id,
                    "version": entry.version,
                    "source": "winget",
                    "runtime": "winget",
                    "runtime_id": inst.id.clone(),
                    "installation_id": inst.id.clone(),
                    "npm_bin": bin_str,
                    "install_path": dir_str,
                    "description": entry.display_name,
                    "license": Value::Null,
                    "homepage": Value::Null,
                    "bins": [],
                    "attribution": "matched",
                    "path_index": inst.path_index,
                    "active": inst.active
                }));
            }
        }

        warnings.sort();
        warnings.dedup();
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
        let (installs, mut warnings) = self.discover_installations(ctx)?;
        let mut updates = Vec::new();

        for inst in installs {
            if let Some(target) = filter_id
                && inst.id != target
            {
                continue;
            }
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            match self.runner.upgrade_table(&inst.winget_bin, QUERY_TIMEOUT) {
                Ok(raw) => {
                    for entry in parse_winget_table(&raw) {
                        if let Some(latest) = entry.available {
                            updates.push(json!({
                                "installation_id": inst.id,
                                "name": entry.id,
                                "current": entry.version,
                                "wanted": Value::Null,
                                "latest": latest
                            }));
                        }
                    }
                }
                Err(_) => {
                    warnings.push("winget_outdated_failed".to_owned());
                }
            }
        }

        warnings.sort();
        warnings.dedup();
        Ok(json!({ "updates": updates, "warnings": warnings }))
    }

    fn handle_install(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let winget_bin = require_winget_bin(input)?;
        let raw_spec = input
            .get("spec")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少包 ID spec", Some("spec".into())))?;
        let (id, version) = validate_winget_spec(raw_spec)?;
        let mut args = vec![
            "install".to_owned(),
            "--id".to_owned(),
            id.to_owned(),
            "--exact".to_owned(),
            "--accept-package-agreements".to_owned(),
            "--accept-source-agreements".to_owned(),
            "--disable-interactivity".to_owned(),
        ];
        if let Some(ver) = version {
            args.push("--version".to_owned());
            args.push(ver.to_owned());
        }
        let summary = self
            .runner
            .run_mutation(&winget_bin, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }

    fn handle_upgrade(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let winget_bin = require_winget_bin(input)?;
        let id = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少包 ID name", Some("name".into())))?;
        validate_winget_id(id)?;
        let target_version = input
            .get("target_version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(ver) = target_version {
            validate_winget_version(ver)?;
        }
        let mut args = vec![
            "upgrade".to_owned(),
            "--id".to_owned(),
            id.to_owned(),
            "--exact".to_owned(),
            "--accept-package-agreements".to_owned(),
            "--accept-source-agreements".to_owned(),
            "--disable-interactivity".to_owned(),
        ];
        if let Some(ver) = target_version {
            args.push("--version".to_owned());
            args.push(ver.to_owned());
        }
        let summary = self
            .runner
            .run_mutation(&winget_bin, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }

    fn handle_uninstall(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmed(input)?;
        let winget_bin = require_winget_bin(input)?;
        let id = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| RpcError::invalid_params("缺少包 ID name", Some("name".into())))?;
        validate_winget_id(id)?;
        let args = vec![
            "uninstall".to_owned(),
            "--id".to_owned(),
            id.to_owned(),
            "--exact".to_owned(),
            "--disable-interactivity".to_owned(),
        ];
        let summary = self
            .runner
            .run_mutation(&winget_bin, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({ "summary": summary }))
    }
}

fn require_confirmed(input: &Value) -> Result<(), RpcError> {
    if input.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(RpcError::permission_denied(
            Some("winget".to_owned()),
            "写操作需要用户显式确认 (confirmed=true)",
        ));
    }
    Ok(())
}

fn require_winget_bin(input: &Value) -> Result<PathBuf, RpcError> {
    let raw = input
        .get("winget_bin")
        .or_else(|| input.get("npm_bin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            RpcError::invalid_params("缺少 winget 可执行文件路径", Some("winget_bin".into()))
        })?;
    Ok(PathBuf::from(raw))
}

/// 严格校验 WinGet 包 ID（如 `7zip.7zip`、`Git.Git`）。
pub fn validate_winget_id(id: &str) -> Result<(), RpcError> {
    if id.is_empty()
        || id.len() > 128
        || id.starts_with('-')
        || id.contains("..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
    {
        return Err(RpcError::invalid_params(
            "WinGet 包 ID 非法",
            Some("name".into()),
        ));
    }
    Ok(())
}

fn validate_winget_version(ver: &str) -> Result<(), RpcError> {
    if ver.is_empty()
        || ver.len() > 64
        || ver.starts_with('-')
        || ver.contains("..")
        || !ver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
    {
        return Err(RpcError::invalid_params(
            "WinGet 版本号非法",
            Some("version".into()),
        ));
    }
    Ok(())
}

/// 校验 WinGet 安装规范（`id` 或 `id@version`）。
pub fn validate_winget_spec(spec: &str) -> Result<(&str, Option<&str>), RpcError> {
    match spec.split_once('@') {
        Some((id, ver)) => {
            validate_winget_id(id)?;
            validate_winget_version(ver)?;
            Ok((id, Some(ver)))
        }
        None => {
            validate_winget_id(spec)?;
            Ok((spec, None))
        }
    }
}

fn find_winget_executable(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    #[cfg(windows)]
    let names = ["winget.exe", "winget"];
    #[cfg(not(windows))]
    let names = ["winget"];
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file()))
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
    fn parses_chinese_and_english_winget_tables_with_cjk_display_widths() {
        let zh = "\
   - \r   \\ \r名称                                           ID                                           版本                          可用\n\
-------------------------------------------------------------------------------------------------------------------------------------------------------\n\
7-Zip 26.01 (x64)                              7zip.7zip                                    26.01                         26.06\n\
FlClash 版本 0.9.5+2026112607                  chen08209.FlClash                            0.9.5+2026112607              0.9.6+2026121510\n\
Git                                            Git.Git                                      2.56.0.4\n\
2 个升级可用。\n";

        let entries = parse_winget_table(zh);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].id, "7zip.7zip");
        assert_eq!(entries[0].version, "26.01");
        assert_eq!(entries[0].available.as_deref(), Some("26.06"));
        assert_eq!(entries[1].id, "chen08209.FlClash");
        assert_eq!(entries[1].version, "0.9.5+2026112607");
        assert_eq!(entries[1].available.as_deref(), Some("0.9.6+2026121510"));
        assert_eq!(entries[2].id, "Git.Git");
        assert_eq!(entries[2].version, "2.56.0.4");
        assert_eq!(entries[2].available, None);

        let en = "\
Name               Id                  Version    Available   Source\n\
---------------------------------------------------------------------\n\
Ripgrep            BurntSushi.ripgrep  14.1.0     14.1.1      winget\n";
        let en_entries = parse_winget_table(en);
        assert_eq!(en_entries.len(), 1);
        assert_eq!(en_entries[0].id, "BurntSushi.ripgrep");
        assert_eq!(en_entries[0].available.as_deref(), Some("14.1.1"));
    }

    #[test]
    fn validates_winget_ids_specs_and_version_line() {
        assert_eq!(
            validate_winget_spec("7zip.7zip@26.06").unwrap(),
            ("7zip.7zip", Some("26.06"))
        );
        assert!(validate_winget_id("OpenAI.ChatGPT").is_ok());
        for bad in ["", "-id", "a b", "a..b", "foo && calc", "7zip@--force"] {
            assert!(validate_winget_spec(bad).is_err(), "应拒绝非法 spec：{bad}");
        }
        assert_eq!(
            parse_winget_version_line("v1.30.320\r\n"),
            Some("1.30.320".to_owned())
        );
        assert_eq!(parse_winget_version_line("unknown"), None);
    }

    #[test]
    fn custom_dir_finds_winget_and_updates_runtime_config() {
        let dir = std::env::temp_dir().join(format!("nexora-winget-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        let bin = dir.join("winget.exe");
        #[cfg(not(windows))]
        let bin = dir.join("winget");
        fs::write(&bin, "synthetic").unwrap();

        assert_eq!(find_winget_executable(&dir), Some(bin));

        let plugin = WingetProviderPlugin::default();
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
