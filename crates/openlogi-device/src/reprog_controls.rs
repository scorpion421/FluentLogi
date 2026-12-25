//! HID++ `ReprogControlsV4` (feature `0x1b04`) - temporary control diversion
//! and raw-XY reporting, the mechanism behind MX-line reprogrammable controls.
//!
//! The full protocol wrapper lives in `openlogi-hidpp`; this module keeps the
//! raw-CID accessor the capture and host-switch sessions drive: `getCount` /
//! `getCtrlIdInfo` (walk the control table and confirm a control can divert or
//! report raw XY), `getCidReporting` (snapshot a control before arming it) and
//! `setCidReporting` (turn diversion on or off, and hand the control back).
//! While a control is diverted, the device emits these unsolicited events,
//! the first two decoded by [`decode_event`] and the third by
//! [`decode_raw_wheel_event`]:
//!
//! - function `0` `divertedButtonsEvent` - up to four currently-pressed CIDs.
//! - function `1` `rawXYEvent` - signed `dx`/`dy` while a raw-XY control is held.
//! - function `4` `divertedRawWheel` - the main wheel's movement while a
//!   control diverted with raw-wheel reporting is held, in place of scrolling.
//!
//! Wire formats cross-checked against Solaar's `hidpp20.py` and
//! `notifications.py`.

use std::sync::Arc;

use futures_lite::{Stream, StreamExt as _};
use hidpp::{
    channel::HidppChannel,
    feature::{CreatableFeature, EmittingFeature as _, reprog_controls as hidpp_reprog},
    protocol::v20::Hidpp20Error,
};

mod event;

pub use event::{
    RawControlEvent, RawWheelEvent, decode_analytics_events, decode_event, decode_raw_wheel_event,
};
pub use hidpp_reprog::{
    AnalyticsKeyEvent, CidFlags, CidInfo, CidReporting, CidReportingChange, CidReportingChangeEcho,
    ControlId, GroupMask, RawWheelResolution, ReprogControlsCapabilities, ReprogControlsEvent,
    TaskId, decode_event as decode_full_event,
};
pub use hidpp_reprog::{control_ids, task_ids};

/// `ReprogControlsV4` HID++ feature ID.
pub const FEATURE_ID: u16 = 0x1b04;

/// `ReprogControlsV3` legacy HID++ feature ID (`0x1b03`).
pub const FEATURE_ID_V3: u16 = 0x1b03;

/// `ReprogControlsV2` legacy HID++ feature ID (`0x1b02`).
pub const FEATURE_ID_V2: u16 = 0x1b02;

/// Ordered `ReprogControls` feature IDs checked from newest to oldest.
pub const LEGACY_REPROG_FEATURE_IDS: [u16; 3] = [FEATURE_ID, FEATURE_ID_V3, FEATURE_ID_V2];

/// Resolve whichever `ReprogControls` feature (`0x1b04`, `0x1b03`, or `0x1b02`)
/// `device` exposes, returning `(feature_id, feature_index)`.
pub async fn resolve_reprog_feature(
    device: &hidpp::device::Device,
) -> Result<Option<(u16, u8)>, Hidpp20Error> {
    Ok(resolve_reprog_feature_info(device)
        .await?
        .map(|(id, info)| (id, info.index)))
}

/// Resolve whichever `ReprogControls` feature (`0x1b04`, `0x1b03`, or `0x1b02`)
/// `device` exposes, including its [`hidpp::feature::root::FeatureInformation`].
pub(crate) async fn resolve_reprog_feature_info(
    device: &hidpp::device::Device,
) -> Result<Option<(u16, hidpp::feature::root::FeatureInformation)>, Hidpp20Error> {
    for id in LEGACY_REPROG_FEATURE_IDS {
        if let Some(info) = device.root().get_feature(id).await? {
            return Ok(Some((id, info)));
        }
    }
    Ok(None)
}

