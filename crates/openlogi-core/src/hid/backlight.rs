//! HID++ keyboard-backlight mode, status, read-back state, and changes.
//!
//! These types describe the semantic state of HID++ `Backlight` feature
//! `0x1982`. The protocol conversion and transport operations that produce
//! them remain in `openlogi-device`.

use std::fmt;

use nutype::nutype;
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Serialize};
use thiserror::Error as ThisError;

/// How the firmware decides the backlight brightness level.
///
/// Crosses the agent-GUI IPC, where serde encodes the variant *index*, so
/// variant order is wire format - changes require a `PROTOCOL_VERSION` bump
/// (guarded by `openlogi-ipc/tests/wire_format.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BacklightMode {
    /// No mode selected.
    None,
    /// Level follows the ambient-light sensor.
    Automatic,
    /// Level adjusted with the keyboard's own backlight keys. The firmware
    /// enters this mode on its own; software cannot write it.
    TemporaryManual,
    /// Level set by software and held until changed.
    PermanentManual,
}

/// Why the backlight is in its current state, as reported by the device.
///
/// Crosses the agent-GUI IPC, where serde encodes the variant *index*, so
/// variant order is wire format - changes require a `PROTOCOL_VERSION` bump
/// (guarded by `openlogi-ipc/tests/wire_format.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BacklightStatus {
    /// Turned off by software - the LEDs stay dark regardless of ambient
    /// light or hand proximity.
    DisabledBySoftware,
    /// Turned off because the battery is critically low.
    DisabledByCriticalBattery,
    /// Following the ambient-light sensor.
    AlsAutomatic,
    /// Following the ambient-light sensor, which reads bright enough that the
    /// LEDs are off.
    AlsSaturated,
    /// Holding a level the user picked with the backlight keys.
    TemporaryManual,
    /// Holding a level written by software.
    PermanentManual,
}

/// Predefined keyboard backlight effect reported and selected via HID++ `0x1982`.
///
/// Crosses the agent-GUI IPC, where serde encodes the variant index, so
/// variant order is wire format (guarded by `openlogi-ipc/tests/wire_format.rs`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BacklightEffect {
    /// Steady illumination.
    #[default]
    Static,
    /// Effect disabled.
    None,
    /// Smooth breathing pulse.
    Breathing,
    /// Alternating key-group contrast lighting.
    Contrast,
    /// Keypress-reactive illumination.
    Reaction,
    /// Pseudo-random key sparkle.
    Random,
    /// Sweeping wave animation.
    Waves,
}

impl BacklightEffect {
    /// Every predefined backlight effect in firmware discriminant order.
    pub const ALL: [Self; 7] = [
        Self::Static,
        Self::None,
        Self::Breathing,
        Self::Contrast,
        Self::Reaction,
        Self::Random,
        Self::Waves,
    ];

    /// Stable localization catalog key for this effect.
    #[must_use]
    pub const fn translation_key(self) -> &'static str {
        match self {
            Self::Static => "backlight.effect_static",
            Self::None => "backlight.effect_none",
            Self::Breathing => "backlight.effect_breathing",
            Self::Contrast => "backlight.effect_contrast",
            Self::Reaction => "backlight.effect_reaction",
            Self::Random => "backlight.effect_random",
            Self::Waves => "backlight.effect_waves",
        }
    }

    /// Corresponding capability flag in [`BacklightEffects`].
    #[must_use]
    pub const fn bit(self) -> BacklightEffects {
        match self {
            Self::Static => BacklightEffects::STATIC,
            Self::None => BacklightEffects::NONE,
            Self::Breathing => BacklightEffects::BREATHING,
            Self::Contrast => BacklightEffects::CONTRAST,
            Self::Reaction => BacklightEffects::REACTION,
            Self::Random => BacklightEffects::RANDOM,
            Self::Waves => BacklightEffects::WAVES,
        }
    }
}

impl fmt::Display for BacklightEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match *self {
            Self::Static => "static",
            Self::None => "none",
            Self::Breathing => "breathing",
            Self::Contrast => "contrast",
            Self::Reaction => "reaction",
            Self::Random => "random",
            Self::Waves => "waves",
        };
        f.write_str(name)
    }
}

bitflags::bitflags! {
    /// Bitmask of predefined [`BacklightEffect`]s supported by a keyboard (`0x1982`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct BacklightEffects: u8 {
        /// Supports [`BacklightEffect::Static`].
        const STATIC = 1 << 0;
        /// Supports [`BacklightEffect::None`].
        const NONE = 1 << 1;
        /// Supports [`BacklightEffect::Breathing`].
        const BREATHING = 1 << 2;
        /// Supports [`BacklightEffect::Contrast`].
        const CONTRAST = 1 << 3;
        /// Supports [`BacklightEffect::Reaction`].
        const REACTION = 1 << 4;
        /// Supports [`BacklightEffect::Random`].
        const RANDOM = 1 << 5;
        /// Supports [`BacklightEffect::Waves`].
        const WAVES = 1 << 6;
    }
}

impl BacklightEffects {
    /// Whether `effect` is advertised in this capability bitmask.
    #[must_use]
    pub const fn contains_effect(self, effect: BacklightEffect) -> bool {
        self.contains(effect.bit())
    }
}

impl Serialize for BacklightEffects {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.bits().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BacklightEffects {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        u8::deserialize(deserializer).map(Self::from_bits_retain)
    }
}

