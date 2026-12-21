//! A real peer endpoint drives a generation over loopback QUIC.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use openlogi_core::config::{AppSettings, FlowConfig, FlowConfigParts, FlowPeer, FlowPublicKey};
use openlogi_core::device::DeviceKind;
use openlogi_flow::clipboard::{
    ClipboardFileSource, ClipboardProvider, ClipboardSnapshot, MAX_CHUNK_DATA_LEN, MemoryClipboard,
};
use openlogi_flow::frame::{Envelope, FrameKind, InboundRole};
use openlogi_flow::generated as proto;
use openlogi_flow::transport::{
    FlowConnection, FlowEndpoint, MachineIdentity, NotificationEvent, PeerTrust, message_envelope,
};
use openlogi_ipc::FlowLinkState;
use tokio::sync::{mpsc, watch};

use super::{Binding, FlowRuntime, FlowStart, hello, hello_for_config, hello_with_clipboard};
use crate::flow::devices::InventoryDevice;
use crate::flow::test_support::{
    KEYBOARD, config_with_key, configured, no_hardware, peer as test_peer_name, record,
    unit_identity,
};
use crate::observable::ObservableState;

const WAIT: Duration = Duration::from_secs(15);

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
    let (_app_tx, app_rx) = watch::channel(Arc::new(AppSettings::default()));
    let (saved_tx, _saved_rx) = watch::channel(0_u64);
    let (_cmd_tx, cmd_rx) = mpsc::channel(4);
    let runtime = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(config),
            app_settings: app_rx,
            inventory: inventory_rx,
            observable: Arc::clone(&observable),
            hardware,
            saved: saved_tx,
            commands: cmd_rx,
        },
        Binding {
            identity: local,
            address: loopback(),
            mdns: false,
            // No pointer, as on Wayland or a headless host: receiving must
            // not depend on it.
            probe: false,
            persist_to_disk: false,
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
    let (_app_a_tx, app_a_rx) = watch::channel(Arc::new(AppSettings::default()));
    let (saved_a_tx, _saved_a_rx) = watch::channel(0_u64);
    let (_cmd_a_tx, cmd_a_rx) = mpsc::channel(4);
    let runtime_a = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_a),
            app_settings: app_a_rx,
            inventory: inv_a_rx,
            observable: Arc::clone(&obs_a),
            hardware: hw_a,
            saved: saved_a_tx,
            commands: cmd_a_rx,
        },
        Binding {
            identity: id_a,
            address: loopback(),
            mdns: false,
            probe: false,
            persist_to_disk: false,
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
            mac_address: None,
        }],
        layout: Vec::new(),
        devices: vec![configured(KEYBOARD, Some(2))],
        ..FlowConfigParts::default()
    })
    .expect("valid host B config");
    let (_inv_b_tx, inv_b_rx) = watch::channel(inventory(false));
    let obs_b = Arc::new(ObservableState::new("host-b".to_owned()));
    let (_io_b, hw_b) = no_hardware();
    let (_app_b_tx, app_b_rx) = watch::channel(Arc::new(AppSettings::default()));
    let (saved_b_tx, _saved_b_rx) = watch::channel(0_u64);
    let (_cmd_b_tx, cmd_b_rx) = mpsc::channel(4);
    let runtime_b = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_b),
            app_settings: app_b_rx,
            inventory: inv_b_rx,
            observable: Arc::clone(&obs_b),
            hardware: hw_b,
            saved: saved_b_tx,
            commands: cmd_b_rx,
        },
        Binding {
            identity: id_b,
            address: loopback(),
            mdns: false,
            probe: false,
            persist_to_disk: false,
            clipboard: Arc::clone(&clip_b) as Arc<dyn openlogi_flow::clipboard::ClipboardProvider>,
        },
    )
    .expect("start runtime B");

    wait_for_link(&obs_a, FlowLinkState::Connected).await;
    wait_for_link(&obs_b, FlowLinkState::Connected).await;

    // 1. UTF-8 text + rich HTML A -> B without echo back to A.
    clip_a.set_local(ClipboardSnapshot {
        text: Some("FluentLogi Flow clipboard sync".to_owned()),
        html: Some("<b>FluentLogi Flow clipboard sync</b>".to_owned()),
        ..Default::default()
    });
    wait_for_clipboard(&clip_b, |snap| {
        snap.text.as_deref() == Some("FluentLogi Flow clipboard sync")
            && snap.html.as_deref() == Some("<b>FluentLogi Flow clipboard sync</b>")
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

    let full_cfg = FlowConfig::default();
    let full_hello = hello_for_config(key, &full_cfg);
    // TopologySync + KeyboardTunnel + ClipboardText + ClipboardHtml + ClipboardFiles + CrossDragDrop
    assert_eq!(full_hello.capabilities.len(), 6);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end loopback mTLS QUIC test verifies OnHandoff deferred >2 MiB file download and CrossDragDrop receive-folder saving"
)]
async fn flow_2_0_on_handoff_deferred_large_file_and_drag_drop_receive_dir() {
    let id_a = MachineIdentity::generate().expect("host A identity");
    let key_a = id_a.public_key();
    let id_b = MachineIdentity::generate().expect("host B identity");
    let key_b = id_b.public_key();

    let clip_a = Arc::new(MemoryClipboard::new());
    let staging = tempfile::tempdir().expect("staging tempdir");
    let receive_dir = tempfile::tempdir().expect("receive tempdir");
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
    let (_app_a_tx, app_a_rx) = watch::channel(Arc::new(AppSettings::default()));
    let (saved_a_tx, _saved_a_rx) = watch::channel(0_u64);
    let (_cmd_a_tx, cmd_a_rx) = mpsc::channel(4);
    let runtime_a = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_a.clone()),
            app_settings: app_a_rx,
            inventory: inv_a_rx,
            observable: Arc::clone(&obs_a),
            hardware: hw_a,
            saved: saved_a_tx,
            commands: cmd_a_rx,
        },
        Binding {
            identity: id_a,
            address: loopback(),
            mdns: false,
            probe: false,
            persist_to_disk: false,
            clipboard: Arc::clone(&clip_a) as Arc<dyn ClipboardProvider>,
        },
    )
    .expect("start runtime A");
    let addr_a = runtime_a.local_addr();

    let cfg_b = FlowConfig::try_from(FlowConfigParts {
        enabled: true,
        require_modifier: false,
        clipboard_sync: true,
        clipboard_transfer_mode: openlogi_core::config::FlowTransferMode::OnHandoff,
        receive_directory: Some(receive_dir.path().to_string_lossy().into_owned()),
        peers: vec![FlowPeer {
            name: test_peer_name(),
            public_key: FlowPublicKey::from_bytes(*key_a.as_bytes()),
            addresses: vec![addr_a.to_string()],
            mac_address: None,
        }],
        layout: Vec::new(),
        devices: vec![configured(KEYBOARD, Some(2))],
        ..FlowConfigParts::default()
    })
    .expect("valid host B config");
    let (_inv_b_tx, inv_b_rx) = watch::channel(inventory(false));
    let obs_b = Arc::new(ObservableState::new("host-b".to_owned()));
    let (_io_b, hw_b) = no_hardware();
    let (_app_b_tx, app_b_rx) = watch::channel(Arc::new(AppSettings::default()));
    let (saved_b_tx, _saved_b_rx) = watch::channel(0_u64);
    let (_cmd_b_tx, cmd_b_rx) = mpsc::channel(4);
    let runtime_b = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_b),
            app_settings: app_b_rx,
            inventory: inv_b_rx,
            observable: Arc::clone(&obs_b),
            hardware: hw_b,
            saved: saved_b_tx,
            commands: cmd_b_rx,
        },
        Binding {
            identity: id_b,
            address: loopback(),
            mdns: false,
            probe: false,
            persist_to_disk: false,
            clipboard: Arc::clone(&clip_b) as Arc<dyn ClipboardProvider>,
        },
    )
    .expect("start runtime B");

    wait_for_link(&obs_a, FlowLinkState::Connected).await;
    wait_for_link(&obs_b, FlowLinkState::Connected).await;

    // 1. Copy a 2.5 MiB disk-backed file on Host A while Host B is in `OnHandoff`
    //    mode: Host B must defer downloading until an incoming handoff or drag offer.
    let source_dir = tempfile::tempdir().expect("source tempdir");
    let large_path = source_dir.path().join("dataset.bin");
    let large_bytes: Vec<u8> = (0..2_600_000_usize)
        .map(|i| u8::try_from(i % 251).unwrap_or(0))
        .collect();
    std::fs::write(&large_path, &large_bytes).expect("write dataset.bin");

    clip_a.set_local(ClipboardSnapshot {
        files: vec![openlogi_flow::clipboard::LocalClipboardFile {
            relative_path: "dataset.bin".to_owned(),
            size_bytes: u64::try_from(large_bytes.len()).unwrap_or(0),
            modified_at_ms: 0,
            source: ClipboardFileSource::Path(large_path),
        }],
        ..Default::default()
    });

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        clip_b.snapshot().files.is_empty(),
        "OnHandoff mode must defer >2 MiB file downloads before handoff"
    );

    // 2. Now connect a direct loopback client representing Host A's DragDropOffer
    //    and verify Cross-Border Drag & Drop saves straight into `receive_directory`!
    runtime_a.stop().await;
    wait_for_link(&obs_b, FlowLinkState::Lost).await;
    runtime_b.stop().await;

    let id_sender = MachineIdentity::generate().expect("sender id");
    let key_sender = id_sender.public_key();
    let id_recv = MachineIdentity::generate().expect("recv id");
    let key_recv = id_recv.public_key();

    let cfg_recv = FlowConfig::try_from(FlowConfigParts {
        enabled: true,
        require_modifier: false,
        clipboard_sync: true,
        drag_drop_enabled: true,
        clipboard_transfer_mode: openlogi_core::config::FlowTransferMode::OnHandoff,
        receive_directory: Some(receive_dir.path().to_string_lossy().into_owned()),
        peers: vec![FlowPeer {
            name: test_peer_name(),
            public_key: FlowPublicKey::from_bytes(*key_sender.as_bytes()),
            addresses: Vec::new(),
            mac_address: None,
        }],
        layout: Vec::new(),
        devices: vec![configured(KEYBOARD, Some(2))],
        ..FlowConfigParts::default()
    })
    .expect("valid receiver config");
    let (_inv_r_tx, inv_r_rx) = watch::channel(inventory(false));
    let obs_r = Arc::new(ObservableState::new("recv".to_owned()));
    let (_io_r, hw_r) = no_hardware();
    let (_app_r_tx, app_r_rx) = watch::channel(Arc::new(AppSettings::default()));
    let (saved_r_tx, _saved_r_rx) = watch::channel(0_u64);
    let (_cmd_r_tx, cmd_r_rx) = mpsc::channel(4);
    let clip_r = Arc::new(MemoryClipboard::with_staging_root(
        staging.path().to_path_buf(),
    ));
    let runtime_r = FlowRuntime::start_on(
        FlowStart {
            config: Arc::new(cfg_recv.clone()),
            app_settings: app_r_rx,
            inventory: inv_r_rx,
            observable: Arc::clone(&obs_r),
            hardware: hw_r,
            saved: saved_r_tx,
            commands: cmd_r_rx,
        },
        Binding {
            identity: id_recv,
            address: loopback(),
            mdns: false,
            probe: false,
            persist_to_disk: false,
            clipboard: Arc::clone(&clip_r) as Arc<dyn ClipboardProvider>,
        },
    )
    .expect("start receiver runtime");

    let sender_ep = FlowEndpoint::bind(
        loopback(),
        id_sender,
        PeerTrust::pinned([key_recv]),
        hello_for_config(key_sender, &cfg_recv),
    )
    .expect("bind sender endpoint");
    let conn = Arc::new(
        tokio::time::timeout(WAIT, sender_ep.connect(runtime_r.local_addr()))
            .await
            .expect("connect in time")
            .expect("connect"),
    );
    wait_for_link(&obs_r, FlowLinkState::Connected).await;

    // Verify GetPeerInfo RPC succeeds cleanly.
    let info_resp = conn
        .call(
            message_envelope(FrameKind::GetPeerInfo, &proto::GetPeerInfo::default())
                .expect("encode GetPeerInfo"),
        )
        .await
        .expect("GetPeerInfo response");
    assert_eq!(info_resp.kind, FrameKind::PeerInfo);

    // Prepare a local snapshot on the sender and serve FileFetch / ClipboardFetch
    // while sending DragDropOffer + ClipboardAnnounce to `runtime_r`.
    let dropped_body = b"Cross-border Drag & Drop payload!".to_vec();
    let dropped_snap = ClipboardSnapshot {
        files: vec![openlogi_flow::clipboard::LocalClipboardFile {
            relative_path: "dropped.txt".to_owned(),
            size_bytes: u64::try_from(dropped_body.len()).unwrap_or(0),
            modified_at_ms: 0,
            source: ClipboardFileSource::Bytes(Arc::from(dropped_body.as_slice())),
        }],
        ..Default::default()
    };
    let announce = dropped_snap
        .announce_with_capabilities(7, true, true)
        .expect("file announce");
    let conn_server = Arc::clone(&conn);
    let snap_for_serve = dropped_snap.clone();
    let serve_handle = tokio::spawn(async move {
        while let Ok(openlogi_flow::transport::RpcEvent::Request(rpc)) =
            conn_server.accept_rpc().await
        {
            match rpc.request().kind {
                FrameKind::ClipboardFetch => {
                    let fetch: proto::ClipboardFetch = rpc
                        .request()
                        .decode(InboundRole::Request)
                        .expect("decode ClipboardFetch");
                    let (total, bytes) = snap_for_serve
                        .representation_slice(&fetch.mime, fetch.offset, true)
                        .expect("manifest slice");
                    let (head, chunks, end) =
                        openlogi_flow::clipboard::encode_bulk_frames(7, &fetch.mime, total, &bytes)
                            .expect("encode manifest bulk");
                    rpc.respond_bulk(head, chunks, end)
                        .await
                        .expect("respond manifest");
                }
                FrameKind::FileFetch => {
                    let fetch: proto::FileFetch = rpc
                        .request()
                        .decode(InboundRole::Request)
                        .expect("decode FileFetch");
                    openlogi_flow::clipboard::stream_local_file_bulk(
                        rpc,
                        fetch.sequence,
                        snap_for_serve.files[0].source.clone(),
                        fetch.offset,
                        0,
                    )
                    .await
                    .expect("stream dropped.txt");
                    break;
                }
                _ => {}
            }
        }
    });

    conn.notify(
        message_envelope(
            FrameKind::DragDropOffer,
            &proto::DragDropOffer {
                sequence: 7,
                entry_t: 0.5,
                save_to_receive_dir: true,
                ..Default::default()
            },
        )
        .expect("encode DragDropOffer"),
    )
    .await
    .expect("send DragDropOffer");
    conn.notify(
        message_envelope(FrameKind::ClipboardAnnounce, &announce)
            .expect("encode ClipboardAnnounce"),
    )
    .await
    .expect("send ClipboardAnnounce");

    tokio::time::timeout(WAIT, serve_handle)
        .await
        .expect("file fetch served in time")
        .expect("serve task ok");
    wait_for_clipboard(&clip_r, |s| s.files.len() == 1).await;

    let saved_file = receive_dir.path().join("dropped.txt");
    tokio::time::timeout(WAIT, async {
        while !saved_file.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("DragDropOffer saved dropped.txt into receive_directory");
    assert_eq!(
        std::fs::read(&saved_file).expect("read saved dropped.txt"),
        dropped_body
    );

    runtime_r.stop().await;
}
