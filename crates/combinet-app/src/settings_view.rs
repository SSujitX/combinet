//! Settings: start with Windows, start minimized, always run as
//! administrator, and turn on automatically.

use std::sync::Arc;

use combinet_core::startup::SyncResult;
use combinet_core::{Engine, Settings, elevate};
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

pub struct SettingsPanel {
    engine: Arc<Engine>,
    settings: Settings,
    /// Shown under the switches after a change that could not finish.
    note: Option<Note>,
}

enum Note {
    NeedsAdmin,
    Error(String),
}

impl SettingsPanel {
    pub fn new(engine: Arc<Engine>, _window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { settings: engine.settings(), engine, note: None }
    }

    fn change(&mut self, edit: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        self.note = match self.engine.update_startup(edit) {
            Ok(SyncResult::Done) => None,
            Ok(SyncResult::NeedsAdmin) => Some(Note::NeedsAdmin),
            Err(e) => Some(Note::Error(format!("{e:#}"))),
        };
        self.settings = self.engine.settings();
        cx.notify();
    }

    fn restart_as_admin(&mut self, cx: &mut Context<Self>) {
        let started = if combinet_core::startup::run_admin_task() {
            Ok(())
        } else {
            elevate::relaunch_elevated()
        };
        match started {
            Ok(()) => {
                let _ = self.engine.turn_off();
                cx.quit();
            }
            Err(e) => {
                self.note = Some(Note::Error(format!("{e:#}")));
                cx.notify();
            }
        }
    }
}

fn row(
    id: &'static str,
    title: &'static str,
    detail: String,
    checked: bool,
    disabled: bool,
    muted: Hsla,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .gap_4()
        .items_center()
        .when(disabled, |r| r.opacity(0.5))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_sm().text_color(muted).child(detail)),
        )
        .child(
            Switch::new(id)
                .checked(checked)
                .disabled(disabled)
                .accessibility_label(title)
                .on_change(on_change),
        )
}

impl Render for SettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let s = &self.settings;
        let mode = s.mode.label();

        v_flex()
            .gap_5()
            .child(row(
                "start-with-windows",
                "Start with Windows",
                "Combinet opens when you sign in to Windows.".into(),
                s.start_with_windows,
                false,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.start_with_windows = on, cx)
                }),
            ))
            .child(row(
                "start-minimized",
                "Start minimized",
                "When it starts with Windows, Combinet waits in the system tray instead of opening on screen.".into(),
                s.start_minimized,
                !s.start_with_windows,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.start_minimized = on, cx)
                }),
            ))
            .child(row(
                "close-to-tray",
                "Close to the system tray",
                "Closing the window keeps Combinet running next to the clock. Quit from the tray menu.".into(),
                s.close_to_tray,
                false,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.close_to_tray = on, cx)
                }),
            ))
            .child(row(
                "run-as-admin",
                "Always run as administrator",
                "Needed for Every app and Bonded. Combinet uses a Windows scheduled task, so you are not asked each time.".into(),
                s.run_as_admin,
                false,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.run_as_admin = on, cx)
                }),
            ))
            .child(row(
                "auto-turn-on",
                "Turn on when Combinet starts",
                format!("Starts combining in {mode} mode right away, including after a restart."),
                s.auto_turn_on,
                false,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.auto_turn_on = on, cx)
                }),
            ))
            .map(|col| match &self.note {
                Some(Note::NeedsAdmin) => col.child(
                    v_flex()
                        .gap_2()
                        .child(Alert::warning(
                            "settings-admin",
                            "Saved. Windows needs administrator rights once to set up the scheduled task.",
                        ))
                        .child(
                            h_flex().justify_end().child(
                                Button::new("settings-elevate")
                                    .small()
                                    .primary()
                                    .label("Restart as administrator")
                                    .on_click(cx.listener(|this, _, _, cx| this.restart_as_admin(cx))),
                            ),
                        ),
                ),
                Some(Note::Error(e)) => col.child(Alert::error("settings-error", e.clone())),
                None => col,
            })
    }
}
