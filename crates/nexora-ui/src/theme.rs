//! 五种子派生调色板引擎、双层液态玻璃材质配方与 Windows 字体栈。
//!
//! 裸十六进制颜色仅允许出现在本模块的预设种子与语义基线定义中；
//! 其余界面与组件统一经由 `cx.theme()` 与 [`Palette`] 读取语义令牌和 [`SurfaceRecipe`]。

use gpui_kit::{
    App, Background, BoxShadow, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, Global,
    Hsla, Pixels, Rgba, SharedString, Window, WindowAppearance, WindowBackgroundAppearance,
    component::{Theme, ThemeColor, ThemeMode, ThemeToken},
    font, linear_color_stop, linear_gradient, point, px,
};
use nexora_core::{BackdropStyle, Preferences, ThemePreset};
use std::sync::{Arc, LazyLock, OnceLock};

/// 缓存 OpenType 等宽数字（`tnum`）特性，避免计数与时间列刷新时横向跳动。
pub fn tabular() -> FontFeatures {
    static TNUM: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])));
    TNUM.clone()
}

/// 24 位 sRGB 颜色，用于确定性五种子调色板派生。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    pub const fn hex(value: u32) -> Self {
        Self([
            ((value >> 16) & 0xff) as u8,
            ((value >> 8) & 0xff) as u8,
            (value & 0xff) as u8,
        ])
    }

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b])
    }

    /// 在 sRGB 空间按不透明度 `alpha` 将 `src` 叠合在 `base` 之上。
    pub fn mix(src: Self, base: Self, alpha: f32) -> Self {
        let a = alpha.clamp(0.0, 1.0);
        let channel = |s: u8, b: u8| -> u8 {
            (f32::from(b) + (f32::from(s) - f32::from(b)) * a)
                .round_ties_even()
                .clamp(0.0, 255.0) as u8
        };
        Self([
            channel(src.0[0], base.0[0]),
            channel(src.0[1], base.0[1]),
            channel(src.0[2], base.0[2]),
        ])
    }

    /// 感知亮度阈值（`Y > 0.58`），判定当前预设是否属于浅色极性。
    pub fn is_light(self) -> bool {
        let [r, g, b] = self.0.map(f32::from);
        (0.299 * r + 0.587 * g + 0.114 * b) / 255.0 > 0.58
    }

    pub fn to_hsla(self) -> Hsla {
        self.with_alpha(1.0)
    }

    pub fn with_alpha(self, alpha: f32) -> Hsla {
        Rgba {
            r: f32::from(self.0[0]) / 255.0,
            g: f32::from(self.0[1]) / 255.0,
            b: f32::from(self.0[2]) / 255.0,
            a: alpha.clamp(0.0, 1.0),
        }
        .into()
    }
}

/// 按比例混合两个 `Hsla` 并指定输出透明度，用于构造带折射高光的磨砂渐变。
fn blend_hsla(base: Hsla, tint: Hsla, ratio: f32, alpha: f32) -> Hsla {
    let r = ratio.clamp(0.0, 1.0);
    let a: Rgba = base.into();
    let b: Rgba = tint.into();
    Rgba {
        r: a.r + (b.r - a.r) * r,
        g: a.g + (b.g - a.g) * r,
        b: a.b + (b.b - a.b) * r,
        a: alpha.clamp(0.0, 1.0),
    }
    .into()
}

/// 驱动全量界面令牌的五个语义种子色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seeds {
    pub accent: Rgb,
    pub chart: Rgb,
    pub bg: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
}

/// 设置页主题缩略预览卡使用的解析色彩集合。
#[derive(Clone, Copy, Debug)]
pub struct PreviewColors {
    pub bg: Hsla,
    pub surface: Hsla,
    pub sidebar: Hsla,
    pub accent: Hsla,
    pub chart: Hsla,
    pub text: Hsla,
}

/// 将主题预设（含 `System`）解析为具体的五种子集合。
pub fn seeds_for(preset: ThemePreset, system_dark: bool) -> Seeds {
    let resolved = match preset {
        ThemePreset::System if system_dark => ThemePreset::Obsidian,
        ThemePreset::System => ThemePreset::Frost,
        other => other,
    };
    match resolved {
        // 深碳黑曜石：参考现代暗色工作站层次，配合电光靛蓝高光。
        ThemePreset::Obsidian | ThemePreset::System => Seeds {
            accent: Rgb::hex(0x7aa2ff),
            chart: Rgb::hex(0x58a6ff),
            bg: Rgb::hex(0x131519),
            text: Rgb::hex(0xedf1f7),
            muted: Rgb::hex(0x8e99aa),
        },
        // 极光深海青：冷冽通透的青绿微光。
        ThemePreset::Aurora => Seeds {
            accent: Rgb::hex(0x6ee7d8),
            chart: Rgb::hex(0x45c4e6),
            bg: Rgb::hex(0x0f1c23),
            text: Rgb::hex(0xe9f6f8),
            muted: Rgb::hex(0x8ab0ba),
        },
        // 云霜瓷白：柔和冷白玻璃感，清晰锐利。
        ThemePreset::Frost => Seeds {
            accent: Rgb::hex(0x2563eb),
            chart: Rgb::hex(0x0284c7),
            bg: Rgb::hex(0xf4f6fb),
            text: Rgb::hex(0x172030),
            muted: Rgb::hex(0x596579),
        },
        // 暮紫晶境：低饱和暮色紫晶，静谧且具层次。
        ThemePreset::Amethyst => Seeds {
            accent: Rgb::hex(0xc4b5fd),
            chart: Rgb::hex(0xa78bfa),
            bg: Rgb::hex(0x171322),
            text: Rgb::hex(0xf2eefb),
            muted: Rgb::hex(0x9e95b5),
        },
        // 暖砂晨曦：温润米砂浅色，适合长时间日间阅读。
        ThemePreset::Sand => Seeds {
            accent: Rgb::hex(0xb45309),
            chart: Rgb::hex(0xd97706),
            bg: Rgb::hex(0xf7f2e9),
            text: Rgb::hex(0x261f18),
            muted: Rgb::hex(0x6d6154),
        },
    }
}

