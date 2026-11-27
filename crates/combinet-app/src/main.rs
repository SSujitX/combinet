// Release builds are a GUI app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_view;
mod settings_view;
mod speed_view;

use std::sync::Arc;
use std::time::Duration;

use combinet_core::{Engine, Settings, elevate, instance, startup, sysproxy};
use gpui_kit::*;

use crate::app_view::AppView;

// The component bundle only carries its own default icons; embed the extra
// Lucide icons this app draws, and fall back to the defaults for the rest.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [Wifi, Smartphone, Network, Globe, RefreshCw, Plus, Gauge, Settings]
);

struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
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

    let args: Vec<String> = std::env::args().collect();
    let from_startup = args.iter().any(|a| a == startup::STARTUP_ARG);
    let relaunched = args.iter().any(|a| a == startup::RELAUNCH_ARG);
    let settings = Settings::load();

    // "Always run as administrator": hand over to the elevated copy, through
    // the scheduled task (no prompt) or, before that exists, through UAC.
    if settings.run_as_admin && !elevate::is_elevated() && !relaunched {
        if startup::run_admin_task() || elevate::relaunch_elevated().is_ok() {
            return;
        }
    }

    // One Combinet at a time. A copy restarted as administrator waits for
    // the old one to close.
    let wait = if relaunched { Duration::from_secs(15) } else { Duration::ZERO };
    let Some(_instance) = instance::acquire(wait) else {
        instance::show_existing();
        return;
    };

    if elevate::is_elevated() {
        // Keep the scheduled tasks pointing at this exe, wherever it lives now.
        if let Err(e) = startup::sync(&settings) {
            eprintln!("could not update startup settings: {e:#}");
        }
    }

    let auto_turn_on = settings.auto_turn_on;
    let start_minimized = from_startup && settings.start_minimized;
    let engine: Arc<Engine> = match Engine::start(settings) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("Combinet could not start: {e:#}");
            std::process::exit(1);
        }
    };

    if auto_turn_on {
        if let Err(e) = engine.turn_on() {
            eprintln!("could not turn on at start: {e:#}");
        }
    }

    let exit_engine = engine.clone();
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(620.), px(820.)),
                    cx,
                ))),
                window_min_size: Some(size(px(400.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Combinet".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let view_engine = engine.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                if start_minimized {
                    window.minimize_window();
                }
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
            if !start_minimized {
                cx.activate(true);
            }
        });

    let _ = exit_engine.turn_off();
}
