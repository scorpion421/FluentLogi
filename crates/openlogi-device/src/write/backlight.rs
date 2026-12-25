use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::{Device, DeviceError},
    feature::{
        CreatableFeature,
        backlight::{
            BacklightConfig, BacklightEffect as FirmwareEffect, BacklightEffectList,
            BacklightFeature, BacklightInfo, BacklightMode as FirmwareMode, BacklightOptions,
            BacklightStatus as FirmwareStatus, SetBacklightConfig,
        },
        backlight1::{Backlight1Config, Backlight1Feature},
        backlight3::{Backlight3Config, Backlight3Feature, Backlight3Info},
    },
    register::illumination::{Hidpp10Illumination, read_illumination, write_illumination},
};
use tracing::debug;

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::backlight::{
    BacklightChange, BacklightControls, BacklightDuration, BacklightEffect, BacklightEffects,
    BacklightMode, BacklightState, BacklightStatus,
};
use crate::channel::route::DeviceRoute;

use super::{
    HidppOperation, WriteError, classify_hidpp_error, classify_hidpp10_error, open_feature,
    open_feature_with_version, with_route,
};

/// The first `0x1982` version on which software picks the level.
///
/// Solaar's `Backlight2Level` setting requires it. Logi Options+ 2.8 does not
/// check the version in `_set_backlight_level`, so this is the conservative
/// choice: an older keyboard is refused a level rather than sent one it may
/// not apply.
const LEVEL_VERSION: u8 = 3;

/// The first `0x1982` version whose fade-out durations software may write.
///
/// Solaar's `Backlight2Duration` requires it. The durations are in the config
/// this write already round-trips, but an older keyboard is refused a timer
/// rather than sent one it may not apply.
const DURATION_VERSION: u8 = 3;

/// Map the fork's `0x1982` mode onto OpenLogi's [`BacklightMode`]. The source
/// enum is `#[non_exhaustive]`; an unmodelled future variant maps to
/// [`BacklightMode::None`], which callers treat as "firmware picks".
fn mode_from_firmware(mode: FirmwareMode) -> BacklightMode {
    match mode {
        FirmwareMode::Automatic => BacklightMode::Automatic,
        FirmwareMode::TemporaryManual => BacklightMode::TemporaryManual,
        FirmwareMode::PermanentManual => BacklightMode::PermanentManual,
        _ => BacklightMode::None,
    }
}

/// The inverse of [`mode_from_firmware`], used when writing a config back.
///
/// [`BacklightMode::TemporaryManual`] is the mode the *keyboard* enters when
/// the user presses its backlight keys; `setBacklightConfig` cannot write it,
/// so it is sent as [`FirmwareMode::Automatic`] - the firmware's own fallback
/// once software takes over the level.
fn mode_to_firmware(mode: BacklightMode) -> FirmwareMode {
    match mode {
        BacklightMode::None => FirmwareMode::None,
        BacklightMode::Automatic | BacklightMode::TemporaryManual => FirmwareMode::Automatic,
        BacklightMode::PermanentManual => FirmwareMode::PermanentManual,
    }
}

/// Map the fork's `0x1982` status onto OpenLogi's [`BacklightStatus`]. The
/// source enum is `#[non_exhaustive]`; an unmodelled future variant maps to
/// [`BacklightStatus::AlsAutomatic`], the firmware's out-of-box behaviour.
fn status_from_firmware(status: FirmwareStatus) -> BacklightStatus {
    match status {
        FirmwareStatus::DisabledBySoftware => BacklightStatus::DisabledBySoftware,
        FirmwareStatus::DisabledByCriticalBattery => BacklightStatus::DisabledByCriticalBattery,
        FirmwareStatus::AlsSaturated => BacklightStatus::AlsSaturated,
        FirmwareStatus::TemporaryManual => BacklightStatus::TemporaryManual,
        FirmwareStatus::PermanentManual => BacklightStatus::PermanentManual,
        _ => BacklightStatus::AlsAutomatic,
    }
}

/// What software may change, from the `getBacklightConfig` capability bits,
/// the runtime feature version, the level count, and the advertised effects.
fn controls_from(
    options: BacklightOptions,
    version: u8,
    nb_levels: u8,
    supported_effects: BacklightEffects,
) -> BacklightControls {
    let manual = options.contains(BacklightOptions::PERM_MANUAL_SUPPORTED);
    let mut controls = BacklightControls::empty();
    // A switch between the sensor and a held level needs both.
    if manual && options.contains(BacklightOptions::AUTO_MODE_SUPPORTED) {
        controls |= BacklightControls::AUTOMATIC;
    }
    if manual && version >= LEVEL_VERSION && nb_levels > 1 {
        controls |= BacklightControls::LEVEL;
    }
    if options.contains(BacklightOptions::PWR_SAVE_SUPPORTED) {
        controls |= BacklightControls::POWER_SAVE;
    }
    if version >= DURATION_VERSION {
        controls |= BacklightControls::DURATION
            | BacklightControls::HANDS_IN_DURATION
            | BacklightControls::POWERED_DURATION;
    }
    if (supported_effects - BacklightEffects::NONE)
        .bits()
        .count_ones()
        > 1
    {
        controls |= BacklightControls::EFFECT;
    }
    if options.contains(BacklightOptions::WOW_SUPPORTED) {
        controls |= BacklightControls::WOW;
    }
    controls
}

/// Read `getBacklightConfig` + `getBacklightInfo`.
async fn read_raw(
    feature: &BacklightFeature,
) -> Result<(BacklightConfig, BacklightInfo), WriteError> {
    let config = feature.get_backlight_config().await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::ReadBacklight, BacklightFeature::ID)
    })?;
    let info = feature.get_backlight_info().await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::ReadBacklight, BacklightFeature::ID)
    })?;
    Ok((config, info))
}

fn effect_from_firmware(effect: FirmwareEffect) -> BacklightEffect {
    match effect {
        FirmwareEffect::None => BacklightEffect::None,
        FirmwareEffect::Breathing => BacklightEffect::Breathing,
        FirmwareEffect::Contrast => BacklightEffect::Contrast,
        FirmwareEffect::Reaction => BacklightEffect::Reaction,
        FirmwareEffect::Random => BacklightEffect::Random,
        FirmwareEffect::Waves => BacklightEffect::Waves,
        _ => BacklightEffect::Static,
    }
}

fn effects_from_firmware(list: BacklightEffectList) -> BacklightEffects {
    let mut out = BacklightEffects::empty();
    if list.contains(BacklightEffectList::STATIC) {
        out |= BacklightEffects::STATIC;
    }
    if list.contains(BacklightEffectList::NONE) {
        out |= BacklightEffects::NONE;
    }
    if list.contains(BacklightEffectList::BREATHING) {
        out |= BacklightEffects::BREATHING;
    }
    if list.contains(BacklightEffectList::CONTRAST) {
        out |= BacklightEffects::CONTRAST;
    }
    if list.contains(BacklightEffectList::REACTION) {
        out |= BacklightEffects::REACTION;
    }
    if list.contains(BacklightEffectList::RANDOM) {
        out |= BacklightEffects::RANDOM;
    }
    if list.contains(BacklightEffectList::WAVES) {
        out |= BacklightEffects::WAVES;
    }
    out
}

fn effect_to_firmware(effect: BacklightEffect) -> FirmwareEffect {
    match effect {
        BacklightEffect::Static => FirmwareEffect::Static,
        BacklightEffect::None => FirmwareEffect::None,
        BacklightEffect::Breathing => FirmwareEffect::Breathing,
        BacklightEffect::Contrast => FirmwareEffect::Contrast,
        BacklightEffect::Reaction => FirmwareEffect::Reaction,
        BacklightEffect::Random => FirmwareEffect::Random,
        BacklightEffect::Waves => FirmwareEffect::Waves,
    }
}

