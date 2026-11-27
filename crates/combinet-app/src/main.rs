// Release builds are a GUI app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_view;

use std::sync::Arc;

use combinet_core::{Engine, Settings, sysproxy};
use gpui_kit::*;

use crate::app_view::AppView;

// The component bundle only carries its own default icons; embed the extra
// Lucide icons this app draws, and fall back to the defaults for the rest.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [Wifi, Smartphone, Network, Globe, RefreshCw, Plus]
);

struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == app_view::LOGO {
            return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../../../assets/logo.png"
            ))));
        }
        match ExtraIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = ExtraIcons.list(path)?;
        all.extend(gpui_kit::assets::Assets.list(path)?);
        Ok(all)
    }
}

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
        .with_assets(AppAssets)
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