/// 生成设置页主题缩略卡的视觉色块预览。
pub fn preview_colors(preset: ThemePreset, system_dark: bool) -> PreviewColors {
    let seeds = seeds_for(preset, system_dark);
    let light = seeds.bg.is_light();
    let overlay = if light {
        Rgb::hex(0x172030)
    } else {
        Rgb::hex(0xffffff)
    };
    PreviewColors {
        bg: seeds.bg.to_hsla(),
        surface: Rgb::mix(overlay, seeds.bg, if light { 0.04 } else { 0.09 }).to_hsla(),
        sidebar: Rgb::mix(overlay, seeds.bg, if light { 0.07 } else { 0.05 }).to_hsla(),
        accent: seeds.accent.to_hsla(),
        chart: seeds.chart.to_hsla(),
        text: seeds.text.to_hsla(),
    }
}

/// 语义表面层级：视图与组件向 [`Palette::surface`] 请求配方，与具体材质解耦。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceTier {
    /// 主内容卡片（Hero 卡、指标卡、任务/日志卡）。
    Card,
    /// 主内容圆角玻璃舞台。
    Stage,
    /// 左侧工作区导航栏表面。
    Sidebar,
    /// 非模态轻浮层（快捷外观 `Popover`）。
    Elevated,
    /// 模态弹出层（居中设置 `Dialog`）。
    Overlay,
    /// 控件槽位（次级按钮、分段底槽）。
    Control,
    /// 激活态胶囊。
    ActivePill,
}

/// [`Palette::surface`] 解析出的完整材质绘制配方。
#[derive(Clone, Debug)]
pub struct SurfaceRecipe {
    pub bg: Background,
    /// 桥接给 `ThemeColor` 与需要纯色代表值的原生组件。
    pub solid_bg: Hsla,
    pub border: Hsla,
    pub radius: Pixels,
    pub shadows: Vec<BoxShadow>,
    /// 亚克力与液态玻璃表面顶部的 1 px 镜面高光色。
    pub top_specular: Option<Hsla>,
}

/// 窗口背景合成能力映射。
pub fn window_appearance(backdrop: BackdropStyle) -> WindowBackgroundAppearance {
    if !cfg!(target_os = "windows") {
        return WindowBackgroundAppearance::Opaque;
    }
    match backdrop {
        BackdropStyle::Opaque => WindowBackgroundAppearance::Opaque,
        BackdropStyle::Mica => WindowBackgroundAppearance::MicaBackdrop,
        BackdropStyle::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
        BackdropStyle::Acrylic | BackdropStyle::LiquidGlass => WindowBackgroundAppearance::Blurred,
    }
}

/// 当前材质是否在根画布底层铺设斜向天光晕染以增强折射层次。
pub fn has_ambient_glow(backdrop: BackdropStyle) -> bool {
    matches!(
        backdrop,
        BackdropStyle::Acrylic | BackdropStyle::LiquidGlass
    )
}

#[derive(Clone, Copy)]
struct SurfaceBases {
    overlay: Rgb,
    line: Rgb,
    sunken: Rgb,
}

fn surface_bases(bg: Rgb) -> SurfaceBases {
    if bg.is_light() {
        SurfaceBases {
            overlay: Rgb::hex(0x161d2b),
            line: Rgb::hex(0x1e293b),
            sunken: Rgb::hex(0xcbd5e1),
        }
    } else {
        SurfaceBases {
            overlay: Rgb::hex(0xffffff),
            line: Rgb::hex(0xe2e8f0),
            sunken: Rgb::hex(0x05070b),
        }
    }
}

/// 挂在 GPUI 全局上的扩展主题令牌与材质表面解析器，与 `cx.theme()` 同步更新。
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub light: bool,
    pub backdrop: BackdropStyle,
    pub hero_number: Hsla,
    pub switch_checked: Hsla,
    pub card_bg: Hsla,
    pub card_border: Hsla,
    pub line_strong: Hsla,
    pub brand_start: Hsla,
    pub brand_end: Hsla,
    pub brand_glow: Hsla,
    pub brand_rim: Hsla,
    pub brand_glyph: Hsla,
    pub surface_card: Hsla,
    pub surface_stage: Hsla,
    pub surface_sidebar: Hsla,
    pub surface_elevated: Hsla,
    pub surface_control: Hsla,
    pub surface_pill: Hsla,
    pub shadow_ink: Hsla,
    pub ambient_a: Hsla,
    pub ambient_b: Hsla,
    pub stage_radius: Pixels,
    pub card_radius: Pixels,
    pub control_radius: Pixels,
}

impl Global for Palette {}

impl Default for Palette {
    fn default() -> Self {
        compile_for_backdrop(
            seeds_for(ThemePreset::Obsidian, true),
            BackdropStyle::LiquidGlass,
        )
        .1
    }
}

