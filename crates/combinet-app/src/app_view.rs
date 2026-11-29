//! The single Combinet window: a power switch, live totals, and one row per
//! internet connection with its own on/off switch.

use std::sync::Arc;
use std::time::Duration;

use combinet_core::{Engine, LinkHealth, LinkKind, LinkSnapshot, Mode, Priority, Snapshot, format_bytes, format_rate};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, Sizable as _, Theme, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputState},
    h_flex,
    spinner::Spinner,
    switch::Switch,
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::settings_view::SettingsPanel;
use crate::speed_view::SpeedTestPanel;

const REFRESH: Duration = Duration::from_secs(1);
/// Shortest time the switching spinner stays up.
const MIN_SPINNER: Duration = Duration::from_millis(450);
/// Window width, in text units, from which the page splits into two columns.
const WIDE_LAYOUT: f32 = 60.;
/// Width from which each connection gets its own card.
const CARD_LAYOUT: f32 = 100.;
const WIFI_SETTINGS: &str = "ms-settings:network-wifi";
const NETWORK_SETTINGS: &str = "ms-settings:network-status";

pub struct AppView {
    engine: Arc<Engine>,
    snapshot: Snapshot,
    speed_panel: Entity<SpeedTestPanel>,
    settings_panel: Entity<SettingsPanel>,
    relay_server: Entity<InputState>,
    relay_key: Entity<InputState>,
    /// A switch in progress, shown as a spinner; `None` when idle.
    switching: Option<Switching>,
    _refresh: Task<()>,
}

/// What Combinet is in the middle of doing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switching {
    On,
    Off,
    Mode,
}

