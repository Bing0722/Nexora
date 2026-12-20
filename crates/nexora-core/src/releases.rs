//! GitHub 正式发布版本检查、流式下载校验与独立后台更新协调器（ADR-013）。
//!
//! 固定官方仓库来源，使用轻量单线程 Tokio 运行时在独立的 `nexora-updater` 线程内执行，
//! 与 `nexora-io` 存储线程和 GPUI 主线程完全解耦。

use crate::updater::{
    PendingInstall, UpdateFailure, extract_verified_exe_from_zip, is_official_release_download_url,
    parse_asset_digest, parse_release_digests, stage_verified_exe,
};
use async_channel::{Receiver, Sender};
use semver::Version;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// 更新检查与下载共用固定官方来源，不允许配置覆盖。
pub const REPOSITORY: &str = "https://github.com/Bing0722/Nexora";

/// 新版本的完整元数据与可校验资产信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub title: String,
    pub notes: String,
    pub page_url: String,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub asset_size: Option<u64>,
    pub zip_sha256: Option<String>,
    pub exe_sha256: Option<String>,
}

impl ReleaseInfo {
    /// 仅当资产来自 GitHub 官方发布域且具备至少一个 SHA-256 摘要时，才允许应用内自动安装。
    pub fn can_auto_install(&self) -> bool {
        let repo_path = REPOSITORY.trim_start_matches("https://github.com/");
        self.download_url
            .as_deref()
            .is_some_and(|url| is_official_release_download_url(url, repo_path))
            && (self.zip_sha256.is_some() || self.exe_sha256.is_some())
    }
}

/// 更新检查、下载、校验与安装准备的全生命周期状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Release {
    #[default]
    Idle,
    Checking,
    Current,
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying(ReleaseInfo),
    Ready {
        info: ReleaseInfo,
        staged_exe: PathBuf,
    },
    UpdateError {
        info: ReleaseInfo,
        reason: UpdateFailure,
    },
    Unavailable,
    Failed,
}

impl Release {
    pub fn info(&self) -> Option<&ReleaseInfo> {
        match self {
            Self::Available(info)
            | Self::Downloading { info, .. }
            | Self::Verifying(info)
            | Self::Ready { info, .. }
            | Self::UpdateError { info, .. } => Some(info),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Verifying(_)
        )
    }
}

#[derive(serde::Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(serde::Deserialize)]
struct ReleaseResponse {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    prerelease: bool,
    draft: bool,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

fn select_windows_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    let score = |asset: &ReleaseAsset| -> Option<u8> {
        let lower = asset.name.to_ascii_lowercase();
        if lower.ends_with(".zip") && lower.contains("windows-x64") {
            Some(3)
        } else if lower.ends_with(".zip") && lower.contains("nexora") {
            Some(2)
        } else if lower.ends_with(".exe") && lower.contains("windows-x64") {
            Some(1)
        } else {
            None
        }
    };
    assets
        .iter()
        .filter_map(|a| score(a).map(|s| (s, a)))
        .max_by_key(|(s, _)| *s)
        .map(|(_, a)| a)
}

fn compare(path: &str, body: &[u8], current: &str) -> Option<Release> {
    let r: ReleaseResponse = serde_json::from_slice(body).ok()?;
    if r.draft || r.prerelease {
        return None;
    }
    let tag = r.tag_name.strip_prefix('v').unwrap_or(&r.tag_name);
    let version = Version::parse(tag).ok()?;
    if !version.pre.is_empty() {
        return None;
    }
    let current_ver = Version::parse(current).ok()?;
    if !version.cmp_precedence(&current_ver).is_gt() {
        return Some(Release::Current);
    }

    let notes = r.body.unwrap_or_default().trim().to_owned();
    let (note_zip_sha, note_exe_sha) = parse_release_digests(&notes);
    let selected = select_windows_asset(&r.assets);
    let asset_digest = selected.and_then(|a| parse_asset_digest(a.digest.as_deref()));
    let is_exe_asset = selected.is_some_and(|a| a.name.to_ascii_lowercase().ends_with(".exe"));
    let zip_sha256 = if is_exe_asset {
        None
    } else {
        asset_digest.clone().or(note_zip_sha)
    };
    let exe_sha256 = if is_exe_asset {
        asset_digest.or(note_exe_sha)
    } else {
        note_exe_sha
    };
    let page_url = r
        .html_url
        .filter(|u| u.starts_with(&format!("https://github.com/{path}/releases/")))
        .unwrap_or_else(|| format!("https://github.com/{path}/releases/latest"));

    Some(Release::Available(ReleaseInfo {
        version: version.to_string(),
        title: r
            .name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Nexora v{version}")),
        notes,
        page_url,
        asset_name: selected.map(|a| a.name.clone()),
        download_url: selected.map(|a| a.browser_download_url.clone()),
        asset_size: selected.and_then(|a| a.size),
        zip_sha256,
        exe_sha256,
    }))
}

