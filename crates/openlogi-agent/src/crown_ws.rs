//! Opt-in localhost (`127.0.0.1:10134`) WebSocket bridge for native Logitech
//! Crown (`0x4600`) creative plugins (`Lightroom` `LrSocket`, `Blender`, `OBS`,
//! `DaVinci Resolve`).
//!
//! Security boundary:
//! - Disabled by default; binds `127.0.0.1:10134` ONLY while at least one
//!   enabled device has `crown.enable_plugin_websocket == true`, closing the
//!   listener and dropping all active sockets immediately when toggled `false`.
//! - Strictly rejects (`HTTP/1.1 403 Forbidden`) any HTTP WebSocket upgrade
//!   request carrying an `Origin:` header so web browsers cannot connect.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openlogi_agent_core::crown_hud_overlay::CROWN_TOUCH_RELEASE_HIDE_DELAY;
use openlogi_agent_core::observable::ObservableState;
use openlogi_hid::CrownCapturedEvent;
use openlogi_ipc::{CrownHudPayload, CrownPluginServerStatus};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

/// Standard loopback TCP port used by Logitech Crown native plugin clients.
pub const DEFAULT_CROWN_WS_PORT: u16 = 10_134;

/// Maximum bytes accepted during the HTTP `Upgrade: websocket` header exchange.
const MAX_HANDSHAKE_BYTES: usize = 8 * 1024;

/// Maximum payload bytes accepted in a single client WebSocket frame.
const MAX_FRAME_PAYLOAD_BYTES: usize = 256 * 1024;

/// Handshake read deadline per incoming loopback connection.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);

