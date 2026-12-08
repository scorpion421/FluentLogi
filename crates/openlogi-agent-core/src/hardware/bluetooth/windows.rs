//! Windows WinRT implementation of native Bluetooth discovery, custom in-app
//! pairing, and direct Bluetooth unpairing.

use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use openlogi_core::hid::{PairingError, PasskeyMethod};
use openlogi_hid::{PairingCommand, PairingEvent};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DevicePairingKinds,
    DevicePairingProtectionLevel, DevicePairingRequestedEventArgs, DevicePairingResultStatus,
    DeviceUnpairingResultStatus, DeviceWatcher,
};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::core::{GUID, HSTRING, Interface, Ref};
use windows_collections::{IIterable, IMapView};

use super::{
    DiscoveryAccumulator, mac_to_u64, parse_mac_address, pnp_id_matches_bluetooth_vid_pid,
};

/// Upper bound on an interactive Bluetooth discovery and pairing session.
const BLUETOOTH_SESSION_TIMEOUT: Duration = Duration::from_secs(60);

/// AQS filter for paired Bluetooth LE and Classic Bluetooth AssociationEndpoints.
const PAIRED_BLUETOOTH_AEP_AQS: &str = "(System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\" OR System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\") AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True";

/// AQS filter for unpaired Bluetooth LE and Classic Bluetooth AssociationEndpoints.
const UNPAIRED_BLUETOOTH_AEP_AQS: &str = "(System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\" OR System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\") AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#False";

const CLASSIC_BT_PROTOCOL_ID: &str = "{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}";

fn hstring_iterable(props: &[&str]) -> IIterable<HSTRING> {
    let items: Vec<HSTRING> = props.iter().map(|s| HSTRING::from(*s)).collect();
    IIterable::from(items)
}

fn prop_string(
    props: &IMapView<HSTRING, windows::core::IInspectable>,
    key: &str,
) -> Option<String> {
    let key = HSTRING::from(key);
    if !props.HasKey(&key).ok()? {
        return None;
    }
    let inspectable = props.Lookup(&key).ok()?;
    let pv: IPropertyValue = inspectable.cast().ok()?;
    pv.GetString().ok().map(|s| s.to_string())
}

fn prop_bool(props: &IMapView<HSTRING, windows::core::IInspectable>, key: &str) -> Option<bool> {
    let key = HSTRING::from(key);
    if !props.HasKey(&key).ok()? {
        return None;
    }
    let inspectable = props.Lookup(&key).ok()?;
    let pv: IPropertyValue = inspectable.cast().ok()?;
    pv.GetBoolean().ok()
}

fn prop_guid(props: &IMapView<HSTRING, windows::core::IInspectable>, key: &str) -> Option<GUID> {
    let key = HSTRING::from(key);
    if !props.HasKey(&key).ok()? {
        return None;
    }
    let inspectable = props.Lookup(&key).ok()?;
    let pv: IPropertyValue = inspectable.cast().ok()?;
    pv.GetGuid().ok()
}

/// Ensure the machine has at least one powered-on Bluetooth radio.
async fn check_bluetooth_radio_ready() -> Result<(), PairingError> {
    let radios = Radio::GetRadiosAsync()
        .map_err(|e| PairingError::BluetoothUnavailable(e.message()))?
        .await
        .map_err(|e| PairingError::BluetoothUnavailable(e.message()))?;

    let mut found_bluetooth = false;
    let mut any_on = false;
    for radio in radios {
        if radio.Kind().ok() == Some(RadioKind::Bluetooth) {
            found_bluetooth = true;
            if radio.State().ok() == Some(RadioState::On) {
                any_on = true;
                break;
            }
        }
    }
    if !found_bluetooth {
        return Err(PairingError::BluetoothUnavailable(
            "No Bluetooth adapter was found on this computer.".to_string(),
        ));
    }
    if !any_on {
        return Err(PairingError::BluetoothUnavailable(
            "Bluetooth is turned off. Turn on Bluetooth in Windows and try again.".to_string(),
        ));
    }
    Ok(())
}

