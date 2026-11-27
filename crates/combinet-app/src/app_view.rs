//! The single Combinet window: a power switch, live totals, and one row per
//! internet connection with its own on/off switch.

use std::sync::Arc;
use std::time::Duration;

use combinet_core::{Engine, LinkHealth, LinkKind, LinkSnapshot, Snapshot, format_rate};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable as _, alert::Alert, checkbox::Checkbox, h_flex, switch::Switch,
    tag::Tag, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const REFRESH: Duration = Duration::from_secs(1);

pub struct AppView {
    engine: Arc<Engine>,
    snapshot: Snapshot,
    _refresh: Task<()>,
}

impl AppView {
    pub fn new(engine: Arc<Engine>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let snapshot = engine.snapshot();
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
        Self { engine, snapshot, _refresh }
    }

    fn set_running(&mut self, on: bool, cx: &mut Context<Self>) {
        let result = if on { self.engine.turn_on() } else { self.engine.turn_off() };
        if let Err(e) = result {
            log::error!("could not switch Combinet {}: {e:#}", if on { "on" } else { "off" });
        }
        self.snapshot = self.engine.snapshot();
        cx.notify();
    }

    fn set_link_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        self.engine.set_link_enabled(id, enabled);
        self.snapshot = self.engine.snapshot();
        cx.notify();
    }

    fn set_sticky(&mut self, on: bool, cx: &mut Context<Self>) {
        self.engine.set_sticky_sites(on);
        self.snapshot = self.engine.snapshot();
        cx.notify();
    }

    fn render_power(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let snap = &self.snapshot;
        let total = snap.links.iter().filter(|l| l.present).count();
        let in_use = snap.links_in_use();

        let (title, detail) = if snap.running {
            (
                "Combined internet is on",
                format!(
                    "Using {in_use} of {total} {} · proxy 127.0.0.1:{}",
                    plural(total, "connection", "connections"),
                    snap.port
                ),
            )
        } else {
            (
                "Combined internet is off",
                format!(
                    "Turn on to share your traffic across {total} {}",
                    plural(total, "connection", "connections")
                ),
            )
        };

        let icon_color = if snap.running { theme.success } else { theme.muted_foreground };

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
                    .child(Icon::new(IconName::Globe).large().text_color(icon_color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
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
                            .checked(snap.running)
                            .accessibility_label("Combine internet connections")
                            .on_change(cx.listener(|this, on: &bool, _, cx| {
                                this.set_running(*on, cx);
                            })),
                    ),
            )
            .when(snap.running, |card| {
                card.child(
                    h_flex()
                        .gap_4()
                        .text_sm()
                        .child(stat("Download", format_rate(snap.down_bps), theme.muted_foreground))
                        .child(stat("Upload", format_rate(snap.up_bps), theme.muted_foreground))
                        .child(stat(
                            "Open connections",
                            snap.connections.to_string(),
                            theme.muted_foreground,
                        )),
                )
            })
    }

    fn render_link(&self, link: &LinkSnapshot, last: bool, cx: &Context<Self>) -> impl IntoElement {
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
                LinkHealth::Online => Tag::success().small().child(match link.latency_ms {
                    Some(ms) => format!("Online · {ms} ms"),
                    None => "Online".to_string(),
                }),
                LinkHealth::Checking => Tag::secondary().small().child("Checking…"),
                LinkHealth::Offline => Tag::danger().small().child("No internet"),
            }
        };

        let mut detail = format!("{} · {}", link.kind.label(), link.ipv4);
        if !link.description.is_empty() && link.description != link.name {
            detail.push_str(" · ");
            detail.push_str(&link.description);
        }

        let id = link.id.clone();
        h_flex()
            .id(SharedString::from(format!("link-{}", link.id)))
            .gap_3()
            .px_4()
            .py_3()
            .items_center()
            .when(!last, |row| row.border_b_1().border_color(theme.border))
            .when(!link.enabled, |row| row.opacity(0.55))
            .child(Icon::new(icon).text_color(theme.muted_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().font_weight(FontWeight::MEDIUM).truncate().child(link.name.clone()))
                            .child(status),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(detail),
                    ),
            )
            .child(
                v_flex()
                    .w(px(96.))
                    .items_end()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("↓ {}", format_rate(link.down_bps)))
                    .child(format!("↑ {}", format_rate(link.up_bps))),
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
            )
    }

    fn render_links(&self, cx: &Context<Self>) -> AnyElement {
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
                .child(div().font_weight(FontWeight::MEDIUM).child("No internet connections found"))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Connect Wi-Fi, Ethernet, or a phone over USB tethering. They appear here automatically."),
                )
                .into_any_element();
        }

        let last = self.snapshot.links.len().saturating_sub(1);
        let rows: Vec<AnyElement> = self
            .snapshot
            .links
            .iter()
            .enumerate()
            .map(|(i, link)| self.render_link(link, i == last, cx).into_any_element())
            .collect();

        div()
            .id("links")
            .min_h_0()
            .overflow_y_scroll()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .children(rows)
            .into_any_element()
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let snap = &self.snapshot;
        let present = snap.links.iter().filter(|l| l.present).count();
        let error = (!snap.running).then(|| snap.error.clone()).flatten();

        v_flex()
            .size_full()
            .p_5()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("Combinet"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Use all your internet connections together. If one drops, the others keep you online."),
                    ),
            )
            .child(self.render_power(cx))
            .when_some(error, |root, message| {
                root.child(Alert::error("start-error", message).title("Combinet could not turn on"))
            })
            .when(present == 1, |root| {
                root.child(Alert::info(
                    "one-link",
                    "Only one connection is available. Connect another (a phone over USB, a second Wi-Fi adapter, or Ethernet) to combine them.",
                ))
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Connections"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{} online", snap.links.iter().filter(|l| l.present && l.health == LinkHealth::Online).count())),
                    ),
            )
            .child(self.render_links(cx))
            .child(div().flex_1())
            .child(
                Checkbox::new("sticky")
                    .checked(snap.sticky_sites)
                    .label("Keep each website on one connection")
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.set_sticky(*on, cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Browsers and apps that follow Windows proxy settings use Combinet. Each connection to a website travels over one link, so downloads and pages that open many connections get the most speed. Games and apps that ignore proxy settings use your normal connection."),
            )
    }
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
