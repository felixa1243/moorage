mod assets;
mod format;
mod theme;
mod ui;

use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, AppContext as _, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};
use gpui_component::Root;
use infrastructure::{colima_cli::ColimaCli, docker::BollardConnector, terminal::MacTerminal};
use services::Deps;
use ui::root::RootView;

actions!(colimabar, [Quit]);

fn main() {
    let started = Instant::now();
    let backend = services::spawn(Deps {
        colima: Arc::new(ColimaCli::from_env()),
        docker: Arc::new(BollardConnector),
        terminal: Arc::new(MacTerminal::from_env()),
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
            cx.set_menus([Menu::new("Tiny Colima Manager")
                .items([MenuItem::action("Quit Tiny Colima Manager", Quit)])]);
            cx.on_window_closed(|cx, _| cx.quit()).detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1080.), px(680.)),
                    cx,
                ))),
                window_min_size: Some(size(px(1044.), px(420.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Tiny Colima Manager".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let window = cx.open_window(options, move |window, cx| {
                theme::init(window, cx);
                if std::env::var_os("COLIMABAR_TRACE").is_some() {
                    // A callback runs before its frame is drawn: the second one follows the
                    // first presented frame.
                    window.on_next_frame(move |window, _| {
                        window.on_next_frame(move |_, _| {
                            eprintln!("first frame: {} ms", started.elapsed().as_millis());
                        });
                    });
                }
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
