//! The lock-key indicator: which lock-key changes the agent shows, and in
//! which language.

use std::sync::Arc;

use openlogi_core::config::Config;
use openlogi_core::device::LockKey;
use openlogi_ipc::{LockKeyChange, LockKeyObservation};

use crate::observable::ObservableState;
use crate::orchestrator::Orchestrator;

const CAPS_ON: LockKeyChange = LockKeyChange {
    key: LockKey::CapsLock,
    engaged: true,
};
const CAPS_OFF: LockKeyChange = LockKeyChange {
    key: LockKey::CapsLock,
    engaged: false,
};

fn wired(config: Config) -> (Orchestrator, Arc<ObservableState>) {
    let observable = Arc::new(ObservableState::new("test".to_owned()));
    (
        Orchestrator::new(config, Arc::clone(&observable)),
        observable,
    )
}

async fn indicator(observable: &ObservableState) -> LockKeyObservation {
    observable.lock_keys().observe(0).await
}

#[tokio::test]
async fn a_lock_key_shows_in_the_configured_language() {
    let mut config = Config::default();
    config.app_settings.language = Some("ja".to_owned());
    let (mut orch, observable) = wired(config);

    orch.announce_lock_key(CAPS_OFF);

    let shown = indicator(&observable).await;
    assert_eq!(shown.shown, Some(CAPS_OFF));
    assert_eq!(shown.language.as_deref(), Some("ja"));
}

#[tokio::test]
async fn nothing_shows_with_the_indicator_turned_off() {
    let mut config = Config::default();
    config.app_settings.lock_key_notifications = false;
    let (mut orch, observable) = wired(config);

    orch.announce_lock_key(CAPS_ON);

    let current = indicator(&observable).await;
    assert_eq!(current.shown, None);
    assert_eq!(current.generation, 1, "the cell never moved");
}

#[tokio::test]
async fn num_and_scroll_lock_show_only_where_the_platform_gives_them_meaning() {
    for key in [LockKey::NumLock, LockKey::ScrollLock] {
        let (mut orch, observable) = wired(Config::default());
        let change = LockKeyChange { key, engaged: true };

        orch.announce_lock_key(change);

        let shown = indicator(&observable).await.shown;
        if cfg!(target_os = "macos") {
            assert_eq!(shown, None, "{key:?} has no meaning on macOS");
        } else {
            assert_eq!(shown, Some(change));
        }
    }
}

#[tokio::test]
async fn turning_the_indicator_on_again_shows_the_next_change() {
    let mut config = Config::default();
    config.app_settings.lock_key_notifications = false;
    let (mut orch, observable) = wired(config.clone());
    orch.announce_lock_key(CAPS_ON);

    config.app_settings.lock_key_notifications = true;
    orch.replace_config(config);
    orch.announce_lock_key(CAPS_OFF);

    assert_eq!(indicator(&observable).await.shown, Some(CAPS_OFF));
}

#[tokio::test]
async fn legacy_keyboard_lock_key_fallback_announces_when_no_4220_keyboard_broadcasted_recently() {
    use std::time::{Duration, Instant};

    use openlogi_core::device::{Capabilities, DeviceKind};
    use openlogi_hid::DeviceRoute;

    use crate::orchestrator::AgentDevice;

    let (mut orch, observable) = wired(Config::default());
    let now = Instant::now();

    // 1. No legacy keyboard online -> OS hook lock-key fallback stays quiet.
    orch.observe_os_lock_key_fallback(LockKey::CapsLock, true, now);
    assert_eq!(indicator(&observable).await.shown, None);

    // 2. Online HID++ 2.0 keyboard WITH `lock_key_state` (`0x4220`) does NOT trigger
    // legacy OS fallback on its own.
    orch.devices.push(AgentDevice {
        config_key: "mx-keys".into(),
        model_key: "mx-keys".into(),
        route: Some(DeviceRoute::Bolt {
            receiver_uid: "AA00".into(),
            slot: 1,
        }),
        slot: 1,
        serial: None,
        unit_id: [0; 4],
        capabilities: Some(Capabilities::default()),
        kind: DeviceKind::Keyboard,
        light_capabilities: None,
        online: true,
        settings_revision: 0,
        codename: None,
        battery: None,
        hidpp10: false,
        wpid: None,
        divertable_cids: Vec::new(),
        is_legacy_usb_hid: false,
    });
    orch.observe_os_lock_key_fallback(LockKey::CapsLock, true, now);
    assert_eq!(indicator(&observable).await.shown, None);

    // 3. Add an online HID++ 1.0 Logitech keyboard (`K800`): OS fallback announces CapsLock!
    orch.devices.push(AgentDevice {
        config_key: "k800".into(),
        model_key: "k800".into(),
        route: Some(DeviceRoute::Unifying {
            receiver_uid: "BB11".into(),
            slot: 2,
        }),
        slot: 2,
        serial: None,
        unit_id: [0; 4],
        capabilities: None,
        kind: DeviceKind::Keyboard,
        light_capabilities: None,
        online: true,
        settings_revision: 0,
        codename: None,
        battery: None,
        hidpp10: true,
        wpid: Some(0x2010),
        divertable_cids: Vec::new(),
        is_legacy_usb_hid: false,
    });
    orch.observe_os_lock_key_fallback(LockKey::CapsLock, true, now);
    assert_eq!(indicator(&observable).await.shown, Some(CAPS_ON));

    // 4. When a native `0x4220` broadcast arrives, fallback is suppressed for 250 ms
    // so dual-keyboard setups never double-announce, then re-enables past 250 ms.
    orch.announce_lock_key(CAPS_OFF);
    let after_native = observable.lock_keys().observe(0).await;
    assert_eq!(after_native.shown, Some(CAPS_OFF));

    let suppressed_at = Instant::now() + Duration::from_millis(50);
    orch.observe_os_lock_key_fallback(LockKey::CapsLock, true, suppressed_at);
    let check_suppressed = observable.lock_keys().observe(0).await;
    assert_eq!(
        check_suppressed.generation, after_native.generation,
        "OS fallback within 250 ms of 0x4220 broadcast must be suppressed"
    );

    let after_window = Instant::now() + Duration::from_millis(300);
    orch.observe_os_lock_key_fallback(LockKey::CapsLock, true, after_window);
    let check_allowed = observable.lock_keys().observe(0).await;
    assert_eq!(check_allowed.shown, Some(CAPS_ON));
    assert_ne!(check_allowed.generation, after_native.generation);

    // 5. Bug 7B: Dual-keyboard race in the reverse order (OS hook fallback observes
    // CapsLock=false first, then wireless `0x4220` arrives < 250 ms later with the
    // identical CapsLock=false) must NOT double-announce!
    let os_first_at = Instant::now() + Duration::from_millis(700);
    assert!(orch.observe_os_lock_key_fallback(LockKey::CapsLock, false, os_first_at));
    let after_os_first = observable.lock_keys().observe(0).await;
    assert_eq!(after_os_first.shown, Some(CAPS_OFF));

    // Delayed wireless 0x4220 packet for the exact same state arrives within 250 ms:
    orch.announce_lock_key(CAPS_OFF);
    let after_late_4220 = observable.lock_keys().observe(0).await;
    assert_eq!(
        after_late_4220.generation, after_os_first.generation,
        "late 0x4220 packet after OS hook fallback must not re-flash the OSD"
    );
}
