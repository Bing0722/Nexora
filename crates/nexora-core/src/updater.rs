//! 自更新安装包完整性校验、纯安全 Rust 单条目 ZIP 解压与 Windows 原子替换重启接力（ADR-013）。
//!
//! 安全与可靠性不变量：
//! - 严禁 `unsafe`；不通过第三方镜像站下载程序二进制；
//! - ZIP 解压仅接受单条目 `Nexora.exe`（拒绝路径穿越、多条目与超过 256 MiB 的解压炸弹），
//!   同时校验 CRC-32、Windows PE `MZ` 魔数与发布说明或资产 digest 中的 SHA-256 摘要；
//! - 替换脚本仅在主进程完成后台保存排空后拉起，采用 `.old` 备份 → 复制并复核 SHA-256 → 失败自动回滚。

use crc32fast::Hasher as Crc32;
use flate2::read::DeflateDecoder;
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// 单条目 ZIP 与解压后可执行文件的硬上限（256 MiB）。
const MAX_EXE_BYTES: usize = 256 * 1024 * 1024;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;

/// 更新下载、校验与准备安装阶段的类型化失败原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    Network,
    UntrustedSource,
    MissingDigest,
    ChecksumMismatch,
    InvalidPackage,
    DiskWrite,
}

/// 已经下载并通过全部校验、等待主进程退出后执行的待安装更新描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingInstall {
    pub version: String,
    pub target_exe: PathBuf,
    pub staged_exe: PathBuf,
    pub exe_sha256: String,
    pub updates_dir: PathBuf,
}

impl PendingInstall {
    /// 复核暂存的可执行文件存在性并计算最终 SHA-256，解析当前进程的可执行文件路径。
    pub fn prepare(
        version: String,
        staged_exe: PathBuf,
        updates_dir: PathBuf,
    ) -> Result<Self, UpdateFailure> {
        if !staged_exe.is_file() {
            return Err(UpdateFailure::InvalidPackage);
        }
        let exe_sha256 = sha256_file(&staged_exe).map_err(|_| UpdateFailure::DiskWrite)?;
        let current = std::env::current_exe().map_err(|_| UpdateFailure::DiskWrite)?;
        let target_exe = strip_verbatim_prefix(&current);
        Ok(Self {
            version,
            target_exe,
            staged_exe: strip_verbatim_prefix(&staged_exe),
            exe_sha256,
            updates_dir: strip_verbatim_prefix(&updates_dir),
        })
    }
}

/// 剥离 Windows `\\?\` 前缀，避免 PowerShell 路径兼容问题。
pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// 校验更新下载与 3xx 跳转地址仅允许 GitHub 官方发布域名，绝不放行任意第三方主机。
pub fn is_official_release_download_url(raw: &str, repo_path: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    if host == "github.com" {
        let prefix = format!("/{repo_path}/releases/download/");
        return url.path().starts_with(&prefix);
    }
    matches!(
        host.as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

/// 解析 GitHub API 资产 `digest` 字段（如 `"sha256:<64-hex>"`）。
pub fn parse_asset_digest(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let hex = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))
        .unwrap_or(raw)
        .trim();
    normalize_sha256_hex(hex)
}

/// 从发布说明中提取 ZIP 与 `Nexora.exe` 的 SHA-256。
pub fn parse_release_digests(body: &str) -> (Option<String>, Option<String>) {
    let mut zip_hash = None;
    let mut exe_hash = None;
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', ' ']);
        if let Some((key, val)) = trimmed.split_once(':') {
            let key_lower = key.trim().to_ascii_lowercase();
            let val_clean = val.trim().trim_matches('`');
            if key_lower == "zip sha-256" || key_lower == "zip sha256" {
                if let Some(hex) = normalize_sha256_hex(val_clean) {
                    zip_hash = Some(hex);
                }
            } else if (key_lower == "nexora.exe sha-256"
                || key_lower == "nexora.exe sha256"
                || key_lower == "nexora sha-256")
                && let Some(hex) = normalize_sha256_hex(val_clean)
            {
                exe_hash = Some(hex);
            }
        }
    }
    (zip_hash, exe_hash)
}

pub(crate) fn normalize_sha256_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

/// 流式计算本地文件的 SHA-256 小写十六进制摘要。
pub fn sha256_file(path: &Path) -> io::Result<String> {
    sha256_reader(File::open(path)?)
}

