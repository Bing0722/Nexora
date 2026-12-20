//! 基于 `gpui-kit` 原生 `Notification` 栈的应用内液态玻璃通知系统（ADR-013）。
//!
//! 仅承载轻量异步操作回执（便携检查结果、保存失败提醒、更新检查与准备就绪提示），
//! 不替代任务页与设置页中的持久错误条。

use crate::kit;
use gpui_kit::{
    Anchor, App, ClickEvent, SharedString, Window,
    component::{
        WindowExt as _,
        notification::{Notification, NotificationType},
    },
};
use nexora_core::ToastPlacement;

/// 通知语义类型，决定前置图标与色调。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastKind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

impl ToastKind {
    fn into_notification_type(self) -> NotificationType {
        match self {
            Self::Info => NotificationType::Info,
            Self::Success => NotificationType::Success,
            Self::Warning => NotificationType::Warning,
            Self::Error => NotificationType::Error,
        }
    }
}

/// 将领域枚举 [`ToastPlacement`] 映射为 `gpui-kit` 原生 [`Anchor`]。
pub fn anchor_for(placement: ToastPlacement) -> Anchor {
    match placement {
        ToastPlacement::TopLeft => Anchor::TopLeft,
        ToastPlacement::TopCenter => Anchor::TopCenter,
        ToastPlacement::TopRight => Anchor::TopRight,
        ToastPlacement::BottomLeft => Anchor::BottomLeft,
        ToastPlacement::BottomCenter => Anchor::BottomCenter,
        ToastPlacement::BottomRight => Anchor::BottomRight,
    }
}

/// 推送一条适配当前材质高密度磨砂表面的应用内通知。
pub fn push(
    window: &mut Window,
    cx: &mut App,
    kind: ToastKind,
    placement: ToastPlacement,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
) {
    let note = kit::apply_elevated_surface(
        Notification::new()
            .with_type(kind.into_notification_type())
            .title(title)
            .message(message)
            .placement(anchor_for(placement))
            .autohide(true),
        cx,
    );
    window.push_notification(note, cx);
}

/// 推送一条可点击交互的通知（例如点击新版本提示直接打开更新详情弹窗）。
pub fn push_clickable(
    window: &mut Window,
    cx: &mut App,
    kind: ToastKind,
    placement: ToastPlacement,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) {
    let note = kit::apply_elevated_surface(
        Notification::new()
            .with_type(kind.into_notification_type())
            .title(title)
            .message(message)
            .placement(anchor_for(placement))
            .autohide(true)
            .on_click(on_click),
        cx,
    );
    window.push_notification(note, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_maps_to_expected_anchors() {
        assert_eq!(anchor_for(ToastPlacement::TopLeft), Anchor::TopLeft);
        assert_eq!(anchor_for(ToastPlacement::TopCenter), Anchor::TopCenter);
        assert_eq!(anchor_for(ToastPlacement::TopRight), Anchor::TopRight);
        assert_eq!(anchor_for(ToastPlacement::BottomLeft), Anchor::BottomLeft);
        assert_eq!(
            anchor_for(ToastPlacement::BottomCenter),
            Anchor::BottomCenter
        );
        assert_eq!(anchor_for(ToastPlacement::BottomRight), Anchor::BottomRight);
    }
}
