use domain::{ContainerStatus, VmStatus};
use gpui::{App, Hsla, Window};
use gpui_component::{ActiveTheme as _, Theme};

/// Follows the light or dark appearance of macOS.
pub fn init(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    window
        .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
        .detach();
}

pub fn vm_color(status: &VmStatus, cx: &App) -> Hsla {
    match status {
        VmStatus::Running => cx.theme().green,
        VmStatus::Starting | VmStatus::Stopping => cx.theme().yellow,
        VmStatus::Stopped => cx.theme().muted_foreground,
        VmStatus::NotFound => cx.theme().red,
    }
}

pub fn container_color(status: &ContainerStatus, cx: &App) -> Hsla {
    match status {
        ContainerStatus::Running => cx.theme().green,
        ContainerStatus::Paused | ContainerStatus::Restarting | ContainerStatus::Removing => {
            cx.theme().yellow
        }
        ContainerStatus::Dead => cx.theme().red,
        ContainerStatus::Created | ContainerStatus::Exited | ContainerStatus::Unknown => {
            cx.theme().muted_foreground
        }
    }
}
