//! 集中管理的简体中文与英文界面文案。
//!
//! 遵循 GPUI Kit 设计规范：导航使用简洁名词，按钮使用明确动词，
//! 打开弹窗的按钮带单字符省略号 `…`，英文采用 sentence case，短标签不加句号。

use nexora_core::{BackdropStyle, Job, Page, ThemePreset};

#[inline]
pub const fn tr(english: bool, zh: &'static str, en: &'static str) -> &'static str {
    if english { en } else { zh }
}

pub const fn page_title(page: Page, english: bool) -> &'static str {
    match page {
        Page::Overview => tr(english, "概览", "Overview"),
        Page::Packages => tr(english, "软件包", "Packages"),
        Page::Plugins => tr(english, "插件", "Plugins"),
        Page::Tasks => tr(english, "后台任务", "Tasks"),
        Page::Logs => tr(english, "运行日志", "Logs"),
        Page::Settings => tr(english, "设置…", "Settings…"),
    }
}

pub const fn settings_dialog_title(english: bool) -> &'static str {
    tr(english, "设置", "Settings")
}

pub fn job_label(job: &Job, english: bool) -> &'static str {
    use nexora_core::{Activity, PackageMutationKind::*};
    match job {
        Job::Record(activity, _) => match activity {
            Activity::Package(Install, _) => tr(english, "安装", "Install"),
            Activity::Package(Upgrade, _) => pkg_upgrade_btn(english),
            Activity::Package(Uninstall, _) => pkg_uninstall_btn(english),
            Activity::Update(_) => tr(english, "准备 Nexora 更新包", "Prepare Nexora update"),
            Activity::UpdateStopped => tr(english, "更新下载已停止", "Update download stopped"),
            Activity::UpdateCheck => tr(english, "检查 Nexora 更新", "Check Nexora updates"),
            Activity::PackageCheck => tr(english, "检查软件包更新", "Check package updates"),
            Activity::Refresh => tr(english, "刷新软件包", "Refresh packages"),
        },
        Job::Load => tr(english, "加载工作站配置", "Load preferences"),
        Job::Check => tr(english, "检查便携目录", "Check portable folder"),
        Job::Save(_) => tr(english, "保存偏好设置", "Save preferences"),
        Job::LoadViewSchema(_) => tr(english, "刷新软件包视图", "Reload packages view"),
        Job::LoadPackageSnapshot(_) => tr(english, "读取缓存快照", "Load cached snapshot"),
        Job::SavePackageSnapshot(_) => tr(english, "保存软件包快照", "Save package snapshot"),
    }
}

pub fn entry_label(job: &Job, en: bool) -> String {
    use nexora_core::Activity;
    let label = job_label(job, en);
    match job {
        Job::Record(Activity::Package(_, detail) | Activity::Update(detail), _) => {
            format!("{label} · {detail}")
        }
        Job::LoadPackageSnapshot(source) => format!("{label} · {source}"),
        _ => label.into(),
    }
}
pub fn level_label(level: nexora_core::Level, en: bool) -> &'static str {
    use nexora_core::Level::*;
    match level {
        Info => tr(en, "信息", "Info"),
        Warning => tr(en, "警告", "Warning"),
        Error => tr(en, "错误", "Error"),
    }
}

pub const fn theme_name(preset: ThemePreset, english: bool) -> &'static str {
    match preset {
        ThemePreset::System => tr(english, "跟随系统", "System"),
        ThemePreset::Obsidian => tr(english, "黑曜石", "Obsidian"),
        ThemePreset::Aurora => tr(english, "极光青", "Aurora"),
        ThemePreset::Frost => tr(english, "云霜白", "Frost"),
        ThemePreset::Amethyst => tr(english, "暮紫晶", "Amethyst"),
        ThemePreset::Sand => tr(english, "暖砂晨", "Sand"),
    }
}

pub const fn theme_desc(preset: ThemePreset, english: bool) -> &'static str {
    match preset {
        ThemePreset::System => tr(english, "随系统深浅自动切换", "Match system appearance"),
        ThemePreset::Obsidian => tr(english, "深碳底色与电光靛蓝", "Deep carbon & indigo"),
        ThemePreset::Aurora => tr(english, "深海青影与冷冽微光", "Deep teal & cyan glow"),
        ThemePreset::Frost => tr(english, "清透瓷白与海蓝强调", "Frosted porcelain light"),
        ThemePreset::Amethyst => tr(english, "静谧暮紫与柔和晶光", "Twilight violet crystal"),
        ThemePreset::Sand => tr(english, "温润米砂与琥珀暖色", "Warm sand & amber"),
    }
}

pub const fn backdrop_name(backdrop: BackdropStyle, english: bool) -> &'static str {
    match backdrop {
        BackdropStyle::LiquidGlass => tr(english, "液态玻璃", "Liquid Glass"),
        BackdropStyle::Acrylic => tr(english, "亚克力", "Acrylic"),
        BackdropStyle::Mica => tr(english, "云母", "Mica"),
        BackdropStyle::MicaAlt => tr(english, "深层云母", "Mica Alt"),
        BackdropStyle::Opaque => tr(english, "纯色", "Opaque"),
    }
}