/// Control ID of the MX-line dedicated gesture button (`Mouse_Gesture_Button`,
/// Logitech "App_Switch_Gesture").
///
/// MX Master 4 also has a separate Haptic Sense Panel in the thumb area; that
/// panel is [`HAPTIC_PANEL_CID`], not this CID.
pub const GESTURE_BUTTON_CID: u16 = 0x00c3;

/// Control ID of the multiplatform mice's thumb gesture button
/// (`Multiplatform gesture button`) - the M720 Triathlon's thumb button,
/// which reports this CID instead of [`GESTURE_BUTTON_CID`].
///
/// Confirmed on real hardware (M720, Bluetooth): divertable with raw-XY, task
/// `0x00ad`. Undiverted, the firmware runs its own host action, so every
/// binding on the button was ignored until this CID was a gesture source.
pub const MULTIPLATFORM_GESTURE_BUTTON_CID: u16 = control_ids::MULTIPLATFORM_GESTURE_BUTTON.0;

/// Control ID of the MX Master 4 Haptic Sense Panel - the touch-sensitive
/// thumb rest that replaces the dedicated gesture button on that model.
///
/// Reverse-engineered on real hardware (MX Master 4, Bolt receiver); not in
/// the published `0x1b04` control-ID lists. Press/release arrive as
/// `divertedButtonsEvent` with this CID, and while touched the panel streams
/// relative raw-XY at ~125 Hz exactly like the dedicated gesture button. Its
/// first raw-XY sample after contact is a large position jump; like every
/// gesture source's first sample, it is discarded before feeding a swipe
/// accumulator.
///
/// The typed source of truth is [`control_ids::HAPTIC_PANEL`].
pub const HAPTIC_PANEL_CID: u16 = control_ids::HAPTIC_PANEL.0;

/// Control IDs of the "DPI / ModeShift" button family. Whichever a device
/// exposes (and can divert) is captured and mapped to
/// [`ButtonId::DpiToggle`](openlogi_core::binding::ButtonId::DpiToggle): the MX
/// wheel-mode "Smart Shift" button, plus the dedicated "DPI Change" / "DPI
/// Switch" buttons on other models. Values from the `0x1b04` control-ID list,
/// cross-checked against Solaar `special_keys.py`.
pub const DPI_MODE_SHIFT_CIDS: [u16; 3] = [0x00c4, 0x00ed, 0x00fd];

/// Control IDs of the Back button family. MX Vertical and similar devices
/// report Back via HID++ `0x1b04` rather than a standard OS mouse button,
/// so macOS never translates them into `OtherMouseDown` events. Whichever a
/// device exposes (and can divert) is captured and mapped to
/// [`ButtonId::Back`](openlogi_core::binding::ButtonId::Back).
///
/// Known CIDs (from the `0x1b04` control-ID list / Solaar `special_keys.py`):
/// - `0x0053` - Back (classic mouse CID, used by MX Vertical)
/// - `0x00BD` - MultiPlatform Back
/// - `0x00CE` - Multiplatform Back (alternate)
/// - `0x00DB` - Back (generic)
pub const BACK_CIDS: [u16; 4] = [0x0053, 0x00BD, 0x00CE, 0x00DB];

/// Control ID of the classic primary (left) mouse button.
pub const LEFT_CLICK_CID: u16 = 0x0050;

/// Control ID of the classic secondary (right) mouse button.
pub const RIGHT_CLICK_CID: u16 = 0x0051;

/// Control ID of the classic middle (wheel-click) mouse button.
pub const MIDDLE_CLICK_CID: u16 = 0x0052;

/// Control IDs of the Forward button family. Counterpart to [`BACK_CIDS`]:
/// captured and mapped to
/// [`ButtonId::Forward`](openlogi_core::binding::ButtonId::Forward).
///
/// Known CIDs:
/// - `0x0056` - Forward (classic mouse CID, used by MX Vertical)
/// - `0x00CF` - Multiplatform Forward
pub const FORWARD_CIDS: [u16; 2] = [0x0056, 0x00CF];