impl Palette {
    /// 按语义层级解析当前材质下的背景、描边、圆角、阴影与镜面高光。
    ///
    /// 在亚克力与液态玻璃材质下，卡片与主舞台保持通透折射光泽，
    /// 而悬浮在内容之上的 `Elevated` / `Overlay` 自动提升至 95%–97% 高密度磨砂，避免背景文字透穿。
    pub fn surface(&self, tier: SurfaceTier) -> SurfaceRecipe {
        let dark = !self.light;
        let white = Rgb::hex(0xffffff).to_hsla();
        let ink = self.shadow_ink;
        let stage_r = self.stage_radius;
        let card_r = self.card_radius;
        let ctrl_r = self.control_radius;
        let pill_r = (ctrl_r - px(1.)).max(px(4.));

        match self.backdrop {
            BackdropStyle::Opaque => {
                let (solid_bg, border, radius, shadows) = match tier {
                    SurfaceTier::Card => (
                        self.card_bg,
                        self.card_border,
                        card_r,
                        if dark {
                            Vec::new()
                        } else {
                            vec![BoxShadow {
                                color: ink.opacity(0.05),
                                offset: point(px(0.), px(2.)),
                                blur_radius: px(10.),
                                spread_radius: px(-3.),
                                inset: false,
                            }]
                        },
                    ),
                    SurfaceTier::Stage => (self.surface_stage, self.card_border, stage_r, vec![]),
                    SurfaceTier::Sidebar => {
                        (self.surface_sidebar, self.card_border, px(0.), vec![])
                    }
                    SurfaceTier::Elevated => (
                        self.surface_elevated,
                        self.line_strong,
                        card_r,
                        vec![BoxShadow {
                            color: ink.opacity(if dark { 0.44 } else { 0.14 }),
                            offset: point(px(0.), px(10.)),
                            blur_radius: px(24.),
                            spread_radius: px(-6.),
                            inset: false,
                        }],
                    ),
                    SurfaceTier::Overlay => (
                        self.surface_elevated,
                        self.line_strong,
                        stage_r,
                        vec![BoxShadow {
                            color: ink.opacity(if dark { 0.58 } else { 0.22 }),
                            offset: point(px(0.), px(20.)),
                            blur_radius: px(42.),
                            spread_radius: px(-8.),
                            inset: false,
                        }],
                    ),
                    SurfaceTier::Control => {
                        (self.surface_control, self.card_border, ctrl_r, vec![])
                    }
                    SurfaceTier::ActivePill => {
                        (self.surface_pill, self.card_border, pill_r, vec![])
                    }
                };
                SurfaceRecipe {
                    bg: solid_bg.into(),
                    solid_bg,
                    border,
                    radius,
                    shadows,
                    top_specular: None,
                }
            }

            BackdropStyle::Mica | BackdropStyle::MicaAlt => {
                let (solid_bg, border, radius, shadows) = match tier {
                    SurfaceTier::Card => (
                        self.card_bg,
                        self.card_border,
                        card_r,
                        vec![BoxShadow {
                            color: ink.opacity(if dark { 0.22 } else { 0.06 }),
                            offset: point(px(0.), px(2.)),
                            blur_radius: px(10.),
                            spread_radius: px(-2.),
                            inset: false,
                        }],
                    ),
                    SurfaceTier::Stage => (
                        self.surface_stage.opacity(if dark { 0.86 } else { 0.88 }),
                        self.card_border,
                        stage_r,
                        vec![],
                    ),
                    SurfaceTier::Sidebar => (
                        self.surface_sidebar.opacity(if dark { 0.45 } else { 0.58 }),
                        self.card_border,
                        px(0.),
                        vec![],
                    ),
                    SurfaceTier::Elevated => (
                        self.surface_elevated
                            .opacity(if dark { 0.96 } else { 0.97 }),
                        self.line_strong,
                        card_r,
                        vec![BoxShadow {
                            color: ink.opacity(if dark { 0.42 } else { 0.16 }),
                            offset: point(px(0.), px(10.)),
                            blur_radius: px(24.),
                            spread_radius: px(-6.),
                            inset: false,
                        }],
                    ),
                    SurfaceTier::Overlay => (
                        self.surface_elevated
                            .opacity(if dark { 0.97 } else { 0.98 }),
                        self.line_strong,
                        stage_r,
                        vec![BoxShadow {
                            color: ink.opacity(if dark { 0.56 } else { 0.22 }),
                            offset: point(px(0.), px(20.)),
                            blur_radius: px(42.),
                            spread_radius: px(-8.),
                            inset: false,
                        }],
                    ),
                    SurfaceTier::Control => (
                        self.surface_control.opacity(if dark { 0.78 } else { 0.84 }),
                        self.card_border,
                        ctrl_r,
                        vec![],
                    ),
                    SurfaceTier::ActivePill => (
                        self.surface_pill.opacity(0.95),
                        self.card_border,
                        pill_r,
                        vec![],
                    ),
                };
                SurfaceRecipe {
                    bg: solid_bg.into(),
                    solid_bg,
                    border,
                    radius,
                    shadows,
                    top_specular: None,
                }
            }

            BackdropStyle::Acrylic => {
                let top_rim = white.opacity(if dark { 0.17 } else { 0.74 });
                let (bg, solid_bg, border, radius, shadows, specular) = match tier {
                    SurfaceTier::Card => {
                        let top = self.surface_card.opacity(if dark { 0.76 } else { 0.86 });
                        let bot = self.surface_card.opacity(if dark { 0.64 } else { 0.76 });
                        (
                            linear_gradient(
                                180.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            if dark {
                                white.opacity(0.13)
                            } else {
                                white.opacity(0.72)
                            },
                            card_r,
                            vec![
                                BoxShadow {
                                    color: top_rim,
                                    offset: point(px(0.), px(1.)),
                                    blur_radius: px(0.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.28 } else { 0.09 }),
                                    offset: point(px(0.), px(8.)),
                                    blur_radius: px(22.),
                                    spread_radius: px(-8.),
                                    inset: false,
                                },
                            ],
                            Some(top_rim),
                        )
                    }
                    SurfaceTier::Stage => {
                        let bg_col = self.surface_stage.opacity(if dark { 0.74 } else { 0.80 });
                        (
                            bg_col.into(),
                            bg_col,
                            if dark {
                                white.opacity(0.10)
                            } else {
                                white.opacity(0.68)
                            },
                            stage_r,
                            vec![BoxShadow {
                                color: ink.opacity(if dark { 0.24 } else { 0.06 }),
                                offset: point(px(0.), px(6.)),
                                blur_radius: px(20.),
                                spread_radius: px(-8.),
                                inset: false,
                            }],
                            Some(top_rim.opacity(0.6)),
                        )
                    }
                    SurfaceTier::Sidebar => {
                        let sb = self.surface_sidebar.opacity(if dark { 0.42 } else { 0.56 });
                        (
                            sb.into(),
                            sb,
                            if dark {
                                white.opacity(0.08)
                            } else {
                                ink.opacity(0.08)
                            },
                            px(0.),
                            vec![],
                            None,
                        )
                    }
                    SurfaceTier::Elevated | SurfaceTier::Overlay => {
                        let is_modal = matches!(tier, SurfaceTier::Overlay);
                        let (a_top, a_bot) = if is_modal { (0.99, 0.98) } else { (0.98, 0.96) };
                        let top = blend_hsla(
                            self.surface_elevated,
                            white,
                            if dark { 0.05 } else { 0.24 },
                            a_top,
                        );
                        let bot = self.surface_elevated.opacity(a_bot);
                        (
                            linear_gradient(
                                180.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            if dark {
                                white.opacity(if is_modal { 0.22 } else { 0.17 })
                            } else {
                                white.opacity(0.84)
                            },
                            if is_modal { stage_r } else { card_r },
                            vec![
                                BoxShadow {
                                    color: top_rim,
                                    offset: point(px(0.), px(1.)),
                                    blur_radius: px(0.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.54 } else { 0.22 }),
                                    offset: point(px(0.), px(if is_modal { 20. } else { 12. })),
                                    blur_radius: px(if is_modal { 42. } else { 28. }),
                                    spread_radius: px(-8.),
                                    inset: false,
                                },
                            ],
                            Some(top_rim),
                        )
                    }
                    SurfaceTier::Control => {
                        let c = self.surface_control.opacity(if dark { 0.62 } else { 0.72 });
                        (
                            c.into(),
                            c,
                            if dark {
                                white.opacity(0.11)
                            } else {
                                white.opacity(0.58)
                            },
                            ctrl_r,
                            vec![],
                            None,
                        )
                    }
                    SurfaceTier::ActivePill => {
                        let p = self
                            .surface_elevated
                            .opacity(if dark { 0.90 } else { 0.96 });
                        (
                            p.into(),
                            p,
                            top_rim,
                            pill_r,
                            vec![BoxShadow {
                                color: ink.opacity(if dark { 0.24 } else { 0.10 }),
                                offset: point(px(0.), px(2.)),
                                blur_radius: px(6.),
                                spread_radius: px(0.),
                                inset: false,
                            }],
                            Some(top_rim),
                        )
                    }
                };
                SurfaceRecipe {
                    bg,
                    solid_bg,
                    border,
                    radius,
                    shadows,
                    top_specular: specular,
                }
            }

            BackdropStyle::LiquidGlass => {
                // 双层液态玻璃光学配方：
                // 1) 内容卡片与舞台采用 145° 斜向天光渐变 + 顶/底双向 inset 镜面与焦散高光；
                // 2) Popover 与居中设置 Dialog 维持 95%–97% 高密度厚磨砂，杜绝文字透穿。
                let spec_hi = white.opacity(if dark { 0.24 } else { 0.88 });
                let spec_edge = white.opacity(if dark { 0.16 } else { 0.78 });
                let caustic_bot = white.opacity(if dark { 0.06 } else { 0.36 });
                let (bg, solid_bg, border, radius, shadows, specular) = match tier {
                    SurfaceTier::Card => {
                        let top = blend_hsla(
                            self.surface_elevated,
                            white,
                            if dark { 0.10 } else { 0.68 },
                            if dark { 0.56 } else { 0.74 },
                        );
                        let bot = self.surface_card.opacity(if dark { 0.42 } else { 0.58 });
                        (
                            linear_gradient(
                                145.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            spec_edge,
                            card_r,
                            vec![
                                BoxShadow {
                                    color: spec_hi,
                                    offset: point(px(0.), px(1.)),
                                    blur_radius: px(1.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: caustic_bot,
                                    offset: point(px(0.), px(-1.)),
                                    blur_radius: px(1.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.18 } else { 0.05 }),
                                    offset: point(px(0.), px(2.)),
                                    blur_radius: px(6.),
                                    spread_radius: px(0.),
                                    inset: false,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.34 } else { 0.14 }),
                                    offset: point(px(0.), px(14.)),
                                    blur_radius: px(30.),
                                    spread_radius: px(-12.),
                                    inset: false,
                                },
                            ],
                            Some(spec_hi),
                        )
                    }
                    SurfaceTier::Stage => {
                        let top = blend_hsla(
                            self.surface_stage,
                            white,
                            if dark { 0.05 } else { 0.48 },
                            if dark { 0.66 } else { 0.74 },
                        );
                        let bot = self.surface_stage.opacity(if dark { 0.58 } else { 0.66 });
                        (
                            linear_gradient(
                                155.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            white.opacity(if dark { 0.13 } else { 0.76 }),
                            stage_r,
                            vec![
                                BoxShadow {
                                    color: spec_hi.opacity(0.65),
                                    offset: point(px(0.), px(1.)),
                                    blur_radius: px(1.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.30 } else { 0.08 }),
                                    offset: point(px(0.), px(10.)),
                                    blur_radius: px(28.),
                                    spread_radius: px(-12.),
                                    inset: false,
                                },
                            ],
                            Some(spec_hi.opacity(0.75)),
                        )
                    }
                    SurfaceTier::Sidebar => {
                        let sb = self.surface_sidebar.opacity(if dark { 0.32 } else { 0.44 });
                        (
                            sb.into(),
                            sb,
                            if dark {
                                white.opacity(0.08)
                            } else {
                                ink.opacity(0.07)
                            },
                            px(0.),
                            vec![],
                            None,
                        )
                    }
                    SurfaceTier::Elevated | SurfaceTier::Overlay => {
                        let is_modal = matches!(tier, SurfaceTier::Overlay);
                        let (a_top, a_bot) = if is_modal { (0.99, 0.98) } else { (0.98, 0.96) };
                        let top = blend_hsla(
                            self.surface_elevated,
                            white,
                            if dark { 0.09 } else { 0.45 },
                            a_top,
                        );
                        let bot = blend_hsla(self.surface_card, self.surface_elevated, 0.74, a_bot);
                        let rim_border = white.opacity(if dark {
                            if is_modal { 0.30 } else { 0.24 }
                        } else {
                            0.88
                        });
                        (
                            linear_gradient(
                                155.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            rim_border,
                            if is_modal { stage_r } else { card_r },
                            vec![
                                BoxShadow {
                                    color: spec_hi,
                                    offset: point(px(0.), px(1.)),
                                    blur_radius: px(1.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.30 } else { 0.08 }),
                                    offset: point(px(0.), px(4.)),
                                    blur_radius: px(10.),
                                    spread_radius: px(0.),
                                    inset: false,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.62 } else { 0.26 }),
                                    offset: point(px(0.), px(if is_modal { 24. } else { 16. })),
                                    blur_radius: px(if is_modal { 48. } else { 32. }),
                                    spread_radius: px(-10.),
                                    inset: false,
                                },
                            ],
                            Some(spec_hi),
                        )
                    }
                    SurfaceTier::Control => {
                        let top = blend_hsla(
                            self.surface_elevated,
                            white,
                            if dark { 0.08 } else { 0.56 },
                            if dark { 0.70 } else { 0.82 },
                        );
                        let bot = self.surface_card.opacity(if dark { 0.62 } else { 0.72 });
                        (
                            linear_gradient(
                                180.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            spec_edge,
                            ctrl_r,
                            vec![BoxShadow {
                                color: spec_hi.opacity(0.65),
                                offset: point(px(0.), px(1.)),
                                blur_radius: px(0.),
                                spread_radius: px(0.),
                                inset: true,
                            }],
                            Some(spec_hi),
                        )
                    }
                    SurfaceTier::ActivePill => {
                        let top = blend_hsla(
                            self.surface_elevated,
                            white,
                            if dark { 0.18 } else { 0.78 },
                            if dark { 0.90 } else { 0.96 },
                        );
                        let bot = blend_hsla(
                            self.surface_elevated,
                            white,
                            if dark { 0.08 } else { 0.45 },
                            if dark { 0.82 } else { 0.90 },
                        );
                        (
                            linear_gradient(
                                180.,
                                linear_color_stop(top, 0.0),
                                linear_color_stop(bot, 1.0),
                            ),
                            top,
                            spec_hi,
                            pill_r,
                            vec![
                                BoxShadow {
                                    color: spec_hi,
                                    offset: point(px(0.), px(1.)),
                                    blur_radius: px(0.),
                                    spread_radius: px(0.),
                                    inset: true,
                                },
                                BoxShadow {
                                    color: ink.opacity(if dark { 0.30 } else { 0.12 }),
                                    offset: point(px(0.), px(2.)),
                                    blur_radius: px(8.),
                                    spread_radius: px(-2.),
                                    inset: false,
                                },
                            ],
                            Some(spec_hi),
                        )
                    }
                };
                SurfaceRecipe {
                    bg,
                    solid_bg,
                    border,
                    radius,
                    shadows,
                    top_specular: specular,
                }
            }
        }
    }
}