pub(crate) fn sha256_reader(mut file: impl Read) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(encode_hex(&hasher.finalize()))
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        buf.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        buf.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// 校验并解压单条目官方轻量版 ZIP 中的 `Nexora.exe` 至 `dest_exe`。
///
/// 强制核验：ZIP 整包摘要（如提供）、仅含单个 `Nexora.exe`（忽略大小写匹配文件名但拒绝路径分隔符）、
/// 体积上限、CRC-32、Windows PE `MZ` 头与解压后 SHA-256 摘要。
pub fn extract_verified_exe_from_zip(
    zip_path: &Path,
    dest_exe: &Path,
    expected_zip_sha256: Option<&str>,
    expected_exe_sha256: Option<&str>,
) -> Result<(), UpdateFailure> {
    if expected_zip_sha256.is_none() && expected_exe_sha256.is_none() {
        return Err(UpdateFailure::MissingDigest);
    }
    if let Some(expected) = expected_zip_sha256 {
        let actual = sha256_file(zip_path).map_err(|_| UpdateFailure::DiskWrite)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(UpdateFailure::ChecksumMismatch);
        }
    }

    let meta = fs::metadata(zip_path).map_err(|_| UpdateFailure::DiskWrite)?;
    if meta.len() < 22 || meta.len() > MAX_EXE_BYTES as u64 {
        return Err(UpdateFailure::InvalidPackage);
    }
    let data = fs::read(zip_path).map_err(|_| UpdateFailure::DiskWrite)?;

    // 从文件尾部向前定位 End of Central Directory (EOCD)。
    let min_eocd = data.len().saturating_sub(22 + 65_535);
    let eocd_pos = (min_eocd..=data.len() - 22)
        .rev()
        .find(|&pos| read_u32_le(&data, pos) == Some(ZIP_EOCD_SIG))
        .ok_or(UpdateFailure::InvalidPackage)?;

    let total_entries = read_u16_le(&data, eocd_pos + 10).ok_or(UpdateFailure::InvalidPackage)?;
    if total_entries != 1 {
        return Err(UpdateFailure::InvalidPackage);
    }
    let cd_offset =
        read_u32_le(&data, eocd_pos + 16).ok_or(UpdateFailure::InvalidPackage)? as usize;
    if read_u32_le(&data, cd_offset) != Some(ZIP_CD_SIG) {
        return Err(UpdateFailure::InvalidPackage);
    }

    let method = read_u16_le(&data, cd_offset + 10).ok_or(UpdateFailure::InvalidPackage)?;
    let expected_crc = read_u32_le(&data, cd_offset + 16).ok_or(UpdateFailure::InvalidPackage)?;
    let comp_size =
        read_u32_le(&data, cd_offset + 20).ok_or(UpdateFailure::InvalidPackage)? as usize;
    let uncomp_size =
        read_u32_le(&data, cd_offset + 24).ok_or(UpdateFailure::InvalidPackage)? as usize;
    let name_len =
        read_u16_le(&data, cd_offset + 28).ok_or(UpdateFailure::InvalidPackage)? as usize;
    let local_offset =
        read_u32_le(&data, cd_offset + 42).ok_or(UpdateFailure::InvalidPackage)? as usize;

    let name_bytes = data
        .get(cd_offset + 46..cd_offset + 46 + name_len)
        .ok_or(UpdateFailure::InvalidPackage)?;
    let entry_name = std::str::from_utf8(name_bytes).map_err(|_| UpdateFailure::InvalidPackage)?;
    // 严格校验单条目名称，杜绝 Zip Slip 或伪装文件。
    if !entry_name.eq_ignore_ascii_case("nexora.exe") {
        return Err(UpdateFailure::InvalidPackage);
    }
    if !(64..=MAX_EXE_BYTES).contains(&uncomp_size) {
        return Err(UpdateFailure::InvalidPackage);
    }

    if read_u32_le(&data, local_offset) != Some(ZIP_LOCAL_SIG) {
        return Err(UpdateFailure::InvalidPackage);
    }
    let local_name_len =
        read_u16_le(&data, local_offset + 26).ok_or(UpdateFailure::InvalidPackage)? as usize;
    let local_extra_len =
        read_u16_le(&data, local_offset + 28).ok_or(UpdateFailure::InvalidPackage)? as usize;
    let data_start = local_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(local_name_len))
        .and_then(|v| v.checked_add(local_extra_len))
        .ok_or(UpdateFailure::InvalidPackage)?;
    let data_end = data_start
        .checked_add(comp_size)
        .ok_or(UpdateFailure::InvalidPackage)?;
    let compressed = data
        .get(data_start..data_end)
        .ok_or(UpdateFailure::InvalidPackage)?;

    if let Some(parent) = dest_exe.parent() {
        fs::create_dir_all(parent).map_err(|_| UpdateFailure::DiskWrite)?;
    }
    let tmp = dest_exe.with_extension("exe.tmp");
    let _ = fs::remove_file(&tmp);

    let extract_res = (|| -> Result<(), UpdateFailure> {
        let mut out = File::create_new(&tmp).map_err(|_| UpdateFailure::DiskWrite)?;
        let mut crc = Crc32::new();
        let mut sha = Sha256::new();
        let mut written = 0usize;
        let mut header_magic = [0u8; 2];

        let mut reader: Box<dyn Read> = match method {
            0 => Box::new(io::Cursor::new(compressed)),
            8 => Box::new(DeflateDecoder::new(io::Cursor::new(compressed))),
            _ => return Err(UpdateFailure::InvalidPackage),
        };
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|_| UpdateFailure::InvalidPackage)?;
            if n == 0 {
                break;
            }
            if written < 2 {
                let take = (2 - written).min(n);
                header_magic[written..written + take].copy_from_slice(&buf[..take]);
            }
            written = written
                .checked_add(n)
                .ok_or(UpdateFailure::InvalidPackage)?;
            if written > uncomp_size || written > MAX_EXE_BYTES {
                return Err(UpdateFailure::InvalidPackage);
            }
            crc.update(&buf[..n]);
            sha.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|_| UpdateFailure::DiskWrite)?;
        }

        if written != uncomp_size || &header_magic != b"MZ" || crc.finalize() != expected_crc {
            return Err(UpdateFailure::InvalidPackage);
        }
        if let Some(expected_exe) = expected_exe_sha256 {
            let actual_exe = encode_hex(&sha.finalize());
            if !actual_exe.eq_ignore_ascii_case(expected_exe) {
                return Err(UpdateFailure::ChecksumMismatch);
            }
        }
        out.sync_all().map_err(|_| UpdateFailure::DiskWrite)?;
        drop(out);
        let _ = fs::remove_file(dest_exe);
        fs::rename(&tmp, dest_exe).map_err(|_| UpdateFailure::DiskWrite)?;
        Ok(())
    })();

    if extract_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    extract_res
}

