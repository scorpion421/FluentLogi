use std::sync::Arc;

use hidpp::{
    device::{Device, DeviceError},
    feature::{
        CreatableFeature,
        adjustable_dpi::AdjustableDpiFeature,
        extended_dpi::{DpiDirection, DpiRange, ExtendedDpiFeature, SetDpiParameters},
        mouse_pointer::MousePointerFeature,
        root::FeatureInformation,
    },
    protocol::v20::{ErrorType, Hidpp20Error},
    register::dpi::{read_raw_dpi, write_raw_dpi},
};
use openlogi_device_registry::legacy_options::{
    self, Hidpp10DpiTable, M570_DPI_TABLE, M705_DPI_TABLE, PERFORMANCE_MX_DPI_TABLE,
};
use tracing::debug;

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;

use super::{HidppOperation, WriteError, classify_hidpp_error, classify_hidpp10_error, with_route};

// DpiCapabilities and DpiInfo are pure IPC wire data with no HID++ I/O, so
// they live in `openlogi_core::hid::dpi`; the DPI writes name them through
// here.
pub use openlogi_core::hid::dpi::{Dpi, DpiCapabilities, DpiInfo};

/// Sensor 0 is the only sensor OpenLogi drives: the UI exposes one DPI value
/// per device, and every Logitech pointing device reports its pointer sensor
/// first.
const SENSOR: u8 = 0;

/// Whichever DPI feature a device actually exposes.
///
/// `0x2201 AdjustableDpi` is the original; `0x2202 ExtendedAdjustableDpi` is
/// its successor, and some mice expose only the latter (`openlogi diag
/// features` shows which). `Capabilities::from_feature_ids` turns the DPI panel
/// on for *either* ID, so both have to be drivable from here - otherwise a
/// `0x2202`-only mouse gets a panel that cannot read or write anything.
enum DpiFeature {
    /// `0x2201` - one DPI per sensor, described as a flat list of values.
    Adjustable {
        feature: Arc<AdjustableDpiFeature>,
        /// The feature version the device's feature table reports for
        /// `0x2201`.
        version: u8,
    },

    /// `0x2202` - independent X/Y DPI plus lift-off distance, described as a
    /// mix of fixed values and stepped ranges.
    Extended(Arc<ExtendedDpiFeature>),

    /// `0x2200 MousePointer` - fixed nominal sensor resolution (read-only).
    Fixed(Arc<MousePointerFeature>),
}

impl DpiFeature {
    /// Opens whichever DPI feature `device` exposes, preferring `0x2201`.
    ///
    /// The preference is deliberate and not protocol-driven: `0x2201` is the
    /// path every device that works today already takes, so trying it first
    /// keeps `0x2202` support purely additive. A device exposing both behaves
    /// exactly as it did before.
    async fn open(device: &mut Device) -> Result<Self, WriteError> {
        if let Some(info) = feature_info(device, AdjustableDpiFeature::ID).await? {
            return Ok(Self::Adjustable {
                feature: device.add_feature(info.index),
                version: info.version,
            });
        }
        if let Some(info) = feature_info(device, ExtendedDpiFeature::ID).await? {
            return Ok(Self::Extended(device.add_feature(info.index)));
        }
        if let Some(info) = feature_info(device, MousePointerFeature::ID).await? {
            return Ok(Self::Fixed(device.add_feature(info.index)));
        }
        // Neither ID is present. Name the canonical one in the error: a caller
        // reading "0x2201 unsupported" is being told this device has no DPI
        // feature at all, which is what happened.
        Err(WriteError::FeatureUnsupported {
            feature_hex: AdjustableDpiFeature::ID,
        })
    }

    /// The HID++ feature ID being driven, for error reporting.
    const fn id(&self) -> u16 {
        match self {
            Self::Adjustable { .. } => AdjustableDpiFeature::ID,
            Self::Extended(_) => ExtendedDpiFeature::ID,
            Self::Fixed(_) => MousePointerFeature::ID,
        }
    }

    /// The number of motion sensors the device reports.
    async fn sensor_count(&self) -> Result<u8, Hidpp20Error> {
        match self {
            Self::Adjustable { feature, .. } => feature.get_sensor_count().await,
            Self::Extended(feature) => feature.get_sensor_count().await,
            Self::Fixed(_) => Ok(1),
        }
    }