fn compare_tag(path: &str, tag: &str, current: &str) -> Option<Release> {
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let v = Version::parse(tag).ok()?;
    if !v.pre.is_empty() {
        return None;
    }
    Some(
        if v.cmp_precedence(&Version::parse(current).ok()?).is_gt() {
            Release::Available(ReleaseInfo {
                version: v.to_string(),
                title: format!("Nexora v{v}"),
                notes: String::new(),
                page_url: format!("https://github.com/{path}/releases/latest"),
                asset_name: None,
                download_url: None,
                asset_size: None,
                zip_sha256: None,
                exe_sha256: None,
            })
        } else {
            Release::Current
        },
    )
}

fn build_client(timeout: Duration) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("Nexora/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(12))
        .timeout(timeout)
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
}

async fn fetch(path: &str, current: &str) -> Option<Release> {
    let client = build_client(Duration::from_secs(12))?;
    let response = client
        .get(format!(
            "https://api.github.com/repos/{path}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .ok()?;
    if response.status() == reqwest::StatusCode::FORBIDDEN
        && response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v == "0")
    {
        let page = client
            .head(format!("https://github.com/{path}/releases/latest"))
            .send()
            .await
            .ok()?;
        if !page.status().is_redirection() {
            return None;
        }
        let location = page
            .headers()
            .get(reqwest::header::LOCATION)?
            .to_str()
            .ok()?;
        return from_location(path, location, current);
    }
    decode(path, response, current).await
}

fn from_location(path: &str, location: &str, current: &str) -> Option<Release> {
    let tag = location.strip_prefix(&format!("https://github.com/{path}/releases/tag/"))?;
    compare_tag(path, tag, current)
}

async fn decode(path: &str, mut response: reqwest::Response, current: &str) -> Option<Release> {
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Some(Release::Unavailable);
    }
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    compare(path, &body, current)
}

struct StateSlot {
    latest: Mutex<Release>,
    wake: Sender<()>,
}

impl StateSlot {
    fn snapshot(&self) -> Release {
        self.latest
            .lock()
            .map(|g| g.clone())
            .unwrap_or(Release::Idle)
    }

    fn publish(&self, next: Release) {
        if let Ok(mut guard) = self.latest.lock() {
            *guard = next;
        }
        // 有界(1)合并唤醒信号：中间进度自动合并，UI 收到信号后读取 latest 终态永不丢失。
        let _ = self.wake.try_send(());
    }
}

