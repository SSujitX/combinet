//! Speed test panel, shown in a dialog: pick a server and a file size, then
//! every online connection downloads from it at once.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use combinet_core::{
    Engine, LinkKind, LinkSnapshot, LinkTestStatus, SERVERS, SpeedTestSnapshot, TestSize, format_bytes,
    format_mbps,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IndexPath,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    progress::Progress,
    select::{Select, SelectEvent, SelectState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const REFRESH: Duration = Duration::from_millis(400);
/// 1 GB: the test is time-limited, so a big file keeps fast links busy.
const DEFAULT_SIZE: usize = 2;

/// OVHcloud Singapore is selected when the panel opens.
fn default_server() -> usize {
    SERVERS
        .iter()
        .position(|s| s.provider == "OVHcloud" && s.city == "Singapore")
        .unwrap_or(0)
}

type Choices = Vec<SharedString>;

/// A connected link the user can include in a test.
#[derive(Clone, PartialEq)]
struct TestLink {
    id: String,
    label: String,
    kind: LinkKind,
}

fn testable_links(links: &[LinkSnapshot]) -> Vec<TestLink> {
    links
        .iter()
        .filter(|l| l.connected)
        .map(|l| TestLink {
            id: l.id.clone(),
            label: l.ssid.clone().unwrap_or_else(|| l.name.clone()),
            kind: l.kind,
        })
        .collect()
}

pub fn kind_icon(kind: LinkKind) -> IconName {
    match kind {
        LinkKind::WiFi => IconName::Wifi,
        LinkKind::Cellular | LinkKind::PhoneUsb => IconName::Smartphone,
        LinkKind::Ethernet | LinkKind::Other => IconName::Network,
    }
}

pub struct SpeedTestPanel {
    engine: Arc<Engine>,
    server_select: Entity<SelectState<Choices>>,
    size_select: Entity<SelectState<Choices>>,
    server: usize,
    size: TestSize,
    result: Option<SpeedTestSnapshot>,
    /// Connected links, refreshed while the panel is alive.
    links: Vec<TestLink>,
    /// Links the user unticked. New links start ticked.
    excluded: HashSet<String>,
    _refresh: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl SpeedTestPanel {
    pub fn new(engine: Arc<Engine>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let servers: Choices = SERVERS.iter().map(|s| s.label().into()).collect();
        let sizes: Choices = TestSize::ALL.iter().map(|s| s.label().into()).collect();

        let server_select = cx.new(|cx| {
            SelectState::new(servers.clone(), Some(IndexPath::new(default_server())), window, cx).searchable(true)
        });
        let size_select =
            cx.new(|cx| SelectState::new(sizes.clone(), Some(IndexPath::new(DEFAULT_SIZE)), window, cx));

        let subscriptions = vec![
            cx.subscribe_in(&server_select, window, move |this, _, event: &SelectEvent<Choices>, _, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    if let Some(i) = servers.iter().position(|s| s == value) {
                        this.server = i;
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&size_select, window, move |this, _, event: &SelectEvent<Choices>, _, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    if let Some(i) = sizes.iter().position(|s| s == value) {
                        this.size = TestSize::ALL[i];
                        cx.notify();
                    }
                }
            }),
        ];

        let _refresh = cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                let alive = this.update(cx, |panel, cx| {
                    let links = testable_links(&panel.engine.snapshot().links);
                    if links != panel.links {
                        panel.links = links;
                        cx.notify();
                    }
                    let latest = panel.engine.speed_test();
                    let changed = match (&latest, &panel.result) {
                        (Some(new), Some(old)) => new.running || old.running,
                        (None, None) => false,
                        _ => true,
                    };
                    if changed {
                        panel.result = latest;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        Self {
            links: testable_links(&engine.snapshot().links),
            excluded: HashSet::new(),
            result: engine.speed_test(),
            engine,
            server_select,
            size_select,
            server: default_server(),
            size: TestSize::ALL[DEFAULT_SIZE],
            _refresh,
            _subscriptions: subscriptions,
        }
    }

    fn running(&self) -> bool {
        self.result.as_ref().is_some_and(|r| r.running)
    }

    fn selected(&self) -> Vec<String> {
        self.links
            .iter()
            .filter(|l| !self.excluded.contains(&l.id))
            .map(|l| l.id.clone())
            .collect()
    }

    fn set_included(&mut self, id: &str, included: bool, cx: &mut Context<Self>) {
        if included {
            self.excluded.remove(id);
        } else {
            self.excluded.insert(id.to_string());
        }
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected();
        if selected.is_empty() {
            return;
        }
        self.engine
            .start_speed_test(SERVERS[self.server], self.size, Some(&selected));
        self.result = self.engine.speed_test();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.engine.stop_speed_test();
        cx.notify();
    }

    fn render_result(&self, result: &SpeedTestSnapshot, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let danger = theme.danger;

        let summary = format!(
            "{} · {} · {:.0} s · {} downloaded",
            result.server,
            result.size.label(),
            result.elapsed.as_secs_f32(),
            format_bytes(result.total_bytes as f64)
        );
        let combined_label = if result.links.len() > 1 {
            format!("Combined download · {} connections", result.links.len())
        } else {
            "Download".to_string()
        };

        let last = result.links.len().saturating_sub(1);
        let rows: Vec<AnyElement> = result
            .links
            .iter()
            .enumerate()
            .map(|(i, link)| {
                let icon = kind_icon(link.kind);
                let (value, failed) = match &link.status {
                    LinkTestStatus::Connecting => ("Connecting…".to_string(), false),
                    LinkTestStatus::Failed(e) => (format!("Failed: {e}"), true),
                    _ => (format_mbps(link.bps), false),
                };
                h_flex()
                    .id(SharedString::from(format!("speed-{}", link.id)))
                    .gap_3()
                    .px_3()
                    .py_2()
                    .items_center()
                    .when(i != last, |row| row.border_b_1().border_color(border))
                    .child(Icon::new(icon).text_color(muted))
                    .child(div().flex_1().min_w_0().truncate().child(link.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(match link.ping_ms {
                                Some(ms) => format!("{ms} ms"),
                                None => "—".to_string(),
                            }),
                    )
                    .child(
                        div()
                            .w(rems(9.5))
                            .flex()
                            .justify_end()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .when(failed, |d| d.text_color(danger).text_xs())
                            .child(value),
                    )
                    .into_any_element()
            })
            .collect();

        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().text_color(muted).child(combined_label))
                    .child(
                        div()
                            .text_3xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format_mbps(result.total_bps)),
                    )
                    .child(div().text_xs().text_color(muted).child(summary)),
            )
            .when(result.running, |col| {
                col.child(Progress::new("speed-progress").value(result.progress() * 100.0))
            })
            .when_some(result.error.clone(), |col, e| {
                col.child(Alert::error("speed-error", e))
            })
            .when(!rows.is_empty(), |col| {
                col.child(
                    div()
                        .rounded_lg()
                        .border_1()
                        .border_color(border)
                        .children(rows),
                )
            })
    }
}

impl Render for SpeedTestPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let running = self.running();

        let action = if running {
            Button::new("speed-stop")
                .outline()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("speed-start")
                .primary()
                .disabled(self.selected().is_empty())
                .icon(IconName::Gauge)
                .label(if self.result.is_some() { "Test again" } else { "Start test" })
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };

        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Select::new(&self.server_select)
                                .accessibility_label("Test server")
                                .search_placeholder("Search servers")
                                .disabled(running),
                        ),
                    )
                    .child(
                        div().w(rems(6.5)).child(
                            Select::new(&self.size_select)
                                .accessibility_label("Test file size")
                                .disabled(running),
                        ),
                    )
                    .child(action),
            )
            .child(
                h_flex()
                    .gap_4()
                    .flex_wrap()
                    .items_center()
                    .child(div().text_sm().text_color(muted).child("Test over"))
                    .when(self.links.is_empty(), |row| {
                        row.child(div().text_sm().child("No connection is connected"))
                    })
                    .children(self.links.iter().map(|link| {
                        let id = link.id.clone();
                        Checkbox::new(SharedString::from(format!("test-{}", link.id)))
                            .label(link.label.clone())
                            .checked(!self.excluded.contains(&link.id))
                            .disabled(running)
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                this.set_included(&id, *on, cx);
                            }))
                    })),
            )
            .map(|col| match &self.result {
                Some(result) => col.child(self.render_result(result, cx)),
                None => col.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child("Pick a server near you and the connections to test. Ticked connections download at the same time, so you see each one's speed and the combined total. Tick one to test it alone."),
                ),
            })
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Each test runs for up to 15 seconds with 4 downloads per connection. On mobile data, pick 10 MB to limit how much data it uses."),
            )
    }
}