/// Snapshot of a keyboard's backlight, merged from the `0x1982`
/// `getBacklightConfig` and `getBacklightInfo` responses.
///
/// Crosses the agent-GUI IPC, so field order is wire format - changes require
/// a `PROTOCOL_VERSION` bump (guarded by
/// `openlogi-ipc/tests/wire_format.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklightState {
    /// Whether the backlight system is enabled at all. When `false` the
    /// firmware keeps the LEDs dark no matter what the sensors report, and
    /// [`Self::status`] reads [`BacklightStatus::DisabledBySoftware`].
    pub enabled: bool,
    /// How the level is chosen while the backlight is enabled.
    pub mode: BacklightMode,
    /// Why the backlight is in its current state.
    pub status: BacklightStatus,
    /// Current brightness level, `0` (off) up to [`Self::nb_levels`] minus one.
    pub current_level: u8,
    /// Number of user-selectable brightness levels the device reports.
    pub nb_levels: u8,
    /// Whether battery saving is on: the firmware turns the backlight off
    /// when the battery runs low.
    ///
    /// `serde(default)` only keeps recorded JSON fixtures that predate the
    /// field loading; the IPC encoding always carries it.
    #[serde(default)]
    pub power_save: bool,
    /// Which [`BacklightChange`]s the keyboard accepts.
    #[serde(default)]
    pub controls: BacklightControls,
    /// How long the keys stay lit after typing stops.
    ///
    /// From the keyboard's hands-out fade-out, which Logi Options+ shows as
    /// the backlight timer. `None` when the keyboard does not offer a
    /// duration or reports none. A value outside the steps the panel is
    /// showing is still reported as stored - a longer timer stays visible
    /// instead of being snapped to 30 seconds.
    ///
    /// `serde(default)` only keeps recorded JSON fixtures that predate the
    /// field loading; the IPC encoding always carries it.
    #[serde(default)]
    pub duration: Option<BacklightDuration>,
    /// How long the keys stay lit after typing stops while externally powered.
    #[serde(default)]
    pub powered_duration: Option<BacklightDuration>,
    /// Currently active predefined lighting effect.
    #[serde(default)]
    pub effect: BacklightEffect,
    /// Predefined lighting effects advertised by the keyboard.
    #[serde(default)]
    pub supported_effects: BacklightEffects,
    /// Whether the power-on greeting light wave (`BacklightOptions::WOW`) is enabled.
    #[serde(default)]
    pub wow: bool,
    /// How long the keys stay lit while the capacitive proximity sensor still
    /// detects hands over the keyboard without typing (`duration_hands_in`).
    #[serde(default)]
    pub hands_in_duration: Option<BacklightDuration>,
    /// Factory out-of-box hands-out fade-out duration reported by `0x1982`.
    #[serde(default)]
    pub oob_duration: Option<BacklightDuration>,
    /// Factory out-of-box hands-in proximity fade-out duration reported by `0x1982`.
    #[serde(default)]
    pub oob_hands_in_duration: Option<BacklightDuration>,
    /// Factory out-of-box plugged-in fade-out duration reported by `0x1982`.
    #[serde(default)]
    pub oob_powered_duration: Option<BacklightDuration>,
}

bitflags::bitflags! {
    /// What software may change on a keyboard backlight beyond turning it on
    /// or off, derived from the `0x1982` capability bits and feature version.
    ///
    /// A bit set: the offers are independent - the `0x1982` layout reports
    /// some without others, and a named-field struct of bools is exactly the
    /// shape `clippy::struct_excessive_bools` hears as an untyped state
    /// machine. Crosses the agent-GUI IPC inside [`BacklightState`] as a
    /// single byte - changes to that layout require a `PROTOCOL_VERSION`
    /// bump (guarded by `openlogi-ipc/tests/wire_format.rs`) - while
    /// recorded profiles write the released three-field object left as
    /// `automatic`/`level`/`power_save`, plus `duration`, and read that
    /// shape from released builds.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct BacklightControls: u8 {
        /// Software can switch between the ambient-light sensor choosing the
        /// level and holding one (permanent-manual mode): the keyboard
        /// supports both.
        const AUTOMATIC = 1 << 0;
        /// Software can pick the level: permanent-manual mode, `0x1982`
        /// version 3 or later, and more than one level.
        const LEVEL = 1 << 1;
        /// The firmware can turn the backlight off on a low battery.
        const POWER_SAVE = 1 << 2;
        /// Software can set how long the keys stay lit after typing stops:
        /// `0x1982` version 3 or later, which is the layout those durations
        /// are written in.
        const DURATION = 1 << 3;
        /// Software can set the plugged-in (externally powered) fade-out duration.
        const POWERED_DURATION = 1 << 4;
        /// Software can switch between predefined lighting effects.
        const EFFECT = 1 << 5;
        /// Software can toggle the power-on greeting light wave (`WOW`).
        const WOW = 1 << 6;
        /// Software can independently set the hands-in capacitive proximity
        /// fade-out duration (`duration_hands_in`).
        const HANDS_IN_DURATION = 1 << 7;
    }
}

impl Default for BacklightControls {
    fn default() -> Self {
        Self::empty()
    }
}

