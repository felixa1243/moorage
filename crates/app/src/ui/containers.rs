use std::time::{SystemTime, UNIX_EPOCH};

use domain::{ContainerAction, ContainerStatus, ContainerSummary, PortMapping};
use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, Div, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    spinner::Spinner,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use services::{Command, Row, project_action, rows};

use super::root::{RootView, empty_state};
use crate::{format, theme::container_color};

/// Per row: a published range can hold thousands.
const MAX_PORTS: usize = 8;
const MAX_TOOLTIP_PORTS: usize = 12;

impl RootView {
    pub(super) fn container_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.state.containers_loaded {
            return empty_state("Loading containers", "Waiting for Docker to answer.")
                .into_any_element();
        }
        let containers = self.state.containers.clone();
        let visible = format::filter_containers(&containers, &self.search.read(cx).value());
        if visible.is_empty() {
            return empty_state("No containers", "Nothing to show here.").into_any_element();
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_secs() as i64);
        let header = columns("Name", "Image", "Status", "Ports", "Created", div())
            .h_8()
            .text_xs()
            .text_color(cx.theme().muted_foreground);
        let rows = rows(&containers, &visible, &self.collapsed);
        let rows = uniform_list(
            "containers",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let rows = rows[range].iter();
                rows.map(|row| match row {
                    Row::Project {
                        name,
                        running,
                        total,
                        collapsed,
                    } => {
                        let count = format!("{running}/{total} running");
                        this.project_row(name, count, *collapsed, cx)
                    }
                    Row::Container(i) => this.container_row(&containers[*i], now, cx),
                })
                .collect()
            }),
        );
        v_flex()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(rows.track_scroll(&self.list_scroll).size_full())
                    .vertical_scrollbar(&self.list_scroll),
            )
            .into_any_element()
    }

    fn project_row(
        &self,
        name: &str,
        count: String,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let members = || {
            let containers = self.state.containers.iter();
            containers.filter(|c| c.compose_project.as_deref() == Some(name))
        };
        let busy = members().any(|c| self.state.busy.contains(&c.id));
        let button = |label: &'static str, icon, start, cx: &mut Context<Self>| {
            let idle = !members()
                .any(|c| !self.state.busy.contains(&c.id) && project_action(c, start).is_some());
            let project = name.to_string();
            Button::new(label)
                .label(label)
                .icon(icon)
                .small()
                .ghost()
                .disabled(idle)
                .on_click(cx.listener(move |this, event: &ClickEvent, _, _| {
                    // The list can shift after the first click, so the second would hit another row.
                    if event.click_count() > 1 {
                        return;
                    }
                    this.backend.send(Command::Project {
                        name: project.clone(),
                        start,
                    });
                }))
        };
        let project = name.to_string();
        let (icon, tooltip) = if collapsed {
            (IconName::ChevronRight, "Expand")
        } else {
            (IconName::ChevronDown, "Collapse")
        };
        h_flex()
            .id(SharedString::from(format!("project {name}")))
            .w_full()
            .h(px(44.))
            .px_4()
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted.opacity(0.5))
            .child(
                Button::new("toggle")
                    .icon(icon)
                    .tooltip(tooltip)
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        // As on the project buttons.
                        if event.click_count() > 1 {
                            return;
                        }
                        if !this.collapsed.remove(&project) {
                            this.collapsed.insert(project.clone());
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .child(name.to_string()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(count),
            )
            .when(busy, |this| this.child(Spinner::new().xsmall()))
            .child(div().flex_1())
            .child(button("Start all", IconName::Play, true, cx))
            .child(button("Stop all", IconName::Square, false, cx))
            .into_any_element()
    }

    fn container_row(
        &self,
        container: &ContainerSummary,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.state.busy.contains(&container.id);
        let color = container_color(&container.status, cx);
        let status = h_flex()
            .gap_2()
            .child(
                Tag::custom(color.opacity(0.12), color, color.opacity(0.3))
                    .small()
                    .child(format!("{:?}", container.status)),
            )
            .when(busy, |this| this.child(Spinner::new().xsmall()));
        let view = cx.entity();
        let menu = {
            let (view, container) = (view.clone(), container.clone());
            move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                container_menu(menu, &view, &container, window, cx)
            }
        };
        // Right click does the same; the button is for who does not know, or has no mouse.
        let actions = h_flex().justify_end().child(
            Button::new("actions")
                .icon(IconName::Ellipsis)
                .tooltip("Actions")
                .small()
                .ghost()
                .dropdown_menu_with_anchor(Anchor::TopRight, menu.clone()),
        );
        columns(
            div()
                .when(container.compose_project.is_some(), |this| this.pl_8())
                .truncate()
                .font_medium()
                .child(container.name.clone()),
            div()
                .truncate()
                .text_color(cx.theme().muted_foreground)
                .child(container.image.clone()),
            status,
            ports(&container.ports, cx),
            div()
                .text_color(cx.theme().muted_foreground)
                .child(format::age(container.created, now)),
            actions,
        )
        .id(SharedString::from(container.id.clone()))
        .h(px(44.))
        .text_sm()
        .border_b_1()
        .border_color(cx.theme().border)
        .hover(|style| style.bg(cx.theme().list_hover))
        .context_menu(menu)
        .into_any_element()
    }
}