/// Resolve the physical target control ID in `controls` for `button`.
#[must_use]
pub fn resolve_mouse_button_cid(
    button: openlogi_core::binding::MouseButton,
    controls: &[CtrlIdInfo],
) -> Option<u16> {
    let has = |cid: u16| controls.iter().any(|c| c.cid == cid);
    match button {
        openlogi_core::binding::MouseButton::Left => has(LEFT_CLICK_CID).then_some(LEFT_CLICK_CID),
        openlogi_core::binding::MouseButton::Right => {
            has(RIGHT_CLICK_CID).then_some(RIGHT_CLICK_CID)
        }
        openlogi_core::binding::MouseButton::Middle => {
            has(MIDDLE_CLICK_CID).then_some(MIDDLE_CLICK_CID)
        }
        openlogi_core::binding::MouseButton::Back => BACK_CIDS.iter().copied().find(|&c| has(c)),
        openlogi_core::binding::MouseButton::Forward => {
            FORWARD_CIDS.iter().copied().find(|&c| has(c))
        }
    }
}

/// Candidate `0x1b04` control IDs corresponding to a standard mouse `ButtonId`.
#[must_use]
pub fn cids_for_mouse_button_id(button: openlogi_core::binding::ButtonId) -> &'static [u16] {
    match button {
        openlogi_core::binding::ButtonId::LeftClick => &[LEFT_CLICK_CID],
        openlogi_core::binding::ButtonId::RightClick => &[RIGHT_CLICK_CID],
        openlogi_core::binding::ButtonId::MiddleClick => &[MIDDLE_CLICK_CID],
        openlogi_core::binding::ButtonId::Back => &BACK_CIDS,
        openlogi_core::binding::ButtonId::Forward => &FORWARD_CIDS,
        openlogi_core::binding::ButtonId::WheelTiltLeft => &[0x005b],
        openlogi_core::binding::ButtonId::WheelTiltRight => &[0x005d],
        openlogi_core::binding::ButtonId::DpiToggle => &DPI_MODE_SHIFT_CIDS,
        openlogi_core::binding::ButtonId::GestureButton => {
            &[GESTURE_BUTTON_CID, MULTIPLATFORM_GESTURE_BUTTON_CID]
        }
        openlogi_core::binding::ButtonId::HapticPanel => &[HAPTIC_PANEL_CID],
        _ => &[],
    }
}

/// Identity and capabilities of one reprogrammable control, as returned by
/// `getCtrlIdInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CtrlIdInfo {
    /// Control ID - stable across firmware (e.g. [`GESTURE_BUTTON_CID`]).
    pub cid: u16,
    /// Task ID - the control's default on-device action.
    pub task_id: u16,
    /// `KeyFlag` capability bitfield (response bytes 4 and 8 combined).
    pub flags: u16,
}

impl CtrlIdInfo {
    /// Typed view of the legacy raw [`Self::flags`] field.
    #[must_use]
    pub fn typed_flags(self) -> CidFlags {
        CidFlags::from_bits_retain(self.flags)
    }

    /// Whether the control can be temporarily diverted to HID++ events.
    #[must_use]
    pub fn is_divertable(self) -> bool {
        self.typed_flags().is_divertable()
    }

    /// Whether the control can report raw XY movement while held - required to
    /// decode a swipe into a direction.
    #[must_use]
    pub fn supports_raw_xy(self) -> bool {
        self.typed_flags().supports_raw_xy()
    }

    /// Whether the control can report the main wheel's movement while held,
    /// in place of scrolling - required for a wheel-hold button.
    #[must_use]
    pub fn supports_raw_wheel(self) -> bool {
        self.typed_flags().supports_raw_wheel()
    }

    /// Whether the control can report analytics key events.
    #[must_use]
    pub fn supports_analytics_events(self) -> bool {
        self.typed_flags().supports_analytics_key_events()
    }
}