impl BacklightControls {
    /// Whether `change` is one this keyboard accepts, ignoring the level
    /// range and the duration range: [`BacklightChange::Level`] also needs a
    /// level below [`BacklightState::nb_levels`], and
    /// [`BacklightChange::Duration`] a validated timer.
    #[must_use]
    pub const fn allow(self, change: BacklightChange) -> bool {
        match change {
            BacklightChange::Enabled(_) => true,
            BacklightChange::Automatic(_) => self.contains(Self::AUTOMATIC),
            BacklightChange::Level(_) => self.contains(Self::LEVEL),
            BacklightChange::PowerSave(_) => self.contains(Self::POWER_SAVE),
            BacklightChange::Duration(_) => self.contains(Self::DURATION),
            BacklightChange::PoweredDuration(_) => self.contains(Self::POWERED_DURATION),
            BacklightChange::Effect(_) => self.contains(Self::EFFECT),
            BacklightChange::Wow(_) => self.contains(Self::WOW),
            BacklightChange::HandsInDuration(_) => self.contains(Self::HANDS_IN_DURATION),
            BacklightChange::RestoreFactoryDurations => self.intersects(
                Self::DURATION
                    .union(Self::HANDS_IN_DURATION)
                    .union(Self::POWERED_DURATION),
            ),
        }
    }
}

/// Field names of the object shape recorded profiles carry. Records from older
/// builds omit newer keys, which deserialize as `false`.
const CONTROLS_FIELDS: [&str; 8] = [
    "automatic",
    "level",
    "power_save",
    "duration",
    "powered_duration",
    "effect",
    "wow",
    "hands_in_duration",
];

impl Serialize for BacklightControls {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            let mut object = serializer.serialize_struct("BacklightControls", 8)?;
            object.serialize_field("automatic", &self.contains(Self::AUTOMATIC))?;
            object.serialize_field("level", &self.contains(Self::LEVEL))?;
            object.serialize_field("power_save", &self.contains(Self::POWER_SAVE))?;
            object.serialize_field("duration", &self.contains(Self::DURATION))?;
            object.serialize_field("powered_duration", &self.contains(Self::POWERED_DURATION))?;
            object.serialize_field("effect", &self.contains(Self::EFFECT))?;
            object.serialize_field("wow", &self.contains(Self::WOW))?;
            object.serialize_field(
                "hands_in_duration",
                &self.contains(Self::HANDS_IN_DURATION),
            )?;
            object.end()
        } else {
            // The IPC payload carries the set as one byte.
            self.bits().serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for BacklightControls {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if deserializer.is_human_readable() {
            deserializer.deserialize_any(ControlsVisitor::default())
        } else {
            u8::deserialize(deserializer).map(Self::from_bits_retain)
        }
    }
}

/// Reads either recorded profile shape: the released object or - so a future
/// schema change cannot strand a reader - the set as its bit number.
#[derive(Default)]
struct ControlsVisitor {
    controls: BacklightControls,
}

impl<'de> Visitor<'de> for ControlsVisitor {
    type Value = BacklightControls;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "the recorded backlight controls object (three released fields plus \
             `duration`) or the controls as a bit number",
        )
    }

    /// The recorded object shape: missing bits are `false`, matching the
    /// `#[serde(default)]` the removed fields carried.
    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut value = Self::default();
        while let Some(key) = map.next_key::<String>()? {
            let bit = match key.as_str() {
                "automatic" => BacklightControls::AUTOMATIC,
                "level" => BacklightControls::LEVEL,
                "power_save" => BacklightControls::POWER_SAVE,
                "duration" => BacklightControls::DURATION,
                "powered_duration" => BacklightControls::POWERED_DURATION,
                "effect" => BacklightControls::EFFECT,
                "wow" => BacklightControls::WOW,
                "hands_in_duration" => BacklightControls::HANDS_IN_DURATION,
                other => return Err(de::Error::unknown_field(other, &CONTROLS_FIELDS)),
            };
            if map.next_value()? {
                value.controls |= bit;
            }
        }
        Ok(value.controls)
    }

    /// A future build may record the set as its bit number.
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        let bits = u8::try_from(value).map_err(|_| {
            de::Error::invalid_value(
                de::Unexpected::Unsigned(value),
                &"a backlight controls bit set within one byte",
            )
        })?;
        Ok(BacklightControls::from_bits_retain(bits))
    }
}

/// One keyboard fade-out the `0x1982` timer can store: a positive multiple
/// of five seconds, at most two hours - one unit through `0x05a0`.
///
/// Validated rather than a bare `u16`, so no calling layer re-checks the
/// 5-second rule and [`BacklightChange::Duration`] cannot carry a timer the
/// write layer would have to reject. The wire and the TOML still carry plain
/// seconds; serde goes through the same validation.
#[nutype(
    validate(with = validate_fade_out, error = BacklightDurationError),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        TryFrom,
        Into,
        Serialize,
        Deserialize
    )
)]
pub struct BacklightDuration(u16);

impl BacklightDuration {
    /// Seconds in one HID++ `0x1982` fade-out unit.
    pub const UNIT_SECONDS: u16 = 5;

    /// Longest fade-out `0x1982` stores, in units.
    pub const MAX_UNITS: u16 = 0x05a0;

    /// Longest fade-out `0x1982` stores: two hours.
    pub const MAX_SECONDS: u16 = Self::MAX_UNITS * Self::UNIT_SECONDS;

    /// The duration in seconds.
    #[must_use]
    pub fn seconds(self) -> u16 {
        self.into_inner()
    }

