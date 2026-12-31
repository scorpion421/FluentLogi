//! The ring itself: the GPUI view, and the window it is drawn in.
//!
//! Where a client can place its own windows, the window is the ring: a square
//! panel, sized by the ring's [`Geometry`], centred on the cursor and clamped
//! to its display. Wayland allows
//! neither half of that, so there each display gets a window covering it and
//! the same panel is drawn at the pointer, in the one window that heard it last.

use gpui::{
    App, AppContext as _, Bounds, BoxShadow, ClickEvent, Context, Div, Entity, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, PathBuilder, Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString,
    Size, StatefulInteractiveElement as _, Styled, StyledImage as _, Subscription, Task, Window,
    WindowAppearance, WindowBackgroundAppearance, WindowHandle, WindowId, WindowKind,
    WindowOptions, canvas, div, img, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder as _, px, svg,
};
use openlogi_core::binding::{
    Action, ActionRingSize, ActionRingSlot, MIN_RING_TIMEOUT_SECONDS, RingSlotAccent,
};
use openlogi_ipc::ActionRingInvocation;
use openlogi_ui::action_icons::RING_CANCEL_ICON;
use openlogi_ui::color::{self, neutral};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use crate::fluent;
use crate::ipc::OverlayCommand;
use crate::ring_keys::{RingDirection, RingKeyCommand, RingKeyHook};
use crate::session::{self, ClickAwaySession, ShowingRing};

/// The ring's dimensions at one [`ActionRingSize`], in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    /// The window the ring is drawn in. It is larger than the ring so a
    /// hovered slot's label fits beside it; everything outside the slots is
    /// transparent.
    pub(crate) window: f32,
    /// From the centre to each slot's centre.
    radius: f32,
    slot: f32,
    /// A hovered slot grows by about 15% around the same centre.
    selected_slot: f32,
    /// How far the hovered slot's glow fades out past its edge.
    halo: f32,
    glyph: f32,
    selected_glyph: f32,
    cancel: f32,
    cancel_glyph: f32,
}

impl Geometry {
    /// Medium is the standard ring. Each step scales the ring by about a
    /// fifth, and the window grows with it so a label beside a side slot keeps
    /// the same room.
    pub(crate) const fn of(size: ActionRingSize) -> Self {
        match size {
            ActionRingSize::Small => Self {
                window: 330.0,
                radius: 62.0,
                slot: 36.0,
                selected_slot: 42.0,
                halo: 11.0,
                glyph: 16.0,
                selected_glyph: 18.0,
                cancel: 24.0,
                cancel_glyph: 12.0,
            },
            ActionRingSize::Medium => Self {
                window: 360.0,
                radius: 76.0,
                slot: 44.0,
                selected_slot: 50.0,
                halo: 14.0,
                glyph: 20.0,
                selected_glyph: 22.0,
                cancel: 28.0,
                cancel_glyph: 14.0,
            },
            ActionRingSize::Large => Self {
                window: 400.0,
                radius: 96.0,
                slot: 54.0,
                selected_slot: 62.0,
                halo: 17.0,
                glyph: 24.0,
                selected_glyph: 26.0,
                cancel: 32.0,
                cancel_glyph: 16.0,
            },
        }
    }

    /// How far the pointer must move from the centre before it aims at a
    /// slot: out to the edge of the centre circle, so a slot lights up as
    /// the pointer leaves the circle. Inside it nothing is chosen: a click
    /// there, or a held trigger released there, closes the ring.
    fn dead_zone(self) -> f32 {
        self.cancel / 2.0
    }

    /// The ring's footprint, out to a hovered slot's edge plus a margin.
    ///
    /// A click between the slots belongs to the ring, but macOS hands a click
    /// on a nearly transparent pixel to the window below: at 1/255 alpha it
    /// reached the app under the ring, at 0.01 the ring held it (measured on
    /// macOS 27). A mid grey at that alpha shifts any desktop colour by under 1%.
    pub(crate) fn footprint(self) -> f32 {
        2.0 * (self.radius + self.selected_slot / 2.0 + LABEL_GAP)
    }

    /// Width of the centered sub-ring title and back pills, kept strictly
    /// inside the horizontal clearance between diagonal hover bubbles.
    fn sub_ring_hub_width(self) -> f32 {
        let diag_clearance =
            2.0 * (std::f32::consts::FRAC_1_SQRT_2 * (self.footprint() / 2.0) - 4.0);
        diag_clearance.clamp(112.0, 168.0)
    }

    /// `(left, top, width, height)` of the sub-ring breadcrumb pill in panel
    /// coordinates, positioned clear of every slot's hover bubble.
    fn sub_ring_title_rect(self) -> (f32, f32, f32, f32) {
        let width = self.sub_ring_hub_width();
        let left = (self.window - width) / 2.0;
        let top = if self.window >= 400.0 { 1.0 } else { 2.0 };
        (left, top, width, SUB_RING_CHROME_HEIGHT)
    }

    /// `(left, top, width, height)` of the sub-ring back button in panel
    /// coordinates, positioned clear of every slot's hover bubble.
    fn sub_ring_back_rect(self) -> (f32, f32, f32, f32) {
        let width = self.sub_ring_hub_width();
        let left = (self.window - width) / 2.0;
        let margin = if self.window >= 400.0 { 1.0 } else { 2.0 };
        let top = self.window - margin - SUB_RING_CHROME_HEIGHT;
        (left, top, width, SUB_RING_CHROME_HEIGHT)
    }

    /// Logical `(half_width, half_height)` around the ring center covering the
    /// sub-ring header and back button so Windows click-away never fires on them.
    #[cfg_attr(
        not(any(target_os = "windows", test)),
        expect(dead_code, reason = "used by Windows click-away detection and tests")
    )]
    pub(crate) fn sub_ring_chrome_half_extents(self) -> (f32, f32) {
        (self.sub_ring_hub_width() / 2.0 + 4.0, self.window / 2.0)
    }
}

/// Height of the sub-ring title and back pills.
const SUB_RING_CHROME_HEIGHT: f32 = 20.0;

/// Space between a hovered slot and its label.
const LABEL_GAP: f32 = 6.0;
/// Space a label keeps from the window edge, where its shadow would be cut off.
const LABEL_EDGE: f32 = 4.0;
const LABEL_MAX_WIDTH: f32 = 160.0;
const LABEL_LINE_HEIGHT: f32 = 16.0;
const LABEL_PADDING_X: f32 = 8.0;
const LABEL_PADDING_Y: f32 = 4.0;
/// A label wraps once, then ends in an ellipsis; [`LABEL_MAX_HEIGHT`] fits both
/// lines and the tail.
const LABEL_LINES: usize = 2;
/// The tail a label's bubble points at its slot with, and how far in from the
/// bubble's corner it starts.
const LABEL_TAIL_WIDTH: f32 = 12.0;
const LABEL_TAIL_HEIGHT: f32 = 6.0;
const LABEL_TAIL_INSET: f32 = 8.0;
const LABEL_MAX_HEIGHT: f32 = LABEL_LINE_HEIGHT * 2.0 + LABEL_PADDING_Y * 2.0 + LABEL_TAIL_HEIGHT;
/// Identifies the ring's windows to the compositor, whatever kind they are.
pub(crate) const RING_APP_ID: &str = "openlogi-action-ring";

/// The ring's neutral surfaces in one system appearance.
///
/// The slots float over whatever is on the desktop with nothing behind them.
/// An idle slot is a translucent disc with no edge, so the desktop shows
/// through it; only the selected slot is solid. In light the disc is a shade
/// off white, so it still reads over a white page. The ring follows the system
/// appearance rather than the settings app's theme, which this process does
/// not load. Only the accent and the shape of a grey are shared
/// (`openlogi_ui::color`); which greys the ring picks is local by nature.
#[derive(Clone, Copy)]
struct RingColors {
    dark: bool,
    high_contrast: bool,
    slot: Hsla,
    slot_border: Hsla,
    glyph: Hsla,
    selected_fill: Hsla,
    selected_border: Hsla,
    selected_glyph: Hsla,
    sub_ring_dot_idle: Hsla,
    sub_ring_dot_selected: Hsla,
    cancel: Hsla,
    cancel_border: Hsla,
    cancel_hover: Hsla,
    cancel_glyph: Hsla,
    label_fill: Hsla,
    label_border: Hsla,
    label_text: Hsla,
}

impl RingColors {
    fn light() -> Self {
        Self {
            dark: false,
            high_contrast: false,
            slot: neutral(0.94, 0.80),
            slot_border: fluent::BORDER_LIGHT,
            glyph: fluent::TEXT_PRIMARY_LIGHT,
            selected_fill: color::accent_at_lightness(SELECTED_FILL_L),
            selected_border: color::accent_at_lightness(SELECTED_BORDER_L),
            selected_glyph: SELECTED_GLYPH,
            sub_ring_dot_idle: color::accent_at_lightness(0.44),
            sub_ring_dot_selected: color::accent_at_lightness(SELECTED_BORDER_L),
            cancel: fluent::SURFACE_LIGHT,
            cancel_border: fluent::BORDER_LIGHT,
            cancel_hover: neutral(0.92, 0.96),
            cancel_glyph: fluent::TEXT_PRIMARY_LIGHT,
            label_fill: fluent::SURFACE_LIGHT,
            label_border: fluent::BORDER_LIGHT,
            label_text: fluent::TEXT_PRIMARY_LIGHT,
        }
    }

    fn dark() -> Self {
        Self {
            dark: true,
            high_contrast: false,
            slot: neutral(44.0 / 255.0, 0.82),
            slot_border: fluent::BORDER_DARK,
            glyph: fluent::TEXT_PRIMARY_DARK,
            selected_fill: color::accent_at_lightness(SELECTED_FILL_L),
            selected_border: color::accent_at_lightness(SELECTED_BORDER_L),
            selected_glyph: SELECTED_GLYPH,
            sub_ring_dot_idle: color::accent_at_lightness(0.72),
            sub_ring_dot_selected: color::accent_at_lightness(SELECTED_BORDER_L),
            cancel: fluent::SURFACE_DARK,
            cancel_border: fluent::BORDER_DARK,
            cancel_hover: neutral(58.0 / 255.0, 0.96),
            cancel_glyph: fluent::TEXT_SECONDARY_DARK,
            label_fill: fluent::SURFACE_DARK,
            label_border: fluent::BORDER_DARK,
            label_text: fluent::TEXT_PRIMARY_DARK,
        }
    }

    fn for_appearance(appearance: WindowAppearance, opacity_percent: u8) -> Self {
        Self::resolve(appearance, opacity_percent, fluent::high_contrast())
    }