/// RFC 6455 magic GUID appended to `Sec-WebSocket-Key` before SHA-1 hashing.
const RFC6455_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Pure-Rust FIPS 180-4 SHA-1 digest used exclusively for RFC 6455
/// `Sec-WebSocket-Accept` handshake computation (zero external crate additions).
#[must_use]
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = u64::try_from(data.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (idx, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            words[idx] = u32::from_be_bytes(*word);
        }
        for idx in 16..80 {
            words[idx] = (words[idx - 3] ^ words[idx - 8] ^ words[idx - 14] ^ words[idx - 16])
                .rotate_left(1);
        }

        let (mut reg_a, mut reg_b, mut reg_c, mut reg_d, mut reg_e) = (h0, h1, h2, h3, h4);
        for (round, &word_val) in words.iter().enumerate() {
            let (mix, round_const) = match round {
                0..=19 => ((reg_b & reg_c) | ((!reg_b) & reg_d), 0x5A82_7999_u32),
                20..=39 => (reg_b ^ reg_c ^ reg_d, 0x6ED9_EBA1_u32),
                40..=59 => (
                    (reg_b & reg_c) | (reg_b & reg_d) | (reg_c & reg_d),
                    0x8F1B_BCDC_u32,
                ),
                _ => (reg_b ^ reg_c ^ reg_d, 0xCA62_C1D6_u32),
            };
            let temp = reg_a
                .rotate_left(5)
                .wrapping_add(mix)
                .wrapping_add(reg_e)
                .wrapping_add(round_const)
                .wrapping_add(word_val);
            reg_e = reg_d;
            reg_d = reg_c;
            reg_c = reg_b.rotate_left(30);
            reg_b = reg_a;
            reg_a = temp;
        }
        h0 = h0.wrapping_add(reg_a);
        h1 = h1.wrapping_add(reg_b);
        h2 = h2.wrapping_add(reg_c);
        h3 = h3.wrapping_add(reg_d);
        h4 = h4.wrapping_add(reg_e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Encode a 20-byte SHA-1 digest into its 28-character RFC 4648 Base64 string.
#[must_use]
fn base64_encode_20(digest: &[u8; 20]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(28);
    let mut idx = 0;
    while idx + 3 <= 20 {
        let n = (u32::from(digest[idx]) << 16)
            | (u32::from(digest[idx + 1]) << 8)
            | u32::from(digest[idx + 2]);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
        idx += 3;
    }
    // Remaining 2 bytes (indices 18 and 19) + 1 '=' pad.
    let tail = (u32::from(digest[18]) << 16) | (u32::from(digest[19]) << 8);
    out.push(TABLE[((tail >> 18) & 0x3F) as usize] as char);
    out.push(TABLE[((tail >> 12) & 0x3F) as usize] as char);
    out.push(TABLE[((tail >> 6) & 0x3F) as usize] as char);
    out.push('=');
    out
}

/// Compute RFC 6455 `Sec-WebSocket-Accept` for `client_key`.
#[must_use]
pub fn compute_websocket_accept(client_key: &str) -> String {
    let trimmed = client_key.trim();
    let mut buf = Vec::with_capacity(trimmed.len() + RFC6455_GUID.len());
    buf.extend_from_slice(trimmed.as_bytes());
    buf.extend_from_slice(RFC6455_GUID);
    base64_encode_20(&sha1_digest(&buf))
}

#[derive(Debug, PartialEq, Eq)]
enum HandshakeVerdict {
    Accepted { accept_key: String },
    ForbiddenOrigin,
    BadRequest,
}

fn evaluate_http_upgrade(raw_headers: &str) -> HandshakeVerdict {
    let mut lines = raw_headers.split("\r\n");
    let Some(request_line) = lines.next() else {
        return HandshakeVerdict::BadRequest;
    };
    if !request_line.starts_with("GET ") {
        return HandshakeVerdict::BadRequest;
    }
    let mut has_upgrade = false;
    let mut ws_key: Option<&str> = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("origin") {
            return HandshakeVerdict::ForbiddenOrigin;
        }
        if name.eq_ignore_ascii_case("upgrade") && value.eq_ignore_ascii_case("websocket") {
            has_upgrade = true;
        } else if name.eq_ignore_ascii_case("sec-websocket-key") && !value.is_empty() {
            ws_key = Some(value);
        }
    }

    match (has_upgrade, ws_key) {
        (true, Some(key)) => HandshakeVerdict::Accepted {
            accept_key: compute_websocket_accept(key),
        },
        _ => HandshakeVerdict::BadRequest,
    }
}

fn encode_ws_text_frame(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut frame = Vec::with_capacity(len + 10);
    frame.push(0x81); // FIN + text opcode
    if len < 126 {
        #[expect(clippy::cast_possible_truncation, reason = "len < 126 fits in u8")]
        frame.push(len as u8);
    } else if let Ok(len16) = u16::try_from(len) {
        frame.push(126);
        frame.extend_from_slice(&len16.to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&u64::try_from(len).unwrap_or(u64::MAX).to_be_bytes());
    }
    frame.extend_from_slice(bytes);
    frame
}

enum WsInboundFrame {
    Text(String),
    Ping(Vec<u8>),
    Pong,
    Close,
}

async fn read_ws_frame(stream: &mut TcpStream) -> std::io::Result<WsInboundFrame> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await?;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let len_code = usize::from(hdr[1] & 0x7F);
    let payload_len = if len_code == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await?;
        usize::from(u16::from_be_bytes(ext))
    } else if len_code == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await?;
        usize::try_from(u64::from_be_bytes(ext)).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "frame length overflow")
        })?
    } else {
        len_code
    };
    if payload_len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "WebSocket frame exceeds maximum allowed size",
        ));
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).await?;
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        stream.read_exact(&mut payload).await?;
    }
    if masked {
        for (idx, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[idx & 3];
        }
    }
    match opcode {
        0x1 => {
            let text = String::from_utf8(payload).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid UTF-8 text frame")
            })?;
            Ok(WsInboundFrame::Text(text))
        }
        0x8 => Ok(WsInboundFrame::Close),
        0x9 => Ok(WsInboundFrame::Ping(payload)),
        _ => Ok(WsInboundFrame::Pong),
    }
}

