// A GUI app with no console window; logs go to %APPDATA%\Combinet\combinet.log.
#![windows_subsystem = "windows"]

mod app_view;
mod handover;
mod settings_view;
mod speed_view;
mod tray;

use std::sync::Arc;
use std::time::Duration;

use combinet_core::{Engine, Settings, elevate, instance, startup, sysproxy};
use gpui_kit::*;

use crate::app_view::AppView;

// The component bundle only carries its own default icons; embed the extra
// Lucide icons this app draws, and fall back to the defaults for the rest.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [Wifi, Smartphone, Network, Globe, RefreshCw, Plus, Gauge, Settings, Download]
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
    combinet_core::logging::init();
    // If anything panics, log it and never leave Windows pointing at a dead proxy.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        let _ = sysproxy::disable();
        default_hook(info);
    }));

    let args: Vec<String> = std::env::args().collect();
    let from_startup = args.iter().any(|a| a == startup::STARTUP_ARG);
    let relaunched = args.iter().any(|a| a == startup::RELAUNCH_ARG);
    if args.iter().any(|a| a == "--uninstall") {
        // Called by the uninstaller: undo everything Combinet changed.
        startup::remove_all();
        let _ = sysproxy::restore_if_left_on();
        std::process::exit(0);
    }
    let settings = Settings::load();
    // Debug builds only: open a second, inert window beside a running Combinet
    // to look at the UI. It never takes over the network.
    let preview = cfg!(debug_assertions) && args.iter().any(|a| a == "--preview");
    // --size=WIDTHxHEIGHT sets the preview window's size.
    let preview_size = args.iter().filter(|_| preview).find_map(|a| {
        let (w, h) = a.strip_prefix("--size=")?.split_once('x')?;
        Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
    });
    log::info!(
        "starting {} elevated={} args={:?}",
        env!("CARGO_PKG_VERSION"),
        elevate::is_elevated(),
        &args[1..]
    );

    // "Always run as administrator": hand over to the elevated copy, through
    // the scheduled task (no prompt) or, before that exists, through UAC.
    if settings.run_as_admin && !elevate::is_elevated() && !relaunched && !preview {
        if startup::run_admin_task() {
            log::info!("handed over to the admin task");
            std::process::exit(0);
        }
        if elevate::relaunch_elevated().is_ok() {
            log::info!("restarting as administrator through UAC");
            std::process::exit(0);
        }
        log::warn!("could not start as administrator; continuing without");
    }

    // One Combinet at a time. A copy restarted as administrator waits for
    // the old one to close.
    let wait = if relaunched { Duration::from_secs(15) } else { Duration::ZERO };
    let _instance = if preview {
        None
    } else {
        let Some(lock) = instance::acquire(wait) else {
            log::info!("already running; showing the open window");
            instance::show_existing();
            std::process::exit(0);
        };
        Some(lock)
    };

    if elevate::is_elevated() && !preview {
        // Keep the scheduled tasks pointing at this exe, wherever it lives now.
        match startup::sync(&settings) {
            Ok(r) => log::info!("startup entries: {r:?}"),
            Err(e) => log::error!("could not update startup settings: {e:#}"),
        }
    }

    let auto_turn_on = settings.auto_turn_on && !preview;
    // Open at the size the window was left at, never larger than a sensible default allows.
    let saved_size = settings.window_size.filter(|(w, h)| *w >= 400. && *h >= 480.);
    // --hidden (preview only) starts with the window hidden, like a start with Windows.
    let start_minimized = (from_startup && settings.start_minimized) || (preview && args.iter().any(|a| a == "--hidden"));
    let engine: Arc<Engine> = match Engine::start(settings) {
        Ok(engine) => engine,
        Err(e) => {
            log::error!("Combinet could not start: {e:#}");
            std::process::exit(1);
        }
    };

    if auto_turn_on {
        if let Err(e) = engine.turn_on() {
            log::error!("could not turn on at start: {e:#}");
        }
    }

    let exit_engine = engine.clone();
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            log::info!("opening window (hidden={start_minimized})");

            let window_size = match preview_size.or(saved_size) {
                Some((w, h)) => size(px(w), px(h)),
                None => size(px(620.), px(820.)),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, window_size, cx))),
                window_min_size: Some(size(px(400.), px(480.))),
                show: !start_minimized,
                focus: !start_minimized,
                titlebar: Some(TitlebarOptions {
                    title: Some("Combinet".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            let view_engine = engine.clone();
            let close_engine = engine.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                // A window created hidden gets Windows' own default size, which
                // is most of the screen. Give it Combinet's size before it is
                // ever shown from the tray.
                if start_minimized {
                    window.resize(window_size);
                }
                // The close button hides to the tray unless that is turned off.
                window.on_window_should_close(cx, move |_, _| {
                    if !preview {
                        close_engine.save_settings();
                    }
                    if close_engine.settings().close_to_tray {
                        instance::hide_window();
                        false
                    } else {
                        true
                    }
                });
                cx.new(|cx| AppView::new(view_engine, !preview, window, cx))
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

            // Tray icon: click to open; menu to switch on/off or quit.
            let tray_engine = engine.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                let Some(mut tray) = tray::Tray::new() else { return };
                let mut tick = 0u32;
                loop {
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    for action in tray.poll() {
                        match action {
                            tray::TrayAction::Open => instance::show_existing(),
                            tray::TrayAction::Toggle => {
                                // Off the UI thread: setting up the adapter takes seconds.
                                let engine = tray_engine.clone();
                                let result = cx
                                    .background_executor()
                                    .spawn(async move {
                                        if engine.is_running() { engine.turn_off() } else { engine.turn_on() }
                                    })
                                    .await;
                                if let Err(e) = result {
                                    log::error!("tray toggle: {e:#}");
                                    instance::show_existing();
                                }
                            }
                            tray::TrayAction::Quit => {
                                if !preview {
                                    tray_engine.save_settings();
                                }
                                let _ = tray_engine.turn_off();
                                let _ = cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                    }
                    tick += 1;
                    if tick % 7 == 0 {
                        let snap = tray_engine.snapshot();
                        let tooltip = if snap.running {
                            format!(
                                "Combinet: on ({}), {} of {} links",
                                snap.mode.label(),
                                snap.links_in_use(),
                                snap.links_connected()
                            )
                        } else {
                            "Combinet: off".to_string()
                        };
                        tray.update(snap.running, tooltip);
                    }
                }
            })
            .detach();
        });

    log::info!("event loop ended; shutting down");
    let _ = exit_engine.turn_off();
    drop(exit_engine);
    log::info!("exiting");
    log::logger().flush();
    // Exit right away: tearing down the GPU and window libraries on the way
    // out can hang, which would hold the single-instance lock forever.
    std::process::exit(0);
}