pub const fn backdrop_desc(backdrop: BackdropStyle, english: bool) -> &'static str {
    match backdrop {
        BackdropStyle::LiquidGlass => tr(
            english,
            "斜向天光折射、镜面高光与高可读厚磨砂浮层。",
            "Diagonal refraction, specular rims, and dense frosted overlays.",
        ),
        BackdropStyle::Acrylic => tr(
            english,
            "柔和半透明磨砂，浮层自动提高不透明度以保证清晰度。",
            "Soft translucent blur with denser elevated overlays.",
        ),
        BackdropStyle::Mica => tr(
            english,
            "Windows 11 原生云母背景，轻盈低功耗。",
            "Native Windows 11 Mica tint with low compositing cost.",
        ),
        BackdropStyle::MicaAlt => tr(
            english,
            "层次更深的原生云母材质，适合长时专注工作。",
            "Deeper native Mica surface for focused sessions.",
        ),
        BackdropStyle::Opaque => tr(
            english,
            "经典实底平面基线，无额外半透明合成开销。",
            "Solid flat baseline without translucent compositing.",
        ),
    }
}

pub const fn workspace_group(english: bool) -> &'static str {
    tr(english, "工作区", "Workspace")
}

pub const fn unknown_value(english: bool) -> &'static str {
    tr(english, "未知", "Unknown")
}

pub const fn schema_invalid_title(english: bool) -> &'static str {
    tr(
        english,
        "视图 Schema 校验失败（已隔离）",
        "View schema invalid (isolated)",
    )
}

pub const fn schema_error_path(english: bool) -> &'static str {
    tr(english, "字段路径", "Field path")
}

pub const fn schema_reload(english: bool) -> &'static str {
    tr(english, "重新加载 Schema", "Reload schema")
}

pub const fn schema_io_error(english: bool) -> &'static str {
    tr(
        english,
        "无法读取 views/packages.json，已保留上次有效快照",
        "Could not read views/packages.json; keeping last valid snapshot",
    )
}

pub const fn runtime_unavailable_warning(english: bool) -> &'static str {
    tr(
        english,
        "运行时服务不可用，归属列暂显示未知。",
        "Runtime service unavailable; ownership column shows Unknown.",
    )
}

pub const fn schema_partial_warning(english: bool) -> &'static str {
    tr(
        english,
        "部分来源暂不可用，缺失字段显示未知。",
        "Some sources are unavailable; missing fields show Unknown.",
    )
}

pub const fn schema_reloaded_ok(english: bool) -> &'static str {
    tr(english, "视图 Schema 已刷新。", "View schema reloaded.")
}

pub const fn data_origin_sample(english: bool) -> &'static str {
    tr(english, "示例数据", "Sample data")
}

pub const fn data_origin_cached(english: bool) -> &'static str {
    tr(english, "缓存快照", "Cached snapshot")
}

pub const fn data_origin_live_saving(english: bool) -> &'static str {
    tr(english, "实时采集（保存中…）", "Live scan (saving…)")
}

pub const fn data_origin_live_saved(english: bool) -> &'static str {
    tr(english, "实时已保存", "Live & saved")
}

pub const fn packages_query_busy(english: bool) -> &'static str {
    tr(
        english,
        "采集队列繁忙，请稍后重试。",
        "Scan queue is busy; try again.",
    )
}

pub const fn packages_query_failed(english: bool) -> &'static str {
    tr(
        english,
        "实时采集失败，已保留当前显示结果。",
        "Live scan failed; keeping previous results.",
    )
}

pub const fn packages_host_disconnected(english: bool) -> &'static str {
    tr(
        english,
        "插件宿主已断开，界面保持可用，可稍后重启。",
        "Plugin host disconnected; UI remains responsive.",
    )
}

pub const fn snapshot_storage_error_prefix(english: bool) -> &'static str {
    tr(english, "快照存储异常", "Snapshot storage issue")
}

pub const fn packages_refreshed_ok(english: bool) -> &'static str {
    tr(english, "软件包快照已更新。", "Package snapshot updated.")
}

pub const fn orphan_prefix_warning(english: bool) -> &'static str {
    tr(
        english,
        "检测到未匹配 Node.js 运行时的孤儿 npm 前缀，相关条目已标为未知。",
        "Detected orphan npm prefix without matching Node.js runtime; marked as Unknown.",
    )
}

pub const fn pkg_install_btn(english: bool) -> &'static str {
    tr(english, "安装软件包…", "Install package…")
}

pub const fn pkg_install_short_btn(english: bool) -> &'static str {
    tr(english, "安装…", "Install…")
}

pub const fn pkg_row_actions_label(english: bool) -> &'static str {
    tr(english, "更多操作", "More actions")
}

pub const fn pkg_paths_popover_btn(english: bool) -> &'static str {
    tr(english, "路径详情", "Paths")
}

pub const fn pkg_open_dir_btn(english: bool) -> &'static str {
    tr(english, "打开目录", "Open folder")
}

pub const fn pkg_empty_filtered(english: bool) -> &'static str {
    tr(
        english,
        "没有符合当前筛选条件的软件包",
        "No packages match the current filters",
    )
}

pub const fn pkg_empty_none(english: bool) -> &'static str {
    tr(
        english,
        "当前环境尚未发现全局软件包",
        "No global packages found in this environment",
    )
}

pub const fn pkg_clear_filters(english: bool) -> &'static str {
    tr(english, "清除筛选", "Clear filters")
}

pub const fn pkg_scanning_empty(english: bool) -> &'static str {
    tr(english, "正在扫描本地软件包…", "Scanning local packages…")
}

