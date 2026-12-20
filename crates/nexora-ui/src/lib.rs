//! 桌面窗口与工作站根视图。插件接入后仍由宿主负责原生渲染。
use gpui_kit::{component::ActiveTheme, *};

const NAME: &str = "Nexora";
const TAGLINE: &str = "Modular Personal Workstation";

/// 在进程主线程启动 GPUI，关闭最后一个窗口时结束事件循环。
pub fn run() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(960.), px(640.)), cx)),
                window_min_size: Some(size(px(480.), px(320.))),
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title(NAME);
                cx.new(|_| Workstation)
            });
            // 创建失败时没有窗口关闭事件，需要主动退出以免留下后台进程。
            cx.spawn(async move |cx| {
                if let Err(error) = opening.await {
                    eprintln!("无法打开 Nexora 窗口：{error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}

struct Workstation;

impl Render for Workstation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex().items_center().gap_1().children(
                        [24., 36., 24.].map(|height| {
                            div().w_2().h(px(height)).rounded_full().bg(theme.primary)
                        }),
                    ))
                    .child(div().text_3xl().font_weight(FontWeight::BOLD).child(NAME)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(TAGLINE),
            )
    }
}