/// Snapshot currently paired Bluetooth MAC addresses so discovery skips them.
async fn collect_paired_bluetooth_addresses() -> HashSet<[u8; 6]> {
    let mut paired = HashSet::new();
    let props = hstring_iterable(&["System.Devices.Aep.DeviceAddress"]);
    let Ok(op) = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(PAIRED_BLUETOOTH_AEP_AQS),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    ) else {
        return paired;
    };
    let Ok(collection) = op.await else {
        return paired;
    };
    for info in collection {
        if let Ok(map) = info.Properties()
            && let Some(raw_addr) = prop_string(&map, "System.Devices.Aep.DeviceAddress")
            && let Some(mac) = parse_mac_address(&raw_addr)
        {
            paired.insert(mac);
        }
    }
    paired
}

struct ActiveWatchers {
    ble: BluetoothLEAdvertisementWatcher,
    aep: Option<DeviceWatcher>,
}

impl ActiveWatchers {
    fn stop(&self) {
        let _ = self.ble.Stop();
        if let Some(aep) = &self.aep {
            let _ = aep.Stop();
        }
    }
}

impl Drop for ActiveWatchers {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start_discovery_watchers(
    accumulator: Arc<StdMutex<DiscoveryAccumulator>>,
    events: mpsc::UnboundedSender<PairingEvent>,
) -> Result<ActiveWatchers, PairingError> {
    let ble = BluetoothLEAdvertisementWatcher::new()
        .map_err(|e| PairingError::BluetoothUnavailable(e.message()))?;
    ble.SetScanningMode(BluetoothLEScanningMode::Active)
        .map_err(|e| PairingError::BluetoothUnavailable(e.message()))?;

    let acc_ble = Arc::clone(&accumulator);
    let events_ble = events.clone();
    ble.Received(&TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(
        move |_, args: Ref<'_, BluetoothLEAdvertisementReceivedEventArgs>| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let bt_address = args.BluetoothAddress().unwrap_or(0);
            let Ok(adv) = args.Advertisement() else {
                return Ok(());
            };
            let local_name = adv
                .LocalName()
                .map_or_else(|_| String::new(), |s| s.to_string());
            let mut company_ids = Vec::new();
            if let Ok(mfg_list) = adv.ManufacturerData() {
                for mfg in mfg_list {
                    if let Ok(id) = mfg.CompanyId() {
                        company_ids.push(id);
                    }
                }
            }
            let mut service_data1s = Vec::new();
            if let Ok(uuids) = adv.ServiceUuids() {
                for guid in uuids {
                    service_data1s.push(guid.data1);
                }
            }
            let found = {
                let Ok(mut acc) = acc_ble.lock() else {
                    return Ok(());
                };
                acc.observe_ble(bt_address, &local_name, &company_ids, &service_data1s)
            };
            if let Some(device) = found {
                debug!(name = %device.name, "discovered Bluetooth LE peripheral");
                let _ = events_ble.send(PairingEvent::DeviceFound(device));
            }
            Ok(())
        },
    ))
    .map_err(|e| PairingError::BluetoothUnavailable(e.message()))?;

    let aep = start_aep_watcher(accumulator, events);
    ble.Start()
        .map_err(|e| PairingError::BluetoothUnavailable(e.message()))?;

    Ok(ActiveWatchers { ble, aep })
}