pub const fn pkg_check_updates_btn(english: bool) -> &'static str {
    tr(english, "检查升级", "Check upgrades")
}

pub const fn pkg_checking_updates(english: bool) -> &'static str {
    tr(english, "检查升级中…", "Checking…")
}

pub const fn pkg_refresh_btn(english: bool) -> &'static str {
    tr(english, "刷新", "Refresh")
}

pub const fn pkg_env_all(english: bool) -> &'static str {
    tr(english, "全部环境", "All environments")
}

pub const fn pkg_env_active_badge(english: bool) -> &'static str {
    tr(english, "当前 PATH", "Active PATH")
}

pub const fn pkg_env_secondary_badge(english: bool) -> &'static str {
    tr(english, "其他路径", "Other path")
}

pub const fn pkg_env_orphan_badge(english: bool) -> &'static str {
    tr(english, "独立前缀", "Orphan prefix")
}

pub const fn pkg_search_placeholder(english: bool) -> &'static str {
    tr(
        english,
        "搜索包名、版本或路径…",
        "Search name, version, or path…",
    )
}

pub const fn pkg_filter_all(english: bool) -> &'static str {
    tr(english, "全部", "All")
}

pub fn pkg_filter_outdated(count: usize, english: bool) -> String {
    if english {
        format!("Upgrades ({count})")
    } else {
        format!("可升级 ({count})")
    }
}

pub fn pkg_no_installations_for(provider: &str, english: bool) -> String {
    if english {
        format!("No {provider} installation paths detected yet. Refresh to scan.")
    } else {
        format!("尚未检测到可用的 {provider} 安装路径，请点击刷新扫描。")
    }
}

pub fn pkg_paths_popover_title_for(provider: &str, english: bool) -> String {
    if english {
        format!("Detected {provider} environment paths")
    } else {
        format!("检测到的 {provider} 环境路径")
    }
}

pub fn pkg_bin_path_label(provider: &str, english: bool) -> String {
    if english {
        format!("{provider} path")
    } else {
        format!("{provider} 路径")
    }
}

pub fn pkg_install_dialog_title_for(provider: &str, english: bool) -> String {
    if english {
        format!("Install global {provider} package")
    } else {
        format!("安装全局 {provider} 软件包")
    }
}

pub fn pkg_target_env_label_for(provider: &str, english: bool) -> String {
    if english {
        format!("Target {provider} environment and path")
    } else {
        format!("目标 {provider} 环境与路径")
    }
}

pub fn pkg_uninstall_warn_for(provider: &str, english: bool) -> String {
    if english {
        format!(
            "This removes the package from the selected global {provider} prefix. Canceling makes no changes."
        )
    } else {
        format!("此操作将从所选 {provider} 全局前缀中移除该包，取消不会产生任何系统修改。")
    }
}

pub const fn pkg_upgrade_btn(english: bool) -> &'static str {
    tr(english, "升级…", "Upgrade…")
}

pub fn pkg_upgrade_to_btn(version: &str, english: bool) -> String {
    if english {
        format!("Upgrade to {version}…")
    } else {
        format!("升级至 {version}…")
    }
}

pub const fn pkg_uninstall_btn(english: bool) -> &'static str {
    tr(english, "卸载…", "Uninstall…")
}

pub const fn pkg_latest_unchecked(english: bool) -> &'static str {
    tr(english, "未检查", "Unchecked")
}

pub const fn pkg_latest_current(english: bool) -> &'static str {
    tr(english, "最新", "Up to date")
}

pub const fn pkg_install_spec_label(english: bool) -> &'static str {
    tr(
        english,
        "包名或版本（如 typescript 或 @biomejs/biome@1.9.4）",
        "Package name or version (e.g. typescript or @biomejs/biome@1.9.4)",
    )
}

pub const fn pkg_install_spec_placeholder(english: bool) -> &'static str {
    tr(english, "例如 typescript", "e.g. typescript")
}

pub const fn pkg_command_preview_label(english: bool) -> &'static str {
    tr(english, "将执行的命令", "Command to run")
}

pub const fn pkg_confirm_install(english: bool) -> &'static str {
    tr(english, "确认安装", "Install")
}

pub const fn pkg_confirm_upgrade(english: bool) -> &'static str {
    tr(english, "确认升级", "Upgrade")
}

pub const fn pkg_confirm_uninstall(english: bool) -> &'static str {
    tr(english, "确认卸载", "Uninstall")
}

pub const fn pkg_cancel(english: bool) -> &'static str {
    tr(english, "取消", "Cancel")
}

pub const fn pkg_upgrade_dialog_title(english: bool) -> &'static str {
    tr(english, "升级全局软件包", "Upgrade global package")
}

pub const fn pkg_uninstall_dialog_title(english: bool) -> &'static str {
    tr(english, "卸载全局软件包", "Uninstall global package")
}

pub fn pkg_operation(kind: nexora_core::PackageMutationKind, english: bool) -> &'static str {
    use nexora_core::PackageMutationKind::*;
    match kind {
        Install => tr(english, "正在安装", "Installing"),
        Upgrade => tr(english, "正在升级", "Upgrading"),
        Uninstall => tr(english, "正在卸载", "Uninstalling"),
    }
}
pub const fn pkg_queued(english: bool) -> &'static str {
    tr(english, "正在排队…", "Queued…")
}

