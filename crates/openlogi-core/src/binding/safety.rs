//! Pure safety invariants and warning-tier classification for input bindings.
//!
//! Shared by both the desktop UI (`AppState`) and the background agent
//! (`capture_plan`, `orchestrator`) so even a hand-edited `config.toml` cannot
//! lock the user out of primary mouse clicks.

use std::collections::BTreeMap;

use super::action::Action;
use super::button::ButtonId;
use super::value::Binding;

/// Physical pointer buttons considered when checking whether a pointing device
/// still exposes a reachable primary click (`Action::LeftClick`).
pub const PRIMARY_CLICK_CANDIDATES: [ButtonId; 5] = [
    ButtonId::LeftClick,
    ButtonId::RightClick,
    ButtonId::MiddleClick,
    ButtonId::Back,
    ButtonId::Forward,
];

/// Non-blocking UI revert timeout for Tier 2 caution controls.
pub const SAFETY_REVERT_SECONDS: u64 = 15;

/// Three-tier warning classification for safety-sensitive controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningTier {
    /// Standard media, function, or navigation key requiring no safety notice.
    None,
    /// Tier 1: Informational badge plus quick factory reset (no countdown).
    ExtendedInfo,
    /// Tier 2: Caution InfoBar coupled to a non-blocking 15-second revert timer.
    CautionRevert15s,
    /// Tier 3: Hard-blocked invariant or explicit confirmation guard.
    CriticalGuard,
}

/// Whether `binding` directly triggers [`Action::LeftClick`] on a plain click
/// or short tap.
#[must_use]
pub fn binding_provides_left_click(binding: &Binding) -> bool {
    match binding {
        Binding::Single(Action::LeftClick) => true,
        Binding::LongPress(lp) => *lp.short() == Action::LeftClick,
        Binding::Single(_) | Binding::Gesture(_) | Binding::WheelHold(_) => false,
    }
}

/// Verify the `Last-Left-Click-Standing` invariant for a single binding scope
/// (default profile, per-app overlay, MX-Shift layer, or hardware remap table).
///
/// Only applies when `available_buttons` includes [`ButtonId::LeftClick`]
/// (pointing devices). Pure keyboards return `true`.
#[must_use]
pub fn ensures_reachable_left_click<'a, F>(
    available_buttons: &[ButtonId],
    resolve_binding: F,
    hardware_remaps: &BTreeMap<ButtonId, ButtonId>,
) -> bool
where
    F: Fn(ButtonId) -> Option<&'a Binding>,
{
    if !available_buttons.contains(&ButtonId::LeftClick) {
        return true;
    }

    for candidate in PRIMARY_CLICK_CANDIDATES {
        if !available_buttons.contains(&candidate) {
            continue;
        }
        if let Some(binding) = resolve_binding(candidate) {
            if binding_provides_left_click(binding) {
                return true;
            }
        } else {
            let effective_hw = hardware_remaps
                .get(&candidate)
                .copied()
                .unwrap_or(candidate);
            if effective_hw == ButtonId::LeftClick {
                return true;
            }
        }
    }

    false
}

/// Atomically swap [`ButtonId::LeftClick`] and [`ButtonId::RightClick`] in
/// `bindings` without ever passing through a state that lacks a left click.
///
/// If the map already holds a clean swapped pair (`LeftClick -> RightClick` and
/// `RightClick -> LeftClick`), calling this again restores both back to native
/// (removing both overrides).
pub fn atomic_swap_primary_clicks(bindings: &mut BTreeMap<ButtonId, Binding>) {
    let already_swapped = matches!(
        (
            bindings.get(&ButtonId::LeftClick),
            bindings.get(&ButtonId::RightClick),
        ),
        (
            Some(Binding::Single(Action::RightClick)),
            Some(Binding::Single(Action::LeftClick)),
        )
    );
    if already_swapped {
        bindings.remove(&ButtonId::LeftClick);
        bindings.remove(&ButtonId::RightClick);
    } else {
        bindings.insert(ButtonId::LeftClick, Binding::Single(Action::RightClick));
        bindings.insert(ButtonId::RightClick, Binding::Single(Action::LeftClick));
    }
}

/// Atomically swap [`ButtonId::LeftClick`] and [`ButtonId::RightClick`] inside
/// a per-application or MX-Shift `Action` map.
pub fn atomic_swap_primary_click_actions(actions: &mut BTreeMap<ButtonId, Action>) {
    let already_swapped = matches!(
        (
            actions.get(&ButtonId::LeftClick),
            actions.get(&ButtonId::RightClick),
        ),
        (Some(Action::RightClick), Some(Action::LeftClick))
    );
    if already_swapped {
        actions.remove(&ButtonId::LeftClick);
        actions.remove(&ButtonId::RightClick);
    } else {
        actions.insert(ButtonId::LeftClick, Action::RightClick);
        actions.insert(ButtonId::RightClick, Action::LeftClick);
    }
}

/// Classify the safety warning tier for a mouse button or `0x1b04` keyboard CID.
#[must_use]
pub const fn warning_tier_for_button(button: ButtonId) -> WarningTier {
    match button {
        ButtonId::LeftClick | ButtonId::RightClick => WarningTier::CautionRevert15s,
        ButtonId::Control(cid) => warning_tier_for_cid(cid.raw()),
        _ => WarningTier::None,
    }
}

