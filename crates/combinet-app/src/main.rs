// Release builds are a GUI app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_view;

use std::sync::Arc;

use combinet_core::{Engine, Settings, sysproxy};
use gpui_kit::*;

use crate::app_view::AppView;

fn main() {
    // If anything panics, never leave Windows pointing at a dead proxy.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = sysproxy::disable();
        default_hook(info);
    }));

    let engine: Arc<Engine> = match Engine::start(Settings::load()) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("Combinet could not start: {e:#}");
            std::process::exit(1);
        }
    };

    let exit_engine = engine.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(560.), px(700.)),
                    cx,
                ))),
                window_min_size: Some(size(px(440.), px(520.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Combinet".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let view_engine = engine.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| AppView::new(view_engine, window, cx))
            })
            .expect("failed to open the Combinet window");

            // Closing the window quits, and always puts the proxy settings back.
            let quit_engine = engine.clone();
            cx.on_window_closed(move |cx, _| {
                if cx.windows().is_empty() {
                    let _ = quit_engine.turn_off();
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });

    let _ = exit_engine.turn_off();
}
