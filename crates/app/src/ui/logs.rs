use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use domain::{LogEntry, LogSource};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _,
    IntoElement, ListHorizontalSizingBehavior, ParentElement as _, Pixels, Point, ScrollEvent,
    Size, Styled as _, UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};
use gpui_component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    input::{Input, InputState},
    scroll::{ScrollableElement as _, ScrollbarAxis, ScrollbarHandle},
    spinner::Spinner,
    switch::Switch,
    v_flex,
};
use services::{Command, LogFilter, LogView};

use super::root::{RootView, empty_state};

const ROW_HEIGHT: Pixels = px(18.);
/// shortcut: a longer line is cut on screen, Copy All has it whole; draw only the visible columns
/// if people need to read such lines here.
const MAX_SHOWN_CHARS: usize = 2_000;

/// The two outputs that can show below the containers.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Pane {
    Logs,
    Build,
}

pub(super) struct LogPanel {
    pub(super) input: Entity<InputState>,
    filter: LogFilter,
    /// The lines that pass `filter`.
    visible: Vec<Arc<LogEntry>>,
    /// Index of the line that sets the width of the list.
    widest: Option<usize>,
    scroll: LogScroll,
    timestamps: bool,
}

/// Scrolling up, with the wheel or the scrollbar, turns `follow` off.
#[derive(Clone)]
struct LogScroll {
    list: UniformListScrollHandle,
    follow: Rc<Cell<bool>>,
}

impl LogScroll {
    fn scrolled_up(&self) {
        self.follow.set(false);
        // A jump to the bottom may be waiting for the next frame.
        self.list.0.borrow_mut().deferred_scroll_to_item = None;
    }
}

/// `set_offset` is called for the user only: the scrollbar uses this handle, the panel uses `list`.
impl ScrollbarHandle for LogScroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        self.list.offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        if offset.y > self.offset().y {
            self.scrolled_up();
        }
        self.list.set_offset(offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        self.list.content_size()
    }
}

impl LogPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<RootView>) -> Self {
        Self {
            input: cx
                .new(|cx| InputState::new(window, cx).placeholder("Filter by text or /regex/")),
            filter: LogFilter::new(""),
            visible: Vec::new(),
            widest: None,
            scroll: LogScroll {
                list: UniformListScrollHandle::new(),
                follow: Rc::new(Cell::new(true)),
            },
            timestamps: false,
        }
    }

    fn text(&self) -> String {
        let mut text = String::new();
        for line in &self.visible {
            if let Some(timestamp) = line.timestamp.as_ref().filter(|_| self.timestamps) {
                text.push_str(timestamp);
                text.push(' ');
            }
            text.push_str(&line.message);
            text.push('\n');
        }
        text
    }

    fn row(&self, line: &LogEntry, cx: &App) -> AnyElement {
        let timestamp = line.timestamp.clone().filter(|_| self.timestamps);
        h_flex()
            .h(ROW_HEIGHT)
            .px_4()
            .gap_3()
            .whitespace_nowrap()
            .children(timestamp.map(|timestamp| {
                div()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(timestamp)
            }))
            .child(
                div()
                    .flex_none()
                    .when(line.source == LogSource::Stderr, |this| {
                        this.text_color(cx.theme().red)
                    })
                    .child(shown(&line.message)),
            )
            .into_any_element()
    }
}

fn shown(message: &str) -> String {
    match message.char_indices().nth(MAX_SHOWN_CHARS) {
        Some((end, _)) => format!("{}… (cut, Copy All has the whole line)", &message[..end]),
        None => message.to_string(),
    }
}

impl RootView {
    fn pane(&self, pane: Pane) -> &LogPanel {
        match pane {
            Pane::Logs => &self.logs,
            Pane::Build => &self.build,
        }
    }

    fn pane_mut(&mut self, pane: Pane) -> &mut LogPanel {
        match pane {
            Pane::Logs => &mut self.logs,
            Pane::Build => &mut self.build,
        }
    }

    pub(super) fn filter_logs(&mut self, pane: Pane, cx: &App) {
        let panel = self.pane_mut(pane);
        panel.filter = LogFilter::new(&panel.input.read(cx).value());
        self.apply_filter(pane);
        let scroll = &self.pane(pane).scroll;
        if scroll.follow.get() {
            scroll.list.scroll_to_bottom();
        } else {
            scroll.list.set_offset(Point::default());
        }
    }

    pub(super) fn logs_changed(&mut self, pane: Pane, old: Option<&LogView>) {
        let id = |view: &LogView| view.container_id.clone();
        let view = match pane {
            Pane::Logs => &self.state.logs,
            Pane::Build => &self.state.build,
        };
        // A rebuild of the same container after another is a new output too.
        let opened = view.as_ref().map(id);
        let reopened = old.is_some_and(|old| old.ended) && view.as_ref().is_some_and(|v| !v.ended);
        if opened.is_some() && (opened != old.map(id) || reopened) {
            self.pane(pane).scroll.follow.set(true);
        }
        let old = self.apply_filter(pane);
        let panel = self.pane(pane);
        if panel.scroll.follow.get() {
            panel.scroll.list.scroll_to_bottom();
        } else if let Some(first) = panel.visible.first() {
            // A full buffer drops its oldest lines: move along, so the text being read stays put.
            let dropped = old.iter().position(|line| Arc::ptr_eq(line, first));
            let mut offset = panel.scroll.list.offset();
            offset.y = (offset.y + ROW_HEIGHT * dropped.unwrap_or(0)).min(px(0.));
            panel.scroll.list.set_offset(offset);
        }
    }

