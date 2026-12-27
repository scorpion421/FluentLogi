//! Which keys the Keys tab shows, and where they sit on the keyboard render.
//!
//! [`key_surface`] answers both from one source. A Logi depot with
//! `device_keys_image` markers names every remappable key by its HID++
//! `0x1b04` control ID (the `_c<decimal>` suffix of the slot ID), so those
//! keys are shown as [`KeyTarget::Control`] at their marked position and bind
//! through the device's own HID++ diversion - the only path that reaches a
//! media or shortcut key, which the OS hook never sees. A keyboard depot
//! without such markers (the G513 family's pixel-marker files, or no depot
//! at all) falls back to the OS-hook F-row: Esc and F1-F19 as
//! [`KeyTarget::FunctionKey`], placed by the legacy pixel markers or by even
//! spacing. A keypad is never that keyboard - it carries no F-row at all.
//! Where its depot marks the grid keys - by the `_g<index>` suffix, since
//! the vendor report that carries their presses names no control ID - the
//! keys sit on the device render. Logi's own keypad depot marks none of
//! them, so for the stock MX Creative Keypad render OpenLogi carries the key
//! centres measured off that very render ([`stock_keypad_slots`]) and maps
//! the keys onto it the same way. Otherwise the known keypad shows its own
//! keys, the LCD grid keys and paging buttons, as the keycap layout the
//! device model describes ([`KeyTarget::Grid`]). Either way every key binds
//! per device like any control. Those keys are the keypad's identity fact
//! ([`DeviceRoute::keypad`](openlogi_core::hid::DeviceRoute::keypad)): a
//! number pad that is not that keypad has none of them, and is drawn from
//! its own markers like a keyboard.
//!
//! The G913 and G915 depot marks only its G-keys, on a canvas other than the
//! render it ships, so for that render OpenLogi carries the Esc, F-row, M-key
//! and G-key centres measured off it ([`g913_slots`]). Its G1-G5 and M keys
//! show once the user lets OpenLogi run them ([`GamingKeys`]): until then the
//! keyboard's onboard actions own them and there is nothing here to bind.

use std::collections::HashSet;

use openlogi_core::binding::{
    ButtonId, Cid, GKey, GKeyProfile, GKeySlot, GridKey, GridSlot, KeypadPage, ModeKey,
};
use openlogi_core::config::{FunctionKey, GamingKeyMode, KeyModifiers, KeyTrigger};
use openlogi_core::hid::{KeypadDescriptor, PhysicalKeyboardLayout};

use crate::services::assets::ResolvedAsset;
use crate::state::GamingKeys;

const FALLBACK_KEY_Y_FRAC: f32 = 0.153;
/// Legacy pixel-marker depots (G513 family) mark F1-F12 but not Esc. Esc sits
/// this many key pitches left of F1 on that chassis (measured on the render).
const ESC_LEFT_OF_F1_PITCHES: f32 = 1.55;
/// Logitech key markers are authored against a tighter internal keyboard
/// image. The rendered `front.png` includes a little more top/left padding, so
/// the raw marker lands high-left of the visible keycap center.
const FRONT_MARKER_X_OFFSET_FRAC: f32 = 0.02;
const FRONT_MARKER_Y_OFFSET_FRAC: f32 = 0.023;
/// Even-spacing fallback band (fractions of image width) when no metadata.
pub(super) const EVEN_SPACING_START: f32 = 0.04;
pub(super) const EVEN_SPACING_END: f32 = 0.96;

/// The metadata image entries that carry remappable-key markers. The
/// Easy-Switch host keys live under their own entry and are deliberately not
/// read: the host-switch session owns them.
const KEY_MARKER_IMAGES: [&str; 2] = ["device_keys_image", "device_buttons_image"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct KeyPoint {
    pub(super) x_frac: f32,
    pub(super) y_frac: f32,
}

/// What a key on the Keys tab binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyTarget {
    /// A HID++ control of the selected keyboard, bound per device and
    /// diverted by the agent while bound.
    Control(ButtonId),
    /// A keypad grid key on one binding page, bound per device like a control
    /// but identified by its position: the vendor report that carries its
    /// presses names no control. Layouts place page-1 slots; the view moves
    /// them to the page it is editing ([`Self::on_page`]).
    Grid(GridSlot),
    /// An OS-hook F-row trigger, bound globally across keyboards.
    FunctionKey(KeyTrigger),
    /// A G-series G-key in one M profile, bound per device. Layouts place
    /// M1 slots; the view moves them to the profile it is editing
    /// ([`Self::on_profile`]).
    GKey(GKeySlot),
    /// M1-M3 or MR: keys of their own in [`GamingKeyMode::NineButtons`],
    /// the profile switches otherwise.
    ModeKey(ModeKey),
}

impl KeyTarget {
    /// The first-page target for grid key `key`.
    pub(crate) const fn grid(key: GridKey) -> Self {
        Self::Grid(GridSlot {
            page: KeypadPage::FIRST,
            key,
        })
    }

    /// This target as the view edits it on `page`: a grid key moves to that
    /// page's slot; every other target has no pages and stays as it is.
    #[must_use]
    pub(crate) fn on_page(self, page: KeypadPage) -> Self {
        match self {
            Self::Grid(slot) => Self::Grid(GridSlot { page, ..slot }),
            other => other,
        }
    }

    /// This target as the view edits it in G-key `profile`: a G-key moves to
    /// that profile's slot; every other target stays as it is.
    #[must_use]
    pub(crate) fn on_profile(self, profile: GKeyProfile) -> Self {
        match self {
            Self::GKey(slot) => Self::GKey(GKeySlot { profile, ..slot }),
            other => other,
        }
    }

