//! The 2D desk arrangement: this computer in the centre (with proportional
//! multi-monitor silhouettes and active corner dead-zone guards) and each peer
//! beyond the edge of this computer's screen that leads to it.
//!
//! A peer moves by dragging its tile onto another edge, or with the arrow
//! keys once it is selected. Peers with no edge wait in a tray underneath.

use crate::ui::theme::FocusRingStyle as _;
use gpui::{
    AppContext as _, Context, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use openlogi_core::config::{FlowEdge, FlowPeerName, SELF_CHANNEL};
use openlogi_ipc::FlowDisplayRect;

use super::{FlowModel, FlowView, PeerModel, link_dot, link_label};
use crate::state::{AppState, FlowHost};
use crate::ui::theme::{self, Palette, PressableStyle as _, Typography as _};

const TILE_W: f32 = 144.;
const SCREEN_W: f32 = 126.;
const SCREEN_H: f32 = 72.;
const TILE_H: f32 = SCREEN_H + 46.;
const GAP_X: f32 = 24.;
const GAP_Y: f32 = 12.;
const CANVAS_W: f32 = 3. * TILE_W + 2. * GAP_X;
const CANVAS_H: f32 = 3. * TILE_H + 2. * GAP_Y;
const EDGES: [FlowEdge; 4] = [
    FlowEdge::Left,
    FlowEdge::Right,
    FlowEdge::Top,
    FlowEdge::Bottom,
];

/// Where the tile beyond `edge` sits, or the centre tile for `None`.
fn origin(edge: Option<FlowEdge>) -> (f32, f32) {
    let centre = (TILE_W + GAP_X, TILE_H + GAP_Y);
    match edge {
        None => centre,
        Some(FlowEdge::Left) => (0., centre.1),
        Some(FlowEdge::Right) => (2. * (TILE_W + GAP_X), centre.1),
        Some(FlowEdge::Top) => (centre.0, 0.),
        Some(FlowEdge::Bottom) => (centre.0, 2. * (TILE_H + GAP_Y)),
    }
}

/// A peer tile being dragged to another edge.
#[derive(Clone)]
pub(super) struct DraggedPeer {
    name: FlowPeerName,
    pal: Palette,
}

impl Render for DraggedPeer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        screen(self.pal, false, false, false)
            .opacity(0.85)
            .shadow_md()
            .child(
                div()
                    .px_2()
                    .text_caption()
                    .truncate()
                    .child(SharedString::from(self.name.to_string())),
            )
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "renders the 2D multi-monitor arrangement grid, edge bars, drag drop-slots, keyboard edge/topology nudging, and unplaced peer tray"
)]
pub(super) fn canvas(
    model: &FlowModel,
    selected: &FlowHost,
    pal: Palette,
    cx: &mut Context<FlowView>,
) -> impl IntoElement {
    let dragging = cx.has_active_drag();
    // A peer on several edges gets a tile on each, so none of them is hidden.
    let placed: Vec<(&PeerModel, FlowEdge)> = model
        .peers
        .iter()
        .flat_map(|peer| peer.edges.iter().map(move |edge| (peer, *edge)))
        .collect();
    let unplaced: Vec<&PeerModel> = model
        .peers
        .iter()
        .filter(|peer| peer.edges.is_empty())
        .collect();
    let mut grid = div()
        .relative()
        .flex_none()
        .w(px(CANVAS_W))
        .h(px(CANVAS_H))
        .children(
            placed
                .iter()
                .map(|(peer, edge)| edge_bar(*edge, peer.armed, pal)),
        );
    grid = grid.child(this_tile(
        *selected == FlowHost::This,
        &model.local_displays,
        model.config.block_corners,
        pal,
        cx,
    ));
    for (peer, edge) in &placed {
        grid = grid.child(peer_tile(peer, *edge, selected, pal, cx));
    }
    if dragging {
        for edge in EDGES {
            grid = grid.child(drop_slot(edge, pal, cx));
        }
    }
    if model.peers.is_empty() {
        grid = grid.child(empty_state(pal, cx));
    }

    let chips: Vec<_> = unplaced
        .iter()
        .map(|peer| tray_chip(peer, selected, pal, cx))
        .collect();

    v_flex()
        .id("flow-arrangement")
        .debug_selector(|| "flow-arrangement".into())
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .items_center()
        .justify_center()
        .gap_4()
        .p(theme::SCREEN_PAD.rems())
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            let (edge, dx, dy) = match event.keystroke.key.as_str() {
                "left" => (FlowEdge::Left, -120_i32, 0_i32),
                "right" => (FlowEdge::Right, 120_i32, 0_i32),
                "up" => (FlowEdge::Top, 0_i32, -120_i32),
                "down" => (FlowEdge::Bottom, 0_i32, 120_i32),
                _ => return,
            };
            let FlowHost::Peer(peer) = this.selected.clone() else {
                return;
            };
            cx.stop_propagation();
            if event.keystroke.modifiers.shift {
                AppState::apply(cx, |state| {
                    let config = state.flow_config();
                    let (base_x, base_y, w, h) = config
                        .topology()
                        .iter()
                        .find(|node| node.host == peer.as_str())
                        .map_or_else(
                            || {
                                let (self_x, self_y, self_w, self_h) = config
                                    .topology()
                                    .iter()
                                    .find(|node| node.host == SELF_CHANNEL)
                                    .map_or((0, 0, 1_920_u32, 1_080_u32), |node| {
                                        (
                                            node.x_px,
                                            node.y_px,
                                            node.width_px.max(1),
                                            node.height_px.max(1),
                                        )
                                    });
                                let sw = i32::try_from(self_w).unwrap_or(1_920);
                                let sh = i32::try_from(self_h).unwrap_or(1_080);
                                let active_edge = config
                                    .effective_layout()
                                    .into_iter()
                                    .find(|entry| entry.peer == peer)
                                    .map_or(edge, |entry| entry.edge);
                                let (x, y) = match active_edge {
                                    FlowEdge::Left => (self_x.saturating_sub(sw), self_y),
                                    FlowEdge::Right => (self_x.saturating_add(sw), self_y),
                                    FlowEdge::Top => (self_x, self_y.saturating_sub(sh)),
                                    FlowEdge::Bottom => (self_x, self_y.saturating_add(sh)),
                                };
                                (x, y, self_w, self_h)
                            },
                            |node| (node.x_px, node.y_px, node.width_px, node.height_px),
                        );
                    state.commit_flow_topology_placement(
                        &peer,
                        base_x.saturating_add(dx),
                        base_y.saturating_add(dy),
                        w,
                        h,
                    )
                });
            } else {
                AppState::apply(cx, |state| state.commit_flow_edge(&peer, edge));
            }
        }))
        .child(grid)
        .when(!unplaced.is_empty(), |this| {
            this.child(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .justify_center()
                            .gap_2()
                            .children(chips),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("flow.unplaced_hint")),
                    ),
            )
        })
}