impl AppView {
    pub fn new(engine: Arc<Engine>, remember_size: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if remember_size {
            // Reopen at the size the window was left at.
            cx.observe_window_bounds(window, |this, window, _| {
                if let WindowBounds::Windowed(bounds) = window.window_bounds() {
                    this.engine.note_window_size(bounds.size.width.into(), bounds.size.height.into());
                }
            })
            .detach();
        }
        let snapshot = engine.snapshot();
        let speed_panel = cx.new(|cx| SpeedTestPanel::new(engine.clone(), window, cx));
        let settings_panel = cx.new(|cx| SettingsPanel::new(engine.clone(), window, cx));
        let (server, key) = engine.relay_settings();
        let relay_server = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("relay.example.com or 203.0.113.7")
                .default_value(server)
        });
        let relay_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("64-character key from: combinet-relay genkey")
                .default_value(key)
        });
        let _refresh = cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                let alive = this.update(cx, |view, cx| {
                    view.snapshot = view.engine.snapshot();
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        // Debug builds only: --demo-switch shows the switching state without
        // touching the network, to check the animation.
        if cfg!(debug_assertions) && std::env::args().any(|a| a == "--demo-switch") {
            cx.spawn(async move |this, cx: &mut AsyncApp| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = this.update(cx, |view, cx| {
                    view.switch(
                        Switching::On,
                        |_| {
                            std::thread::sleep(Duration::from_secs(5));
                            Ok(())
                        },
                        cx,
                    )
                });
            })
            .detach();
        }
        Self {
            engine,
            snapshot,
            speed_panel,
            settings_panel,
            relay_server,
            relay_key,
            switching: None,
            _refresh,
        }
    }

    /// Run a switch off the UI thread. Setting up the network adapter takes
    /// a few seconds; the window stays responsive and shows a spinner.
    fn switch(
        &mut self,
        what: Switching,
        work: impl FnOnce(&Engine) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.switching.is_some() {
            return;
        }
        self.switching = Some(what);
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let started = std::time::Instant::now();
            let result = cx.background_executor().spawn(async move { work(&engine) }).await;
            // Keep the spinner up long enough to be seen when the work is instant.
            if let Some(rest) = MIN_SPINNER.checked_sub(started.elapsed()) {
                cx.background_executor().timer(rest).await;
            }
            let _ = this.update(cx, |view, cx| {
                if let Err(e) = result {
                    log::error!("switching failed: {e:#}");
                }
                view.switching = None;
                view.snapshot = view.engine.snapshot();
                cx.notify();
            });
        })
        .detach();
    }

    fn set_running(&mut self, on: bool, cx: &mut Context<Self>) {
        let what = if on { Switching::On } else { Switching::Off };
        self.switch(what, move |engine| if on { engine.turn_on() } else { engine.turn_off() }, cx);
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if mode == self.snapshot.mode {
            return;
        }
        if self.snapshot.running {
            // Changing mode while on restarts the connection.
            self.switch(Switching::Mode, move |engine| engine.set_mode(mode), cx);
        } else {
            if let Err(e) = self.engine.set_mode(mode) {
                log::error!("could not switch to {mode:?}: {e:#}");
            }
            self.snapshot = self.engine.snapshot();
            cx.notify();
        }
    }

    fn restart_as_admin(&mut self, _cx: &mut Context<Self>) {
        crate::handover::restart_as_admin(self.engine.clone());
    }

    fn open_relay_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let server = self.relay_server.clone();
        let key = self.relay_key.clone();
        let engine = self.engine.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let muted = cx.theme().muted_foreground;
            let (server, key, engine) = (server.clone(), key.clone(), engine.clone());
            dialog
                .title("Relay server")
                .w(dialog_width(window, 32.5))
                .child(
                    v_flex()
                        .gap_3()
                        .child(div().text_sm().text_color(muted).child(
                            "Bonded mode sends your traffic over every link to your own relay server, \
                             which joins it back into one connection. Run combinet-relay on a Linux VPS \
                             (the README has a one-line setup), then enter its address and key.",
                        ))
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Server"))
                                .child(Input::new(&server)),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Key"))
                                .child(Input::new(&key)),
                        ),
                )
                .footer(
                    h_flex().justify_end().gap_2().child(
                        Button::new("relay-save").primary().label("Save").on_click(move |_, window, cx| {
                            let s = server.read(cx).value().to_string();
                            let k = key.read(cx).value().to_string();
                            match engine.set_relay(&s, &k) {
                                Ok(()) => window.close_dialog(cx),
                                Err(e) => window.push_notification(SharedString::from(format!("{e:#}")), cx),
                            }
                        }),
                    ),
                )
        });
    }

    fn set_link_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        self.engine.set_link_enabled(id, enabled);
        self.snapshot = self.engine.snapshot();
        cx.notify();
    }

    fn cycle_priority(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(link) = self.snapshot.links.iter().find(|l| l.id == id) {
            self.engine.set_link_priority(id, link.priority.next());
            self.snapshot = self.engine.snapshot();
            cx.notify();
        }
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.engine.rescan();
        cx.notify();
    }

    fn set_sticky(&mut self, on: bool, cx: &mut Context<Self>) {
        self.engine.set_sticky_sites(on);
        self.snapshot = self.engine.snapshot();
        cx.notify();
    }

    fn render_power(&self, wide: bool, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let snap = &self.snapshot;
        let total = snap.links_connected();
        let in_use = snap.links_in_use();

        let (title, detail) = if snap.running {
            let detail = match (snap.mode, &snap.bond) {
                (Mode::Bonded, Some(bond)) => format!(
                    "Bonded through {} · {} · {} of {} links",
                    bond.relay,
                    if bond.connected { "connected" } else { "connecting…" },
                    bond.links.iter().filter(|l| l.alive).count(),
                    bond.links.len()
                ),
                (Mode::EveryApp, _) => format!(
                    "Every app · using {in_use} of {total} {}",
                    plural(total, "connection", "connections")
                ),
                _ => format!(
                    "Using {in_use} of {total} {} · proxy 127.0.0.1:{}",
                    plural(total, "connection", "connections"),
                    snap.port
                ),
            };
            ("Combined internet is on", detail)
        } else {
            (
                "Combined internet is off",
                format!(
                    "Turn on to share your traffic across {total} {}",
                    plural(total, "connection", "connections")
                ),
            )
        };

        let switching = self.switching;
        let (title, detail) = match switching {
            Some(Switching::On) => (
                "Turning on…",
                if snap.mode.needs_admin() {
                    "Setting up the network adapter. This takes a few seconds.".to_string()
                } else {
                    "Starting the combined connection.".to_string()
                },
            ),
            Some(Switching::Off) => ("Turning off…", "Putting your network settings back.".to_string()),
            Some(Switching::Mode) => ("Switching mode…", "Restarting the combined connection.".to_string()),
            None => (title, detail),
        };
        let needs_admin = snap.mode.needs_admin() && !snap.elevated;
        let needs_relay = snap.mode == Mode::Bonded && !snap.relay_configured;
        let muted = theme.muted_foreground;
        let (relay_server, _) = self.engine.relay_settings();
        let icon_color = if snap.running {
            theme.success
        } else {
            theme.muted_foreground
        };

        v_flex()
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(if switching.is_some() {
                        Spinner::new().large().color(theme.foreground).into_any_element()
                    } else {
                        Icon::new(IconName::Globe).large().text_color(icon_color).into_any_element()
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(detail),
                            ),
                    )
                    .child(
                        Switch::new("power")
                            .large()
                            .checked(match switching {
                                Some(Switching::On) => true,
                                Some(Switching::Off) => false,
                                _ => snap.running,
                            })
                            .disabled(switching.is_some() || (!snap.running && (needs_admin || needs_relay)))
                            .accessibility_label("Combine internet connections")
                            .on_change(cx.listener(|this, on: &bool, _, cx| {
                                this.set_running(*on, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .p_1()
                    .rounded_lg()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .children(Mode::ALL.map(|mode| {
                        let button = Button::new(SharedString::from(format!("mode-{mode:?}")))
                            .flex_1()
                            .label(mode.label());
                        let button = if mode == snap.mode { button.primary() } else { button.ghost() };
                        button.disabled(switching.is_some()).on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx)))
                    })),
            )
            .child(div().text_xs().text_color(muted).child(mode_hint(snap.mode)))
            .when(snap.mode == Mode::Bonded, |card| {
                card.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(if relay_server.is_empty() {
                                    "No relay server set".to_string()
                                } else {
                                    format!("Relay: {relay_server}")
                                }),
                        )
                        .child(
                            Button::new("relay-settings")
                                .small()
                                .outline()
                                .label("Relay settings…")
                                .on_click(cx.listener(|this, _, window, cx| this.open_relay_dialog(window, cx))),
                        ),
                )
            })
            .when(needs_admin, |card| {
                card.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .child("This mode adds a network adapter, which needs administrator rights."),
                        )
                        .child(
                            Button::new("elevate")
                                .small()
                                .primary()
                                .label("Restart as administrator")
                                .on_click(cx.listener(|this, _, _, cx| this.restart_as_admin(cx))),
                        ),
                )
            })
            .when(snap.running && !wide, |card| {
                card.child(
                    h_flex()
                        .flex_wrap()
                        .gap_x_4()
                        .gap_y_1()
                        .text_sm()
                        .child(stat(
                            "Download",
                            format_rate(snap.down_bps),
                            theme.muted_foreground,
                        ))
                        .child(stat(
                            "Upload",
                            format_rate(snap.up_bps),
                            theme.muted_foreground,
                        ))
                        .child(stat(
                            "Open connections",
                            snap.connections.to_string(),
                            theme.muted_foreground,
                        )),
                )
            })
    }

    fn render_link(&self, link: &LinkSnapshot, last: bool, card: bool, all_bytes: u64, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let icon = match link.kind {
            LinkKind::WiFi => IconName::Wifi,
            LinkKind::Cellular | LinkKind::PhoneUsb => IconName::Smartphone,
            LinkKind::Ethernet | LinkKind::Other => IconName::Network,
        };

        // Status is spelled out in words, not shown by color alone.
        let status = if !link.present {
            Tag::secondary().small().child("Unplugged")
        } else {
            match link.health {
                LinkHealth::NotConnected => Tag::secondary().small().child("Not connected"),
                LinkHealth::Online => Tag::success().small().child(match link.latency_ms {
                    Some(ms) => format!("Online · {ms} ms"),
                    None => "Online".to_string(),
                }),
                LinkHealth::Checking => Tag::secondary().small().child("Checking…"),
                LinkHealth::Offline => Tag::danger().small().child("No internet"),
            }
        };

        let detail = match (link.connected, link.ipv4) {
            (true, Some(ip)) => {
                let mut d = match link.signal {
                    Some(signal) => format!("{} · signal {signal}% · {ip}", link.kind.label()),
                    None => format!("{} · {ip}", link.kind.label()),
                };
                if let Some(public) = &link.public_ip {
                    d.push_str(&format!(" · internet IP {public}"));
                }
                if !link.description.is_empty() && link.description != link.name {
                    d.push_str(" · ");
                    d.push_str(&link.description);
                }
                d
            }
            _ => match link.kind {
                LinkKind::WiFi => "Wi-Fi · Join a network to use this adapter".to_string(),
                LinkKind::Ethernet => "Ethernet · Plug in a cable to use this adapter".to_string(),
                kind => format!("{} · Not connected", kind.label()),
            },
        };

        // What this link has carried since Combinet started: the proof that
        // traffic really goes over it.
        let link_bytes = link.total_down + link.total_up;
        let usage = link.connected.then(|| {
            let mut text = format!(
                "{} open {} · {} down · {} up",
                link.connections,
                plural(link.connections, "connection", "connections"),
                format_bytes(link.total_down as f64),
                format_bytes(link.total_up as f64),
            );
            if all_bytes > 0 {
                text.push_str(&format!(" · {:.0}% of all traffic", link_bytes as f64 * 100.0 / all_bytes as f64));
            }
            text
        });

        // Stacked so nothing overlaps at any width: name and status on top,
        // details under them, live speed and the priority button last.
        let muted = theme.muted_foreground;
        let indent = rems(1.75);
        let id = link.id.clone();
        let bottom: Option<AnyElement> = if link.connected {
            let id = link.id.clone();
            let button = Button::new(SharedString::from(format!("priority-{}", link.id)))
                .small()
                .label(format!("Priority: {}", link.priority.label()))
                .tooltip(match link.priority {
                    Priority::Main => "Main: carries most of the traffic. Click for Backup.",
                    Priority::Normal => "Normal: shares traffic by speed. Click for Main.",
                    Priority::Backup => "Backup: used only when the others fail, to save its data. Click for Normal.",
                })
                .on_click(cx.listener(move |this, _, _, cx| this.cycle_priority(&id, cx)));
            let button = match link.priority {
                Priority::Main => button.primary(),
                Priority::Normal => button.outline(),
                Priority::Backup => button.ghost(),
            };
            Some(
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .items_center()
                    .pl(indent)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(rems(9.))
                            .gap_3()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("↓ {}", format_rate(link.down_bps)))
                            .child(format!("↑ {}", format_rate(link.up_bps))),
                    )
                    .child(button)
                    .into_any_element(),
            )
        } else if link.kind == LinkKind::WiFi {
            Some(
                h_flex()
                    .pl(indent)
                    .child(
                        Button::new(SharedString::from(format!("connect-{}", link.id)))
                            .small()
                            .outline()
                            .label("Connect…")
                            .tooltip("Open Windows Wi-Fi settings")
                            .on_click(|_, _, cx| cx.open_url(WIFI_SETTINGS)),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        v_flex()
            .id(SharedString::from(format!("link-{}", link.id)))
            .gap_1p5()
            .px_4()
            .py_3()
            .when(card, |row| {
                row.flex_1().min_w(rems(22.)).rounded_lg().border_1().border_color(theme.border)
            })
            .when(!card && !last, |row| row.border_b_1().border_color(theme.border))
            .when(!link.enabled, |row| row.opacity(0.55))
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(div().pt_0p5().child(Icon::new(icon).text_color(muted)))
                    .child(
                        // The status tags drop to the next line when the name needs the room.
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .gap_x_2()
                            .gap_y_1()
                            .items_center()
                            .child(
                                div()
                                    .max_w_full()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(link.ssid.clone().unwrap_or_else(|| link.name.clone())),
                            )
                            .child(status)
                            .when_some(link.shared_with.clone(), |row, other| {
                                row.child(Tag::warning().small().child(format!("Same source as {other}")))
                            }),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("use-{}", link.id)))
                            .small()
                            .checked(link.enabled)
                            .accessibility_label(format!("Use {}", link.name))
                            .tooltip(if link.enabled {
                                "Stop using this connection"
                            } else {
                                "Use this connection"
                            })
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                this.set_link_enabled(&id, *on, cx);
                            })),
                    ),
            )
            .child(div().pl(indent).text_xs().text_color(muted).child(detail))
            .when_some(usage, |col, usage| col.child(div().pl(indent).text_xs().child(usage)))
            .when_some(bottom, |col, bottom| col.child(bottom))
    }

    fn render_links(&self, cards: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        if self.snapshot.links.is_empty() {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .p_6()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child("No network adapters found"),
                )
                .child(div().text_sm().text_color(theme.muted_foreground).child(
                    "Select Add connection to see how to connect Wi-Fi, Ethernet, or a phone.",
                ))
                .into_any_element();
        }

        let last = self.snapshot.links.len().saturating_sub(1);
        let all_bytes: u64 = self.snapshot.links.iter().map(|l| l.total_down + l.total_up).sum();
        let rows: Vec<AnyElement> = self
            .snapshot
            .links
            .iter()
            .enumerate()
            .map(|(i, link)| self.render_link(link, i == last, cards, all_bytes, cx).into_any_element())
            .collect();

        if cards {
            // Very wide: one card per connection, side by side.
            return h_flex().w_full().flex_wrap().items_start().gap_4().children(rows).into_any_element();
        }
        div()
            .id("links")
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .children(rows)
            .into_any_element()
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Big windows get bigger text, so the page follows the display
        // instead of sitting small in the middle of it.
        let viewport = window.viewport_size();
        let font = font_size_for(viewport);
        if cx.theme().font_size != font {
            cx.defer(move |cx| {
                Theme::global_mut(cx).font_size = font;
                cx.refresh_windows();
            });
        }
        // Layout follows the width measured in text units, so it holds at
        // any resolution and scaling.
        let columns = viewport.width / font;
        let wide = columns >= WIDE_LAYOUT;
        let cards = columns >= CARD_LAYOUT;
        let theme = cx.theme();
        let snap = &self.snapshot;
        let connected = snap.links_connected();
        let idle_wifi = snap
            .links
            .iter()
            .any(|l| l.kind == LinkKind::WiFi && !l.connected);
        let error = (!snap.running).then(|| snap.error.clone()).flatten();

        let header = h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("Combinet"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Use all your internet connections together. If one drops, the others keep you online."),
                            ),
                    )
                    .when_some(self.engine.updater().state().new_version().map(str::to_string), |row, version| {
                        let panel = self.settings_panel.clone();
                        row.child(
                            Button::new("update")
                                .small()
                                .primary()
                                .icon(IconName::Download)
                                .label(format!("Update to {version}"))
                                .on_click(move |_, window, cx| {
                                    let panel = panel.clone();
                                    window.open_dialog(cx, move |dialog, window, _| {
                                        dialog.title("Settings").w(dialog_width(window, 34.)).child(panel.clone())
                                    });
                                }),
                        )
                    })
                    .child({
                        let panel = self.settings_panel.clone();
                        Button::new("settings")
                            .small()
                            .ghost()
                            .icon(IconName::Settings)
                            .label("Settings")
                            .on_click(move |_, window, cx| {
                                let panel = panel.clone();
                                window.open_dialog(cx, move |dialog, window, _| {
                                    dialog.title("Settings").w(dialog_width(window, 34.)).child(panel.clone())
                                });
                            })
                    });
        let power_col = v_flex()
            .gap_4()
            .child(self.render_power(wide, cx))
            .when_some(error, |root, message| {
                root.child(Alert::error("start-error", message).title("Combinet could not turn on"))
            })
            .when(connected <= 1, |root| {
                root.child(Alert::info(
                    "one-link",
                    if idle_wifi {
                        "Only one connection is online. Join a Wi-Fi network (a phone hotspot works too) or turn on USB tethering to combine them."
                    } else {
                        "Only one connection is online. Select Add connection to see how to add a phone, Wi-Fi, or Ethernet."
                    },
                ))
            });
        let links_col = v_flex()
            .gap_4()
            .when(wide, |col| {
                let muted = theme.muted_foreground;
                let border = theme.border;
                col.child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .child(tile("Download", format_rate(snap.down_bps), muted, border))
                        .child(tile("Upload", format_rate(snap.up_bps), muted, border))
                        .child(tile("Open connections", snap.connections.to_string(), muted, border))
                        .child(tile(
                            "Connections in use",
                            format!("{} of {}", if snap.running { snap.links_in_use() } else { 0 }, connected),
                            muted,
                            border,
                        )),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(rems(10.))
                            .gap_2()
                            .items_center()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Connections"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("{} online", snap.links_online())),
                            ),
                    )
                    .child(
                        Button::new("scan")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .tooltip("Scan for connections now")
                            .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                    )
                    .child({
                        let panel = self.speed_panel.clone();
                        Button::new("speed")
                            .small()
                            .outline()
                            .icon(IconName::Gauge)
                            .label("Speed test")
                            .on_click(move |_, window, cx| {
                                let panel = panel.clone();
                                window.open_dialog(cx, move |dialog, window, _| {
                                    dialog.title("Speed test").w(dialog_width(window, 36.)).child(panel.clone())
                                });
                            })
                    })
                    .child(
                        Button::new("add")
                            .small()
                            .outline()
                            .icon(IconName::Plus)
                            .label("Add connection")
                            .on_click(|_, window, cx| open_add_dialog(window, cx)),
                    ),
            )
            .child(self.render_links(cards, cx))
            .child(
                Checkbox::new("sticky")
                    .checked(snap.sticky_sites)
                    .label("Keep each website on one connection (turn off for faster downloads)")
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.set_sticky(*on, cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(match snap.mode {
                        Mode::Proxy => "Browsers and apps that follow Windows proxy settings use Combinet. Each connection travels over one link, so downloads and pages that open many connections get the most speed.",
                        Mode::EveryApp => "Every app goes through Combinet and all sources work together. A single download or video stream rides one source at a time and moves to another if that one drops. To make even one download use every source, use Bonded mode.",
                        Mode::Bonded => "Packets from every app are spread over all links to your relay and joined back together there, so even one download uses every link. Only IPv4 is carried.",
                    }),
            );

        let body = if wide {
            h_flex()
                .w_full()
                .items_start()
                .gap_6()
                .child(power_col.flex_none().w(relative(0.38)).min_w(rems(24.)).max_w(rems(46.)))
                .child(links_col.flex_1().min_w_0())
        } else {
            v_flex().gap_4().child(power_col).child(links_col)
        };
        let page = v_flex()
            .w_full()
            .gap_4()
            .map(|page| {
                if wide {
                    page.px_8().py_6().gap_5()
                } else {
                    page.max_w(rems(47.5)).mx_auto().p_5()
                }
            })
            .child(header)
            .child(body);

        div()
            .id("page")
            .size_full()
            .overflow_y_scroll()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(page)
    }
}