    /// The DPI currently configured on [`SENSOR`].
    async fn current_dpi(&self) -> Result<Dpi, Hidpp20Error> {
        match self {
            Self::Adjustable { feature, .. } => feature.get_sensor_dpi(SENSOR).await.map(Dpi::from),
            Self::Extended(feature) => Ok(feature
                .get_sensor_dpi_parameters(SENSOR)
                .await?
                .dpi_x
                .into()),
            Self::Fixed(feature) => {
                let res = feature.get_mouse_pointer_info().await?.sensor_resolution;
                if res == 0 {
                    return Err(Hidpp20Error::UnsupportedResponse);
                }
                Ok(Dpi::from(res))
            }
        }
    }

    /// [`SENSOR`]'s default DPI, or `None` when the device reports none.
    async fn default_dpi(&self) -> Result<Option<Dpi>, Hidpp20Error> {
        let default = match self {
            Self::Adjustable { feature, version } => {
                feature.get_sensor_default_dpi(*version, SENSOR).await?
            }
            Self::Extended(feature) => {
                let dpi = feature
                    .get_sensor_dpi_parameters(SENSOR)
                    .await?
                    .default_dpi_x;
                (dpi != 0).then_some(dpi)
            }
            Self::Fixed(_) => Some(self.current_dpi().await?.into_inner()),
        };
        Ok(default.map(Dpi::from))
    }

    /// Every DPI value [`SENSOR`] accepts, as a flat list.
    async fn supported_dpi(&self) -> Result<Vec<u16>, Hidpp20Error> {
        match self {
            Self::Adjustable { feature, .. } => feature.get_sensor_dpi_list(SENSOR).await,
            Self::Extended(feature) => {
                // `getSensorDpiList` (function 3) only answers on sensors that
                // support profiles; the range description is the one every
                // 0x2202 sensor reports. X is the axis the UI drives.
                let ranges = feature
                    .get_sensor_dpi_ranges(SENSOR, DpiDirection::X)
                    .await?;
                Ok(expand_dpi_ranges(&ranges))
            }
            Self::Fixed(_) => Ok(vec![self.current_dpi().await?.into_inner()]),
        }
    }

    /// Sets [`SENSOR`]'s DPI.
    async fn set_dpi(&self, dpi: Dpi) -> Result<(), Hidpp20Error> {
        let dpi = dpi.into();
        match self {
            Self::Adjustable { feature, .. } => feature.set_sensor_dpi(SENSOR, dpi).await,
            Self::Extended(feature) => {
                // `setSensorDpiParameters` writes DPI X, DPI Y and lift-off
                // distance in one packet with no "leave unchanged" encoding.
                // Which of Y and LOD the packet may carry is the sensor's
                // capability bits, not a guess from the values a parameters
                // read returns. The current LOD is put back so the write does
                // not retune the lift-off height, and an independent Y axis is
                // kept locked to X - the UI exposes a single DPI.
                let capabilities = feature.get_sensor_capabilities(SENSOR).await?.capabilities;
                let current = feature.get_sensor_dpi_parameters(SENSOR).await?;
                feature
                    .set_sensor_dpi_parameters(
                        SENSOR,
                        SetDpiParameters::for_sensor(capabilities, dpi, dpi, current.lod),
                    )
                    .await
            }
            Self::Fixed(_) => Err(Hidpp20Error::Feature(ErrorType::Unsupported)),
        }
    }
}

/// Resolves `feature_hex` to its feature-table entry (runtime index and
/// feature version), or `None` when the device does not expose it.
///
/// Unlike [`open_feature`](super::open_feature) an absent feature is not an
/// error here - [`DpiFeature::open`] uses absence to fall through to the next
/// candidate, and only a transport failure should abort the probe.
async fn feature_info(
    device: &mut Device,
    feature_hex: u16,
) -> Result<Option<FeatureInformation>, WriteError> {
    device
        .root()
        .get_feature(feature_hex)
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ResolveFeature, feature_hex))
}

/// Flattens `0x2202`'s fixed-value / stepped-range description into the flat
/// list [`DpiCapabilities`] is built from.
///
/// A stepped range's endpoints are inclusive and the high endpoint is always
/// selectable even when it is not an exact multiple of `step` from the low one.
/// Adjacent ranges may share an endpoint; `DpiCapabilities::new` deduplicates.
pub(super) fn expand_dpi_ranges(ranges: &[DpiRange]) -> Vec<u16> {
    let mut values = Vec::new();
    for range in ranges {
        match *range {
            DpiRange::Fixed(value) => values.push(value),
            DpiRange::Stepped { from, to, step } => {
                // `step` is never 0 and `to >= from` - the decoder rejects both
                // as a malformed response - so this terminates.
                let mut value = u32::from(from);
                while value < u32::from(to) {
                    if let Ok(value) = u16::try_from(value) {
                        values.push(value);
                    }
                    value += u32::from(step);
                }
                values.push(to);
            }
        }
    }
    values
}