    /// Where this target's binding is stored: under a button of the selected
    /// device, or as a global F-row trigger.
    pub(crate) fn stored_as(&self) -> StoredAs<'_> {
        match self {
            Self::Control(button) => StoredAs::Device(*button),
            Self::Grid(slot) => StoredAs::Device(ButtonId::Grid(*slot)),
            Self::GKey(slot) => StoredAs::Device(ButtonId::GKey(*slot)),
            Self::ModeKey(key) => StoredAs::Device(ButtonId::ModeKey(*key)),
            Self::FunctionKey(trigger) => StoredAs::Global(trigger),
        }
    }

    /// The key's legend: a control's or grid key's localized catalog name,
    /// or the F-row trigger as it is written in `config.toml`.
    pub(crate) fn label(&self) -> String {
        self.label_for_layout(None)
    }

    /// The key's legend, substituting regional ISO/AZERTY/JIS printed keycap
    /// legends for extended `0x1b04` controls when `physical_layout` is known.
    pub(crate) fn label_for_layout(
        &self,
        physical_layout: Option<PhysicalKeyboardLayout>,
    ) -> String {
        match self {
            Self::Control(button) => control_legend_for_layout(*button, physical_layout),
            Self::Grid(slot) => rust_i18n::t!(slot.key.translation_key()).into_owned(),
            Self::FunctionKey(trigger) => trigger.to_string(),
            Self::GKey(slot) => {
                let key = rust_i18n::t!(slot.key.translation_key());
                if slot.profile == GKeyProfile::M1 {
                    key.into_owned()
                } else {
                    rust_i18n::t!(
                        "keyboard.g_key_in_profile",
                        key => key,
                        profile => slot.profile.label()
                    )
                    .into_owned()
                }
            }
            Self::ModeKey(key) => rust_i18n::t!(key.translation_key()).into_owned(),
        }
    }
}

/// Where a [`KeyTarget`]'s binding is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredAs<'a> {
    /// Under this button of the selected device, per open app profile.
    Device(ButtonId),
    /// As this OS-hook trigger, across keyboards.
    Global(&'a KeyTrigger),
}

/// A control's localized name; one OpenLogi has no catalog row for is the
/// generic word plus its number, `Control 0x01f3`.
fn control_legend(button: ButtonId) -> String {
    control_legend_for_layout(button, None)
}

fn control_legend_for_layout(
    button: ButtonId,
    physical_layout: Option<PhysicalKeyboardLayout>,
) -> String {
    if let Some(tkey) = button
        .cid()
        .and_then(|cid| physical_layout?.regional_cid_translation_key(cid.raw()))
    {
        return rust_i18n::t!(tkey).into_owned();
    }
    let name = rust_i18n::t!(crate::ui::action::button_translation_key(button));
    match button.cid().filter(|cid| cid.known().is_none()) {
        Some(cid) => format!("{name} {}", cid.hex()),
        None => name.into_owned(),
    }
}

/// Where a key slot is drawn on the Keys tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum KeyPlacement {
    /// Traditional depot/fallback callout badge with leader line (`callout_layout`).
    #[default]
    Callout,
    /// Calibrated extended `0x1b04` key rendered with an outer perimeter callout
    /// badge, leader line, and keycap target (grouped under Extended hardware
    /// keys in the docked overview rail).
    ExtendedCallout,
    /// Discovered dynamically via `0x1b04` on a keyboard without calibrated
    /// photo coordinates: fully remappable in the right-hand inspector rail.
    InspectorOnly,
}

impl KeyPlacement {
    /// Whether this slot participates in the outer perimeter callout cards,
    /// leader lines, and on-photo keycap hit targets.
    pub(super) const fn uses_callout(self) -> bool {
        matches!(self, Self::Callout | Self::ExtendedCallout)
    }
}

/// One key the tab shows: its target, legend, marker position as fractions of
/// the rendered image, and placement mode.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct KeySlotLayout {
    pub(super) target: KeyTarget,
    pub(super) legend: String,
    pub(super) point: KeyPoint,
    pub(super) placement: KeyPlacement,
}

/// The keys the device presents, and the surface that draws them.
pub(super) enum KeySurface {
    /// The device's photo with its keys placed on it: a keyboard's callout
    /// bubbles and leader lines, or a keypad's keys drawn on the render -
    /// the markers (or the stock keypad's measured centres) name the keys;
    /// without them a keyboard's slots land on the evenly spaced F-row band.
    Photo(Vec<KeySlotLayout>),
    /// A keypad's own keycap map: every key binds this device, the
    /// positions come from the device model, and no photo participates.
    Keypad(Vec<KeySlotLayout>),
}

impl KeySurface {
    pub(super) fn slots(self) -> Vec<KeySlotLayout> {
        match self {
            Self::Photo(slots) | Self::Keypad(slots) => slots,
        }
    }
}