pub const fn pkg_outdated_done(english: bool) -> &'static str {
    tr(english, "可升级版本检查完成。", "Upgrade check finished.")
}

pub const fn pkg_outdated_failed(english: bool) -> &'static str {
    tr(
        english,
        "检查升级失败，请稍后重试。",
        "Upgrade check failed; try again later.",
    )
}

pub const fn pkg_mutation_ok(english: bool) -> &'static str {
    tr(
        english,
        "操作完成，正在刷新列表。",
        "Operation succeeded; refreshing list.",
    )
}

pub const fn pkg_mutation_timeout(english: bool) -> &'static str {
    tr(
        english,
        "操作超时，结果尚未确认。请刷新列表核对版本，避免重复操作。",
        "Operation timed out. Refresh to verify the version before trying again.",
    )
}

pub const fn pkg_mutation_failed(english: bool) -> &'static str {
    tr(
        english,
        "操作失败，请核对当前版本、权限和网络。",
        "Operation failed; check permissions or network.",
    )
}

pub const fn pkg_node_path_label(english: bool) -> &'static str {
    tr(english, "Node 路径", "Node path")
}

pub const fn pkg_prefix_path_label(english: bool) -> &'static str {
    tr(english, "全局包目录", "Global modules")
}

pub const fn pkg_menu_details(english: bool) -> &'static str {
    tr(english, "查看详情…", "View details…")
}

pub const fn pkg_menu_open_location(english: bool) -> &'static str {
    tr(english, "打开位置", "Open location")
}

pub const fn pkg_copy_path_tooltip(english: bool) -> &'static str {
    tr(english, "复制路径", "Copy path")
}

pub const fn pkg_detail_sheet_title(english: bool) -> &'static str {
    tr(english, "软件包详情", "Package details")
}

pub const fn pkg_detail_description(english: bool) -> &'static str {
    tr(english, "描述", "Description")
}

pub const fn pkg_detail_no_description(english: bool) -> &'static str {
    tr(english, "暂无描述信息。", "No description available.")
}

pub const fn pkg_detail_bins(english: bool) -> &'static str {
    tr(english, "命令行入口", "CLI commands")
}

pub const fn pkg_detail_homepage(english: bool) -> &'static str {
    tr(english, "主页", "Homepage")
}

pub const fn pkg_detail_install_path(english: bool) -> &'static str {
    tr(english, "安装位置", "Install path")
}

pub const fn pkg_open_dir_failed(english: bool) -> &'static str {
    tr(english, "无法打开目标目录。", "Could not open directory.")
}

pub fn pkg_selected_count(count: usize, english: bool) -> String {
    if english {
        format!("{count} selected")
    } else {
        format!("已选 {count} 项")
    }
}

pub const fn pkg_select(english: bool) -> &'static str {
    tr(english, "选择", "Select")
}

pub const fn pkg_clear_selection(english: bool) -> &'static str {
    tr(english, "取消选择", "Cancel selection")
}

pub const fn pkg_batch_upgrade_title(english: bool) -> &'static str {
    tr(english, "批量升级软件包", "Upgrade selected packages")
}

pub const fn pkg_batch_uninstall_title(english: bool) -> &'static str {
    tr(english, "批量卸载软件包", "Uninstall selected packages")
}

pub const fn pkg_confirm_batch_upgrade(english: bool) -> &'static str {
    tr(english, "确认批量升级", "Upgrade all")
}

pub const fn pkg_confirm_batch_uninstall(english: bool) -> &'static str {
    tr(english, "确认批量卸载", "Uninstall all")
}

pub fn pkg_batch_more_items(count: usize, english: bool) -> String {
    if english {
        format!("…and {count} more")
    } else {
        format!("…另有 {count} 项")
    }
}

pub fn pkg_batch_done_ok(ok: usize, total: usize, english: bool) -> String {
    if english {
        format!("Batch operation finished ({ok}/{total}).")
    } else {
        format!("批量操作完成（成功 {ok}/{total}）。")
    }
}

pub fn pkg_batch_done_partial(ok: usize, total: usize, failed: usize, english: bool) -> String {
    if english {
        format!("Batch finished with errors ({ok}/{total} ok, {failed} failed).")
    } else {
        format!("批量操作部分失败（成功 {ok}/{total}，失败 {failed}）。")
    }
}

pub const fn pkg_select_all_label(english: bool) -> &'static str {
    tr(english, "全选当前列表", "Select all visible")
}

pub const fn pkg_detail_runtime(english: bool) -> &'static str {
    tr(english, "所属运行时", "Runtime")
}

pub const fn portable_edition(english: bool) -> &'static str {
    tr(english, "轻量版", "Portable")
}

pub const fn toggle_sidebar(english: bool, collapsed: bool) -> &'static str {
    if collapsed {
        tr(english, "展开侧栏 (Ctrl+B)", "Expand sidebar (Ctrl+B)")
    } else {
        tr(english, "收起侧栏 (Ctrl+B)", "Collapse sidebar (Ctrl+B)")
    }
}

pub const fn quick_appearance(english: bool) -> &'static str {
    tr(english, "快捷外观", "Quick appearance")
}

pub const fn open_full_settings(english: bool) -> &'static str {
    tr(english, "打开完整设置…", "Open full settings…")
}

pub const fn close(english: bool) -> &'static str {
    tr(english, "关闭", "Close")
}