/// 校验并暂存直接分发的 `.exe` 资产（必须具备发布摘要与 PE `MZ` 魔数）。
pub fn stage_verified_exe(
    src_exe: &Path,
    dest_exe: &Path,
    expected_sha256: Option<&str>,
) -> Result<(), UpdateFailure> {
    let expected = expected_sha256.ok_or(UpdateFailure::MissingDigest)?;
    let mut head = [0u8; 2];
    let mut f = File::open(src_exe).map_err(|_| UpdateFailure::DiskWrite)?;
    f.read_exact(&mut head)
        .map_err(|_| UpdateFailure::InvalidPackage)?;
    drop(f);
    if &head != b"MZ" {
        return Err(UpdateFailure::InvalidPackage);
    }
    let actual = sha256_file(src_exe).map_err(|_| UpdateFailure::DiskWrite)?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(UpdateFailure::ChecksumMismatch);
    }
    if let Some(parent) = dest_exe.parent() {
        fs::create_dir_all(parent).map_err(|_| UpdateFailure::DiskWrite)?;
    }
    let _ = fs::remove_file(dest_exe);
    fs::rename(src_exe, dest_exe).or_else(|_| {
        fs::copy(src_exe, dest_exe)
            .and_then(|_| fs::remove_file(src_exe))
            .map_err(|_| UpdateFailure::DiskWrite)
    })
}