/// Merge the two replies into a [`BacklightState`].
fn state_from(config: &BacklightConfig, info: &BacklightInfo, version: u8) -> BacklightState {
    let supported_effects = effects_from_firmware(config.effect_list);
    let mode = mode_from_firmware(config.mode);
    // In `PermanentManual` mode `info.current_level` drops to `0` whenever the
    // proximity fade-out timer turns the LEDs off while the user's hands are on
    // the mouse; report the held manual level from `config` so the UI and
    // subsequent level clicks reflect the configured brightness.
    let current_level = if mode == BacklightMode::PermanentManual
        && version >= LEVEL_VERSION
        && config.current_level < info.nb_levels
    {
        config.current_level
    } else {
        info.current_level
    };
    BacklightState {
        enabled: config.enabled,
        mode,
        status: status_from_firmware(info.status),
        current_level,
        nb_levels: info.nb_levels,
        power_save: config.options.contains(BacklightOptions::PWR_SAVE),
        controls: controls_from(config.options, version, info.nb_levels, supported_effects),
        // The timer Logi Options+ shows is the hands-out fade-out. Below the
        // duration version the bytes are preserved on other writes but not
        // reported as a timer software set.
        duration: if version >= DURATION_VERSION {
            BacklightDuration::from_units(config.duration_hands_out)
        } else {
            None
        },
        powered_duration: if version >= DURATION_VERSION {
            BacklightDuration::from_units(config.duration_powered)
        } else {
            None
        },
        effect: effect_from_firmware(info.effect),
        supported_effects,
        wow: config.options.contains(BacklightOptions::WOW),
        hands_in_duration: if version >= DURATION_VERSION {
            BacklightDuration::from_units(config.duration_hands_in)
        } else {
            None
        },
        oob_duration: if version >= DURATION_VERSION {
            BacklightDuration::from_units(info.oob_duration_hands_out)
        } else {
            None
        },
        oob_hands_in_duration: if version >= DURATION_VERSION {
            BacklightDuration::from_units(info.oob_duration_hands_in)
        } else {
            None
        },
        oob_powered_duration: if version >= DURATION_VERSION {
            BacklightDuration::from_units(info.oob_duration_powered)
        } else {
            None
        },
    }
}

/// The level `change` makes the keyboard hold, when software chooses it.
///
/// [`BacklightChange::Level`] names its own. [`BacklightChange::Automatic`]
/// `(false)` freezes the level the keyboard shows now, so turning the sensor
/// off changes nothing visible and never guesses at the stored level, which
/// may be a deliberate `0`. Below feature version 3 software does not choose
/// the level, so the stored one is written back as read and not checked.
fn held_level(
    change: BacklightChange,
    info: &BacklightInfo,
    controls: BacklightControls,
) -> Option<u8> {
    match change {
        BacklightChange::Level(level) => Some(level),
        BacklightChange::Automatic(false) if controls.contains(BacklightControls::LEVEL) => {
            Some(info.current_level)
        }
        _ => None,
    }
}

/// The `setBacklightConfig` request that applies `change` to `config`,
/// holding `held` (see [`held_level`]).
///
/// Everything `change` does not touch is written back as read: the effect
/// (sent as "do not change"), the level, the other fade-out durations and the
/// other options. [`BacklightChange::Duration`],
/// [`BacklightChange::HandsInDuration`], and
/// [`BacklightChange::PoweredDuration`] each update only their own timer in
/// 5-second units, while [`BacklightChange::RestoreFactoryDurations`] restores
/// every non-zero out-of-box duration reported by `getBacklightInfo` in one
/// write and keeps the fourth duration as read. The mode survives too, except
/// from [`BacklightMode::TemporaryManual`], which `setBacklightConfig` cannot
/// write; see [`update_backlight`].
fn request_for(
    config: &BacklightConfig,
    info: &BacklightInfo,
    change: BacklightChange,
    held: Option<u8>,
) -> SetBacklightConfig {
    let mut request = SetBacklightConfig {
        enabled: config.enabled,
        options: config.options,
        mode: mode_to_firmware(mode_from_firmware(config.mode)),
        // `None` sends the 0xff "do not change" sentinel, keeping whichever
        // effect the device already runs.
        effect: None,
        current_level: config.current_level,
        duration_hands_out: config.duration_hands_out,
        duration_hands_in: config.duration_hands_in,
        duration_powered: config.duration_powered,
        duration_not_powered: config.duration_not_powered,
    };
    match change {
        BacklightChange::Enabled(enabled) => request.enabled = enabled,
        BacklightChange::Automatic(true) => request.mode = FirmwareMode::Automatic,
        BacklightChange::Automatic(false) | BacklightChange::Level(_) => {
            request.mode = FirmwareMode::PermanentManual;
            if let Some(level) = held {
                request.current_level = level;
                if matches!(change, BacklightChange::Level(l) if l > 0)
                    && info.effect == FirmwareEffect::None
                    && config.effect_list.contains(BacklightEffectList::STATIC)
                {
                    request.effect = Some(FirmwareEffect::Static);
                }
            }
        }
        BacklightChange::PowerSave(on) => request.options.set(BacklightOptions::PWR_SAVE, on),
        BacklightChange::Duration(duration) => {
            request.duration_hands_out = duration.units();
        }
        BacklightChange::HandsInDuration(duration) => {
            request.duration_hands_in = duration.units();
        }
        BacklightChange::PoweredDuration(duration) => {
            request.duration_powered = duration.units();
        }
        BacklightChange::RestoreFactoryDurations => {
            if info.oob_duration_hands_out > 0 {
                request.duration_hands_out = info.oob_duration_hands_out;
            }
            if info.oob_duration_hands_in > 0 {
                request.duration_hands_in = info.oob_duration_hands_in;
            }
            if info.oob_duration_powered > 0 {
                request.duration_powered = info.oob_duration_powered;
            }
        }
        BacklightChange::Effect(effect) => {
            request.effect = Some(effect_to_firmware(effect));
        }
        BacklightChange::Wow(on) => request.options.set(BacklightOptions::WOW, on),
    }
    request
}

/// Whether the configuration read back after a write carries `change`,
/// holding `held`.
fn carries(
    config: &BacklightConfig,
    info: &BacklightInfo,
    change: BacklightChange,
    held: Option<u8>,
) -> bool {
    let mode = mode_from_firmware(config.mode);
    match change {
        BacklightChange::Enabled(enabled) => config.enabled == enabled,
        BacklightChange::Automatic(true) => {
            matches!(
                mode,
                BacklightMode::Automatic | BacklightMode::TemporaryManual
            )
        }
        BacklightChange::Automatic(false) | BacklightChange::Level(_) => {
            mode == BacklightMode::PermanentManual
                && held.is_none_or(|level| config.current_level == level)
        }
        BacklightChange::PowerSave(on) => config.options.contains(BacklightOptions::PWR_SAVE) == on,
        BacklightChange::Duration(duration) => config.duration_hands_out == duration.units(),
        BacklightChange::HandsInDuration(duration) => config.duration_hands_in == duration.units(),
        BacklightChange::PoweredDuration(duration) => config.duration_powered == duration.units(),
        BacklightChange::RestoreFactoryDurations => {
            (info.oob_duration_hands_out == 0
                || config.duration_hands_out == info.oob_duration_hands_out)
                && (info.oob_duration_hands_in == 0
                    || config.duration_hands_in == info.oob_duration_hands_in)
                && (info.oob_duration_powered == 0
                    || config.duration_powered == info.oob_duration_powered)
        }
        BacklightChange::Effect(effect) => info.effect == effect_to_firmware(effect),
        BacklightChange::Wow(on) => config.options.contains(BacklightOptions::WOW) == on,
    }
}

/// Read the current backlight state of the keyboard on `route`.
///
/// `FeatureUnsupported` when the device does not expose HID++ `0x1982` - RGB
/// keyboards (`0x8070` / `0x8080`) and every mouse fall in that group.
pub async fn get_backlight(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<BacklightState, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_backlight_on_channel(&channel, index).await
    })
    .await
}

/// Read the current backlight state on an already-open [`SharedChannel`].
pub async fn get_backlight_on(shared: &SharedChannel) -> Result<BacklightState, WriteError> {
    get_backlight_on_channel(shared.channel(), shared.device_index()).await
}

async fn get_backlight_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<BacklightState, WriteError> {
    match Device::new(Arc::clone(channel), index).await {
        Ok(mut device) => get_hidpp20_backlight(&mut device).await,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            get_hidpp10_backlight(channel, index).await
        }
        Err(_) => Err(WriteError::DeviceUnreachable { index }),
    }
}

async fn get_hidpp20_backlight(device: &mut Device) -> Result<BacklightState, WriteError> {
    match open_feature_with_version::<BacklightFeature>(device).await {
        Ok((feature, version)) => {
            let (config, info) = read_raw(&feature).await?;
            Ok(state_from(&config, &info, version))
        }
        Err(WriteError::FeatureUnsupported { .. }) => {
            if let Ok(feature) = open_feature::<Backlight3Feature>(device).await {
                let (cfg, info) = read_backlight3(&feature).await?;
                return Ok(state_from_backlight3(&cfg, info));
            }
            if let Ok(feature) = open_feature::<Backlight1Feature>(device).await {
                let cfg = read_backlight1(&feature).await?;
                return Ok(state_from_backlight1(cfg));
            }
            Err(WriteError::FeatureUnsupported {
                feature_hex: BacklightFeature::ID,
            })
        }
        Err(other) => Err(other),
    }
}