/// Read the device's current DPI on sensor 0 - companion to [`set_dpi`].
/// Used by `openlogi diag dpi` and any future Settings → Diagnostics
/// surface that wants to display the current value without writing.
pub async fn get_dpi(backend: &dyn HidBackend, route: &DeviceRoute) -> Result<Dpi, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_dpi_on_channel(&channel, index).await
    })
    .await
}

async fn get_dpi_on_channel(
    channel: &Arc<hidpp::channel::HidppChannel>,
    index: u8,
) -> Result<Dpi, WriteError> {
    let mut device = match Device::new(Arc::clone(channel), index).await {
        Ok(device) => device,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            return read_hidpp10_dpi_best_effort(channel, index)
                .await
                .map(|info| info.current);
        }
        Err(_) => return Err(WriteError::DeviceUnreachable { index }),
    };
    let feature = DpiFeature::open(&mut device).await?;
    feature
        .current_dpi()
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ReadDpi, feature.id()))
}

/// Classify a HID++ error from the DPI reads of `feature_hex`. The reads send
/// fixed arguments (sensor 0), so a device that announces the feature but
/// rejects a read (`Unsupported`, `InvalidFunctionId` or `InvalidArgument`) or
/// returns a structurally invalid DPI description (`UnsupportedResponse`) will
/// keep doing so. These map to the permanent [`WriteError::FeatureUnsupported`].
/// The G602 (wpid `402c`) rejects `getSensorDpiList` with `InvalidArgument`.
/// Channel, timeout, `Busy` and other errors are forwarded through
/// [`classify_hidpp_error`] as transient so callers may retry.
fn classify_dpi_error(feature_hex: u16, error: Hidpp20Error) -> WriteError {
    match error {
        Hidpp20Error::Feature(
            ErrorType::Unsupported | ErrorType::InvalidFunctionId | ErrorType::InvalidArgument,
        )
        | Hidpp20Error::UnsupportedResponse => WriteError::FeatureUnsupported { feature_hex },
        other => classify_hidpp_error(other, HidppOperation::ReadDpiCapabilities, feature_hex),
    }
}

/// Read the current DPI and the supported DPI values for sensor 0 in one
/// route/channel session.
pub async fn get_dpi_info(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<DpiInfo, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_dpi_info_on_channel(&channel, index).await
    })
    .await
}

pub(super) async fn get_dpi_info_on_channel(
    channel: &Arc<hidpp::channel::HidppChannel>,
    index: u8,
) -> Result<DpiInfo, WriteError> {
    let mut device = match Device::new(Arc::clone(channel), index).await {
        Ok(device) => device,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            return read_hidpp10_dpi_best_effort(channel, index).await;
        }
        Err(_) => return Err(WriteError::DeviceUnreachable { index }),
    };
    let feature = DpiFeature::open(&mut device).await?;
    let feature_hex = feature.id();
    let sensor_count = feature
        .sensor_count()
        .await
        .map_err(|e| classify_dpi_error(feature_hex, e))?;
    if sensor_count == 0 {
        // The device claims a DPI feature but exposes no sensor - it cannot
        // report DPI, and that will not change on retry.
        return Err(WriteError::FeatureUnsupported { feature_hex });
    }
    let current = feature
        .current_dpi()
        .await
        .map_err(|e| classify_dpi_error(feature_hex, e))?;
    let values = feature
        .supported_dpi()
        .await
        .map_err(|e| classify_dpi_error(feature_hex, e))?;
    Ok(DpiInfo {
        current,
        capabilities: DpiCapabilities::new(values)?,
    })
}

/// A DPI to write, resolved against what sensor 0 reports when the write
/// runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpiTarget {
    /// This DPI. The write fails when the sensor does not list it.
    Value(Dpi),
    /// The lowest DPI the sensor lists.
    Lowest,
    /// The sensor's default DPI, or the listed DPI nearest to it. Nothing is
    /// written when the sensor reports no default.
    Default,
}

/// Set sensor 0's DPI for the device addressed by `route`.
pub async fn set_dpi(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    dpi: Dpi,
) -> Result<(), WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        set_dpi_on_channel(&channel, index, dpi).await
    })
    .await
}