/// 纯函数确定性编译器：从五种子与材质类型派生 `(ThemeColor, Palette)`。
pub fn compile_for_backdrop(seeds: Seeds, backdrop: BackdropStyle) -> (ThemeColor, Palette) {
    let light = seeds.bg.is_light();
    let s = surface_bases(seeds.bg);
    let mut c = if light {
        *ThemeColor::light()
    } else {
        *ThemeColor::dark()
    };

    let bg = seeds.bg;
    let stage_rgb = Rgb::mix(s.overlay, bg, if light { 0.015 } else { 0.025 });
    let sidebar_rgb = Rgb::mix(s.overlay, bg, if light { 0.045 } else { 0.012 });
    let card_rgb = Rgb::mix(s.overlay, bg, if light { 0.01 } else { 0.045 });
    let card_border_rgb = Rgb::mix(s.line, bg, if light { 0.095 } else { 0.09 });
    let border_rgb = Rgb::mix(s.line, bg, 0.14);
    let line_strong_rgb = Rgb::mix(s.line, bg, 0.24);
    let control_rgb = Rgb::mix(s.overlay, bg, 0.06);
    // 分段外槽保持足够明度差，避免玻璃材质下激活胶囊与底槽融成一片。
    let segmented_rgb = Rgb::mix(
        s.overlay,
        bg,
        if has_ambient_glow(backdrop) {
            0.20
        } else {
            0.15
        },
    );
    let pill_active_rgb = Rgb::mix(s.overlay, bg, if light { 0.085 } else { 0.12 });
    let hover_rgb = Rgb::mix(s.overlay, bg, if light { 0.075 } else { 0.085 });
    let active_rgb = Rgb::mix(s.overlay, bg, if light { 0.115 } else { 0.13 });
    let selected_rgb = Rgb::mix(seeds.accent, bg, if light { 0.13 } else { 0.16 });
    let track_rgb = Rgb::mix(s.sunken, bg, 0.35);
    let popover_rgb = if light {
        Rgb::hex(0xffffff)
    } else {
        Rgb::mix(s.overlay, bg, 0.065)
    };
    let readable_muted_rgb = Rgb::mix(seeds.text, seeds.muted, 0.24);
    let tab_fg_rgb = Rgb::mix(seeds.text, bg, 0.68);
    let hero_number_rgb = if light {
        seeds.text
    } else {
        Rgb::mix(Rgb::hex(0xffffff), seeds.text, 0.35)
    };
    let scroll_thumb_rgb = Rgb::mix(s.overlay, bg, if light { 0.22 } else { 0.24 });
    let scroll_hover_rgb = Rgb::mix(s.overlay, bg, if light { 0.34 } else { 0.36 });

    let (root_bg, card_bg) = match backdrop {
        BackdropStyle::Opaque => (bg.to_hsla(), card_rgb.to_hsla()),
        BackdropStyle::Mica | BackdropStyle::MicaAlt => (
            bg.with_alpha(if light { 0.78 } else { 0.72 }),
            card_rgb.with_alpha(if light { 0.56 } else { 0.30 }),
        ),
        BackdropStyle::Acrylic => (
            bg.with_alpha(if light { 0.74 } else { 0.66 }),
            card_rgb.with_alpha(if light { 0.84 } else { 0.74 }),
        ),
        BackdropStyle::LiquidGlass => (
            bg.with_alpha(if light { 0.64 } else { 0.54 }),
            card_rgb.with_alpha(if light { 0.70 } else { 0.52 }),
        ),
    };

    // 控件圆角严格控制在 <= 6px，防止压迫小按钮内的中文字符与图标。
    let (stage_radius, card_radius, control_radius) = match backdrop {
        BackdropStyle::Acrylic | BackdropStyle::LiquidGlass => (px(16.), px(12.), px(6.)),
        BackdropStyle::Opaque | BackdropStyle::Mica | BackdropStyle::MicaAlt => {
            (px(14.), px(10.), px(6.))
        }
    };

    c.background = root_bg;
    c.title_bar = gpui_kit::transparent_black();
    c.title_bar_border = match backdrop {
        BackdropStyle::Acrylic | BackdropStyle::LiquidGlass => s.line.with_alpha(0.09),
        _ => border_rgb.to_hsla(),
    };
    c.status_bar = root_bg;
    c.status_bar_border = c.title_bar_border;

    c.sidebar = sidebar_rgb.with_alpha(if has_ambient_glow(backdrop) {
        if light { 0.44 } else { 0.32 }
    } else {
        1.0
    });
    c.sidebar_border = card_border_rgb.to_hsla();
    c.sidebar_foreground = seeds.text.to_hsla();
    c.sidebar_accent = selected_rgb.to_hsla();
    c.sidebar_accent_foreground = seeds.text.to_hsla();

    c.foreground = seeds.text.to_hsla();
    if has_ambient_glow(backdrop) {
        c.muted_foreground = Rgb::mix(seeds.text, seeds.muted, 0.28).to_hsla();
        c.secondary_foreground = Rgb::mix(seeds.text, seeds.muted, 0.46).to_hsla();
    } else {
        c.muted_foreground = seeds.muted.to_hsla();
        c.secondary_foreground = readable_muted_rgb.to_hsla();
    }
    c.caret = seeds.chart.to_hsla();
    // 开关关闭态保留清晰底槽，激活态使用独立高饱和强调色配合纯白滑块。
    c.switch = Rgb::mix(s.overlay, bg, if light { 0.28 } else { 0.24 }).to_hsla();
    c.switch_thumb = Rgb::hex(0xffffff).to_hsla();
    let mut switch_checked = seeds.chart.to_hsla();
    switch_checked.s = switch_checked.s.max(0.68);
    switch_checked.l = switch_checked.l.clamp(0.42, 0.48);
    switch_checked.a = 1.0;

    c.group_box = card_bg;
    c.group_box_foreground = seeds.text.to_hsla();
    c.popover = popover_rgb.to_hsla();
    c.popover_foreground = seeds.text.to_hsla();

    c.border = border_rgb.to_hsla();
    c.input = match backdrop {
        BackdropStyle::Acrylic | BackdropStyle::LiquidGlass => {
            s.line.with_alpha(if light { 0.18 } else { 0.20 })
        }
        _ => Rgb::mix(s.line, bg, if light { 0.11 } else { 0.10 }).to_hsla(),
    };
    c.muted = track_rgb.to_hsla();

    c.accent = selected_rgb.to_hsla();
    c.accent_foreground = seeds.text.to_hsla();
    c.selection = seeds.chart.with_alpha(0.28);
    c.ring = Rgb::mix(seeds.chart, seeds.accent, 0.30).with_alpha(if light { 0.72 } else { 0.80 });

    let primary_fg = if seeds.accent.is_light() {
        if light { Rgb::hex(0x172030) } else { bg }
    } else {
        Rgb::hex(0xffffff)
    };
    c.primary = seeds.accent.to_hsla();
    c.primary_hover = Rgb::mix(seeds.accent, bg, 0.88).to_hsla();
    c.primary_active = Rgb::mix(seeds.accent, bg, 0.78).to_hsla();
    c.primary_foreground = primary_fg.to_hsla();
    c.button_primary = c.primary;
    c.button_primary_hover = c.primary_hover;
    c.button_primary_active = c.primary_active;
    c.button_primary_foreground = c.primary_foreground;

    c.button = control_rgb.to_hsla();
    c.button_hover = hover_rgb.to_hsla();
    c.button_active = active_rgb.to_hsla();
    c.button_foreground = seeds.text.to_hsla();
    c.secondary = control_rgb.to_hsla();
    c.secondary_hover = hover_rgb.to_hsla();
    c.secondary_active = active_rgb.to_hsla();
    c.button_secondary = c.secondary;
    c.button_secondary_hover = c.secondary_hover;
    c.button_secondary_active = c.secondary_active;
    c.button_secondary_foreground = c.secondary_foreground;

    c.tab_bar = segmented_rgb.to_hsla();
    c.tab_bar_segmented = segmented_rgb.to_hsla();
    c.tab = gpui_kit::transparent_black();
    c.tab_foreground = tab_fg_rgb.to_hsla();
    c.tab_active = pill_active_rgb.to_hsla();
    c.tab_active_foreground = if light {
        seeds.text.to_hsla()
    } else {
        seeds.accent.to_hsla()
    };

    c.scrollbar = gpui_kit::transparent_black();
    c.scrollbar_thumb = scroll_thumb_rgb.to_hsla();
    c.scrollbar_thumb_hover = scroll_hover_rgb.to_hsla();

    c.table = gpui_kit::transparent_black();
    c.table_head = control_rgb.with_alpha(if has_ambient_glow(backdrop) {
        if light { 0.55 } else { 0.45 }
    } else {
        1.0
    });
    c.table_head_foreground = c.muted_foreground;
    c.table_row_border = card_border_rgb.to_hsla();
    c.table_even = s.overlay.with_alpha(if light { 0.025 } else { 0.03 });
    c.table_hover = hover_rgb.with_alpha(if has_ambient_glow(backdrop) {
        0.55
    } else {
        1.0
    });
    c.table_active = selected_rgb.with_alpha(if has_ambient_glow(backdrop) {
        0.72
    } else {
        1.0
    });
    c.table_active_border = seeds.accent.to_hsla();

    c.chart_1 = seeds.chart.to_hsla();
    c.chart_2 = seeds.accent.to_hsla();
    c.progress_bar = seeds.chart.to_hsla();

    // 独立语义状态色严格与主题强调色解耦。
    let (success, info, warning, danger, status_fg) = if light {
        (
            Rgb::hex(0x16794f),
            Rgb::hex(0x1d6fb8),
            Rgb::hex(0xb45309),
            Rgb::hex(0xc4314b),
            Rgb::hex(0xffffff),
        )
    } else {
        (
            Rgb::hex(0x6ee7b7),
            Rgb::hex(0x73bdf5),
            Rgb::hex(0xf6ad55),
            Rgb::hex(0xf87171),
            Rgb::hex(0x111318),
        )
    };
    c.success = success.to_hsla();
    c.success_foreground = status_fg.to_hsla();
    c.info = info.to_hsla();
    c.info_foreground = status_fg.to_hsla();
    c.warning = warning.to_hsla();
    c.warning_foreground = status_fg.to_hsla();
    c.danger = danger.to_hsla();
    c.danger_foreground = status_fg.to_hsla();
    c.link = info.to_hsla();

    // 玻璃与亚克力下加深模态遮罩，突出居中设置弹窗。
    c.overlay = match backdrop {
        BackdropStyle::Acrylic | BackdropStyle::LiquidGlass => {
            if light {
                Rgb::new(15, 23, 42).with_alpha(0.32)
            } else {
                Rgb::new(4, 6, 12).with_alpha(0.58)
            }
        }
        _ => {
            if light {
                Rgb::new(15, 18, 24).with_alpha(0.24)
            } else {
                Rgb::new(0, 0, 0).with_alpha(0.40)
            }
        }
    };

    let shadow_ink = if light {
        Rgb::new(26, 39, 76).to_hsla()
    } else {
        Rgb::new(0, 0, 0).to_hsla()
    };

    let palette = Palette {
        light,
        backdrop,
        hero_number: hero_number_rgb.to_hsla(),
        switch_checked,
        card_bg,
        card_border: card_border_rgb.to_hsla(),
        line_strong: line_strong_rgb.to_hsla(),
        brand_start: Rgb::mix(seeds.accent, Rgb::hex(0x0b1220), 0.72).to_hsla(),
        brand_end: seeds.chart.to_hsla(),
        brand_glow: seeds.chart.with_alpha(if light { 0.22 } else { 0.34 }),
        brand_rim: Rgb::hex(0xffffff).with_alpha(if light { 0.58 } else { 0.36 }),
        brand_glyph: Rgb::hex(0xffffff).to_hsla(),
        surface_card: card_rgb.to_hsla(),
        surface_stage: stage_rgb.to_hsla(),
        surface_sidebar: sidebar_rgb.to_hsla(),
        surface_elevated: popover_rgb.to_hsla(),
        surface_control: control_rgb.to_hsla(),
        surface_pill: pill_active_rgb.to_hsla(),
        shadow_ink,
        ambient_a: if light {
            Rgb::hex(0xffffff).with_alpha(0.28)
        } else {
            seeds.accent.with_alpha(0.055)
        },
        ambient_b: seeds.chart.with_alpha(if light { 0.08 } else { 0.045 }),
        stage_radius,
        card_radius,
        control_radius,
    };

    // 同步 representative solid_bg 到 ThemeColor，确保 Theme::update 中 ThemeTokens::reconcile 保留渐变。
    if has_ambient_glow(backdrop) {
        let elevated = palette.surface(SurfaceTier::Elevated);
        let control = palette.surface(SurfaceTier::Control);
        let pill = palette.surface(SurfaceTier::ActivePill);
        c.popover = elevated.solid_bg;
        c.tab_active = pill.solid_bg;
        c.button = control.solid_bg;
        c.button_hover = pill.solid_bg;
        c.button_active = pill.solid_bg;
    }

    (c, palette)
}