/// Which keys the tab shows, and where. A depot with control markers is
/// the keyboard's own answer (photo path); the known `keypad` goes on
/// its render when the depot marks its grid or the render is the stock one
/// OpenLogi measured, else onto the device-model keycap map; any other
/// markerless device falls back to the OS-hook F-row, which is genuinely
/// that device's remappable surface only because a full keyboard really has
/// that row.
pub(super) fn key_surface(
    asset: Option<&ResolvedAsset>,
    keypad: Option<&KeypadDescriptor>,
    gaming: Option<GamingKeys>,
) -> KeySurface {
    if asset.is_some_and(shows_g_keys) {
        return KeySurface::Photo(g913_slots(gaming));
    }
    if let Some(asset) = asset {
        let marked = marker_slots(asset, keypad);
        if !marked.is_empty() {
            // A marked keypad goes onto the photo only once the depot marks
            // the grid too: paging-only markers would show two bubbles and
            // hide the nine keys the tab exists to bind, so until then the
            // device-model keycap map - which shows every key, always - is
            // the honest surface.
            let marks_grid = marked
                .iter()
                .any(|slot| matches!(slot.target, KeyTarget::Grid(_)));
            if marks_grid || keypad.is_none() {
                return KeySurface::Photo(marked);
            }
        }
        if keypad.is_some() {
            return stock_keypad_slots(asset)
                .map_or_else(|| KeySurface::Keypad(keypad_slots()), KeySurface::Photo);
        }
        if let Some(points) = legacy_pixel_key_points(asset) {
            return KeySurface::Photo(function_key_slots(points));
        }
    } else if keypad.is_some() {
        return KeySurface::Keypad(keypad_slots());
    }
    KeySurface::Photo(function_key_slots(fallback_key_points()))
}

/// Extend [`key_surface`] with dynamically discovered `0x1b04` divertable
/// hardware keys (`divertable_cids`) that Logitech's depot metadata omitted.
/// Extended keys are shown when `show_extended_keys` is enabled or when a key
/// already carries a custom binding in `bound_cids`.
pub(super) fn key_surface_with_extended(
    asset: Option<&ResolvedAsset>,
    keypad: Option<&KeypadDescriptor>,
    gaming: Option<GamingKeys>,
    divertable_cids: &[u16],
    show_extended_keys: bool,
    bound_cids: &HashSet<u16>,
    physical_layout: Option<PhysicalKeyboardLayout>,
) -> KeySurface {
    let surface = key_surface(asset, keypad, gaming);
    if keypad.is_some() {
        return surface;
    }
    let KeySurface::Photo(mut slots) = surface else {
        return surface;
    };
    if physical_layout.is_some() {
        for slot in &mut slots {
            if matches!(slot.target, KeyTarget::Control(_)) {
                slot.legend = slot.target.label_for_layout(physical_layout);
            }
        }
    }
    if divertable_cids.is_empty() {
        return KeySurface::Photo(slots);
    }
    let existing: HashSet<u16> = slots
        .iter()
        .filter_map(|slot| match slot.target {
            KeyTarget::Control(button) => button.cid().map(Cid::raw),
            _ => None,
        })
        .collect();
    for &cid in divertable_cids {
        if existing.contains(&cid) {
            continue;
        }
        if !show_extended_keys && !bound_cids.contains(&cid) {
            continue;
        }
        let target = KeyTarget::Control(ButtonId::control(cid));
        let (placement, point) = extended_key_placement(asset, cid);
        slots.push(KeySlotLayout {
            legend: target.label_for_layout(physical_layout),
            target,
            point,
            placement,
        });
    }
    KeySurface::Photo(slots)
}

/// Apply user-saved or active Studio keycap coordinate and visibility overrides
/// from `custom` onto `slots` (promoting `InspectorOnly` keys onto the photo
/// when `placed == Some(true)` or hiding callouts back to `InspectorOnly` when
/// `placed == Some(false)`).
pub(super) fn apply_custom_keyboard_layout(
    mut slots: Vec<KeySlotLayout>,
    custom: Option<&crate::services::custom_hardware::CustomHardwareLayout>,
) -> Vec<KeySlotLayout> {
    let Some(custom) = custom else {
        return slots;
    };
    if custom.keyboard_controls.is_empty() {
        return slots;
    }
    for slot in &mut slots {
        let key = crate::services::custom_hardware::encode_key_target(&slot.target);
        if let Some(ov) = custom.keyboard_controls.get(&key) {
            if let Some(xf) = ov.x_frac {
                slot.point.x_frac = xf.clamp(0.01, 0.99);
            }
            if let Some(yf) = ov.y_frac {
                slot.point.y_frac = yf.clamp(0.01, 0.99);
            }
            if let Some(placed) = ov.placed {
                slot.placement = if placed {
                    if slot.placement == KeyPlacement::InspectorOnly {
                        KeyPlacement::ExtendedCallout
                    } else {
                        slot.placement
                    }
                } else {
                    KeyPlacement::InspectorOnly
                };
            }
        }
    }
    slots
}

