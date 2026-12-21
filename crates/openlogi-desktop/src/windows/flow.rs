//! The Flow window: where this computer sits among its peers, which devices
//! follow the pointer to each one, Flow 2.0 edge guards, keyboard KVM, file
//! transfer controls, Wake-on-LAN, and live transfer status.
//!
//! Every change goes through [`AppState`]'s `commit_flow_*` methods into
//! `[flow]`; each peer's link state comes from the agent's snapshot. A new
//! peer is paired from the Add Computer dialog.

mod arrangement;
mod inspector;
mod pairing;
#[cfg(test)]
mod tests;

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Size, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rgb,
};
use gpui_kit::component::Selectable as _;
use gpui_kit::component::{
    Icon, IconName, Sizable as _,
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
    radio::{Radio, RadioGroup},
    v_flex,
};
use openlogi_core::config::{FlowConfig, FlowEdge, FlowPeerName};
use openlogi_ipc::{FlowDisplayRect, FlowLinkState, FlowPlatform, FlowTransferProgress};

use crate::state::{
    AppState, FlowDeviceRow, FlowHealth, FlowHost, FlowIssue, FlowReadiness, StateEvent,
};
use crate::ui::components::{Toggle, localize_placeholder};
use crate::ui::theme::{self, Palette, Typography as _};
use crate::windows::{self, AuxWindow};

/// Open the Flow window, or focus it when it is already open.
pub fn open(cx: &mut App) {
    windows::open_or_focus(
        |reg| &mut reg.flow,
        window_title(),
        Size::new(px(1080.), px(700.)),
        FlowView::new,
        cx,
    );
}

/// The window's native title - one definition for open and the live-language
/// retitle ([`windows::retitle_open`]), so the two cannot drift.
pub(crate) fn window_title() -> SharedString {
    tr!("flow.title")
}

/// What one render of the window shows, read from [`AppState`] once.
struct FlowModel {
    config: FlowConfig,
    readiness: FlowReadiness,
    devices: Vec<FlowDeviceRow>,
    peers: Vec<PeerModel>,
    local_displays: Vec<FlowDisplayRect>,
    active_transfer: Option<FlowTransferProgress>,
}

struct PeerModel {
    name: FlowPeerName,
    /// Every edge that leads to the peer; solved from 2D topology when present,
    /// falling back to `[flow.layout]`.
    edges: Vec<FlowEdge>,
    link: Option<FlowLinkState>,
    /// The agent arms this peer's edge: connected, with a device to hand over.
    armed: bool,
    machine_name: Option<String>,
    platform: FlowPlatform,
    displays: Vec<FlowDisplayRect>,
    mac_address: Option<String>,
    flow_enabled_on_peer: Option<bool>,
    kvm_active: bool,
}

impl FlowModel {
    fn read(state: &AppState) -> Self {
        let config = state.flow_config().clone();
        let effective_layout = config.effective_layout();
        let readiness = state.flow_readiness();
        let peers = config
            .peers()
            .iter()
            .map(|peer| {
                let status = state.flow_peer_status(peer.name.as_str());
                let mac_address = peer
                    .mac_address
                    .clone()
                    .or_else(|| status.and_then(|s| s.mac_address.clone()));
                PeerModel {
                    name: peer.name.clone(),
                    edges: effective_layout
                        .iter()
                        .filter(|layout| layout.peer == peer.name)
                        .map(|layout| layout.edge)
                        .collect(),
                    link: status.map(|s| s.state),
                    armed: config.enabled
                        && readiness.routes.iter().any(|route| route.peer == peer.name),
                    machine_name: status.and_then(|s| s.machine_name.clone()),
                    platform: status.map_or(FlowPlatform::Unknown, |s| s.platform),
                    displays: status.map_or_else(Vec::new, |s| s.displays.clone()),
                    mac_address,
                    flow_enabled_on_peer: status.and_then(|s| s.flow_enabled_on_peer),
                    kvm_active: status.is_some_and(|s| s.kvm_active),
                }
            })
            .collect();
        Self {
            devices: state.flow_devices(),
            local_displays: state.flow_local_displays().to_vec(),
            active_transfer: state.flow_active_transfer().cloned(),
            config,
            readiness,
            peers,
        }
    }

