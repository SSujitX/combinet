//! Settings, grouped into Startup, Window, Permissions and Updates.

use std::sync::Arc;
use std::time::Duration;

use combinet_core::startup::SyncResult;
use combinet_core::update::{CURRENT_VERSION, UpdateState};
use combinet_core::{Engine, Settings, elevate, format_bytes};
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::Progress,
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

pub struct SettingsPanel {
    engine: Arc<Engine>,
    settings: Settings,
    /// Shown after a change that could not finish.
    note: Option<Note>,
    _refresh: Task<()>,
}

enum Note {
    NeedsAdmin,
    Error(String),
}

impl SettingsPanel {
    pub fn new(engine: Arc<Engine>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Keeps the update status and download progress live.
        let _refresh = cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self { settings: engine.settings(), engine, note: None, _refresh }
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

    fn install_update(&mut self, cx: &mut Context<Self>) {
        match self.engine.updater().install() {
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

    fn render_updates(&self, cx: &Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let updater = self.engine.updater().clone();
        let state = updater.state();

        let line = |title: String, detail: String, action: Option<AnyElement>| {
            h_flex()
                .gap_4()
                .items_center()
                .p_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().font_weight(FontWeight::MEDIUM).child(title))
                        .child(div().text_sm().text_color(muted).child(detail)),
                )
                .children(action)
        };
        let check = {
            let u = updater.clone();
            Button::new("update-check").small().outline().label("Check now").on_click(move |_, _, _| u.check())
        };

        match state {
            UpdateState::Idle | UpdateState::Checking => {
                line(format!("Combinet {CURRENT_VERSION}"), "Checking for updates…".into(), None).into_any_element()
            }
            UpdateState::UpToDate => line(
                format!("Combinet {CURRENT_VERSION}"),
                "You have the latest version.".into(),
                Some(check.into_any_element()),
            )
            .into_any_element(),
            UpdateState::Failed(e) => {
                line(format!("Combinet {CURRENT_VERSION}"), e, Some(check.label("Try again").into_any_element()))
                    .into_any_element()
            }
            UpdateState::Available(release) => {
                let u = updater.clone();
                line(
                    format!("Version {} is available", release.version),
                    format!("You have {CURRENT_VERSION}. Download size {}.", format_bytes(release.size as f64)),
                    Some(
                        Button::new("update-download")
                            .small()
                            .primary()
                            .label("Download")
                            .on_click(move |_, _, _| u.download())
                            .into_any_element(),
                    ),
                )
                .into_any_element()
            }
            UpdateState::Downloading { release, done, total } => {
                let pct = if total > 0 { done as f32 / total as f32 * 100.0 } else { 0.0 };
                v_flex()
                    .child(line(
                        format!("Downloading version {}", release.version),
                        format!("{} of {}", format_bytes(done as f64), format_bytes(total as f64)),
                        None,
                    ))
                    .child(div().px_3().pb_3().child(Progress::new("update-progress").value(pct)))
                    .into_any_element()
            }
            UpdateState::Ready { release, .. } => line(
                format!("Version {} is ready to install", release.version),
                "Combinet closes, installs the update and opens again.".into(),
                Some(
                    Button::new("update-install")
                        .small()
                        .primary()
                        .label("Restart and install")
                        .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
                        .into_any_element(),
                ),
            )
            .into_any_element(),
        }
    }
}

fn section(title: &'static str, muted: Hsla, border: Hsla, rows: Vec<AnyElement>) -> impl IntoElement {
    let last = rows.len().saturating_sub(1);
    v_flex()
        .gap_1p5()
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(muted).child(title))
        .child(
            v_flex().rounded_lg().border_1().border_color(border).children(
                rows.into_iter()
                    .enumerate()
                    .map(move |(i, row)| div().when(i != last, |d| d.border_b_1().border_color(border)).child(row)),
            ),
        )
}

fn row(
    id: &'static str,
    title: &'static str,
    detail: String,
    checked: bool,
    disabled: bool,
    muted: Hsla,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    h_flex()
        .gap_4()
        .items_center()
        .p_3()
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
        .into_any_element()
}

impl Render for SettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let s = self.settings.clone();
        let mode = s.mode.label();

        let startup = vec![
            row(
                "start-with-windows",
                "Start with Windows",
                "Open Combinet when you sign in.".into(),
                s.start_with_windows,
                false,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.start_with_windows = on, cx)
                }),
            ),
            row(
                "start-minimized",
                "Start minimized",
                "Wait in the system tray instead of opening on screen.".into(),
                s.start_minimized,
                !s.start_with_windows,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.start_minimized = on, cx)
                }),
            ),
            row(
                "auto-turn-on",
                "Turn on when Combinet starts",
                format!("Start combining in {mode} mode right away."),
                s.auto_turn_on,
                false,
                muted,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change(|s| s.auto_turn_on = on, cx)
                }),
            ),
        ];
        let window_rows = vec![row(
            "close-to-tray",
            "Close to the system tray",
            "The close button keeps Combinet running. Quit from the tray menu.".into(),
            s.close_to_tray,
            false,
            muted,
            cx.listener(|this, on: &bool, _, cx| {
                let on = *on;
                this.change(|s| s.close_to_tray = on, cx)
            }),
        )];
        let permissions = vec![row(
            "run-as-admin",
            "Always run as administrator",
            "Needed for Every app and Bonded. Uses a scheduled task, so Windows does not ask each time.".into(),
            s.run_as_admin,
            false,
            muted,
            cx.listener(|this, on: &bool, _, cx| {
                let on = *on;
                this.change(|s| s.run_as_admin = on, cx)
            }),
        )];
        let updates = vec![self.render_updates(cx)];

        v_flex()
            .gap_4()
            .child(section("STARTUP", muted, border, startup))
            .child(section("WINDOW", muted, border, window_rows))
            .child(section("PERMISSIONS", muted, border, permissions))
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
            .child(section("UPDATES", muted, border, updates))
    }
}