    fn resolve(
        appearance: WindowAppearance,
        opacity_percent: u8,
        hc: Option<fluent::OverlayHighContrast>,
    ) -> Self {
        if let Some(hc) = hc {
            return Self {
                dark: matches!(
                    appearance,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ),
                high_contrast: true,
                slot: Hsla { a: 1.0, ..hc.window },
                slot_border: Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
                glyph: Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
                selected_fill: Hsla {
                    a: 1.0,
                    ..hc.highlight
                },
                selected_border: Hsla {
                    a: 1.0,
                    ..hc.highlight_text
                },
                selected_glyph: Hsla {
                    a: 1.0,
                    ..hc.highlight_text
                },
                sub_ring_dot_idle: Hsla {
                    a: 1.0,
                    ..hc.highlight
                },
                sub_ring_dot_selected: Hsla {
                    a: 1.0,
                    ..hc.highlight_text
                },
                cancel: Hsla { a: 1.0, ..hc.window },
                cancel_border: Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
                cancel_hover: Hsla {
                    a: 1.0,
                    ..hc.highlight
                },
                cancel_glyph: Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
                label_fill: Hsla { a: 1.0, ..hc.window },
                label_border: Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
                label_text: Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
            };
        }
        let mut base = match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
        };
        let clamped = opacity_percent.clamp(40, 100);
        if clamped != 92 {
            let scale = f32::from(clamped) / 92.0;
            base.slot.a = (base.slot.a * scale).clamp(0.55, 1.0);
            base.cancel.a = (base.cancel.a * scale).clamp(0.65, 1.0);
            base.label_fill.a = (base.label_fill.a * scale).clamp(0.82, 1.0);
        }
        base
    }
}

const fn slot_accent_border(accent: RingSlotAccent, dark: bool) -> Hsla {
    let l = if dark { 0.66 } else { 0.44 };
    match accent {
        RingSlotAccent::Blue => Hsla {
            h: 207.0 / 360.0,
            s: 0.82,
            l,
            a: 0.90,
        },
        RingSlotAccent::Teal => Hsla {
            h: 182.0 / 360.0,
            s: 0.72,
            l,
            a: 0.90,
        },
        RingSlotAccent::Green => Hsla {
            h: 142.0 / 360.0,
            s: 0.62,
            l,
            a: 0.90,
        },
        RingSlotAccent::Amber => Hsla {
            h: 38.0 / 360.0,
            s: 0.85,
            l,
            a: 0.90,
        },
        RingSlotAccent::Coral => Hsla {
            h: 10.0 / 360.0,
            s: 0.78,
            l,
            a: 0.90,
        },
        RingSlotAccent::Slate => Hsla {
            h: 215.0 / 360.0,
            s: 0.16,
            l,
            a: 0.85,
        },
    }
}

const DRAG_SCRUB_START_PX: f32 = 10.0;
const DRAG_SCRUB_STEP_PX: f32 = 18.0;

#[derive(Clone, Copy, Debug)]
struct DragAdjustState {
    slot: ActionRingSlot,
    start_x: f32,
    emitted_steps: i32,
    scrubbing: bool,
}

/// The accent deepened for a selected slot: the brand lightness sits too close
/// to the white glyph it carries, so the fill drops to `0.48` and the ring
/// around it rises to `0.78`. Both keep the brand hue and saturation, and read
/// the same over light and dark desktops.
const SELECTED_FILL_L: f32 = 0.48;
const SELECTED_BORDER_L: f32 = 0.78;
const SELECTED_GLYPH: Hsla = neutral(1.0, 1.0);
/// The selected slot's glow at its edge, as a share of the fill.
const SELECTED_GLOW_ALPHA: f32 = 0.55;

/// Soft drop shadow separating the label speech bubble from desktop surfaces.
const LABEL_SHADOW: Hsla = neutral(0.0, 0.22);

/// See [`Geometry::footprint`].
const FOOTPRINT_FILL: Hsla = neutral(0.5, 0.01);

/// The beam's accent opacity where it leaves the centre and where it meets
/// the slot: it gathers toward the slot it points at.
const BEAM_ALPHA_AT_CENTRE: f32 = 0.08;
const BEAM_ALPHA_AT_SLOT: f32 = 0.38;

/// The slot a pointer `(x, y)` off the ring's centre aims at, among the
/// `filled` ones: the slot whose sector holds it, once it is out of the
/// dead zone. The pointer need not be over the slot, so a hand that
/// overshoots still chooses it.
fn aimed_slot(
    filled: impl IntoIterator<Item = ActionRingSlot>,
    geometry: Geometry,
    x: f32,
    y: f32,
) -> Option<ActionRingSlot> {
    if x.hypot(y) < geometry.dead_zone() {
        return None;
    }
    let aimed = ActionRingSlot::toward(x, y);
    filled
        .into_iter()
        .any(|slot| slot == aimed)
        .then_some(aimed)
}

/// Corners of the beam from the centre to a highlighted `slot`, in panel
/// coordinates: the centre, the two points where its sides touch the grown
/// slot, and the slot's own centre, which the slot covers.
fn beam(slot: ActionRingSlot, geometry: Geometry) -> [Point<Pixels>; 4] {
    let centre = geometry.window / 2.0;
    let (x, y) = slot.unit_offset();
    let ring = geometry.radius;
    let radius = geometry.selected_slot / 2.0;
    // The sides run from the centre along the tangents to the slot's circle.
    let spread = (radius / ring).asin();
    let reach = ring.mul_add(ring, -radius * radius).sqrt();
    let side = |angle: f32| {
        let (sin, cos) = angle.sin_cos();
        point(
            px(reach.mul_add(x.mul_add(cos, -y * sin), centre)),
            px(reach.mul_add(x.mul_add(sin, y * cos), centre)),
        )
    };
    [
        point(px(centre), px(centre)),
        side(spread),
        point(px(x.mul_add(ring, centre)), px(y.mul_add(ring, centre))),
        side(-spread),
    ]
}

/// The beam drawn under a highlighted `slot`, over the whole panel.
fn beam_element(slot: ActionRingSlot, geometry: Geometry, colors: RingColors) -> impl IntoElement {
    let (x, y) = slot.unit_offset();
    // A gradient's angle starts at the top and turns clockwise.
    let toward_slot = x.atan2(-y).to_degrees().rem_euclid(360.0);
    let accent = colors.selected_fill;
    let fill = linear_gradient(
        toward_slot,
        linear_color_stop(accent.alpha(BEAM_ALPHA_AT_CENTRE), 0.0),
        linear_color_stop(accent.alpha(BEAM_ALPHA_AT_SLOT), 1.0),
    );
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let [apex, side, tip, other_side] =
                beam(slot, geometry).map(|corner| bounds.origin + corner);
            let mut path = PathBuilder::fill();
            path.move_to(apex);
            path.line_to(side);
            path.line_to(tip);
            path.line_to(other_side);
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, fill);
            }
        },
    )
    .absolute()
    .left_0()
    .top_0()
    .size(px(geometry.window))
}

/// Which way a label grows from the point it is pinned to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grow {
    Before,
    Centred,
    After,
}

impl Grow {
    /// Away from the ring's centre along one axis of a slot's unit offset.
    fn away_from_centre(offset: f32) -> Self {
        if offset > 0.01 {
            Self::After
        } else if offset < -0.01 {
            Self::Before
        } else {
            Self::Centred
        }
    }
}

/// The box a hovered slot's label may fill, in panel coordinates, and the
/// edges of it the label keeps to.
///
/// The label sits just outside its slot and grows away from the ring's centre,
/// so it never covers another slot, and it stays in the window. Straight out
/// from a side slot there is room only for a short word, so a side slot's label
/// sits on its upper shoulder instead.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LabelPlace {
    left: f32,
    top: f32,
    width: f32,
    horizontal: Grow,
    vertical: Grow,
}

impl LabelPlace {
    fn of(slot: ActionRingSlot, geometry: Geometry) -> Self {
        let centre = geometry.window / 2.0;
        let (x, y) = slot.unit_offset();
        let horizontal = Grow::away_from_centre(x);
        let ((anchor_x, anchor_y), vertical) = if Grow::away_from_centre(y) == Grow::Centred {
            (
                (
                    centre + x * (geometry.radius + LABEL_GAP),
                    centre - geometry.selected_slot / 2.0 - LABEL_GAP,
                ),
                Grow::Before,
            )
        } else {
            let reach = geometry.radius + geometry.selected_slot / 2.0 + LABEL_GAP;
            (
                (centre + x * reach, centre + y * reach),
                Grow::away_from_centre(y),
            )
        };
        let room_before = anchor_x - LABEL_EDGE;
        let room_after = geometry.window - LABEL_EDGE - anchor_x;
        let width = match horizontal {
            Grow::Before => room_before,
            Grow::After => room_after,
            Grow::Centred => 2.0 * room_before.min(room_after),
        }
        .min(LABEL_MAX_WIDTH);
        let left = match horizontal {
            Grow::Before => anchor_x - width,
            Grow::Centred => anchor_x - width / 2.0,
            Grow::After => anchor_x,
        };
        let top = match vertical {
            Grow::Before => anchor_y - LABEL_MAX_HEIGHT,
            Grow::Centred => anchor_y - LABEL_MAX_HEIGHT / 2.0,
            Grow::After => anchor_y,
        };
        Self {
            left,
            top,
            width,
            horizontal,
            vertical,
        }
    }
}

/// Where the ring's panel sits inside the window it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    /// The window was opened at the cursor, so the panel fills it.
    Window,
    /// The window covers a display, as each of the ring's windows does. The
    /// panel is drawn where the ring's [`RingPointer`] says, if it names this window.
    #[cfg_attr(
        all(windows, not(test)),
        expect(dead_code, reason = "only Wayland covers a display")
    )]
    AtPointer,
}

/// Which of a ring's windows draws its panel, and where.
///
/// Wayland gives a ring one window per display, and the compositor decides
/// where each of them goes: GNOME stacks them all on one display (#1901). Each
/// window that heard the pointer would then draw a panel of its own, so the
/// ring's windows share this one record and only the last to hear the pointer
/// draws. That is the window on top, the only one a click can reach.
#[derive(Debug, Default)]
pub(crate) struct RingPointer {
    heard: Option<(WindowId, Point<Pixels>)>,
}

impl RingPointer {
    /// Record that `window` heard the pointer at `position`, reporting whether
    /// the panel moved.
    ///
    /// A window's first report places the panel: it is the move synthesized
    /// from pointer-enter, which says where the ring was opened. Later reports
    /// while that window keeps the panel do not move it.
    pub(crate) fn hear(&mut self, window: WindowId, position: Point<Pixels>) -> bool {
        if self.heard.is_some_and(|(drawing, _)| drawing == window) {
            return false;
        }
        self.heard = Some((window, position));
        true
    }

    /// Where `window` centres the panel: nowhere unless it heard the pointer last.
    pub(crate) fn center_in(&self, window: WindowId) -> Option<Point<Pixels>> {
        self.heard
            .filter(|&(drawing, _)| drawing == window)
            .map(|(_, center)| center)
    }
}

pub(crate) struct RingView {
    invocation: ActionRingInvocation,
    commands: mpsc::UnboundedSender<OverlayCommand>,
    hovered: Option<ActionRingSlot>,
    last_pointer: Option<Point<Pixels>>,
    last_interaction: Instant,
    scroll_accum: f32,
    drag_adjust: Option<DragAdjustState>,
    just_scrubbed: bool,
    keyboard_adjust_mode: bool,
    dwell_task: Option<Task<()>>,
    placement: Placement,
    /// Shared by every window of this ring.
    pointer: Entity<RingPointer>,
    /// Redraws this window when the panel moves, whichever window took it.
    _pointer_changes: Subscription,
    /// Publishes click-away identity for exactly this view's lifetime.
    _showing: ShowingRing,
    /// Session-scoped non-activating keyboard navigation hook on Windows.
    _key_hook: Option<RingKeyHook>,
    _key_listener: Option<Task<()>>,
}