    fn peer(&self, name: &FlowPeerName) -> Option<&PeerModel> {
        self.peers.iter().find(|peer| &peer.name == name)
    }
}

/// Standalone Flow window root view.
pub struct FlowView {
    focus_handle: FocusHandle,
    /// The computer the inspector shows.
    selected: FlowHost,
    /// The Add Computer dialog's form, while the dialog is open.
    pairing: Option<Entity<pairing::PairingForm>>,
    pub(super) excluded_app_input: Entity<InputState>,
    pub(super) receive_dir_input: Entity<InputState>,
    pub(super) peer_mac_input: Entity<InputState>,
    synced_receive_dir: Option<String>,
    synced_peer_mac: Option<(FlowPeerName, Option<String>)>,
    pub(super) peer_mac_invalid: bool,
    pub(super) reset_armed: bool,
    appearance_obs: Option<Subscription>,
    #[expect(dead_code, reason = "held to repaint on Flow and agent changes")]
    state_obs: Subscription,
    #[expect(dead_code, reason = "held to stop pairing when the window goes")]
    release_obs: Subscription,
    #[expect(dead_code, reason = "held for Enter-to-submit on Flow 2.0 text inputs")]
    input_obs: Vec<Subscription>,
}

impl FlowView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let excluded_app_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("flow.excluded_apps_placeholder"))
        });
        let receive_dir_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("flow.receive_directory_default"))
        });
        let peer_mac_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("flow.mac_address_placeholder"))
        });

        let sub_excluded = cx.subscribe_in(
            &excluded_app_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_excluded_app(window, cx);
                }
            },
        );
        let sub_receive = cx.subscribe_in(
            &receive_dir_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_receive_dir(cx);
                }
            },
        );
        let sub_mac = cx.subscribe_in(
            &peer_mac_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.peer_mac_invalid {
                        this.peer_mac_invalid = false;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_peer_mac(window, cx);
                }
                _ => {}
            },
        );

        let state_obs = cx.subscribe_in(
            &AppState::global(cx),
            window,
            |this, _, event: &StateEvent, window, cx| {
                if matches!(event, StateEvent::FlowChanged) {
                    this.follow_pairing(window, cx);
                }
                if matches!(
                    event,
                    StateEvent::FlowChanged
                        | StateEvent::AgentChanged
                        | StateEvent::InventoryChanged
                        | StateEvent::SettingsChanged
                ) {
                    cx.notify();
                }
            },
        );
        // Pairing is open only while its dialog is; the window closing takes
        // the dialog with it.
        let release_obs = cx.on_release(Self::end_pairing);
        Self {
            focus_handle,
            selected: FlowHost::This,
            pairing: None,
            excluded_app_input,
            receive_dir_input,
            peer_mac_input,
            synced_receive_dir: None,
            synced_peer_mac: None,
            peer_mac_invalid: false,
            reset_armed: false,
            appearance_obs: None,
            state_obs,
            release_obs,
            input_obs: vec![sub_excluded, sub_receive, sub_mac],
        }
    }

    pub(super) fn select(&mut self, host: FlowHost, cx: &mut Context<Self>) {
        if self.selected != host {
            self.selected = host;
            self.peer_mac_invalid = false;
            cx.notify();
        }
    }

    pub(super) fn submit_excluded_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.excluded_app_input.read(cx).value().to_string();
        if raw.trim().is_empty() {
            return;
        }
        self.excluded_app_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        AppState::apply(cx, |state| state.commit_flow_add_excluded_app(&raw));
    }

    pub(super) fn submit_receive_dir(&mut self, cx: &mut Context<Self>) {
        let raw = self.receive_dir_input.read(cx).value().to_string();
        let next = (!raw.trim().is_empty()).then(|| raw.trim().to_owned());
        self.synced_receive_dir.clone_from(&next);
        AppState::apply(cx, |state| state.commit_flow_receive_directory(next));
    }

    pub(super) fn reset_receive_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.synced_receive_dir = None;
        self.receive_dir_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        AppState::apply(cx, |state| state.commit_flow_receive_directory(None));
    }

    pub(super) fn submit_peer_mac(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let FlowHost::Peer(peer) = self.selected.clone() else {
            return;
        };
        let raw = self.peer_mac_input.read(cx).value().to_string();
        let mut invalid = false;
        let mut saved_value: Option<String> = None;
        AppState::update(cx, |state, cx| {
            match state.commit_flow_peer_mac(&peer, Some(&raw)) {
                Ok(events) => {
                    saved_value = state
                        .flow_config()
                        .peer(peer.as_str())
                        .and_then(|p| p.mac_address.clone());
                    events.emit(cx);
                }
                Err(_) => {
                    invalid = true;
                }
            }
        });
        self.peer_mac_invalid = invalid;
        if !invalid {
            let formatted = saved_value.clone().unwrap_or_default();
            self.synced_peer_mac = Some((peer, saved_value));
            self.peer_mac_input
                .update(cx, |input, cx| input.set_value(formatted, window, cx));
        }
        cx.notify();
    }

    pub(super) fn clear_peer_mac(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let FlowHost::Peer(peer) = self.selected.clone() else {
            return;
        };
        self.peer_mac_invalid = false;
        self.synced_peer_mac = Some((peer.clone(), None));
        self.peer_mac_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        AppState::update(cx, |state, cx| {
            if let Ok(events) = state.commit_flow_peer_mac(&peer, None) {
                events.emit(cx);
            }
        });
        cx.notify();
    }

    fn sync_inputs(&mut self, model: &FlowModel, window: &mut Window, cx: &mut Context<Self>) {
        localize_placeholder(
            &self.excluded_app_input,
            tr!("flow.excluded_apps_placeholder"),
            window,
            cx,
        );
        localize_placeholder(
            &self.receive_dir_input,
            tr!("flow.receive_directory_default"),
            window,
            cx,
        );
        localize_placeholder(
            &self.peer_mac_input,
            tr!("flow.mac_address_placeholder"),
            window,
            cx,
        );

        if self.synced_receive_dir != model.config.receive_directory {
            self.synced_receive_dir
                .clone_from(&model.config.receive_directory);
            let value = model
                .config
                .receive_directory
                .clone()
                .unwrap_or_default();
            self.receive_dir_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }

        if let FlowHost::Peer(name) = &self.selected
            && let Some(peer) = model.peer(name)
        {
            let target = (peer.name.clone(), peer.mac_address.clone());
            if self.synced_peer_mac.as_ref() != Some(&target) {
                let text = peer.mac_address.clone().unwrap_or_default();
                self.synced_peer_mac = Some(target);
                self.peer_mac_invalid = false;
                self.peer_mac_input
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
    }
}

impl AuxWindow for FlowView {
    fn set_appearance_obs(&mut self, sub: Subscription) {
        self.appearance_obs = Some(sub);
    }
}

impl Render for FlowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::apply_ui_scale(window, cx);
        let pal = theme::palette(cx);
        let model = AppState::try_read(cx).map(FlowModel::read);
        // A forgotten peer cannot stay selected.
        if let (FlowHost::Peer(name), Some(model)) = (&self.selected, &model)
            && model.peer(name).is_none()
        {
            self.selected = FlowHost::This;
        }
        if let Some(ref model) = model {
            self.sync_inputs(model, window, cx);
        }

        let canvas_bg = theme::window_canvas_bg(window, pal);
        let ui_font = theme::active_ui_font(cx);

        v_flex()
            .size_full()
            .font_family(ui_font)
            .bg(canvas_bg)
            .text_color(pal.text_primary)
            .track_focus(&self.focus_handle)
            .when(windows::needs_client_titlebar(window), |this| {
                this.child(windows::aux_title_bar(window_title(), cx))
            })
            .when_some(model, |this, model| {
                let selected = self.selected.clone();
                let inspector_el = inspector::panel(self, &model, &selected, pal, window, cx);
                this.child(toolbar(&model, pal, cx)).child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .items_stretch()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(arrangement::canvas(&model, &selected, pal, cx))
                                .child(footer(&model, pal)),
                        )
                        .child(inspector_el),
                )
            })
    }
}