#[derive(Clone)]
struct PluginSession {
    session_id: String,
    app_name: String,
    exec_stem: String,
    active_tool_id: String,
    active_tool_label: String,
    active_tool_value: Option<String>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

struct ListenerHandle {
    bound_addr: SocketAddr,
    stop_tx: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

/// Shared runtime controller for the opt-in `127.0.0.1:10134` Crown plugin WebSocket server.
pub(crate) struct CrownPluginBridge {
    observable: Arc<ObservableState>,
    listening: AtomicBool,
    next_conn_id: AtomicU64,
    listener: tokio::sync::Mutex<Option<ListenerHandle>>,
    sessions: Mutex<HashMap<u64, PluginSession>>,
}

impl CrownPluginBridge {
    pub(crate) fn new(observable: Arc<ObservableState>) -> Arc<Self> {
        Arc::new(Self {
            observable,
            listening: AtomicBool::new(false),
            next_conn_id: AtomicU64::new(1),
            listener: tokio::sync::Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    /// Reconcile the `127.0.0.1:10134` listener against `enabled`.
    pub(crate) async fn reconcile(self: &Arc<Self>, enabled: bool) {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, DEFAULT_CROWN_WS_PORT));
        let _ = self.reconcile_on_addr(enabled, addr).await;
    }

    /// Reconcile the listener on `addr` (supports `127.0.0.1:0` in unit tests),
    /// returning the bound socket address while listening.
    pub(crate) async fn reconcile_on_addr(
        self: &Arc<Self>,
        enabled: bool,
        addr: SocketAddr,
    ) -> Option<SocketAddr> {
        let mut guard = self.listener.lock().await;
        if !enabled {
            self.listening.store(false, Ordering::Release);
            if let Some(prev) = guard.take() {
                prev.stop_tx.send_replace(true);
                self.sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
                let _ = prev.join.await;
                info!("closed 127.0.0.1:10134 Crown plugin WebSocket listener");
            } else {
                self.sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
            }
            return None;
        }

        if let Some(ref existing) = *guard
            && !existing.join.is_finished()
        {
            return Some(existing.bound_addr);
        }

        let tcp = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(error) => {
                warn!(%addr, %error, "could not bind Crown plugin WebSocket listener");
                self.listening.store(false, Ordering::Release);
                return None;
            }
        };
        let bound_addr = tcp.local_addr().unwrap_or(addr);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        self.listening.store(true, Ordering::Release);
        let bridge = Arc::clone(self);
        let join = tokio::spawn(async move {
            info!(%bound_addr, "started loopback Crown plugin WebSocket listener");
            loop {
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = tcp.accept() => {
                        match accepted {
                            Ok((stream, peer)) => {
                                if !peer.ip().is_loopback() {
                                    continue;
                                }
                                let conn_bridge = Arc::clone(&bridge);
                                let conn_stop = stop_rx.clone();
                                tokio::spawn(async move {
                                    conn_bridge.serve_connection(stream, conn_stop).await;
                                });
                            }
                            Err(error) => {
                                debug!(%error, "Crown plugin WebSocket accept error");
                                break;
                            }
                        }
                    }
                }
            }
        });
        *guard = Some(ListenerHandle {
            bound_addr,
            stop_tx,
            join,
        });
        Some(bound_addr)
    }

    /// Snapshot live plugin server status for [`openlogi_ipc::Agent::crown_plugin_server_status`].
    pub(crate) fn status(&self, foreground_app: Option<&str>) -> CrownPluginServerStatus {
        let listening = self.listening.load(Ordering::Acquire);
        if !listening {
            return CrownPluginServerStatus::default();
        }
        let guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let connected_clients = guard.len();
        let active_plugin_app = Self::match_active_session(&guard, foreground_app)
            .map(|(_, s)| s.app_name.clone());
        CrownPluginServerStatus {
            listening,
            connected_clients,
            active_plugin_app,
        }
    }

    /// Forward a `0x4600` touch or turn event to the active foreground app's
    /// registered plugin session, returning `true` when consumed by a live plugin.
    pub(crate) fn forward_crown_event(
        &self,
        foreground_app: Option<&str>,
        event: CrownCapturedEvent,
        ratchet: bool,
        language: Option<String>,
    ) -> bool {
        if !self.listening.load(Ordering::Acquire) {
            return false;
        }
        let matched = {
            let guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            Self::match_active_session(&guard, foreground_app).map(|(_, s)| s.clone())
        };
        let Some(session) = matched else {
            return false;
        };

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        match event {
            CrownCapturedEvent::Touch { touching } => {
                let msg = json!({
                    "message_type": "crown_touch_event",
                    "session_id": session.session_id,
                    "device_id": 0,
                    "unit_id": 0,
                    "feature_id": 17920,
                    "task_id": session.active_tool_id,
                    "touch_state": u8::from(touching),
                    "time_stamp": ts,
                });
                let _ = session.tx.send(encode_ws_text_frame(&msg.to_string()));
                if touching {
                    self.publish_plugin_hud(&session, ratchet, language);
                } else {
                    self.observable
                        .crown_hud()
                        .schedule_hide(CROWN_TOUCH_RELEASE_HIDE_DELAY);
                }
                true
            }
            CrownCapturedEvent::Rotate { steps, pressed } => {
                let msg = json!({
                    "message_type": "crown_turn_event",
                    "session_id": session.session_id,
                    "device_id": 0,
                    "unit_id": 0,
                    "feature_id": 17920,
                    "task_id": session.active_tool_id,
                    "ratchet_delta": steps,
                    "slot_delta": steps.saturating_mul(12),
                    "pressed": pressed,
                    "time_stamp": ts,
                });
                session
                    .tx
                    .send(encode_ws_text_frame(&msg.to_string()))
                    .is_ok()
            }
            _ => false,
        }
    }