impl RingView {
    /// Open a view on `invocation` in `window`, reporting interactions through
    /// `commands`. `pointer` is shared by all of the ring's windows.
    pub(crate) fn new(
        invocation: ActionRingInvocation,
        commands: mpsc::UnboundedSender<OverlayCommand>,
        live: &Arc<ClickAwaySession>,
        placement: Placement,
        pointer: Entity<RingPointer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let showing = live.showing(invocation.session_id);
        let pointer_changes = cx.observe_in(&pointer, window, |this, pointer, window, cx| {
            // A window that stopped drawing the panel has no slot under the pointer.
            if pointer
                .read(cx)
                .center_in(window.window_handle().window_id())
                .is_none()
            {
                let _ = this.hover(None, cx);
            }
            cx.notify();
        });
        let (key_hook, key_listener) = match RingKeyHook::install() {
            Some((hook, mut rx)) => {
                let task = cx.spawn_in(window, async move |this, cx| {
                    while let Some(cmd) = rx.recv().await {
                        let ok = this.update_in(cx, |view, window, cx| {
                            view.handle_key_command(cmd, window, cx);
                        });
                        if ok.is_err() {
                            break;
                        }
                    }
                });
                (Some(hook), Some(task))
            }
            None => (None, None),
        };
        Self {
            invocation,
            commands,
            hovered: None,
            last_pointer: None,
            last_interaction: Instant::now(),
            scroll_accum: 0.0,
            drag_adjust: None,
            just_scrubbed: false,
            keyboard_adjust_mode: false,
            dwell_task: None,
            placement,
            pointer,
            _pointer_changes: pointer_changes,
            _showing: showing,
            _key_hook: key_hook,
            _key_listener: key_listener,
        }
    }

    /// The ring session this view is showing.
    pub(crate) const fn session_id(&self) -> u64 {
        self.invocation.session_id
    }

    /// Configured ring size for this session.
    pub(crate) const fn invocation_size(&self) -> ActionRingSize {
        self.invocation.size
    }

    /// Auto-close timeout in seconds (`0` = disabled).
    pub(crate) const fn timeout_seconds(&self) -> u8 {
        self.invocation.timeout_seconds
    }

    /// Time elapsed since the user's most recent interaction or state transition.
    pub(crate) fn idle_elapsed(&self) -> Duration {
        self.last_interaction.elapsed()
    }

    fn touch(&mut self) {
        self.last_interaction = Instant::now();
    }

    fn in_sub_ring(&self) -> bool {
        !self.invocation.breadcrumb.is_empty() || self.invocation.sub_ring_title.is_some()
    }

    fn header_breadcrumb(&self) -> Option<String> {
        if self.invocation.breadcrumb.is_empty() {
            self.invocation.sub_ring_title.clone()
        } else {
            Some(self.invocation.breadcrumb.join(" / "))
        }
    }

    /// Apply an updated [`ActionRingInvocation`] for the same `session_id`
    /// directly inside the existing HWND without moving the window's screen origin.
    pub(crate) fn apply_invocation(
        &mut self,
        invocation: ActionRingInvocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout_changed = self.invocation.breadcrumb != invocation.breadcrumb
            || self.invocation.sub_ring_title != invocation.sub_ring_title;
        self.invocation = invocation;
        self.touch();
        self.drag_adjust = None;
        self.just_scrubbed = false;
        if layout_changed {
            self.keyboard_adjust_mode = false;
            self.scroll_accum = 0.0;
            self.dwell_task = None;
            let geometry = self.geometry();
            let reaimed = self
                .last_pointer
                .and_then(|pos| {
                    offset_from_centre(self.placement, geometry, self.pointer.read(cx), window, pos)
                })
                .and_then(|(x, y)| {
                    aimed_slot(self.invocation.slots.keys().copied(), geometry, x, y)
                });
            // Force hover re-sync when switching sub-rings because the agent cleared `session.hovered`.
            self.hovered = None;
            let _ = self.hover(reaimed, cx);
        } else if let Some(slot) = self.hovered
            && !self.invocation.slots.contains_key(&slot)
        {
            let _ = self.hover(None, cx);
        }
        cx.notify();
    }

    /// Report this ring cancelled. The window is closed by the caller, which
    /// is the only one holding the handle.
    pub(crate) fn cancel(&self) {
        let _ = self.commands.send(OverlayCommand::DismissAll {
            session_id: self.invocation.session_id,
        });
    }

    /// Highlight `slot`, or none, and tell the agent when that changes: a
    /// held trigger's release chooses what the agent last heard. Answers
    /// whether it changed.
    fn hover(&mut self, slot: Option<ActionRingSlot>, cx: &mut Context<Self>) -> bool {
        if self.hovered == slot {
            return false;
        }
        self.hovered = slot;
        self.scroll_accum = 0.0;
        self.keyboard_adjust_mode = false;
        self.dwell_task = None;
        self.touch();
        let session_id = self.invocation.session_id;
        let _ = self
            .commands
            .send(OverlayCommand::Hover { session_id, slot });
        if let Some(target_slot) = slot
            && self.invocation.folder_dwell_ms > 0
            && self
                .invocation
                .slots
                .get(&target_slot)
                .is_some_and(|p| p.is_sub_ring)
        {
            let dwell = Duration::from_millis(u64::from(self.invocation.folder_dwell_ms));
            let tx = self.commands.clone();
            self.dwell_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(dwell).await;
                let still_hovered = this
                    .update(cx, |view, _| {
                        view.session_id() == session_id && view.hovered == Some(target_slot)
                    })
                    .unwrap_or(false);
                if still_hovered {
                    let _ = tx.send(OverlayCommand::DwellSubRing {
                        session_id,
                        slot: target_slot,
                    });
                }
            }));
        }
        true
    }

    fn slot_is_adjustable(&self, slot: ActionRingSlot) -> bool {
        self.invocation
            .slots
            .get(&slot)
            .is_some_and(|p| p.adjust_label.is_some())
    }

    fn emit_adjust(&mut self, slot: ActionRingSlot, steps: i32) {
        if steps == 0 || !self.slot_is_adjustable(slot) {
            return;
        }
        self.touch();
        let _ = self.commands.send(OverlayCommand::Adjust {
            session_id: self.invocation.session_id,
            slot,
            steps,
        });
    }

    fn trigger_slot(
        &mut self,
        slot: ActionRingSlot,
        force_keep_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(presentation) = self.invocation.slots.get(&slot) else {
            return;
        };
        let stays_open = force_keep_open || presentation.is_sub_ring || presentation.keep_open;
        let session_id = self.invocation.session_id;
        self.touch();
        let _ = self.commands.send(OverlayCommand::Activate {
            session_id,
            slot,
            force_keep_open,
        });
        if !stays_open {
            session::dismiss_from_window(cx, window, session_id);
        }
    }

    fn pop_or_close(&mut self, force_close_all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let session_id = self.invocation.session_id;
        self.touch();
        if force_close_all {
            let _ = self
                .commands
                .send(OverlayCommand::DismissAll { session_id });
            session::dismiss_from_window(cx, window, session_id);
        } else if self.in_sub_ring() {
            let _ = self.commands.send(OverlayCommand::Cancel { session_id });
        } else {
            let _ = self.commands.send(OverlayCommand::Cancel { session_id });
            session::dismiss_from_window(cx, window, session_id);
        }
    }

    /// Handle non-activating keyboard navigation and 2-way adjustment keys.
    pub(crate) fn handle_key_command(
        &mut self,
        cmd: RingKeyCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.touch();
        match cmd {
            RingKeyCommand::Escape => {
                if self.keyboard_adjust_mode {
                    self.keyboard_adjust_mode = false;
                    cx.notify();
                } else {
                    self.pop_or_close(false, window, cx);
                }
            }
            RingKeyCommand::Back => {
                if self.keyboard_adjust_mode {
                    self.keyboard_adjust_mode = false;
                    cx.notify();
                } else if self.in_sub_ring() {
                    let _ = self.commands.send(OverlayCommand::Cancel {
                        session_id: self.invocation.session_id,
                    });
                }
            }
            RingKeyCommand::CycleNext | RingKeyCommand::CyclePrev => {
                let forward = matches!(cmd, RingKeyCommand::CycleNext);
                if let Some(next) = self.next_populated_slot(forward) {
                    let _ = self.hover(Some(next), cx);
                    cx.notify();
                }
            }
            RingKeyCommand::Direction(dir) => {
                if self.keyboard_adjust_mode
                    && let Some(slot) = self.hovered
                    && self.slot_is_adjustable(slot)
                {
                    let delta = match dir {
                        RingDirection::Right | RingDirection::Up => 1,
                        RingDirection::Left | RingDirection::Down => -1,
                    };
                    self.emit_adjust(slot, delta);
                    cx.notify();
                    return;
                }
                if let Some(found) = preferred_slots_for_direction(dir)
                    .into_iter()
                    .find(|slot| self.invocation.slots.contains_key(slot))
                {
                    let _ = self.hover(Some(found), cx);
                    cx.notify();
                }
            }
            RingKeyCommand::Step(delta) => {
                if let Some(slot) = self.hovered
                    && self.slot_is_adjustable(slot)
                {
                    self.keyboard_adjust_mode = true;
                    self.emit_adjust(slot, delta);
                    cx.notify();
                }
            }
            RingKeyCommand::Confirm => {
                let Some(slot) = self.hovered else {
                    return;
                };
                if self.slot_is_adjustable(slot) && !self.keyboard_adjust_mode {
                    self.keyboard_adjust_mode = true;
                    cx.notify();
                } else if self.keyboard_adjust_mode {
                    self.keyboard_adjust_mode = false;
                    cx.notify();
                } else {
                    self.trigger_slot(slot, false, window, cx);
                }
            }
            RingKeyCommand::Digit(badge) => {
                let Some(slot) = ActionRingSlot::from_number_badge(badge) else {
                    return;
                };
                if !self.invocation.slots.contains_key(&slot) {
                    return;
                }
                let _ = self.hover(Some(slot), cx);
                if self.slot_is_adjustable(slot) {
                    self.keyboard_adjust_mode = true;
                    cx.notify();
                } else {
                    self.trigger_slot(slot, false, window, cx);
                }
            }
        }
    }

    fn next_populated_slot(&self, forward: bool) -> Option<ActionRingSlot> {
        if self.invocation.slots.is_empty() {
            return None;
        }
        let mut cursor = match self.hovered {
            Some(current) => current.step_clockwise(forward),
            None => {
                if forward {
                    ActionRingSlot::Top
                } else {
                    ActionRingSlot::TopLeft
                }
            }
        };
        for _ in 0..ActionRingSlot::ALL.len() {
            if self.invocation.slots.contains_key(&cursor) {
                return Some(cursor);
            }
            cursor = cursor.step_clockwise(forward);
        }
        None
    }

    /// The dimensions this ring is drawn at.
    pub(crate) const fn geometry(&self) -> Geometry {
        Geometry::of(self.invocation.size)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders custom/SVG/raster icons, Fluent 2 accent rings, toggle states, 2-way badges, and number badges"
    )]
    fn slot_element(&self, slot: ActionRingSlot, colors: RingColors) -> Option<gpui::AnyElement> {
        let presentation = self.invocation.slots.get(&slot)?;
        let custom_file = presentation
            .custom_icon_path
            .as_deref()
            .and_then(openlogi_core::paths::resolve_custom_icon_path)
            .filter(|path| path.is_file());
        let icon_path = presentation.icon.asset_path();
        let selected = self.hovered == Some(slot);
        let geometry = self.geometry();
        let (size, glyph_size, glyph) = if selected {
            (
                geometry.selected_slot,
                geometry.selected_glyph,
                colors.selected_glyph,
            )
        } else {
            (geometry.slot, geometry.glyph, colors.glyph)
        };
        // A hovered slot grows around the centre it rests on.
        let (left, top) = slot.placement(geometry.window, geometry.radius, size);
        let fallback_svg = move || {
            svg()
                .path(icon_path)
                .size(px(glyph_size))
                .text_color(glyph)
                .into_any_element()
        };
        let icon_el = if let Some(file) = custom_file {
            let is_svg = file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
            let non_empty = std::fs::metadata(&file).is_ok_and(|meta| meta.len() > 0);
            if !non_empty {
                fallback_svg()
            } else if is_svg {
                svg()
                    .external_path(SharedString::from(file.to_string_lossy().into_owned()))
                    .debug_selector(move || format!("ring-slot-custom-icon-{}", slot.index()))
                    .size(px(glyph_size))
                    .text_color(glyph)
                    .into_any_element()
            } else {
                img(file)
                    .debug_selector(move || format!("ring-slot-custom-icon-{}", slot.index()))
                    .size(px(glyph_size))
                    .with_fallback(fallback_svg)
                    .into_any_element()
            }
        } else {
            fallback_svg()
        };
        let is_adjustable = presentation.adjust_label.is_some();
        let is_toggled_on = presentation.toggled_on == Some(true);
        let idle_border = if colors.high_contrast {
            Some(if is_toggled_on {
                colors.selected_fill
            } else {
                colors.slot_border
            })
        } else if is_toggled_on {
            Some(color::accent_at_lightness(if colors.dark {
                0.68
            } else {
                0.46
            }))
        } else {
            presentation
                .accent
                .map(|accent| slot_accent_border(accent, colors.dark))
        };
        let show_number = self.invocation.show_number_badges;
        let badge_num = slot.number_badge();

        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .size(px(size))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .map(|slot_div| {
                    if selected {
                        // The chosen slot glows in its own colour, fading out
                        // into the desktop; the others stay crisp.
                        let fill = colors.selected_fill;
                        let styled = slot_div
                            .border_2()
                            .border_color(colors.selected_border)
                            .bg(fill);
                        if colors.high_contrast {
                            styled
                        } else {
                            styled.shadow(vec![BoxShadow {
                                color: fill.alpha(SELECTED_GLOW_ALPHA),
                                offset: point(px(0.0), px(0.0)),
                                blur_radius: px(geometry.halo),
                                spread_radius: px(geometry.halo / 4.0),
                                inset: false,
                            }])
                        }
                    } else if let Some(border) = idle_border {
                        slot_div.bg(colors.slot).border_1().border_color(border)
                    } else {
                        slot_div
                            .bg(colors.slot)
                            .border_1()
                            .border_color(colors.slot_border)
                    }
                })
                .child(icon_el)
                .when(presentation.is_sub_ring, |slot_div| {
                    slot_div.child(
                        div()
                            .debug_selector(move || format!("ring-slot-sub-badge-{}", slot.index()))
                            .absolute()
                            .right(px(4.0))
                            .bottom(px(4.0))
                            .size(px(6.0))
                            .rounded_full()
                            .bg(if selected {
                                colors.sub_ring_dot_selected
                            } else {
                                colors.sub_ring_dot_idle
                            }),
                    )
                })
                .when(is_adjustable && !presentation.is_sub_ring, |slot_div| {
                    slot_div.child(
                        div()
                            .debug_selector(move || {
                                format!("ring-slot-adjust-badge-{}", slot.index())
                            })
                            .absolute()
                            .bottom(px(3.0))
                            .w(px(12.0))
                            .h(px(3.0))
                            .rounded_full()
                            .bg(if selected {
                                colors.selected_glyph.alpha(0.88)
                            } else if colors.high_contrast {
                                colors.selected_fill
                            } else {
                                color::accent_at_lightness(if colors.dark { 0.72 } else { 0.48 })
                            }),
                    )
                })
                .when(show_number, |slot_div| {
                    slot_div.child(
                        fluent::apply_overlay_font(div())
                            .debug_selector(move || format!("ring-slot-num-badge-{}", slot.index()))
                            .absolute()
                            .left(px(1.0))
                            .top(px(1.0))
                            .size(px(13.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(colors.label_fill)
                            .border_1()
                            .border_color(colors.label_border)
                            .text_size(px(9.0))
                            .font_weight(fluent::TITLE_WEIGHT)
                            .text_color(colors.label_text)
                            .child(SharedString::from(badge_num.to_string())),
                    )
                })
                .into_any_element(),
        )
    }
}