/// Calibrated keycap coordinates for extended `0x1b04` hardware keys on
/// full-size and compact 75% MX keyboards, rendered as outer perimeter callout
/// badges with leader lines. Unknown keyboards safely fall back to
/// [`KeyPlacement::InspectorOnly`].
fn extended_key_placement(asset: Option<&ResolvedAsset>, cid: u16) -> (KeyPlacement, KeyPoint) {
    let depot = asset.map(|a| a.depot.to_ascii_lowercase());
    let is_compact_75 = depot
        .as_deref()
        .is_some_and(|d| d.contains("mx_mechanical_mini") || d.contains("mx_keys_mini"));
    let is_fullsize_mx = !is_compact_75
        && depot.as_deref().is_some_and(|d| {
            d.contains("mx_mechanical") || d.contains("mx_keys") || d.contains("craft")
        });
    let coords = if is_fullsize_mx {
        match cid {
            0x010b => Some((0.030, 0.276)), // Grave / ^
            0x010c => Some((0.041, 0.423)), // Tab
            0x011e => Some((0.639, 0.423)), // Backslash / #
            0x0117 => Some((0.702, 0.423)), // Delete
            0x010d => Some((0.046, 0.569)), // Caps Lock
            0x010e => Some((0.057, 0.715)), // Left Shift
            0x0115 => Some((0.611, 0.715)), // Right Shift
            0x010f => Some((0.035, 0.861)), // Left Ctrl
            0x0110 => Some((0.091, 0.861)), // Left Win
            0x0111 => Some((0.146, 0.861)), // Left Alt
            0x0112 => Some((0.478, 0.861)), // Right Alt / AltGr
            0x0113 => Some((0.589, 0.861)), // Right Win
            0x0114 => Some((0.644, 0.861)), // Right Ctrl
            _ => None,
        }
    } else if is_compact_75 {
        match cid {
            0x0117 => Some((0.962, 0.145)), // Delete (top-right on 75%)
            0x010b => Some((0.038, 0.285)), // Grave
            0x010c => Some((0.052, 0.425)), // Tab
            0x011e => Some((0.895, 0.425)), // Backslash
            0x010d => Some((0.060, 0.568)), // Caps Lock
            0x010e => Some((0.075, 0.712)), // Left Shift
            0x0115 => Some((0.835, 0.712)), // Right Shift
            0x010f => Some((0.044, 0.856)), // Left Ctrl
            0x0110 => Some((0.112, 0.856)), // Left Win
            0x0111 => Some((0.180, 0.856)), // Left Alt
            0x0112 => Some((0.632, 0.856)), // Right Alt
            0x0114 => Some((0.765, 0.856)), // Right Ctrl
            _ => None,
        }
    } else {
        None
    };
    match coords {
        Some((x_frac, y_frac)) => (KeyPlacement::ExtendedCallout, KeyPoint { x_frac, y_frac }),
        None => (
            KeyPlacement::InspectorOnly,
            KeyPoint {
                x_frac: 0.0,
                y_frac: 0.0,
            },
        ),
    }
}

/// The slots `key_surface` drew - a test convenience; render consumes the
/// surface itself to pick the pane.
#[cfg(test)]
pub(super) fn key_slots(
    asset: Option<&ResolvedAsset>,
    keypad: Option<&KeypadDescriptor>,
) -> Vec<KeySlotLayout> {
    key_surface(asset, keypad, None).slots()
}

/// The depots that ship the render [`g913_slots`] was measured on: the
/// G913's, and the G915's copy of it.
const G913_DEPOTS: [&str; 2] = ["g913", "g915"];
/// Size of the G913 render the F-row and M-key centres were measured on.
const G913_RENDER: (f32, f32) = (3600., 1125.);
/// Size of the canvas the depot's own G-key markers were authored on - the
/// same render, scaled.
const G913_MARKER_CANVAS: (f32, f32) = (3850., 1202.);

/// Whether `asset` shows the G913 render: one of [`G913_DEPOTS`], or a G913
/// or G915 that resolved to another depot of the same render. The G915 X has
/// a depot and render of its own and is not this one. Only this render
/// places G-keys, so only on it does the tab offer to run them.
pub(super) fn shows_g_keys(asset: &ResolvedAsset) -> bool {
    G913_DEPOTS
        .iter()
        .any(|depot| asset.depot.eq_ignore_ascii_case(depot))
        || ["G913", "G915"]
            .iter()
            .any(|name| asset.display_name.eq_ignore_ascii_case(name))
}

/// The G913 render's keys: Esc and F1-F12 always, plus the gaming cluster
/// while OpenLogi runs it - M1-M3 when the keyboard reports them, MR only as
/// a key of its own in nine-key mode (otherwise it keeps recording macros on
/// the keyboard), and G1-G5 down the left edge. Centres were measured on the
/// render ([`G913_RENDER`]) and, for the G-keys, taken from the depot's own
/// markers ([`G913_MARKER_CANVAS`]).
fn g913_slots(gaming: Option<GamingKeys>) -> Vec<KeySlotLayout> {
    const F_ROW_X: [f32; 13] = [
        320., 567., 715., 864., 1013., 1240., 1388., 1535., 1683., 1914., 2063., 2211., 2359.,
    ];
    const F_ROW_Y: f32 = 270.;
    const MODE_KEY_X: [f32; 4] = [576., 714., 853., 992.];
    const MODE_KEY_Y: f32 = 97.;
    const G_KEY_X: f32 = 154.;
    const G_KEY_Y: [f32; 5] = [483., 637., 791., 945., 1099.];

    let (w, h) = G913_RENDER;
    let mut slots = function_key_slots(
        F_ROW_X
            .into_iter()
            .map(|x| KeyPoint {
                x_frac: x / w,
                y_frac: F_ROW_Y / h,
            })
            .collect(),
    );
    let Some(gaming) = gaming.filter(|gaming| gaming.software_control) else {
        return slots;
    };
    let nine_keys = gaming.mode == GamingKeyMode::NineButtons;
    let mode_keys = ModeKey::ALL.into_iter().zip(MODE_KEY_X).filter(|(key, _)| {
        if key.profile().is_some() {
            gaming.m_keys
        } else {
            gaming.macro_record && nine_keys
        }
    });
    let (marker_w, marker_h) = G913_MARKER_CANVAS;
    let g_keys = GKey::ALL.into_iter().zip(G_KEY_Y).map(|(key, y)| {
        (
            KeyTarget::GKey(GKeySlot {
                profile: GKeyProfile::M1,
                key,
            }),
            KeyPoint {
                x_frac: G_KEY_X / marker_w,
                y_frac: y / marker_h,
            },
        )
    });
    slots.extend(
        mode_keys
            .map(|(key, x)| {
                (
                    KeyTarget::ModeKey(key),
                    KeyPoint {
                        x_frac: x / w,
                        y_frac: MODE_KEY_Y / h,
                    },
                )
            })
            .chain(g_keys)
            .map(|(target, point)| KeySlotLayout {
                legend: target.label(),
                target,
                point,
                placement: KeyPlacement::Callout,
            }),
    );
    slots
}

