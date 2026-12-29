use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use domain::{VmAction, VmStatus};
use gpui::{
    AnyElement, AppContext as _, Context, Decorations, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, UniformListScrollHandle,
    Window, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    ThemeStyled as _, TitleBar,
    button::{Button, ButtonVariants as _},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    sidebar::{Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem},
    spinner::Spinner,
    v_flex,
};
use services::{AppState, BackendHandle, Command};

use super::{
    inspector::InspectorTab,
    logs::{LogPanel, Pane},
};
use crate::theme::vm_color;

#[cfg(target_os = "macos")]
const INSTALL_HINT: &str = "Install Colima with “brew install colima docker” or “sudo port install \
     colima docker”, or open Docker Desktop or OrbStack. Then press Refresh.";
#[cfg(target_os = "linux")]
const INSTALL_HINT: &str = "Install Docker Engine, then press Refresh.";
#[cfg(windows)]
const INSTALL_HINT: &str = "Install Docker Engine inside a WSL 2 distribution, or open Docker \
     Desktop. Then press Refresh.";

/// How often container ages are redrawn.
const AGE_REFRESH: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq)]
pub enum Section {
    Containers,
    System,
}

pub struct RootView {
    pub(super) backend: BackendHandle,
    pub(super) state: Arc<AppState>,
    pub(super) search: Entity<InputState>,
    pub(super) list_scroll: UniformListScrollHandle,
    pub(super) images_scroll: UniformListScrollHandle,
    pub(super) volumes_scroll: UniformListScrollHandle,
    /// Compose projects whose containers are hidden.
    pub(super) collapsed: BTreeSet<String>,
    pub(super) logs: LogPanel,
    pub(super) build: LogPanel,
    pub(super) inspector_tab: InspectorTab,
    section: Section,
}