const fn preferred_slots_for_direction(dir: RingDirection) -> [ActionRingSlot; 3] {
    match dir {
        RingDirection::Up => [
            ActionRingSlot::Top,
            ActionRingSlot::TopRight,
            ActionRingSlot::TopLeft,
        ],
        RingDirection::Right => [
            ActionRingSlot::Right,
            ActionRingSlot::TopRight,
            ActionRingSlot::BottomRight,
        ],
        RingDirection::Down => [
            ActionRingSlot::Bottom,
            ActionRingSlot::BottomRight,
            ActionRingSlot::BottomLeft,
        ],
        RingDirection::Left => [
            ActionRingSlot::Left,
            ActionRingSlot::TopLeft,
            ActionRingSlot::BottomLeft,
        ],
    }
}

impl RingView {
    /// The ring's square panel. Both placements anchor this same element.
    #[expect(
        clippy::too_many_lines,
        reason = "ring panel lays out footprint, beam, slots, cancel hub, sub-ring chrome, and label inline"
    )]
    fn panel(&self, colors: RingColors, cx: &mut Context<Self>) -> Div {
        let geometry = self.geometry();
        let window = geometry.window;
        let footprint = geometry.footprint();
        let hovered_label = self.hovered.and_then(|slot| {
            let presentation = self.invocation.slots.get(&slot)?;
            // User-authored labels render verbatim: passing them through the
            // localization table would translate any label that happens to
            // collide with a known key ("Copy" -> "Copier" under fr).
            let base_label = if presentation.literal {
                presentation.label.clone()
            } else if let Some(key) = Action::translation_key_for_label(&presentation.label) {
                rust_i18n::t!(key).into_owned()
            } else {
                presentation.label.clone()
            };
            let is_scrubbing = self
                .drag_adjust
                .is_some_and(|d| d.slot == slot && d.scrubbing)
                || self.keyboard_adjust_mode;
            let composed = match (
                &presentation.status_value,
                presentation.adjust_label.as_deref(),
            ) {
                (Some(status), Some(_)) => format!("{base_label}  < {status} >"),
                (Some(status), None) => format!("{base_label} ({status})"),
                (None, Some(adj_key)) => {
                    let adj_name = {
                        let translated = rust_i18n::t!(adj_key);
                        if translated == adj_key {
                            adj_key.to_owned()
                        } else {
                            translated.into_owned()
                        }
                    };
                    if is_scrubbing {
                        format!("< {adj_name} >")
                    } else {
                        format!("{base_label}  < {adj_name} >")
                    }
                }
                (None, None) => base_label,
            };
            Some((slot, SharedString::from(composed)))
        });
        let slots = ActionRingSlot::ALL
            .into_iter()
            .filter_map(|slot| self.slot_element(slot, colors))
            .collect::<Vec<_>>();

        fluent::apply_overlay_font(div())
            .relative()
            .size(px(window))
            .child(
                div()
                    .absolute()
                    .left(px((window - footprint) / 2.0))
                    .top(px((window - footprint) / 2.0))
                    .size(px(footprint))
                    .rounded_full()
                    .bg(FOOTPRINT_FILL),
            )
            .when_some(self.hovered, |ring, slot| {
                ring.child(beam_element(slot, geometry, colors))
            })
            .children(slots)
            .child(
                div()
                    .id("ring-cancel")
                    .absolute()
                    .left(px((window - geometry.cancel) / 2.0))
                    .top(px((window - geometry.cancel) / 2.0))
                    .size(px(geometry.cancel))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(colors.cancel_border)
                    .bg(colors.cancel)
                    .cursor_pointer()
                    .hover(move |cancel| cancel.bg(colors.cancel_hover))
                    // An `svg` paints only with its own text colour; a parent's
                    // does not reach it.
                    .child(
                        svg()
                            .path(RING_CANCEL_ICON)
                            .size(px(geometry.cancel_glyph))
                            .flex_none()
                            .text_color(colors.cancel_glyph),
                    ),
            )
            .when_some(self.header_breadcrumb(), |ring, title| {
                // Place sub-ring title and back pills in dedicated top/bottom
                // lanes outside every slot's hover bubble bounds.
                let (title_left, title_top, hub_w, chrome_h) = geometry.sub_ring_title_rect();
                let (back_left, back_top, _, _) = geometry.sub_ring_back_rect();
                let back_label =
                    SharedString::from(rust_i18n::t!("action_ring.back_to_main_ring").into_owned());
                let back_hover_text = if colors.high_contrast {
                    Some(colors.selected_glyph)
                } else {
                    None
                };
                ring.child(
                    div()
                        .debug_selector(|| "ring-sub-ring-title".into())
                        .absolute()
                        .left(px(title_left))
                        .top(px(title_top))
                        .w(px(hub_w))
                        .h(px(chrome_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            fluent::apply_overlay_font(div())
                                .id("ring-sub-ring-title-pill")
                                .max_w(px(hub_w))
                                .h(px(chrome_h))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(px(fluent::CONTROL_RADIUS))
                                .border_1()
                                .border_color(colors.label_border)
                                .bg(colors.label_fill)
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .font_weight(fluent::BODY_WEIGHT)
                                .text_color(colors.label_text)
                                .truncate()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_mouse_move(cx.listener(|this, _, _, cx| {
                                    if this.hover(None, cx) {
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }))
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(SharedString::from(title)),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "ring-sub-ring-back".into())
                        .absolute()
                        .left(px(back_left))
                        .top(px(back_top))
                        .w(px(hub_w))
                        .h(px(chrome_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            fluent::apply_overlay_font(div())
                                .id("ring-sub-ring-back-btn")
                                .max_w(px(hub_w))
                                .h(px(chrome_h))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(px(fluent::CONTROL_RADIUS))
                                .border_1()
                                .border_color(colors.label_border)
                                .bg(colors.label_fill)
                                .text_size(px(10.0))
                                .line_height(px(14.0))
                                .font_weight(fluent::BODY_WEIGHT)
                                .text_color(colors.cancel_glyph)
                                .cursor_pointer()
                                .hover(move |s| {
                                    let s = s.bg(colors.cancel_hover);
                                    if let Some(hc_text) = back_hover_text {
                                        s.text_color(hc_text)
                                    } else {
                                        s
                                    }
                                })
                                .truncate()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_mouse_move(cx.listener(|this, _, _, cx| {
                                    if this.hover(None, cx) {
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.pop_or_close(false, window, cx);
                                }))
                                .child(back_label),
                        ),
                )
            })
            .when_some(hovered_label, |ring, (slot, label)| {
                ring.child(label_element(
                    LabelPlace::of(slot, geometry),
                    label,
                    geometry,
                    colors,
                ))
            })
    }
}

/// A hovered slot's label, painted over the whole ring.
///
/// GPUI paints a primitive above only those whose bounds it overlaps, and a
/// drop shadow's bounds end where its blur begins: the selected slot's glow
/// reaches past them and would paint over the label's near edge. A layer
/// spanning the panel overlaps the glow, so everything in it lands on top.
fn label_element(
    place: LabelPlace,
    label: SharedString,
    geometry: Geometry,
    colors: RingColors,
) -> impl IntoElement {
    canvas(
        move |panel, window, cx| {
            let mut bubble = label_bubble(place, label, colors).into_any_element();
            let origin = panel.origin + point(px(place.left), px(place.top));
            let space = Size::new(px(place.width), px(LABEL_MAX_HEIGHT));
            bubble.prepaint_as_root(origin, space.into(), window, cx);
            bubble
        },
        |panel, mut bubble, window, cx| {
            window.paint_layer(panel, |window| bubble.paint(window, cx));
        },
    )
    .absolute()
    .left_0()
    .top_0()
    .size(px(geometry.window))
}

/// A label as a speech bubble, kept to the edges of its [`LabelPlace`] that
/// touch the slot. Long labels wrap once and then end in an ellipsis.
fn label_bubble(place: LabelPlace, label: SharedString, colors: RingColors) -> Div {
    // The tail leaves the bubble on the side facing the slot. It comes after
    // the bubble so it paints over the bubble's shadow, and a bubble that
    // grows downward reverses the column to put the tail on top.
    let points_up = place.vertical == Grow::After;
    let bubble = fluent::apply_overlay_font(div())
        .max_w(px(place.width))
        .px(px(LABEL_PADDING_X))
        .py(px(LABEL_PADDING_Y))
        .rounded(px(fluent::OVERLAY_RADIUS))
        .bg(colors.label_fill)
        .border_1()
        .border_color(colors.label_border)
        .when(!colors.high_contrast, |el| {
            el.shadow(vec![BoxShadow {
                color: LABEL_SHADOW,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            }])
        })
        .text_xs()
        .font_weight(fluent::BODY_WEIGHT)
        .line_height(px(LABEL_LINE_HEIGHT))
        .text_color(colors.label_text)
        .line_clamp(LABEL_LINES)
        .text_ellipsis()
        .child(label);
    div()
        .w(px(place.width))
        .h(px(LABEL_MAX_HEIGHT))
        .flex()
        .map(|region| match place.horizontal {
            Grow::Before => region.justify_end(),
            Grow::Centred => region.justify_center(),
            Grow::After => region.justify_start(),
        })
        .map(|region| match place.vertical {
            Grow::Before => region.items_end(),
            Grow::Centred => region.items_center(),
            Grow::After => region.items_start(),
        })
        .child(
            div()
                .flex()
                .map(|column| {
                    if points_up {
                        column.flex_col_reverse()
                    } else {
                        column.flex_col()
                    }
                })
                .map(|column| match place.horizontal {
                    Grow::Before => column.items_end(),
                    Grow::Centred => column.items_center(),
                    Grow::After => column.items_start(),
                })
                .child(bubble)
                .child(label_tail(place.horizontal, points_up, colors.label_fill)),
        )
}

/// A label's tail: a triangle whose base sinks a pixel into the bubble, so no
/// seam shows, and whose tip leans toward the slot when the bubble sits off to
/// one side of it.
fn label_tail(horizontal: Grow, points_up: bool, fill: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let (base, tip) = if points_up {
                (bounds.bottom(), bounds.top())
            } else {
                (bounds.top(), bounds.bottom())
            };
            let tip_x = match horizontal {
                Grow::Before => bounds.right(),
                Grow::Centred => bounds.center().x,
                Grow::After => bounds.left(),
            };
            let mut path = PathBuilder::fill();
            path.move_to(point(bounds.left(), base));
            path.line_to(point(bounds.right(), base));
            path.line_to(point(tip_x, tip));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, fill);
            }
        },
    )
    .flex_none()
    .w(px(LABEL_TAIL_WIDTH))
    .h(px(LABEL_TAIL_HEIGHT + 1.0))
    .map(|tail| {
        if points_up {
            tail.mb(px(-1.0))
        } else {
            tail.mt(px(-1.0))
        }
    })
    .map(|tail| match horizontal {
        Grow::Before => tail.mr(px(LABEL_TAIL_INSET)),
        Grow::Centred => tail,
        Grow::After => tail.ml(px(LABEL_TAIL_INSET)),
    })
}