async fn download_and_verify(
    repo_path: &str,
    info: ReleaseInfo,
    updates_dir: PathBuf,
    slot: Arc<StateSlot>,
) -> Result<PathBuf, UpdateFailure> {
    if info.zip_sha256.is_none() && info.exe_sha256.is_none() {
        return Err(UpdateFailure::MissingDigest);
    }
    let mut current_url = info
        .download_url
        .clone()
        .ok_or(UpdateFailure::UntrustedSource)?;
    if !is_official_release_download_url(&current_url, repo_path) {
        return Err(UpdateFailure::UntrustedSource);
    }
    let client = build_client(Duration::from_secs(300)).ok_or(UpdateFailure::Network)?;

    // 手动跟随 GitHub Release 重定向（最多 5 跳），每一跳都强制校验官方域名。
    let mut response = None;
    for _ in 0..=5 {
        let resp = client
            .get(&current_url)
            .header("Accept-Encoding", "identity")
            .send()
            .await
            .map_err(|_| UpdateFailure::Network)?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(UpdateFailure::UntrustedSource)?;
            let next_url = reqwest::Url::parse(&current_url)
                .and_then(|base| base.join(loc))
                .map_err(|_| UpdateFailure::UntrustedSource)?
                .to_string();
            if !is_official_release_download_url(&next_url, repo_path) {
                return Err(UpdateFailure::UntrustedSource);
            }
            current_url = next_url;
            continue;
        }
        if !resp.status().is_success() {
            return Err(UpdateFailure::Network);
        }
        response = Some(resp);
        break;
    }
    let mut resp = response.ok_or(UpdateFailure::Network)?;
    let total = resp.content_length().or(info.asset_size);

    fs::create_dir_all(&updates_dir).map_err(|_| UpdateFailure::DiskWrite)?;
    let part_path = updates_dir.join(format!("Nexora-v{}.pkg.part", info.version));
    let _ = fs::remove_file(&part_path);
    let mut file = File::create_new(&part_path).map_err(|_| UpdateFailure::DiskWrite)?;

    let mut downloaded = 0u64;
    let mut last_emit = Instant::now();
    slot.publish(Release::Downloading {
        info: info.clone(),
        downloaded: 0,
        total,
    });

    while let Some(chunk) = resp.chunk().await.map_err(|_| {
        let _ = fs::remove_file(&part_path);
        UpdateFailure::Network
    })? {
        if file.write_all(&chunk).is_err() {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(UpdateFailure::DiskWrite);
        }
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if last_emit.elapsed() >= Duration::from_millis(120) {
            last_emit = Instant::now();
            slot.publish(Release::Downloading {
                info: info.clone(),
                downloaded,
                total,
            });
        }
    }
    if file.sync_all().is_err() {
        drop(file);
        let _ = fs::remove_file(&part_path);
        return Err(UpdateFailure::DiskWrite);
    }
    drop(file);

    slot.publish(Release::Verifying(info.clone()));
    let staged_dir = updates_dir.join(format!("staged-v{}", info.version));
    let staged_exe = staged_dir.join("Nexora.exe");
    let is_exe = info
        .asset_name
        .as_deref()
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".exe"));
    let zip_sha = info.zip_sha256.clone();
    let exe_sha = info.exe_sha256.clone();
    let part_for_verify = part_path.clone();
    let staged_for_verify = staged_exe.clone();

    let verify_result = tokio::task::spawn_blocking(move || {
        let res = if is_exe {
            stage_verified_exe(&part_for_verify, &staged_for_verify, exe_sha.as_deref())
        } else {
            extract_verified_exe_from_zip(
                &part_for_verify,
                &staged_for_verify,
                zip_sha.as_deref(),
                exe_sha.as_deref(),
            )
        };
        let _ = fs::remove_file(&part_for_verify);
        res
    })
    .await
    .map_err(|_| UpdateFailure::InvalidPackage)?;

    verify_result?;
    Ok(staged_exe)
}

enum UpdateCmd {
    Check { auto_download: bool },
    Download,
    CancelDownload,
}

/// 面向 UI 线程的轻量更新控制句柄，所有方法均非阻塞。
#[derive(Clone)]
pub struct Updates {
    commands: Sender<UpdateCmd>,
    slot: Arc<StateSlot>,
    updates_dir: PathBuf,
    pending_install: Arc<Mutex<Option<PendingInstall>>>,
}

impl Updates {
    /// 读取最新更新状态快照。
    pub fn snapshot(&self) -> Release {
        self.slot.snapshot()
    }

    /// 触发一次异步检查；`auto_download` 为真且资产可自动安装时自动开始下载。
    pub fn check(&self, auto_download: bool) {
        let _ = self.commands.try_send(UpdateCmd::Check { auto_download });
    }

    /// 开始下载当前已发现的更新包。
    pub fn download(&self) {
        let _ = self.commands.try_send(UpdateCmd::Download);
    }