/// With no peer, the row under this computer says how one gets here.
fn empty_state(pal: Palette, cx: &Context<FlowView>) -> impl IntoElement {
    let (_, y) = origin(Some(FlowEdge::Bottom));
    v_flex()
        .absolute()
        .left_0()
        .top(px(y))
        .w(px(CANVAS_W))
        .items_center()
        .gap_1()
        .text_center()
        .child(div().text_subheading().child(tr!("flow.empty_title")))
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("flow.empty_body")),
        )
        .child(
            div().pt_2().child(
                Button::new("flow-add-empty")
                    .primary()
                    .label(tr!("flow.add"))
                    .debug_selector(|| "flow-add-empty".into())
                    .on_click(cx.listener(|this, _, window, cx| this.open_pairing(window, cx))),
            ),
        )
}

/// A bar on this computer's screen marking an edge that leads to a peer, in
/// the accent colour once the agent arms it.
fn edge_bar(edge: FlowEdge, armed: bool, pal: Palette) -> gpui::Div {
    let (self_x, self_y) = origin(None);
    let screen_x = self_x + (TILE_W - SCREEN_W) / 2.;
    let (x, y, w, h) = match edge {
        FlowEdge::Left => (screen_x - 7., self_y + 10., 4., SCREEN_H - 20.),
        FlowEdge::Right => (screen_x + SCREEN_W + 3., self_y + 10., 4., SCREEN_H - 20.),
        FlowEdge::Top => (screen_x + 12., self_y - 7., SCREEN_W - 24., 4.),
        FlowEdge::Bottom => (screen_x + 12., self_y + SCREEN_H + 3., SCREEN_W - 24., 4.),
    };
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .rounded(pal.control_radius)
        .bg(if armed { pal.accent } else { pal.border })
}

