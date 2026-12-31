//! What the GUI asks of the agent: one type per request.
//!
//! A request knows two things about itself - how to make its RPC over a live
//! client, and how to deliver the outcome to whoever asked, including the
//! outcome "no agent could be reached". Both live in one `impl`, so the
//! unreachable answer cannot drift from the reachable one, and adding a
//! request is one type plus one line in [`Command`], not an edit to parallel
//! dispatch tables.
//!
//! Replies take the shape the asker can consume. Reads carry a `oneshot` back
//! to the task awaiting them. Standalone-light writes and pairing commands
//! report through the GUI update stream, because the state that acts on them
//! is synchronous and the runtime is the one place that turns an IPC reply
//! into a state event. Fire-and-forget writes only log a rejection: the next
//! snapshot shows what the device actually did.

use std::future::Future;

use openlogi_core::config::{ConfigRevision, FlowPeerName, Lighting};
use openlogi_core::hid::{
    BacklightChange, BacklightState, CrownState, CrownTactileMode, DeviceRoute, DisableKeysMask,
    DisableKeysState, Dpi, DpiInfo, EasySwitchHosts, FnLockState, ForceSensingInfo,
    HardwareResetReport, HardwareTelemetry, LightCommand, OnboardState, OsLayoutState,
    PersistentRemapSummary, PointerSpeed, ReceiverSelector, ReportRate, ReportRateInfo,
    SidetoneLevel, SmartShiftStatus, SolarDashboardStatus, TouchpadConfig, TouchpadState,
    WriteError,
};
use openlogi_ipc::{
    AgentClient, BootloaderRecoveryAction, ChosenLight, ConfigReloadError, CrownPluginServerStatus,
    DfuSessionStatus, FirmwareInventoryReport, FirmwareVerificationResult, FlowPairTarget,
    FlowPairingCommandError, LvfsUpdateCandidate, PairingCommandError, PairingFailure, SavedConfig,
    SavedConfigVerdict, SmartActionRuntimeStatus, StatusToastPayload,
};
use tarpc::client::RpcError;
use tarpc::context;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};

use super::{
    ConfigReloadContext, DisableKeysRequestContext, GuiUpdate, UnpairFailure, UnpairIntent,
};
use crate::state::{DeviceKey, FlowPairingRefusal};

/// The GPUI-bound update stream a request may deliver through.
pub(super) type UpdateSender = mpsc::UnboundedSender<GuiUpdate>;

/// No agent could be reached for a request: the socket was down when it was
/// dequeued, or the connection dropped before the answer arrived.
pub(super) struct Unavailable;

/// The connection dropped while a request was in flight; the loop reconnects.
pub(super) struct LinkLost;

/// One request the GUI makes of the agent.
pub(super) trait Request: Send + 'static {
    /// What the agent answers.
    type Answer: Send;

    /// Make the RPC over a live client.
    fn call(
        &self,
        client: &AgentClient,
    ) -> impl Future<Output = Result<Self::Answer, RpcError>> + Send;

    /// Hand the outcome to whoever asked - the agent's answer, or that no
    /// agent could be reached. Consumes the request, so a reply channel it
    /// carries can be used.
    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender);
}

/// Run one request: over `client` when there is one, answered as unavailable
/// otherwise. `Err` means the transport dropped mid-call, which the loop treats
/// as a lost link; the request has already been told.
pub(super) async fn run<R: Request>(
    request: R,
    client: Option<&AgentClient>,
    updates: &UpdateSender,
) -> Result<(), LinkLost> {
    let Some(client) = client else {
        request.deliver(Err(Unavailable), updates);
        return Ok(());
    };
    match request.call(client).await {
        Ok(answer) => {
            request.deliver(Ok(answer), updates);
            Ok(())
        }
        Err(error) => {
            debug!(%error, "request lost in transit - reconnecting");
            request.deliver(Err(Unavailable), updates);
            Err(LinkLost)
        }
    }
}

/// Unwrap a device answer, standing in for it when the agent could not be
/// reached. Transient, not a permanent feature error: the agent is just
/// restarting, so a panel keeps retrying instead of latching "unsupported".
fn or_unavailable<T>(outcome: Result<Result<T, WriteError>, Unavailable>) -> Result<T, WriteError> {
    outcome.unwrap_or(Err(WriteError::AgentUnavailable))
}

/// Unwrap a string-error RPC answer, returning a plain unreachable message when
/// the agent could not be contacted.
fn or_unavailable_string<T>(
    outcome: Result<Result<T, String>, Unavailable>,
) -> Result<T, String> {
    outcome.unwrap_or_else(|_| Err("Agent is unavailable".to_owned()))
}

/// A fire-and-forget "apply now": a device-side refusal is logged, not
/// surfaced. An unreachable agent is not even that - the next snapshot shows
/// the device as it is.
fn log_rejection(what: &str, outcome: Result<Result<(), WriteError>, Unavailable>) {
    if let Ok(Err(error)) = outcome {
        warn!(%error, what, "agent rejected device command");
    }
}

/// Write a DPI value to a device now, answered as [`GuiUpdate::DpiWritten`]
/// with the device's verdict.
pub struct SetDpi {
    pub route: DeviceRoute,
    pub dpi: Dpi,
    pub key: DeviceKey,
    /// The number the state gave this write, returned with the answer so it
    /// is matched to the write it answers.
    pub write: u64,
}

impl Request for SetDpi {
    type Answer = Result<(), WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_dpi(context::current(), self.route.clone(), self.dpi)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::DpiWritten {
            key: self.key,
            write: self.write,
            dpi: self.dpi,
            result: or_unavailable(outcome),
        });
    }
}

/// Apply a keyboard lighting configuration now.
pub struct SetLighting {
    pub route: DeviceRoute,
    pub lighting: Lighting,
}

impl Request for SetLighting {
    type Answer = Result<(), WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_lighting(
                context::current(),
                self.route.clone(),
                self.lighting.clone(),
            )
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        log_rejection("lighting", outcome);
    }
}

/// Write keyboard Fn-lock now, answered as [`GuiUpdate::FnLockWritten`] with
/// the state the keyboard echoes back.
pub struct SetFnLock {
    pub route: DeviceRoute,
    pub fn_lock: bool,
    pub key: DeviceKey,
}