/// Apply one [`BacklightChange`] to the keyboard on `route`, and return the
/// read-back state.
///
/// A read-modify-write of the whole `setBacklightConfig` into non-volatile
/// memory, as Logi Options+ does: the change survives reconnects, host
/// switches and power cycles, so nothing needs to re-apply it. Whatever
/// `change` does not touch is written back as read - the effect, the level,
/// the other fade-out durations and the other options - so turning the
/// backlight off and on again returns it as it was. Disabling sets the
/// firmware's own master switch: the LEDs stay dark whatever the sensors see,
/// and the keyboard reports [`BacklightStatus::DisabledBySoftware`].
///
/// The mode survives too, except from [`BacklightMode::TemporaryManual`] -
/// the state the keyboard enters on its own when the user presses its
/// backlight keys. `setBacklightConfig` cannot write that mode, so it lands
/// in [`BacklightMode::Automatic`] and the level goes back under ambient-light
/// control. Promoting it to [`BacklightMode::PermanentManual`] would hold the
/// level but make a deliberately temporary adjustment permanent, so the
/// firmware's own fallback wins instead. Read the mode first and tell the user
/// when this applies.
///
/// # Errors
///
/// - `FeatureUnsupported` when the device does not expose HID++ `0x1982` -
///   RGB keyboards (`0x8070` / `0x8080`) and every mouse fall in that group.
/// - `BacklightChangeUnsupported` when a fresh read shows the keyboard does
///   not offer `change` (see [`BacklightState::accepts`]); nothing is written.
/// - `BacklightNotApplied` when the keyboard acknowledges the write but the
///   configuration read back afterwards does not carry `change`.
pub async fn update_backlight(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        update_backlight_on_channel(&channel, index, change).await
    })
    .await
}

/// [`update_backlight`] on an already-open [`SharedChannel`].
pub async fn update_backlight_on(
    shared: &SharedChannel,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    update_backlight_on_channel(shared.channel(), shared.device_index(), change).await
}

async fn update_backlight_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    match Device::new(Arc::clone(channel), index).await {
        Ok(mut device) => update_hidpp20_backlight(&mut device, index, change).await,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            update_hidpp10_backlight(channel, index, change).await
        }
        Err(_) => Err(WriteError::DeviceUnreachable { index }),
    }
}

async fn update_hidpp20_backlight(
    device: &mut Device,
    index: u8,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    match open_feature_with_version::<BacklightFeature>(device).await {
        Ok((feature, version)) => {
            update_1982_backlight(&feature, version, index, change).await
        }
        Err(WriteError::FeatureUnsupported { .. }) => {
            if let Ok(feature) = open_feature::<Backlight3Feature>(device).await {
                return update_1983_backlight(&feature, change).await;
            }
            if let Ok(feature) = open_feature::<Backlight1Feature>(device).await {
                return update_1981_backlight(&feature, change).await;
            }
            Err(WriteError::FeatureUnsupported {
                feature_hex: BacklightFeature::ID,
            })
        }
        Err(other) => Err(other),
    }
}

async fn update_1982_backlight(
    feature: &BacklightFeature,
    version: u8,
    index: u8,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    let (config, info) = read_raw(feature).await?;
    let before = state_from(&config, &info, version);
    if !before.accepts(change) {
        return Err(WriteError::BacklightChangeUnsupported { change });
    }
    let held = held_level(change, &info, before.controls);
    let req = request_for(&config, &info, change, held);
    feature.set_backlight_config(req).await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::WriteBacklight, BacklightFeature::ID)
    })?;
    // Trigger HID++ 0x1982 function 3 (`setBacklightEffect`) in RAM so the
    // physical keyboard wakes immediately and displays the new brightness
    // level (including 0 = dark) or lighting effect live without waiting for
    // the user to touch the proximity sensor or press a key.
    if version >= LEVEL_VERSION
        && req.enabled
        && matches!(
            change,
            BacklightChange::Enabled(true)
                | BacklightChange::Automatic(_)
                | BacklightChange::Level(_)
                | BacklightChange::Effect(_)
        )
    {
        let live_effect = req.effect.unwrap_or(info.effect);
        if let Err(err) = feature.set_backlight_effect(live_effect).await {
            debug!(
                index,
                ?err,
                "live backlight effect preview was not accepted"
            );
        }
    }
    debug!(index, %change, "wrote backlight config");
    let (config, info) = read_raw(feature).await?;
    if !carries(&config, &info, change, held) {
        return Err(WriteError::BacklightNotApplied { change });
    }
    Ok(state_from(&config, &info, version))
}

async fn read_backlight3(
    feature: &Backlight3Feature,
) -> Result<(Backlight3Config, Backlight3Info), WriteError> {
    let cfg = feature.get_backlight_config().await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::ReadBacklight, Backlight3Feature::ID)
    })?;
    let info = feature.get_backlight_info().await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::ReadBacklight, Backlight3Feature::ID)
    })?;
    Ok((cfg, info))
}

fn state_from_backlight3(cfg: &Backlight3Config, info: Backlight3Info) -> BacklightState {
    let mode = match cfg.mode {
        1 => BacklightMode::Automatic,
        2 => BacklightMode::TemporaryManual,
        3 => BacklightMode::PermanentManual,
        _ => BacklightMode::None,
    };
    let status = if cfg.enabled {
        match info.status {
            0 => BacklightStatus::DisabledBySoftware,
            1 => BacklightStatus::DisabledByCriticalBattery,
            3 => BacklightStatus::AlsSaturated,
            4 => BacklightStatus::TemporaryManual,
            5 => BacklightStatus::PermanentManual,
            _ => BacklightStatus::AlsAutomatic,
        }
    } else {
        BacklightStatus::DisabledBySoftware
    };
    let nb_levels = info.nb_levels.max(1);
    let current_level = if mode == BacklightMode::PermanentManual && cfg.current_level < nb_levels {
        cfg.current_level
    } else {
        info.current_level
    };
    let mut controls = BacklightControls::AUTOMATIC | BacklightControls::DURATION;
    if nb_levels > 1 {
        controls |= BacklightControls::LEVEL;
    }
    BacklightState {
        enabled: cfg.enabled,
        mode,
        status,
        current_level,
        nb_levels,
        power_save: false,
        controls,
        duration: BacklightDuration::try_from(cfg.duration_hands_out).ok(),
        powered_duration: None,
        effect: BacklightEffect::Static,
        supported_effects: BacklightEffects::STATIC,
        wow: false,
        hands_in_duration: None,
        oob_duration: None,
        oob_hands_in_duration: None,
        oob_powered_duration: None,
    }
}

async fn update_1983_backlight(
    feature: &Backlight3Feature,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    let (mut cfg, info) = read_backlight3(feature).await?;
    let nb_levels = info.nb_levels.max(1);
    match change {
        BacklightChange::Enabled(enabled) => cfg.enabled = enabled,
        BacklightChange::Automatic(true) => cfg.mode = 1,
        BacklightChange::Automatic(false) => {
            cfg.mode = 3;
            if nb_levels > 1 && info.current_level < nb_levels {
                cfg.current_level = info.current_level;
            }
        }
        BacklightChange::Level(level) => {
            if nb_levels <= 1 {
                return Err(WriteError::FeatureUnsupported {
                    feature_hex: Backlight3Feature::ID,
                });
            }
            if level >= nb_levels {
                return Err(WriteError::BacklightChangeUnsupported { change });
            }
            cfg.mode = 3;
            cfg.current_level = level;
        }
        BacklightChange::Duration(duration) => {
            cfg.duration_hands_out = duration.seconds();
        }
        _ => {
            return Err(WriteError::FeatureUnsupported {
                feature_hex: Backlight3Feature::ID,
            });
        }
    }
    feature.set_backlight_config(&cfg).await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::WriteBacklight, Backlight3Feature::ID)
    })?;
    let (after_cfg, after_info) = read_backlight3(feature).await?;
    let applied = match change {
        BacklightChange::Enabled(en) => after_cfg.enabled == en,
        BacklightChange::Automatic(true) => matches!(after_cfg.mode, 1 | 2),
        BacklightChange::Automatic(false) => after_cfg.mode == 3,
        BacklightChange::Level(level) => after_cfg.mode == 3 && after_cfg.current_level == level,
        BacklightChange::Duration(d) => after_cfg.duration_hands_out == d.seconds(),
        _ => false,
    };
    if !applied {
        return Err(WriteError::BacklightNotApplied { change });
    }
    Ok(state_from_backlight3(&after_cfg, after_info))
}

async fn read_backlight1(feature: &Backlight1Feature) -> Result<Backlight1Config, WriteError> {
    feature.get_backlight_config().await.map_err(|e| {
        classify_hidpp_error(e, HidppOperation::ReadBacklight, Backlight1Feature::ID)
    })
}