    fn publish_plugin_hud(
        &self,
        session: &PluginSession,
        ratchet: bool,
        language: Option<String>,
    ) {
        if session.active_tool_label.is_empty() {
            return;
        }
        let label = match session.active_tool_value.as_deref() {
            Some(val) if !val.is_empty() => format!("{}: {val}", session.active_tool_label),
            _ => session.active_tool_label.clone(),
        };
        self.observable.crown_hud().show_live(
            CrownHudPayload {
                app_name: Some(session.app_name.clone()),
                active_tool_label: label,
                tool_index: 0,
                tool_count: 1,
                left_label: "-".to_owned(),
                right_label: "+".to_owned(),
                ratchet,
            },
            language,
        );
    }

    fn match_active_session<'a>(
        sessions: &'a HashMap<u64, PluginSession>,
        foreground_app: Option<&str>,
    ) -> Option<(u64, &'a PluginSession)> {
        if sessions.is_empty() {
            return None;
        }
        if let Some(fg) = foreground_app {
            let fg_stem = normalize_app_stem(fg);
            if !fg_stem.is_empty()
                && let Some((&id, sess)) = sessions.iter().find(|(_, s)| {
                    !s.exec_stem.is_empty()
                        && (s.exec_stem == fg_stem
                            || fg_stem.contains(&s.exec_stem)
                            || s.exec_stem.contains(&fg_stem))
                })
            {
                return Some((id, sess));
            }
        }
        (sessions.len() == 1)
            .then(|| sessions.iter().next().map(|(&id, s)| (id, s)))
            .flatten()
    }