/// Classify the safety warning tier for a raw `0x1b04` control ID.
#[must_use]
pub const fn warning_tier_for_cid(cid: u16) -> WarningTier {
    match cid {
        // Primary system and left-hand modifier keys: Tier 2 (15s revert timer).
        0x010d // Caps Lock
        | 0x010e // Left Shift
        | 0x010f // Left Ctrl
        | 0x0110 // Left Win / Start
        | 0x0111 // Left Alt
        | 0x0117 // Delete
        => WarningTier::CautionRevert15s,
        // Extended hardware keys: Tier 1 informational badge.
        0x010b // Grave / Caret
        | 0x010c // Tab
        | 0x0112 // Right Alt / AltGr
        | 0x0113 // Right Win / Start
        | 0x0114 // Right Ctrl
        | 0x0115 // Right Shift
        | 0x011e // Backslash / Hash
        => WarningTier::ExtendedInfo,
        _ => WarningTier::None,
    }
}

/// Whether `cid` is one of the 13 extended keyboard hardware keys unlocked
/// beyond Logi Options+'s stock function/navigation row.
#[must_use]
pub const fn is_extended_keyboard_cid(cid: u16) -> bool {
    matches!(
        cid,
        0x010b
            | 0x010c
            | 0x010d
            | 0x010e
            | 0x010f
            | 0x0110
            | 0x0111
            | 0x0112
            | 0x0113
            | 0x0114
            | 0x0115
            | 0x0117
            | 0x011e
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::binding::{Cid, LongPressBinding};

    #[test]
    fn left_click_invariant_protects_pointing_devices_across_scopes() {
        let mouse = [
            ButtonId::LeftClick,
            ButtonId::RightClick,
            ButtonId::MiddleClick,
            ButtonId::Back,
            ButtonId::Forward,
        ];
        let no_hw = BTreeMap::new();

        // Native empty config always keeps LeftClick reachable.
        let empty: BTreeMap<ButtonId, Binding> = BTreeMap::new();
        assert!(ensures_reachable_left_click(
            &mouse,
            |b| empty.get(&b),
            &no_hw
        ));

        // Removing LeftClick without assigning it elsewhere is rejected.
        let broken = BTreeMap::from([(ButtonId::LeftClick, Binding::Single(Action::Copy))]);
        assert!(!ensures_reachable_left_click(
            &mouse,
            |b| broken.get(&b),
            &no_hw
        ));

        // Atomic swap keeps LeftClick reachable on RightClick.
        let mut swapped = BTreeMap::new();
        atomic_swap_primary_clicks(&mut swapped);
        assert!(ensures_reachable_left_click(
            &mouse,
            |b| swapped.get(&b),
            &no_hw
        ));
        // Second swap restores native.
        atomic_swap_primary_clicks(&mut swapped);
        assert!(swapped.is_empty());

        // LongPress with short == LeftClick satisfies the invariant.
        let long_press = BTreeMap::from([(
            ButtonId::LeftClick,
            Binding::LongPress(LongPressBinding::new(Action::LeftClick, Action::Copy)),
        )]);
        assert!(ensures_reachable_left_click(
            &mouse,
            |b| long_press.get(&b),
            &no_hw
        ));

        // Hardware remap redirecting LeftClick away without a backup fails.
        let bad_hw = BTreeMap::from([(ButtonId::LeftClick, ButtonId::RightClick)]);
        assert!(!ensures_reachable_left_click(
            &mouse,
            |b| empty.get(&b),
            &bad_hw
        ));

        // Swapped hardware remaps keep LeftClick reachable.
        let swapped_hw = BTreeMap::from([
            (ButtonId::LeftClick, ButtonId::RightClick),
            (ButtonId::RightClick, ButtonId::LeftClick),
        ]);
        assert!(ensures_reachable_left_click(
            &mouse,
            |b| empty.get(&b),
            &swapped_hw
        ));

        // Pure keyboards are unaffected by the pointer invariant.
        let keyboard = [ButtonId::Control(Cid::new(0x0117))];
        assert!(ensures_reachable_left_click(
            &keyboard,
            |b| broken.get(&b),
            &no_hw
        ));
    }

    #[test]
    fn warning_tiers_match_security_matrix() {
        assert_eq!(
            warning_tier_for_button(ButtonId::LeftClick),
            WarningTier::CautionRevert15s
        );
        assert_eq!(
            warning_tier_for_button(ButtonId::RightClick),
            WarningTier::CautionRevert15s
        );
        for cid in [0x010d, 0x010e, 0x010f, 0x0110, 0x0111, 0x0117] {
            assert_eq!(
                warning_tier_for_button(ButtonId::Control(Cid::new(cid))),
                WarningTier::CautionRevert15s,
                "{cid:#06x} must be Tier 2"
            );
        }
        for cid in [0x010b, 0x010c, 0x0112, 0x0113, 0x0114, 0x0115, 0x011e] {
            assert_eq!(
                warning_tier_for_button(ButtonId::Control(Cid::new(cid))),
                WarningTier::ExtendedInfo,
                "{cid:#06x} must be Tier 1"
            );
        }
        assert_eq!(
            warning_tier_for_button(ButtonId::Control(Cid::new(0x010a))),
            WarningTier::None
        );
    }
}