/// Schematic keycap geometry, in CSS px. `function_row`'s `KeypadPane`
/// sizes its canvas and its caps from these same constants.
pub(super) const KEYCAP_W: f32 = 96.;
pub(super) const KEYCAP_H: f32 = 64.;
/// The paging keys read as lower caps under the grid.
pub(super) const KEYCAP_PAGING_H: f32 = 40.;
pub(super) const KEYCAP_GAP: f32 = 12.;

/// Whether `cid` marks one of the keypad's paging keys ([`Cid::PAGING`],
/// printed `‹` and `›`). A marked keypad's depot
/// may address them beside the grid like any other control; the schematic
/// draws them as the lower caps they physically are.
#[must_use]
pub(super) fn is_paging_cid(cid: Cid) -> bool {
    Cid::PAGING.contains(&cid)
}

/// The canvas keycap points are fractions of: three columns, three grid
/// rows, and a paging row, one gap between every cell.
pub(super) fn keypad_canvas() -> (f32, f32) {
    (
        3.0 * (KEYCAP_W + KEYCAP_GAP) - KEYCAP_GAP,
        3.0 * (KEYCAP_H + KEYCAP_GAP) + KEYCAP_GAP + KEYCAP_PAGING_H,
    )
}

/// The centre of cell `(col, row)` on the keycap canvas.
#[expect(
    clippy::cast_precision_loss,
    reason = "keypad cell indices are single digits"
)]
fn keycap_point(col: usize, row: usize) -> KeyPoint {
    let (w, h) = keypad_canvas();
    KeyPoint {
        x_frac: ((col as f32) * (KEYCAP_W + KEYCAP_GAP) + KEYCAP_W / 2.0) / w,
        y_frac: ((row as f32) * (KEYCAP_H + KEYCAP_GAP) + KEYCAP_H / 2.0) / h,
    }
}

/// The keypad's keys in physical reading order: the nine LCD keys
/// row-major, then left and right paging under the first two grid columns
/// as they sit on the chassis. Their identities are the ones OpenLogi
/// binds by - grid positions, and the two controls catalogued for the
/// keypad's paging feature - placed by `grid_point(row, col)` and
/// `paging_point(col)`.
fn keypad_layout(
    grid_point: impl Fn(usize, usize) -> KeyPoint,
    paging_point: impl Fn(usize) -> KeyPoint,
) -> Vec<KeySlotLayout> {
    let mut slots: Vec<KeySlotLayout> = GridKey::ALL
        .iter()
        .map(|key| {
            let position = key.position();
            KeySlotLayout {
                legend: rust_i18n::t!(key.translation_key()).into_owned(),
                target: KeyTarget::grid(*key),
                point: grid_point(usize::from(position.row), usize::from(position.col)),
                placement: KeyPlacement::Callout,
            }
        })
        .collect();
    for (col, cid) in Cid::PAGING.into_iter().enumerate() {
        let button = ButtonId::Control(cid);
        slots.push(KeySlotLayout {
            legend: control_legend(button),
            target: KeyTarget::Control(button),
            point: paging_point(col),
            placement: KeyPlacement::Callout,
        });
    }
    slots
}

/// The keypad's keys on the schematic keycap canvas.
#[expect(
    clippy::cast_precision_loss,
    reason = "keypad cell indices are single digits"
)]
fn keypad_slots() -> Vec<KeySlotLayout> {
    let (w, h) = keypad_canvas();
    keypad_layout(
        |row, col| keycap_point(col, row),
        |col| KeyPoint {
            x_frac: ((col as f32) * (KEYCAP_W + KEYCAP_GAP) + KEYCAP_W / 2.0) / w,
            y_frac: (3.0 * (KEYCAP_H + KEYCAP_GAP) + KEYCAP_GAP + KEYCAP_PAGING_H / 2.0) / h,
        },
    )
}

/// The depot whose stock render [`stock_keypad_slots`] was measured on.
const STOCK_KEYPAD_DEPOT: &str = "mx_creative_keypad";
/// That render's size, `front_core.png`. A re-staged render of any other
/// size is no longer the one measured, so the keys fall back to the
/// schematic rather than landing off the keys.
const STOCK_KEYPAD_RENDER: (u32, u32) = (935, 1105);
/// Key centres on the stock render, in its pixels: the LCD grid's columns
/// and rows, and the paging keys' row and columns.
const STOCK_GRID_COLS_PX: [f32; 3] = [233., 471., 709.];
const STOCK_GRID_ROWS_PX: [f32; 3] = [229., 467.5, 706.];
const STOCK_PAGING_COLS_PX: [f32; 2] = [233., 473.];
const STOCK_PAGING_ROW_PX: f32 = 906.5;

/// A key's outline on the keypad render, in px of the render as drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct KeyShape {
    pub(super) w: f32,
    pub(super) h: f32,
    /// Corner radii: top left, top right, bottom right, bottom left.
    pub(super) radii: [f32; 4],
}

/// Key outlines on the stock render, in its pixels. Most corners are the
/// keycaps' small radius; the chassis' own curve gives the grid's outer top
/// corners and the paging keys' outer bottom corners a wide one.
const GRID_KEY_PX: f32 = 200.;
const PAGING_KEY_PX: (f32, f32) = (200., 127.);
const KEY_CORNER_PX: f32 = 22.;
const KEY_OUTER_CORNER_PX: f32 = 60.;
const PAGING_TOP_CORNER_PX: f32 = 18.;
const PAGING_INNER_CORNER_PX: f32 = 24.;
const PAGING_OUTER_CORNER_PX: f32 = 55.;

