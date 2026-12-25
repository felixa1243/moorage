// No console window. A test must keep its output.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod assets;
mod format;
mod theme;
mod ui;

use std::time::Instant;

use gpui::{
    App, AppContext as _, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};
use gpui_component::Root;
use services::Deps;
use ui::root::RootView;

actions!(moorage, [Quit]);

fn main() {
    let started = Instant::now();
    let platform = infrastructure::platform();
    let backend = services::spawn(Deps {
        engines: platform.engines,
        docker: platform.docker,
        terminal: platform.terminal,
    });
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            // `KeyBinding::new` panics on `secondary-`: Cmd on macOS, Ctrl elsewhere.
            let quit_keys = ["secondary-q", "secondary-w"].map(|keys| {
                KeyBinding::load(keys, Box::new(Quit), None, false, None, cx).expect("valid keys")
            });
            cx.bind_keys(quit_keys);
            cx.set_menus([Menu::new("Moorage").items([MenuItem::action("Quit Moorage", Quit)])]);
            cx.on_window_closed(|cx, _| cx.quit()).detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1080.), px(680.)),
                    cx,
                ))),
                window_min_size: Some(size(px(1044.), px(420.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Moorage".into()),
                    ..Default::default()
                }),
                // Links the window to `moorage.desktop` on Linux.
                app_id: Some("moorage".into()),
                ..Default::default()
            };
            let window = cx.open_window(options, move |window, cx| {
                theme::init(window, cx);
                if std::env::var_os("MOORAGE_TRACE").is_some() {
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