impl Render for RingView {
    #[expect(
        clippy::too_many_lines,
        reason = "wires pointer tracking, 2-way wheel and drag scrubbing, in-place sub-ring clicks, and right-click pop/dismiss"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placement = self.placement;
        let center = self
            .pointer
            .read(cx)
            .center_in(window.window_handle().window_id());
        let colors =
            RingColors::for_appearance(window.appearance(), self.invocation.opacity_percent);
        let geometry = self.geometry();
        let panel =
            panel_origin(placement, geometry, center, window.viewport_size()).map(|origin| {
                div()
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .child(self.panel(colors, cx))
            });

        div()
            .id("ring-root")
            .relative()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.touch();
                    this.just_scrubbed = false;
                    let geometry = this.geometry();
                    let aimed = offset_from_centre(
                        this.placement,
                        geometry,
                        this.pointer.read(cx),
                        window,
                        event.position,
                    )
                    .and_then(|(x, y)| {
                        aimed_slot(this.invocation.slots.keys().copied(), geometry, x, y)
                    });
                    if let Some(slot) = aimed
                        && this.slot_is_adjustable(slot)
                    {
                        this.drag_adjust = Some(DragAdjustState {
                            slot,
                            start_x: event.position.x.as_f32(),
                            emitted_steps: 0,
                            scrubbing: false,
                        });
                    } else {
                        this.drag_adjust = None;
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if let Some(drag) = this.drag_adjust.take()
                        && drag.scrubbing
                    {
                        this.just_scrubbed = true;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.drag_adjust.take().is_some() {
                        this.just_scrubbed = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.last_pointer = Some(event.position);
                if let Some(mut drag) = this.drag_adjust {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let dx = event.position.x.as_f32() - drag.start_x;
                        if !drag.scrubbing && dx.abs() >= DRAG_SCRUB_START_PX {
                            drag.scrubbing = true;
                        }
                        if drag.scrubbing {
                            #[expect(
                                clippy::cast_possible_truncation,
                                reason = "horizontal drag step count across a screen fits in i32"
                            )]
                            let target_steps = (dx / DRAG_SCRUB_STEP_PX).trunc() as i32;
                            let delta = target_steps - drag.emitted_steps;
                            drag.emitted_steps = target_steps;
                            this.drag_adjust = Some(drag);
                            let _ = this.hover(Some(drag.slot), cx);
                            if delta != 0 {
                                this.emit_adjust(drag.slot, delta);
                            }
                            cx.notify();
                            return;
                        }
                        this.drag_adjust = Some(drag);
                    } else {
                        this.drag_adjust = None;
                        this.just_scrubbed = false;
                        cx.notify();
                    }
                }

                let heard_in = window.window_handle().window_id();
                if matches!(this.placement, Placement::AtPointer) {
                    this.pointer.update(cx, |pointer, cx| {
                        if pointer.hear(heard_in, event.position) {
                            cx.notify();
                        }
                    });
                }
                let geometry = this.geometry();
                let Some((x, y)) = offset_from_centre(
                    this.placement,
                    geometry,
                    this.pointer.read(cx),
                    window,
                    event.position,
                ) else {
                    return;
                };
                let aimed = aimed_slot(this.invocation.slots.keys().copied(), geometry, x, y);
                if this.hover(aimed, cx) {
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let geometry = this.geometry();
                let target = offset_from_centre(
                    this.placement,
                    geometry,
                    this.pointer.read(cx),
                    window,
                    event.position,
                )
                .and_then(|(x, y)| {
                    aimed_slot(this.invocation.slots.keys().copied(), geometry, x, y)
                })
                .or(this.hovered);
                let Some(slot) = target else {
                    return;
                };
                if !this.slot_is_adjustable(slot) {
                    return;
                }
                let _ = this.hover(Some(slot), cx);
                let steps = match event.delta {
                    ScrollDelta::Lines(pt) => {
                        let raw = if pt.y.abs() >= pt.x.abs() {
                            pt.y
                        } else {
                            -pt.x
                        };
                        if raw.abs() >= 1.0 {
                            this.scroll_accum = 0.0;
                            #[expect(
                                clippy::cast_possible_truncation,
                                reason = "clamped wheel step count is in -4..=4"
                            )]
                            {
                                (raw.signum() * (raw.abs() / 3.0).ceil().clamp(1.0, 4.0)) as i32
                            }
                        } else {
                            this.scroll_accum += raw;
                            #[expect(
                                clippy::cast_possible_truncation,
                                reason = "accumulated fractional wheel lines fit in i32"
                            )]
                            let whole = this.scroll_accum.trunc() as i32;
                            if whole != 0 {
                                #[expect(
                                    clippy::cast_precision_loss,
                                    reason = "small step counts fit exactly in f32"
                                )]
                                {
                                    this.scroll_accum -= whole as f32;
                                }
                            }
                            whole
                        }
                    }
                    ScrollDelta::Pixels(pt) => {
                        let raw_px = if pt.y.abs() >= pt.x.abs() {
                            pt.y.as_f32()
                        } else {
                            -pt.x.as_f32()
                        };
                        this.scroll_accum += raw_px / 36.0;
                        #[expect(
                            clippy::cast_possible_truncation,
                            reason = "accumulated wheel pixel steps fit in i32"
                        )]
                        let whole = this.scroll_accum.trunc() as i32;
                        if whole != 0 {
                            #[expect(
                                clippy::cast_precision_loss,
                                reason = "small step counts fit exactly in f32"
                            )]
                            {
                                this.scroll_accum -= whole as f32;
                            }
                        }
                        whole
                    }
                };
                let steps = steps.clamp(-2, 2);
                if steps != 0 {
                    this.emit_adjust(slot, steps);
                    cx.notify();
                }
            }))
            .children(panel)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if this.just_scrubbed {
                    this.just_scrubbed = false;
                    return;
                }
                if let Some(drag) = this.drag_adjust.take()
                    && drag.scrubbing
                {
                    return;
                }
                let geometry = this.geometry();
                let offset = offset_from_centre(
                    this.placement,
                    geometry,
                    this.pointer.read(cx),
                    window,
                    event.position(),
                );
                let aimed = offset.and_then(|(x, y)| {
                    aimed_slot(this.invocation.slots.keys().copied(), geometry, x, y)
                });
                match aimed {
                    Some(slot) => {
                        this.trigger_slot(slot, event.modifiers().shift, window, cx);
                    }
                    None => {
                        // Only center cancel (inside dead_zone) or clicks
                        // outside the ring footprint close the ring; clicking
                        // an empty 45-degree sector inside footprint is a no-op.
                        if let Some((x, y)) = offset {
                            let dist = x.hypot(y);
                            if dist < geometry.dead_zone() || dist > geometry.footprint() / 2.0 {
                                this.pop_or_close(false, window, cx);
                            }
                        }
                    }
                }
            }))
            .on_aux_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if !event.is_right_click() {
                    return;
                }
                this.pop_or_close(event.modifiers().shift, window, cx);
            }))
    }
}