// ─────────────────────────── Windows 现代字体栈 ───────────────────────────

fn family_is_installed(cx: &App, family: &str) -> bool {
    const MISSING: &str = "nexora-nonexistent-font-probe";
    let text_system = cx.text_system();
    let candidate = text_system.resolve_font(&font(family));
    let missing = text_system.resolve_font(&font(MISSING));
    candidate != missing
}

fn first_installed_font(cx: &App, candidates: &[&str], fallback: &str) -> SharedString {
    candidates
        .iter()
        .copied()
        .find(|name| family_is_installed(cx, name))
        .unwrap_or(fallback)
        .to_owned()
        .into()
}

#[derive(Clone)]
struct FontStack {
    ui_family: SharedString,
    display_family: SharedString,
    mono_family: SharedString,
    fallbacks: Option<FontFallbacks>,
}

fn resolved_font_stack(cx: &App) -> &'static FontStack {
    static STACK: OnceLock<FontStack> = OnceLock::new();
    STACK.get_or_init(|| {
        if cfg!(target_os = "windows") {
            let ui_family = first_installed_font(
                cx,
                &["Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI"],
                ".SystemUIFont",
            );
            let display_family = first_installed_font(
                cx,
                &[
                    "Segoe UI Variable Display",
                    "Segoe UI Variable Text",
                    "Segoe UI",
                ],
                ui_family.as_ref(),
            );
            let mono_family = first_installed_font(
                cx,
                &["Cascadia Mono", "JetBrains Mono", "Consolas"],
                ".SystemUIFont",
            );
            let cjk_fallbacks: Vec<String> =
                ["Microsoft YaHei UI", "Noto Sans SC", "Segoe UI Emoji"]
                    .into_iter()
                    .filter(|name| *name != ui_family.as_ref() && family_is_installed(cx, name))
                    .map(str::to_owned)
                    .collect();
            let fallbacks =
                (!cjk_fallbacks.is_empty()).then(|| FontFallbacks::from_fonts(cjk_fallbacks));
            FontStack {
                ui_family,
                display_family,
                mono_family,
                fallbacks,
            }
        } else {
            FontStack {
                ui_family: ".SystemUIFont".into(),
                display_family: ".SystemUIFont".into(),
                mono_family: "Consolas".into(),
                fallbacks: None,
            }
        }
    })
}

