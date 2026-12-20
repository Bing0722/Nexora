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
        Page::Tasks => tr(english, "后台任务", "Tasks"),
        Page::Logs => tr(english, "运行日志", "Logs"),
        Page::Settings => tr(english, "设置…", "Settings…"),
    }
}

pub const fn settings_dialog_title(english: bool) -> &'static str {
    tr(english, "设置", "Settings")
}

pub const fn job_label(job: Job, english: bool) -> &'static str {
    match job {
        Job::Load => tr(english, "加载工作站配置", "Load preferences"),
        Job::Check => tr(english, "检查便携目录", "Check portable folder"),
        Job::Save(_) => tr(english, "保存偏好设置", "Save preferences"),
    }
}

pub const fn job_code(job: Job) -> &'static str {
    match job {
        Job::Load => "settings.load",
        Job::Check => "portable.check",
        Job::Save(_) => "settings.save",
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
        "设置与滚动日志随程序保存于同一目录，点击检查以验证可写性。",
        "Settings and rotating logs stay beside the executable. Run a check to verify access.",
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
        "日志仅记录时间戳、操作代号与结果",
        "Logs contain timestamp, code, and status only",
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
        "Ctrl+2" => tr(english, "切换到后台任务", "Go to Tasks"),
        "Ctrl+3" => tr(english, "切换到运行日志", "Go to Logs"),
        "Ctrl+, / Ctrl+4" => tr(english, "打开设置弹窗", "Open Settings dialog"),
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