/// A monitor outline: the visual of one computer.
fn screen(pal: Palette, this: bool, selected: bool, quiet: bool) -> gpui::Div {
    div()
        .relative()
        .w(px(SCREEN_W))
        .h(px(SCREEN_H))
        .flex()
        .items_center()
        .justify_center()
        .rounded(pal.card_radius)
        .border_2()
        .border_color(if selected {
            pal.accent
        } else if quiet {
            pal.border
        } else {
            pal.text_muted.opacity(0.6)
        })
        .bg(if this {
            theme::accent_tint_for(pal.accent)
        } else if quiet {
            pal.muted
        } else {
            pal.panel
        })
        .text_color(if quiet {
            pal.text_muted
        } else {
            pal.text_primary
        })
}

/// Proportional multi-monitor layout inside a computer tile when 2 or more
/// monitors are reported by the agent.
#[expect(
    clippy::cast_precision_loss,
    reason = "display coordinates fit easily within f32 canvas layout precision"
)]
fn display_cluster(displays: &[FlowDisplayRect], pal: Palette, this: bool) -> Option<gpui::Div> {
    if displays.len() < 2 {
        return None;
    }
    let min_x = displays.iter().map(|d| d.x).min()?;
    let min_y = displays.iter().map(|d| d.y).min()?;
    let max_x = displays
        .iter()
        .map(|d| i64::from(d.x) + i64::from(d.width.max(1)))
        .max()?;
    let max_y = displays
        .iter()
        .map(|d| i64::from(d.y) + i64::from(d.height.max(1)))
        .max()?;
    let span_w = (max_x - i64::from(min_x)).max(1) as f32;
    let span_h = (max_y - i64::from(min_y)).max(1) as f32;

    let avail_w = SCREEN_W - 18.;
    let avail_h = SCREEN_H - 22.;
    let scale = (avail_w / span_w).min(avail_h / span_h);
    let drawn_w = span_w * scale;
    let drawn_h = span_h * scale;
    let offset_x = (SCREEN_W - drawn_w) * 0.5;
    let offset_y = (SCREEN_H - drawn_h) * 0.5;

    let mut layer = div().absolute().inset_0();
    for rect in displays {
        let rx = offset_x + ((i64::from(rect.x) - i64::from(min_x)) as f32) * scale;
        let ry = offset_y + ((i64::from(rect.y) - i64::from(min_y)) as f32) * scale;
        let rw = ((rect.width.max(1) as f32) * scale - 1.5).max(8.);
        let rh = ((rect.height.max(1) as f32) * scale - 1.5).max(6.);
        let border = if rect.primary || this {
            if pal.is_high_contrast {
                pal.accent
            } else {
                pal.accent.opacity(0.55)
            }
        } else {
            pal.border
        };
        let fill = if pal.is_high_contrast {
            pal.panel
        } else {
            pal.panel.opacity(0.45)
        };
        layer = layer.child(
            div()
                .absolute()
                .left(px(rx))
                .top(px(ry))
                .w(px(rw))
                .h(px(rh))
                .rounded(px(2.))
                .border_1()
                .border_color(border)
                .bg(fill),
        );
    }
    Some(layer)
}

