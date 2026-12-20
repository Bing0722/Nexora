//! 材质解耦的现代桌面组件库，统一消费 `cx.theme()` 与 [`theme::Palette`]。

use crate::theme::{self, Palette, SurfaceTier};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Div, ElementId, FontWeight, Hsla,
    IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window,
    assets::IconName as Glyph,
    component::{
        ActiveTheme as _, Icon, Sizable as _, h_flex, shimmer::ShimmerText, switch::Switch,
        tag::Tag, v_flex,
    },
    div, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder as _,
    px,
};
use std::time::Duration;

/// 语义色调（与用户选择的主题强调色严格解耦）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Success,
    Info,
    Warning,
    Danger,
}

/// 解析语义色调对应的 `(前景文字色, 柔和底色)`。
pub fn tone_colors(tone: Tone, cx: &App) -> (Hsla, Hsla) {
    let t = cx.theme();
    let palette = cx.global::<Palette>();
    let tint_alpha = if palette.light { 0.11 } else { 0.16 };
    match tone {
        Tone::Neutral => (t.secondary_foreground, t.secondary),
        Tone::Success => (t.success, t.success.opacity(tint_alpha)),
        Tone::Info => (t.info, t.info.opacity(tint_alpha)),
        Tone::Warning => (t.warning, t.warning.opacity(tint_alpha)),
        Tone::Danger => (t.danger, t.danger.opacity(tint_alpha)),
    }
}

/// 材质无关的内容卡片容器（`SurfaceTier::Card`）。
///
/// 在液态玻璃与亚克力下自动呈现斜向天光渐变、柔和阴影与顶部 1px 镜面高光线。
pub fn surface_card(cx: &App) -> Div {
    let recipe = cx.global::<Palette>().surface(SurfaceTier::Card);
    v_flex()
        .relative()
        .overflow_hidden()
        .bg(recipe.bg)
        .border_1()
        .border_color(recipe.border)
        .rounded(recipe.radius)
        .shadow(recipe.shadows)
        .when_some(recipe.top_specular, |card, spec| {
            card.child(
                div()
                    .absolute()
                    .top_0()
                    .left_3()
                    .right_3()
                    .h(px(1.))
                    .bg(spec.opacity(0.8)),
            )
        })
}

/// 右侧圆角玻璃主内容舞台（`SurfaceTier::Stage`）。
pub fn stage_surface(cx: &App) -> Div {
    let recipe = cx.global::<Palette>().surface(SurfaceTier::Stage);
    v_flex()
        .relative()
        .overflow_hidden()
        .bg(recipe.bg)
        .border_1()
        .border_color(recipe.border)
        .rounded(recipe.radius)
        .shadow(recipe.shadows)
        .when_some(recipe.top_specular, |stage, spec| {
            stage.child(
                div()
                    .absolute()
                    .top_0()
                    .left_4()
                    .right_4()
                    .h(px(1.))
                    .bg(spec.opacity(0.65)),
            )
        })
}

/// 将高密度磨砂模态表面（`SurfaceTier::Overlay`）应用到居中设置弹窗。
pub fn apply_overlay_surface<S: gpui_kit::Styled>(el: S, cx: &App) -> S {
    let recipe = cx.global::<Palette>().surface(SurfaceTier::Overlay);
    el.bg(recipe.bg)
        .border_1()
        .border_color(recipe.border)
        .rounded(recipe.radius)
        .shadow(recipe.shadows)
        .text_color(cx.theme().foreground)
}

/// 将高可读轻浮层表面（`SurfaceTier::Elevated`）应用到快捷外观 `Popover` 或应用内通知。
pub fn apply_elevated_surface<S: gpui_kit::Styled>(el: S, cx: &App) -> S {
    let recipe = cx.global::<Palette>().surface(SurfaceTier::Elevated);
    el.bg(recipe.bg)
        .border_1()
        .border_color(recipe.border)
        .rounded(recipe.radius)
        .shadow(recipe.shadows)
        .text_color(cx.theme().foreground)
}

/// 统一配色的开关控件：饱和激活底槽配纯白滑块，避免深色主题下与浅强调色叠成白块。
pub fn styled_switch(id: impl Into<ElementId>, checked: bool, cx: &App) -> Switch {
    Switch::new(id)
        .small()
        .checked(checked)
        .color(cx.global::<Palette>().switch_checked)
}

/// 由当前主题 `Palette` 派生的流光渐变超椭圆品牌徽标。
pub fn app_mark(size_px: f32, cx: &App) -> impl IntoElement {
    let palette = *cx.global::<Palette>();
    let radius = px((size_px * 0.27).round());
    let icon_size = px((size_px * 0.56).round());
    h_flex()
        .size(px(size_px))
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(radius)
        .border_1()
        .border_color(palette.brand_rim)
        .bg(linear_gradient(
            135.,
            linear_color_stop(palette.brand_end, 0.0),
            linear_color_stop(palette.brand_start, 1.0),
        ))
        .shadow(vec![
            BoxShadow {
                color: palette.brand_rim,
                offset: point(px(0.), px(1.)),
                blur_radius: px(1.),
                spread_radius: px(0.),
                inset: true,
            },
            BoxShadow {
                color: palette.brand_glow,
                offset: point(px(0.), px(3.)),
                blur_radius: px(10.),
                spread_radius: px(-2.),
                inset: false,
            },
        ])
        .child(
            Icon::new(Glyph::Layers)
                .with_size(icon_size)
                .text_color(palette.brand_glyph),
        )
}

