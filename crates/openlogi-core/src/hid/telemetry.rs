//! Local hardware odometer and microswitch telemetry DTOs (`0x2250`, `0x2251`,
//! `0x2121`, `0x1b04`).
//!
//! All metrics are derived strictly from on-device HID++ firmware counters and
//! hardware switch events without installing CPU-heavy OS mouse movement hooks.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::binding::ButtonId;

/// Micrometers per physical inch (`25.4 mm = 25,400 um`).
pub const MICROMETERS_PER_INCH: f64 = 25_400.0;

/// Physical switch channel reported by on-device microswitch telemetry (`0x1b04`
/// analytics key events, diverted physical edges, or `0x2150` capacitive tap).
///
/// Variants are append-only because this enum crosses bincode IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetrySwitch {
    /// Primary left mouse switch (`CID 0x0050`).
    LeftClick,
    /// Secondary right mouse switch (`CID 0x0051`).
    RightClick,
    /// Middle wheel-click switch (`CID 0x0052`).
    MiddleClick,
    /// Back thumb switch (`CID 0x0053` family).
    Back,
    /// Forward thumb switch (`CID 0x0056` family).
    Forward,
    /// Dedicated thumb gesture switch (`CID 0x00c3` / `0x00d7`).
    GestureButton,
    /// Top wheel-mode / SmartShift / DPI switch (`CID 0x00c4` / `0x00ed` / `0x00fd`).
    SmartShiftDpi,
    /// Main wheel left-tilt switch (`CID 0x005b`).
    WheelTiltLeft,
    /// Main wheel right-tilt switch (`CID 0x005d`).
    WheelTiltRight,
    /// Force-sensing Haptic Sense Panel (`CID 0x01a0`).
    HapticPanel,
    /// Capacitive single-tap sensor on the horizontal thumbwheel (`0x2150`).
    ThumbwheelTap,
}

impl TelemetrySwitch {
    /// Canonical display order for UI rendering.
    pub const ALL: [Self; 11] = [
        Self::LeftClick,
        Self::RightClick,
        Self::MiddleClick,
        Self::Back,
        Self::Forward,
        Self::GestureButton,
        Self::SmartShiftDpi,
        Self::WheelTiltLeft,
        Self::WheelTiltRight,
        Self::HapticPanel,
        Self::ThumbwheelTap,
    ];

    /// Maps a HID++ `0x1b04` control ID to its physical telemetry switch slot.
    #[must_use]
    pub const fn from_cid(cid: u16) -> Option<Self> {
        match cid {
            0x0050 => Some(Self::LeftClick),
            0x0051 => Some(Self::RightClick),
            0x0052 => Some(Self::MiddleClick),
            0x0053 | 0x00bd | 0x00ce | 0x00db => Some(Self::Back),
            0x0056 | 0x00cf => Some(Self::Forward),
            0x00c3 | 0x00d7 => Some(Self::GestureButton),
            0x00c4 | 0x00ed | 0x00fd => Some(Self::SmartShiftDpi),
            0x005b => Some(Self::WheelTiltLeft),
            0x005d => Some(Self::WheelTiltRight),
            0x01a0 => Some(Self::HapticPanel),
            _ => None,
        }
    }

    /// Maps a logical [`ButtonId`] to its physical telemetry switch slot.
    #[must_use]
    pub const fn from_button_id(button: ButtonId) -> Option<Self> {
        match button {
            ButtonId::LeftClick => Some(Self::LeftClick),
            ButtonId::RightClick => Some(Self::RightClick),
            ButtonId::MiddleClick => Some(Self::MiddleClick),
            ButtonId::Back => Some(Self::Back),
            ButtonId::Forward => Some(Self::Forward),
            ButtonId::GestureButton => Some(Self::GestureButton),
            ButtonId::DpiToggle => Some(Self::SmartShiftDpi),
            ButtonId::WheelTiltLeft => Some(Self::WheelTiltLeft),
            ButtonId::WheelTiltRight => Some(Self::WheelTiltRight),
            ButtonId::HapticPanel => Some(Self::HapticPanel),
            ButtonId::Thumbwheel => Some(Self::ThumbwheelTap),
            _ => None,
        }
    }