/// Subtle corner-guard ticks rendered when `[flow].block_corners` protects the
/// four screen corners from accidental edge handoffs.
fn corner_deadzone_ticks(pal: Palette) -> gpui::Div {
    let tick_color = if pal.is_high_contrast {
        pal.text_primary
    } else {
        pal.text_muted.opacity(0.55)
    };
    let tick = |left: f32, top: f32| {
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .size(px(5.))
            .rounded(px(1.))
            .bg(tick_color)
    };
    div()
        .absolute()
        .inset_0()
        .child(tick(3., 3.))
        .child(tick(SCREEN_W - 12., 3.))
        .child(tick(3., SCREEN_H - 12.))
        .child(tick(SCREEN_W - 12., SCREEN_H - 12.))
}

fn monitor_icon(pal: Palette) -> Icon {
    Icon::empty()
        .path("action-icons/monitor.svg")
        .size_5()
        .text_color(pal.text_muted)
}

fn tile_frame(
    id: SharedString,
    label: SharedString,
    edge: Option<FlowEdge>,
    selected: bool,
    pal: Palette,
) -> BaseButton {
    let (x, y) = origin(edge);
    let selector = id.to_string();
    BaseButton::new(id)
        .accessibility_label(label)
        .debug_selector(move || selector.clone())
        .selected(selected)
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(TILE_W))
        .h(px(TILE_H))
        .flex()
        .flex_col()
        .items_center()
        // Button centres its content; tiles keep their screens on one row
        // however many lines sit under them.
        .justify_start()
        .gap_1()
        .rounded(pal.control_radius)
        .cursor_pointer()
        .pressable_fill(selected, pal)
        .focus_visible(move |style| style.focus_ring(pal))
}

fn this_tile(
    selected: bool,
    local_displays: &[FlowDisplayRect],
    block_corners: bool,
    pal: Palette,
    cx: &Context<FlowView>,
) -> BaseButton {
    let mut monitor = screen(pal, true, selected, false);
    if let Some(cluster) = display_cluster(local_displays, pal, true) {
        monitor = monitor.child(cluster);
    }
    if block_corners {
        monitor = monitor.child(corner_deadzone_ticks(pal));
    }
    monitor = monitor.child(
        div()
            .px_2()
            .truncate()
            .text_caption()
            .text_color(pal.text_accent)
            .child(tr!("flow.this_computer")),
    );

    tile_frame(
        "flow-tile-self".into(),
        tr!("flow.this_computer"),
        None,
        selected,
        pal,
    )
    .on_click(cx.listener(|this, _, _, cx| this.select(FlowHost::This, cx)))
    .child(monitor)
}

fn peer_tile(
    peer: &PeerModel,
    edge: FlowEdge,
    selected: &FlowHost,
    pal: Palette,
    cx: &Context<FlowView>,
) -> BaseButton {
    let is_selected = matches!(selected, FlowHost::Peer(name) if *name == peer.name);
    let quiet = !matches!(peer.link, Some(openlogi_ipc::FlowLinkState::Connected));
    let name = SharedString::from(peer.name.to_string());
    let label = tr!(
        "flow.tile_label",
        name => name.to_string(),
        edge => super::edge_label(edge).to_string(),
        status => link_label(peer.link).to_string(),
    );
    let host = FlowHost::Peer(peer.name.clone());
    let dragged = DraggedPeer {
        name: peer.name.clone(),
        pal,
    };

    let mut monitor = screen(pal, false, is_selected, quiet);
    if let Some(cluster) = display_cluster(&peer.displays, pal, false) {
        monitor = monitor.child(cluster);
    } else {
        monitor = monitor.child(monitor_icon(pal));
    }
    if peer.kvm_active {
        monitor = monitor.child(
            div()
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .px_1p5()
                .py(px(1.))
                .rounded(pal.control_radius)
                .border_1()
                .border_color(pal.accent)
                .bg(theme::accent_tint_for(pal.accent))
                .text_caption()
                .text_color(pal.text_accent)
                .child(tr!("flow.kvm_badge")),
        );
    }

    tile_frame(tile_id(peer, edge), label, Some(edge), is_selected, pal)
        .on_click(cx.listener(move |this, _, _, cx| this.select(host.clone(), cx)))
        .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        .child(monitor)
        .child(
            div()
                .max_w(px(TILE_W))
                .truncate()
                .text_caption()
                .child(name),
        )
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .text_caption()
                .text_color(pal.text_muted)
                .child(link_dot(peer.link))
                .child(link_label(peer.link)),
        )
}