/// Explains how to bring another internet source online. Windows owns the
/// connections themselves; Combinet picks them up automatically once they work.
fn open_add_dialog(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, window, cx| {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        dialog
            .title("Add an internet connection")
            .w(dialog_width(window, 31.))
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("Connect it in Windows and it appears in Combinet within a few seconds."),
                    )
                    .child(source_option(
                        IconName::Smartphone,
                        "Phone over USB",
                        "Plug your phone in with a USB cable, then turn on USB tethering. Android: Settings › Network & internet › Hotspot & tethering › USB tethering. iPhone: turn on Personal Hotspot (needs the Apple Devices app).",
                        None,
                        muted,
                        border,
                    ))
                    .child(source_option(
                        IconName::Wifi,
                        "Wi-Fi network",
                        "Join a Wi-Fi network, including a phone's hotspot. Each Wi-Fi adapter joins one network, so add a USB Wi-Fi adapter to use a second Wi-Fi network.",
                        Some(("open-wifi", "Open Wi-Fi settings", WIFI_SETTINGS)),
                        muted,
                        border,
                    ))
                    .child(source_option(
                        IconName::Network,
                        "Ethernet",
                        "Plug in a network cable, or a USB Ethernet adapter connected to another router.",
                        Some(("open-network", "Open network settings", NETWORK_SETTINGS)),
                        muted,
                        border,
                    )),
            )
            .footer(
                h_flex().justify_end().child(
                    Button::new("add-done")
                        .primary()
                        .label("Done")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

fn source_option(
    icon: IconName,
    title: &'static str,
    body: &'static str,
    action: Option<(&'static str, &'static str, &'static str)>,
    muted: Hsla,
    border: Hsla,
) -> impl IntoElement {
    h_flex()
        .gap_3()
        .items_start()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .child(Icon::new(icon).text_color(muted))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_sm().text_color(muted).child(body))
                .when_some(action, |col, (id, label, url)| {
                    col.child(
                        h_flex().pt_1().child(
                            Button::new(id)
                                .small()
                                .outline()
                                .label(label)
                                .on_click(move |_, _, cx| cx.open_url(url)),
                        ),
                    )
                }),
        )
}

fn mode_hint(mode: Mode) -> &'static str {
    match mode {
        Mode::Proxy => "Browsers and apps that use Windows proxy settings. All your internet sources are used at the same time. No admin rights needed.",
        Mode::EveryApp => "Every app on this PC, games included. All your internet sources are used at the same time, with traffic spread across them. No server needed.",
        Mode::Bonded => "One combined internet: every app, even a single download, uses all links at once through your relay server.",
    }
}

/// Text size for a window: 16px up to 1600x820, growing with the window to
/// 26px on the largest displays.
fn font_size_for(viewport: Size<Pixels>) -> Pixels {
    let scale = (viewport.width / px(1600.)).min(viewport.height / px(820.)).clamp(1.0, 1.6);
    px((16. * scale).round())
}

/// A dialog width in text units that never exceeds the window.
fn dialog_width(window: &Window, width_rems: f32) -> Pixels {
    (window.rem_size() * width_rems).min(window.viewport_size().width - px(32.))
}

fn tile(label: &'static str, value: String, muted: Hsla, border: Hsla) -> impl IntoElement {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .child(div().text_xs().text_color(muted).truncate().child(label))
        .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).truncate().child(value))
}

fn stat(label: &'static str, value: String, muted: Hsla) -> impl IntoElement {
    h_flex()
        .gap_1()
        .child(div().text_color(muted).child(label))
        .child(div().font_weight(FontWeight::MEDIUM).child(value))
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}