    /// Stable localization catalog key for this switch label.
    #[must_use]
    pub const fn translation_key(self) -> &'static str {
        match self {
            Self::LeftClick => "telemetry.switch_left_click",
            Self::RightClick => "telemetry.switch_right_click",
            Self::MiddleClick => "telemetry.switch_middle_click",
            Self::Back => "telemetry.switch_back",
            Self::Forward => "telemetry.switch_forward",
            Self::GestureButton => "telemetry.switch_gesture",
            Self::SmartShiftDpi => "telemetry.switch_smartshift_dpi",
            Self::WheelTiltLeft => "telemetry.switch_tilt_left",
            Self::WheelTiltRight => "telemetry.switch_tilt_right",
            Self::HapticPanel => "telemetry.switch_haptic_panel",
            Self::ThumbwheelTap => "telemetry.switch_thumbwheel_tap",
        }
    }
}

/// Accumulated hardware sensor, wheel, and switch counters for one time scope
/// (current session or cumulative local lifetime).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareTelemetryCounters {
    /// Euclidean optical sensor counts harvested from `0x2250 XyStats`.
    #[serde(default)]
    pub sensor_counts: u64,
    /// Physical sensor travel in micrometers (`1,000,000 um = 1 m`), calibrated
    /// against the active hardware DPI when each sample was harvested.
    #[serde(default)]
    pub sensor_distance_um: u64,
    /// Main scroll-wheel encoder pulses harvested from `0x2251 WheelStats`.
    #[serde(default)]
    pub main_wheel_pulses: u64,
    /// Horizontal thumbwheel encoder pulses harvested from `0x2251 WheelStats`.
    #[serde(default)]
    pub thumb_wheel_pulses: u64,
    /// Electromagnetic SmartShift ratchet/free-spin clutch switches (`0x2251`).
    #[serde(default)]
    pub ratchet_switches: u64,
    /// Per-switch hardware click counts (`0x1b04` / `0x2150`).
    #[serde(default)]
    pub switch_clicks: BTreeMap<TelemetrySwitch, u64>,
}

impl HardwareTelemetryCounters {
    /// Converts `sensor_counts` measured at `dpi` into physical micrometers.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "harvest deltas fit in f64 mantissa and produce non-negative integer micrometers"
    )]
    pub fn counts_to_micrometers(sensor_counts: u64, dpi: u16) -> u64 {
        if sensor_counts == 0 || dpi == 0 {
            return 0;
        }
        (sensor_counts as f64 * MICROMETERS_PER_INCH / f64::from(dpi)).round() as u64
    }

    /// Folds one harvested sensor and wheel delta into this accumulator.
    pub fn record_harvest(
        &mut self,
        sensor_counts: u64,
        active_dpi: Option<u16>,
        main_wheel_pulses: u64,
        thumb_wheel_pulses: u64,
        ratchet_switches: u64,
    ) {
        self.sensor_counts = self.sensor_counts.saturating_add(sensor_counts);
        if let Some(dpi) = active_dpi {
            let delta_um = Self::counts_to_micrometers(sensor_counts, dpi);
            self.sensor_distance_um = self.sensor_distance_um.saturating_add(delta_um);
        }
        self.main_wheel_pulses = self.main_wheel_pulses.saturating_add(main_wheel_pulses);
        self.thumb_wheel_pulses = self.thumb_wheel_pulses.saturating_add(thumb_wheel_pulses);
        self.ratchet_switches = self.ratchet_switches.saturating_add(ratchet_switches);
    }

    /// Records `count` hardware activations of `switch`.
    pub fn record_switch_clicks(&mut self, switch: TelemetrySwitch, count: u64) {
        if count == 0 {
            return;
        }
        let entry = self.switch_clicks.entry(switch).or_insert(0);
        *entry = entry.saturating_add(count);
    }

    /// Total hardware switch clicks across all switches.
    #[must_use]
    pub fn total_clicks(&self) -> u64 {
        self.switch_clicks
            .values()
            .copied()
            .fold(0u64, u64::saturating_add)
    }

    /// Click count for one `switch`.
    #[must_use]
    pub fn clicks_for(&self, switch: TelemetrySwitch) -> u64 {
        self.switch_clicks.get(&switch).copied().unwrap_or(0)
    }

    /// Exact main-wheel revolutions (`main_wheel_pulses / counts_per_rev`).
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "display revolution count uses f64 division"
    )]
    pub fn main_wheel_revolutions(&self, counts_per_rev: u16) -> f64 {
        if counts_per_rev == 0 {
            return 0.0;
        }
        self.main_wheel_pulses as f64 / f64::from(counts_per_rev)
    }

    /// Physical linear distance traveled at the main wheel rim in micrometers
    /// (`revolutions * pi * diameter_mm * 1000`), or `None` when the firmware
    /// reports no physical wheel diameter (`0`).
    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "wheel rim travel in micrometers is non-negative and fits u64"
    )]
    pub fn main_wheel_distance_um(
        &self,
        counts_per_rev: u16,
        wheel_diameter_mm: u8,
    ) -> Option<u64> {
        if counts_per_rev == 0 || wheel_diameter_mm == 0 {
            return None;
        }
        let revs = self.main_wheel_revolutions(counts_per_rev);
        let um = revs * std::f64::consts::PI * f64::from(wheel_diameter_mm) * 1_000.0;
        Some(um.round() as u64)
    }

    /// Exact horizontal thumbwheel revolutions (`thumb_wheel_pulses / counts_per_rev`).
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "display revolution count uses f64 division"
    )]
    pub fn thumb_wheel_revolutions(&self, counts_per_rev: u16) -> f64 {
        if counts_per_rev == 0 {
            return 0.0;
        }
        self.thumb_wheel_pulses as f64 / f64::from(counts_per_rev)
    }
}