impl Request for SetFnLock {
    type Answer = Result<FnLockState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_fn_lock(context::current(), self.route.clone(), self.fn_lock)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::FnLockWritten {
            key: self.key,
            result: or_unavailable(outcome),
        });
    }
}

/// Write a mouse's report rate now, answered as
/// [`GuiUpdate::ReportRateWritten`] with what the mouse reads back.
pub struct SetReportRate {
    pub route: DeviceRoute,
    pub rate: ReportRate,
    pub key: DeviceKey,
}

impl Request for SetReportRate {
    type Answer = Result<ReportRateInfo, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_report_rate(context::current(), self.route.clone(), self.rate)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::ReportRateWritten {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Write a mouse's pointer speed now, answered as
/// [`GuiUpdate::PointerSpeedWritten`] with what the mouse reads back.
pub struct SetPointerSpeed {
    pub route: DeviceRoute,
    pub speed: PointerSpeed,
    pub key: DeviceKey,
}

impl Request for SetPointerSpeed {
    type Answer = Result<PointerSpeed, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_pointer_speed(context::current(), self.route.clone(), self.speed)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::PointerSpeedWritten {
            key: self.key,
            result: or_unavailable(outcome),
        });
    }
}

/// Write a headset's sidetone level now, answered as
/// [`GuiUpdate::SidetoneWritten`] with the level the headset confirms.
pub struct SetSidetone {
    pub route: DeviceRoute,
    pub level: SidetoneLevel,
    pub key: DeviceKey,
}

impl Request for SetSidetone {
    type Answer = Result<SidetoneLevel, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_sidetone(context::current(), self.route.clone(), self.level)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::SidetoneWritten {
            key: self.key,
            result: or_unavailable(outcome),
        });
    }
}

/// Write the press force of a force-sensing button now, answered as
/// [`GuiUpdate::ForceSensingWritten`] with what the device reads back.
pub struct SetForceSensing {
    pub route: DeviceRoute,
    pub force: u16,
    pub key: DeviceKey,
    /// The number the state gave this write, returned with the answer so it
    /// is matched to the write it answers.
    pub write: u64,
}

impl Request for SetForceSensing {
    type Answer = Result<ForceSensingInfo, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_force_sensing(context::current(), self.route.clone(), self.force)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::ForceSensingWritten {
            key: self.key,
            write: self.write,
            force: self.force,
            result: or_unavailable(outcome),
        });
    }
}

/// Apply one backlight change to a keyboard now, answered as
/// [`GuiUpdate::BacklightWritten`] with what the keyboard reads back.
pub struct SetBacklight {
    pub route: DeviceRoute,
    pub change: BacklightChange,
    pub key: DeviceKey,
    /// The number the device-read service gave this change, returned with
    /// the answer so it is matched to the change it answers.
    pub write: u64,
}

impl Request for SetBacklight {
    type Answer = Result<BacklightState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_backlight(context::current(), self.route.clone(), self.change)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::BacklightWritten {
            key: self.key,
            route: self.route,
            write: self.write,
            result: or_unavailable(outcome),
        });
    }
}

/// Name the computer on one Easy-Switch slot of a device now, answered as
/// [`GuiUpdate::EasySwitchHostRenamed`] with the slots the device reads back.
pub struct RenameEasySwitchHost {
    pub route: DeviceRoute,
    /// Zero-based slot index.
    pub slot: u8,
    pub name: String,
    pub key: DeviceKey,
    /// The number the device-read service gave this rename, returned with
    /// the answer so it is matched to the rename it answers.
    pub write: u64,
}

impl Request for RenameEasySwitchHost {
    type Answer = Result<EasySwitchHosts, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .rename_easy_switch_host(
                context::current(),
                self.route.clone(),
                self.slot,
                self.name.clone(),
            )
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::EasySwitchHostRenamed {
            key: self.key,
            route: self.route,
            write: self.write,
            result: or_unavailable(outcome),
        });
    }
}

/// Apply a SmartShift configuration now.
pub struct SetSmartShift {
    pub route: DeviceRoute,
    pub status: SmartShiftStatus,
}

impl Request for SetSmartShift {
    type Answer = Result<(), WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_smartshift(context::current(), self.route.clone(), self.status)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        log_rejection("SmartShift", outcome);
    }
}

/// Report a standalone-light write to the state that made it. `key` and
/// `request_id` identify that edit, so a slow failure cannot overwrite the
/// status of a newer slider release.
fn report_light_result(
    updates: &UpdateSender,
    key: DeviceKey,
    request_id: u64,
    command: LightCommand,
    outcome: Result<Result<(), WriteError>, Unavailable>,
) {
    let _ = updates.send(GuiUpdate::LightCommandResult {
        key,
        request_id,
        command,
        result: or_unavailable(outcome),
    });
}

/// One standalone-light control write, answered as a
/// [`GuiUpdate::LightCommandResult`] for the edit `key`/`request_id` names.
pub struct SetLight {
    pub route: DeviceRoute,
    pub command: LightCommand,
    pub key: DeviceKey,
    pub request_id: u64,
}

impl Request for SetLight {
    type Answer = Result<(), WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_light(context::current(), self.route.clone(), self.command)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_light_result(updates, self.key, self.request_id, self.command, outcome);
    }
}

/// Switch a standalone light's manual power, answered like [`SetLight`] under
/// [`LightCommand::Power`].
pub struct SetLightManualPower {
    pub route: DeviceRoute,
    pub enabled: bool,
    pub key: DeviceKey,
    pub request_id: u64,
}

impl Request for SetLightManualPower {
    type Answer = Result<(), WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_light_manual_power(context::current(), self.route.clone(), self.enabled)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_light_result(
            updates,
            self.key,
            self.request_id,
            LightCommand::Power(self.enabled),
            outcome,
        );
    }
}

/// Read a device's DPI state; the answer goes back over `reply`.
pub struct ReadDpi {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<DpiInfo, WriteError>>,
}

