//! A real peer endpoint drives a generation over loopback QUIC.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use openlogi_core::config::{FlowConfig, FlowConfigParts, FlowPeer, FlowPublicKey};
use openlogi_core::device::DeviceKind;
use openlogi_flow::clipboard::{
    ClipboardFileSource, ClipboardProvider, MAX_CHUNK_DATA_LEN, MemoryClipboard,
};
use openlogi_flow::frame::{Envelope, FrameKind, InboundRole};
use openlogi_flow::generated as proto;
use openlogi_flow::transport::{
    FlowConnection, FlowEndpoint, MachineIdentity, NotificationEvent, PeerTrust, message_envelope,
};
use openlogi_ipc::FlowLinkState;
use tokio::sync::watch;

use super::{Binding, FlowRuntime, FlowStart, hello, hello_with_clipboard};
use crate::flow::devices::InventoryDevice;
use crate::flow::test_support::{
    KEYBOARD, config_with_key, configured, no_hardware, peer as test_peer_name, record,
    unit_identity,
};
use crate::observable::ObservableState;

const WAIT: Duration = Duration::from_secs(5);

fn loopback() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

/// The keyboard as this host sees it.
fn inventory(online: bool) -> Arc<[InventoryDevice]> {
    Arc::from([record(KEYBOARD, DeviceKind::Keyboard, 0x0b, online)])
}

fn request(transfer_id: u64) -> Envelope {
    let mut request = proto::HandoffRequest {
        transfer_id,
        devices: vec![unit_identity(0x0b)],
        ..Default::default()
    };
    let entry = request.entry.get_or_insert_default();
    entry.side = proto::Side::Left.into();
    entry.t = 0.5;
    message_envelope(FrameKind::HandoffRequest, &request).expect("encode the request")
}

async fn call(connection: &FlowConnection, transfer_id: u64) -> proto::HandoffAccept {
    let response = tokio::time::timeout(WAIT, connection.call(request(transfer_id)))
        .await
        .expect("the response arrives in time")
        .expect("the call succeeds");
    assert_eq!(response.kind, FrameKind::HandoffAccept);
    response
        .decode(InboundRole::Notification)
        .expect("decode the accept")
}

/// Skip the whole-state notifications until a handoff result arrives.
async fn next_result(connection: &FlowConnection) -> proto::HandoffResult {
    loop {
        let event = tokio::time::timeout(WAIT, connection.accept_notification())
            .await
            .expect("a notification arrives in time")
            .expect("the connection stays open");
        if let NotificationEvent::Notification(envelope) = event
            && envelope.kind == FrameKind::HandoffResult
        {
            return envelope
                .decode(InboundRole::Notification)
                .expect("decode the result");
        }
    }
}

async fn wait_for_link(observable: &ObservableState, state: FlowLinkState) {
    let mut observations = observable.subscribe();
    tokio::time::timeout(WAIT, async {
        loop {
            let reached = observable
                .snapshot()
                .flow
                .peers
                .first()
                .is_some_and(|peer| peer.state == state);
            if reached {
                return;
            }
            observations.changed().await.expect("the observable lives");
        }
    })
    .await
    .expect("the link state is published in time");
}

#[tokio::test]
async fn a_peer_hands_a_keyboard_to_this_host() {
    let local = MachineIdentity::generate().expect("local identity");
    let local_key = local.public_key();
    let remote = MachineIdentity::generate().expect("peer identity");
    let remote_key = remote.public_key();
    let config = config_with_key(
        FlowPublicKey::from_bytes(*remote_key.as_bytes()),
        vec![configured(KEYBOARD, Some(1))],
    );
    let (inventory_tx, inventory_rx) = watch::channel(inventory(false));
    let observable = Arc::new(ObservableState::new("test".to_owned()));
    let (_device_io, hardware) = no_hardware();
    let runtime = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(config),
            inventory: inventory_rx,
            observable: Arc::clone(&observable),
            hardware,
        },
        Binding {
            identity: local,
            address: loopback(),
            mdns: false,
            // No pointer, as on Wayland or a headless host: receiving must
            // not depend on it.
            probe: false,
            clipboard: Arc::new(MemoryClipboard::new()),
        },
    )
    .expect("start the runtime");
    let snapshot = observable.snapshot().flow;
    assert!(snapshot.enabled);
    assert_eq!(snapshot.peers.len(), 1);
    assert_eq!(snapshot.peers[0].state, FlowLinkState::Lost);

    let peer = FlowEndpoint::bind(
        loopback(),
        remote,
        PeerTrust::pinned([local_key]),
        hello(remote_key),
    )
    .expect("bind the peer");
    let connection = tokio::time::timeout(WAIT, peer.connect(runtime.local_addr()))
        .await
        .expect("connect in time")
        .expect("connect");
    wait_for_link(&observable, FlowLinkState::Connected).await;

    let accept = call(&connection, 41).await;
    assert_eq!(accept.transfer_id, 41);
    assert!(accept.arm_timeout_ms > 0);

    inventory_tx.send_replace(inventory(true));
    let result = next_result(&connection).await;
    assert_eq!(result.transfer_id, 41);
    assert_eq!(result.outcome, proto::HandoffOutcome::Arrived);

    // A retried request replays the result instead of arming again.
    let replay = call(&connection, 41).await;
    assert_eq!(replay.arm_timeout_ms, 0);
    assert_eq!(next_result(&connection).await.outcome, result.outcome);

    runtime.stop().await;
    tokio::time::timeout(WAIT, connection.accept_notification())
        .await
        .expect("the close is seen in time")
        .expect_err("stopping closes the connection");
}