pub const fn checking(english: bool) -> &'static str {
    tr(english, "检查中…", "Checking…")
}

pub const fn saving(english: bool) -> &'static str {
    tr(english, "正在保存…", "Saving…")
}

pub const fn running(english: bool) -> &'static str {
    tr(english, "运行中", "Running")
}

pub const fn view_all(english: bool) -> &'static str {
    tr(english, "查看全部", "View all")
}

pub const fn reset_filter(english: bool) -> &'static str {
    tr(english, "显示全部", "Show all")
}

pub const fn status_success(english: bool) -> &'static str {
    tr(english, "成功", "Success")
}

pub const fn status_failed(english: bool) -> &'static str {
    tr(english, "失败", "Failed")
}

pub const fn status_unlogged(english: bool) -> &'static str {
    tr(english, "未写入", "Not logged")
}

pub const fn filter_all(english: bool) -> &'static str {
    tr(english, "全部", "All")
}

pub const fn hero_title(english: bool) -> &'static str {
    tr(english, "模块化个人工作站", "Modular personal workstation")
}

pub const fn portable_ready(english: bool) -> &'static str {
    tr(
        english,
        "配置有效，程序目录可读写。",
        "Settings are valid and the folder is writable.",
    )
}

pub const fn portable_failed(english: bool) -> &'static str {
    tr(
        english,
        "请检查配置文件格式和目录写入权限。",
        "Check settings format and folder write access.",
    )
}

pub const fn portable_pending(english: bool) -> &'static str {
    tr(
        english,
        "设置与滚动日志随程序保存于同一目录。",
        "Settings and rotating logs stay beside the executable.",
    )
}

pub const fn err_rejected(english: bool) -> &'static str {
    tr(
        english,
        "命令未受理，后台队列可能已满，请稍后重试。",
        "Command was not accepted. The queue may be full; try again.",
    )
}

pub const fn err_settings_session_only(english: bool) -> &'static str {
    tr(
        english,
        "设置仅在本次会话生效，请检查配置文件与写入权限。",
        "Changes apply to this session only. Check settings and write access.",
    )
}

pub const fn err_log_write(english: bool) -> &'static str {
    tr(
        english,
        "运行日志写入失败，请检查 logs 目录权限。",
        "Could not write logs. Check write access for the logs folder.",
    )
}

pub const fn no_records(english: bool) -> &'static str {
    tr(english, "暂无会话记录", "No session records yet")
}

pub const fn no_filtered_records(english: bool) -> &'static str {
    tr(
        english,
        "当前筛选条件下没有匹配记录。",
        "No records match the current filter.",
    )
}

pub const fn section_appearance(english: bool) -> &'static str {
    tr(english, "外观与材质", "Appearance")
}

pub const fn section_language(english: bool) -> &'static str {
    tr(english, "界面语言", "Language")
}

pub const fn section_portable(english: bool) -> &'static str {
    tr(english, "便携数据", "Portable data")
}

pub const fn section_shortcuts(english: bool) -> &'static str {
    tr(english, "快捷键", "Shortcuts")
}

pub const fn theme_label(english: bool) -> &'static str {
    tr(english, "主题预设", "Theme preset")
}

pub const fn backdrop_label(english: bool) -> &'static str {
    tr(english, "窗口材质", "Window material")
}

pub const fn language_hint(english: bool) -> &'static str {
    tr(
        english,
        "切换后立即更新主窗口与设置界面。",
        "Applies immediately to the workspace and settings dialog.",
    )
}

pub const fn portable_hint(english: bool) -> &'static str {
    tr(
        english,
        "轻量版仅读写可执行文件所在目录，不触碰系统目录或注册表。",
        "Portable mode reads and writes only beside the executable.",
    )
}

pub const fn rule_single_dir(english: bool) -> &'static str {
    tr(
        english,
        "配置与日志固定存放于程序目录",
        "All files stay in the app folder",
    )
}

pub const fn rule_log_rotate(english: bool) -> &'static str {
    tr(
        english,
        "日志满 1 MiB 自动轮转保留 1 份",
        "Logs rotate at 1 MiB (1 backup)",
    )
}

pub const fn rule_no_secrets(english: bool) -> &'static str {
    tr(
        english,
        "日志仅记录时间戳、等级、操作代号与结果",
        "Logs contain timestamp, level, code, and status only",
    )
}

pub const fn rule_settings_schema(english: bool) -> &'static str {
    tr(
        english,
        "保留 schema = 1 原子替换写入",
        "Atomic replace with schema = 1",
    )
}

pub const fn kpi_theme(english: bool) -> &'static str {
    tr(english, "当前主题", "Theme")
}

pub const fn kpi_material(english: bool) -> &'static str {
    tr(english, "窗口材质", "Material")
}

pub const fn kpi_language(english: bool) -> &'static str {
    tr(english, "界面语言", "Language")
}

pub const fn kpi_session_tasks(english: bool) -> &'static str {
    tr(english, "会话任务", "Session tasks")
}

pub const fn recent_tasks(english: bool) -> &'static str {
    tr(english, "最近任务", "Recent tasks")
}

pub const fn workspace_rules(english: bool) -> &'static str {
    tr(
        english,
        "便携契约与快捷操作",
        "Portable contract & shortcuts",
    )
}