    /// The duration in the feature's stored units, `1..=[Self::MAX_UNITS]`.
    #[must_use]
    pub fn units(self) -> u16 {
        self.into_inner() / Self::UNIT_SECONDS
    }

    /// The fade-out stored in `units`, or `None` when the device reported
    /// none (`0`, what a keyboard without the timer writes) or a length
    /// beyond the two hours this feature version stores.
    #[must_use]
    pub fn from_units(units: u16) -> Option<Self> {
        Self::try_new(units.checked_mul(Self::UNIT_SECONDS)?).ok()
    }

    /// Steps this duration by `delta_units` 5-second hardware quanta, clamping
    /// cleanly to `5..=[Self::MAX_SECONDS]`.
    #[must_use]
    pub fn step_units(self, delta_units: i16) -> Self {
        let next_units = (i32::from(self.units()) + i32::from(delta_units))
            .clamp(1, i32::from(Self::MAX_UNITS));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 1..=MAX_UNITS (1440)"
        )]
        Self::from_units(next_units as u16).unwrap_or(self)
    }

    /// Clamps and rounds `raw_seconds` to the nearest valid 5-second `0x1982`
    /// hardware quantum (`5..=7200`), returning `(duration, was_adjusted)`.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        clippy::expect_used,
        reason = "rounded is clamped and quantized to a valid 5-second multiple within 5..=7200"
    )]
    pub fn snap_from_seconds(raw_seconds: u32) -> (Self, bool) {
        let min = u32::from(Self::UNIT_SECONDS);
        let max = u32::from(Self::MAX_SECONDS);
        let clamped = raw_seconds.clamp(min, max);
        let rounded = ((clamped + (min / 2)) / min * min).clamp(min, max);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to 5..=7200, which fits in u16"
        )]
        let seconds = rounded as u16;
        let duration = Self::try_new(seconds).expect("snapped seconds are always valid");
        (duration, rounded != raw_seconds)
    }

    /// Parses a user-entered duration string (plain seconds like `"45"` or
    /// unit-suffixed expressions like `"45s"`, `"1.5m"`, `"1m 30s"`, `"1h 15m"`)
    /// into raw seconds before hardware quantum snapping.
    #[must_use]
    pub fn parse_flexible_seconds(raw: &str) -> Option<u32> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(plain) = trimmed.parse::<u32>() {
            return (plain > 0).then_some(plain);
        }
        let mut total_f64 = 0.0_f64;
        let mut chars = trimmed.chars().peekable();
        let mut saw_segment = false;
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() {
                chars.next();
                continue;
            }
            let mut num_str = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit() || c == '.' || c == ',' {
                    num_str.push(if c == ',' { '.' } else { c });
                    chars.next();
                } else {
                    break;
                }
            }
            if num_str.is_empty() {
                return None;
            }
            let value: f64 = num_str.parse().ok()?;
            if !value.is_finite() || value < 0.0 {
                return None;
            }
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            let mut unit = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphabetic() {
                    unit.push(c.to_ascii_lowercase());
                    chars.next();
                } else {
                    break;
                }
            }
            let mult = match unit.as_str() {
                "" | "s" | "sec" | "secs" | "sek" | "second" | "seconds" => 1.0,
                "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
                "h" | "hr" | "hrs" | "std" | "hour" | "hours" => 3_600.0,
                _ => return None,
            };
            total_f64 += value * mult;
            saw_segment = true;
        }
        if !saw_segment || total_f64 <= 0.0 || total_f64 > 1_000_000.0 {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "bounded to (0.0, 1_000_000.0]"
        )]
        let rounded = total_f64.round() as u32;
        Some(rounded.max(1))
    }

    /// Parses a flexible duration expression and snaps it to the nearest valid
    /// 5-second `0x1982` hardware step (`5..=7200`), returning `(duration, was_adjusted)`.
    #[must_use]
    pub fn parse_and_snap(raw: &str) -> Option<(Self, bool)> {
        Self::parse_flexible_seconds(raw).map(Self::snap_from_seconds)
    }
}

/// Why a value is not a [`BacklightDuration`].
#[derive(Clone, Debug, PartialEq, Eq, ThisError)]
pub enum BacklightDurationError {
    /// No positive multiple of the 5-second unit: `0`.
    #[error("the fade-out must be a positive multiple of five seconds, {0} was given")]
    BelowOneUnit(u16),
    /// A value between two 5-second steps.
    #[error("the fade-out must be a multiple of five seconds, {0} was given")]
    BetweenSteps(u16),
    /// A fade-out longer than the two hours `0x1982` stores.
    #[error("the fade-out cannot exceed two hours (7200 seconds), {0} was given")]
    BeyondTwoHours(u16),
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "nutype hands the validator a reference to the inner value"
)]
fn validate_fade_out(seconds: &u16) -> Result<(), BacklightDurationError> {
    let seconds = *seconds;
    if seconds < BacklightDuration::UNIT_SECONDS {
        Err(BacklightDurationError::BelowOneUnit(seconds))
    } else if !seconds.is_multiple_of(BacklightDuration::UNIT_SECONDS) {
        Err(BacklightDurationError::BetweenSteps(seconds))
    } else if seconds > BacklightDuration::MAX_SECONDS {
        Err(BacklightDurationError::BeyondTwoHours(seconds))
    } else {
        Ok(())
    }
}