/// The switch that turns Flow on, its status in one line, auto-channel
/// discovery, and the way to add another computer.
fn toolbar(model: &FlowModel, pal: Palette, cx: &Context<FlowView>) -> impl IntoElement {
    h_flex()
        .flex_none()
        .h(px(theme::HEADER_H))
        .px(theme::SCREEN_PAD.rems())
        .gap_3()
        .items_center()
        .border_b_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            div().debug_selector(|| "flow-enabled".into()).child(
                Toggle::new("flow-enabled")
                    .selected(model.config.enabled)
                    .label(tr!("flow.enable"))
                    .on_change(|enabled, _, cx| {
                        let enabled = *enabled;
                        AppState::apply(cx, |state| state.commit_flow_enabled(enabled));
                    }),
            ),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .text_caption()
                .text_color(pal.text_muted)
                .debug_selector(|| "flow-status".into())
                .when_some(health_color(model.readiness.health), |row, color| {
                    row.child(dot(color, false))
                })
                .child(status_text(&model.readiness)),
        )
        .child(div().flex_1())
        .child(
            Button::new("flow-auto-channels")
                .outline()
                .icon(IconName::Loader)
                .label(tr!("flow.auto_detect_channels"))
                .debug_selector(|| "flow-auto-channels".into())
                .on_click(|_, _, cx| {
                    AppState::apply(cx, AppState::auto_detect_flow_channels);
                }),
        )
        .child(
            Button::new("flow-add")
                .outline()
                .icon(IconName::Plus)
                .label(tr!("flow.add"))
                .debug_selector(|| "flow-add".into())
                .on_click(cx.listener(|this, _, window, cx| this.open_pairing(window, cx))),
        )
}