fn state_from_backlight1(cfg: Backlight1Config) -> BacklightState {
    let nb_levels = cfg.nb_levels.max(cfg.level.saturating_add(1)).max(1);
    let mut controls = BacklightControls::DURATION;
    if nb_levels > 1 {
        controls |= BacklightControls::LEVEL;
    }
    BacklightState {
        enabled: cfg.enabled,
        mode: BacklightMode::PermanentManual,
        status: if cfg.enabled {
            BacklightStatus::PermanentManual
        } else {
            BacklightStatus::DisabledBySoftware
        },
        current_level: cfg.level,
        nb_levels,
        power_save: false,
        controls,
        duration: BacklightDuration::try_from(u16::from(cfg.timeout_raw)).ok(),
        powered_duration: None,
        effect: BacklightEffect::Static,
        supported_effects: BacklightEffects::STATIC,
        wow: false,
        hands_in_duration: None,
        oob_duration: None,
        oob_hands_in_duration: None,
        oob_powered_duration: None,
    }
}

async fn update_1981_backlight(
    feature: &Backlight1Feature,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    let mut cfg = read_backlight1(feature).await?;
    let nb_levels = cfg.nb_levels.max(cfg.level.saturating_add(1)).max(1);
    let mut next_enabled = cfg.enabled;
    let mut next_level = cfg.level;
    match change {
        BacklightChange::Enabled(enabled) => next_enabled = enabled,
        BacklightChange::Level(level) => {
            if nb_levels <= 1 {
                return Err(WriteError::FeatureUnsupported {
                    feature_hex: Backlight1Feature::ID,
                });
            }
            if level >= nb_levels {
                return Err(WriteError::BacklightChangeUnsupported { change });
            }
            next_level = level;
        }
        BacklightChange::Duration(duration) => {
            let Ok(raw_timeout) = u8::try_from(duration.seconds()) else {
                return Err(WriteError::BacklightChangeUnsupported { change });
            };
            cfg.timeout_raw = raw_timeout;
        }
        _ => {
            return Err(WriteError::FeatureUnsupported {
                feature_hex: Backlight1Feature::ID,
            });
        }
    }
    feature
        .set_backlight_config(next_enabled, next_level, cfg)
        .await
        .map_err(|e| {
            classify_hidpp_error(e, HidppOperation::WriteBacklight, Backlight1Feature::ID)
        })?;
    let after = read_backlight1(feature).await?;
    let applied = match change {
        BacklightChange::Enabled(en) => after.enabled == en,
        BacklightChange::Level(level) => after.level == level,
        BacklightChange::Duration(d) => u16::from(after.timeout_raw) == d.seconds(),
        _ => false,
    };
    if !applied {
        return Err(WriteError::BacklightNotApplied { change });
    }
    Ok(state_from_backlight1(after))
}

fn state_from_hidpp10_illumination(illum: Hidpp10Illumination) -> BacklightState {
    let max_level = (illum.raw[1] >> 4).max(4).max(illum.level);
    let nb_levels = max_level.saturating_add(1);
    BacklightState {
        enabled: illum.enabled,
        mode: BacklightMode::PermanentManual,
        status: if illum.enabled {
            BacklightStatus::PermanentManual
        } else {
            BacklightStatus::DisabledBySoftware
        },
        current_level: illum.level,
        nb_levels,
        power_save: false,
        controls: BacklightControls::LEVEL,
        duration: None,
        powered_duration: None,
        effect: BacklightEffect::Static,
        supported_effects: BacklightEffects::STATIC,
        wow: false,
        hands_in_duration: None,
        oob_duration: None,
        oob_hands_in_duration: None,
        oob_powered_duration: None,
    }
}