fn start_aep_watcher(
    accumulator: Arc<StdMutex<DiscoveryAccumulator>>,
    events: mpsc::UnboundedSender<PairingEvent>,
) -> Option<DeviceWatcher> {
    let props = hstring_iterable(&[
        "System.Devices.Aep.DeviceAddress",
        "System.Devices.Aep.CanPair",
        "System.Devices.Aep.ProtocolId",
    ]);
    let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(UNPAIRED_BLUETOOTH_AEP_AQS),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )
    .ok()?;

    let acc_added = Arc::clone(&accumulator);
    let events_added = events.clone();
    let _ = watcher.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(
        move |_, info: Ref<'_, DeviceInformation>| {
            let Some(info) = info.as_ref() else {
                return Ok(());
            };
            let Ok(id) = info.Id() else {
                return Ok(());
            };
            let name = info
                .Name()
                .map_or_else(|_| String::new(), |s| s.to_string());
            let Ok(map) = info.Properties() else {
                return Ok(());
            };
            let Some(raw_addr) = prop_string(&map, "System.Devices.Aep.DeviceAddress") else {
                return Ok(());
            };
            let Some(mac) = parse_mac_address(&raw_addr) else {
                return Ok(());
            };
            let can_pair = prop_bool(&map, "System.Devices.Aep.CanPair").unwrap_or(true);
            let is_classic = prop_guid(&map, "System.Devices.Aep.ProtocolId")
                .is_some_and(|g| format!("{{{g:?}}}").eq_ignore_ascii_case(CLASSIC_BT_PROTOCOL_ID))
                || prop_string(&map, "System.Devices.Aep.ProtocolId")
                    .is_some_and(|p| p.eq_ignore_ascii_case(CLASSIC_BT_PROTOCOL_ID));
            let found = {
                let Ok(mut acc) = acc_added.lock() else {
                    return Ok(());
                };
                acc.observe_aep(mac, id.to_string(), &name, is_classic, can_pair)
            };
            if let Some(device) = found {
                debug!(name = %device.name, is_classic, "discovered Bluetooth AEP peripheral");
                let _ = events_added.send(PairingEvent::DeviceFound(device));
            }
            Ok(())
        },
    ));

    let acc_updated = accumulator;
    let events_updated = events;
    let _ = watcher.Updated(
        &TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(
            move |_, update: Ref<'_, DeviceInformationUpdate>| {
                let Some(update) = update.as_ref() else {
                    return Ok(());
                };
                let Ok(id) = update.Id() else {
                    return Ok(());
                };
                let Ok(map) = update.Properties() else {
                    return Ok(());
                };
                let Some(raw_addr) = prop_string(&map, "System.Devices.Aep.DeviceAddress") else {
                    return Ok(());
                };
                let Some(mac) = parse_mac_address(&raw_addr) else {
                    return Ok(());
                };
                let name = prop_string(&map, "System.ItemNameDisplay").unwrap_or_default();
                let can_pair = prop_bool(&map, "System.Devices.Aep.CanPair").unwrap_or(true);
                let found = {
                    let Ok(mut acc) = acc_updated.lock() else {
                        return Ok(());
                    };
                    acc.observe_aep(mac, id.to_string(), &name, false, can_pair)
                };
                if let Some(device) = found {
                    let _ = events_updated.send(PairingEvent::DeviceFound(device));
                }
                Ok(())
            },
        ),
    );

    if let Err(error) = watcher.Start() {
        warn!(%error, "could not start Bluetooth AEP watcher; continuing with BLE scan only");
        return None;
    }
    Some(watcher)
}

async fn resolve_device_information(
    bt_address: u64,
    aep_id: Option<&str>,
    is_classic: bool,
) -> Result<DeviceInformation, PairingError> {
    if !is_classic
        && bt_address != 0
        && let Ok(op) = BluetoothLEDevice::FromBluetoothAddressAsync(bt_address)
        && let Ok(ble_dev) = op.await
        && let Ok(info) = ble_dev.DeviceInformation()
    {
        return Ok(info);
    }
    if let Some(id) = aep_id {
        let empty = hstring_iterable(&[]);
        if let Ok(op) = DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
            &HSTRING::from(id),
            &empty,
            DeviceInformationKind::AssociationEndpoint,
        ) && let Ok(info) = op.await
        {
            return Ok(info);
        }
    }
    if bt_address != 0
        && let Ok(op) = BluetoothDevice::FromBluetoothAddressAsync(bt_address)
        && let Ok(classic_dev) = op.await
        && let Ok(info) = classic_dev.DeviceInformation()
    {
        return Ok(info);
    }
    Err(PairingError::Hid(
        "could not open selected Bluetooth device for pairing".to_string(),
    ))
}