async fn wait_for_clipboard<F>(clip: &MemoryClipboard, mut predicate: F)
where
    F: FnMut(&openlogi_flow::clipboard::ClipboardSnapshot) -> bool,
{
    tokio::time::timeout(WAIT, async {
        loop {
            if predicate(&clip.snapshot()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("clipboard state converged in time");
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end loopback mTLS QUIC test verifies text, PNG, multi-chunk files, and echo suppression"
)]
async fn clipboard_sync_transfers_text_png_and_multichunk_files_without_echo() {
    let id_a = MachineIdentity::generate().expect("host A identity");
    let key_a = id_a.public_key();
    let id_b = MachineIdentity::generate().expect("host B identity");
    let key_b = id_b.public_key();

    let clip_a = Arc::new(MemoryClipboard::new());
    let staging = tempfile::tempdir().expect("staging tempdir");
    let clip_b = Arc::new(MemoryClipboard::with_staging_root(
        staging.path().to_path_buf(),
    ));

    let mut cfg_a = config_with_key(
        FlowPublicKey::from_bytes(*key_b.as_bytes()),
        vec![configured(KEYBOARD, Some(1))],
    );
    cfg_a.clipboard_sync = true;
    let (_inv_a_tx, inv_a_rx) = watch::channel(inventory(true));
    let obs_a = Arc::new(ObservableState::new("host-a".to_owned()));
    let (_io_a, hw_a) = no_hardware();
    let runtime_a = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_a),
            inventory: inv_a_rx,
            observable: Arc::clone(&obs_a),
            hardware: hw_a,
        },
        Binding {
            identity: id_a,
            address: loopback(),
            mdns: false,
            probe: false,
            clipboard: Arc::clone(&clip_a) as Arc<dyn openlogi_flow::clipboard::ClipboardProvider>,
        },
    )
    .expect("start runtime A");
    let addr_a = runtime_a.local_addr();

    let cfg_b = FlowConfig::try_from(FlowConfigParts {
        enabled: true,
        require_modifier: false,
        clipboard_sync: true,
        peers: vec![FlowPeer {
            name: test_peer_name(),
            public_key: FlowPublicKey::from_bytes(*key_a.as_bytes()),
            addresses: vec![addr_a.to_string()],
        }],
        layout: Vec::new(),
        devices: vec![configured(KEYBOARD, Some(2))],
    })
    .expect("valid host B config");
    let (_inv_b_tx, inv_b_rx) = watch::channel(inventory(false));
    let obs_b = Arc::new(ObservableState::new("host-b".to_owned()));
    let (_io_b, hw_b) = no_hardware();
    let runtime_b = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_b),
            inventory: inv_b_rx,
            observable: Arc::clone(&obs_b),
            hardware: hw_b,
        },
        Binding {
            identity: id_b,
            address: loopback(),
            mdns: false,
            probe: false,
            clipboard: Arc::clone(&clip_b) as Arc<dyn openlogi_flow::clipboard::ClipboardProvider>,
        },
    )
    .expect("start runtime B");

    wait_for_link(&obs_a, FlowLinkState::Connected).await;
    wait_for_link(&obs_b, FlowLinkState::Connected).await;

    // 1. UTF-8 text A -> B without echo back to A.
    clip_a.set_local_text("FluentLogi Flow clipboard sync");
    wait_for_clipboard(&clip_b, |snap| {
        snap.text.as_deref() == Some("FluentLogi Flow clipboard sync")
    })
    .await;
    let seq_a_before = clip_a.sequence_number();
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        clip_a.sequence_number(),
        seq_a_before,
        "remote commit on B must not echo back to A"
    );

    // 2. PNG image B -> A.
    let png_payload = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N',
        b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    clip_b.set_local_png(png_payload.clone());
    wait_for_clipboard(&clip_a, |snap| {
        snap.image_png.as_deref() == Some(png_payload.as_slice())
    })
    .await;

    // 3. Multi-chunk file transfer A -> B with disk staging verification.
    let big_file: Vec<u8> = (0..(MAX_CHUNK_DATA_LEN * 2 + 517))
        .map(|i| u8::try_from(i % 251).unwrap_or(0))
        .collect();
    let nested_file = b"nested report body".to_vec();
    clip_a.set_local_files([
        ("archive/big.bin".to_owned(), big_file.clone()),
        ("notes.txt".to_owned(), nested_file.clone()),
    ]);
    wait_for_clipboard(&clip_b, |snap| snap.files.len() == 2).await;

    let snap_b = clip_b.snapshot();
    assert_eq!(snap_b.files[0].relative_path, "archive/big.bin");
    assert_eq!(
        snap_b.files[0].source,
        ClipboardFileSource::Bytes(Arc::from(big_file.as_slice()))
    );
    assert_eq!(snap_b.files[1].relative_path, "notes.txt");
    assert_eq!(
        snap_b.files[1].source,
        ClipboardFileSource::Bytes(Arc::from(nested_file.as_slice()))
    );
    let staged = clip_b.staged_generations();
    assert_eq!(staged.len(), 1);
    assert_eq!(
        std::fs::read(staged[0].1.generation_dir.join("archive").join("big.bin"))
            .expect("staged big file"),
        big_file
    );
    assert_eq!(
        std::fs::read(staged[0].1.generation_dir.join("notes.txt")).expect("staged notes"),
        nested_file
    );

    runtime_b.stop().await;
    runtime_a.stop().await;
}

#[test]
fn hello_with_clipboard_gates_capabilities_on_config() {
    let key = MachineIdentity::generate().expect("identity").public_key();
    assert!(hello_with_clipboard(key, false).capabilities.is_empty());
    let enabled = hello_with_clipboard(key, true);
    assert_eq!(enabled.capabilities.len(), 2);
}