/// The DPI write itself, on an already-open channel at HID++ `index`. Shared by
/// [`set_dpi`] (which opens a fresh channel) and [`set_dpi_on`]
/// (which reuses one).
///
/// Fails with [`WriteError::DpiUnsupported`], without writing, when `dpi` is
/// not in the device-reported supported list, and with
/// [`WriteError::DpiNotApplied`] when the device still reads back a different
/// value after one re-write.
pub(super) async fn set_dpi_on_channel(
    channel: &Arc<hidpp::channel::HidppChannel>,
    index: u8,
    dpi: Dpi,
) -> Result<(), WriteError> {
    set_dpi_target_on_channel(channel, index, DpiTarget::Value(dpi))
        .await
        .map(|_| ())
}

/// The DPI write behind [`set_dpi_on_channel`] and [`set_dpi_target_on`]:
/// resolve `target` against the sensor, write it and return the DPI written,
/// or `None` when [`DpiTarget::Default`] finds no default.
async fn set_dpi_target_on_channel(
    channel: &Arc<hidpp::channel::HidppChannel>,
    index: u8,
    target: DpiTarget,
) -> Result<Option<Dpi>, WriteError> {
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let feature = DpiFeature::open(&mut device).await?;
    if matches!(feature, DpiFeature::Fixed(_)) {
        return Err(WriteError::FeatureUnsupported {
            feature_hex: AdjustableDpiFeature::ID,
        });
    }
    let feature_hex = feature.id();
    let write_error = |e| classify_hidpp_error(e, HidppOperation::WriteDpi, feature_hex);
    // Only a value the device itself reports is ever written. Every caller
    // reaches this with a value from somewhere else - a config file, another
    // device's settings, an IPC client - and firmware handed an unsupported
    // DPI may clamp it, ignore it or reject it, none of which the caller asked
    // for.
    let supported = DpiCapabilities::new(feature.supported_dpi().await.map_err(write_error)?)?;
    let dpi = match target {
        DpiTarget::Value(dpi) => dpi,
        DpiTarget::Lowest => supported.min(),
        DpiTarget::Default => {
            let Some(default) = feature.default_dpi().await.map_err(write_error)? else {
                debug!(index, "sensor reports no default DPI - nothing written");
                return Ok(None);
            };
            supported.nearest(default)
        }
    };
    if !supported.contains(dpi) {
        return Err(WriteError::DpiUnsupported { requested: dpi });
    }
    feature.set_dpi(dpi).await.map_err(write_error)?;
    // Read back to confirm the firmware accepted the value. A mismatch is a
    // silent failure mode that's otherwise invisible - a device in a low-power
    // state can ACK the write yet keep the old value. A single re-write
    // disambiguates: firmware still drowsy from a link re-establishment
    // usually takes the second write, and a device that keeps a different
    // value after that has not applied the request, which the caller is told.
    // A failed read-back leaves the acknowledged write standing.
    let Ok(actual) = feature.current_dpi().await else {
        debug!(index, %dpi, "wrote DPI (read-back skipped)");
        return Ok(Some(dpi));
    };
    if actual == dpi {
        debug!(index, %dpi, "wrote DPI (verified)");
        return Ok(Some(dpi));
    }
    feature.set_dpi(dpi).await.map_err(write_error)?;
    match feature.current_dpi().await {
        Ok(retried) if retried == dpi => {
            tracing::info!(
                index,
                %dpi,
                first_readback = %actual,
                "DPI write landed on retry - first write was ACKed but dropped \
                 (device likely mid link re-establishment)"
            );
            Ok(Some(dpi))
        }
        Ok(retried) => Err(WriteError::DpiNotApplied {
            requested: dpi,
            actual: retried,
        }),
        Err(_) => {
            debug!(index, %dpi, "re-wrote DPI (read-back skipped)");
            Ok(Some(dpi))
        }
    }
}

/// Write DPI on an already-open [`SharedChannel`] - the fast path that skips
/// enumeration and channel setup.
pub async fn set_dpi_on(shared: &SharedChannel, dpi: Dpi) -> Result<(), WriteError> {
    set_dpi_on_channel(shared.channel(), shared.device_index(), dpi).await
}

/// Write `target` to sensor 0 on an already-open [`SharedChannel`] and return
/// the DPI written, or `None` when [`DpiTarget::Default`] finds no default.
/// Resolving and writing in one call keeps both on one transport turn.
pub async fn set_dpi_target_on(
    shared: &SharedChannel,
    target: DpiTarget,
) -> Result<Option<Dpi>, WriteError> {
    set_dpi_target_on_channel(shared.channel(), shared.device_index(), target).await
}