/// One change to a keyboard backlight, written to the keyboard's own memory.
///
/// Crosses the agent-GUI IPC, where serde encodes the variant *index*, so
/// variant order is wire format - changes require a `PROTOCOL_VERSION` bump
/// (guarded by `openlogi-ipc/tests/wire_format.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BacklightChange {
    /// Turn the backlight system on or off.
    Enabled(bool),
    /// Let the ambient-light sensor choose the level (`true`), or hold the
    /// level the keyboard shows now (`false`), so nothing visibly changes.
    Automatic(bool),
    /// Hold this level, `0` (off) up to [`BacklightState::nb_levels`] minus
    /// one. Leaves automatic mode.
    Level(u8),
    /// Turn battery saving on or off.
    PowerSave(bool),
    /// Keep the keys lit this long after typing stops.
    Duration(BacklightDuration),
    /// Keep the keys lit this long after typing stops while externally powered.
    PoweredDuration(BacklightDuration),
    /// Switch to a predefined lighting effect.
    Effect(BacklightEffect),
    /// Toggle the power-on greeting light wave (`BacklightOptions::WOW`).
    Wow(bool),
    /// Keep the keys lit this long while hands remain in the capacitive
    /// proximity zone without typing (`duration_hands_in`).
    HandsInDuration(BacklightDuration),
    /// Atomically restore all factory out-of-box fade-out durations reported by
    /// `getBacklightInfo` (`oob_duration_hands_out`, `oob_duration_hands_in`,
    /// `oob_duration_powered`).
    RestoreFactoryDurations,
}

impl fmt::Display for BacklightChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let on_off = |on: bool| if on { "on" } else { "off" };
        match *self {
            Self::Enabled(on) => write!(f, "backlight {}", on_off(on)),
            Self::Automatic(on) => write!(f, "automatic brightness {}", on_off(on)),
            Self::Level(level) => write!(f, "backlight level {level}"),
            Self::PowerSave(on) => write!(f, "battery saving {}", on_off(on)),
            Self::Duration(seconds) => {
                write!(f, "hands-out backlight duration {}s", seconds.seconds())
            }
            Self::PoweredDuration(seconds) => {
                write!(f, "powered backlight duration {}s", seconds.seconds())
            }
            Self::Effect(effect) => write!(f, "backlight effect {effect}"),
            Self::Wow(on) => write!(f, "power-on light wave {}", on_off(on)),
            Self::HandsInDuration(seconds) => {
                write!(f, "hands-in backlight duration {}s", seconds.seconds())
            }
            Self::RestoreFactoryDurations => write!(f, "restore factory backlight durations"),
        }
    }
}

/// Highest selectable level when the device reports a count including zero.
#[must_use]
pub const fn max_backlight_level(nb_levels: u8) -> u8 {
    nb_levels.saturating_sub(1)
}

impl BacklightState {
    /// Whether the keyboard accepts `change` right now: the control exists
    /// and, for a level, the level is in range.
    #[must_use]
    pub fn accepts(self, change: BacklightChange) -> bool {
        self.controls.allow(change)
            && match change {
                BacklightChange::Level(level) => level < self.nb_levels,
                BacklightChange::Effect(effect) => self.supported_effects.contains_effect(effect),
                BacklightChange::RestoreFactoryDurations => self.has_factory_durations(),
                _ => true,
            }
    }

    /// Whether the keyboard reported at least one out-of-box fade-out duration
    /// matching an offered duration control.
    #[must_use]
    pub const fn has_factory_durations(self) -> bool {
        (self.controls.contains(BacklightControls::DURATION) && self.oob_duration.is_some())
            || (self.controls.contains(BacklightControls::HANDS_IN_DURATION)
                && self.oob_hands_in_duration.is_some())
            || (self.controls.contains(BacklightControls::POWERED_DURATION)
                && self.oob_powered_duration.is_some())
    }

    /// Whether every offered fade-out duration with a known out-of-box default
    /// already equals that factory value.
    #[must_use]
    pub fn is_at_factory_durations(self) -> bool {
        let out_ok = !self.controls.contains(BacklightControls::DURATION)
            || self.oob_duration.is_none_or(|oob| self.duration == Some(oob));
        let in_ok = !self.controls.contains(BacklightControls::HANDS_IN_DURATION)
            || self
                .oob_hands_in_duration
                .is_none_or(|oob| self.hands_in_duration == Some(oob));
        let pwr_ok = !self.controls.contains(BacklightControls::POWERED_DURATION)
            || self
                .oob_powered_duration
                .is_none_or(|oob| self.powered_duration == Some(oob));
        out_ok && in_ok && pwr_ok
    }

    /// Whether the ambient-light sensor chooses the level - the firmware's
    /// automatic mode, or the temporary level the backlight keys set on top
    /// of it.
    #[must_use]
    pub fn is_automatic(self) -> bool {
        matches!(
            self.mode,
            BacklightMode::Automatic | BacklightMode::TemporaryManual
        )
    }

    /// Whether the LEDs are dark right now, for whatever reason - software
    /// disable, critical battery, a saturated ambient-light sensor, or a zero
    /// manual level.
    #[must_use]
    pub fn is_dark(self) -> bool {
        !self.enabled
            || self.current_level == 0
            || matches!(
                self.status,
                BacklightStatus::DisabledBySoftware
                    | BacklightStatus::DisabledByCriticalBattery
                    | BacklightStatus::AlsSaturated
            )
    }

