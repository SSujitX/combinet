//! System tray icon: open the window, switch Combinet on or off, quit.

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayAction {
    Open,
    Toggle,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    toggle: MenuItem,
    open_id: MenuId,
    toggle_id: MenuId,
    quit_id: MenuId,
    last: Option<(bool, String)>,
}

impl Tray {
    pub fn new() -> Option<Self> {
        let open = MenuItem::new("Open Combinet", true, None);
        let toggle = MenuItem::new("Turn on", true, None);
        let quit = MenuItem::new("Quit Combinet", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &toggle, &PredefinedMenuItem::separator(), &quit]).ok()?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Combinet")
            .with_icon(app_icon()?)
            .build()
            .map_err(|e| log::warn!("could not add the tray icon: {e}"))
            .ok()?;
        Some(Self {
            icon,
            open_id: open.id().clone(),
            toggle_id: toggle.id().clone(),
            quit_id: quit.id().clone(),
            toggle,
            last: None,
        })
    }

    /// Clicks and menu choices since the last call.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.open_id {
                actions.push(TrayAction::Open);
            } else if event.id == self.toggle_id {
                actions.push(TrayAction::Toggle);
            } else if event.id == self.quit_id {
                actions.push(TrayAction::Quit);
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            match event {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => actions.push(TrayAction::Open),
                _ => {}
            }
        }
        actions
    }

    /// Keep the menu label and tooltip in step with the engine.
    pub fn update(&mut self, running: bool, tooltip: String) {
        if self.last.as_ref() == Some(&(running, tooltip.clone())) {
            return;
        }
        self.toggle.set_text(if running { "Turn off" } else { "Turn on" });
        let _ = self.icon.set_tooltip(Some(&tooltip));
        self.last = Some((running, tooltip));
    }
}

fn app_icon() -> Option<Icon> {
    let png = include_bytes!("../../../assets/logo.png");
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| log::warn!("tray icon: {e}"))
        .ok()?
        .resize(64, 64, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}