    async fn serve_connection(
        self: Arc<Self>,
        mut stream: TcpStream,
        mut stop_rx: watch::Receiver<bool>,
    ) {
        let _ = stream.set_nodelay(true);
        let Some(accept_key) = Self::complete_handshake(&mut stream).await else {
            return;
        };
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept_key}\r\n\r\n"
        );
        if stream.write_all(response.as_bytes()).await.is_err() {
            return;
        }

        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        {
            let mut guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            guard.insert(
                conn_id,
                PluginSession {
                    session_id: format!("fl-crown-{conn_id:08x}"),
                    app_name: "Crown Plugin".to_owned(),
                    exec_stem: String::new(),
                    active_tool_id: String::new(),
                    active_tool_label: String::new(),
                    active_tool_value: None,
                    tx: out_tx.clone(),
                },
            );
        }

        loop {
            tokio::select! {
                biased;
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                Some(frame) = out_rx.recv() => {
                    if stream.write_all(&frame).await.is_err() {
                        break;
                    }
                }
                inbound = read_ws_frame(&mut stream) => {
                    match inbound {
                        Ok(WsInboundFrame::Text(text)) => {
                            self.handle_client_json(conn_id, &text, &out_tx);
                        }
                        Ok(WsInboundFrame::Ping(payload)) => {
                            let mut pong = Vec::with_capacity(payload.len() + 2);
                            pong.push(0x8A);
                            if let Ok(len8) = u8::try_from(payload.len()) && len8 < 126 {
                                pong.push(len8);
                                pong.extend_from_slice(&payload);
                                let _ = stream.write_all(&pong).await;
                            }
                        }
                        Ok(WsInboundFrame::Pong) => {}
                        Ok(WsInboundFrame::Close) | Err(_) => break,
                    }
                }
            }
        }

        let _ = stream.write_all(&[0x88, 0x00]).await;
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&conn_id);
    }

    async fn complete_handshake(stream: &mut TcpStream) -> Option<String> {
        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 512];
        let header_end = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            loop {
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    return Some(pos + 4);
                }
                if buf.len() >= MAX_HANDSHAKE_BYTES {
                    return None;
                }
            }
        })
        .await
        .ok()
        .flatten()?;

        let raw_headers = std::str::from_utf8(&buf[..header_end]).ok()?;
        match evaluate_http_upgrade(raw_headers) {
            HandshakeVerdict::Accepted { accept_key } => Some(accept_key),
            HandshakeVerdict::ForbiddenOrigin => {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let _ = stream.flush().await;
                None
            }
            HandshakeVerdict::BadRequest => {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let _ = stream.flush().await;
                None
            }
        }
    }

    fn handle_client_json(
        &self,
        conn_id: u64,
        text: &str,
        out_tx: &mpsc::UnboundedSender<Vec<u8>>,
    ) {
        let Ok(msg) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let Some(msg_type) = msg.get("message_type").and_then(Value::as_str) else {
            return;
        };
        let mut guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = guard.get_mut(&conn_id) else {
            return;
        };
        match msg_type {
            "register" => {
                let exec = msg
                    .get("execName")
                    .or_else(|| msg.get("exec_name"))
                    .or_else(|| msg.get("application_name"))
                    .or_else(|| msg.get("plugin_guid"))
                    .and_then(Value::as_str)
                    .unwrap_or("Crown Plugin");
                session.exec_stem = normalize_app_stem(exec);
                exec.trim().clone_into(&mut session.app_name);
                let ack = json!({
                    "message_type": "register_ack",
                    "sequence_id": msg.get("sequence_id").and_then(Value::as_u64).unwrap_or(1),
                    "session_id": session.session_id,
                    "status": 200,
                });
                let _ = out_tx.send(encode_ws_text_frame(&ack.to_string()));
            }
            "tool_change" => {
                if let Some(tool_id) = msg.get("tool_id").and_then(Value::as_str) {
                    tool_id.clone_into(&mut session.active_tool_id);
                    session.active_tool_label = prettify_tool_id(tool_id);
                    session.active_tool_value = None;
                }
            }
            "tool_update" => {
                if let Some(tool_id) = msg.get("tool_id").and_then(Value::as_str)
                    && session.active_tool_id.is_empty()
                {
                    tool_id.clone_into(&mut session.active_tool_id);
                }
                if let Some(opts) = msg.get("tool_options").and_then(Value::as_array)
                    && let Some(first) = opts.first()
                {
                    if let Some(name) = first.get("name").and_then(Value::as_str)
                        && !name.trim().is_empty()
                    {
                        name.trim().clone_into(&mut session.active_tool_label);
                    }
                    session.active_tool_value = first.get("value").map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                }
                let snapshot = session.clone();
                drop(guard);
                self.publish_plugin_hud(&snapshot, true, None);
            }
            _ => {}
        }
    }
}

fn normalize_app_stem(raw: &str) -> String {
    let trimmed = raw.trim();
    let no_prefix = trimmed
        .strip_prefix("exe:")
        .or_else(|| trimmed.strip_prefix("EXE:"))
        .or_else(|| trimmed.strip_prefix("app:"))
        .unwrap_or(trimmed);
    let base = no_prefix
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(no_prefix)
        .to_ascii_lowercase();
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".app"))
        .unwrap_or(&base)
        .to_owned()
}