/// `flow-tile-<peer>` for the peer's first edge, which keeps the id and so
/// the focus when the arrow keys move the peer; an extra edge of a
/// hand-edited layout adds the edge.
fn tile_id(peer: &PeerModel, edge: FlowEdge) -> SharedString {
    let name = peer.name.as_str();
    if peer.edges.first() == Some(&edge) {
        SharedString::from(format!("flow-tile-{name}"))
    } else {
        SharedString::from(format!("flow-tile-{name}-{edge:?}"))
    }
}

/// A peer with no edge yet, waiting under the arrangement.
fn tray_chip(
    peer: &PeerModel,
    selected: &FlowHost,
    pal: Palette,
    cx: &Context<FlowView>,
) -> BaseButton {
    let is_selected = matches!(selected, FlowHost::Peer(name) if *name == peer.name);
    let name = SharedString::from(peer.name.to_string());
    let host = FlowHost::Peer(peer.name.clone());
    let dragged = DraggedPeer {
        name: peer.name.clone(),
        pal,
    };
    let selector = format!("flow-tray-{}", peer.name.as_str());
    BaseButton::new(SharedString::from(selector.clone()))
        .accessibility_label(tr!("flow.tray_label", name => name.to_string()))
        .debug_selector(move || selector.clone())
        .selected(is_selected)
        .on_click(cx.listener(move |this, _, _, cx| this.select(host.clone(), cx)))
        .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        .h(px(theme::CONTROL_H))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .max_w(px(280.))
        .rounded(pal.control_radius)
        .border_1()
        .border_color(if is_selected { pal.accent } else { pal.border })
        .bg(pal.panel)
        .cursor_pointer()
        .pressable_fill(false, pal)
        .focus_visible(move |style| style.focus_ring(pal))
        .text_caption()
        .child(
            Icon::empty()
                .path("action-icons/monitor.svg")
                .size_3p5()
                .text_color(pal.text_muted),
        )
        .child(div().min_w_0().truncate().child(name))
        .child(
            div()
                .flex_none()
                .text_color(pal.text_muted)
                .child(tr!("flow.unplaced")),
        )
}

/// Where a dragged peer can land: shown on every edge while a drag runs.
fn drop_slot(edge: FlowEdge, pal: Palette, cx: &Context<FlowView>) -> gpui::Stateful<gpui::Div> {
    let (x, y) = origin(Some(edge));
    let selector = format!("flow-slot-{edge:?}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .absolute()
        .left(px(x + (TILE_W - SCREEN_W) / 2.))
        .top(px(y))
        .w(px(SCREEN_W))
        .h(px(SCREEN_H))
        .rounded(pal.card_radius)
        .border_2()
        .border_color(if pal.is_high_contrast {
            pal.accent
        } else {
            pal.accent.opacity(0.35)
        })
        .drag_over::<DraggedPeer>(move |style, _, _, _| {
            style
                .bg(theme::accent_tint_for(pal.accent))
                .border_color(pal.accent)
        })
        .on_drop(cx.listener(move |_, dragged: &DraggedPeer, _, cx| {
            let peer = dragged.name.clone();
            AppState::apply(cx, |state| state.commit_flow_edge(&peer, edge));
        }))
}