impl RootView {
    pub fn new(backend: BackendHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search by name or image"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let [logs, build] = [Pane::Logs, Pane::Build].map(|pane| {
            let panel = LogPanel::new(window, cx);
            cx.subscribe(&panel.input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter_logs(pane, cx);
                    cx.notify();
                }
            })
            .detach();
            panel
        });

        let mut updates = backend.state.clone();
        let state = updates.borrow_and_update().clone();
        cx.spawn(async move |this, cx| {
            while updates.changed().await.is_ok() {
                let state = updates.borrow_and_update().clone();
                let updated = this.update(cx, |this, cx| {
                    let old = std::mem::replace(&mut this.state, state);
                    if this.state.logs != old.logs {
                        this.logs_changed(Pane::Logs, old.logs.as_ref());
                    }
                    if this.state.build != old.build {
                        this.logs_changed(Pane::Build, old.build.as_ref());
                    }
                    let connected = this.state.containers_loaded
                        && (!old.containers_loaded || this.state.selected != old.selected);
                    if connected {
                        this.load_system();
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AGE_REFRESH).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            backend,
            state,
            search,
            list_scroll: UniformListScrollHandle::new(),
            images_scroll: UniformListScrollHandle::new(),
            volumes_scroll: UniformListScrollHandle::new(),
            collapsed: BTreeSet::new(),
            logs,
            build,
            inspector_tab: InspectorTab::Env,
            section: Section::Containers,
        }
    }

    pub(super) fn command_button(
        id: &'static str,
        label: &'static str,
        command: fn() -> Command,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .label(label)
            .on_click(cx.listener(move |this, _, _, _| this.backend.send(command())))
    }

    /// Only while the system view is open: loading it makes Docker measure the disk.
    fn load_system(&self) {
        if self.section == Section::System {
            self.backend.send(Command::LoadSystem);
        }
    }

    /// Hidden while there is nothing to choose from.
    fn terminal_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (terminals, chosen) = (self.state.terminals.clone(), self.state.terminal);
        let view = cx.entity();
        (terminals.len() > 1).then(|| {
            Button::new("terminal")
                .label(format!("Shell in {}", chosen.name()))
                .icon(IconName::SquareTerminal)
                .dropdown_caret(true)
                .small()
                .dropdown_menu(move |menu, _, _| {
                    terminals.iter().fold(menu, |menu, &terminal| {
                        let view = view.clone();
                        menu.item(
                            PopupMenuItem::new(terminal.name())
                                .checked(terminal == chosen)
                                .on_click(move |_, _, cx| {
                                    let backend = &view.read(cx).backend;
                                    backend.send(Command::SetTerminal(terminal));
                                }),
                        )
                    })
                })
        })
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let section = |label: &'static str, icon, section, cx: &mut Context<Self>| {
            SidebarMenuItem::new(label)
                .icon(icon)
                .active(self.section == section)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.section = section;
                    this.load_system();
                    cx.notify();
                }))
        };
        let sections = SidebarMenu::new()
            .child(section(
                "Containers",
                IconName::Inbox,
                Section::Containers,
                cx,
            ))
            .child(section(
                "Images & Volumes",
                IconName::HardDrive,
                Section::System,
                cx,
            ));

        let profiles = self.state.profiles.iter().map(|profile| {
            let selected = profile.name == self.state.selected;
            // `profiles` can still say Running while Docker is unreachable.
            let status = if selected {
                &self.state.vm
            } else {
                &profile.status
            };
            let color = vm_color(status, cx);
            let name = profile.name.clone();
            SidebarMenuItem::new(name.clone())
                .id(SharedString::from(name.clone()))
                .accessibility_label(format!("{name}, {}", vm_label(status)))
                .active(selected)
                .suffix(move |_, _| div().size_2().rounded_full().bg(color))
                .on_click(cx.listener(move |this, _, _, _| {
                    this.backend.send(Command::SelectProfile(name.clone()));
                }))
        });
        let profiles = SidebarMenu::new().children(profiles.collect::<Vec<_>>());

        Sidebar::new("sidebar")
            .collapsible(SidebarCollapsible::None)
            .w(px(210.))
            .child(SidebarGroup::new("Docker").child(sections))
            .when(!self.state.profiles.is_empty(), |sidebar| {
                sidebar.child(SidebarGroup::new("Engines").child(profiles))
            })
    }

    /// Unlike `state.vm`, which says Stopped while Docker is unreachable: that engine can still be
    /// stopped.
    fn engine_running(&self) -> bool {
        let mut profiles = self.state.profiles.iter();
        profiles.any(|p| p.name == self.state.selected && p.status == VmStatus::Running)
    }

    fn topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.state;
        let vm = &state.vm;
        let changing = matches!(vm, VmStatus::Starting | VmStatus::Stopping);
        let label = if state.profiles_checked {
            vm_label(vm)
        } else {
            "Checking"
        };
        let controllable = state.controllable();
        let can_stop = controllable && self.engine_running();
        let color = vm_color(vm, cx);
        h_flex()
            .flex_none()
            .h(px(52.))
            .px_4()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(if changing {
                Spinner::new().small().color(color).into_any_element()
            } else {
                div().size_2().rounded_full().bg(color).into_any_element()
            })
            .child(div().text_sm().font_medium().child(label))
            .child(div().flex_1())
            .child(
                Self::command_button("start", "Start", || Command::Vm(VmAction::Start), cx)
                    .icon(IconName::Play)
                    .small()
                    .disabled(!controllable || !state.profiles_checked || *vm != VmStatus::Stopped),
            )
            .child(
                Self::command_button("stop", "Stop", || Command::Vm(VmAction::Stop), cx)
                    .icon(IconName::Square)
                    .small()
                    .disabled(!can_stop),
            )
            .child(
                Self::command_button("restart", "Restart", || Command::Vm(VmAction::Restart), cx)
                    .icon(IconName::RotateCw)
                    .small()
                    .disabled(!can_stop),
            )
            .child(div().w_px().h_4().mx_1().bg(cx.theme().border))
            .child(
                Button::new("refresh")
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, _| {
                        this.backend.send(Command::Refresh);
                        this.load_system();
                    }))
                    .icon(IconName::RefreshCw)
                    .small()
                    .ghost(),
            )
    }

    fn content(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.state.profiles_checked {
            return empty_state("Checking engines", "Looking for Docker on this computer.")
                .into_any_element();
        }
        match self.state.vm {
            VmStatus::Running if self.section == Section::System => self.system_section(cx),
            VmStatus::Running => v_flex()
                .size_full()
                .child(
                    h_flex()
                        .flex_none()
                        .p_4()
                        .pb_2()
                        .gap_2()
                        .child(
                            Input::new(&self.search)
                                .small()
                                .prefix(IconName::Search)
                                .cleanable(true),
                        )
                        .children(self.terminal_menu(cx)),
                )
                .child(self.container_list(cx))
                .children(self.panels(cx))
                .into_any_element(),
            VmStatus::Stopped if !self.state.controllable() => empty_state(
                "Docker is not responding",
                "Another app runs this engine, and its Docker does not answer. Still trying. \
                 If this lasts, restart it in that app.",
            )
            .into_any_element(),
            VmStatus::Stopped if self.engine_running() => empty_state(
                "Docker is not responding",
                "The engine is running, but its Docker does not answer. Still trying. If this lasts, \
                 restart it.",
            )
            .content(
                EmptyContent::new().child(
                    Self::command_button(
                        "restart-empty",
                        "Restart",
                        || Command::Vm(VmAction::Restart),
                        cx,
                    )
                    .icon(IconName::RotateCw)
                    .primary(),
                ),
            )
            .into_any_element(),
            VmStatus::Stopped => empty_state(
                "The engine is stopped",
                "Start it to see its containers, images and volumes.",
            )
            .content(
                EmptyContent::new().child(
                    Self::command_button(
                        "start-empty",
                        "Start",
                        || Command::Vm(VmAction::Start),
                        cx,
                    )
                    .icon(IconName::Play)
                    .primary(),
                ),
            )
            .into_any_element(),
            VmStatus::NotFound => empty_state(
                "No Docker engine found",
                INSTALL_HINT,
            )
            .into_any_element(),
            VmStatus::Starting => {
                empty_state("The engine is starting", "This can take a minute.").into_any_element()
            }
            VmStatus::Stopping => {
                empty_state("The engine is stopping", "This can take a minute.").into_any_element()
            }
        }
    }

    /// The open log, rebuild output and inspector, side by side below the containers.
    fn panels(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (logs, build, detail) = (&self.state.logs, &self.state.build, &self.state.detail);
        (logs.is_some() || build.is_some() || detail.is_some()).then(|| {
            h_flex()
                .flex_none()
                .h(relative(0.5))
                .items_start()
                .border_t_1()
                .border_color(cx.theme().border)
                .children(
                    logs.as_ref()
                        .map(|view| self.log_panel(Pane::Logs, view, cx)),
                )
                .children(
                    build
                        .as_ref()
                        .map(|view| self.log_panel(Pane::Build, view, cx)),
                )
                .children(detail.as_ref().map(|detail| self.inspector(detail, cx)))
        })
    }

    fn toasts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toasts = self.state.toasts.iter().map(|toast| {
            let id = toast.id;
            let (icon, color) = if toast.is_error {
                (IconName::CircleAlert, cx.theme().red)
            } else {
                (IconName::CircleCheck, cx.theme().green)
            };
            h_flex()
                .occlude()
                .items_start()
                .gap_2()
                .p_3()
                .popover_style(cx)
                .child(Icon::new(icon).small().mt_0p5().text_color(color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .line_clamp(6)
                        .child(toast.message.clone()),
                )
                .child(
                    Button::new(("dismiss", id))
                        .icon(IconName::Close)
                        .tooltip("Dismiss")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.backend.send(Command::DismissToast(id));
                        })),
                )
        });
        v_flex()
            .absolute()
            .bottom_4()
            .right_4()
            .w(px(360.))
            .gap_2()
            .children(toasts.collect::<Vec<_>>())
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.content(cx);
        // GNOME on Wayland draws no title bar.
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let body = h_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_start()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.topbar(cx))
                    .child(div().flex_1().min_h_0().child(content)),
            )
            .child(self.toasts(cx));
        v_flex()
            .size_full()
            .when(client_decorated, |this| {
                this.child(TitleBar::new().child("Moorage"))
            })
            .child(body)
    }
}

pub(super) fn empty_state(title: &'static str, description: &'static str) -> Empty {
    Empty::new().size_full().header(
        EmptyHeader::new()
            .title(EmptyTitle::new().child(title))
            .description(EmptyDescription::new().child(description)),
    )
}

fn vm_label(status: &VmStatus) -> &'static str {
    match status {
        VmStatus::NotFound => "Not Found",
        VmStatus::Stopped => "Stopped",
        VmStatus::Starting => "Starting",
        VmStatus::Stopping => "Stopping",
        VmStatus::Running => "Running",
    }
}