/// How far `position` in `window` lies from the ring's centre, or nothing
/// while this window does not draw the panel.
fn offset_from_centre(
    placement: Placement,
    geometry: Geometry,
    pointer: &RingPointer,
    window: &Window,
    position: Point<Pixels>,
) -> Option<(f32, f32)> {
    let center = pointer.center_in(window.window_handle().window_id());
    let origin = panel_origin(placement, geometry, center, window.viewport_size())?;
    let half = px(geometry.window / 2.0);
    Some((
        (position.x - origin.x - half).as_f32(),
        (position.y - origin.y - half).as_f32(),
    ))
}

/// Appearance shared by the platform-specific placement paths.
pub(crate) fn ring_window_options() -> WindowOptions {
    WindowOptions {
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(RING_APP_ID.to_string()),
        ..WindowOptions::default()
    }
}

/// Localized OS window title for Actions Ring overlay windows.
pub(crate) fn window_title() -> String {
    rust_i18n::t!("overlay.actions_ring_window_title").into_owned()
}

/// Update every already-open [`RingView`] window showing `invocation.session_id`
/// in-place without reopening or moving the OS window. Returns `true` when at
/// least one matching window was updated.
pub(crate) fn update_existing_session(cx: &mut App, invocation: &ActionRingInvocation) -> bool {
    let mut updated = false;
    for handle in cx.windows() {
        let Some(ring) = handle.downcast::<RingView>() else {
            continue;
        };
        let matched = ring
            .update(cx, |view, window, cx| {
                if view.session_id() != invocation.session_id
                    || view.invocation_size() != invocation.size
                {
                    return false;
                }
                view.apply_invocation(invocation.clone(), window, cx);
                true
            })
            .unwrap_or(false);
        updated |= matched;
    }
    updated
}

/// Spawn the dynamic auto-close idle timer and (on Windows) the non-consuming
/// outside-click dismissal watcher for `primary`.
pub(crate) fn spawn_session_monitors(
    cx: &mut App,
    primary: WindowHandle<RingView>,
    session_id: u64,
    commands: mpsc::UnboundedSender<OverlayCommand>,
) {
    let timeout_handle = primary;
    let timeout_commands = commands;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let state = cx.update(|cx| {
                timeout_handle
                    .read_with(cx, |view, _| {
                        if view.session_id() != session_id {
                            return None;
                        }
                        Some((view.timeout_seconds(), view.idle_elapsed()))
                    })
                    .ok()
                    .flatten()
            });
            let Some((timeout_secs, idle)) = state else {
                break;
            };
            if timeout_secs > 0 {
                let limit =
                    Duration::from_secs(u64::from(timeout_secs.max(MIN_RING_TIMEOUT_SECONDS)));
                if idle >= limit {
                    if cx.update(|cx| session::close_ring_windows(cx, session_id)) {
                        let _ = timeout_commands.send(OverlayCommand::DismissAll { session_id });
                    }
                    break;
                }
            }
        }
    })
    .detach();

    #[cfg(all(target_os = "windows", not(test)))]
    {
        let click_handle = primary;
        cx.spawn(async move |cx| {
            let mut detector = crate::platform::RingClickAwayDetector::new();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let verdict = cx.update(|cx| {
                    click_handle
                        .update(cx, |view, window, _| {
                            if view.session_id() != session_id {
                                return None;
                            }
                            let geometry = view.geometry();
                            let chrome = view
                                .in_sub_ring()
                                .then(|| geometry.sub_ring_chrome_half_extents());
                            Some(detector.is_outside_click(window, geometry.footprint(), chrome))
                        })
                        .ok()
                        .flatten()
                });
                match verdict {
                    Some(true) => {
                        cx.update(|cx| session::dismiss_click_away(cx, session_id));
                        break;
                    }
                    Some(false) => {}
                    None => break,
                }
            }
        })
        .detach();
    }
}

/// Open the Actions Ring windows from the first alternative set that succeeds,
/// naming each window inside `open_window` so multi-display Wayland openings
/// never leave secondary windows untitled.
pub(crate) fn open_windows(
    cx: &mut App,
    openings: Vec<Vec<(WindowOptions, Placement)>>,
    invocation: &ActionRingInvocation,
    commands: &mpsc::UnboundedSender<OverlayCommand>,
    live_session: &Arc<ClickAwaySession>,
) -> Option<WindowHandle<RingView>> {
    let pointer = cx.new(|_| RingPointer::default());
    let title = window_title();
    crate::platform::open_first(openings, |(options, panel)| {
        let invocation = invocation.clone();
        let commands = commands.clone();
        let pointer = pointer.clone();
        let live_session = Arc::clone(live_session);
        let title = title.clone();
        cx.open_window(options, move |window, cx| {
            window.set_window_title(&title);
            cx.new(|cx| {
                RingView::new(
                    invocation,
                    commands,
                    &live_session,
                    panel,
                    pointer,
                    window,
                    cx,
                )
            })
        })
    })
}

/// Top-left of the ring panel within its window, or nothing while this window
/// does not draw it.
///
/// `center` is where this window heard the pointer, if it draws the panel.
/// `viewport` is the pointer's space. Display bounds are logical pixels and
/// disagree with it under fractional scaling, so the clamp cannot use them.
fn panel_origin(
    placement: Placement,
    geometry: Geometry,
    center: Option<Point<Pixels>>,
    viewport: Size<Pixels>,
) -> Option<Point<Pixels>> {
    let center = match placement {
        Placement::Window => return Some(Point::default()),
        Placement::AtPointer => center?,
    };
    let size = Size::new(px(geometry.window), px(geometry.window));
    Some(clamp_window_origin(
        point(center.x - size.width / 2.0, center.y - size.height / 2.0),
        size,
        Bounds::new(Point::default(), viewport),
    ))
}