/// The outline of the key `target` names on a keypad render `render_w` px
/// wide - the stock render's measured key, scaled to the drawn render.
#[expect(
    clippy::cast_precision_loss,
    reason = "render dimensions are a few thousand pixels at most"
)]
pub(super) fn photo_key_shape(target: &KeyTarget, render_w: f32) -> KeyShape {
    let (k, outer) = (KEY_CORNER_PX, KEY_OUTER_CORNER_PX);
    let ((w, h), radii) = match target {
        KeyTarget::Grid(slot) => (
            (GRID_KEY_PX, GRID_KEY_PX),
            match slot.key {
                GridKey::TopLeft => [outer, k, k, k],
                GridKey::TopRight => [k, outer, k, k],
                _ => [k; 4],
            },
        ),
        KeyTarget::Control(button) if button.cid() == Some(Cid::LEFT_PAGING) => (
            PAGING_KEY_PX,
            [
                PAGING_TOP_CORNER_PX,
                PAGING_TOP_CORNER_PX,
                PAGING_INNER_CORNER_PX,
                PAGING_OUTER_CORNER_PX,
            ],
        ),
        KeyTarget::Control(button) if button.cid() == Some(Cid::RIGHT_PAGING) => (
            PAGING_KEY_PX,
            [
                PAGING_TOP_CORNER_PX,
                PAGING_TOP_CORNER_PX,
                PAGING_OUTER_CORNER_PX,
                PAGING_INNER_CORNER_PX,
            ],
        ),
        KeyTarget::Control(_)
        | KeyTarget::FunctionKey(_)
        | KeyTarget::GKey(_)
        | KeyTarget::ModeKey(_) => ((GRID_KEY_PX, GRID_KEY_PX), [k; 4]),
    };
    let scale = render_w / STOCK_KEYPAD_RENDER.0 as f32;
    KeyShape {
        w: w * scale,
        h: h * scale,
        radii: radii.map(|r| r * scale),
    }
}

/// The MX Creative Keypad's keys on its stock render, or `None` when
/// `asset` is not that render. Logi's depot marks none of the keypad's keys
/// (Options+ lays them out itself), so OpenLogi carries their centres,
/// measured off the render the tab shows, the way a marked depot would
/// place them.
#[expect(
    clippy::cast_precision_loss,
    reason = "render dimensions are a few thousand pixels at most"
)]
fn stock_keypad_slots(asset: &ResolvedAsset) -> Option<Vec<KeySlotLayout>> {
    if asset.depot != STOCK_KEYPAD_DEPOT
        || (asset.png_width, asset.png_height) != STOCK_KEYPAD_RENDER
    {
        return None;
    }
    let (w, h) = (STOCK_KEYPAD_RENDER.0 as f32, STOCK_KEYPAD_RENDER.1 as f32);
    Some(keypad_layout(
        |row, col| KeyPoint {
            x_frac: STOCK_GRID_COLS_PX[col] / w,
            y_frac: STOCK_GRID_ROWS_PX[row] / h,
        },
        |col| KeyPoint {
            x_frac: STOCK_PAGING_COLS_PX[col] / w,
            y_frac: STOCK_PAGING_ROW_PX / h,
        },
    ))
}

/// The depot's marked keys as key slots, each named by what its slot ID
/// decodes to: a control's `_c<decimal>` or a grid key's `_g<index>` (see
/// [`key_surface`]). The keys above the numpad and down the right edge of a
/// keyboard follow the F-row: one slot per key, ordered top row first, then
/// left to right.
///
/// One slot per key. The image groups are read in [`KEY_MARKER_IMAGES`]
/// order, so a key `device_keys_image` marks keeps that position even if
/// `device_buttons_image` marks it again elsewhere: the keys image is what
/// the marker calibration was measured against.
fn marker_slots(asset: &ResolvedAsset, keypad: Option<&KeypadDescriptor>) -> Vec<KeySlotLayout> {
    // Rows are banded by y; within a band, left to right. Markers on one
    // physical row differ by well under a band.
    const ROW_BAND: f32 = 0.06;
    // The canvas correction exists for Logitech-authored keyboard markers.
    // A keypad depot is OpenLogi's own - its markers are authored against
    // the render the photo shows, so their centres land as authored.
    let canvas_calibrated = keypad.is_none();
    let mut seen_controls = HashSet::new();
    let mut seen_grid = HashSet::new();
    let mut slots: Vec<KeySlotLayout> = KEY_MARKER_IMAGES
        .iter()
        .flat_map(|key| {
            asset
                .metadata
                .images
                .iter()
                .filter(move |img| img.key == *key)
        })
        .flat_map(|img| img.assignments.iter())
        .filter_map(|assignment| {
            let target = if let Some(cid) = assignment.control_id() {
                let button = ButtonId::control(cid);
                seen_controls
                    .insert(button)
                    .then_some(KeyTarget::Control(button))?
            } else {
                let key = GridKey::from_index(assignment.grid_index()?)?;
                seen_grid
                    .insert(key.index())
                    .then_some(KeyTarget::grid(key))?
            };
            let raw = KeyPoint {
                x_frac: assignment.marker.x / 100.0,
                y_frac: assignment.marker.y / 100.0,
            };
            Some(KeySlotLayout {
                legend: target.label(),
                point: if canvas_calibrated {
                    calibrated_marker_point(raw)
                } else {
                    raw
                },
                target,
                placement: KeyPlacement::Callout,
            })
        })
        .collect();
    slots.sort_by(|a, b| {
        let row_a = (a.point.y_frac / ROW_BAND).floor();
        let row_b = (b.point.y_frac / ROW_BAND).floor();
        row_a
            .total_cmp(&row_b)
            .then_with(|| a.point.x_frac.total_cmp(&b.point.x_frac))
    });
    slots
}

