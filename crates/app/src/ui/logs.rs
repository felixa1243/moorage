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
    switch::Switch,
    v_flex,
};
use services::{Command, LogFilter, LogView};

use super::root::{RootView, empty_state};

const ROW_HEIGHT: Pixels = px(18.);
/// shortcut: a longer line is cut on screen, Copy All has it whole; draw only the visible columns
/// if people need to read such lines here.
const MAX_SHOWN_CHARS: usize = 2_000;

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
    pub(super) fn filter_logs(&mut self, cx: &App) {
        self.logs.filter = LogFilter::new(&self.logs.input.read(cx).value());
        self.apply_filter();
        if self.logs.scroll.follow.get() {
            self.logs.scroll.list.scroll_to_bottom();
        } else {
            self.logs.scroll.list.set_offset(Point::default());
        }
    }

    pub(super) fn logs_changed(&mut self, old: Option<&LogView>) {
        let id = |view: &LogView| view.container_id.clone();
        let opened = self.state.logs.as_ref().map(id);
        if opened.is_some() && opened != old.map(id) {
            self.logs.scroll.follow.set(true);
        }
        let old = self.apply_filter();
        let panel = &self.logs;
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
    fn apply_filter(&mut self) -> Vec<Arc<LogEntry>> {
        let panel = &mut self.logs;
        let lines = self.state.logs.iter().flat_map(|view| view.lines.iter());
        let visible: Vec<_> = lines
            .filter(|line| panel.filter.matches(&line.message))
            .cloned()
            .collect();
        // Bytes, close enough to the width in a monospace font.
        panel.widest = (0..visible.len()).max_by_key(|&i| visible[i].message.len());
        std::mem::replace(&mut panel.visible, visible)
    }

    pub(super) fn log_panel(&self, view: &LogView, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = &self.logs;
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
                    .child(format!("Logs: {}", view.container_name)),
            )
            .child(
                div()
                    .w(px(210.))
                    .child(Input::new(&panel.input).small().cleanable(true)),
            )
            .child(
                Switch::new("timestamps")
                    .label("Timestamps")
                    .small()
                    .checked(panel.timestamps)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.logs.timestamps = *on;
                        cx.notify();
                    })),
            )
            .child(
                Switch::new("follow")
                    .label("Auto-Follow")
                    .small()
                    .checked(panel.scroll.follow.get())
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.logs.scroll.follow.set(*on);
                        if *on {
                            this.logs.scroll.list.scroll_to_bottom();
                        }
                        cx.notify();
                    })),
            )
            .child(
                Self::command_button("clear-logs", "Clear", || Command::ClearLogs, cx)
                    .small()
                    .ghost(),
            )
            .child(
                Clipboard::new("copy-logs")
                    .label("Copy All")
                    .small()
                    .value_fn(move |_, cx| root.read(cx).logs.text().into()),
            )
            .child(
                Button::new("close-logs")
                    .icon(IconName::Close)
                    .tooltip("Close logs")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, _| this.backend.send(Command::CloseLogs))),
            );

        let lines = if view.lines.is_empty() {
            let hint = if view.ended {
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
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let lines = this.logs.visible[range].iter();
                    lines.map(|line| this.logs.row(line, cx)).collect()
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
                .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    // The list ignores the smaller axis of a diagonal swipe.
                    let up = delta.y > px(0.) && delta.y >= delta.x.abs();
                    if up && this.logs.scroll.list.is_scrollable() {
                        this.logs.scroll.scrolled_up();
                        cx.notify();
                    }
                }))
                .into_any_element()
        };
        v_flex()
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
            .when(view.ended, |this| {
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