    /// The backlight this one becomes once the keyboard keeps `change`, as
    /// far as the change alone decides - what software can show before the
    /// keyboard reads back, and what a keyboard double answers.
    ///
    /// The firmware owns the rest and it is kept: a critical-battery shutoff
    /// stays in force, and a status the mode did not change - a saturated
    /// sensor, say - stands. Turning the backlight off always reads
    /// [`BacklightStatus::DisabledBySoftware`], the status the keyboard
    /// reports for it. `change` is not checked against [`Self::accepts`].
    #[must_use]
    pub fn changed(self, change: BacklightChange) -> Self {
        let mut next = self;
        match change {
            BacklightChange::Enabled(on) => next.enabled = on,
            BacklightChange::Automatic(true) => next.mode = BacklightMode::Automatic,
            // The level shown now is the one held, as the device write does.
            BacklightChange::Automatic(false) => next.mode = BacklightMode::PermanentManual,
            BacklightChange::Level(level) => {
                next.mode = BacklightMode::PermanentManual;
                next.current_level = level;
                if level > 0
                    && next.effect == BacklightEffect::None
                    && next
                        .supported_effects
                        .contains_effect(BacklightEffect::Static)
                {
                    next.effect = BacklightEffect::Static;
                }
            }
            BacklightChange::PowerSave(on) => next.power_save = on,
            BacklightChange::Duration(seconds) => next.duration = Some(seconds),
            BacklightChange::PoweredDuration(seconds) => next.powered_duration = Some(seconds),
            BacklightChange::Effect(effect) => next.effect = effect,
            BacklightChange::Wow(on) => next.wow = on,
            BacklightChange::HandsInDuration(seconds) => next.hands_in_duration = Some(seconds),
            BacklightChange::RestoreFactoryDurations => {
                if self.controls.contains(BacklightControls::DURATION)
                    && let Some(oob) = self.oob_duration
                {
                    next.duration = Some(oob);
                }
                if self.controls.contains(BacklightControls::HANDS_IN_DURATION)
                    && let Some(oob) = self.oob_hands_in_duration
                {
                    next.hands_in_duration = Some(oob);
                }
                if self.controls.contains(BacklightControls::POWERED_DURATION)
                    && let Some(oob) = self.oob_powered_duration
                {
                    next.powered_duration = Some(oob);
                }
            }
        }
        next.status = if !next.enabled {
            BacklightStatus::DisabledBySoftware
        } else if self.status == BacklightStatus::DisabledByCriticalBattery
            || (self.enabled && next.mode == self.mode)
        {
            self.status
        } else {
            match next.mode {
                BacklightMode::Automatic => BacklightStatus::AlsAutomatic,
                BacklightMode::TemporaryManual => BacklightStatus::TemporaryManual,
                BacklightMode::PermanentManual => BacklightStatus::PermanentManual,
                BacklightMode::None => self.status,
            }
        };
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_count_includes_the_off_position() {
        assert_eq!(max_backlight_level(8), 7);
        assert_eq!(max_backlight_level(1), 0);
        assert_eq!(max_backlight_level(0), 0);
    }

    /// A test duration that is one of the panel steps; the type itself
    /// guarantees legality.
    fn duration(seconds: u16) -> BacklightDuration {
        BacklightDuration::try_from(seconds).expect("a listed step is a valid duration")
    }

    fn lit() -> BacklightState {
        BacklightState {
            enabled: true,
            mode: BacklightMode::Automatic,
            status: BacklightStatus::AlsAutomatic,
            current_level: 4,
            nb_levels: 8,
            power_save: true,
            duration: Some(duration(15)),
            powered_duration: Some(duration(300)),
            effect: BacklightEffect::Static,
            supported_effects: BacklightEffects::STATIC
                | BacklightEffects::BREATHING
                | BacklightEffects::WAVES,
            wow: true,
            hands_in_duration: Some(duration(30)),
            oob_duration: Some(duration(15)),
            oob_hands_in_duration: Some(duration(30)),
            oob_powered_duration: Some(duration(300)),
            controls: BacklightControls::AUTOMATIC
                | BacklightControls::LEVEL
                | BacklightControls::POWER_SAVE
                | BacklightControls::DURATION
                | BacklightControls::POWERED_DURATION
                | BacklightControls::EFFECT
                | BacklightControls::WOW
                | BacklightControls::HANDS_IN_DURATION,
        }
    }

    #[test]
    fn every_change_needs_its_control() {
        let all = lit();
        let none = BacklightState {
            controls: BacklightControls::default(),
            ..lit()
        };
        for change in [
            BacklightChange::Automatic(false),
            BacklightChange::Level(3),
            BacklightChange::PowerSave(false),
            BacklightChange::Duration(duration(15)),
            BacklightChange::PoweredDuration(duration(60)),
            BacklightChange::Effect(BacklightEffect::Breathing),
            BacklightChange::Wow(false),
            BacklightChange::HandsInDuration(duration(45)),
            BacklightChange::RestoreFactoryDurations,
        ] {
            assert!(all.accepts(change), "{change}");
            assert!(!none.accepts(change), "{change}");
        }
        // On/off is part of every 0x1982 keyboard.
        assert!(none.accepts(BacklightChange::Enabled(false)));
    }

    #[test]
    fn effect_and_powered_duration_update_and_validate_supported_effects() {
        let state = lit();
        assert!(!state.accepts(BacklightChange::Effect(BacklightEffect::Random)));
        assert!(state.accepts(BacklightChange::Effect(BacklightEffect::Waves)));

        let updated = state
            .changed(BacklightChange::Effect(BacklightEffect::Waves))
            .changed(BacklightChange::PoweredDuration(duration(120)));
        assert_eq!(updated.effect, BacklightEffect::Waves);
        assert_eq!(updated.powered_duration, Some(duration(120)));
        assert_eq!(
            BacklightChange::Effect(BacklightEffect::Waves).to_string(),
            "backlight effect waves"
        );
        assert_eq!(
            BacklightChange::PoweredDuration(duration(120)).to_string(),
            "powered backlight duration 120s"
        );

        for effect in BacklightEffect::ALL {
            assert!(effect.translation_key().starts_with("backlight.effect_"));
        }

        // Legacy human-readable JSON fixtures missing powered_duration/effect default to false/Static/empty.
        let legacy_json = r#"{
            "enabled": true,
            "mode": "Automatic",
            "status": "AlsAutomatic",
            "current_level": 4,
            "nb_levels": 8,
            "power_save": true,
            "controls": { "automatic": true, "level": true, "power_save": true, "duration": false }
        }"#;
        let parsed: BacklightState = serde_json::from_str(legacy_json).expect("legacy json parses");
        assert_eq!(parsed.powered_duration, None);
        assert_eq!(parsed.effect, BacklightEffect::Static);
        assert_eq!(parsed.supported_effects, BacklightEffects::empty());
        assert!(
            !parsed
                .controls
                .contains(BacklightControls::POWERED_DURATION)
        );
        assert!(!parsed.controls.contains(BacklightControls::EFFECT));
        assert!(!parsed.controls.contains(BacklightControls::WOW));
        assert!(!parsed.wow);
    }