pub const fn tasks_hint(english: bool) -> &'static str {
    tr(
        english,
        "保留本次会话最近 50 条任务记录",
        "Keeps up to 50 records from this session",
    )
}

pub const fn col_status(english: bool) -> &'static str {
    tr(english, "状态", "Status")
}

pub const fn col_file(english: bool) -> &'static str {
    tr(english, "落盘", "Logged")
}

pub const fn logs_spec(english: bool) -> &'static str {
    tr(
        english,
        "logs/nexora.log · 1 MiB 轮转",
        "logs/nexora.log · 1 MiB rotation",
    )
}

pub fn shortcut_desc(english: bool, key: &str) -> &'static str {
    match key {
        "Ctrl+1" => tr(english, "切换到概览", "Go to Overview"),
        "Ctrl+2" => tr(english, "切换到软件包", "Go to Packages"),
        "Ctrl+3" => tr(english, "切换到插件管理", "Go to Plugins"),
        "Ctrl+4" => tr(english, "切换到后台任务", "Go to Tasks"),
        "Ctrl+5" => tr(english, "切换到运行日志", "Go to Logs"),
        "Ctrl+," => tr(english, "打开设置弹窗", "Open Settings dialog"),
        "Ctrl+B" => tr(english, "展开或收起左侧导航栏", "Toggle sidebar"),
        "F5" => tr(english, "检查便携目录", "Check portable folder"),
        "Esc" => tr(
            english,
            "关闭设置弹窗或浮层",
            "Dismiss active dialog or overlay",
        ),
        _ => "",
    }
}

// ─────────────────────────── 插件管理与设置文案 ───────────────────────────

pub const fn section_plugins(english: bool) -> &'static str {
    tr(english, "插件", "Plugins")
}

pub const fn plugin_search_placeholder(english: bool) -> &'static str {
    tr(
        english,
        "搜索插件名称、ID 或服务…",
        "Search plugin name, ID, or service…",
    )
}

pub const fn plugin_filter_all(english: bool) -> &'static str {
    tr(english, "全部", "All")
}

pub const fn plugin_filter_feature(english: bool) -> &'static str {
    tr(english, "业务插件", "Features")
}

pub const fn plugin_filter_provider(english: bool) -> &'static str {
    tr(english, "提供者", "Providers")
}

pub const fn plugin_kind_feature(english: bool) -> &'static str {
    tr(english, "业务插件", "Feature")
}

pub const fn plugin_kind_provider(english: bool) -> &'static str {
    tr(english, "提供者", "Provider")
}

pub const fn plugin_state_active(english: bool) -> &'static str {
    tr(english, "活跃", "Active")
}

pub const fn plugin_state_standby(english: bool) -> &'static str {
    tr(english, "待命", "Standby")
}

pub const fn plugin_state_starting(english: bool) -> &'static str {
    tr(english, "启动中", "Starting")
}

pub const fn plugin_state_stopping(english: bool) -> &'static str {
    tr(english, "停用中", "Stopping")
}

pub const fn plugin_state_stopped(english: bool) -> &'static str {
    tr(english, "已停止", "Stopped")
}

pub const fn plugin_state_disabled(english: bool) -> &'static str {
    tr(english, "已禁用", "Disabled")
}

pub const fn plugin_state_failed(english: bool) -> &'static str {
    tr(english, "失败", "Failed")
}

pub fn plugin_enabled_summary(enabled: usize, total: usize, english: bool) -> String {
    if english {
        format!("{enabled}/{total} enabled")
    } else {
        format!("已启用 {enabled} / {total}")
    }
}

pub const fn plugin_settings_btn(english: bool) -> &'static str {
    tr(english, "设置…", "Settings…")
}

pub const fn plugin_empty_none(english: bool) -> &'static str {
    tr(english, "暂无已登记的插件", "No registered plugins")
}

pub const fn plugin_empty_filtered(english: bool) -> &'static str {
    tr(
        english,
        "没有符合筛选条件的插件",
        "No plugins match the current filters",
    )
}

pub const fn plugin_proxy_configured(english: bool) -> &'static str {
    tr(english, "已配置代理", "Proxy set")
}

pub fn plugin_custom_dirs_badge(count: usize, english: bool) -> String {
    if english {
        format!("{count} custom dir(s)")
    } else {
        format!("{count} 个自定义目录")
    }
}

pub const fn plugin_proxy_title(english: bool) -> &'static str {
    tr(english, "网络代理", "Network proxy")
}

pub const fn plugin_proxy_placeholder(english: bool) -> &'static str {
    tr(
        english,
        "例如 http://127.0.0.1:7890",
        "e.g. http://127.0.0.1:7890",
    )
}

pub const fn plugin_proxy_hint(english: bool) -> &'static str {
    tr(
        english,
        "支持 http://、https://、socks5:// 或 socks5h://，暂不支持内嵌账号密码。",
        "Supports http://, https://, socks5://, or socks5h:// without embedded credentials.",
    )
}

pub const fn plugin_apply_btn(english: bool) -> &'static str {
    tr(english, "应用", "Apply")
}

pub const fn plugin_clear_btn(english: bool) -> &'static str {
    tr(english, "清除", "Clear")
}

pub const fn plugin_proxy_saved(english: bool) -> &'static str {
    tr(english, "代理设置已更新。", "Proxy settings updated.")
}