/// 在亚克力与液态玻璃材质下于根画布底层铺设满幅斜向天光晕染，增强折射质感。
pub fn ambient_backdrop(cx: &App) -> Option<AnyElement> {
    let palette = cx.global::<Palette>();
    if !theme::has_ambient_glow(palette.backdrop) {
        return None;
    }
    Some(
        div()
            .absolute()
            .inset_0()
            .bg(linear_gradient(
                135.,
                linear_color_stop(palette.ambient_a, 0.0),
                linear_color_stop(palette.ambient_b, 1.0),
            ))
            .into_any_element(),
    )
}

/// 基于 `Tag::custom` 的语义状态胶囊（图标/呼吸点 + 文案，绝不仅靠颜色区分状态）。
#[derive(IntoElement)]
pub struct StatusPill {
    id: ElementId,
    label: SharedString,
    tone: Tone,
    icon: Option<Glyph>,
    pulse: bool,
}

impl StatusPill {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            tone: Tone::Neutral,
            icon: None,
            pulse: false,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn icon(mut self, icon: Glyph) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn pulse(mut self, enable: bool) -> Self {
        self.pulse = enable;
        self
    }
}

impl RenderOnce for StatusPill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (fg, bg) = tone_colors(self.tone, cx);
        let dot = if self.pulse {
            div()
                .size_1p5()
                .rounded_full()
                .bg(fg)
                .with_animation(
                    (self.id, "pill-pulse"),
                    Animation::new(Duration::from_millis(1600)).repeat(),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::TAU).sin() * 0.35 + 0.65;
                        el.opacity(wave)
                    },
                )
                .into_any_element()
        } else {
            div().size_1p5().rounded_full().bg(fg).into_any_element()
        };

        Tag::custom(bg, fg, fg.opacity(0.24))
            .small()
            .rounded_full()
            .px_2()
            .py_0p5()
            .font_weight(FontWeight::MEDIUM)
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .when(self.pulse || self.icon.is_none(), |row| row.child(dot))
                    .when_some(self.icon, |row, glyph| {
                        row.child(Icon::new(glyph).xsmall().text_color(fg))
                    })
                    .child(self.label),
            )
    }
}

/// 关键指标读数卡片：采用 Display 字体族与 `tnum` 等宽数字，保持稳定对齐。
#[derive(IntoElement)]
pub struct MetricCard {
    label: SharedString,
    value: SharedString,
    icon: Glyph,
    accent: bool,
}

impl MetricCard {
    pub fn new(
        icon: Glyph,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            icon,
            accent: false,
        }
    }

    pub fn accent(mut self, enable: bool) -> Self {
        self.accent = enable;
        self
    }
}

impl RenderOnce for MetricCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let palette = cx.global::<Palette>();
        let display_family = theme::display_font_family(cx);

        surface_card(cx)
            .flex_1()
            .min_w_0()
            .px_4()
            .py_3p5()
            .gap_1p5()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted_foreground)
                    .child(Icon::new(self.icon).xsmall().text_color(if self.accent {
                        t.primary
                    } else {
                        t.muted_foreground
                    }))
                    .child(div().truncate().child(self.label)),
            )
            .child(
                div()
                    .font_family(display_family)
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if self.accent {
                        t.primary
                    } else {
                        palette.hero_number
                    })
                    .truncate()
                    .child(self.value),
            )
    }
}

/// 柔和语义提示条，用于非阻塞错误、降级或权限提示。
#[derive(IntoElement)]
pub struct StatusBanner {
    tone: Tone,
    icon: Glyph,
    message: SharedString,
}

impl StatusBanner {
    pub fn new(tone: Tone, icon: Glyph, message: impl Into<SharedString>) -> Self {
        Self {
            tone,
            icon,
            message: message.into(),
        }
    }
}

impl RenderOnce for StatusBanner {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (fg, bg) = tone_colors(self.tone, cx);
        let radius = cx.global::<Palette>().control_radius;

        h_flex()
            .gap_2()
            .items_center()
            .px_3()
            .py_2()
            .rounded(radius)
            .bg(bg)
            .border_1()
            .border_color(fg.opacity(0.28))
            .text_xs()
            .text_color(fg)
            .child(Icon::new(self.icon).xsmall())
            .child(div().flex_1().min_w_0().child(self.message))
    }
}

/// 基于 `ShimmerText` 的柔和扫光提示，仅用于真实异步等待态。
#[derive(IntoElement)]
pub struct ShimmerHint {
    text: SharedString,
}

impl ShimmerHint {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into() }
    }
}

impl RenderOnce for ShimmerHint {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        ShimmerText::new(self.text)
            .duration(Duration::from_millis(2200))
            .highlight_color(t.chart_1)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.muted_foreground)
    }
}