    #[test]
    fn a_level_must_be_below_the_level_count() {
        assert!(lit().accepts(BacklightChange::Level(0)));
        assert!(lit().accepts(BacklightChange::Level(7)));
        assert!(!lit().accepts(BacklightChange::Level(8)));
    }

    #[test]
    fn a_duration_is_validated_at_construction_not_at_use() {
        // 35 seconds is a legal fade-out, just not a short step.
        assert!(lit().accepts(BacklightChange::Duration(duration(35))));
        let duration = BacklightDuration::try_from(30).expect("30 is a step");
        assert_eq!(duration.seconds(), 30);
        assert_eq!(
            duration.units(),
            6,
            "the feature stores 5-second units; 6 units is the 30 second step"
        );
        assert_eq!(BacklightDuration::from_units(6), Some(duration));
        assert_eq!(
            BacklightDuration::from_units(BacklightDuration::MAX_UNITS),
            BacklightDuration::try_from(BacklightDuration::MAX_SECONDS).ok()
        );
        // The device may report it has no timer written.
        assert_eq!(BacklightDuration::from_units(0), None);
        // Each rejection names exactly what a caller typed wrong.
        assert_eq!(
            BacklightDuration::try_from(0).unwrap_err(),
            BacklightDurationError::BelowOneUnit(0)
        );
        assert_eq!(
            BacklightDuration::try_from(7).unwrap_err(),
            BacklightDurationError::BetweenSteps(7)
        );
        assert_eq!(
            BacklightDuration::try_from(7_205).unwrap_err(),
            BacklightDurationError::BeyondTwoHours(7_205)
        );
        assert_eq!(
            BacklightDuration::try_from(7_200).err(),
            None,
            "two hours is the longest the feature stores"
        );
    }

    #[test]
    fn the_backlight_keys_leave_the_sensor_in_charge() {
        let keys = BacklightState {
            mode: BacklightMode::TemporaryManual,
            ..lit()
        };
        let held = BacklightState {
            mode: BacklightMode::PermanentManual,
            ..lit()
        };
        assert!(lit().is_automatic());
        assert!(keys.is_automatic());
        assert!(!held.is_automatic());
    }

    #[test]
    fn changes_name_themselves_for_error_messages() {
        assert_eq!(BacklightChange::Enabled(true).to_string(), "backlight on");
        assert_eq!(
            BacklightChange::Automatic(false).to_string(),
            "automatic brightness off"
        );
        assert_eq!(BacklightChange::Level(3).to_string(), "backlight level 3");
        assert_eq!(
            BacklightChange::PowerSave(true).to_string(),
            "battery saving on"
        );
        assert_eq!(
            BacklightChange::Duration(duration(15)).to_string(),
            "hands-out backlight duration 15s"
        );
        assert_eq!(
            BacklightChange::HandsInDuration(duration(45)).to_string(),
            "hands-in backlight duration 45s"
        );
    }

    #[test]
    fn a_lit_backlight_is_not_dark() {
        assert!(!lit().is_dark());
    }

    #[test]
    fn software_disable_reads_as_dark() {
        let state = BacklightState {
            enabled: false,
            status: BacklightStatus::DisabledBySoftware,
            ..lit()
        };
        assert!(state.is_dark());
    }

    #[test]
    fn a_zero_level_reads_as_dark_even_while_enabled() {
        let state = BacklightState {
            current_level: 0,
            ..lit()
        };
        assert!(state.is_dark());
    }