/// Esc and F1-Fn over `points`, one per point.
fn function_key_slots(points: Vec<KeyPoint>) -> Vec<KeySlotLayout> {
    FunctionKey::ALL
        .into_iter()
        .zip(points)
        .map(|(key, point)| KeySlotLayout {
            target: KeyTarget::FunctionKey(KeyTrigger {
                keycode: key.keycode(),
                modifiers: KeyModifiers::default(),
            }),
            legend: key.label().to_owned(),
            point,
            placement: KeyPlacement::Callout,
        })
        .collect()
}

#[cfg(test)]
pub(super) fn key_x_fractions(asset: Option<&ResolvedAsset>) -> Vec<f32> {
    key_slots(asset, None)
        .into_iter()
        .map(|slot| slot.point.x_frac)
        .collect()
}

/// Key points from a legacy pixel-marker depot (the G513 family), or `None`
/// when the asset isn't one.
///
/// Legacy `metadata*.json` files mark each F-key's cap-face centre in
/// *absolute pixels* of the authored canvas (`origin`), not percentages. The
/// markers only apply when that canvas is the render we actually cached -
/// the same depot also ships marker sets authored against other variants'
/// renders (the G513's `metadata.json` belongs to the G512 banner render) -
/// so a depot whose `origin` doesn't match the PNG is rejected rather than
/// misplacing every callout.
fn legacy_pixel_key_points(asset: &ResolvedAsset) -> Option<Vec<KeyPoint>> {
    let img = asset
        .metadata
        .images
        .iter()
        .find(|img| img.key == "device_image" && !img.assignments.is_empty())?;
    if img.origin.width != asset.png_width || img.origin.height != asset.png_height {
        return None;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "depot image dimensions are a few thousand pixels at most"
    )]
    let (w, h) = (img.origin.width as f32, img.origin.height as f32);

    let mut markers: Vec<KeyPoint> = img
        .assignments
        .iter()
        .map(|asg| asg.marker)
        // Percent-schema depots never exceed 100 on either axis; anything
        // beyond is a pixel coordinate. Mixed files don't exist in the wild,
        // but a percent marker slipping through would land off by 27x.
        .filter(|m| m.x > 100. || m.y > 100.)
        .map(|m| KeyPoint {
            x_frac: (m.x / w).clamp(0.0, 1.0),
            y_frac: (m.y / h).clamp(0.0, 1.0),
        })
        .collect();
    if markers.len() < 2 || markers.len() > FunctionKey::ALL.len() - 1 {
        return None;
    }
    markers.sort_by(|a, b| a.x_frac.total_cmp(&b.x_frac));

    // The depots mark F1..Fn but never Esc; place it left of F1 by the F-row's
    // own key pitch so it stays registered at any render size.
    let pitch = median_pitch(&markers)?;
    let first = markers[0];
    let esc = KeyPoint {
        x_frac: (first.x_frac - ESC_LEFT_OF_F1_PITCHES * pitch).max(0.0),
        y_frac: first.y_frac,
    };

    let mut out = Vec::with_capacity(markers.len() + 1);
    out.push(esc);
    out.extend(markers);
    Some(out)
}

/// Median gap between adjacent marker x positions - the F-row's key pitch.
/// The median rides out the wider inter-cluster gaps (F4→F5, F8→F9).
fn median_pitch(sorted_markers: &[KeyPoint]) -> Option<f32> {
    let mut gaps: Vec<f32> = sorted_markers
        .windows(2)
        .map(|pair| pair[1].x_frac - pair[0].x_frac)
        .filter(|gap| *gap > 0.)
        .collect();
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_by(f32::total_cmp);
    Some(gaps[gaps.len() / 2])
}

fn calibrated_marker_point(raw: KeyPoint) -> KeyPoint {
    KeyPoint {
        x_frac: (raw.x_frac + FRONT_MARKER_X_OFFSET_FRAC).clamp(0.0, 1.0),
        y_frac: (raw.y_frac + FRONT_MARKER_Y_OFFSET_FRAC).clamp(0.0, 1.0),
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "FunctionKey::ALL is a fixed table of a dozen entries"
)]
fn fallback_key_x_fractions() -> Vec<f32> {
    let count = FunctionKey::ALL.len();
    let step = (EVEN_SPACING_END - EVEN_SPACING_START) / (count - 1) as f32;
    (0..count)
        .map(|i| EVEN_SPACING_START + (i as f32) * step)
        .collect()
}

fn fallback_key_points() -> Vec<KeyPoint> {
    fallback_key_x_fractions()
        .into_iter()
        .map(|x_frac| KeyPoint {
            x_frac,
            y_frac: FALLBACK_KEY_Y_FRAC,
        })
        .collect()
}

#[cfg(test)]
mod extended_key_tests {
    use super::*;
    use openlogi_assets::Metadata;