/// 供根视图使用的完整 UI 字体（含 CJK 回退链与全局 `tnum` 等宽数字）。
pub fn ui_font(cx: &App) -> Font {
    let stack = resolved_font_stack(cx);
    Font {
        family: stack.ui_family.clone(),
        features: tabular(),
        fallbacks: stack.fallbacks.clone(),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

/// 供 Hero 标题与 KPI 大数字使用的展示字体族。
pub fn display_font_family(cx: &App) -> SharedString {
    resolved_font_stack(cx).display_family.clone()
}

/// 判断窗口当前是否处于系统深色外观。
pub fn is_system_dark(window: &Window) -> bool {
    matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// 同步 GPUI 全局 `Theme`、[`Palette`]、字体栈、材质渐变与 Windows 背景合成模式。
pub fn sync(prefs: &Preferences, window: &mut Window, cx: &mut App) {
    let seeds = seeds_for(prefs.theme, is_system_dark(window));
    let mode = if seeds.bg.is_light() {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    let effective_backdrop = if cfg!(target_os = "windows") {
        prefs.backdrop
    } else {
        BackdropStyle::Opaque
    };
    let (colors, palette) = compile_for_backdrop(seeds, effective_backdrop);
    let fonts = resolved_font_stack(cx);
    let elevated = palette.surface(SurfaceTier::Elevated);
    let control = palette.surface(SurfaceTier::Control);
    let pill = palette.surface(SurfaceTier::ActivePill);

    // 必须先切换模式，再在第二次 update 中写入颜色和渐变令牌，避免被注册主题覆盖。
    Theme::change(mode, Some(window), cx);
    cx.set_global(palette);
    Theme::update(cx, |theme| {
        theme.mode = mode;
        theme.colors = colors;
        theme.font_family = fonts.ui_family.clone();
        theme.mono_font_family = fonts.mono_family.clone();
        theme.font_size = px(15.);
        theme.mono_font_size = px(13.);
        theme.focus_ring = false;
        theme.radius = palette.control_radius;
        theme.radius_lg = palette.card_radius;
        theme.notification.placement = crate::toast::anchor_for(prefs.toast_placement);

        if has_ambient_glow(effective_backdrop) {
            // colors.<field> 已与 solid_bg 相等，ThemeTokens::reconcile 会保留以下渐变。
            theme.tokens.popover = ThemeToken::new(elevated.solid_bg, elevated.bg);
            theme.tokens.tab_active = ThemeToken::new(pill.solid_bg, pill.bg);
            theme.tokens.button = ThemeToken::new(control.solid_bg, control.bg);
            theme.tokens.button_hover = ThemeToken::new(pill.solid_bg, pill.bg);
            theme.tokens.button_active = ThemeToken::new(pill.solid_bg, pill.bg);
        }
    });
    window.set_background_appearance(window_appearance(effective_backdrop));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_themes_and_backdrops_preserve_overlay_legibility_and_invariants() {
        for preset in ThemePreset::ALL {
            for system_dark in [false, true] {
                let seeds = seeds_for(preset, system_dark);
                for backdrop in BackdropStyle::ALL {
                    let (colors, palette) = compile_for_backdrop(seeds, backdrop);
                    assert_eq!(palette.backdrop, backdrop);
                    assert!(
                        palette.control_radius <= px(6.),
                        "{preset:?}/{backdrop:?}: 控件圆角超过 6px 会挤压中文标签"
                    );
                    assert!(
                        (colors.tab_bar_segmented.l - colors.background.l).abs() >= 0.11,
                        "{preset:?}/{backdrop:?}: 分段底槽与背景对比不足"
                    );
                    if has_ambient_glow(backdrop) {
                        let card = palette.surface(SurfaceTier::Card);
                        let elevated = palette.surface(SurfaceTier::Elevated);
                        let overlay = palette.surface(SurfaceTier::Overlay);
                        assert!(card.top_specular.is_some());
                        assert!(!card.shadows.is_empty());
                        assert!(
                            elevated.solid_bg.a >= 0.94,
                            "{preset:?}/{backdrop:?}: 非模态浮层必须 >=94% 不透明"
                        );
                        assert!(
                            overlay.solid_bg.a >= 0.95,
                            "{preset:?}/{backdrop:?}: 模态弹窗必须 >=95% 不透明"
                        );
                        assert!(colors.overlay.a >= 0.30);
                    }
                }
            }
        }
    }

    #[test]
    fn semantic_status_colors_stay_decoupled_from_theme_accent() {
        let aurora = compile_for_backdrop(
            seeds_for(ThemePreset::Aurora, true),
            BackdropStyle::LiquidGlass,
        )
        .0;
        let amethyst = compile_for_backdrop(
            seeds_for(ThemePreset::Amethyst, true),
            BackdropStyle::LiquidGlass,
        )
        .0;
        assert_ne!(aurora.primary, amethyst.primary);
        assert_eq!(aurora.success, amethyst.success);
        assert_eq!(aurora.danger, amethyst.danger);
        assert_eq!(aurora.warning, amethyst.warning);
        assert_eq!(aurora.info, amethyst.info);
    }
}