fn columns(
    name: impl IntoElement,
    image: impl IntoElement,
    status: impl IntoElement,
    ports: impl IntoElement,
    created: impl IntoElement,
    actions: impl IntoElement,
) -> Div {
    h_flex()
        .w_full()
        .flex_none()
        .px_4()
        .gap_4()
        .child(div().flex_1().min_w_0().child(name))
        .child(div().flex_1().min_w_0().child(image))
        .child(div().flex_none().w(px(104.)).child(status))
        .child(div().flex_none().w(px(168.)).child(ports))
        .child(div().flex_none().w(px(64.)).child(created))
        .child(div().flex_none().w(px(32.)).child(actions))
}

fn ports(ports: &[PortMapping], cx: &App) -> impl IntoElement {
    let (shown, rest) = ports.split_at(ports.len().min(MAX_PORTS));
    h_flex()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_x_scrollbar()
                .id("ports")
                .child(
                    h_flex()
                        .gap_2()
                        .children(shown.iter().enumerate().map(port)),
                ),
        )
        .when(!rest.is_empty(), |this| {
            let mut hidden: Vec<_> = rest
                .iter()
                .take(MAX_TOOLTIP_PORTS)
                .map(format::port_label)
                .collect();
            if rest.len() > MAX_TOOLTIP_PORTS {
                hidden.push("…".into());
            }
            let hidden = SharedString::from(hidden.join("\n"));
            this.child(
                div()
                    .id("more-ports")
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("+{} more", rest.len()))
                    .tooltip(move |window, cx| Tooltip::new(hidden.clone()).build(window, cx)),
            )
        })
}

fn port((i, port): (usize, &PortMapping)) -> AnyElement {
    match (port.host_port, format::port_url(port)) {
        (Some(host_port), Some(url)) => Button::new(i)
            .label(format!("localhost:{host_port}"))
            .tooltip(format::port_label(port))
            .link()
            .small()
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element(),
        _ => div()
            .flex_none()
            .child(format::port_label(port))
            .into_any_element(),
    }
}

/// Docker refuses to remove these without force.
fn is_live(status: &ContainerStatus) -> bool {
    matches!(
        status,
        ContainerStatus::Running | ContainerStatus::Paused | ContainerStatus::Restarting
    )
}

fn actions(status: &ContainerStatus) -> Vec<ContainerAction> {
    use ContainerAction::*;
    let remove = Remove {
        force: is_live(status),
    };
    match status {
        ContainerStatus::Created | ContainerStatus::Exited => vec![Start, remove],
        ContainerStatus::Running => vec![Stop, Restart, Pause, remove],
        ContainerStatus::Paused => vec![Unpause, Stop, remove],
        ContainerStatus::Restarting => vec![Stop, remove],
        ContainerStatus::Dead => vec![remove],
        ContainerStatus::Removing | ContainerStatus::Unknown => vec![],
    }
}

/// Compose knows how it built a service, but not a `docker compose run` or a plain container.
fn can_rebuild(container: &ContainerSummary) -> bool {
    container.compose_project.is_some()
        && container.compose_service.is_some()
        && !container.compose_oneoff
}

fn confirm_rebuild(id: String, name: String, window: &mut Window, cx: &mut Context<RootView>) {
    let view = cx.entity();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let view = view.clone();
        let id = id.clone();
        dialog
            .title(format!("Rebuild “{name}”?"))
            .description(
                "Its image is built again and the container is replaced. Files written inside \
                 it, outside volumes, are lost.",
            )
            .confirm()
            .ok_text("Rebuild")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                view.read(cx).backend.send(Command::Rebuild(id.clone()));
                true
            })
    });
}