/// Active file-transfer banner, readiness summary, trigger choice, and
/// clipboard sync toggle under the arrangement.
fn footer(model: &FlowModel, pal: Palette) -> impl IntoElement {
    let require_modifier = model.config.require_modifier;
    let clipboard_sync = model.config.clipboard_sync;
    v_flex()
        .flex_none()
        .px(theme::SCREEN_PAD.rems())
        .py_3()
        .gap_3()
        .border_t_1()
        .border_color(pal.border)
        .when_some(model.active_transfer.as_ref(), |footer, progress| {
            footer.child(transfer_banner(progress, pal))
        })
        // With no peer the arrangement's empty state already says so.
        .when(model.readiness.health != FlowHealth::NoPeers, |footer| {
            footer.child(summary(&model.readiness, pal))
        })
        .child(
            h_flex()
                .flex_wrap()
                .gap_4()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_4()
                        .items_center()
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("flow.trigger")),
                        )
                        .child(
                            RadioGroup::horizontal("flow-trigger")
                                .child(
                                    Radio::new("flow-trigger-edge")
                                        .label(tr!("flow.trigger_edge"))
                                        .debug_selector(|| "flow-trigger-edge".into()),
                                )
                                .child(
                                    Radio::new("flow-trigger-modifier")
                                        .label(tr!("flow.trigger_modifier"))
                                        .debug_selector(|| "flow-trigger-modifier".into()),
                                )
                                .selected_index(Some(usize::from(require_modifier)))
                                .on_change(|index, _, cx| {
                                    let required = *index == 1;
                                    AppState::apply(cx, |state| {
                                        state.commit_flow_require_modifier(required)
                                    });
                                }),
                        ),
                )
                .child(
                    div().debug_selector(|| "flow-clipboard-sync".into()).child(
                        Toggle::new("flow-clipboard-sync")
                            .selected(clipboard_sync)
                            .label(tr!("flow.clipboard_sync"))
                            .accessibility_label(tr!("flow.clipboard_sync"))
                            .on_change(|enabled, _, cx| {
                                let enabled = *enabled;
                                AppState::apply(cx, |state| {
                                    state.commit_flow_clipboard_sync(enabled)
                                });
                            }),
                    ),
                ),
        )
}

fn transfer_banner(progress: &FlowTransferProgress, pal: Palette) -> impl IntoElement {
    #[expect(
        clippy::cast_precision_loss,
        reason = "UI progress fraction needs only display precision"
    )]
    let ratio = if progress.total_bytes == 0 {
        0.0_f32
    } else {
        (progress.transferred_bytes as f32 / progress.total_bytes as f32).clamp(0.0, 1.0)
    };
    let summary_text = tr!(
        "flow.transfer_active",
        files => progress.file_name.clone(),
        transferred => format_byte_count(progress.transferred_bytes),
        total => format_byte_count(progress.total_bytes),
    );
    v_flex()
        .debug_selector(|| "flow-transfer-banner".into())
        .p_2p5()
        .gap_2()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_caption()
                        .child(summary_text),
                )
                .child(
                    Button::new("flow-cancel-transfer")
                        .outline()
                        .small()
                        .label(tr!("flow.transfer_cancel"))
                        .debug_selector(|| "flow-cancel-transfer".into())
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::cancel_flow_transfer);
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded(pal.control_radius)
                .bg(pal.muted)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(ratio))
                        .bg(theme::accent()),
                ),
        )
}