impl From<CidInfo> for CtrlIdInfo {
    fn from(info: CidInfo) -> Self {
        Self {
            cid: info.cid.into(),
            task_id: info.task_id.0,
            flags: info.flags.raw(),
        }
    }
}

#[derive(Clone)]
enum ReprogBackend {
    V4(Arc<hidpp_reprog::ReprogControlsFeature>),
    V3(Arc<hidpp_reprog::ReprogControlsV3Feature>),
    V2(Arc<hidpp_reprog::ReprogControlsV2Feature>),
}

/// `ReprogControls` accessor (`0x1b04`, `0x1b03`, or `0x1b02`) bound to one
/// device and resolved feature index.
///
/// Construct with [`Self::new`] for `0x1b04` or [`Self::with_feature_id`] for
/// any resolved feature in [`LEGACY_REPROG_FEATURE_IDS`]. Cheap to clone.
#[derive(Clone)]
pub struct ReprogControlsV4 {
    inner: ReprogBackend,
    feature_id: u16,
    feature_index: u8,
}

impl ReprogControlsV4 {
    /// Bind the `0x1b04` feature to `(device_index, feature_index)` on `chan`.
    #[must_use]
    pub fn new(chan: Arc<HidppChannel>, device_index: u8, feature_index: u8) -> Self {
        Self::with_feature_id(chan, device_index, feature_index, FEATURE_ID)
    }

    /// Bind whichever `ReprogControls` feature `feature_id` names (`0x1b04`,
    /// `0x1b03`, or `0x1b02`) to `(device_index, feature_index)` on `chan`.
    #[must_use]
    pub fn with_feature_id(
        chan: Arc<HidppChannel>,
        device_index: u8,
        feature_index: u8,
        feature_id: u16,
    ) -> Self {
        let inner = match feature_id {
            FEATURE_ID_V2 => ReprogBackend::V2(Arc::new(hidpp_reprog::ReprogControlsV2Feature::new(
                chan,
                device_index,
                feature_index,
            ))),
            FEATURE_ID_V3 => ReprogBackend::V3(Arc::new(hidpp_reprog::ReprogControlsV3Feature::new(
                chan,
                device_index,
                feature_index,
            ))),
            _ => ReprogBackend::V4(Arc::new(hidpp_reprog::ReprogControlsFeature::new(
                chan,
                device_index,
                feature_index,
            ))),
        };
        Self {
            inner,
            feature_id,
            feature_index,
        }
    }

    /// The HID++ feature ID (`0x1b04`, `0x1b03`, or `0x1b02`) this accessor wraps.
    #[must_use]
    pub fn feature_id(&self) -> u16 {
        self.feature_id
    }

    /// The feature index this accessor talks to - used to match unsolicited
    /// events in [`decode_event`].
    #[must_use]
    pub fn feature_index(&self) -> u8 {
        self.feature_index
    }

    /// Number of reprogrammable controls the device exposes.
    pub async fn get_count(&self) -> Result<u8, Hidpp20Error> {
        match &self.inner {
            ReprogBackend::V4(f) => f.get_count().await,
            ReprogBackend::V3(f) => f.get_count().await,
            ReprogBackend::V2(f) => f.get_count().await,
        }
    }

    /// Identity + capabilities of the control at `index` (`0..get_count`).
    pub async fn get_cid_info(&self, index: u8) -> Result<CidInfo, Hidpp20Error> {
        match &self.inner {
            ReprogBackend::V4(f) => f.get_cid_info(index).await,
            ReprogBackend::V3(f) => f.get_cid_info(index).await,
            ReprogBackend::V2(f) => f.get_cid_info(index).await,
        }
    }

    /// Compatibility projection of [`Self::get_cid_info`].
    pub async fn get_ctrl_id_info(&self, index: u8) -> Result<CtrlIdInfo, Hidpp20Error> {
        Ok(self.get_cid_info(index).await?.into())
    }