async fn get_hidpp10_backlight(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<BacklightState, WriteError> {
    let illum = read_illumination(channel, index).await.map_err(|e| {
        classify_hidpp10_error(e, HidppOperation::ReadBacklight, BacklightFeature::ID, index)
    })?;
    Ok(state_from_hidpp10_illumination(illum))
}

async fn update_hidpp10_backlight(
    channel: &Arc<HidppChannel>,
    index: u8,
    change: BacklightChange,
) -> Result<BacklightState, WriteError> {
    let mut illum = read_illumination(channel, index).await.map_err(|e| {
        classify_hidpp10_error(e, HidppOperation::ReadBacklight, BacklightFeature::ID, index)
    })?;
    let before = state_from_hidpp10_illumination(illum);
    match change {
        BacklightChange::Enabled(enabled) => illum.enabled = enabled,
        BacklightChange::Level(level) => {
            if level >= before.nb_levels {
                return Err(WriteError::BacklightChangeUnsupported { change });
            }
            illum.level = level;
        }
        _ => {
            return Err(WriteError::FeatureUnsupported {
                feature_hex: BacklightFeature::ID,
            });
        }
    }
    write_illumination(channel, index, illum).await.map_err(|e| {
        classify_hidpp10_error(
            e,
            HidppOperation::WriteBacklight,
            BacklightFeature::ID,
            index,
        )
    })?;
    let after = read_illumination(channel, index).await.map_err(|e| {
        classify_hidpp10_error(e, HidppOperation::ReadBacklight, BacklightFeature::ID, index)
    })?;
    let applied = match change {
        BacklightChange::Enabled(en) => after.enabled == en,
        BacklightChange::Level(level) => after.level == level,
        _ => false,
    };
    if !applied {
        return Err(WriteError::BacklightNotApplied { change });
    }
    Ok(state_from_hidpp10_illumination(after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    const BACKLIGHT_INDEX: u8 = 0x08;
    /// `getBacklightInfo`: eight levels, the sensor currently showing 4.
    const NB_LEVELS: u8 = 8;
    const SHOWN_LEVEL: u8 = 4;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum KeyboardFault {
        /// Answer `getBacklightConfig` with a short report.
        ShortConfigReply,
        /// Acknowledge `setBacklightConfig` but keep the old level.
        IgnoresLevel,
        /// Acknowledge `setBacklightConfig` but keep the old effect.
        IgnoresEffect,
        /// Acknowledge `setBacklightConfig` but keep the old fade-out durations.
        IgnoresDurations,
    }

    /// A scripted `0x1982` keyboard.
    #[derive(Clone, Copy)]
    struct Keyboard {
        /// The `getBacklightConfig` payload; `setBacklightConfig` stores into
        /// it as firmware does.
        config: [u8; 16],
        /// Out-of-box fade-out durations reported by `getBacklightInfo`.
        oob_durations: [u16; 4],
        /// Current effect reported by `getBacklightInfo`.
        effect: FirmwareEffect,
        /// The feature version the root `getFeature` reports.
        version: u8,
        /// Optional firmware fault injected into the scripted responder.
        fault: Option<KeyboardFault>,
    }

    impl Keyboard {
        /// Enabled, automatic mode, level 4, durations 0x0001 / 0x0002 /
        /// 0x0003 and a non-zero fourth duration 0x0405; version 3 with the
        /// sensor, a held level and battery saving supported, saving off.
        fn v3() -> Self {
            let mut config = [0u8; 16];
            config[0] = 1;
            config[1] = u8::from(FirmwareMode::Automatic) << 3;
            config[2] = capability_byte(
                BacklightOptions::AUTO_MODE_SUPPORTED
                    | BacklightOptions::PERM_MANUAL_SUPPORTED
                    | BacklightOptions::PWR_SAVE_SUPPORTED,
            );
            config[5] = 4;
            config[6..14].copy_from_slice(&[0x01, 0, 0x02, 0, 0x03, 0, 0x05, 0x04]);
            Self {
                config,
                oob_durations: [0; 4],
                effect: FirmwareEffect::Static,
                version: 3,
                fault: None,
            }
        }

        fn oob_durations(
            mut self,
            hands_out: u16,
            hands_in: u16,
            powered: u16,
            not_powered: u16,
        ) -> Self {
            self.oob_durations = [hands_out, hands_in, powered, not_powered];
            self
        }

        fn durations(
            mut self,
            hands_out: u16,
            hands_in: u16,
            powered: u16,
            not_powered: u16,
        ) -> Self {
            for (slot, value) in self.config[6..14].as_chunks_mut::<2>().0.iter_mut().zip([
                hands_out,
                hands_in,
                powered,
                not_powered,
            ]) {
                *slot = value.to_le_bytes();
            }
            self
        }

        fn effects(mut self, list: BacklightEffectList) -> Self {
            let [lo, hi] = list.bits().to_le_bytes();
            self.config[3] = lo;
            self.config[4] = hi;
            self
        }

        fn mode(mut self, mode: FirmwareMode) -> Self {
            self.config[1] = (self.config[1] & !(0b11 << 3)) | (u8::from(mode) << 3);
            self
        }

        fn level(mut self, level: u8) -> Self {
            self.config[5] = level;
            self
        }

        fn options_low(mut self, options: BacklightOptions) -> Self {
            self.config[1] |= options.bits().to_le_bytes()[0];
            self
        }

        fn capabilities(mut self, options: BacklightOptions) -> Self {
            self.config[2] = capability_byte(options);
            self
        }
    }

    /// The high (capability) byte of the config's options field.
    fn capability_byte(options: BacklightOptions) -> u8 {
        options.bits().to_le_bytes()[1]
    }

    fn stateful_backlight(
        keyboard: Keyboard,
    ) -> (ScriptedRawHidChannel, crate::replay::ReplayChannelHandle) {
        let state = Mutex::new((keyboard.config, keyboard.effect));
        ScriptedRawHidChannel::with_dynamic_responder(move |request| {
            if request.len() < 7 || !matches!(request[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 16];
            let long = match (request[2], request[3] >> 4) {
                (0x00, 0x01) => {
                    payload[0] = 4;
                    false
                }
                (0x00, 0x00) => {
                    if u16::from_be_bytes([request[4], request[5]]) == BacklightFeature::ID {
                        payload[0] = BACKLIGHT_INDEX;
                        payload[2] = keyboard.version;
                    }
                    false
                }
                (BACKLIGHT_INDEX, 0x00) => {
                    payload = state.lock().expect("backlight state").0;
                    keyboard.fault != Some(KeyboardFault::ShortConfigReply)
                }
                (BACKLIGHT_INDEX, 0x01) => {
                    let mut current = state.lock().expect("backlight state");
                    current.0[0] = request[4];
                    current.0[1] = request[5];
                    if keyboard.fault != Some(KeyboardFault::IgnoresEffect)
                        && request[6] != 0xff
                        && let Ok(effect) = FirmwareEffect::try_from(request[6])
                    {
                        current.1 = effect;
                    }
                    if keyboard.fault != Some(KeyboardFault::IgnoresLevel) {
                        current.0[5] = request[7];
                    }
                    if keyboard.fault != Some(KeyboardFault::IgnoresDurations) {
                        current.0[6..14].copy_from_slice(&request[8..16]);
                    }
                    true
                }
                (BACKLIGHT_INDEX, 0x02) => {
                    let effect = state.lock().expect("backlight state").1;
                    payload[..4].copy_from_slice(&[
                        NB_LEVELS,
                        SHOWN_LEVEL,
                        u8::from(FirmwareStatus::AlsAutomatic),
                        u8::from(effect),
                    ]);
                    for (slot, value) in payload[4..12]
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(keyboard.oob_durations)
                    {
                        *slot = value.to_le_bytes();
                    }
                    true
                }
                (BACKLIGHT_INDEX, 0x03) => {
                    if keyboard.fault != Some(KeyboardFault::IgnoresEffect)
                        && let Ok(effect) = FirmwareEffect::try_from(request[4])
                    {
                        state.lock().expect("backlight state").1 = effect;
                    }
                    false
                }
                _ => return None,
            };
            let mut response = vec![0u8; if long { 20 } else { 7 }];
            response[0] = if long { 0x11 } else { 0x10 };
            response[1..4].copy_from_slice(&request[1..4]);
            let payload_len = response.len() - 4;
            response[4..].copy_from_slice(&payload[..payload_len]);
            Some(response)
        })
    }

    fn config_writes(handle: &crate::replay::ReplayChannelHandle) -> Vec<Vec<u8>> {
        handle
            .written_reports()
            .into_iter()
            .filter(|report| {
                report.len() >= 16 && report[2] == BACKLIGHT_INDEX && report[3] >> 4 == 0x01
            })
            .map(|report| report[4..16].to_vec())
            .collect()
    }

    /// Apply `change` to `keyboard`; the result and every config written.
    async fn update(
        keyboard: Keyboard,
        change: BacklightChange,
    ) -> (Result<BacklightState, WriteError>, Vec<Vec<u8>>) {
        let (raw, handle) = stateful_backlight(keyboard);
        let channel = scripted_channel(raw).await;
        let result = update_backlight_on_channel(&channel, 0xff, change).await;
        (result, config_writes(&handle))
    }

    /// The `setBacklightConfig` arguments for `keyboard`'s durations with
    /// these leading bytes; the effect is always "do not change".
    fn written(enabled: u8, options_byte: u8, level: u8) -> Vec<u8> {
        vec![
            enabled,
            options_byte,
            0xff,
            level,
            0x01,
            0,
            0x02,
            0,
            0x03,
            0,
            // Bytes 10..12: the fourth duration, written back as read.
            0x05,
            0x04,
        ]
    }

    const AUTOMATIC: u8 = 1 << 3;
    const PERMANENT: u8 = 3 << 3;

    #[tokio::test]
    async fn toggling_keeps_the_fourth_fade_out_duration() -> Result<(), WriteError> {
        let (state, writes) = update(Keyboard::v3(), BacklightChange::Enabled(false)).await;
        assert!(!state?.enabled);
        assert_eq!(writes, vec![written(0, AUTOMATIC, 4)]);
        Ok(())
    }

    #[tokio::test]
    async fn every_change_writes_the_unmodelled_option_bits_back_as_read() -> Result<(), WriteError>
    {
        // Bits 5..=7 of the options byte have no flag. Logi Options+ 2.8
        // reads bit 5 as a third mode bit; Solaar and OpenLogi read two. The
        // keyboard's value goes back as read either way.
        const UNMODELLED: u8 = 0b1110_0000;
        let saving = BacklightOptions::PWR_SAVE.bits().to_le_bytes()[0];
        let keyboard =
            Keyboard::v3().options_low(BacklightOptions::from_bits_retain(UNMODELLED.into()));
        for (change, expected) in [
            (
                BacklightChange::Enabled(false),
                written(0, UNMODELLED | AUTOMATIC, 4),
            ),
            (
                BacklightChange::PowerSave(true),
                written(1, UNMODELLED | AUTOMATIC | saving, 4),
            ),
            // A mode change rewrites bits 3..=4 only.
            (
                BacklightChange::Level(2),
                written(1, UNMODELLED | PERMANENT, 2),
            ),
        ] {
            let (state, writes) = update(keyboard, change).await;
            state?;
            assert_eq!(writes, vec![expected], "{change}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_short_config_reply_is_never_written_back() {
        // A three-byte reply would zero-fill the level and every duration.
        let keyboard = Keyboard {
            fault: Some(KeyboardFault::ShortConfigReply),
            ..Keyboard::v3()
        };
        let (state, writes) = update(keyboard, BacklightChange::Enabled(false)).await;
        assert!(matches!(state, Err(WriteError::UnsupportedResponse { .. })));
        assert!(writes.is_empty());
    }

    #[tokio::test]
    async fn a_level_is_held_in_permanent_manual_mode() -> Result<(), WriteError> {
        let (state, writes) = update(Keyboard::v3(), BacklightChange::Level(2)).await;
        let state = state?;
        assert_eq!(writes, vec![written(1, PERMANENT, 2)]);
        assert_eq!(state.mode, BacklightMode::PermanentManual);
        assert!(state.controls.contains(BacklightControls::LEVEL));
        Ok(())
    }

    #[tokio::test]
    async fn turning_the_sensor_off_freezes_the_level_shown_now() -> Result<(), WriteError> {
        // Whatever level is stored - one software set, or a deliberate 0 -
        // the keyboard keeps showing what the sensor chose.
        for stored in [6, 0] {
            let keyboard = Keyboard::v3().level(stored);
            let (state, writes) = update(keyboard, BacklightChange::Automatic(false)).await;
            assert_eq!(
                state?.mode,
                BacklightMode::PermanentManual,
                "stored {stored}"
            );
            assert_eq!(
                writes,
                vec![written(1, PERMANENT, SHOWN_LEVEL)],
                "stored {stored}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn before_version_3_turning_the_sensor_off_keeps_the_stored_level()
    -> Result<(), WriteError> {
        // Software does not choose the level there, so the stored one goes
        // back as read and a keyboard that ignores the byte still succeeds.
        let keyboard = Keyboard {
            version: 2,
            fault: Some(KeyboardFault::IgnoresLevel),
            ..Keyboard::v3().level(6)
        };
        let (state, writes) = update(keyboard, BacklightChange::Automatic(false)).await;
        assert_eq!(state?.mode, BacklightMode::PermanentManual);
        assert_eq!(writes, vec![written(1, PERMANENT, 6)]);
        Ok(())
    }

    #[tokio::test]
    async fn turning_the_sensor_on_keeps_the_stored_level() -> Result<(), WriteError> {
        let keyboard = Keyboard::v3().mode(FirmwareMode::PermanentManual).level(2);
        let (state, writes) = update(keyboard, BacklightChange::Automatic(true)).await;
        assert!(state?.is_automatic());
        assert_eq!(writes, vec![written(1, AUTOMATIC, 2)]);
        Ok(())
    }

    #[tokio::test]
    async fn battery_saving_flips_only_its_own_option() -> Result<(), WriteError> {
        let wow = BacklightOptions::WOW.bits().to_le_bytes()[0];
        let saving = BacklightOptions::PWR_SAVE.bits().to_le_bytes()[0];
        let keyboard = Keyboard::v3().options_low(BacklightOptions::WOW);
        let (state, writes) = update(keyboard, BacklightChange::PowerSave(true)).await;
        assert!(state?.power_save);
        assert_eq!(writes, vec![written(1, AUTOMATIC | wow | saving, 4)]);

        let keyboard =
            Keyboard::v3().options_low(BacklightOptions::WOW | BacklightOptions::PWR_SAVE);
        let (state, writes) = update(keyboard, BacklightChange::PowerSave(false)).await;
        assert!(!state?.power_save);
        assert_eq!(writes, vec![written(1, AUTOMATIC | wow, 4)]);
        Ok(())
    }

    /// A test duration; the type guarantees every constructed value is legal.
    fn duration(seconds: u16) -> BacklightDuration {
        BacklightDuration::try_from(seconds).expect("a listed step is a valid duration")
    }

    #[tokio::test]
    async fn a_duration_sets_only_hands_out_fade_and_keeps_hands_in_and_the_rest()
    -> Result<(), WriteError> {
        let (state, writes) = update(Keyboard::v3(), BacklightChange::Duration(duration(15))).await;
        let state = state?;
        assert_eq!(state.duration, Some(duration(15)));
        assert_eq!(state.hands_in_duration, Some(duration(10)));
        assert_eq!(state.powered_duration, Some(duration(15)));
        assert_eq!(state.mode, BacklightMode::Automatic);
        assert!(state.controls.contains(BacklightControls::DURATION));
        // 15 seconds is 3 units. Hands-in stays 2; powered stays 3; the fourth
        // duration stays 0x0405.
        assert_eq!(
            writes,
            vec![vec![
                1, AUTOMATIC, 0xff, 4, 0x03, 0, 0x02, 0, 0x03, 0, 0x05, 0x04
            ]]
        );
        Ok(())
    }

    #[tokio::test]
    async fn hands_in_duration_sets_only_proximity_fade_and_preserves_hands_out()
    -> Result<(), WriteError> {
        let (state, writes) = update(
            Keyboard::v3(),
            BacklightChange::HandsInDuration(duration(45)),
        )
        .await;
        let state = state?;
        assert_eq!(state.duration, Some(duration(5)));
        assert_eq!(state.hands_in_duration, Some(duration(45)));
        assert_eq!(state.powered_duration, Some(duration(15)));
        assert!(
            state
                .controls
                .contains(BacklightControls::HANDS_IN_DURATION)
        );
        // 45 seconds is 9 units. Hands-out stays 1; powered stays 3; the fourth
        // duration stays 0x0405.
        assert_eq!(
            writes,
            vec![vec![
                1, AUTOMATIC, 0xff, 4, 0x01, 0, 0x09, 0, 0x03, 0, 0x05, 0x04
            ]]
        );

        let before_v3 = Keyboard {
            version: 2,
            ..Keyboard::v3()
        };
        let (unsupported, unsupported_writes) =
            update(before_v3, BacklightChange::HandsInDuration(duration(45))).await;
        assert!(matches!(
            unsupported,
            Err(WriteError::BacklightChangeUnsupported {
                change: BacklightChange::HandsInDuration(d)
            }) if d == duration(45)
        ));
        assert!(unsupported_writes.is_empty());

        let ignored = Keyboard {
            fault: Some(KeyboardFault::IgnoresDurations),
            ..Keyboard::v3()
        };
        let (not_applied, ignored_writes) =
            update(ignored, BacklightChange::HandsInDuration(duration(45))).await;
        assert!(matches!(
            not_applied,
            Err(WriteError::BacklightNotApplied {
                change: BacklightChange::HandsInDuration(d)
            }) if d == duration(45)
        ));
        assert_eq!(ignored_writes.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn restore_factory_durations_writes_all_nonzero_oob_timers_in_one_packet()
    -> Result<(), WriteError> {
        // Without reported OOB durations, RestoreFactoryDurations is refused.
        let (no_oob, no_oob_writes) =
            update(Keyboard::v3(), BacklightChange::RestoreFactoryDurations).await;
        assert!(matches!(
            no_oob,
            Err(WriteError::BacklightChangeUnsupported {
                change: BacklightChange::RestoreFactoryDurations
            })
        ));
        assert!(no_oob_writes.is_empty());

        // All three OOB durations non-zero: restored atomically in a single write
        // while preserving the fourth duration (0x0405) from config.
        let keyboard = Keyboard::v3()
            .durations(2, 4, 8, 0x0405)
            .oob_durations(6, 12, 60, 0x0999);
        let (state, writes) = update(keyboard, BacklightChange::RestoreFactoryDurations).await;
        let state = state?;
        assert_eq!(writes.len(), 1);
        assert_eq!(
            writes,
            vec![vec![
                1, AUTOMATIC, 0xff, 4, 0x06, 0, 0x0c, 0, 0x3c, 0, 0x05, 0x04
            ]]
        );
        assert_eq!(state.duration, Some(duration(30)));
        assert_eq!(state.hands_in_duration, Some(duration(60)));
        assert_eq!(state.powered_duration, Some(duration(300)));
        assert_eq!(state.oob_duration, Some(duration(30)));
        assert_eq!(state.oob_hands_in_duration, Some(duration(60)));
        assert_eq!(state.oob_powered_duration, Some(duration(300)));
        assert!(state.has_factory_durations());
        assert!(state.is_at_factory_durations());

        // Zero OOB slots leave their current configured timer untouched.
        let partial_oob = Keyboard::v3()
            .durations(2, 9, 8, 0x0405)
            .oob_durations(6, 0, 60, 0);
        let (partial_state, partial_writes) =
            update(partial_oob, BacklightChange::RestoreFactoryDurations).await;
        let partial_state = partial_state?;
        assert_eq!(
            partial_writes,
            vec![vec![
                1, AUTOMATIC, 0xff, 4, 0x06, 0, 0x09, 0, 0x3c, 0, 0x05, 0x04
            ]]
        );
        assert_eq!(partial_state.duration, Some(duration(30)));
        assert_eq!(partial_state.hands_in_duration, Some(duration(45)));
        assert_eq!(partial_state.powered_duration, Some(duration(300)));
        assert!(partial_state.is_at_factory_durations());

        let ignored = Keyboard {
            fault: Some(KeyboardFault::IgnoresDurations),
            ..keyboard
        };
        let (not_applied, ignored_writes) =
            update(ignored, BacklightChange::RestoreFactoryDurations).await;
        assert!(matches!(
            not_applied,
            Err(WriteError::BacklightNotApplied {
                change: BacklightChange::RestoreFactoryDurations
            })
        ));
        assert_eq!(ignored_writes.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_change_the_keyboard_does_not_offer_writes_nothing() {
        let before_v3 = Keyboard {
            version: 2,
            ..Keyboard::v3()
        };
        let no_saving = Keyboard::v3().capabilities(
            BacklightOptions::AUTO_MODE_SUPPORTED | BacklightOptions::PERM_MANUAL_SUPPORTED,
        );
        let no_sensor = Keyboard::v3().capabilities(BacklightOptions::PERM_MANUAL_SUPPORTED);
        for (keyboard, change) in [
            (before_v3, BacklightChange::Level(2)),
            (before_v3, BacklightChange::Duration(duration(15))),
            (Keyboard::v3(), BacklightChange::Level(NB_LEVELS)),
            (no_saving, BacklightChange::PowerSave(true)),
            (no_saving, BacklightChange::PowerSave(true)),
            (no_sensor, BacklightChange::Automatic(true)),
        ] {
            let (state, writes) = update(keyboard, change).await;
            assert!(
                matches!(state, Err(WriteError::BacklightChangeUnsupported { change: c }) if c == change),
                "{change}: {state:?}"
            );
            assert!(writes.is_empty(), "{change}");
        }
    }

    #[tokio::test]
    async fn a_held_level_the_keyboard_did_not_keep_is_reported() {
        let keyboard = Keyboard {
            fault: Some(KeyboardFault::IgnoresLevel),
            ..Keyboard::v3().level(6)
        };
        for change in [BacklightChange::Level(2), BacklightChange::Automatic(false)] {
            let (state, writes) = update(keyboard, change).await;
            assert!(
                matches!(state, Err(WriteError::BacklightNotApplied { change: c }) if c == change),
                "{change}: {state:?}"
            );
            assert_eq!(writes.len(), 1, "{change}");
        }
    }

    #[test]
    fn a_level_needs_a_held_level_version_3_and_a_choice() {
        let manual = BacklightOptions::PERM_MANUAL_SUPPORTED;
        let none = BacklightEffects::empty();
        assert!(controls_from(manual, 3, 2, none).contains(BacklightControls::LEVEL));
        assert!(!controls_from(manual, 2, 8, none).contains(BacklightControls::LEVEL));
        assert!(!controls_from(manual, 3, 1, none).contains(BacklightControls::LEVEL));
        assert!(
            !controls_from(BacklightOptions::AUTO_MODE_SUPPORTED, 3, 8, none)
                .contains(BacklightControls::LEVEL)
        );
        let two_effects = BacklightEffects::STATIC | BacklightEffects::BREATHING;
        let all = controls_from(
            BacklightOptions::AUTO_MODE_SUPPORTED
                | BacklightOptions::PERM_MANUAL_SUPPORTED
                | BacklightOptions::PWR_SAVE_SUPPORTED,
            3,
            8,
            two_effects,
        );
        assert_eq!(
            all,
            BacklightControls::AUTOMATIC
                | BacklightControls::LEVEL
                | BacklightControls::POWER_SAVE
                | BacklightControls::DURATION
                | BacklightControls::HANDS_IN_DURATION
                | BacklightControls::POWERED_DURATION
                | BacklightControls::EFFECT
        );
        assert!(
            controls_from(BacklightOptions::empty(), 3, 1, none)
                .contains(BacklightControls::DURATION)
        );
        assert!(
            controls_from(BacklightOptions::empty(), 3, 1, none)
                .contains(BacklightControls::HANDS_IN_DURATION)
        );
        assert!(
            controls_from(BacklightOptions::empty(), 3, 1, none)
                .contains(BacklightControls::POWERED_DURATION)
        );
        // A single advertised effect does not unlock the effect selector.
        assert!(
            !controls_from(BacklightOptions::empty(), 3, 1, BacklightEffects::STATIC)
                .contains(BacklightControls::EFFECT)
        );
        // The automatic switch needs both the sensor and a held level.
        assert!(
            !controls_from(BacklightOptions::AUTO_MODE_SUPPORTED, 3, 8, none)
                .contains(BacklightControls::AUTOMATIC)
        );
        assert!(!controls_from(manual, 3, 8, none).contains(BacklightControls::AUTOMATIC));
        // A version-3 keyboard offers all three timers even with no other options.
        // Before that version it offers nothing.
        assert_eq!(
            controls_from(BacklightOptions::empty(), 3, 8, none),
            BacklightControls::DURATION
                | BacklightControls::HANDS_IN_DURATION
                | BacklightControls::POWERED_DURATION
        );
        assert_eq!(
            controls_from(BacklightOptions::empty(), 2, 8, none),
            BacklightControls::empty()
        );
    }

    #[tokio::test]
    async fn powered_duration_and_effect_changes_roundtrip() -> Result<(), WriteError> {
        let keyboard = Keyboard::v3().effects(
            BacklightEffectList::STATIC
                | BacklightEffectList::BREATHING
                | BacklightEffectList::WAVES,
        );
        let (state, writes) =
            update(keyboard, BacklightChange::PoweredDuration(duration(60))).await;
        let state = state?;
        assert_eq!(state.powered_duration, Some(duration(60)));
        assert!(state.controls.contains(BacklightControls::POWERED_DURATION));
        assert!(state.controls.contains(BacklightControls::EFFECT));
        assert_eq!(
            state.supported_effects,
            BacklightEffects::STATIC | BacklightEffects::BREATHING | BacklightEffects::WAVES
        );
        assert_eq!(
            writes,
            vec![vec![
                1, AUTOMATIC, 0xff, 4, 0x01, 0, 0x02, 0, 0x0c, 0, 0x05, 0x04
            ]]
        );

        let (state, writes) =
            update(keyboard, BacklightChange::Effect(BacklightEffect::Waves)).await;
        let state = state?;
        assert_eq!(state.effect, BacklightEffect::Waves);
        assert_eq!(
            writes,
            vec![vec![
                1,
                AUTOMATIC,
                u8::from(FirmwareEffect::Waves),
                4,
                0x01,
                0,
                0x02,
                0,
                0x03,
                0,
                0x05,
                0x04
            ]]
        );

        let unsupported = update(keyboard, BacklightChange::Effect(BacklightEffect::Random)).await;
        assert!(matches!(
            unsupported.0,
            Err(WriteError::BacklightChangeUnsupported {
                change: BacklightChange::Effect(BacklightEffect::Random)
            })
        ));
        assert!(unsupported.1.is_empty());

        let ignored = Keyboard {
            fault: Some(KeyboardFault::IgnoresEffect),
            ..keyboard
        };
        let rejected = update(ignored, BacklightChange::Effect(BacklightEffect::Breathing)).await;
        assert!(matches!(
            rejected.0,
            Err(WriteError::BacklightNotApplied {
                change: BacklightChange::Effect(BacklightEffect::Breathing)
            })
        ));
        assert_eq!(rejected.1.len(), 1);
        Ok(())
    }

    #[test]
    fn firmware_modes_round_trip_through_openlogi_modes() {
        assert_eq!(
            mode_from_firmware(FirmwareMode::Automatic),
            BacklightMode::Automatic
        );
        assert_eq!(
            mode_from_firmware(FirmwareMode::PermanentManual),
            BacklightMode::PermanentManual
        );
        assert_eq!(mode_from_firmware(FirmwareMode::None), BacklightMode::None);
    }

    #[test]
    fn temporary_manual_is_downgraded_because_software_cannot_write_it() {
        assert_eq!(
            mode_from_firmware(FirmwareMode::TemporaryManual),
            BacklightMode::TemporaryManual
        );
        assert_eq!(
            mode_to_firmware(BacklightMode::TemporaryManual),
            FirmwareMode::Automatic
        );
    }

    #[test]
    fn writable_modes_survive_the_read_write_round_trip() {
        for mode in [FirmwareMode::None, FirmwareMode::PermanentManual] {
            assert_eq!(mode_to_firmware(mode_from_firmware(mode)), mode);
        }
    }

    #[test]
    fn software_disable_status_is_mapped() {
        assert_eq!(
            status_from_firmware(FirmwareStatus::DisabledBySoftware),
            BacklightStatus::DisabledBySoftware
        );
        assert_eq!(
            status_from_firmware(FirmwareStatus::AlsSaturated),
            BacklightStatus::AlsSaturated
        );
    }

    fn effect_preview_writes(handle: &crate::replay::ReplayChannelHandle) -> Vec<u8> {
        handle
            .written_reports()
            .into_iter()
            .filter(|report| {
                report.len() >= 7 && report[2] == BACKLIGHT_INDEX && report[3] >> 4 == 0x03
            })
            .map(|report| report[4])
            .collect()
    }

    #[tokio::test]
    async fn level_and_effect_changes_emit_live_ram_preview_and_report_held_manual_level()
    -> Result<(), WriteError> {
        let mut keyboard = Keyboard::v3().effects(
            BacklightEffectList::STATIC
                | BacklightEffectList::NONE
                | BacklightEffectList::BREATHING
                | BacklightEffectList::WAVES,
        );
        keyboard.effect = FirmwareEffect::None;

        // Choosing brightness > 0 while Effect is None restores Static and wakes live.
        let (raw, handle) = stateful_backlight(keyboard);
        let channel = scripted_channel(raw).await;
        let state = update_backlight_on_channel(&channel, 0xff, BacklightChange::Level(6)).await?;
        assert_eq!(state.mode, BacklightMode::PermanentManual);
        assert_eq!(state.current_level, 6);
        assert_eq!(state.effect, BacklightEffect::Static);
        assert_eq!(
            effect_preview_writes(&handle),
            vec![u8::from(FirmwareEffect::Static)]
        );

        // Choosing an effect triggers function 0x03 live preview immediately.
        let (raw, handle) = stateful_backlight(Keyboard::v3().effects(
            BacklightEffectList::STATIC
                | BacklightEffectList::BREATHING
                | BacklightEffectList::WAVES,
        ));
        let channel = scripted_channel(raw).await;
        let state = update_backlight_on_channel(
            &channel,
            0xff,
            BacklightChange::Effect(BacklightEffect::Waves),
        )
        .await?;
        assert_eq!(state.effect, BacklightEffect::Waves);
        assert_eq!(
            effect_preview_writes(&handle),
            vec![u8::from(FirmwareEffect::Waves)]
        );

        // Choosing level 0 (off) holds manual level 0 and refreshes the live controller.
        let state0 = update_backlight_on_channel(&channel, 0xff, BacklightChange::Level(0)).await?;
        assert_eq!(state0.mode, BacklightMode::PermanentManual);
        assert_eq!(state0.current_level, 0);
        assert_eq!(state0.effect, BacklightEffect::Waves);
        assert_eq!(
            effect_preview_writes(&handle),
            vec![
                u8::from(FirmwareEffect::Waves),
                u8::from(FirmwareEffect::Waves),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn wow_greeting_wave_is_sensor_gated_and_flips_only_its_own_option()
    -> Result<(), WriteError> {
        // Without WOW_SUPPORTED in capability bits, BacklightChange::Wow is refused.
        let without_wow = update(Keyboard::v3(), BacklightChange::Wow(true)).await;
        assert!(matches!(
            without_wow.0,
            Err(WriteError::BacklightChangeUnsupported {
                change: BacklightChange::Wow(true)
            })
        ));
        assert!(without_wow.1.is_empty());

        let wow_bit = BacklightOptions::WOW.bits().to_le_bytes()[0];
        let saving_bit = BacklightOptions::PWR_SAVE.bits().to_le_bytes()[0];
        let keyboard = Keyboard::v3()
            .capabilities(
                BacklightOptions::AUTO_MODE_SUPPORTED
                    | BacklightOptions::PERM_MANUAL_SUPPORTED
                    | BacklightOptions::PWR_SAVE_SUPPORTED
                    | BacklightOptions::WOW_SUPPORTED,
            )
            .options_low(BacklightOptions::PWR_SAVE);

        let (state, writes) = update(keyboard, BacklightChange::Wow(true)).await;
        let state = state?;
        assert!(state.controls.contains(BacklightControls::WOW));
        assert!(state.wow);
        assert!(state.power_save);
        assert_eq!(
            writes,
            vec![written(1, AUTOMATIC | saving_bit | wow_bit, 4)]
        );

        let (state_off, writes_off) = update(
            keyboard.options_low(BacklightOptions::PWR_SAVE | BacklightOptions::WOW),
            BacklightChange::Wow(false),
        )
        .await;
        let state_off = state_off?;
        assert!(!state_off.wow);
        assert!(state_off.power_save);
        assert_eq!(writes_off, vec![written(1, AUTOMATIC | saving_bit, 4)]);
        Ok(())
    }

    #[tokio::test]
    async fn falls_back_to_1983_backlight3_for_mode_level_and_duration() -> Result<(), WriteError> {
        const BL3_INDEX: u8 = 0x09;
        let wire = Arc::new(Mutex::new([
            0x81_u8, 0x04, 0x3b, 0x01, 0x05, 0x00, 0x3c, 0x00, 0x78, 0x01, 0x2c, 0xaa, 0, 0, 0, 0,
        ]));
        let wire_c = Arc::clone(&wire);
        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || !matches!(req[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 16];
            let long = match (req[2], req[3] >> 4) {
                (0x00, 0x01) => {
                    payload[0] = 4;
                    false
                }
                (0x00, 0x00) => {
                    if u16::from_be_bytes([req[4], req[5]]) == Backlight3Feature::ID {
                        payload[0] = BL3_INDEX;
                    }
                    false
                }
                (BL3_INDEX, 0x00) => {
                    payload = *wire_c.lock().expect("bl3");
                    true
                }
                (BL3_INDEX, 0x01) => {
                    wire_c.lock().expect("bl3").copy_from_slice(&req[4..20]);
                    true
                }
                (BL3_INDEX, 0x02) => {
                    let cur = *wire_c.lock().expect("bl3");
                    payload[..3].copy_from_slice(&[8, cur[4], 5]);
                    false
                }
                _ => return None,
            };
            let mut resp = vec![0u8; if long { 20 } else { 7 }];
            resp[0] = if long { 0x11 } else { 0x10 };
            resp[1..4].copy_from_slice(&req[1..4]);
            let len = resp.len() - 4;
            resp[4..].copy_from_slice(&payload[..len]);
            Some(resp)
        });
        let channel = scripted_channel(raw).await;

        let initial = get_backlight_on_channel(&channel, 0xff).await?;
        assert!(initial.enabled);
        assert_eq!(initial.mode, BacklightMode::Automatic);
        assert_eq!(initial.duration, Some(duration(60)));

        let leveled =
            update_backlight_on_channel(&channel, 0xff, BacklightChange::Level(3)).await?;
        assert_eq!(leveled.mode, BacklightMode::PermanentManual);
        assert_eq!(leveled.current_level, 3);

        let timed = update_backlight_on_channel(
            &channel,
            0xff,
            BacklightChange::Duration(duration(120)),
        )
        .await?;
        assert_eq!(timed.duration, Some(duration(120)));
        assert_eq!(wire.lock().expect("bl3")[11], 0xaa);

        assert!(matches!(
            update_backlight_on_channel(&channel, 0xff, BacklightChange::Wow(true)).await,
            Err(WriteError::FeatureUnsupported {
                feature_hex: 0x1983
            })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn falls_back_to_1981_backlight1_and_hidpp10_register_17() -> Result<(), WriteError> {
        use crate::channel::scripted::register_error;

        const BL1_INDEX: u8 = 0x07;
        let bl1 = Arc::new(Mutex::new([0x81_u8, 0x42, 0x1e]));
        let bl1_c = Arc::clone(&bl1);
        let (raw1, _handle1) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || req[0] != 0x10 {
                return None;
            }
            let mut payload = [0u8; 3];
            match (req[2], req[3] >> 4) {
                (0x00, 0x01) => payload[0] = 4,
                (0x00, 0x00) => {
                    if u16::from_be_bytes([req[4], req[5]]) == Backlight1Feature::ID {
                        payload[0] = BL1_INDEX;
                    }
                }
                (BL1_INDEX, 0x00) => payload = *bl1_c.lock().expect("bl1"),
                (BL1_INDEX, 0x01) => {
                    bl1_c.lock().expect("bl1").copy_from_slice(&req[4..7]);
                    payload.copy_from_slice(&req[4..7]);
                }
                _ => return None,
            }
            Some(vec![
                0x10, req[1], req[2], req[3], payload[0], payload[1], payload[2],
            ])
        });
        let chan1 = scripted_channel(raw1).await;
        let s1 = get_backlight_on_channel(&chan1, 0x01).await?;
        assert!(s1.enabled);
        assert_eq!(s1.current_level, 2);
        assert_eq!(s1.duration, Some(duration(30)));

        let s1_off =
            update_backlight_on_channel(&chan1, 0x01, BacklightChange::Enabled(false)).await?;
        assert!(!s1_off.enabled);
        let s1_dur = update_backlight_on_channel(
            &chan1,
            0x01,
            BacklightChange::Duration(duration(45)),
        )
        .await?;
        assert_eq!(s1_dur.duration, Some(duration(45)));

        let reg17 = Arc::new(Mutex::new([0x07_u8, 0x42, 0x1e]));
        let reg17_c = Arc::clone(&reg17);
        let (raw10, _handle10) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || req[0] != 0x10 {
                return None;
            }
            match (req[2], req[3]) {
                (0x00, _) => Some(register_error(req, 0x01)),
                (0x81, 0x17) => {
                    let cur = *reg17_c.lock().expect("reg17");
                    Some(vec![0x10, req[1], 0x81, 0x17, cur[0], cur[1], cur[2]])
                }
                (0x80, 0x17) => {
                    reg17_c.lock().expect("reg17").copy_from_slice(&req[4..7]);
                    Some(vec![0x10, req[1], 0x80, 0x17, 0, 0, 0])
                }
                _ => None,
            }
        });
        let chan10 = scripted_channel(raw10).await;
        let k800 = get_backlight_on_channel(&chan10, 0x02).await?;
        assert!(k800.enabled);
        assert_eq!(k800.current_level, 2);
        assert_eq!(k800.nb_levels, 5);

        let k800_lvl =
            update_backlight_on_channel(&chan10, 0x02, BacklightChange::Level(4)).await?;
        assert_eq!(k800_lvl.current_level, 4);
        assert_eq!(*reg17.lock().expect("reg17"), [0x07, 0x44, 0x1e]);
        Ok(())
    }
}