/// Read current DPI and supported values on an already-open [`SharedChannel`].
pub async fn get_dpi_info_on(shared: &SharedChannel) -> Result<DpiInfo, WriteError> {
    get_dpi_info_on_channel(shared.channel(), shared.device_index()).await
}

fn hidpp10_dpi_table_for_wpid(wpid: u16) -> Result<Hidpp10DpiTable, WriteError> {
    legacy_options::find_by_wpid(wpid)
        .and_then(|desc| desc.hidpp10_profile)
        .and_then(|profile| profile.dpi_table)
        .ok_or(WriteError::FeatureUnsupported {
            feature_hex: AdjustableDpiFeature::ID,
        })
}

fn dpi_info_from_hidpp10_table(current: u16, table: Hidpp10DpiTable) -> Result<DpiInfo, WriteError> {
    let values = table.entries.iter().map(|&(_, dpi)| dpi).collect();
    Ok(DpiInfo {
        current: Dpi::from(current),
        capabilities: DpiCapabilities::new(values)?,
    })
}

async fn read_hidpp10_dpi_best_effort(
    channel: &Arc<hidpp::channel::HidppChannel>,
    index: u8,
) -> Result<DpiInfo, WriteError> {
    let raw = read_raw_dpi(channel, index).await.map_err(|e| {
        classify_hidpp10_error(e, HidppOperation::ReadDpi, AdjustableDpiFeature::ID, index)
    })?;
    if raw == 0x90 {
        return dpi_info_from_hidpp10_table(1600, M705_DPI_TABLE);
    }
    if let Some(dpi) = PERFORMANCE_MX_DPI_TABLE.dpi_for_raw(raw) {
        return dpi_info_from_hidpp10_table(dpi, PERFORMANCE_MX_DPI_TABLE);
    }
    if (1..=6).contains(&raw) {
        let idx = usize::from(raw.saturating_sub(1)).min(M705_DPI_TABLE.entries.len() - 1);
        return dpi_info_from_hidpp10_table(M705_DPI_TABLE.entries[idx].1, M705_DPI_TABLE);
    }
    if raw >= 100 {
        let current = u16::from(raw);
        let mut values: Vec<u16> = M570_DPI_TABLE.entries.iter().map(|&(_, d)| d).collect();
        values.push(current);
        return Ok(DpiInfo {
            current: Dpi::from(current),
            capabilities: DpiCapabilities::new(values)?,
        });
    }
    Err(WriteError::UnsupportedResponse {
        operation: HidppOperation::ReadDpi,
        feature_hex: AdjustableDpiFeature::ID,
    })
}

/// Read current DPI and supported presets on an already-open HID++ 1.0
/// [`SharedChannel`] using the `0x63` register lookup table for `wpid`.
pub async fn get_hidpp10_dpi_info_on(
    shared: &SharedChannel,
    wpid: u16,
) -> Result<DpiInfo, WriteError> {
    let table = hidpp10_dpi_table_for_wpid(wpid)?;
    let index = shared.device_index();
    let raw = read_raw_dpi(shared.channel(), index).await.map_err(|e| {
        classify_hidpp10_error(e, HidppOperation::ReadDpi, AdjustableDpiFeature::ID, index)
    })?;
    let current = table.dpi_for_raw(raw).ok_or(WriteError::UnsupportedResponse {
        operation: HidppOperation::ReadDpi,
        feature_hex: AdjustableDpiFeature::ID,
    })?;
    dpi_info_from_hidpp10_table(current, table)
}

/// Write `dpi` on an already-open HID++ 1.0 [`SharedChannel`] using the `0x63`
/// register lookup table for `wpid`.
pub async fn set_hidpp10_dpi_on(
    shared: &SharedChannel,
    wpid: u16,
    dpi: Dpi,
) -> Result<(), WriteError> {
    let table = hidpp10_dpi_table_for_wpid(wpid)?;
    let raw_code = table
        .raw_for_dpi(dpi.into_inner())
        .ok_or(WriteError::DpiUnsupported { requested: dpi })?;
    let index = shared.device_index();
    write_raw_dpi(shared.channel(), index, raw_code)
        .await
        .map_err(|e| {
            classify_hidpp10_error(
                e,
                HidppOperation::WriteDpi,
                AdjustableDpiFeature::ID,
                index,
            )
        })?;
    if let Ok(actual_raw) = read_raw_dpi(shared.channel(), index).await
        && actual_raw != raw_code
    {
        let actual = table
            .dpi_for_raw(actual_raw)
            .map_or_else(|| Dpi::from(u16::from(actual_raw)), Dpi::from);
        return Err(WriteError::DpiNotApplied {
            requested: dpi,
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