    #[test]
    fn a_saturated_ambient_sensor_reads_as_dark() {
        let state = BacklightState {
            status: BacklightStatus::AlsSaturated,
            ..lit()
        };
        assert!(state.is_dark());
    }

    #[test]
    fn turning_the_backlight_off_reads_as_a_software_disable() {
        let off = lit().changed(BacklightChange::Enabled(false));
        assert!(!off.enabled);
        assert_eq!(off.status, BacklightStatus::DisabledBySoftware);
        assert_eq!(
            off.mode,
            BacklightMode::Automatic,
            "the mode is kept for later"
        );
    }

    #[test]
    fn turning_it_back_on_reports_the_kept_mode() {
        let off = lit().changed(BacklightChange::Enabled(false));
        assert_eq!(off.changed(BacklightChange::Enabled(true)), lit());
        let manual = BacklightState {
            mode: BacklightMode::PermanentManual,
            ..off
        };
        assert_eq!(
            manual.changed(BacklightChange::Enabled(true)).status,
            BacklightStatus::PermanentManual
        );
    }

    #[test]
    fn leaving_automatic_holds_the_level_shown() {
        let held = lit().changed(BacklightChange::Automatic(false));
        assert_eq!(held.mode, BacklightMode::PermanentManual);
        assert_eq!(held.status, BacklightStatus::PermanentManual);
        assert_eq!(held.current_level, lit().current_level);
        let back = held.changed(BacklightChange::Automatic(true));
        assert_eq!(back.mode, BacklightMode::Automatic);
        assert_eq!(back.status, BacklightStatus::AlsAutomatic);
    }

    #[test]
    fn a_level_leaves_automatic_mode() {
        let set = lit().changed(BacklightChange::Level(2));
        assert_eq!(set.current_level, 2);
        assert_eq!(set.mode, BacklightMode::PermanentManual);
        assert_eq!(set.status, BacklightStatus::PermanentManual);
    }

    #[test]
    fn a_duration_changes_only_the_timer() {
        let shorter = lit().changed(BacklightChange::Duration(duration(10)));
        assert_eq!(
            shorter,
            BacklightState {
                duration: Some(duration(10)),
                ..lit()
            },
            "changing hands-out duration must leave hands-in duration untouched"
        );
        let longer_in = shorter.changed(BacklightChange::HandsInDuration(duration(120)));
        assert_eq!(longer_in.duration, Some(duration(10)));
        assert_eq!(longer_in.hands_in_duration, Some(duration(120)));
        assert!(!longer_in.is_at_factory_durations());

        let restored = longer_in.changed(BacklightChange::RestoreFactoryDurations);
        assert_eq!(restored, lit());
        assert!(restored.is_at_factory_durations());

        // Already on that step: nothing visible would change.
        assert_eq!(
            lit().changed(BacklightChange::Duration(duration(15))),
            lit()
        );
    }

    #[test]
    fn flexible_duration_parser_and_five_second_quantum_snapper() {
        assert_eq!(
            BacklightDuration::parse_and_snap("45"),
            Some((duration(45), false))
        );
        assert_eq!(
            BacklightDuration::parse_and_snap("1m 30s"),
            Some((duration(90), false))
        );
        assert_eq!(
            BacklightDuration::parse_and_snap("1.5m"),
            Some((duration(90), false))
        );
        assert_eq!(
            BacklightDuration::parse_and_snap("2h"),
            Some((duration(7_200), false))
        );
        // Intermediate values snap to the nearest 5-second hardware quantum.
        assert_eq!(
            BacklightDuration::parse_and_snap("47"),
            Some((duration(45), true))
        );
        assert_eq!(
            BacklightDuration::parse_and_snap("48s"),
            Some((duration(50), true))
        );
        assert_eq!(
            BacklightDuration::parse_and_snap("2"),
            Some((duration(5), true))
        );
        assert_eq!(
            BacklightDuration::parse_and_snap("9999"),
            Some((duration(7_200), true))
        );
        assert_eq!(BacklightDuration::parse_and_snap(""), None);
        assert_eq!(BacklightDuration::parse_and_snap("0"), None);
        assert_eq!(BacklightDuration::parse_and_snap("abc"), None);

        assert_eq!(duration(5).step_units(-1), duration(5));
        assert_eq!(duration(5).step_units(1), duration(10));
        assert_eq!(duration(7_200).step_units(1), duration(7_200));
    }

    #[test]
    fn battery_saving_changes_nothing_else() {
        let saving_off = lit().changed(BacklightChange::PowerSave(false));
        assert_eq!(
            saving_off,
            BacklightState {
                power_save: false,
                ..lit()
            }
        );
    }

    #[test]
    fn firmware_owned_status_is_kept() {
        let saturated = BacklightState {
            status: BacklightStatus::AlsSaturated,
            ..lit()
        };
        assert_eq!(
            saturated.changed(BacklightChange::PowerSave(false)).status,
            BacklightStatus::AlsSaturated,
            "the sensor still reads bright"
        );
        let critical = BacklightState {
            status: BacklightStatus::DisabledByCriticalBattery,
            ..lit()
        };
        assert_eq!(
            critical.changed(BacklightChange::Level(3)).status,
            BacklightStatus::DisabledByCriticalBattery,
            "a level does not override the battery shutoff"
        );
        assert_eq!(
            critical.changed(BacklightChange::Enabled(false)).status,
            BacklightStatus::DisabledBySoftware
        );
    }
}
