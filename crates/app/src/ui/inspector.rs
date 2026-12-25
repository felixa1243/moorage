use domain::ContainerDetail;
use gpui::{
    Context, IntoElement, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    scroll::ScrollableElement as _,
    tab::{Tab, TabBar},
    v_flex,
};
use services::Command;

use super::root::RootView;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum InspectorTab {
    Env,
    Mounts,
    Network,
    Command,
    Labels,
}

impl InspectorTab {
    const ALL: [Self; 5] = [
        Self::Env,
        Self::Mounts,
        Self::Network,
        Self::Command,
        Self::Labels,
    ];

    /// Title and text of each row.
    fn rows(self, detail: &ContainerDetail) -> Vec<(String, String)> {
        match self {
            Self::Env => detail.env.clone(),
            Self::Mounts => detail
                .mounts
                .iter()
                .map(|m| {
                    let access = if m.read_only { ", read-only" } else { "" };
                    let text = format!("{} ({}{access})", m.source, m.kind);
                    (m.destination.clone(), text)
                })
                .collect(),
            Self::Network => detail
                .networks
                .iter()
                .map(|n| (n.name.clone(), n.ip.clone()))
                .collect(),
            Self::Command => detail
                .command
                .iter()
                .map(|argument| (argument.clone(), String::new()))
                .collect(),
            Self::Labels => detail.labels.clone().into_iter().collect(),
        }
    }
}

impl RootView {
    pub(super) fn inspector(
        &self,
        detail: &ContainerDetail,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tab = self.inspector_tab;
        let header = h_flex()
            .flex_none()
            .px_4()
            .py_2()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(format!("Inspect: {}", detail.name)),
            )
            .child(
                Button::new("close-inspector")
                    .icon(IconName::Close)
                    .tooltip("Close inspector")
                    .small()
                    .ghost()
                    .on_click(
                        cx.listener(|this, _, _, _| this.backend.send(Command::Inspect(None))),
                    ),
            );
        let tabs = TabBar::new("inspector-tabs")
            .underline()
            .small()
            .px_4()
            .children(InspectorTab::ALL.map(|tab| Tab::new().label(format!("{tab:?}"))))
            .selected_index(tab as usize)
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.inspector_tab = InspectorTab::ALL[*index];
                cx.notify();
            }));
        let rows = tab.rows(detail);
        let empty = rows.is_empty();
        let rows =
            rows.into_iter().enumerate().map(|(i, (title, text))| {
                let copy = (tab == InspectorTab::Env).then(|| {
                    Clipboard::new(("copy-env", i))
                        .value(text.clone())
                        .tooltip("Copy value")
                        .accessibility_label(format!("Copy value of {title}"))
                });
                h_flex()
                    .items_start()
                    .gap_2()
                    .py_1p5()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(v_flex().flex_1().min_w_0().child(div().child(title)).when(
                        !text.is_empty(),
                        |this| {
                            this.child(div().text_color(cx.theme().muted_foreground).child(text))
                        },
                    ))
                    .children(copy)
            });
        v_flex()
            .h_full()
            .min_w_0()
            .map(|this| match self.state.logs {
                Some(_) => this.flex_none().w(px(340.)).border_l_1(),
                None => this.flex_1(),
            })
            .border_color(cx.theme().border)
            .child(header)
            .child(tabs)
            .child(
                div().flex_1().min_h_0().child(
                    v_flex()
                        .size_full()
                        .px_4()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .when(empty, |this| {
                            this.child(
                                div()
                                    .py_2()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("None"),
                            )
                        })
                        .children(rows)
                        .overflow_y_scrollbar()
                        .id(("inspector-rows", tab as usize)),
                ),
            )
    }
}