async fn pair_device_in_app(
    dev_info: DeviceInformation,
    commands: &mut mpsc::UnboundedReceiver<PairingCommand>,
    events: &mpsc::UnboundedSender<PairingEvent>,
) -> Result<(), PairingError> {
    let pairing = dev_info
        .Pairing()
        .map_err(|e| PairingError::Hid(e.message()))?;
    if pairing.IsPaired().unwrap_or(false) {
        let _ = events.send(PairingEvent::Paired { slot: 0 });
        return Ok(());
    }
    let custom = pairing
        .Custom()
        .map_err(|e| PairingError::Hid(e.message()))?;
    let ceremonies = DevicePairingKinds::ConfirmOnly
        | DevicePairingKinds::DisplayPin
        | DevicePairingKinds::ProvidePin
        | DevicePairingKinds::ConfirmPinMatch;

    let events_cb = events.clone();
    let token = custom
        .PairingRequested(&TypedEventHandler::<
            windows::Devices::Enumeration::DeviceInformationCustomPairing,
            DevicePairingRequestedEventArgs,
        >::new(
            move |_, args: Ref<'_, DevicePairingRequestedEventArgs>| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                match args.PairingKind()? {
                    DevicePairingKinds::DisplayPin | DevicePairingKinds::ConfirmPinMatch => {
                        let deferral = args.GetDeferral()?;
                        let pin = args.Pin().map_or_else(|_| String::new(), |s| s.to_string());
                        if !pin.is_empty() {
                            let _ =
                                events_cb.send(PairingEvent::Passkey(PasskeyMethod::Keyboard(pin)));
                        }
                        args.Accept()?;
                        deferral.Complete()?;
                    }
                    DevicePairingKinds::ProvidePin => {
                        args.AcceptWithPin(&HSTRING::from("0000"))?;
                    }
                    _ => {
                        args.Accept()?;
                    }
                }
                Ok(())
            },
        ))
        .map_err(|e| PairingError::Hid(e.message()))?;

    let pair_op = custom
        .PairWithProtectionLevelAsync(ceremonies, DevicePairingProtectionLevel::Default)
        .map_err(|e| {
            let _ = custom.RemovePairingRequested(token);
            PairingError::Hid(e.message())
        })?;

    let pair_result = tokio::select! {
        res = pair_op => Some(res),
        cmd = commands.recv() => match cmd {
            Some(PairingCommand::Cancel) | None => None,
            Some(PairingCommand::Pair(_)) => Some(Err(windows::core::Error::empty())),
        },
    };
    let _ = custom.RemovePairingRequested(token);

    let Some(pair_result) = pair_result else {
        return Err(PairingError::Cancelled);
    };
    let result = pair_result.map_err(|e| PairingError::Hid(e.message()))?;
    let status = result
        .Status()
        .map_err(|e| PairingError::Hid(e.message()))?;

    match status {
        DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired => {
            info!("Windows Bluetooth pairing succeeded");
            let _ = events.send(PairingEvent::Paired { slot: 0 });
            Ok(())
        }
        DevicePairingResultStatus::AuthenticationTimeout => Err(PairingError::Timeout),
        DevicePairingResultStatus::PairingCanceled
        | DevicePairingResultStatus::RejectedByHandler => Err(PairingError::Cancelled),
        DevicePairingResultStatus::AccessDenied | DevicePairingResultStatus::HardwareFailure => {
            Err(PairingError::BluetoothUnavailable(format!(
                "Windows Bluetooth adapter rejected pairing ({status:?})"
            )))
        }
        other => Err(PairingError::Hid(format!(
            "Windows Bluetooth pairing failed ({other:?})"
        ))),
    }
}

pub(super) async fn run_pairing(
    mut commands: mpsc::UnboundedReceiver<PairingCommand>,
    events: mpsc::UnboundedSender<PairingEvent>,
) -> Result<(), PairingError> {
    check_bluetooth_radio_ready().await?;
    let already_paired = collect_paired_bluetooth_addresses().await;
    let accumulator = Arc::new(StdMutex::new(DiscoveryAccumulator::new(already_paired)));

    let watchers = start_discovery_watchers(Arc::clone(&accumulator), events.clone())?;
    let _ = events.send(PairingEvent::Searching);

    let deadline = tokio::time::sleep(BLUETOOTH_SESSION_TIMEOUT);
    tokio::pin!(deadline);

    let selected = tokio::select! {
        () = &mut deadline => {
            watchers.stop();
            return Err(PairingError::Timeout);
        }
        cmd = commands.recv() => match cmd {
            Some(PairingCommand::Pair(device)) => {
                watchers.stop();
                device
            }
            Some(PairingCommand::Cancel) | None => {
                watchers.stop();
                return Err(PairingError::Cancelled);
            }
        }
    };
    drop(watchers);

    let (bt_address, aep_id, is_classic) = {
        let acc = accumulator
            .lock()
            .map_err(|_| PairingError::Hid("Bluetooth discovery lock poisoned".to_string()))?;
        acc.get(selected.address).map_or_else(
            || (mac_to_u64(selected.address), None, false),
            |cand| (cand.bt_address, cand.aep_id.clone(), cand.is_classic),
        )
    };

    let dev_info = resolve_device_information(bt_address, aep_id.as_deref(), is_classic).await?;
    tokio::time::timeout(
        BLUETOOTH_SESSION_TIMEOUT,
        pair_device_in_app(dev_info, &mut commands, &events),
    )
    .await
    .map_err(|_| PairingError::Timeout)?
}