    /// Call when the lines or the filter change: too slow to run on every frame. Returns the lines
    /// visible before.
    fn apply_filter(&mut self, pane: Pane) -> Vec<Arc<LogEntry>> {
        let (panel, view) = match pane {
            Pane::Logs => (&mut self.logs, &self.state.logs),
            Pane::Build => (&mut self.build, &self.state.build),
        };
        let lines = view.iter().flat_map(|view| view.lines.iter());
        let visible: Vec<_> = lines
            .filter(|line| panel.filter.matches(&line.message))
            .cloned()
            .collect();
        // Bytes, close enough to the width in a monospace font.
        panel.widest = (0..visible.len()).max_by_key(|&i| visible[i].message.len());
        std::mem::replace(&mut panel.visible, visible)
    }

    pub(super) fn log_panel(
        &self,
        pane: Pane,
        view: &LogView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = self.pane(pane);
        let logs = pane == Pane::Logs;
        let (id, title) = if logs {
            ("logs-panel", "Logs")
        } else {
            ("build-panel", "Rebuild")
        };
        let root = cx.entity();
        let toolbar = h_flex()
            .flex_none()
            .flex_wrap()
            .px_4()
            .py_2()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(format!("{title}: {}", view.container_name)),
            )
            .when(!logs && !view.ended, |this| {
                this.child(Spinner::new().xsmall())
            })
            .child(
                div()
                    .w(px(210.))
                    .child(Input::new(&panel.input).small().cleanable(true)),
            )
            // Build output carries no timestamps.
            .when(logs, |this| {
                this.child(
                    Switch::new("timestamps")
                        .label("Timestamps")
                        .small()
                        .checked(panel.timestamps)
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            this.pane_mut(pane).timestamps = *on;
                            cx.notify();
                        })),
                )
            })
            .child(
                Switch::new("follow")
                    .label("Auto-Follow")
                    .small()
                    .checked(panel.scroll.follow.get())
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        let scroll = &this.pane(pane).scroll;
                        scroll.follow.set(*on);
                        if *on {
                            scroll.list.scroll_to_bottom();
                        }
                        cx.notify();
                    })),
            )
            .when(logs, |this| {
                this.child(
                    Self::command_button("clear-logs", "Clear", || Command::ClearLogs, cx)
                        .small()
                        .ghost(),
                )
            })
            .child(
                Clipboard::new("copy-logs")
                    .label("Copy All")
                    .small()
                    .value_fn(move |_, cx| root.read(cx).pane(pane).text().into()),
            )
            .child(if logs {
                Button::new("close-logs")
                    .icon(IconName::Close)
                    .tooltip("Close logs")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, _| this.backend.send(Command::CloseLogs)))
            } else if view.ended {
                Button::new("close-build")
                    .icon(IconName::Close)
                    .tooltip("Close output")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, _| this.backend.send(Command::CloseBuild)))
            } else {
                Self::command_button("stop-build", "Stop", || Command::StopBuild, cx)
                    .small()
                    .danger()
            });

        let lines = if view.lines.is_empty() {
            let hint = if view.ended && logs {
                "The log has ended."
            } else {
                "New lines appear here."
            };
            empty_state("No log lines", hint).into_any_element()
        } else if panel.visible.is_empty() {
            empty_state("No matching lines", "Change or clear the filter.").into_any_element()
        } else {
            let rows = uniform_list(
                "log-lines",
                panel.visible.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let panel = this.pane(pane);
                    let lines = panel.visible[range].iter();
                    lines.map(|line| panel.row(line, cx)).collect()
                }),
            )
            .with_width_from_item(panel.widest)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained);
            div()
                .relative()
                .size_full()
                // Room for the horizontal scrollbar.
                .pb_3()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .child(rows.track_scroll(&panel.scroll.list).size_full())
                .scrollbar(&panel.scroll, ScrollbarAxis::Both)
                .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    // The list ignores the smaller axis of a diagonal swipe.
                    let up = delta.y > px(0.) && delta.y >= delta.x.abs();
                    let scroll = &this.pane(pane).scroll;
                    if up && scroll.list.is_scrollable() {
                        scroll.scrolled_up();
                        cx.notify();
                    }
                }))
                .into_any_element()
        };
        v_flex()
            // Keeps the element ids of the two panes apart.
            .id(id)
            .flex_1()
            .min_w_0()
            .h_full()
            .child(toolbar)
            .when(panel.filter.is_regex_error(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .px_4()
                        .pb_1()
                        .text_xs()
                        .text_color(cx.theme().red)
                        .child("Invalid regex, matched as text."),
                )
            })
            .child(div().flex_1().min_h_0().child(lines))
            .when(view.ended && logs, |this| {
                this.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_1()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Log ended, click Logs to reopen"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_on_a_char_boundary() {
        assert_eq!(shown("short"), "short");
        let text = shown(&"é".repeat(MAX_SHOWN_CHARS + 1));
        assert!(text.starts_with(&("é".repeat(MAX_SHOWN_CHARS) + "…")));
    }
}