fn container_menu(
    mut menu: PopupMenu,
    view: &Entity<RootView>,
    container: &ContainerSummary,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let state = &view.read(cx).state;
    let busy = state.busy.contains(&container.id);
    let building = state.build.as_ref().is_some_and(|build| !build.ended);
    let (remove, actions): (Vec<_>, Vec<_>) = actions(&container.status)
        .into_iter()
        .partition(|action| matches!(action, ContainerAction::Remove { .. }));
    let action_item = |action: ContainerAction, window: &mut Window| {
        let (label, icon) = match action {
            ContainerAction::Start => ("Start", IconName::Play),
            ContainerAction::Stop => ("Stop", IconName::Square),
            ContainerAction::Restart => ("Restart", IconName::RotateCw),
            ContainerAction::Pause => ("Pause", IconName::Pause),
            ContainerAction::Unpause => ("Unpause", IconName::Play),
            ContainerAction::Remove { .. } => ("Remove", IconName::Trash),
        };
        let (id, name) = (container.id.clone(), container.name.clone());
        PopupMenuItem::new(label)
            .icon(icon)
            .disabled(busy)
            .on_click(window.listener_for(view, move |this, _, window, cx| {
                if action == (ContainerAction::Remove { force: true }) {
                    confirm_remove(id.clone(), name.clone(), window, cx);
                } else {
                    this.backend.send(Command::Container {
                        id: id.clone(),
                        action: action.clone(),
                    });
                }
            }))
    };
    let panel_item = |label: &'static str,
                      icon: IconName,
                      command: fn(String) -> Command,
                      window: &mut Window| {
        let id = container.id.clone();
        PopupMenuItem::new(label)
            .icon(icon)
            .on_click(window.listener_for(view, move |this, _, _, _| {
                this.backend.send(command(id.clone()));
            }))
    };
    for action in actions {
        menu = menu.item(action_item(action, window));
    }
    if can_rebuild(container) {
        let (id, name) = (container.id.clone(), container.name.clone());
        let item = PopupMenuItem::new("Rebuild")
            .icon(IconName::Hammer)
            .disabled(busy || building)
            .on_click(window.listener_for(view, move |_, _, window, cx| {
                confirm_rebuild(id.clone(), name.clone(), window, cx);
            }));
        menu = menu.item(item);
    }
    let running = container.status == ContainerStatus::Running;
    let shell = panel_item(
        "Shell",
        IconName::SquareTerminal,
        Command::OpenShell,
        window,
    );
    menu = menu
        .separator()
        .item(shell.disabled(!running))
        .item(panel_item(
            "Logs",
            IconName::Logs,
            Command::OpenLogs,
            window,
        ))
        .item(panel_item(
            "Inspect",
            IconName::Info,
            |id| Command::Inspect(Some(id)),
            window,
        ));
    for action in remove {
        menu = menu.separator().item(action_item(action, window));
    }
    menu
}

fn confirm_remove(id: String, name: String, window: &mut Window, cx: &mut Context<RootView>) {
    let view = cx.entity();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let view = view.clone();
        let id = id.clone();
        dialog
            .title(format!("Remove “{name}”?"))
            .description("It is still active. It will be stopped and deleted.")
            .confirm()
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                view.read(cx).backend.send(Command::Container {
                    id: id.clone(),
                    action: ContainerAction::Remove { force: true },
                });
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_compose_services_can_be_rebuilt() {
        let mut container = services::testing::container("web");
        assert!(!can_rebuild(&container));
        container.compose_project = Some("shop".into());
        container.compose_service = Some("web".into());
        assert!(can_rebuild(&container));
        container.compose_oneoff = true;
        assert!(!can_rebuild(&container));
    }

    #[test]
    fn only_live_containers_are_removed_with_force() {
        let removes = |status, force| actions(&status).contains(&ContainerAction::Remove { force });
        assert!(removes(ContainerStatus::Running, true));
        assert!(removes(ContainerStatus::Paused, true));
        assert!(removes(ContainerStatus::Exited, false));
        assert!(removes(ContainerStatus::Created, false));
    }
}