/// Complete hardware telemetry snapshot for one device, crossing IPC from the
/// background agent to the desktop GUI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareTelemetry {
    /// Current agent session counters.
    pub session: HardwareTelemetryCounters,
    /// Cumulative local lifetime counters persisted on disk (includes `session`).
    pub lifetime: HardwareTelemetryCounters,
    /// Active hardware DPI used for physical sensor distance conversion.
    pub active_dpi: Option<u16>,
    /// Main-wheel encoder pulses per revolution (`360` on MX Master 3S).
    pub main_wheel_counts_per_rev: u16,
    /// Thumbwheel encoder pulses per revolution (`120` on MX Master 3S).
    pub thumb_wheel_counts_per_rev: u16,
    /// Main-wheel physical diameter in millimeters (`24` on MX Master 3S; `0` if unreported).
    pub wheel_diameter_mm: u8,
    /// Physical microswitches advertised by this device's firmware, in canonical order.
    pub supported_switches: Vec<TelemetrySwitch>,
}

#[cfg(test)]
mod tests {
    use super::{HardwareTelemetryCounters, TelemetrySwitch};

    #[test]
    fn calibrates_8000_dpi_counts_and_24mm_magspeed_wheel_geometry() {
        let mut counters = HardwareTelemetryCounters::default();
        // 8000 counts at 8000 DPI = exactly 1.0 inch = 25,400 micrometers (2.54 cm).
        counters.record_harvest(8_000, Some(8_000), 360 * 10, 120 * 5, 3);
        assert_eq!(counters.sensor_counts, 8_000);
        assert_eq!(counters.sensor_distance_um, 25_400);
        assert!((counters.main_wheel_revolutions(360) - 10.0).abs() < 1e-9);
        assert!((counters.thumb_wheel_revolutions(120) - 5.0).abs() < 1e-9);
        // 10 revolutions of a 24 mm wheel = 10 * pi * 24,000 um = 753,982 um (~0.754 m).
        assert_eq!(counters.main_wheel_distance_um(360, 24), Some(753_982));
        assert_eq!(counters.main_wheel_distance_um(360, 0), None);
        assert_eq!(counters.ratchet_switches, 3);
    }

    #[test]
    fn maps_cids_and_accumulates_per_switch_clicks() {
        assert_eq!(
            TelemetrySwitch::from_cid(0x0050),
            Some(TelemetrySwitch::LeftClick)
        );
        assert_eq!(
            TelemetrySwitch::from_cid(0x0051),
            Some(TelemetrySwitch::RightClick)
        );
        assert_eq!(
            TelemetrySwitch::from_cid(0x00c3),
            Some(TelemetrySwitch::GestureButton)
        );
        assert_eq!(
            TelemetrySwitch::from_cid(0x00c4),
            Some(TelemetrySwitch::SmartShiftDpi)
        );

        let mut counters = HardwareTelemetryCounters::default();
        counters.record_switch_clicks(TelemetrySwitch::LeftClick, 4);
        counters.record_switch_clicks(TelemetrySwitch::RightClick, 2);
        counters.record_switch_clicks(TelemetrySwitch::LeftClick, 1);
        assert_eq!(counters.clicks_for(TelemetrySwitch::LeftClick), 5);
        assert_eq!(counters.clicks_for(TelemetrySwitch::RightClick), 2);
        assert_eq!(counters.total_clicks(), 7);
    }
}
