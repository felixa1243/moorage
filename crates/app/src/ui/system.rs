use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use domain::{ImageSummary, PruneKind, VolumeSummary};
use gpui::{
    AnyElement, ClickEvent, Context, IntoElement, ParentElement as _, SharedString, Styled as _,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant},
    h_flex,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    v_flex,
};
use services::{Command, format_bytes};

use super::root::{RootView, empty_state};

impl RootView {
    pub(super) fn system_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.state;
        let Some(system) = state.system.clone() else {
            return if state.system_loading || !state.containers_loaded {
                empty_state(
                    "Loading images and volumes",
                    "Docker is measuring the disk. This can take a minute.",
                )
            } else {
                empty_state(
                    "Nothing loaded",
                    "Press Refresh to load images and volumes.",
                )
            }
            .into_any_element();
        };
        let usage = match &system.usage {
            Some(usage) => format!(
                "Images {}, containers {}, volumes {}, build cache {}",
                format_bytes(usage.images),
                format_bytes(usage.containers),
                format_bytes(usage.volumes),
                format_bytes(usage.build_cache)
            ),
            None => "Docker could not measure it.".into(),
        };
        let total = match &system.usage {
            Some(usage) => format!("{} on disk", format_bytes(usage.total())),
            None => "Disk usage unknown".into(),
        };
        let busy = state.system_loading || state.pruning.contains_key(&state.selected);
        let header = h_flex()
            .flex_none()
            .p_4()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .font_medium()
                            .child(total)
                            .children(busy.then(|| Spinner::new().xsmall())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(usage),
                    ),
            )
            .children(
                [
                    PruneKind::Containers,
                    PruneKind::Images,
                    PruneKind::Volumes,
                    PruneKind::BuildCache,
                ]
                .map(|kind| self.prune_button(kind, cx)),
            );

        let (images, volumes) = (system.clone(), system);
        let panes = h_flex()
            .flex_1()
            .min_h_0()
            .items_start()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(pane(
                "Images",
                images.images.len(),
                &self.images_scroll,
                move |i| image_row(&images.images[i]),
                cx,
            ))
            .child(div().flex_none().w_px().h_full().bg(cx.theme().border))
            .child(pane(
                "Volumes",
                volumes.volumes.len(),
                &self.volumes_scroll,
                move |i| volume_row(&volumes.volumes[i]),
                cx,
            ));
        v_flex()
            .size_full()
            .child(header)
            .child(panes)
            .into_any_element()
    }

    fn prune_button(&self, kind: PruneKind, cx: &mut Context<Self>) -> Button {
        let label = match kind {
            PruneKind::Containers => "Prune Containers…",
            PruneKind::Images => "Prune Images…",
            PruneKind::Volumes => "Prune Volumes…",
            PruneKind::BuildCache => "Prune Build Cache…",
        };
        let pruning = self.state.pruning.get(&self.state.selected);
        Button::new(label)
            .label(label)
            .small()
            .loading(pruning == Some(&kind))
            .disabled(pruning.is_some())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 1 {
                    let profile = this.state.selected.clone();
                    confirm_prune(kind, profile, window, cx);
                }
            }))
    }
}

/// The only place that sends `Command::Prune`. The profile can vanish under the dialog, which selects
/// another one: the backend then refuses.
fn confirm_prune(
    kind: PruneKind,
    profile: String,
    window: &mut Window,
    cx: &mut Context<RootView>,
) {
    let (title, description) = match kind {
        PruneKind::Containers => (
            "Delete all stopped containers?",
            "Every container that is not running or paused is deleted, including ones never \
             started, with the files written inside it. This cannot be undone.",
        ),
        PruneKind::Images => (
            "Delete all dangling images?",
            "Every image without a tag that no container uses is deleted. \
             This cannot be undone.",
        ),
        PruneKind::Volumes => (
            "Delete all unused volumes?",
            "Every volume that no container uses is deleted, named ones too. \
             The data in them is lost. This cannot be undone.",
        ),
        PruneKind::BuildCache => (
            "Delete the build cache?",
            "All build cache not in use is deleted. Containers, images and volumes stay, \
             but your next image builds will be slower. This cannot be undone.",
        ),
    };
    let view = cx.entity();
    let sent = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (view, sent, profile) = (view.clone(), sent.clone(), profile.clone());
        dialog
            .title(title)
            .description(format!("Profile “{profile}”: {description}"))
            .confirm()
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                if !sent.replace(true) {
                    let profile = profile.clone();
                    view.read(cx).backend.send(Command::Prune { profile, kind });
                }
                true
            })
    });
}

fn pane(
    title: &'static str,
    count: usize,
    scroll: &UniformListScrollHandle,
    row: impl Fn(usize) -> (String, String) + 'static,
    cx: &mut Context<RootView>,
) -> impl IntoElement {
    let rows = uniform_list(
        title,
        count,
        cx.processor(move |_, range: Range<usize>, _, cx| {
            let rows = range.map(|i| {
                let (name, details) = row(i);
                h_flex()
                    .w_full()
                    .h(px(36.))
                    .px_4()
                    .gap_4()
                    .text_sm()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .flex_none()
                            .text_color(cx.theme().muted_foreground)
                            .child(details),
                    )
            });
            rows.collect::<Vec<_>>()
        }),
    );
    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            div()
                .flex_none()
                .px_4()
                .py_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(format!("{title} ({count})"))),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(rows.track_scroll(scroll).size_full())
                .vertical_scrollbar(scroll),
        )
}

fn image_row(image: &ImageSummary) -> (String, String) {
    let name = match image.tags.as_slice() {
        [] => {
            let id = image.id.trim_start_matches("sha256:");
            let kind = if image.dangling {
                "Dangling"
            } else {
                "Untagged"
            };
            format!("{kind} {}", id.get(..12).unwrap_or(id))
        }
        [tag] => tag.clone(),
        [tag, rest @ ..] => format!("{tag} +{} more", rest.len()),
    };
    (name, format_bytes(image.size))
}

fn volume_row(volume: &VolumeSummary) -> (String, String) {
    let size = volume.size.map_or("Size unknown".into(), format_bytes);
    let used = if volume.in_use { "in use" } else { "unused" };
    (volume.name.clone(), format!("{size}, {used}"))
}