pub const fn plugin_custom_dirs_title(english: bool) -> &'static str {
    tr(english, "自定义搜索目录", "Custom search directories")
}

pub const fn plugin_custom_dirs_hint(english: bool) -> &'static str {
    tr(
        english,
        "自动扫描未命中时，可手动指定安装目录或全局包目录。",
        "Specify installation or global module folders when auto-discovery misses them.",
    )
}

pub const fn plugin_custom_dirs_empty(english: bool) -> &'static str {
    tr(
        english,
        "尚未添加自定义目录。",
        "No custom directories configured.",
    )
}

pub const fn plugin_dir_placeholder(english: bool) -> &'static str {
    tr(english, "输入本地目录路径…", "Enter a local folder path…")
}

pub const fn plugin_browse_dir_btn(english: bool) -> &'static str {
    tr(english, "指定目录…", "Add folder…")
}

pub const fn plugin_add_btn(english: bool) -> &'static str {
    tr(english, "添加", "Add")
}

pub const fn plugin_remove_dir_tooltip(english: bool) -> &'static str {
    tr(english, "移除目录", "Remove folder")
}

pub const fn plugin_dir_invalid(english: bool) -> &'static str {
    tr(
        english,
        "目标目录不存在或不是有效文件夹。",
        "Folder does not exist or is not a valid directory.",
    )
}

pub const fn plugin_dir_added(english: bool) -> &'static str {
    tr(
        english,
        "已添加自定义目录，正在重新扫描。",
        "Custom folder added; rescanning.",
    )
}

pub const fn plugin_dir_removed(english: bool) -> &'static str {
    tr(english, "已移除自定义目录。", "Custom folder removed.")
}

pub const fn plugin_services_title(english: bool) -> &'static str {
    tr(english, "提供的服务", "Provided services")
}

pub const fn plugin_no_extra_settings(english: bool) -> &'static str {
    tr(
        english,
        "此插件暂无额外可配置项，仅支持启用或禁用。",
        "This plugin has no extra settings beyond enable/disable.",
    )
}

pub const fn plugin_toggled_enabled(english: bool) -> &'static str {
    tr(english, "插件已启用。", "Plugin enabled.")
}

pub const fn plugin_toggled_disabled(english: bool) -> &'static str {
    tr(
        english,
        "插件已禁用并停用会话。",
        "Plugin disabled and stopped.",
    )
}

pub const fn pkg_manager_disabled_title(english: bool) -> &'static str {
    tr(
        english,
        "软件包插件已禁用",
        "Package Manager plugin is disabled",
    )
}

pub const fn pkg_manager_disabled_desc(english: bool) -> &'static str {
    tr(
        english,
        "重新启用后即可恢复软件包列表查询、升级与卸载。",
        "Re-enable it to resume package listing, upgrades, and uninstalls.",
    )
}

pub const fn pkg_manager_enable_btn(english: bool) -> &'static str {
    tr(english, "启用软件包插件", "Enable Package Manager")
}

pub const fn pkg_all_providers_disabled_title(english: bool) -> &'static str {
    tr(
        english,
        "所有软件包提供者均已禁用",
        "All package providers are disabled",
    )
}

pub const fn pkg_all_providers_disabled_desc(english: bool) -> &'static str {
    tr(
        english,
        "请在插件管理页启用至少一个提供者（如 npm 或 pnpm）。",
        "Enable at least one provider (such as npm or pnpm) in Plugins.",
    )
}

pub const fn pkg_goto_plugins_btn(english: bool) -> &'static str {
    tr(english, "前往插件管理", "Open Plugins")
}

pub const fn pkg_plugin_settings_btn(english: bool) -> &'static str {
    tr(english, "插件设置…", "Plugin settings…")
}

// ─────────────────────────── 通知与更新文案 ───────────────────────────

pub const fn toast_placement_label(english: bool) -> &'static str {
    tr(english, "通知位置", "Notification position")
}

pub const fn toast_placement_name(
    placement: nexora_core::ToastPlacement,
    english: bool,
) -> &'static str {
    use nexora_core::ToastPlacement as P;
    match placement {
        P::TopLeft => tr(english, "左上", "TL"),
        P::TopCenter => tr(english, "顶部", "TC"),
        P::TopRight => tr(english, "右上", "TR"),
        P::BottomLeft => tr(english, "左下", "BL"),
        P::BottomCenter => tr(english, "底部", "BC"),
        P::BottomRight => tr(english, "右下", "BR"),
    }
}

pub const fn test_toast_label(english: bool) -> &'static str {
    tr(english, "测试通知", "Test notification")
}

pub const fn test_toast_title(english: bool) -> &'static str {
    tr(english, "通知预览", "Notification preview")
}

pub const fn test_toast_body(english: bool) -> &'static str {
    tr(
        english,
        "通知将在此位置以高密度磨砂浮层显示。",
        "Notifications appear here on a frosted overlay.",
    )
}

pub const fn section_updates(english: bool) -> &'static str {
    tr(english, "软件更新", "Updates")
}

pub const fn update_current_version(english: bool) -> &'static str {
    tr(english, "当前版本", "Current version")
}

pub const fn update_check_now(english: bool) -> &'static str {
    tr(english, "检查更新", "Check for updates")
}

pub const fn update_checking(english: bool) -> &'static str {
    tr(english, "正在检查…", "Checking…")
}

pub const fn update_up_to_date(english: bool) -> &'static str {
    tr(english, "当前已是最新版本。", "You are up to date.")
}

