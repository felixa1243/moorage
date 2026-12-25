mod assets;
mod format;
mod theme;
mod ui;

use std::path::Path;
use std::sync::Arc;

use domain::{Result, Terminal, TerminalLauncher};
use gpui::{
    App, AppContext as _, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};
use gpui_component::Root;
use infrastructure::{colima_cli::ColimaCli, docker::BollardConnector};
use services::Deps;
use ui::root::RootView;

actions!(colimabar, [Quit]);

/// Stands in until the terminal adapter exists.
struct NoTerminal;

impl TerminalLauncher for NoTerminal {
    fn available(&self) -> Vec<Terminal> {
        vec![]
    }

    fn open_shell(&self, _: Terminal, _: &Path, _: &str) -> Result<()> {
        Ok(())
    }
}

fn main() {
    let backend = services::spawn(Deps {
        colima: Arc::new(ColimaCli::from_env()),
        docker: Arc::new(BollardConnector),
        terminal: Arc::new(NoTerminal),
    });
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-w", Quit, None),
            ]);
            cx.set_menus(
                [Menu::new("Colimabar").items([MenuItem::action("Quit Colimabar", Quit)])],
            );
            cx.on_window_closed(|cx, _| cx.quit()).detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1080.), px(680.)),
                    cx,
                ))),
                window_min_size: Some(size(px(1016.), px(420.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Colimabar".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let window = cx.open_window(options, |window, cx| {
                theme::init(window, cx);
                let view = cx.new(|cx| RootView::new(backend, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            });
            cx.spawn(async move |_| {
                window.await.expect("main window");
            })
            .detach();
            cx.activate(true);
        });
}