fn ps_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// 生成主进程退出后执行的自替换与重启 PowerShell 接力脚本。
pub fn generate_updater_script(pending: &PendingInstall, parent_pid: u32) -> String {
    let target = pending.target_exe.to_string_lossy();
    let staged = pending.staged_exe.to_string_lossy();
    let backup = format!("{target}.old");
    let staged_dir = pending
        .staged_exe
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let log_file = pending
        .updates_dir
        .join("update-error.log")
        .to_string_lossy()
        .into_owned();

    format!(
        r#"$ErrorActionPreference = 'Stop'
$ParentPid = {parent_pid}
$TargetExe = {target_q}
$StagedExe = {staged_q}
$BackupExe = {backup_q}
$StagedDir = {staged_dir_q}
$ExpectedHash = {hash_q}
$LogFile = {log_q}

function Write-ErrLog([string]$msg) {{
    try {{
        $stamp = (Get-Date).ToString('o')
        Add-Content -LiteralPath $LogFile -Value "[$stamp] $msg" -Encoding UTF8
    }} catch {{}}
}}

try {{
    # 1. 等待旧主进程彻底退出并释放可执行文件句柄（最多 20 秒）。
    for ($i = 0; $i -lt 100; $i++) {{
        if (-not (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue)) {{
            break
        }}
        Start-Sleep -Milliseconds 200
    }}
    Start-Sleep -Milliseconds 250

    if (-not (Test-Path -LiteralPath $StagedExe)) {{
        throw "Staged executable not found"
    }}
    $stagedHash = (Get-FileHash -LiteralPath $StagedExe -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($stagedHash -cne $ExpectedHash) {{
        throw "Staged SHA-256 mismatch"
    }}

    # 2. 带重试执行 .old 备份与新文件复制，应对杀毒软件瞬时扫描占用。
    $swapped = $false
    $lastErr = $null
    for ($attempt = 0; $attempt -lt 30; $attempt++) {{
        $movedOld = $false
        try {{
            if (Test-Path -LiteralPath $BackupExe) {{
                Remove-Item -LiteralPath $BackupExe -Force -ErrorAction SilentlyContinue
            }}
            if (Test-Path -LiteralPath $TargetExe) {{
                Move-Item -LiteralPath $TargetExe -Destination $BackupExe -Force
                $movedOld = $true
            }}
            Copy-Item -LiteralPath $StagedExe -Destination $TargetExe -Force
            $newHash = (Get-FileHash -LiteralPath $TargetExe -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($newHash -cne $ExpectedHash) {{
                throw "Copied executable failed SHA-256 check"
            }}
            $swapped = $true
            break
        }} catch {{
            $lastErr = $_
            if ($movedOld -and (Test-Path -LiteralPath $BackupExe)) {{
                try {{
                    if (Test-Path -LiteralPath $TargetExe) {{
                        Remove-Item -LiteralPath $TargetExe -Force -ErrorAction SilentlyContinue
                    }}
                    Move-Item -LiteralPath $BackupExe -Destination $TargetExe -Force
                }} catch {{}}
            }}
            Start-Sleep -Milliseconds 200
        }}
    }}

    if (-not $swapped) {{
        throw "Failed to replace executable: $lastErr"
    }}

    # 3. 启动新版程序。
    $workDir = Split-Path -Parent $TargetExe
    Start-Process -FilePath $TargetExe -WorkingDirectory $workDir

    # 4. 尽最大努力清理暂存文件与自身脚本。
    if ($StagedDir -and (Test-Path -LiteralPath $StagedDir)) {{
        Remove-Item -LiteralPath $StagedDir -Recurse -Force -ErrorAction SilentlyContinue
    }}
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
}} catch {{
    Write-ErrLog $_.Exception.Message
    exit 1
}}
"#,
        parent_pid = parent_pid,
        target_q = ps_single_quote(&target),
        staged_q = ps_single_quote(&staged),
        backup_q = ps_single_quote(&backup),
        staged_dir_q = ps_single_quote(&staged_dir),
        hash_q = ps_single_quote(&pending.exe_sha256.to_ascii_lowercase()),
        log_q = ps_single_quote(&log_file),
    )
}

#[cfg(windows)]
fn can_write_directory(dir: &Path) -> bool {
    let probe = dir.join(format!(".nexora-update-probe-{}", std::process::id()));
    if fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok()
    {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

/// 在主进程即将退出且后台保存排空后拉起隐藏的外部自更新接力进程。
#[cfg(windows)]
pub fn launch_pending_update(pending: &PendingInstall) -> io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fs::create_dir_all(&pending.updates_dir)?;
    let script_path = pending.updates_dir.join("apply-update.ps1");
    let script = generate_updater_script(pending, std::process::id());
    // 写入 UTF-8 BOM，确保 Windows PowerShell 5.1 正确解析中文目录路径。
    let mut bytes = Vec::with_capacity(script.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(script.as_bytes());
    fs::write(&script_path, bytes)?;

    let writable = pending.target_exe.parent().is_some_and(can_write_directory);
    if writable {
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(&script_path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
    } else {
        let script_q = ps_single_quote(&script_path.to_string_lossy());
        let elevate_cmd = format!(
            "Start-Process -FilePath 'powershell.exe' -Verb RunAs -WindowStyle Hidden -ArgumentList @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-File',{script_q})"
        );
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &elevate_cmd,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn launch_pending_update(_pending: &PendingInstall) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "self-update installer is only supported on Windows",
    ))
}

/// 启动时静默清理上一次自更新残留的 `.old` 备份与过时暂存文件。
pub fn cleanup_stale_updates(root: &Path) {
    if let Ok(current) = std::env::current_exe() {
        let clean = strip_verbatim_prefix(&current);
        let backup = PathBuf::from(format!("{}.old", clean.to_string_lossy()));
        let _ = fs::remove_file(backup);
    }
    let updates = root.join("updates");
    let _ = fs::remove_file(updates.join("apply-update.ps1"));
    if let Ok(entries) = fs::read_dir(&updates) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && (name.ends_with(".part") || name.starts_with("staged-"))
            {
                if path.is_dir() {
                    let _ = fs::remove_dir_all(path);
                } else {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::DeflateEncoder};

    fn make_single_entry_zip(entry_name: &str, content: &[u8], deflate: bool) -> Vec<u8> {
        let crc = {
            let mut h = Crc32::new();
            h.update(content);
            h.finalize()
        };
        let (method, payload) = if deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(content).unwrap();
            (8u16, enc.finish().unwrap())
        } else {
            (0u16, content.to_vec())
        };
        let name = entry_name.as_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&payload);

        let cd_offset = out.len() as u32;
        out.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name);

        let cd_size = out.len() as u32 - cd_offset;
        out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn parses_digests_and_validates_official_hosts() {
        let notes = format!(
            "Windows x64 轻量版。\n\n- ZIP SHA-256: {}\n- Nexora.exe SHA-256: {}",
            "A".repeat(64),
            "b".repeat(64)
        );
        let (zip_h, exe_h) = parse_release_digests(&notes);
        assert_eq!(zip_h.as_deref(), Some("a".repeat(64).as_str()));
        assert_eq!(exe_h.as_deref(), Some("b".repeat(64).as_str()));
        assert_eq!(
            parse_asset_digest(Some(&format!("sha256:{}", "c".repeat(64)))),
            Some("c".repeat(64))
        );

        assert!(is_official_release_download_url(
            "https://github.com/Bing0722/Nexora/releases/download/v0.2.0/Nexora-v0.2.0-windows-x64.zip",
            "Bing0722/Nexora"
        ));
        assert!(is_official_release_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/42",
            "Bing0722/Nexora"
        ));
        assert!(!is_official_release_download_url(
            "https://mirror.evil.example/Nexora.zip",
            "Bing0722/Nexora"
        ));
        assert!(!is_official_release_download_url(
            "https://github.com/other/repo/releases/download/v1.0.0/Nexora.zip",
            "Bing0722/Nexora"
        ));
    }

    #[test]
    fn extracts_verified_single_entry_zip_and_rejects_tampering_or_zip_slip() {
        let dir = std::env::temp_dir().join(format!("nexora-updater-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut fake_pe = b"MZ\x90\x00".to_vec();
        fake_pe.resize(4096, 0x42);
        let exe_hash = encode_hex(&Sha256::digest(&fake_pe));

        let zip_bytes = make_single_entry_zip("Nexora.exe", &fake_pe, true);
        let zip_hash = encode_hex(&Sha256::digest(&zip_bytes));
        let zip_path = dir.join("release.zip");
        let dest = dir.join("staged/Nexora.exe");
        fs::write(&zip_path, &zip_bytes).unwrap();

        extract_verified_exe_from_zip(&zip_path, &dest, Some(&zip_hash), Some(&exe_hash)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), fake_pe);

        let bad_hash = "0".repeat(64);
        assert_eq!(
            extract_verified_exe_from_zip(&zip_path, &dest, Some(&bad_hash), Some(&exe_hash)),
            Err(UpdateFailure::ChecksumMismatch)
        );
        assert_eq!(
            extract_verified_exe_from_zip(&zip_path, &dest, Some(&zip_hash), Some(&bad_hash)),
            Err(UpdateFailure::ChecksumMismatch)
        );

        let slip_bytes = make_single_entry_zip("../evil.exe", &fake_pe, false);
        let slip_hash = encode_hex(&Sha256::digest(&slip_bytes));
        let slip_path = dir.join("slip.zip");
        fs::write(&slip_path, &slip_bytes).unwrap();
        assert_eq!(
            extract_verified_exe_from_zip(&slip_path, &dest, Some(&slip_hash), None),
            Err(UpdateFailure::InvalidPackage)
        );

        let pending = PendingInstall {
            version: "0.2.0".into(),
            target_exe: PathBuf::from(r"D:\Apps\My 'App'\Nexora.exe"),
            staged_exe: dest.clone(),
            exe_sha256: exe_hash.clone(),
            updates_dir: dir.clone(),
        };
        let script = generate_updater_script(&pending, 4242);
        assert!(script.contains("$ParentPid = 4242"));
        assert!(script.contains("My ''App''"));
        assert!(script.contains(&exe_hash));
        assert!(script.contains("Move-Item -LiteralPath $BackupExe -Destination $TargetExe"));

        let _ = fs::remove_dir_all(&dir);
    }
}