pub(crate) fn clamp_window_origin(
    desired: Point<Pixels>,
    window_size: Size<Pixels>,
    display: Bounds<Pixels>,
) -> Point<Pixels> {
    let max = point(
        display.right() - window_size.width,
        display.bottom() - window_size.height,
    );
    desired.clamp(&display.origin, &max)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};
    use openlogi_core::binding::ActionRingIcon;
    use openlogi_ipc::ActionRingPresentation;

    use super::*;

    fn window(id: u64) -> WindowId {
        WindowId::from(id)
    }

    #[test]
    fn overlay_origin_is_clamped_to_the_display() {
        let display = Bounds::new(point(px(100.0), px(50.0)), Size::new(px(800.0), px(600.0)));
        let size = Size::new(px(400.0), px(400.0));
        assert_eq!(
            clamp_window_origin(point(px(-50.0), px(-50.0)), size, display),
            point(px(100.0), px(50.0))
        );
        assert_eq!(
            clamp_window_origin(point(px(700.0), px(500.0)), size, display),
            point(px(500.0), px(250.0))
        );
    }

    const MEDIUM: Geometry = Geometry::of(ActionRingSize::Medium);

    #[test]
    fn a_window_sized_ring_fills_its_window() {
        assert_eq!(
            panel_origin(
                Placement::Window,
                MEDIUM,
                None,
                Size::new(px(360.0), px(360.0))
            ),
            Some(Point::default())
        );
    }

    #[test]
    fn a_display_sized_ring_draws_nothing_until_the_pointer_is_known() {
        assert_eq!(
            panel_origin(
                Placement::AtPointer,
                MEDIUM,
                None,
                Size::new(px(1920.0), px(1080.0))
            ),
            None
        );
    }

    #[test]
    fn a_display_sized_ring_centers_on_the_pointer() {
        let at_pointer = |size| {
            panel_origin(
                Placement::AtPointer,
                Geometry::of(size),
                Some(point(px(900.0), px(500.0))),
                Size::new(px(1920.0), px(1080.0)),
            )
        };
        assert_eq!(
            at_pointer(ActionRingSize::Medium),
            Some(point(px(720.0), px(320.0)))
        );
        // A large ring's panel is 400 pt across.
        assert_eq!(
            at_pointer(ActionRingSize::Large),
            Some(point(px(700.0), px(300.0)))
        );
    }

    #[test]
    fn a_display_sized_ring_stays_whole_against_an_edge() {
        assert_eq!(
            panel_origin(
                Placement::AtPointer,
                MEDIUM,
                Some(point(px(4.0), px(1076.0))),
                Size::new(px(1920.0), px(1080.0))
            ),
            Some(point(px(0.0), px(720.0)))
        );
    }

    #[test]
    fn no_window_draws_the_panel_before_one_hears_the_pointer() {
        assert_eq!(RingPointer::default().center_in(window(1)), None);
    }

    #[test]
    fn only_the_window_that_heard_the_pointer_draws_the_panel() {
        let mut pointer = RingPointer::default();
        assert!(pointer.hear(window(1), point(px(900.0), px(500.0))));
        assert_eq!(
            pointer.center_in(window(1)),
            Some(point(px(900.0), px(500.0)))
        );
        assert_eq!(pointer.center_in(window(2)), None);
    }

    #[test]
    fn the_panel_stays_where_its_window_first_heard_the_pointer() {
        let mut pointer = RingPointer::default();
        pointer.hear(window(1), point(px(900.0), px(500.0)));
        assert!(
            !pointer.hear(window(1), point(px(960.0), px(540.0))),
            "a later move in the drawing window does not move the panel"
        );
        assert_eq!(
            pointer.center_in(window(1)),
            Some(point(px(900.0), px(500.0)))
        );
    }

    #[test]
    fn the_window_that_hears_the_pointer_last_takes_the_panel() {
        // GNOME stacks the ring's windows on one display, and the one mapped
        // on top hears the pointer after the one below it (#1901).
        let (below, above) = (window(1), window(2));
        let mut pointer = RingPointer::default();
        pointer.hear(below, point(px(300.0), px(200.0)));
        assert!(pointer.hear(above, point(px(900.0), px(500.0))));
        assert_eq!(
            pointer.center_in(below),
            None,
            "the covered window stops drawing"
        );
        assert_eq!(pointer.center_in(above), Some(point(px(900.0), px(500.0))));
        assert!(
            pointer.hear(below, point(px(10.0), px(20.0))),
            "a window takes the panel back when it hears the pointer again"
        );
        assert_eq!(pointer.center_in(above), None);
        assert_eq!(pointer.center_in(below), Some(point(px(10.0), px(20.0))));
    }

    fn invocation() -> ActionRingInvocation {
        sized_invocation(ActionRingSize::Medium)
    }

    fn sized_invocation(size: ActionRingSize) -> ActionRingInvocation {
        ActionRingInvocation {
            session_id: 7,
            slots: [(
                ActionRingSlot::Top,
                ActionRingPresentation {
                    label: "Copy".to_string(),
                    literal: true,
                    icon: ActionRingIcon::Copy,
                    custom_icon_path: None,
                    is_sub_ring: false,
                    adjust_label: None,
                    status_value: None,
                    toggled_on: None,
                    keep_open: false,
                    accent: None,
                },
            )]
            .into(),
            language: None,
            size,
            sub_ring_title: None,
            breadcrumb: Vec::new(),
            opacity_percent: 92,
            timeout_seconds: 15,
            show_number_badges: false,
            folder_dwell_ms: 240,
        }
    }

    /// Where the `Top` slot's centre lands when the panel centres on `center`
    /// well away from every edge.
    fn top_slot_at(center: Point<Pixels>) -> Point<Pixels> {
        let (left, top) = ActionRingSlot::Top.placement(MEDIUM.window, MEDIUM.radius, MEDIUM.slot);
        point(
            center.x - px(MEDIUM.window / 2.0) + px(left + MEDIUM.slot / 2.0),
            center.y - px(MEDIUM.window / 2.0) + px(top + MEDIUM.slot / 2.0),
        )
    }

    #[gpui::test]
    fn a_ring_window_that_loses_the_pointer_stops_drawing_and_hovering(cx: &mut TestAppContext) {
        let live = Arc::new(ClickAwaySession::new());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let open = |cx: &mut TestAppContext| -> WindowHandle<RingView> {
            let (commands, pointer, live) = (commands.clone(), pointer.clone(), Arc::clone(&live));
            cx.add_window(move |window, cx| {
                RingView::new(
                    invocation(),
                    commands,
                    &live,
                    Placement::AtPointer,
                    pointer,
                    window,
                    cx,
                )
            })
        };
        let below = open(cx);
        let above = open(cx);
        let center = point(px(600.0), px(500.0));
        let below_view = below.update(cx, |_, _, cx| cx.entity()).unwrap();
        let below_redraws = Rc::new(Cell::new(0_u32));
        cx.update(|cx| {
            let redraws = Rc::clone(&below_redraws);
            cx.observe(&below_view, move |_, _| redraws.set(redraws.get() + 1))
                .detach();
        });

        let mut below_cx = VisualTestContext::from_window(below.into(), cx);
        below_cx.simulate_mouse_move(center, None, Modifiers::default());
        below_cx.simulate_mouse_move(top_slot_at(center), None, Modifiers::default());
        assert_eq!(
            below.read_with(cx, |view, _| view.hovered).unwrap(),
            Some(ActionRingSlot::Top),
            "the window that heard the pointer draws the panel"
        );
        assert!(matches!(
            sent.try_recv(),
            Ok(OverlayCommand::Hover {
                session_id: 7,
                slot: Some(ActionRingSlot::Top)
            })
        ));

        let mut above_cx = VisualTestContext::from_window(above.into(), cx);
        let redraws_before = below_redraws.get();
        above_cx.simulate_mouse_move(center, None, Modifiers::default());
        let below_id = below.window_id();
        let above_id = above.window_id();
        assert_eq!(
            pointer.read_with(cx, |pointer, _| pointer.center_in(below_id)),
            None
        );
        assert_eq!(
            pointer.read_with(cx, |pointer, _| pointer.center_in(above_id)),
            Some(center)
        );
        assert_eq!(
            below.read_with(cx, |view, _| view.hovered).unwrap(),
            None,
            "the covered window no longer has a slot under the pointer"
        );
        assert!(
            below_redraws.get() > redraws_before,
            "the covered window redraws without its panel"
        );

        above_cx.simulate_mouse_move(top_slot_at(center), None, Modifiers::default());
        assert_eq!(
            above.read_with(cx, |view, _| view.hovered).unwrap(),
            Some(ActionRingSlot::Top),
            "the window on top draws a working panel"
        );
    }

    /// The pointer chooses by direction at every size: past a slot still
    /// chooses it, the dead zone and an empty slot's sector choose nothing,
    /// and a click lands on what it is aimed at.
    #[gpui::test]
    fn the_pointer_aims_at_a_slot_by_direction(cx: &mut TestAppContext) {
        for size in ActionRingSize::ALL {
            let live = Arc::new(ClickAwaySession::new());
            let (commands, mut sent) = mpsc::unbounded_channel();
            let pointer = cx.new(|_| RingPointer::default());
            let ring = cx.add_window(move |window, cx| {
                RingView::new(
                    sized_invocation(size),
                    commands,
                    &live,
                    Placement::Window,
                    pointer,
                    window,
                    cx,
                )
            });
            let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
            let geometry = Geometry::of(size);
            let centre = geometry.window / 2.0;
            let at = |x: f32, y: f32| point(px(centre + x), px(centre + y));
            let hovered =
                |cx: &mut VisualTestContext| ring.read_with(cx, |view, _| view.hovered).unwrap();
            let hover = |slot| OverlayCommand::Hover {
                session_id: 7,
                slot,
            };

            // Well past the top slot and off its axis, but inside its sector.
            ring_cx.simulate_mouse_move(at(30.0, -150.0), None, Modifiers::default());
            assert_eq!(hovered(&mut ring_cx), Some(ActionRingSlot::Top), "{size:?}");
            assert_eq!(sent.try_recv().ok(), Some(hover(Some(ActionRingSlot::Top))));

            // Straight up toward the top slot, either side of the centre
            // circle's drawn edge.
            let edge = geometry.cancel / 2.0;
            ring_cx.simulate_mouse_move(at(0.0, 2.0 - edge), None, Modifiers::default());
            assert_eq!(
                hovered(&mut ring_cx),
                None,
                "{size:?}: the centre chooses nothing"
            );
            assert_eq!(sent.try_recv().ok(), Some(hover(None)));
            ring_cx.simulate_mouse_move(at(0.0, -2.0 - edge), None, Modifiers::default());
            assert_eq!(hovered(&mut ring_cx), Some(ActionRingSlot::Top), "{size:?}");
            assert_eq!(sent.try_recv().ok(), Some(hover(Some(ActionRingSlot::Top))));

            // Right has no action in this ring.
            ring_cx.simulate_mouse_move(at(geometry.radius, 0.0), None, Modifiers::default());
            assert_eq!(hovered(&mut ring_cx), None, "{size:?}");
            assert_eq!(sent.try_recv().ok(), Some(hover(None)));

            ring_cx.simulate_click(at(10.0, -60.0), Modifiers::default());
            let mut last = None;
            while let Ok(command) = sent.try_recv() {
                last = Some(command);
            }
            assert_eq!(
                last,
                Some(OverlayCommand::Activate {
                    session_id: 7,
                    slot: ActionRingSlot::Top,
                    force_keep_open: false,
                }),
                "{size:?}"
            );
        }
    }

    /// A right click closes the ring without running the slot it is aimed at.
    #[gpui::test]
    fn a_right_click_cancels_the_ring_over_any_slot(cx: &mut TestAppContext) {
        let live = Arc::new(ClickAwaySession::new());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let ring = cx.add_window(move |window, cx| {
            RingView::new(
                invocation(),
                commands,
                &live,
                Placement::Window,
                pointer,
                window,
                cx,
            )
        });
        let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
        let centre = MEDIUM.window / 2.0;
        let top = point(px(centre), px(centre - MEDIUM.radius));
        ring_cx.simulate_mouse_move(top, None, Modifiers::default());
        ring_cx.simulate_mouse_down(top, MouseButton::Right, Modifiers::default());
        ring_cx.simulate_mouse_up(top, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();

        assert!(
            cx.windows().is_empty(),
            "a right click must dismiss the ring window"
        );

        let mut commands = Vec::new();
        while let Ok(command) = sent.try_recv() {
            commands.push(command);
        }
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, OverlayCommand::Activate { .. })),
            "a right click must not activate a slot: {commands:?}"
        );
        assert!(
            commands.iter().any(|command| {
                matches!(
                    command,
                    OverlayCommand::Hover {
                        session_id: 7,
                        slot: Some(ActionRingSlot::Top),
                    }
                )
            }),
            "the move onto the top slot should still hover: {commands:?}"
        );
        assert_eq!(
            commands.last(),
            Some(&OverlayCommand::Cancel { session_id: 7 }),
            "commands: {commands:?}"
        );
    }

    /// At every ring size, a hovered slot's label, at its longest and tallest,
    /// stays in the window and clear of every slot, including the hovered one
    /// at its grown size.
    #[test]
    fn a_hovered_slots_label_stays_in_the_window_and_off_every_slot() {
        for ring in ActionRingSize::ALL {
            labels_fit(Geometry::of(ring));
        }
    }

    #[track_caller]
    fn labels_fit(geometry: Geometry) {
        let window = geometry.window;
        let overlaps = |place: LabelPlace, slot: ActionRingSlot, size: f32| {
            let (left, top) = slot.placement(window, geometry.radius, size);
            let (cx, cy, r) = (left + size / 2.0, top + size / 2.0, size / 2.0);
            let nearest_x = cx.clamp(place.left, place.left + place.width);
            let nearest_y = cy.clamp(place.top, place.top + LABEL_MAX_HEIGHT);
            (cx - nearest_x).hypot(cy - nearest_y) < r
        };
        for hovered in ActionRingSlot::ALL {
            let place = LabelPlace::of(hovered, geometry);
            assert!(
                place.left >= 0.0
                    && place.top >= 0.0
                    && place.left + place.width <= window
                    && place.top + LABEL_MAX_HEIGHT <= window,
                "{hovered:?}'s label leaves the {window} pt window: {place:?}"
            );
            assert!(
                place.width >= 90.0,
                "{hovered:?}'s label has room for only {} pt in the {window} pt window",
                place.width
            );
            for slot in ActionRingSlot::ALL {
                let size = if slot == hovered {
                    geometry.selected_slot
                } else {
                    geometry.slot
                };
                assert!(
                    !overlaps(place, slot, size),
                    "{hovered:?}'s label covers {slot:?} in the {window} pt window: {place:?}"
                );
            }
        }
    }

    #[test]
    fn overlay_origin_stays_cursor_centered_away_from_edges() {
        let display = Bounds::new(Point::default(), Size::new(px(1600.0), px(1000.0)));
        let desired = point(px(600.0), px(300.0));
        assert_eq!(
            clamp_window_origin(desired, Size::new(px(400.0), px(400.0)), display),
            desired
        );
    }

    #[gpui::test]
    fn sub_ring_header_and_custom_icon_file_render_and_center_click_pops_back(
        cx: &mut TestAppContext,
    ) {
        let temp_icon = std::env::temp_dir().join("fluentlogi-ring-test-icon.svg");
        std::fs::write(
            &temp_icon,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"></svg>",
        )
        .unwrap();

        let live = Arc::new(ClickAwaySession::new());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let mut inv = invocation();
        inv.sub_ring_title = Some("Media Controls".to_string());
        if let Some(slot) = inv.slots.get_mut(&ActionRingSlot::Top) {
            slot.custom_icon_path = Some(temp_icon.display().to_string());
            slot.is_sub_ring = true;
        }
        let ring = cx.add_window(move |window, cx| {
            RingView::new(inv, commands, &live, Placement::Window, pointer, window, cx)
        });
        let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
        ring_cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(ring_cx.debug_bounds("ring-sub-ring-title").is_some());
        assert!(ring_cx.debug_bounds("ring-sub-ring-back").is_some());
        assert!(ring_cx.debug_bounds("ring-slot-custom-icon-0").is_some());
        assert!(ring_cx.debug_bounds("ring-slot-sub-badge-0").is_some());

        let centre = MEDIUM.window / 2.0;
        ring_cx.simulate_click(point(px(centre), px(centre)), Modifiers::default());
        let _ = std::fs::remove_file(&temp_icon);
        assert_eq!(
            sent.try_recv().ok(),
            Some(OverlayCommand::Cancel { session_id: 7 })
        );
        assert!(
            !cx.windows().is_empty(),
            "clicking center inside a sub-ring must keep the HWND open for in-place root transition"
        );
    }

    #[gpui::test]
    fn in_place_session_update_keeps_existing_window_and_keyboard_and_drag_adjust_work(
        cx: &mut TestAppContext,
    ) {
        let live = Arc::new(ClickAwaySession::new());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let mut inv = invocation();
        inv.show_number_badges = true;
        inv.slots.insert(
            ActionRingSlot::Right,
            ActionRingPresentation {
                label: "Mute".to_string(),
                literal: true,
                icon: ActionRingIcon::Volume,
                custom_icon_path: None,
                is_sub_ring: false,
                adjust_label: Some("Volume".to_string()),
                status_value: Some("68%".to_string()),
                toggled_on: Some(true),
                keep_open: true,
                accent: Some(RingSlotAccent::Teal),
            },
        );
        let ring = cx.add_window(move |window, cx| {
            RingView::new(inv, commands, &live, Placement::Window, pointer, window, cx)
        });
        let initial_window_id = ring.window_id();

        // Update the same session_id in-place to a 2-level breadcrumb sub-ring.
        let mut sub_inv = invocation();
        sub_inv.breadcrumb = vec!["Media".into(), "Audio".into()];
        sub_inv.slots.insert(
            ActionRingSlot::Right,
            ActionRingPresentation {
                label: "Volume".to_string(),
                literal: true,
                icon: ActionRingIcon::Volume,
                custom_icon_path: None,
                is_sub_ring: false,
                adjust_label: Some("Volume".to_string()),
                status_value: Some("70%".to_string()),
                toggled_on: None,
                keep_open: true,
                accent: None,
            },
        );
        let updated = cx.update(|cx| update_existing_session(cx, &sub_inv));
        assert!(updated);
        assert_eq!(ring.window_id(), initial_window_id);

        // Drive keyboard navigation (`Tab` -> `Top`, `Tab` -> `Right`, `Confirm` enters adjust mode, `Right` steps +1).
        let _ = cx.update(|cx| {
            ring.update(cx, |view, window, cx| {
                view.handle_key_command(RingKeyCommand::CycleNext, window, cx);
                assert_eq!(view.hovered, Some(ActionRingSlot::Top));
                view.handle_key_command(RingKeyCommand::CycleNext, window, cx);
                assert_eq!(view.hovered, Some(ActionRingSlot::Right));
                view.handle_key_command(RingKeyCommand::Confirm, window, cx);
                assert!(view.keyboard_adjust_mode);
                view.handle_key_command(
                    RingKeyCommand::Direction(RingDirection::Right),
                    window,
                    cx,
                );
            })
        });

        // Drive horizontal drag scrubbing across the `Right` slot (`36 px` = `+2` steps) without triggering click-close.
        let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
        let centre = MEDIUM.window / 2.0;
        let right_pos = point(px(centre + MEDIUM.radius), px(centre));
        ring_cx.simulate_mouse_down(right_pos, MouseButton::Left, Modifiers::default());
        ring_cx.simulate_mouse_move(
            point(right_pos.x + px(36.0), right_pos.y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        ring_cx.simulate_mouse_up(
            point(right_pos.x + px(36.0), right_pos.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(
            !cx.windows().is_empty(),
            "scrubbing must keep the ring open"
        );

        let mut adjustments = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            if let OverlayCommand::Adjust { slot, steps, .. } = cmd {
                adjustments.push((slot, steps));
            }
        }
        assert!(
            adjustments.contains(&(ActionRingSlot::Right, 1)),
            "expected keyboard +1 step in {adjustments:?}"
        );
        let total_steps: i32 = adjustments.iter().map(|(_, s)| *s).sum();
        assert_eq!(
            total_steps, 3,
            "expected +1 key and +2 drag steps: {adjustments:?}"
        );
    }

    #[test]
    fn sub_ring_chrome_never_collides_with_any_hover_label() {
        let rects_overlap = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| -> bool {
            a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
        };
        for size in ActionRingSize::ALL {
            let geometry = Geometry::of(size);
            let title = geometry.sub_ring_title_rect();
            let back = geometry.sub_ring_back_rect();
            let (chrome_half_width, chrome_half_height) = geometry.sub_ring_chrome_half_extents();
            let centre = geometry.window / 2.0;
            assert!(
                title.2 / 2.0 <= chrome_half_width && (centre - title.1) <= chrome_half_height,
                "{size:?} title rect {title:?} must sit inside click-away chrome extents"
            );
            assert!(
                back.2 / 2.0 <= chrome_half_width
                    && (back.1 + back.3 - centre) <= chrome_half_height,
                "{size:?} back rect {back:?} must sit inside click-away chrome extents"
            );
            for slot in ActionRingSlot::ALL {
                let place = LabelPlace::of(slot, geometry);
                let label = (place.left, place.top, place.width, LABEL_MAX_HEIGHT);
                assert!(
                    !rects_overlap(label, title),
                    "{size:?} {slot:?} label {label:?} overlaps sub-ring title {title:?}"
                );
                assert!(
                    !rects_overlap(label, back),
                    "{size:?} {slot:?} label {label:?} overlaps sub-ring back {back:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn sub_ring_back_button_pops_sub_ring_and_title_click_does_not_activate_top(
        cx: &mut TestAppContext,
    ) {
        let live = Arc::new(ClickAwaySession::new());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let mut inv = invocation();
        inv.sub_ring_title = Some("Media Controls".to_string());
        inv.slots.insert(
            ActionRingSlot::Bottom,
            ActionRingPresentation {
                label: "Paste".to_string(),
                literal: true,
                icon: ActionRingIcon::Copy,
                custom_icon_path: None,
                is_sub_ring: false,
                adjust_label: None,
                status_value: None,
                toggled_on: None,
                keep_open: false,
                accent: None,
            },
        );
        let ring = cx.add_window(move |window, cx| {
            RingView::new(inv, commands, &live, Placement::Window, pointer, window, cx)
        });
        let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
        ring_cx.update(|window, cx| window.draw(cx).clear(cx));

        let title_bounds = ring_cx
            .debug_bounds("ring-sub-ring-title")
            .expect("sub-ring title rendered");
        ring_cx.simulate_click(title_bounds.center(), Modifiers::default());
        while let Ok(cmd) = sent.try_recv() {
            assert!(
                !matches!(cmd, OverlayCommand::Activate { .. }),
                "clicking sub-ring title must never fall through to slot 0: {cmd:?}"
            );
        }

        let back_bounds = ring_cx
            .debug_bounds("ring-sub-ring-back")
            .expect("sub-ring back rendered");
        ring_cx.simulate_click(back_bounds.center(), Modifiers::default());
        let mut cmds = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            cmds.push(cmd);
        }
        assert!(
            cmds.contains(&OverlayCommand::Cancel { session_id: 7 }),
            "clicking sub-ring back button must send Cancel: {cmds:?}"
        );
        assert!(
            !cmds
                .iter()
                .any(|cmd| matches!(cmd, OverlayCommand::Activate { .. })),
            "clicking sub-ring back must never activate Bottom slot: {cmds:?}"
        );
    }

    #[gpui::test]
    fn clicking_empty_sector_inside_footprint_keeps_ring_open(cx: &mut TestAppContext) {
        let live = Arc::new(ClickAwaySession::new());
        let (commands, mut sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let ring = cx.add_window(move |window, cx| {
            RingView::new(
                invocation(),
                commands,
                &live,
                Placement::Window,
                pointer,
                window,
                cx,
            )
        });
        let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
        let centre = MEDIUM.window / 2.0;
        // Right slot is empty in `invocation()`, and radius (76) is strictly inside footprint/2 (107).
        ring_cx.simulate_click(
            point(px(centre + MEDIUM.radius), px(centre)),
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(
            !cx.windows().is_empty(),
            "clicking an empty sector inside the ring footprint must not close the ring"
        );
        while let Ok(cmd) = sent.try_recv() {
            assert!(
                !matches!(
                    cmd,
                    OverlayCommand::Cancel { .. } | OverlayCommand::DismissAll { .. }
                ),
                "empty sector click must not dismiss: {cmd:?}"
            );
        }
    }

    #[gpui::test]
    fn moving_without_left_button_clears_stuck_drag_adjust(cx: &mut TestAppContext) {
        let live = Arc::new(ClickAwaySession::new());
        let (commands, _sent) = mpsc::unbounded_channel();
        let pointer = cx.new(|_| RingPointer::default());
        let mut inv = invocation();
        inv.slots.insert(
            ActionRingSlot::Right,
            ActionRingPresentation {
                label: "Volume".to_string(),
                literal: true,
                icon: ActionRingIcon::Volume,
                custom_icon_path: None,
                is_sub_ring: false,
                adjust_label: Some("Volume".to_string()),
                status_value: None,
                toggled_on: None,
                keep_open: true,
                accent: None,
            },
        );
        let ring = cx.add_window(move |window, cx| {
            RingView::new(inv, commands, &live, Placement::Window, pointer, window, cx)
        });
        let mut ring_cx = VisualTestContext::from_window(ring.into(), cx);
        let centre = MEDIUM.window / 2.0;
        let right_pos = point(px(centre + MEDIUM.radius), px(centre));
        ring_cx.simulate_mouse_down(right_pos, MouseButton::Left, Modifiers::default());
        assert!(ring.read_with(&ring_cx, |v, _| v.drag_adjust.is_some()).unwrap());

        // Simulate mouse moving back in after releasing left button outside the popup.
        ring_cx.simulate_mouse_move(
            point(right_pos.x + px(40.0), right_pos.y),
            None,
            Modifiers::default(),
        );
        assert!(
            ring.read_with(&ring_cx, |v, _| v.drag_adjust.is_none())
                .unwrap(),
            "drag_adjust must clear when left mouse button is no longer held"
        );
    }

    #[test]
    fn ring_colors_clamp_low_opacity_and_respect_high_contrast() {
        let low_dark = RingColors::resolve(WindowAppearance::Dark, 40, None);
        assert!(low_dark.slot.a >= 0.55);
        assert!(low_dark.label_fill.a >= 0.82);
        assert!((low_dark.sub_ring_dot_idle.l - 0.72).abs() < 1e-5);

        let low_light = RingColors::resolve(WindowAppearance::Light, 40, None);
        assert!(low_light.slot.a >= 0.55);
        assert!(low_light.label_fill.a >= 0.82);
        assert!((low_light.sub_ring_dot_idle.l - 0.44).abs() < 1e-5);

        let hc = fluent::OverlayHighContrast {
            window: gpui::rgb(0x0000_0000).into(),
            window_text: gpui::rgb(0x00FF_FFFF).into(),
            gray_text: gpui::rgb(0x003F_F23F).into(),
            highlight: gpui::rgb(0x001A_EBFF).into(),
            highlight_text: gpui::rgb(0x0000_0000).into(),
            btn_text: gpui::rgb(0x00FF_FF00).into(),
        };
        let resolved_hc = RingColors::resolve(WindowAppearance::Dark, 40, Some(hc));
        assert!(resolved_hc.high_contrast);
        assert!((resolved_hc.slot.a - 1.0).abs() < 1e-6);
        assert_eq!(resolved_hc.slot_border, hc.window_text);
        assert_eq!(resolved_hc.selected_fill, hc.highlight);
        assert_eq!(resolved_hc.selected_glyph, hc.highlight_text);
    }
}