fn prettify_tool_id(tool_id: &str) -> String {
    let cleaned = tool_id.trim().replace(['_', '-'], " ");
    let mut chars = cleaned.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Crown Tool".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::sync::Arc;

    use openlogi_agent_core::observable::ObservableState;
    use openlogi_hid::CrownCapturedEvent;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::{CrownPluginBridge, compute_websocket_accept, read_ws_frame};

    fn encode_masked_client_text(text: &str) -> Vec<u8> {
        let mask = [0x37_u8, 0xFA, 0x21, 0x3D];
        let payload = text.as_bytes();
        let mut out = Vec::with_capacity(payload.len() + 10);
        out.push(0x81);
        assert!(payload.len() < 126);
        out.push(0x80 | u8::try_from(payload.len()).expect("short test frame"));
        out.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
        out
    }

    #[test]
    fn rfc6455_sec_websocket_accept_matches_official_spec_vector() {
        assert_eq!(
            compute_websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn loopback_ws_rejects_origin_with_403_and_serves_native_plugin_handshake_and_events() {
        let observable = Arc::new(ObservableState::new("test".into()));
        let bridge = CrownPluginBridge::new(observable);
        let bind_any = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let addr = bridge
            .reconcile_on_addr(true, bind_any)
            .await
            .expect("ephemeral loopback listener binds");

        // 1. Browser upgrade carrying an `Origin:` header MUST be strictly rejected with 403.
        {
            let mut browser = TcpStream::connect(addr).await.expect("connect browser");
            let req = "GET / HTTP/1.1\r\n\
                       Host: 127.0.0.1:10134\r\n\
                       Upgrade: websocket\r\n\
                       Connection: Upgrade\r\n\
                       Origin: https://evil.example\r\n\
                       Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                       Sec-WebSocket-Version: 13\r\n\r\n";
            browser.write_all(req.as_bytes()).await.expect("write req");
            let mut resp = Vec::new();
            browser.read_to_end(&mut resp).await.expect("read 403");
            let text = String::from_utf8_lossy(&resp);
            assert!(
                text.starts_with("HTTP/1.1 403 Forbidden"),
                "Origin header must receive 403 Forbidden, got: {text}"
            );
        }

        // 2. Native plugin without `Origin:` upgrades with 101, registers, and receives turn events.
        let mut plugin = TcpStream::connect(addr).await.expect("connect plugin");
        let valid_req = "GET / HTTP/1.1\r\n\
                         Host: 127.0.0.1:10134\r\n\
                         Upgrade: websocket\r\n\
                         Connection: Upgrade\r\n\
                         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                         Sec-WebSocket-Version: 13\r\n\r\n";
        plugin
            .write_all(valid_req.as_bytes())
            .await
            .expect("write valid upgrade");
        let mut hdr_buf = [0u8; 256];
        let n = plugin.read(&mut hdr_buf).await.expect("read 101");
        let hdr_str = std::str::from_utf8(&hdr_buf[..n]).expect("utf8 101");
        assert!(hdr_str.starts_with("HTTP/1.1 101 Switching Protocols"));
        assert!(hdr_str.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

        let reg = r#"{"message_type":"register","plugin_guid":"lightroom-guid","execName":"Lightroom.exe","PID":4242}"#;
        plugin
            .write_all(&encode_masked_client_text(reg))
            .await
            .expect("send register");
        let ack_frame = read_ws_frame(&mut plugin).await.expect("register_ack");
        let super::WsInboundFrame::Text(ack_json) = ack_frame else {
            panic!("expected text register_ack");
        };
        assert!(ack_json.contains("\"register_ack\""));

        let status = bridge.status(Some("exe:lightroom.exe"));
        assert!(status.listening);
        assert_eq!(status.connected_clients, 1);
        assert_eq!(status.active_plugin_app.as_deref(), Some("Lightroom.exe"));

        let tool_chg = r#"{"message_type":"tool_change","tool_id":"exposure"}"#;
        plugin
            .write_all(&encode_masked_client_text(tool_chg))
            .await
            .expect("send tool_change");
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;

        assert!(bridge.forward_crown_event(
            Some("exe:lightroom.exe"),
            CrownCapturedEvent::Rotate {
                steps: 3,
                pressed: false,
            },
            true,
            None,
        ));
        let super::WsInboundFrame::Text(turn_json) =
            read_ws_frame(&mut plugin).await.expect("turn frame")
        else {
            panic!("expected turn text frame");
        };
        assert!(turn_json.contains("\"crown_turn_event\""));
        assert!(turn_json.contains("\"ratchet_delta\":3"));

        // 3. Toggling `enable_plugin_websocket` off immediately closes listener and drops clients.
        assert!(bridge.reconcile_on_addr(false, bind_any).await.is_none());
        let off_status = bridge.status(Some("exe:lightroom.exe"));
        assert!(!off_status.listening);
        assert_eq!(off_status.connected_clients, 0);
    }
}