impl Request for ReadDpi {
    type Answer = Result<DpiInfo, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_dpi(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a device's SmartShift state; the answer goes back over `reply`.
pub struct ReadSmartShift {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<SmartShiftStatus, WriteError>>,
}

/// Read a device's Disable Keys state; the answer goes back over `reply`.
pub struct ReadDisableKeys {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<DisableKeysState, WriteError>>,
}

impl Request for ReadDisableKeys {
    type Answer = Result<DisableKeysState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_disable_keys(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Guardedly replace a device's Disable Keys mask and report the confirmed
/// device state to the transaction that requested it.
pub struct SetDisableKeys {
    pub context: DisableKeysRequestContext,
    pub desired: DisableKeysMask,
}

impl Request for SetDisableKeys {
    type Answer = Result<DisableKeysState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_disable_keys(context::current(), self.context.route.clone(), self.desired)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::DisableKeysWriteResult {
            context: self.context,
            result: or_unavailable(outcome),
        });
    }
}

impl Request for ReadSmartShift {
    type Answer = Result<SmartShiftStatus, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_smartshift(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a mouse's report rate; the answer goes back over `reply`.
pub struct ReadReportRate {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<ReportRateInfo, WriteError>>,
}

impl Request for ReadReportRate {
    type Answer = Result<ReportRateInfo, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_report_rate(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a mouse's pointer speed; the answer goes back over `reply`.
pub struct ReadPointerSpeed {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<PointerSpeed, WriteError>>,
}

impl Request for ReadPointerSpeed {
    type Answer = Result<PointerSpeed, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_pointer_speed(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a headset's sidetone level; the answer goes back over `reply`.
pub struct ReadSidetone {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<SidetoneLevel, WriteError>>,
}

impl Request for ReadSidetone {
    type Answer = Result<SidetoneLevel, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_sidetone(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read the press force of a force-sensing button, with the range the device
/// accepts; the answer goes back over `reply`.
pub struct ReadForceSensing {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<ForceSensingInfo, WriteError>>,
}

impl Request for ReadForceSensing {
    type Answer = Result<ForceSensingInfo, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_force_sensing(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a keyboard's backlight; the answer goes back over `reply`.
pub struct ReadBacklight {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<BacklightState, WriteError>>,
}

impl Request for ReadBacklight {
    type Answer = Result<BacklightState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_backlight(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a device's Easy-Switch host slots; the answer goes back over
/// `reply`.
pub struct ReadEasySwitchHosts {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<EasySwitchHosts, WriteError>>,
}

impl Request for ReadEasySwitchHosts {
    type Answer = Result<EasySwitchHosts, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_easy_switch_hosts(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Read a keyboard's Fn-lock state; the answer goes back over `reply`.
pub struct ReadFnLock {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<FnLockState, WriteError>>,
}

impl Request for ReadFnLock {
    type Answer = Result<FnLockState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_fn_lock(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

pub struct ReadOnboard {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<OnboardState, WriteError>>,
}

impl Request for ReadOnboard {
    type Answer = Result<OnboardState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_onboard(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Have the agent re-read the `config.toml` the GUI just saved
/// ([`openlogi_ipc::Agent::reload_saved_config`]).
///
/// The loop holds this one until a connection exists and never answers it
/// locally (module doc), so `deliver` only ever reports the agent's own
/// verdict: a reload that did not happen is not one the agent refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReloadConfig {
    /// The controls of lights the user set in the save without a write to
    /// the light. A change made on the light to one of them gives way.
    pub chosen: Vec<ChosenLight>,
    /// The revision of `config.toml` that the save wrote. The agent takes a
    /// file at another revision as edited after the save.
    pub revision: ConfigRevision,
    pub(crate) contexts: Vec<SavedReloadContext>,
}

/// An acknowledgement recipient and the saved revision it needs confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SavedReloadContext {
    /// Application-wide saves retain the aggregate reload result.
    General,
    /// A hardware transaction must confirm its own save, not a later batch member.
    DisableKeys {
        context: DisableKeysRequestContext,
        revision: ConfigRevision,
    },
    /// External adoption must confirm its own revision, not a later batch member.
    Reconciled {
        request_id: u64,
        revision: ConfigRevision,
    },
}

impl SavedReloadContext {
    /// Identity used to replace a retry of the same transaction while batching.
    pub(crate) fn context(&self) -> ConfigReloadContext {
        match self {
            Self::General => ConfigReloadContext::General,
            Self::DisableKeys { context, .. } => ConfigReloadContext::DisableKeys(context.clone()),
            Self::Reconciled { request_id, .. } => ConfigReloadContext::Reconciled(*request_id),
        }
    }

    fn verdict(
        &self,
        submitted: ConfigRevision,
        outcome: Result<SavedConfigVerdict, ConfigReloadError>,
    ) -> Result<SavedConfigVerdict, ConfigReloadError> {
        match (self, outcome) {
            (
                Self::DisableKeys { revision, .. } | Self::Reconciled { revision, .. },
                Ok(SavedConfigVerdict::Accepted),
            ) if *revision != submitted => Ok(SavedConfigVerdict::FileChangedAfterSave),
            (_, outcome) => outcome,
        }
    }
}

impl Default for ReloadConfig {
    fn default() -> Self {
        Self {
            chosen: Vec::new(),
            revision: ConfigRevision::default(),
            contexts: vec![SavedReloadContext::General],
        }
    }
}

impl ReloadConfig {
    /// Confirm an adopted file without changing general-save error presentation.
    pub(crate) fn reconciled(request_id: u64, revision: ConfigRevision) -> Self {
        Self {
            contexts: vec![SavedReloadContext::Reconciled {
                request_id,
                revision,
            }],
            revision,
            ..Default::default()
        }
    }

    /// Also confirm a later general save while external-file reconciliation is pending.
    pub(crate) fn track_reconciliation(&mut self, request_id: u64) {
        self.contexts.push(SavedReloadContext::Reconciled {
            request_id,
            revision: self.revision,
        });
    }

    pub(crate) fn disable_keys(
        context: DisableKeysRequestContext,
        revision: ConfigRevision,
    ) -> Self {
        Self {
            contexts: vec![SavedReloadContext::DisableKeys { context, revision }],
            revision,
            ..Default::default()
        }
    }
}

impl Request for ReloadConfig {
    type Answer = Result<SavedConfigVerdict, ConfigReloadError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        let saved = SavedConfig {
            revision: self.revision,
            chosen: self.chosen.clone(),
        };
        client
            .reload_saved_config_with_verdict(context::current(), saved)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_saved_reload(self.contexts, self.revision, outcome, updates);
    }
}

/// Have the agent re-read a `config.toml` it did not see the GUI save, as at
/// startup, so edits made while the GUI was closed apply
/// ([`openlogi_ipc::Agent::reload_config`]). Held and answered like
/// [`ReloadConfig`].
pub struct LoadConfig;

impl Request for LoadConfig {
    type Answer = Result<(), ConfigReloadError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.reload_config(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        if let Ok(result) = outcome {
            let _ = updates.send(GuiUpdate::ConfigLoadResult { result });
        }
    }
}

/// Report the agent's verdict on a held reload. A reload that did not happen
/// is not one the agent refused, so it reports nothing.
fn report_saved_reload(
    contexts: impl IntoIterator<Item = SavedReloadContext>,
    submitted: ConfigRevision,
    outcome: Result<Result<SavedConfigVerdict, ConfigReloadError>, Unavailable>,
    updates: &UpdateSender,
) {
    if let Ok(verdict) = outcome {
        for context in contexts {
            let _ = updates.send(GuiUpdate::ConfigReloadResult {
                context: context.context(),
                result: context.verdict(submitted, verdict.clone()),
            });
        }
    }
}

/// Ask the agent to fire the macOS Accessibility prompt. The agent owns the
/// CGEventTap, so the system dialog must name (and authorize) the *agent*
/// binary, not the GUI - prompting locally would grant the wrong process. An
/// unreachable agent cannot prompt, and the snapshot shows the permission
/// state either way.
pub struct RequestAccessibilityPrompt;

impl Request for RequestAccessibilityPrompt {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .request_accessibility_prompt(context::current())
            .await
    }

    fn deliver(self, _: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Try the agent again now, at the user's request, instead of at the loop's
/// own pace: connect at once and, if nothing answers, launch it without
/// waiting out the spawn reflex. The observe loop handles it before dispatch
/// (it starts a fresh outage); over a live connection there is nothing to
/// retry, so running it asks the agent nothing.
pub struct RetryConnection;

impl Request for RetryConnection {
    type Answer = ();

    fn call(&self, _: &AgentClient) -> impl Future<Output = Result<Self::Answer, RpcError>> + Send {
        std::future::ready(Ok(()))
    }

    fn deliver(self, _: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// An accepted pairing command needs no reply - its progress shows up in the
/// observed state. A *rejected* one never becomes a session, and neither does
/// one the agent never received, so the refusal is reported here or the
/// window would wait for something that will never come.
fn report_pairing_refusal(
    updates: &UpdateSender,
    outcome: Result<Result<(), PairingCommandError>, Unavailable>,
) {
    let failure = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(refused)) => PairingFailure::from(refused),
        Err(Unavailable) => PairingFailure::AgentRestarted,
    };
    let _ = updates.send(GuiUpdate::PairingUndeliverable(failure));
}

/// Begin a pairing session on a receiver.
pub struct StartPairing {
    pub selector: ReceiverSelector,
}

impl Request for StartPairing {
    type Answer = Result<(), PairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .start_pairing(context::current(), self.selector.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_pairing_refusal(updates, outcome);
    }
}

/// Pair a discovered device by address.
pub struct PairDevice {
    pub address: [u8; 6],
}

impl Request for PairDevice {
    type Answer = Result<(), PairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.pair_device(context::current(), self.address).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_pairing_refusal(updates, outcome);
    }
}

/// End the pairing session, acknowledging only after the agent releases it.
pub struct CancelPairing;

impl Request for CancelPairing {
    type Answer = Result<(), PairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.cancel_pairing(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        match outcome {
            Ok(Ok(())) => {
                let _ = updates.send(GuiUpdate::PairingCancelled);
            }
            other => report_pairing_refusal(updates, other),
        }
    }
}

/// Report a Flow pairing command the agent did not take. Progress after an
/// accepted command shows in the snapshot's `FlowStatus::pairing`, so an
/// accepted one reports nothing.
fn report_flow_pairing_refusal(
    updates: &UpdateSender,
    outcome: Result<Result<(), FlowPairingCommandError>, Unavailable>,
) {
    let refusal = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(refused)) => FlowPairingRefusal::Refused(refused),
        Err(Unavailable) => FlowPairingRefusal::AgentUnreachable,
    };
    let _ = updates.send(GuiUpdate::FlowPairingRefused(refusal));
}

/// Open Flow pairing, so this computer and the others with pairing open find
/// each other.
pub struct StartFlowPairing;

impl Request for StartFlowPairing {
    type Answer = Result<(), FlowPairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.start_flow_pairing(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_flow_pairing_refusal(updates, outcome);
    }
}

/// Pair with a nearby computer or one at an address.
pub struct PairFlowPeer {
    pub target: FlowPairTarget,
}

impl Request for PairFlowPeer {
    type Answer = Result<(), FlowPairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .pair_flow_peer(context::current(), self.target.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_flow_pairing_refusal(updates, outcome);
    }
}

/// The user saw the same code on both computers.
pub struct ConfirmFlowPairing;

impl Request for ConfirmFlowPairing {
    type Answer = Result<(), FlowPairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.confirm_flow_pairing(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_flow_pairing_refusal(updates, outcome);
    }
}

/// End the current Flow pairing attempt, or dismiss its result; pairing
/// stays open.
pub struct CancelFlowPairing;

impl Request for CancelFlowPairing {
    type Answer = Result<(), FlowPairingCommandError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.cancel_flow_pairing(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        report_flow_pairing_refusal(updates, outcome);
    }
}

/// Close Flow pairing. An unreachable agent has nothing open to close.
pub struct StopFlowPairing;

impl Request for StopFlowPairing {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.stop_flow_pairing(context::current()).await
    }

    fn deliver(self, _: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Immediately initiate a Flow handoff to `peer`.
pub struct FlowSwitchToPeer {
    pub peer: FlowPeerName,
}

impl Request for FlowSwitchToPeer {
    type Answer = Result<(), String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .flow_switch_to_peer(context::current(), self.peer.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        if let Ok(Err(error)) = outcome {
            warn!(%error, peer = %self.peer, "Flow switch-to-peer refused by agent");
        }
    }
}

/// Send Wake-on-LAN magic packets to `peer`.
pub struct FlowWakePeer {
    pub peer: FlowPeerName,
}

impl Request for FlowWakePeer {
    type Answer = Result<u32, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .flow_wake_peer(context::current(), self.peer.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        if let Ok(Err(error)) = outcome {
            warn!(%error, peer = %self.peer, "Flow Wake-on-LAN refused by agent");
        }
    }
}

/// Auto-detect paired Easy-Switch slots across connected devices and reconcile
/// the updated `config.toml` into GUI state.
pub struct FlowAutoDetectChannels;

impl Request for FlowAutoDetectChannels {
    type Answer = Result<u32, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.flow_auto_detect_channels(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        match outcome {
            Ok(Ok(_)) => {
                let _ = updates.send(GuiUpdate::FlowChannelsAutoDetected);
            }
            Ok(Err(error)) => {
                warn!(%error, "Flow channel auto-detection failed");
            }
            Err(Unavailable) => {}
        }
    }
}

/// Cancel any active incoming Flow bulk file transfer.
pub struct FlowCancelTransfer;

impl Request for FlowCancelTransfer {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.flow_cancel_transfer(context::current()).await
    }

    fn deliver(self, _: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Remove one pairing from its receiver, answered as
/// [`GuiUpdate::DeviceUnpaired`] so local state changes only once the
/// receiver has let the pairing go.
pub struct UnpairDevice {
    pub route: DeviceRoute,
    /// What the pairing's removal is for.
    pub intent: UnpairIntent,
}

impl Request for UnpairDevice {
    type Answer = Result<(), PairingFailure>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .unpair_device(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let result = match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(failure)) => Err(UnpairFailure::Refused(failure)),
            Err(Unavailable) => Err(UnpairFailure::AgentUnreachable),
        };
        let _ = updates.send(GuiUpdate::DeviceUnpaired {
            route: self.route,
            intent: self.intent,
            result,
        });
    }
}

/// Drain the agent's live event-monitor buffer for the debug Diagnostics
/// monitor. The first poll enables monitoring agent-side; the agent
/// auto-disables it once polls stop. An unreachable agent has nothing to
/// drain.
#[cfg(all(target_os = "macos", debug_assertions))]
pub struct PollEventMonitor {
    pub reply: oneshot::Sender<Vec<openlogi_ipc::MonitorEvent>>,
}

#[cfg(all(target_os = "macos", debug_assertions))]
impl Request for PollEventMonitor {
    type Answer = Vec<openlogi_ipc::MonitorEvent>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.poll_event_monitor(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(outcome.unwrap_or_default());
    }
}

/// Trigger a live preview of the floating status popup in `fluentlogi-overlay`.
pub struct PreviewHudOverlay {
    pub language: Option<String>,
    pub duration_ms: u16,
}

impl Request for PreviewHudOverlay {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .preview_hud_overlay(context::current(), self.language.clone(), self.duration_ms)
            .await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Trigger a live preview of a custom status toast in `fluentlogi-overlay`.
pub struct PreviewCustomToast {
    pub toast: StatusToastPayload,
    pub language: Option<String>,
    pub duration_ms: u16,
}

impl Request for PreviewCustomToast {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .preview_custom_toast(
                context::current(),
                self.toast.clone(),
                self.language.clone(),
                self.duration_ms,
            )
            .await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Trigger a live preview of the Fluent 2 tray flyout at the cursor.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub struct PreviewTrayFlyout;

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Request for PreviewTrayFlyout {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.preview_tray_flyout(context::current()).await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Reset every HID++ `0x1b04` control on `route` back to its default hardware
/// mapping.
pub struct ResetHardwareRemaps {
    pub route: DeviceRoute,
}

impl Request for ResetHardwareRemaps {
    type Answer = Result<(), WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .reset_hardware_remaps(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        log_rejection("reset hardware remaps", outcome);
    }
}

/// Read and harvest a device's hardware telemetry counters (`0x2250`,
/// `0x2251`, `0x1b04`), answered as [`GuiUpdate::HardwareTelemetryLoaded`].
pub struct ReadHardwareTelemetry {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for ReadHardwareTelemetry {
    type Answer = Result<HardwareTelemetry, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_hardware_telemetry(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::HardwareTelemetryLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Reset a device's accumulated local hardware telemetry counters, answered
/// as [`GuiUpdate::HardwareTelemetryLoaded`] with the zeroed snapshot.
pub struct ResetHardwareTelemetry {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for ResetHardwareTelemetry {
    type Answer = Result<HardwareTelemetry, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .reset_hardware_telemetry(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::HardwareTelemetryLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Suspend or resume the background agent's global OS hotkey while recording a
/// replacement shortcut in Settings.
pub struct SetHotkeyRecording {
    pub recording: bool,
}

impl Request for SetHotkeyRecording {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_hotkey_recording(context::current(), self.recording)
            .await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Full factory hardware reset on one device, answered as
/// [`GuiUpdate::HardwareFactoryResetCompleted`].
pub struct FactoryResetHardware {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for FactoryResetHardware {
    type Answer = Result<HardwareResetReport, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .factory_reset_hardware(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::HardwareFactoryResetCompleted {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Exit emergency panic safe mode and resume custom remaps.
pub struct ResumeFromPanic;

impl Request for ResumeFromPanic {
    type Answer = Result<(), String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.resume_from_panic(context::current()).await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Read a device's `0x1c00` EEPROM persistent remap summary, answered as
/// [`GuiUpdate::PersistentRemapsLoaded`].
pub struct ReadPersistentRemaps {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for ReadPersistentRemaps {
    type Answer = Result<PersistentRemapSummary, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_persistent_remaps(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::PersistentRemapsLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Reset a device's `0x1c00` EEPROM persistent remaps for `host_mask`,
/// answered as [`GuiUpdate::PersistentRemapsReset`].
pub struct ResetPersistentRemaps {
    pub key: DeviceKey,
    pub route: DeviceRoute,
    pub host_mask: Option<u8>,
}

impl Request for ResetPersistentRemaps {
    type Answer = Result<PersistentRemapSummary, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .reset_persistent_remaps(context::current(), self.route.clone(), self.host_mask)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::PersistentRemapsReset {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Open the live Actions Ring overlay at the current cursor position (`"Test ring now"`).
pub struct OpenActionsRingPreview {
    pub device_key: Option<String>,
}

impl Request for OpenActionsRingPreview {
    type Answer = Result<bool, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .action_ring_open(context::current(), self.device_key.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        if let Ok(Err(error)) = outcome {
            warn!(%error, "agent rejected OpenActionsRingPreview");
        }
    }
}

/// Query any `RegisterHotKey` conflict reported for the global Actions Ring shortcut.
pub struct QueryActionRingHotkeyConflict;

impl Request for QueryActionRingHotkeyConflict {
    type Answer = Option<String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.action_ring_hotkey_conflict(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        if let Ok(conflict) = outcome {
            let _ = updates.send(GuiUpdate::ActionRingHotkeyConflict(conflict));
        }
    }
}

/// Read a device's `0x4600 Crown` capabilities and live mode; answers over `reply`.
pub struct ReadCrown {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<CrownState, WriteError>>,
}

impl Request for ReadCrown {
    type Answer = Result<CrownState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_crown(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Switch a device's `0x4600 Crown` tactile mode live (`Ratchet` vs `FreeSpin`).
pub struct SetCrownMode {
    pub key: DeviceKey,
    pub route: DeviceRoute,
    pub mode: CrownTactileMode,
}

impl Request for SetCrownMode {
    type Answer = Result<CrownState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_crown_mode(context::current(), self.route.clone(), self.mode)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::CrownWritten {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Read a device's `0x6501` / `0x6100 Touchpad` capabilities and enable flags; answers over `reply`.
pub struct ReadTouchpad {
    pub route: DeviceRoute,
    pub reply: oneshot::Sender<Result<TouchpadState, WriteError>>,
}

impl Request for ReadTouchpad {
    type Answer = Result<TouchpadState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_touchpad(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {
        let _ = self.reply.send(or_unavailable(outcome));
    }
}

/// Apply `0x6501` Touchpad enable flags live to `route`.
pub struct SetTouchpad {
    pub key: DeviceKey,
    pub route: DeviceRoute,
    pub config: TouchpadConfig,
}

impl Request for SetTouchpad {
    type Answer = Result<TouchpadState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_touchpad(context::current(), self.route.clone(), self.config.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::TouchpadWritten {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Trigger a library Smart Action by `id` (`"Test run"`).
pub struct RunSmartAction {
    pub id: String,
}

impl Request for RunSmartAction {
    type Answer = Result<(), String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .run_smart_action(context::current(), self.id.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        if let Ok(Err(error)) = outcome {
            warn!(%error, id = %self.id, "agent refused RunSmartAction");
        }
        let _ = updates.send(GuiUpdate::SmartActionRunChanged);
    }
}

/// Stop all currently executing Smart Actions (`"Stop active"`).
pub struct StopSmartActions;

impl Request for StopSmartActions {
    type Answer = u32;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.stop_smart_actions(context::current()).await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::SmartActionRunChanged);
    }
}

/// Query running Smart Action IDs and any `RegisterHotKey` shortcut conflicts.
pub struct QuerySmartActionStatus;

impl Request for QuerySmartActionStatus {
    type Answer = SmartActionRuntimeStatus;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.smart_action_status(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        if let Ok(status) = outcome {
            let _ = updates.send(GuiUpdate::SmartActionStatusLoaded(status));
        }
    }
}

/// Query live runtime status of the opt-in localhost Logi Craft SDK WebSocket server.
pub struct QueryCrownPluginServerStatus;

impl Request for QueryCrownPluginServerStatus {
    type Answer = CrownPluginServerStatus;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client.crown_plugin_server_status(context::current()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        if let Ok(status) = outcome {
            let _ = updates.send(GuiUpdate::CrownPluginServerStatusLoaded(status));
        }
    }
}

/// Preview a low, critical, or fully-charged battery notice card on screen.
pub struct PreviewBatteryNotice {
    pub critical: bool,
    pub charged: bool,
}

impl Request for PreviewBatteryNotice {
    type Answer = ();

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .preview_battery_notice(context::current(), self.critical, self.charged)
            .await
    }

    fn deliver(self, _outcome: Result<Self::Answer, Unavailable>, _: &UpdateSender) {}
}

/// Read a device's `0x4301 SolarKeyboardDashboard` charge and ambient lux status.
pub struct ReadSolarStatus {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for ReadSolarStatus {
    type Answer = Result<SolarDashboardStatus, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_solar_status(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::SolarStatusLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Trigger an immediate ambient light measurement on a `0x4301` solar keyboard.
pub struct TriggerSolarLightCheck {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for TriggerSolarLightCheck {
    type Answer = Result<SolarDashboardStatus, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .trigger_solar_light_check(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::SolarStatusLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Read a device's hardware primary left/right button swap state.
pub struct ReadButtonSwap {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for ReadButtonSwap {
    type Answer = Result<bool, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_button_swap(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::ButtonSwapLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Write a device's hardware primary left/right button swap state.
pub struct SetButtonSwap {
    pub key: DeviceKey,
    pub route: DeviceRoute,
    pub swapped: bool,
}

impl Request for SetButtonSwap {
    type Answer = Result<bool, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .set_button_swap(context::current(), self.route.clone(), self.swapped)
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::ButtonSwapWritten {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Read the live `0x4531 MultiPlatform` OS-layout state on `route`.
pub struct ReadOsLayout {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for ReadOsLayout {
    type Answer = Result<OsLayoutState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .read_os_layout(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::OsLayoutLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Switch the keyboard on `route` (`0x4531 MultiPlatform`) to match the host OS.
pub struct SyncOsLayoutToHost {
    pub key: DeviceKey,
    pub route: DeviceRoute,
}

impl Request for SyncOsLayoutToHost {
    type Answer = Result<OsLayoutState, WriteError>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        client
            .sync_os_layout_to_host(context::current(), self.route.clone())
            .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::OsLayoutLoaded {
            key: self.key,
            route: self.route,
            result: or_unavailable(outcome),
        });
    }
}

/// Inspect firmware entities (`0x0003`), DFU safety class, and security
/// advisories for one device (`Some(device_key)`) or all connected devices.
pub async fn inspect_firmware(
    client: &AgentClient,
    device_key: Option<String>,
) -> Result<Result<Vec<FirmwareInventoryReport>, String>, RpcError> {
    client.inspect_firmware(context::current(), device_key).await
}

/// Query the LVFS metadata feed on demand for updates matching `device_key`.
pub async fn check_lvfs_updates(
    client: &AgentClient,
    device_key: String,
) -> Result<Result<Vec<LvfsUpdateCandidate>, String>, RpcError> {
    client.check_lvfs_updates(context::current(), device_key).await
}

/// Verify a local `.cab` or `.dfu` bundle against `device_key`'s live
/// inventory and evaluate all 10 preflight safety gates.
pub async fn verify_firmware_bundle(
    client: &AgentClient,
    device_key: String,
    bundle_path: String,
    confirm_receiver_disconnect: bool,
) -> Result<Result<FirmwareVerificationResult, String>, RpcError> {
    client
        .verify_firmware_bundle(
            context::current(),
            device_key,
            bundle_path,
            confirm_receiver_disconnect,
        )
        .await
}

/// Start a hardware-signed DFU session for `device_key`.
pub async fn start_firmware_update(
    client: &AgentClient,
    device_key: String,
    bundle_path: String,
    confirm_receiver_disconnect: bool,
) -> Result<Result<DfuSessionStatus, String>, RpcError> {
    client
        .start_firmware_update(
            context::current(),
            device_key,
            bundle_path,
            confirm_receiver_disconnect,
        )
        .await
}

/// Confirm dual-bank activation on an active `0x00d1` DFU session.
pub async fn confirm_firmware_bank_switch(
    client: &AgentClient,
    session_id: String,
) -> Result<Result<DfuSessionStatus, String>, RpcError> {
    client
        .confirm_firmware_bank_switch(context::current(), session_id)
        .await
}

/// Cancel an active DFU session while in a cancellable phase.
pub async fn cancel_firmware_update(
    client: &AgentClient,
    session_id: String,
) -> Result<Result<bool, String>, RpcError> {
    client
        .cancel_firmware_update(context::current(), session_id)
        .await
}

/// Execute a bootloader recovery action (`ExitBootloader` or `ReflashBundle`).
pub async fn recover_bootloader_device(
    client: &AgentClient,
    device_key: String,
    action: BootloaderRecoveryAction,
) -> Result<Result<DfuSessionStatus, String>, RpcError> {
    client
        .recover_bootloader_device(context::current(), device_key, action)
        .await
}

/// Poll the agent's latest DFU session status, or `None` when idle.
pub async fn firmware_status(
    client: &AgentClient,
) -> Result<Option<DfuSessionStatus>, RpcError> {
    client.firmware_status(context::current()).await
}

/// Inspect `0x0003` firmware entities for one device or all connected targets.
pub struct InspectFirmware {
    pub device_key: Option<String>,
}

impl Request for InspectFirmware {
    type Answer = Result<Vec<FirmwareInventoryReport>, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        inspect_firmware(client, self.device_key.clone()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::FirmwareInspected(or_unavailable_string(outcome)));
    }
}

/// Check LVFS metadata on demand for firmware updates matching `device_key`.
pub struct CheckLvfsUpdates {
    pub device_key: String,
}

impl Request for CheckLvfsUpdates {
    type Answer = Result<Vec<LvfsUpdateCandidate>, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        check_lvfs_updates(client, self.device_key.clone()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::LvfsUpdatesChecked {
            device_key: self.device_key,
            result: or_unavailable_string(outcome),
        });
    }
}

/// Verify a local `.cab` or `.dfu` bundle and run the 10-gate DFU preflight.
pub struct VerifyFirmwareBundle {
    pub device_key: String,
    pub bundle_path: String,
    pub confirm_receiver_disconnect: bool,
}

impl Request for VerifyFirmwareBundle {
    type Answer = Result<FirmwareVerificationResult, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        verify_firmware_bundle(
            client,
            self.device_key.clone(),
            self.bundle_path.clone(),
            self.confirm_receiver_disconnect,
        )
        .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::FirmwareBundleVerified {
            device_key: self.device_key,
            result: or_unavailable_string(outcome),
        });
    }
}

/// Begin a hardware-signed DFU transfer owned by the background agent.
pub struct StartFirmwareUpdate {
    pub device_key: String,
    pub bundle_path: String,
    pub confirm_receiver_disconnect: bool,
}

impl Request for StartFirmwareUpdate {
    type Answer = Result<DfuSessionStatus, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        start_firmware_update(
            client,
            self.device_key.clone(),
            self.bundle_path.clone(),
            self.confirm_receiver_disconnect,
        )
        .await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::FirmwareUpdateStarted(or_unavailable_string(
            outcome,
        )));
    }
}

/// Confirm `0x00d1` bank-switch restart on an active DFU session.
pub struct ConfirmFirmwareBankSwitch {
    pub session_id: String,
}

impl Request for ConfirmFirmwareBankSwitch {
    type Answer = Result<DfuSessionStatus, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        confirm_firmware_bank_switch(client, self.session_id.clone()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::FirmwareBankSwitchConfirmed(
            or_unavailable_string(outcome),
        ));
    }
}

/// Cancel an active DFU session while cancellable.
pub struct CancelFirmwareUpdate {
    pub session_id: String,
}

impl Request for CancelFirmwareUpdate {
    type Answer = Result<bool, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        cancel_firmware_update(client, self.session_id.clone()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::FirmwareUpdateCancelled(or_unavailable_string(
            outcome,
        )));
    }
}

/// Recover a device currently running in bootloader mode.
pub struct RecoverBootloaderDevice {
    pub device_key: String,
    pub action: BootloaderRecoveryAction,
}

impl Request for RecoverBootloaderDevice {
    type Answer = Result<DfuSessionStatus, String>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        recover_bootloader_device(client, self.device_key.clone(), self.action.clone()).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        let _ = updates.send(GuiUpdate::BootloaderRecoveryStarted(
            or_unavailable_string(outcome),
        ));
    }
}

/// Poll the agent's latest DFU session status.
pub struct QueryFirmwareStatus;

impl Request for QueryFirmwareStatus {
    type Answer = Option<DfuSessionStatus>;

    async fn call(&self, client: &AgentClient) -> Result<Self::Answer, RpcError> {
        firmware_status(client).await
    }

    fn deliver(self, outcome: Result<Self::Answer, Unavailable>, updates: &UpdateSender) {
        if let Ok(status) = outcome {
            let _ = updates.send(GuiUpdate::FirmwareStatusLoaded(status));
        }
    }
}

/// The message from the GPUI thread to the client thread: one variant per
/// request type, so the state tests can see exactly what was sent. Every
/// request converts into it with `From`, and running it dispatches to the
/// request's own [`Request`] impl.
macro_rules! commands {
    ($($(#[$cfg:meta])* $variant:ident),* $(,)?) => {
        /// A request from the GPUI thread to the client thread. Reads carry a
        /// `oneshot` for the reply; light writes and pairing commands report
        /// through [`GuiUpdate`]; the rest are fire-and-forget.
        pub enum Command {
            $($(#[$cfg])* $variant($variant),)*
        }

        $($(#[$cfg])*
        impl From<$variant> for Command {
            fn from(request: $variant) -> Self {
                Self::$variant(request)
            }
        })*

        impl Command {
            /// Run this request over `client`, or answer it as unavailable.
            pub(super) async fn run(
                self,
                client: Option<&AgentClient>,
                updates: &UpdateSender,
            ) -> Result<(), LinkLost> {
                match self {
                    $($(#[$cfg])* Self::$variant(request) => run(request, client, updates).await,)*
                }
            }
        }
    };
}

commands! {
    SetDpi,
    SetLighting,
    SetLight,
    SetLightManualPower,
    SetSmartShift,
    SetFnLock,
    SetReportRate,
    SetPointerSpeed,
    SetSidetone,
    SetForceSensing,
    SetBacklight,
    RenameEasySwitchHost,
    ReadDpi,
    ReadSmartShift,
    ReadFnLock,
    ReadReportRate,
    ReadPointerSpeed,
    ReadSidetone,
    ReadForceSensing,
    ReadBacklight,
    ReadEasySwitchHosts,
    LoadConfig,
    ReadDisableKeys,
    SetDisableKeys,
    ReadOnboard,
    ReloadConfig,
    RequestAccessibilityPrompt,
    RetryConnection,
    StartPairing,
    PairDevice,
    CancelPairing,
    UnpairDevice,
    StartFlowPairing,
    PairFlowPeer,
    ConfirmFlowPairing,
    CancelFlowPairing,
    StopFlowPairing,
    FlowSwitchToPeer,
    FlowWakePeer,
    FlowAutoDetectChannels,
    FlowCancelTransfer,
    PreviewHudOverlay,
    PreviewCustomToast,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    PreviewTrayFlyout,
    ResetHardwareRemaps,
    ReadHardwareTelemetry,
    ResetHardwareTelemetry,
    SetHotkeyRecording,
    FactoryResetHardware,
    ResumeFromPanic,
    ReadPersistentRemaps,
    ResetPersistentRemaps,
    OpenActionsRingPreview,
    QueryActionRingHotkeyConflict,
    ReadCrown,
    SetCrownMode,
    ReadTouchpad,
    SetTouchpad,
    RunSmartAction,
    StopSmartActions,
    QuerySmartActionStatus,
    QueryCrownPluginServerStatus,
    PreviewBatteryNotice,
    ReadSolarStatus,
    TriggerSolarLightCheck,
    ReadButtonSwap,
    SetButtonSwap,
    ReadOsLayout,
    SyncOsLayoutToHost,
    InspectFirmware,
    CheckLvfsUpdates,
    VerifyFirmwareBundle,
    StartFirmwareUpdate,
    ConfirmFirmwareBankSwitch,
    CancelFirmwareUpdate,
    RecoverBootloaderDevice,
    QueryFirmwareStatus,
    #[cfg(all(target_os = "macos", debug_assertions))]
    PollEventMonitor,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_command_the_agent_never_received_fails_the_window_out_of_waiting() {
        let (updates, mut received) = mpsc::unbounded_channel();

        StartPairing {
            selector: ReceiverSelector::First,
        }
        .deliver(Err(Unavailable), &updates);

        assert!(matches!(
            received.try_recv(),
            Ok(GuiUpdate::PairingUndeliverable(
                PairingFailure::AgentRestarted
            ))
        ));
    }

    #[test]
    fn an_accepted_pairing_command_reports_nothing() {
        // Progress arrives in the observed state; a local "accepted" would
        // only race it.
        let (updates, mut received) = mpsc::unbounded_channel();

        PairDevice { address: [0; 6] }.deliver(Ok(Ok(())), &updates);

        assert!(received.try_recv().is_err());
    }

    #[test]
    fn a_cancel_that_found_no_agent_releases_the_local_wait_with_an_error() {
        let (updates, mut received) = mpsc::unbounded_channel();

        CancelPairing.deliver(Err(Unavailable), &updates);

        assert!(matches!(
            received.try_recv(),
            Ok(GuiUpdate::PairingUndeliverable(
                PairingFailure::AgentRestarted
            ))
        ));
    }

    #[test]
    fn a_completed_cancel_acknowledges_even_without_a_snapshot_change() {
        let (updates, mut received) = mpsc::unbounded_channel();
        CancelPairing.deliver(Ok(Ok(())), &updates);
        assert!(matches!(
            received.try_recv(),
            Ok(GuiUpdate::PairingCancelled)
        ));
    }

    #[test]
    fn a_reload_that_never_reached_the_agent_is_not_a_verdict() {
        let (updates, mut received) = mpsc::unbounded_channel();

        ReloadConfig::default().deliver(Err(Unavailable), &updates);
        LoadConfig.deliver(Err(Unavailable), &updates);

        assert!(received.try_recv().is_err());
    }
}