pub const fn update_unavailable(english: bool) -> &'static str {
    tr(
        english,
        "官方仓库尚未发布正式版本。",
        "No formal release has been published yet.",
    )
}

pub const fn update_check_failed(english: bool) -> &'static str {
    tr(
        english,
        "暂时无法连接到 GitHub 检查更新。",
        "Could not reach GitHub to check for updates.",
    )
}

pub const fn update_auto_check(english: bool) -> &'static str {
    tr(english, "启动时自动检查更新", "Check on startup")
}

pub const fn update_auto_download(english: bool) -> &'static str {
    tr(
        english,
        "发现新版后自动下载",
        "Download updates automatically",
    )
}

pub const fn update_open_dialog(english: bool) -> &'static str {
    tr(english, "查看详情…", "View details…")
}

pub const fn update_open_page(english: bool) -> &'static str {
    tr(english, "打开发布页", "Release page")
}

pub fn update_dialog_title(version: &str, english: bool) -> String {
    if english {
        format!("Nexora v{version} available")
    } else {
        format!("发现新版本 v{version}")
    }
}

pub fn update_ready_title(version: &str, english: bool) -> String {
    if english {
        format!("v{version} ready to install")
    } else {
        format!("v{version} 已就绪，重启安装")
    }
}

pub const fn update_verifying_short(english: bool) -> &'static str {
    tr(english, "校验中", "Verifying")
}

pub const fn update_ready_short(english: bool) -> &'static str {
    tr(english, "可重启安装", "Ready")
}

pub const fn update_failed_short(english: bool) -> &'static str {
    tr(english, "更新失败", "Update failed")
}

pub const fn update_no_notes(english: bool) -> &'static str {
    tr(english, "暂无更新说明。", "No release notes provided.")
}

pub const fn update_notes_heading(english: bool) -> &'static str {
    tr(english, "更新内容", "Release notes")
}

pub const fn update_sha_verified(english: bool) -> &'static str {
    tr(english, "SHA-256 校验", "SHA-256 verified")
}

pub const fn update_downloading_label(english: bool) -> &'static str {
    tr(english, "正在下载安装包…", "Downloading update…")
}

pub const fn update_verifying_hint(english: bool) -> &'static str {
    tr(
        english,
        "正在校验签名与完整性…",
        "Verifying package integrity…",
    )
}

pub const fn update_ready_banner(english: bool) -> &'static str {
    tr(
        english,
        "安装包已通过校验，退出并重启后自动替换升级。",
        "Verified. Restart to apply the update safely.",
    )
}

pub const fn update_manual_only(english: bool) -> &'static str {
    tr(
        english,
        "此版本缺少自动校验摘要，请前往发布页手动下载。",
        "No integrity digest found. Download manually from the release page.",
    )
}

pub const fn update_hover_download(english: bool) -> &'static str {
    tr(english, "点击查看详情并下载", "Click to view and download")
}

pub const fn update_hover_manual(english: bool) -> &'static str {
    tr(
        english,
        "点击查看详情或前往发布页",
        "Click to view release details",
    )
}

pub const fn update_hover_restart(english: bool) -> &'static str {
    tr(
        english,
        "点击重启并安装新版本",
        "Click to restart and install",
    )
}

pub const fn update_later(english: bool) -> &'static str {
    tr(english, "稍后", "Later")
}

pub const fn update_cancel(english: bool) -> &'static str {
    tr(english, "取消下载", "Cancel")
}

pub const fn update_continue_bg(english: bool) -> &'static str {
    tr(english, "后台继续", "Continue in background")
}

pub const fn update_download_now(english: bool) -> &'static str {
    tr(english, "立即下载", "Download")
}

pub const fn update_restart_install(english: bool) -> &'static str {
    tr(english, "重启并安装", "Restart & install")
}

pub const fn update_retry(english: bool) -> &'static str {
    tr(english, "重试下载", "Retry")
}

pub const fn update_err_network(english: bool) -> &'static str {
    tr(
        english,
        "下载失败，请检查网络连接后重试。",
        "Download failed. Check your connection and retry.",
    )
}

pub const fn update_err_source(english: bool) -> &'static str {
    tr(
        english,
        "下载地址不在 GitHub 官方发布域名白名单内，已拦截。",
        "Download URL rejected because it is not an official GitHub host.",
    )
}

pub const fn update_err_digest(english: bool) -> &'static str {
    tr(
        english,
        "发布缺少 SHA-256 摘要，无法自动安装。",
        "Missing SHA-256 digest; automatic install aborted.",
    )
}

pub const fn update_err_checksum(english: bool) -> &'static str {
    tr(
        english,
        "安装包 SHA-256 校验不匹配，已丢弃临时文件。",
        "SHA-256 mismatch; downloaded file was discarded.",
    )
}

pub const fn update_err_package(english: bool) -> &'static str {
    tr(
        english,
        "安装包结构无效或包含非预期文件。",
        "Invalid package structure or unexpected contents.",
    )
}

pub const fn update_err_disk(english: bool) -> &'static str {
    tr(
        english,
        "无法写入程序目录 updates 文件夹，请检查权限。",
        "Could not write to the updates folder. Check permissions.",
    )
}

pub const fn update_source_label(english: bool) -> &'static str {
    tr(english, "更新来源", "Update source")
}