    /// Current reporting/remapping state for `cid`.
    pub async fn get_cid_reporting(&self, cid: u16) -> Result<CidReporting, Hidpp20Error> {
        let control = ControlId(cid);
        match &self.inner {
            ReprogBackend::V4(f) => f.get_cid_reporting(control).await,
            ReprogBackend::V3(f) => f.get_cid_reporting(control).await,
            ReprogBackend::V2(f) => f.get_cid_reporting(control).await,
        }
    }

    /// Apply the full `setCidReporting` packet.
    ///
    /// Enforces the protocol safety firewall: `persistently_diverted = Some(true)`
    /// is always rejected so controls can never go permanently silent in flash.
    pub async fn set_cid_reporting_full(
        &self,
        cid: u16,
        change: CidReportingChange,
    ) -> Result<CidReportingChangeEcho, Hidpp20Error> {
        if crate::write_guard::assert_no_persistent_diversion(cid, &change).is_err() {
            tracing::error!(
                cid = format_args!("{cid:#06x}"),
                "blocked forbidden persistently_diverted = true write on ReprogControls"
            );
            return Err(Hidpp20Error::Feature(
                hidpp::protocol::v20::ErrorType::InvalidArgument,
            ));
        }
        let control = ControlId(cid);
        match &self.inner {
            ReprogBackend::V4(f) => f.set_cid_reporting(control, change).await,
            ReprogBackend::V3(f) => f.set_cid_reporting(control, change).await,
            ReprogBackend::V2(f) => f.set_cid_reporting(control, change).await,
        }
    }

    /// Read v6 feature-level capabilities (such as bulk reset support).
    pub async fn get_capabilities(&self) -> Result<ReprogControlsCapabilities, Hidpp20Error> {
        match &self.inner {
            ReprogBackend::V4(f) => f.get_capabilities().await,
            ReprogBackend::V3(_) | ReprogBackend::V2(_) => Ok(ReprogControlsCapabilities {
                reset_all_cid_report_settings: false,
            }),
        }
    }

    /// Reset all diverted/remapped control settings in one command (`0x1b04 v6`).
    pub async fn reset_all_cid_report_settings(&self) -> Result<(), Hidpp20Error> {
        match &self.inner {
            ReprogBackend::V4(f) => f.reset_all_cid_report_settings().await,
            ReprogBackend::V3(_) | ReprogBackend::V2(_) => Err(Hidpp20Error::Feature(
                hidpp::protocol::v20::ErrorType::InvalidFunctionId,
            )),
        }
    }

    /// Divert `cid`'s reports to software. Raw XY stays off and remapping is
    /// left untouched; the device then emits [`RawControlEvent`]s on this
    /// feature index.
    pub async fn divert_cid(&self, cid: u16) -> Result<(), Hidpp20Error> {
        self.set_cid_reporting_full(
            cid,
            hidpp_reprog::CidReportingChange {
                diverted: Some(true),
                raw_xy: Some(false),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// The reporting changes that other clients make on this feature, from
    /// the feature's event stream: one [`CidReportingChangeEcho`] for every
    /// `setCidReporting` that another client sent to the device. Another
    /// client is another application (Logi Options+, for example) or another
    /// OpenLogi channel to the same HID node. This channel's own writes never
    /// appear, and only the changes made after this call arrive.
    pub fn reporting_changes(
        &self,
    ) -> impl Stream<Item = CidReportingChangeEcho> + Send + Sync + use<> {
        let rx = match &self.inner {
            ReprogBackend::V4(f) => f.listen(),
            ReprogBackend::V3(f) => f.listen(),
            ReprogBackend::V2(f) => f.listen(),
        };
        rx.filter_map(|event| match event {
            ReprogControlsEvent::ReportingChangedElsewhere(echo) => Some(echo),
            ReprogControlsEvent::DivertedButtons(_)
            | ReprogControlsEvent::DivertedRawMouseXy { .. }
            | ReprogControlsEvent::AnalyticsKeyEvents(_)
            | ReprogControlsEvent::DivertedRawWheel { .. } => None,
        })
    }
}