/// Unpair any Windows paired Bluetooth AssociationEndpoint sharing a PnP
/// `ContainerId` with a Bluetooth HID/GATT node matching `(vendor_id, product_id)`.
///
/// Runs inside `spawn_blocking` so non-`Send` WinRT collection handles never
/// cross Tokio `.await` suspension points in the tarpc IPC server.
pub(super) async fn unpair_direct(vendor_id: u16, product_id: u16) -> Result<(), PairingError> {
    tokio::task::spawn_blocking(move || unpair_direct_sync(vendor_id, product_id))
        .await
        .map_err(|e| PairingError::Hid(format!("Bluetooth unpair worker panicked: {e}")))?
}

fn unpair_direct_sync(vendor_id: u16, product_id: u16) -> Result<(), PairingError> {
    let container_props = hstring_iterable(&["System.Devices.ContainerId"]);
    let devices = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::new(),
        &container_props,
        DeviceInformationKind::Device,
    )
    .map_err(|e| PairingError::Hid(e.message()))?
    .join()
    .map_err(|e| PairingError::Hid(e.message()))?;

    let mut container_ids = HashSet::new();
    for dev in devices {
        let Ok(id) = dev.Id() else {
            continue;
        };
        if !pnp_id_matches_bluetooth_vid_pid(&id.to_string(), vendor_id, product_id) {
            continue;
        }
        if let Ok(map) = dev.Properties()
            && let Some(guid) = prop_guid(&map, "System.Devices.ContainerId")
        {
            container_ids.insert(guid);
        }
    }

    if container_ids.is_empty() {
        debug!(
            vendor_id = format_args!("{vendor_id:04x}"),
            product_id = format_args!("{product_id:04x}"),
            "no paired Windows Bluetooth PnP container found; treating as already unpaired"
        );
        return Ok(());
    }

    let aep_props = hstring_iterable(&["System.Devices.Aep.ContainerId"]);
    let aeps = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(PAIRED_BLUETOOTH_AEP_AQS),
        &aep_props,
        DeviceInformationKind::AssociationEndpoint,
    )
    .map_err(|e| PairingError::Hid(e.message()))?
    .join()
    .map_err(|e| PairingError::Hid(e.message()))?;

    let mut unpaired_any = false;
    for aep in aeps {
        let Ok(map) = aep.Properties() else {
            continue;
        };
        let Some(container) = prop_guid(&map, "System.Devices.Aep.ContainerId") else {
            continue;
        };
        if !container_ids.contains(&container) {
            continue;
        }
        let name = aep.Name().map_or_else(|_| String::new(), |s| s.to_string());
        let pairing = aep.Pairing().map_err(|e| PairingError::Hid(e.message()))?;
        let result = pairing
            .UnpairAsync()
            .map_err(|e| PairingError::Hid(e.message()))?
            .join()
            .map_err(|e| PairingError::Hid(e.message()))?;
        let status = result
            .Status()
            .map_err(|e| PairingError::Hid(e.message()))?;
        match status {
            DeviceUnpairingResultStatus::Unpaired
            | DeviceUnpairingResultStatus::AlreadyUnpaired => {
                info!(name = %name, ?status, "Windows Bluetooth device unpaired");
                unpaired_any = true;
            }
            DeviceUnpairingResultStatus::AccessDenied => {
                return Err(PairingError::BluetoothUnavailable(
                    "Windows denied permission to unpair this Bluetooth device.".to_string(),
                ));
            }
            other => {
                return Err(PairingError::Hid(format!(
                    "Windows Bluetooth unpair failed ({other:?})"
                )));
            }
        }
    }

    if !unpaired_any {
        debug!(
            vendor_id = format_args!("{vendor_id:04x}"),
            product_id = format_args!("{product_id:04x}"),
            "matching container had no paired Bluetooth AEP; treating as already unpaired"
        );
    }
    Ok(())
}