    fn mx_mechanical_asset() -> ResolvedAsset {
        let metadata: Metadata = serde_json::from_str(
            r#"{"images":[{"key":"device_keys_image","origin":{"width":1000,"height":400},"assignments":[
                {"slotId":"mx_mechanical_f1_c199","marker":{"x":10,"y":10}}
            ]}]}"#,
        )
        .expect("metadata parses");
        ResolvedAsset {
            depot: "mx_mechanical".into(),
            display_name: "MX Mechanical".into(),
            kind: None,
            image_path: "front.png".into(),
            hero_image_path: None,
            glow: None,
            metadata,
            png_width: 1000,
            png_height: 400,
            side_view: None,
            custom_layout: None,
            custom_scope_slug: None,
        }
    }

    #[test]
    fn mx_mechanical_unlocks_all_13_extended_cids_as_perimeter_callouts() {
        let asset = mx_mechanical_asset();
        let all_13: [u16; 13] = [
            0x010b, 0x010c, 0x010d, 0x010e, 0x010f, 0x0110, 0x0111, 0x0112, 0x0113, 0x0114, 0x0115,
            0x0117, 0x011e,
        ];
        let empty = HashSet::new();

        // Toggle off and no custom bindings -> only base depot callout keys.
        let hidden =
            key_surface_with_extended(Some(&asset), None, None, &all_13, false, &empty, None);
        assert_eq!(hidden.slots().len(), 1);

        // Toggle off, Delete customized -> Delete stays visible as ExtendedCallout.
        let bound = HashSet::from([0x0117_u16]);
        let with_bound =
            key_surface_with_extended(Some(&asset), None, None, &all_13, false, &bound, None);
        let slots_bound = with_bound.slots();
        assert_eq!(slots_bound.len(), 2);
        assert_eq!(slots_bound[1].placement, KeyPlacement::ExtendedCallout);
        assert!(slots_bound[1].placement.uses_callout());
        assert_eq!(
            slots_bound[1].target,
            KeyTarget::Control(ButtonId::control(0x0117))
        );

        // Toggle on -> all 13 extended keys unlocked as outer perimeter callouts.
        let shown =
            key_surface_with_extended(Some(&asset), None, None, &all_13, true, &empty, None);
        let slots = shown.slots();
        assert_eq!(slots.len(), 1 + all_13.len());
        assert_eq!(slots[0].placement, KeyPlacement::Callout);
        for slot in &slots[1..] {
            assert_eq!(slot.placement, KeyPlacement::ExtendedCallout);
            assert!(slot.placement.uses_callout());
            assert!(slot.point.x_frac > 0.0 && slot.point.y_frac > 0.0);
        }
    }

    #[test]
    fn regional_physical_layouts_translate_extended_cids_without_changing_button_identity() {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        let asset = mx_mechanical_asset();
        let cids: [u16; 3] = [0x010b, 0x011e, 0x0112];
        let empty = HashSet::new();

        rust_i18n::set_locale("en");

        // German (0x04) in English UI -> ^ Key, # Key, Alt Gr Key
        let de_layout = PhysicalKeyboardLayout::from_raw(0x04);
        assert_eq!(de_layout, Some(PhysicalKeyboardLayout::German));
        let de_slots =
            key_surface_with_extended(Some(&asset), None, None, &cids, true, &empty, de_layout)
                .slots();
        assert_eq!(de_slots[1].legend, "^ Key");
        assert_eq!(de_slots[2].legend, "# Key");
        assert_eq!(de_slots[3].legend, "Alt Gr Key");
        assert_eq!(
            de_slots[1].target,
            KeyTarget::Control(ButtonId::control(0x010b))
        );
        assert_eq!(
            de_slots[2].target,
            KeyTarget::Control(ButtonId::control(0x011e))
        );
        assert_eq!(
            de_slots[3].target,
            KeyTarget::Control(ButtonId::control(0x0112))
        );

        // French (0x05) in English UI -> superscript-two Key, * Key, Alt Gr Key
        let fr_layout = PhysicalKeyboardLayout::from_raw(0x05);
        assert_eq!(fr_layout, Some(PhysicalKeyboardLayout::French));
        let fr_slots =
            key_surface_with_extended(Some(&asset), None, None, &cids, true, &empty, fr_layout)
                .slots();
        assert_eq!(fr_slots[1].legend, "\u{00b2} Key");
        assert_eq!(fr_slots[2].legend, "* Key");
        assert_eq!(fr_slots[3].legend, "Alt Gr Key");

        // US (0x01) and None keep standard ANSI legends while preserving CIDs.
        let us_layout = PhysicalKeyboardLayout::from_raw(0x01);
        assert_eq!(us_layout, Some(PhysicalKeyboardLayout::Us));
        let us_slots =
            key_surface_with_extended(Some(&asset), None, None, &cids, true, &empty, us_layout)
                .slots();
        let none_slots =
            key_surface_with_extended(Some(&asset), None, None, &cids, true, &empty, None).slots();
        assert_eq!(us_slots[1].legend, none_slots[1].legend);
        assert_eq!(us_slots[2].legend, none_slots[2].legend);
        assert_eq!(us_slots[3].legend, none_slots[3].legend);
        assert_ne!(us_slots[1].legend, de_slots[1].legend);
        assert_ne!(us_slots[2].legend, de_slots[2].legend);
        assert_ne!(us_slots[3].legend, de_slots[3].legend);

        // German UI locale ("de") localizes the regional key legends too.
        rust_i18n::set_locale("de");
        let de_localized =
            key_surface_with_extended(Some(&asset), None, None, &cids, true, &empty, de_layout)
                .slots();
        assert_eq!(
            de_localized[1].legend,
            rust_i18n::t!("keyboard.regional_circumflex_key").as_ref()
        );
        assert_eq!(
            de_localized[2].legend,
            rust_i18n::t!("keyboard.regional_hash_key").as_ref()
        );
        assert_eq!(
            de_localized[3].legend,
            rust_i18n::t!("keyboard.regional_alt_gr_key").as_ref()
        );
        rust_i18n::set_locale("en");
    }
}