fn format_byte_count(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const KIB: u64 = 1024;
    if bytes >= MIB {
        let whole = bytes / MIB;
        let tenths = (bytes % MIB) * 10 / MIB;
        format!("{whole}.{tenths} MiB")
    } else if bytes >= KIB {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// What Flow does now, and what keeps each peer that does not work from
/// working.
fn summary(readiness: &FlowReadiness, pal: Palette) -> impl IntoElement {
    let (icon, color) = match readiness.health {
        FlowHealth::Ready => (IconName::CircleCheck, rgb(theme::STATUS_CONNECTED).into()),
        FlowHealth::Blocked => (
            IconName::TriangleAlert,
            rgb(theme::STATUS_CONNECTING).into(),
        ),
        FlowHealth::Off | FlowHealth::NoPeers => (IconName::Info, pal.text_muted),
    };
    let headline: Vec<SharedString> = match readiness.health {
        FlowHealth::Off => vec![tr!("flow.summary_off")],
        FlowHealth::NoPeers => Vec::new(),
        FlowHealth::Blocked => vec![tr!("flow.summary_blocked")],
        FlowHealth::Ready => readiness
            .routes
            .iter()
            .map(|route| {
                let name = route.peer.to_string();
                match route.edge {
                    FlowEdge::Left => tr!("flow.route_left", name => name),
                    FlowEdge::Right => tr!("flow.route_right", name => name),
                    FlowEdge::Top => tr!("flow.route_top", name => name),
                    FlowEdge::Bottom => tr!("flow.route_bottom", name => name),
                }
            })
            .collect(),
    };
    h_flex()
        .debug_selector(|| "flow-summary".into())
        .gap_3()
        .items_start()
        .child(
            div()
                .pt(px(2.))
                .child(Icon::new(icon).size_4().text_color(color)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .children(
                    headline
                        .into_iter()
                        .map(|line| div().text_body().child(line)),
                )
                .children(readiness.issues.iter().map(|issue| {
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(issue_text(issue))
                })),
        )
}

fn status_text(readiness: &FlowReadiness) -> SharedString {
    match readiness.health {
        FlowHealth::Off => tr!("flow.status_off"),
        FlowHealth::NoPeers => tr!("flow.status_no_peers"),
        FlowHealth::Blocked => tr!("flow.status_blocked"),
        FlowHealth::Ready => tr!(
            "flow.status_ready",
            count => readiness
                .routes
                .iter()
                .map(|route| &route.peer)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                .to_string(),
        ),
    }
}

fn issue_text(issue: &FlowIssue) -> SharedString {
    match issue {
        FlowIssue::Unplaced(peer) => tr!("flow.issue_unplaced", name => peer.to_string()),
        FlowIssue::NoDevice(peer) => tr!("flow.issue_no_device", name => peer.to_string()),
        FlowIssue::Unreachable { peer, link } => match link {
            Some(FlowLinkState::Degraded) => {
                tr!("flow.issue_unstable", name => peer.to_string())
            }
            Some(FlowLinkState::Lost) => tr!("flow.issue_offline", name => peer.to_string()),
            _ => tr!("flow.issue_unknown", name => peer.to_string()),
        },
        FlowIssue::CannotSwitch { device, peer } => tr!(
            "flow.issue_cannot_switch",
            device => device.clone(),
            name => peer.to_string(),
        ),
        FlowIssue::DevicesAway(peer) => tr!("flow.issue_devices_away", name => peer.to_string()),
        FlowIssue::NotFollowing { device, peer } => tr!(
            "flow.issue_not_following",
            device => device.clone(),
            name => peer.to_string(),
        ),
    }
}

/// The colour of a status dot for `health`; none when Flow is off or has no
/// peer, which needs no attention.
pub(crate) fn health_color(health: FlowHealth) -> Option<Hsla> {
    match health {
        FlowHealth::Ready => Some(rgb(theme::STATUS_CONNECTED).into()),
        FlowHealth::Blocked => Some(rgb(theme::STATUS_CONNECTING).into()),
        FlowHealth::Off | FlowHealth::NoPeers => None,
    }
}

/// Flow's status in a few words, for the window's toolbar and the main
/// window's Flow button.
pub(crate) fn status_label(readiness: &FlowReadiness) -> SharedString {
    status_text(readiness)
}

fn edge_label(edge: FlowEdge) -> SharedString {
    match edge {
        FlowEdge::Left => tr!("flow.edge_left"),
        FlowEdge::Right => tr!("flow.edge_right"),
        FlowEdge::Top => tr!("flow.edge_top"),
        FlowEdge::Bottom => tr!("flow.edge_bottom"),
    }
}

fn link_label(link: Option<FlowLinkState>) -> SharedString {
    match link {
        Some(FlowLinkState::Connected) => tr!("flow.link_connected"),
        Some(FlowLinkState::Degraded) => tr!("flow.link_unstable"),
        Some(FlowLinkState::Lost) => tr!("flow.link_offline"),
        None => tr!("flow.link_unknown"),
    }
}

/// Connected is a solid green dot, unstable a solid amber one, offline or
/// unknown a hollow grey ring, so the state never depends on hue alone.
fn link_dot(link: Option<FlowLinkState>) -> impl IntoElement {
    match link {
        Some(FlowLinkState::Connected) => dot(rgb(theme::STATUS_CONNECTED).into(), false),
        Some(FlowLinkState::Degraded) => dot(rgb(theme::STATUS_CONNECTING).into(), false),
        _ => dot(rgb(theme::STATUS_OFFLINE).into(), true),
    }
}

fn dot(color: Hsla, hollow: bool) -> gpui::Div {
    div()
        .flex_none()
        .size(px(8.))
        .rounded_full()
        .when(hollow, |dot| dot.border_1().border_color(color))
        .when(!hollow, |dot| dot.bg(color))
}

/// The Easy-Switch channel choice for one device and one computer: "off" and
/// one button per channel, each taken channel disabled.
fn channel_segment(
    device: &FlowDeviceRow,
    host: &FlowHost,
    cx: &App,
) -> gpui_kit::component::button::ButtonGroup {
    use crate::ui::theme::SelectableStyle as _;
    use gpui_kit::component::Disableable as _;
    use openlogi_core::config::FlowHostSlot;

    let current = device.slot(host);
    let base = match host {
        FlowHost::This => "flow-self",
        FlowHost::Peer(_) => "flow-peer",
    };
    let id = |suffix: &str| SharedString::from(format!("{base}-{}-{suffix}", device.key.as_str()));
    let off_label = match host {
        FlowHost::This => tr!("flow.channel_off_self"),
        FlowHost::Peer(_) => tr!("flow.channel_off"),
    };
    let off = {
        let key = device.key.clone();
        let host = host.clone();
        let selector = id("off");
        Button::new(selector.clone())
            .label(off_label)
            .selected(current.is_none())
            .selected_segment(current.is_none(), cx)
            .debug_selector(move || selector.to_string())
            .on_click(move |_, _, cx| {
                AppState::apply(cx, |state| state.commit_flow_channel(&key, &host, None));
            })
    };
    let slots = (0..FlowHostSlot::MAX_HOSTS).filter_map(|index| {
        let slot = FlowHostSlot::new(index).ok()?;
        let chosen = current == Some(slot);
        let key = device.key.clone();
        let host = host.clone();
        let selector = id(&(index + 1).to_string());
        Some(
            Button::new(selector.clone())
                .label(SharedString::from((index + 1).to_string()))
                .selected(chosen)
                .selected_segment(chosen, cx)
                .disabled(!chosen && (!device.switchable || device.slot_taken(&host, slot)))
                .debug_selector(move || selector.to_string())
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.commit_flow_channel(&key, &host, Some(slot))
                    });
                }),
        )
    });
    gpui_kit::component::button::ButtonGroup::new(id("channels"))
        .outline()
        .small()
        .child(off)
        .children(slots)
}