    /// 取消进行中的更新包下载并清理临时分片。
    pub fn cancel_download(&self) {
        let _ = self.commands.try_send(UpdateCmd::CancelDownload);
    }

    /// 校验暂存包并登记待退出后执行的原子替换脚本。
    pub fn prepare_install(&self) -> Result<(), UpdateFailure> {
        let Release::Ready { info, staged_exe } = self.snapshot() else {
            return Err(UpdateFailure::InvalidPackage);
        };
        let pending = PendingInstall::prepare(info.version, staged_exe, self.updates_dir.clone())?;
        if let Ok(mut guard) = self.pending_install.lock() {
            *guard = Some(pending);
        }
        Ok(())
    }
}

/// 后台更新线程句柄；主窗口退出且本地保存线程排空后调用 [`Self::shutdown_and_apply`]。
pub struct UpdateWorker {
    commands: Sender<UpdateCmd>,
    pending_install: Arc<Mutex<Option<PendingInstall>>>,
    handle: thread::JoinHandle<()>,
}

impl UpdateWorker {
    /// 关闭更新后台线程并等待退出；若存在已准备的待安装更新则拉起外部替换脚本。
    pub fn shutdown_and_apply(self) -> io::Result<bool> {
        self.commands.close();
        let _ = self.handle.join();
        let pending = self.pending_install.lock().ok().and_then(|mut g| g.take());
        if let Some(pending) = pending {
            crate::updater::launch_pending_update(&pending)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

/// 启动独立 `nexora-updater` 后台更新线程，返回控制句柄、合并唤醒通道及线程句柄。
pub fn start_updates(
    updates_dir: PathBuf,
    current_version: &'static str,
) -> io::Result<(Updates, Receiver<()>, UpdateWorker)> {
    let (cmd_tx, cmd_rx) = async_channel::bounded(16);
    let (wake_tx, wake_rx) = async_channel::bounded(1);
    let slot = Arc::new(StateSlot {
        latest: Mutex::new(Release::Idle),
        wake: wake_tx,
    });
    let pending_install = Arc::new(Mutex::new(None));
    let worker_slot = slot.clone();
    let worker_dir = updates_dir.clone();

    let handle = thread::Builder::new()
        .name("nexora-updater".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                let repo_path = REPOSITORY.trim_start_matches("https://github.com/");
                let mut active_download: Option<(
                    ReleaseInfo,
                    tokio::task::JoinHandle<Result<PathBuf, UpdateFailure>>,
                )> = None;

                loop {
                    tokio::select! {
                        biased;
                        cmd = cmd_rx.recv() => {
                            let Ok(cmd) = cmd else {
                                if let Some((_, handle)) = active_download.take() {
                                    handle.abort();
                                }
                                break;
                            };
                            match cmd {
                                UpdateCmd::Check { auto_download } => {
                                    if active_download.is_some() {
                                        continue;
                                    }
                                    worker_slot.publish(Release::Checking);
                                    let status = fetch(repo_path, current_version)
                                        .await
                                        .unwrap_or(Release::Failed);
                                    if let Release::Available(ref info) = status
                                        && auto_download
                                        && info.can_auto_install()
                                    {
                                        let info_clone = info.clone();
                                        worker_slot.publish(status);
                                        let dl = tokio::spawn(download_and_verify(
                                            repo_path,
                                            info_clone.clone(),
                                            worker_dir.clone(),
                                            worker_slot.clone(),
                                        ));
                                        active_download = Some((info_clone, dl));
                                    } else {
                                        worker_slot.publish(status);
                                    }
                                }
                                UpdateCmd::Download => {
                                    if active_download.is_some() {
                                        continue;
                                    }
                                    let info_opt = match worker_slot.snapshot() {
                                        Release::Available(info)
                                        | Release::UpdateError { info, .. } => Some(info),
                                        _ => None,
                                    };
                                    if let Some(info) = info_opt {
                                        let dl = tokio::spawn(download_and_verify(
                                            repo_path,
                                            info.clone(),
                                            worker_dir.clone(),
                                            worker_slot.clone(),
                                        ));
                                        active_download = Some((info, dl));
                                    }
                                }
                                UpdateCmd::CancelDownload => {
                                    if let Some((info, handle)) = active_download.take() {
                                        handle.abort();
                                        let part = worker_dir
                                            .join(format!("Nexora-v{}.pkg.part", info.version));
                                        let _ = fs::remove_file(part);
                                        worker_slot.publish(Release::Available(info));
                                    }
                                }
                            }
                        }
                        done = async {
                            if let Some((_, handle)) = &mut active_download {
                                Some(handle.await)
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            if let Some(join_res) = done
                                && let Some((info, _)) = active_download.take()
                            {
                                match join_res {
                                    Ok(Ok(staged_exe)) => {
                                        worker_slot.publish(Release::Ready { info, staged_exe });
                                    }
                                    Ok(Err(reason)) => {
                                        worker_slot.publish(Release::UpdateError { info, reason });
                                    }
                                    Err(_) => {
                                        worker_slot.publish(Release::Available(info));
                                    }
                                }
                            }
                        }
                    }
                }
            });
        })?;

    Ok((
        Updates {
            commands: cmd_tx.clone(),
            slot,
            updates_dir,
            pending_install: pending_install.clone(),
        },
        wake_rx,
        UpdateWorker {
            commands: cmd_tx,
            pending_install,
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_redirect_must_belong_to_source() {
        assert!(
            from_location("a/b", "https://github.com/a/b/releases/tag/v1.0.0", "0.1.0").is_some()
        );
        assert!(
            from_location("a/b", "https://github.com/a/c/releases/tag/v1.0.0", "0.1.0").is_none()
        );
        assert!(
            from_location(
                "a/b",
                "https://github.com/a/b/releases/tag/v1.0.0-beta",
                "0.1.0"
            )
            .is_none()
        );
    }

    #[test]
    fn compares_stable_tags_and_parses_release_notes_and_digests() {
        let zip_hash = "a".repeat(64);
        let exe_hash = "b".repeat(64);
        let body = format!(
            r#"{{
                "tag_name":"v0.2.0",
                "name":"Nexora v0.2.0",
                "body":"新增通知与更新\n\n- ZIP SHA-256: {zip_hash}\n- Nexora.exe SHA-256: {exe_hash}",
                "html_url":"https://github.com/Bing0722/Nexora/releases/tag/v0.2.0",
                "prerelease":false,
                "draft":false,
                "assets":[{{
                    "name":"Nexora-v0.2.0-windows-x64.zip",
                    "browser_download_url":"https://github.com/Bing0722/Nexora/releases/download/v0.2.0/Nexora-v0.2.0-windows-x64.zip",
                    "size":12345678
                }}]
            }}"#
        );
        let parsed = compare("Bing0722/Nexora", body.as_bytes(), "0.1.22").unwrap();
        let Release::Available(info) = parsed else {
            panic!("expected Available");
        };
        assert_eq!(info.version, "0.2.0");
        assert!(info.notes.contains("新增通知与更新"));
        assert_eq!(info.asset_size, Some(12_345_678));
        assert_eq!(info.zip_sha256.as_deref(), Some(zip_hash.as_str()));
        assert_eq!(info.exe_sha256.as_deref(), Some(exe_hash.as_str()));
        assert!(info.can_auto_install());

        assert_eq!(
            compare("Bing0722/Nexora", body.as_bytes(), "0.2.0"),
            Some(Release::Current)
        );
        assert_eq!(
            compare(
                "a/b",
                br#"{"tag_name":"v2.0.0-beta.1","prerelease":true,"draft":false}"#,
                "1.0.0"
            ),
            None
        );
    }

    #[tokio::test]
    async fn missing_release_is_distinct_from_network_failure() {
        use std::io::Read;
        for (status, expected) in [(404, Some(Release::Unavailable)), (503, None)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 2048];
                assert!(socket.read(&mut buf).unwrap() > 0);
                write!(
                    socket,
                    "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://{addr}"))
                .send()
                .await
                .unwrap();
            assert_eq!(decode("a/b", response, "0.1.0").await, expected);
            server.join().unwrap();
        }
    }
}
