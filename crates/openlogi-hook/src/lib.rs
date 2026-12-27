//! OS-level mouse-event hook for OpenLogi.
//!
//! | Platform | Implementation |
//! |----------|---------------|
//! | macOS    | `CGEventTap` (same primitive used by Logi Options+) |
//! | Linux    | `evdev` grab + `uinput` re-injection |
//! | Windows  | `WH_MOUSE_LL` low-level mouse hook (motion is edge-clamped) |
//!
//! # Usage
//!
//! ```no_run
//! use openlogi_hook::{Hook, MouseEvent, EventDisposition};
//!
//! if !Hook::has_accessibility() {
//!     eprintln!("grant Accessibility access first");
//!     return;
//! }
//!
//! let hook = Hook::start(|event| {
//!     println!("{event:?}");
//!     EventDisposition::PassThrough
//! }).unwrap();
//!
//! // ... later, on shutdown:
//! hook.stop();
//! ```

use std::cfg_select;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

pub use openlogi_core::app::ForegroundApp;
pub use openlogi_core::binding::ButtonId;
/// Which modifier keys were held when a key event fired - the same type a
/// [`KeyTrigger`](openlogi_core::config::KeyTrigger) is written with, so an
/// event's modifiers compare against a binding's without a conversion.
pub use openlogi_core::config::KeyModifiers;
pub use openlogi_core::scroll::ScrollDelta;

mod pointer;
pub use pointer::{
    PointerContext, PointerTarget, pointer_context, pointer_context_supported,
    pointer_target_is_focused,
};

mod probe;
pub use probe::{DesktopPoint, DisplayBounds, PointerProbe, PointerState, WarpError};

/// Logitech's USB/Bluetooth vendor id (`0x046D`), widened from
/// [`openlogi_core::hid::LOGITECH_VENDOR_ID`] because the hook's identity
/// sources (IOKit, evdev) hand it back as a `u32`.
pub const LOGITECH_VENDOR_ID: u32 = openlogi_core::hid::LOGITECH_VENDOR_ID as u32;

/// Cursor position in the operating system's global screen coordinate space,
/// scaled so it lines up with GPUI's own logical (DIP) display bounds - the
/// Windows backend divides physical `GetCursorPos` pixels by the cursor's
/// monitor DPI scale to match; macOS `CGEvent` points and Linux root-window
/// coordinates are already resolution-independent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorPosition {
    /// Horizontal screen coordinate.
    pub x: f64,
    /// Vertical screen coordinate.
    pub y: f64,
}

/// Best-effort identity for the physical device that produced an OS event.
///
/// Platform hooks fill the stable fields they can read cheaply from the native
/// event. Consumers use this to apply host-side settings per device rather than
/// through the currently selected UI device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct EventDevice {
    /// USB/Bluetooth vendor id when the platform exposes it.
    pub vendor_id: Option<u32>,
    /// USB/Bluetooth/HID product id when the platform exposes it.
    pub product_id: Option<u32>,
    /// Human-readable product name, normalized by consumers before matching.
    pub product_name: Option<String>,
}

impl EventDevice {
    /// Whether this looks like a trackpad/touchpad (must never be remapped).
    #[must_use]
    pub fn is_trackpad_like(&self) -> bool {
        self.product_name.as_deref().is_some_and(|n| {
            let n = n.to_ascii_lowercase();
            n.contains("trackpad") || n.contains("touchpad") || n.contains("touch pad")
        })
    }

    /// Whether this is a Logitech product OpenLogi may remap buttons for.
    #[must_use]
    pub fn is_logitech(&self) -> bool {
        if self.vendor_id == Some(LOGITECH_VENDOR_ID) {
            return true;
        }
        self.product_name.as_deref().is_some_and(|n| {
            let n = n.to_ascii_lowercase();
            n.contains("logitech") || n.starts_with("logi ")
        })
    }
}

/// Whether the capture layer is currently inverting the vertical wheel.
///
/// Software scroll inversion for devices whose firmware has no native
/// `0x2121` invert bit (#694, #776). The flag is process-global and applies to
/// every pointer this hook captures - the hook attributes events to a device,
/// but nothing maps an OS event source back to the config key the setting is
/// stored under, so a second Logitech mouse would follow the first. Documented
/// rather than silently per-device.
static INVERT_SCROLL: AtomicBool = AtomicBool::new(false);

/// Whether this platform can invert the wheel in software.
///
/// Linux and macOS transform the event in place, inside the capture layer,
/// where it still carries its native units: the fields the reader used are the
/// fields the writer negates, so nothing is converted or rounded. Re-injecting
/// from the normalised `delta_y` would have to pick a unit, and a macOS hi-res
/// wheel reports pixels in one field while a detented one reports lines in
/// another.
///
/// Windows is `false`, and not because `WH_MOUSE_LL` hands the callback a
/// read-only event - that alone could be answered by suppressing and
/// re-injecting, which is exact there. The blocker is attribution: the Windows
/// hook cannot say which device a wheel event came from ([`MouseEvent::Scroll`]
/// always carries `device: None`), so the inversion could not be confined to
/// the configured mouse. Applying it to every wheel event would reverse a
/// precision touchpad too, which is the one thing this setting must not do.
/// A Windows user reverses the wheel with the system's own Scrolling direction
/// setting instead, which the backend carries into the delta the callback
/// sees, so a replayed impulse follows it too (#2291).
pub const SOFTWARE_SCROLL_INVERSION: bool = !cfg!(target_os = "windows");

/// Turn software scroll inversion on or off for the captured pointers.
///
/// Takes effect on the next scroll event; no restart of the hook is needed.
pub fn set_scroll_inversion(inverted: bool) {
    INVERT_SCROLL.store(inverted, Ordering::Relaxed);
}

/// Whether [`set_scroll_inversion`] is currently on.
#[must_use]
pub fn scroll_inversion() -> bool {
    INVERT_SCROLL.load(Ordering::Relaxed)
}

/// Whether the low-level OS mouse hook passes scroll-wheel messages straight
/// through before locking the callback slot.
static SCROLL_HOOK_PASSTHROUGH: AtomicBool = AtomicBool::new(false);

/// Enable or disable lock-free scroll pass-through in the OS mouse hook.
///
/// When `true`, Windows `WH_MOUSE_LL` forwards `WM_MOUSEWHEEL` and
/// `WM_MOUSEHWHEEL` directly via `CallNextHookEx` after waking pointer-context
/// activity tracking, skipping `CALLBACK.lock()`.
pub fn set_scroll_hook_passthrough(passthrough: bool) {
    SCROLL_HOOK_PASSTHROUGH.store(passthrough, Ordering::Relaxed);
}

/// Whether [`set_scroll_hook_passthrough`] is currently enabled.
#[must_use]
pub fn scroll_hook_passthrough() -> bool {
    SCROLL_HOOK_PASSTHROUGH.load(Ordering::Relaxed)
}

/// Whether an OS-hook gesture hold is currently active (enables unclamped raw
/// mouse delta accumulation on Windows `WM_INPUT`).
static GESTURE_HOLD_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether an OS-hook gesture hold has committed and should lock the OS cursor
/// in place while scrubbing (`WM_MOUSEMOVE` returns `1` on Windows).
static GESTURE_CURSOR_LOCKED: AtomicBool = AtomicBool::new(false);

/// Whether a physical OS-hook mouse button is currently held as a gesture hold
/// (distinct from buttonless `DuoLink` `Fn` free-hand tracking).
static OS_BUTTON_GESTURE_HOLD: AtomicBool = AtomicBool::new(false);

/// Record whether a physical OS-hook mouse button currently owns a gesture hold.
pub fn set_os_button_gesture_hold(active: bool) {
    OS_BUTTON_GESTURE_HOLD.store(active, Ordering::Release);
}

/// Whether a physical OS-hook mouse button currently owns a gesture hold.
#[must_use]
pub fn os_button_gesture_hold() -> bool {
    OS_BUTTON_GESTURE_HOLD.load(Ordering::Acquire)
}

/// Mark an OS-hook gesture hold as active or inactive.
///
/// Clears accumulated raw deltas on transition and releases any cursor lock
/// when `active` is `false`.
pub fn set_gesture_hold_active(active: bool) {
    if active {
        #[cfg(target_os = "windows")]
        windows::clear_raw_mouse_deltas();
        GESTURE_HOLD_ACTIVE.store(true, Ordering::Release);
    } else {
        GESTURE_HOLD_ACTIVE.store(false, Ordering::Release);
        GESTURE_CURSOR_LOCKED.store(false, Ordering::Release);
        #[cfg(target_os = "windows")]
        windows::clear_raw_mouse_deltas();
    }
}

/// Whether an OS-hook gesture hold is currently active.
#[must_use]
pub fn gesture_hold_active() -> bool {
    GESTURE_HOLD_ACTIVE.load(Ordering::Acquire)
}

/// Lock or unlock the OS cursor during an active OS-hook gesture hold.
pub fn set_gesture_cursor_locked(locked: bool) {
    GESTURE_CURSOR_LOCKED.store(locked, Ordering::Release);
}

/// Whether the OS cursor is currently locked for a committed gesture hold.
#[must_use]
pub fn gesture_cursor_locked() -> bool {
    GESTURE_CURSOR_LOCKED.load(Ordering::Acquire)
}

/// Non-blocking observer notified when a non-injected physical lock key
/// (`Caps Lock`, `Num Lock`, or `Scroll Lock`) is released on the OS keyboard
/// hook, carrying the resulting OS toggle state (`true` = engaged).
pub type LockKeyObserverSink =
    Arc<dyn Fn(openlogi_core::device::LockKey, bool) + Send + Sync + 'static>;

static LOCK_KEY_OBSERVER_SINK: std::sync::RwLock<Option<LockKeyObserverSink>> =
    std::sync::RwLock::new(None);

/// Install or clear the OS lock-key fallback observer sink.
pub fn set_lock_key_observer_sink(sink: Option<LockKeyObserverSink>) {
    if let Ok(mut guard) = LOCK_KEY_OBSERVER_SINK.write() {
        *guard = sink;
    }
}

/// Notify any installed lock-key observer of an OS lock-key state read.
pub fn notify_lock_key_observer(key: openlogi_core::device::LockKey, engaged: bool) {
    if let Ok(guard) = LOCK_KEY_OBSERVER_SINK.try_read()
        && let Some(sink) = guard.as_ref()
    {
        sink(key, engaged);
    }
}

/// Raw physical keystroke intercepted by the OS keyboard hook while the Flow
/// keyboard tunnel lease is armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowRawKey {
    /// Hardware scan code (Set 1 on Windows).
    pub scan_code: u16,
    /// Whether the key carries the extended (`0xE0`) scan-code prefix.
    pub extended: bool,
    /// `true` on key down, `false` on key up.
    pub pressed: bool,
    /// Platform virtual-key code (`VK_*` on Windows), or `0` when unknown.
    pub vk_code: u16,
}

/// Event emitted from the OS keyboard hook's Flow tunnel fast path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowKeyTunnelEvent {
    /// Forwarded physical key press or release.
    Key(FlowRawKey),
    /// User pressed a local emergency return chord (`Ctrl+Alt+Home` or
    /// `Left Shift + Right Shift + Esc`), immediately disarming interception.
    EmergencyReturn,
}

/// Non-blocking sink receiving intercepted [`FlowKeyTunnelEvent`]s.
///
/// Returning `false` signals backpressure or a closed consumer, causing the
/// hook to disarm the tunnel immediately and fail open locally.
pub type FlowKeyTunnelSink = Arc<dyn Fn(FlowKeyTunnelEvent) -> bool + Send + Sync + 'static>;

static FLOW_TUNNEL_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// Monotonic millisecond deadline (`> 0`) after [`FLOW_TUNNEL_EPOCH`] until
/// which physical keystrokes are intercepted for Flow. `0` means disarmed.
static FLOW_TUNNEL_LEASE_UNTIL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static FLOW_TUNNEL_SINK: std::sync::RwLock<Option<FlowKeyTunnelSink>> =
    std::sync::RwLock::new(None);
/// 256-bit lock-free bitmap tracking physical keys `(scan_code & 0x7f, extended)`
/// that went down locally while the tunnel was disarmed, ensuring their later
/// `KeyUp` always passes through to the local OS even if the tunnel armed in between.
static LOCALLY_HELD_SCANCODES: [std::sync::atomic::AtomicU64; 4] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

fn flow_tunnel_now_ms() -> u64 {
    let epoch = FLOW_TUNNEL_EPOCH.get_or_init(std::time::Instant::now);
    // Add 1 so a live monotonic timestamp is never 0 (which denotes disarmed).
    u64::try_from(epoch.elapsed().as_millis())
        .unwrap_or(u64::MAX - 1)
        .saturating_add(1)
}

fn scancode_bit_coord(scan_code: u16, extended: bool) -> (usize, u64) {
    let slot = ((scan_code as usize) & 0x7f) | (if extended { 0x80 } else { 0 });
    (slot >> 6, 1_u64 << (slot & 63))
}

fn record_local_scancode(scan_code: u16, extended: bool, pressed: bool) {
    let (word, mask) = scancode_bit_coord(scan_code, extended);
    if pressed {
        LOCALLY_HELD_SCANCODES[word].fetch_or(mask, Ordering::AcqRel);
    } else {
        LOCALLY_HELD_SCANCODES[word].fetch_and(!mask, Ordering::AcqRel);
    }
}

fn take_local_scancode_if_held(scan_code: u16, extended: bool) -> bool {
    let (word, mask) = scancode_bit_coord(scan_code, extended);
    (LOCALLY_HELD_SCANCODES[word].fetch_and(!mask, Ordering::AcqRel) & mask) != 0
}

/// Install or clear the non-blocking Flow key-tunnel sink. Clearing the sink
/// also disarms any active tunnel lease immediately.
pub fn set_flow_key_tunnel_sink(sink: Option<FlowKeyTunnelSink>) {
    if sink.is_none() {
        FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
    }
    if let Ok(mut guard) = FLOW_TUNNEL_SINK.write() {
        *guard = sink;
    }
}

/// Arm or renew the Flow keyboard tunnel lease for `duration_ms` from now.
///
/// Even if the async runtime stalls completely, the low-level keyboard hook
/// enforces this monotonic deadline on every keystroke and fails open once it
/// expires. Passing `0` disarms the tunnel immediately.
pub fn arm_flow_key_tunnel_lease(duration_ms: u64) {
    if duration_ms == 0 {
        FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
        return;
    }
    let until = flow_tunnel_now_ms().saturating_add(duration_ms);
    FLOW_TUNNEL_LEASE_UNTIL_MS.store(until, Ordering::Release);
}

/// Immediately disarm Flow keyboard tunnel interception.
pub fn disarm_flow_key_tunnel() {
    FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
}

/// Returns whether the Flow keyboard tunnel lease is currently active and
/// unexpired.
#[must_use]
pub fn is_flow_key_tunnel_armed() -> bool {
    let until = FLOW_TUNNEL_LEASE_UNTIL_MS.load(Ordering::Acquire);
    until != 0 && flow_tunnel_now_ms() <= until
}

/// Evaluate one non-injected physical keystroke against the Flow keyboard
/// tunnel lease and anti-lockout guards.
///
/// Always fails open (`PassThrough`) when disarmed, when the monotonic lease
/// has expired, when the emergency panic chord (`Left Shift + Right Shift + Esc`)
/// is pressed, when a locally-pressed key is being released, or when the sink
/// rejects delivery. Pressing `Ctrl + Alt + Home` disarms the tunnel, emits
/// [`FlowKeyTunnelEvent::EmergencyReturn`], and suppresses the `Home` keystroke.
pub fn try_intercept_flow_tunnel_key(
    key: FlowRawKey,
    both_shifts_held: impl FnOnce() -> bool,
    ctrl_alt_held: impl FnOnce() -> bool,
) -> EventDisposition {
    const VK_ESCAPE_CODE: u16 = 0x1B;
    const VK_HOME_CODE: u16 = 0x24;

    let until = FLOW_TUNNEL_LEASE_UNTIL_MS.load(Ordering::Acquire);
    if until == 0 {
        record_local_scancode(key.scan_code, key.extended, key.pressed);
        return EventDisposition::PassThrough;
    }
    if flow_tunnel_now_ms() > until {
        FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
        record_local_scancode(key.scan_code, key.extended, key.pressed);
        return EventDisposition::PassThrough;
    }

    // Anti-lockout #1: Existing global panic chord (`Left Shift + Right Shift + Esc`)
    // disarms the tunnel immediately and passes straight through to the panic handler.
    if key.vk_code == VK_ESCAPE_CODE && both_shifts_held() {
        FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
        if let Ok(guard) = FLOW_TUNNEL_SINK.try_read()
            && let Some(sink) = guard.as_ref()
        {
            let _ = sink(FlowKeyTunnelEvent::EmergencyReturn);
        }
        record_local_scancode(key.scan_code, key.extended, key.pressed);
        return EventDisposition::PassThrough;
    }

    // Anti-lockout #2: Dedicated local return chord (`Ctrl + Alt + Home`)
    // immediately recalls keyboard & pointer focus without leaking `Home`.
    if key.vk_code == VK_HOME_CODE && ctrl_alt_held() {
        FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
        if key.pressed
            && let Ok(guard) = FLOW_TUNNEL_SINK.try_read()
            && let Some(sink) = guard.as_ref()
        {
            let _ = sink(FlowKeyTunnelEvent::EmergencyReturn);
        }
        return EventDisposition::Suppress;
    }

    // Anti-stuck-modifier guard: if a key went down locally BEFORE the tunnel
    // armed (such as `Ctrl` held while crossing the Flow edge), its `KeyUp`
    // must reach the local OS so the modifier never stays stuck locally.
    if !key.pressed && take_local_scancode_if_held(key.scan_code, key.extended) {
        return EventDisposition::PassThrough;
    }

    let delivered = FLOW_TUNNEL_SINK
        .try_read()
        .ok()
        .and_then(|guard| {
            guard
                .as_ref()
                .map(|sink| sink(FlowKeyTunnelEvent::Key(key)))
        })
        .unwrap_or(false);

    if delivered {
        EventDisposition::Suppress
    } else {
        FLOW_TUNNEL_LEASE_UNTIL_MS.store(0, Ordering::Release);
        record_local_scancode(key.scan_code, key.extended, key.pressed);
        EventDisposition::PassThrough
    }
}

#[cfg(test)]
mod flow_tunnel_tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn flow_tunnel_enforces_lease_expiry_emergency_return_and_local_keyup_passthrough() {
        let _guard = TEST_LOCK.lock().unwrap();
        disarm_flow_key_tunnel();
        let events: Arc<Mutex<Vec<FlowKeyTunnelEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        set_flow_key_tunnel_sink(Some(Arc::new(move |ev| {
            sink_events.lock().unwrap().push(ev);
            true
        })));

        // 1. Disarmed: Ctrl goes down locally and passes through.
        let ctrl_down = FlowRawKey {
            scan_code: 0x1D,
            extended: false,
            pressed: true,
            vk_code: 0x11,
        };
        assert_eq!(
            try_intercept_flow_tunnel_key(ctrl_down, || false, || false),
            EventDisposition::PassThrough
        );

        // 2. Arm tunnel for 500 ms. Releasing the locally-pressed Ctrl MUST pass
        // through locally so local Windows never keeps Ctrl stuck.
        arm_flow_key_tunnel_lease(500);
        assert!(is_flow_key_tunnel_armed());
        let ctrl_up = FlowRawKey {
            pressed: false,
            ..ctrl_down
        };
        assert_eq!(
            try_intercept_flow_tunnel_key(ctrl_up, || false, || false),
            EventDisposition::PassThrough
        );

        // 3. A newly pressed key ('A') is suppressed locally and forwarded to the sink.
        let a_down = FlowRawKey {
            scan_code: 0x1E,
            extended: false,
            pressed: true,
            vk_code: 0x41,
        };
        assert_eq!(
            try_intercept_flow_tunnel_key(a_down, || false, || false),
            EventDisposition::Suppress
        );
        assert_eq!(
            events.lock().unwrap().as_slice(),
            &[FlowKeyTunnelEvent::Key(a_down)]
        );

        // 4. Pressing Ctrl+Alt+Home immediately disarms the tunnel and emits EmergencyReturn.
        let home_down = FlowRawKey {
            scan_code: 0x47,
            extended: true,
            pressed: true,
            vk_code: 0x24,
        };
        assert_eq!(
            try_intercept_flow_tunnel_key(home_down, || false, || true),
            EventDisposition::Suppress
        );
        assert!(!is_flow_key_tunnel_armed());
        assert_eq!(
            events.lock().unwrap().last(),
            Some(&FlowKeyTunnelEvent::EmergencyReturn)
        );

        // 5. Self-expiring lease: arm for 1 ms, wait 5 ms -> automatically fails open.
        arm_flow_key_tunnel_lease(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(
            try_intercept_flow_tunnel_key(a_down, || false, || false),
            EventDisposition::PassThrough
        );
        assert!(!is_flow_key_tunnel_armed());
        set_flow_key_tunnel_sink(None);
    }
}

/// Flip the vertical delta of a scroll [`MouseEvent`], leaving every other
/// variant untouched.
///
/// What `Delivery::run` (macOS and Linux) hands the callback when software
/// scroll inversion applies: the callback must see the same inverted delta
/// that a pass-through event gets written back with, so a suppressed impulse
/// (smoothing, non-1x sensitivity) is reversed too instead of only a
/// forwarded one (#1737).
/// The Windows backend applies it for the system's reversed Scrolling
/// direction, for the same reason (#2291).
pub(crate) fn negate_scroll_y(event: MouseEvent) -> MouseEvent {
    match event {
        MouseEvent::Scroll {
            delta,
            from_trackpad,
            device,
        } => MouseEvent::Scroll {
            delta: delta.negate_y(),
            from_trackpad,
            device,
        },
        other => other,
    }
}

/// The callback's verdict on one captured event, plus what that verdict means
/// for software scroll inversion.
///
/// Shared by every backend that inverts in software so the rule lives in one
/// place: the callback always sees the reversed delta, and the native event is
/// reversed only on its way through.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Delivery {
    /// What the backend does with the native event.
    pub(crate) disposition: EventDisposition,
    /// Whether the backend reverses the native event's vertical scroll before
    /// forwarding it.
    ///
    /// Set only for a pass-through, so the desktop sees the wheel reversed
    /// exactly once: a suppressed impulse is replayed by the agent from the
    /// delta the callback received, which is already reversed.
    pub(crate) invert_native: bool,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Delivery {
    /// Hand `event` to `cb`, applying software scroll inversion when `invert`
    /// is set.
    ///
    /// The callback receives the vertical delta already reversed, so an
    /// impulse the agent intercepts and replays (smoothing, non-1x
    /// sensitivity) comes out reversed as well, not only a forwarded one
    /// (#1737).
    pub(crate) fn run(
        event: HookEvent,
        invert: bool,
        cb: impl FnOnce(HookEvent) -> EventDisposition,
    ) -> Self {
        let event = match event {
            HookEvent::Mouse(mouse) if invert => HookEvent::Mouse(negate_scroll_y(mouse)),
            other => other,
        };
        let disposition = cb(event);
        Self {
            disposition,
            invert_native: invert && disposition == EventDisposition::PassThrough,
        }
    }

    /// An event the backend forwards without consulting the callback, because
    /// it does not translate into a [`MouseEvent`]. Its native form is still
    /// reversed when `invert` is set, so it agrees with the rest of its report.
    #[cfg(target_os = "linux")]
    pub(crate) const fn forwarded(invert: bool) -> Self {
        Self {
            disposition: EventDisposition::PassThrough,
            invert_native: invert,
        }
    }
}

/// Whether the OS hook may suppress/remap a button event from this source.
///
/// Fail-closed on macOS-style attribution: only a known Logitech non-trackpad
/// source is remappable. Unknown / non-Logitech / trackpad sources always pass
/// through so a wedged remap policy can never brick the system pointer.
#[must_use]
pub fn source_is_remappable(device: Option<&EventDevice>) -> bool {
    match device {
        Some(d) if d.is_trackpad_like() => false,
        Some(d) => d.is_logitech(),
        None => false,
    }
}

/// A keyboard event observed by the hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// Platform virtual keycode (macOS: `kVK_*`, e.g. 122 = F1, 53 = Escape).
    pub keycode: u16,
    /// `true` = key down; `false` = key up.
    pub pressed: bool,
    /// Which modifiers were held.
    pub modifiers: KeyModifiers,
}

/// Anything the OS hook can observe. `Mouse` preserves the existing callback
/// payload; `Key` is the keyboard path added by the function-key remapper.
/// Wrapping both in a union means `Hook::start`'s callback widens once and
/// stays stable as further event classes arrive.
#[derive(Clone, Debug)]
pub enum HookEvent {
    /// Mouse button / scroll / move event.
    Mouse(MouseEvent),
    /// Keyboard event (function-key remapper path).
    Key(KeyEvent),
}

/// An event captured at the OS layer.
#[derive(Clone, Debug, PartialEq)]
pub enum MouseEvent {
    /// A mouse button was pressed or released.
    Button {
        /// Which button.
        id: ButtonId,
        /// `true` = button down; `false` = button up.
        pressed: bool,
        /// Best-effort physical source. `None` when the platform cannot
        /// attribute the event (Windows today) or it was synthetic.
        device: Option<EventDevice>,
        /// The devices whose press of `id` this event left without a
        /// recognizable release (macOS's sender-less-event resolver only): an
        /// attribution evicted because its holder became unreadable, lost its
        /// release (e.g. by being unplugged), or its release could not be
        /// told apart from another press's; or an identified press this
        /// sender-less release may have ended. Such a release never reaches
        /// the code that would end the hold the device began, so the runtime
        /// must cancel that hold here instead. Always empty on Linux/Windows
        /// and for every other macOS button event.
        invalidated_sources: Vec<EventDevice>,
    },
    /// A scroll-wheel tick or pixel-precise continuous scroll.
    Scroll {
        /// Signed two-axis distance with its native unit preserved.
        delta: ScrollDelta,
        /// `true` when the OS attributes this scroll to a trackpad / Magic Mouse
        /// gesture rather than a mouse wheel, so a consumer can transform the
        /// wheel while leaving native trackpad scrolling alone (issue #126).
        ///
        /// On macOS this is resolved from the `IOHIDEvent` sender's IOKit device
        /// identity, because Logitech free-spin wheels can carry the same phase
        /// flags as a trackpad. Sender-less events fall back to the phase fields.
        /// Always `false` on Linux/Windows, where the wheel and trackpad arrive
        /// as distinct event types rather than one flagged stream.
        from_trackpad: bool,
        /// Best-effort physical source of the scroll event. `None` means the
        /// platform could not attribute the event to a device, or the event was
        /// synthetic.
        device: Option<EventDevice>,
    },
    /// Pointer movement, in device units. Emitted so a held gesture button can
    /// accumulate a swipe; the callback passes these through (the cursor keeps
    /// moving) and only reads them while a gesture button is down.
    Moved {
        /// Positive = right, negative = left.
        delta_x: i32,
        /// Positive = down, negative = up.
        delta_y: i32,
    },
    /// The OS interrupted event capture (on macOS, the tap was disabled by a
    /// timeout or by competing user input). Any in-progress gesture hold must be
    /// cancelled: a button-up dropped during the gap would otherwise leave a
    /// stale hold that the next stray pointer move turns into a phantom swipe.
    /// Carries no data and is always passed through.
    CaptureInterrupted,
}

/// What the hook callback wants the OS to do with the captured event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventDisposition {
    /// Let the event reach its original target unchanged.
    PassThrough,
    /// Drop the event; the target application never sees it.
    Suppress,
}

/// Where in the event stream a tap is inserted (macOS `CGEventTapLocation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapLocation {
    /// `kCGHIDEventTap` - the lowest level, ahead of the window server. An
    /// *active* tap here gates raw device input for the whole system, so a slow
    /// or wedged owner adds latency to every event. This is where OpenLogi (and
    /// Logi Options+) install.
    Hid,
    /// `kCGSessionEventTap` - scoped to the current login session.
    Session,
    /// `kCGAnnotatedSessionEventTap` - session tap that also sees annotations.
    AnnotatedSession,
    /// A location value newer than this enum knows about.
    Other(u32),
}

/// A live event tap installed somewhere in the system, as reported by
/// [`Hook::list_event_taps`]. Read-only diagnostic snapshot - enumerating taps
/// needs no Accessibility grant and any process in the session sees them all.
///
/// The per-tap latency figures `CGEventTapInformation` carries are deliberately
/// omitted: empirically they hold uninitialised sentinel values that change
/// between samples, so they are not a trustworthy lag signal.
#[derive(Clone, Debug)]
pub struct EventTapInfo {
    /// The system-assigned tap identifier.
    pub tap_id: u32,
    /// Where the tap sits in the event stream.
    pub location: TapLocation,
    /// `true` for an *active* tap (`kCGEventTapOptionDefault`) that can modify
    /// or suppress events; `false` for a passive *listen-only* tap, which
    /// physically cannot stall input.
    pub active: bool,
    /// Whether the tap is currently enabled (servicing events).
    pub enabled: bool,
    /// PID of the process that installed the tap.
    pub owner_pid: i32,
    /// Best-effort executable file name of the owner, or `None` if the process
    /// has exited or its path is unreadable.
    pub owner_name: Option<String>,
    /// PID of the single process whose events this tap intercepts, or `None`
    /// for a global tap (one that sees every process's events).
    pub target_pid: Option<i32>,
}

impl EventTapInfo {
    /// `true` when this tap sits *active* at the [`TapLocation::Hid`] level and
    /// is enabled - the one configuration that inserts the owner into the path
    /// of every event and can therefore add latency system-wide. Listen-only,
    /// disabled, or session-level taps cannot stall input this way.
    #[must_use]
    pub fn gates_input(&self) -> bool {
        self.active && self.enabled && self.location == TapLocation::Hid
    }

    /// If this tap's owner is a known third-party input driver that competes
    /// with OpenLogi for the mouse stream, return its product name - used to
    /// warn the user about a likely pointer-lag cause.
    ///
    /// Matches on the owner executable name only; callers should combine it with
    /// [`Self::gates_input`] so a competitor's *inactive* helper isn't flagged.
    #[must_use]
    pub fn known_input_conflict(&self) -> Option<&'static str> {
        // (lower-cased executable-name substring, product display name). Brand
        // names are not localised; only the surrounding warning copy is.
        const KNOWN: &[(&str, &str)] = &[
            ("logioptionsplus", "Logi Options+"),
            ("logioptions", "Logitech Options"),
            ("logimgr", "Logitech Options"),
            ("lccdaemon", "Logitech Control Center"),
            ("steermouse", "SteerMouse"),
            ("bettermouse", "BetterMouse"),
            ("usboverdrive", "USB Overdrive"),
            ("mac mouse fix", "Mac Mouse Fix"),
            ("linearmouse", "LinearMouse"),
            ("smoothscroll", "SmoothScroll"),
        ];
        let name = self.owner_name.as_deref()?.to_ascii_lowercase();
        KNOWN
            .iter()
            .find(|(needle, _)| name.contains(needle))
            .map(|&(_, label)| label)
    }
}

/// Errors that [`Hook::start`] and related functions can produce.
///
/// The same shape on every target: a platform-conditional enum would compile on
/// the maintainer's macOS and break an exhaustive `match` on Linux, and one
/// unreachable variant costs nothing.
#[derive(Debug, thiserror::Error)]
pub enum HookError {
    /// This platform has no hook implementation (neither macOS, Linux, nor
    /// Windows).
    #[error("mouse event hook is not supported on this platform")]
    Unsupported,
    /// macOS Accessibility permission has not been granted to this process.
    #[error(
        "macOS Accessibility permission is required to capture mouse events; \
         grant it in System Settings -> Privacy & Security -> Accessibility"
    )]
    AccessibilityDenied,
    /// `CGEventTapCreate` returned null, or the run loop source could not be
    /// created. The inner string carries the context.
    #[error("CGEventTap setup failed: {0}")]
    MacOsTap(String),
    /// No mouse device was found under `/dev/input`. Either no pointing device
    /// is connected, or the process lacks read permission on the device nodes
    /// (add the user to the `input` group, or add a `udev` rule).
    #[error(
        "no mouse device found under /dev/input; \
         ensure a pointing device is connected and the process has read permission \
         (add user to the `input` group or add a udev rule)"
    )]
    NoDeviceFound,
    /// A Linux-specific I/O error occurred while setting up or running the hook.
    #[error("Linux input error: {0}")]
    Linux(#[source] std::io::Error),
    /// `SetWindowsHookExW` failed, or the hook thread could not be started.
    #[error("Windows mouse hook setup failed: {0}")]
    WindowsHook(String),
}

/// Everything one operating system has to provide for [`Hook`] to work.
///
/// Exactly one backend is compiled in - see the `Backend` alias below - so this
/// is a compile-time contract, not runtime polymorphism. It earns its place by
/// keeping the crate's per-OS `cfg` down to that single site, and by making the
/// platform surface a list the compiler checks instead of a naming convention.
/// Everything only some platforms can answer carries its do-nothing default
/// here, so a backend implements exactly what it has.
trait HookBackend {
    /// Whatever the platform holds on to while the hook runs; handed back to
    /// [`Self::stop`] to tear it down.
    type Running;

    /// Install the hook. [`Hook::start`] documents the contract owed to callers.
    fn start(
        cb: impl Fn(HookEvent) -> EventDisposition + Send + Sync + 'static,
    ) -> Result<Self::Running, HookError>;

    /// Stop the hook and join its threads.
    fn stop(running: Self::Running);

    /// Whether the platform worker is still delivering events. Backends whose
    /// workers are joined only during teardown have no separate terminal
    /// state, so their live handle is sufficient by default.
    fn is_running(_running: &Self::Running) -> bool {
        true
    }

    /// See [`Hook::has_accessibility`]. Platforms that gate the hook below the
    /// privacy layer answer `true`.
    fn has_accessibility() -> bool {
        true
    }

    /// See [`Hook::prompt_accessibility`]. Nothing to prompt for by default.
    fn prompt_accessibility() {}

    /// See [`Hook::list_event_taps`]. Empty where the OS keeps no tap registry.
    fn list_event_taps() -> Vec<EventTapInfo> {
        Vec::new()
    }

    /// See [`crate::frontmost_application`].
    fn frontmost_app() -> Option<ForegroundApp> {
        None
    }

    /// See [`crate::cursor_position`].
    fn cursor_position() -> Option<CursorPosition> {
        None
    }
}

/// The backend for a platform with no hook: every default, and a
/// [`HookBackend::start`] that can only fail. Compiled only where it is the
/// one selected below, so it never sits unused in a real build.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
struct Unsupported;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl HookBackend for Unsupported {
    /// Uninhabited, so [`Hook`] can never hold a running hook here.
    type Running = std::convert::Infallible;

    fn start(
        _cb: impl Fn(HookEvent) -> EventDisposition + Send + Sync + 'static,
    ) -> Result<Self::Running, HookError> {
        Err(HookError::Unsupported)
    }

    fn stop(running: Self::Running) {
        match running {}
    }
}

// The backend this build talks to - the crate's one platform switch.
cfg_select! {
    target_os = "macos" => { type Backend = macos::Backend; }
    target_os = "linux" => { type Backend = linux::Backend; }
    target_os = "windows" => { type Backend = windows::Backend; }
    _ => { type Backend = Unsupported; }
}

/// A running OS-level mouse hook. Call [`Hook::stop`] to tear down.
///
/// On macOS a dedicated thread runs a `CFRunLoop` draining a `CGEventTap`.
/// On Linux one thread per physical mouse device reads `evdev` events and
/// re-injects pass-through events via a `uinput` virtual device. On Windows a
/// dedicated thread owns a `WH_MOUSE_LL` hook and pumps its message loop.
/// Call `stop` (or let the value drop) to shut down all threads and release
/// grabbed devices.
pub struct Hook {
    inner: Option<<Backend as HookBackend>::Running>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Hook {
    /// Install the input hook and start delivering events to `cb`.
    ///
    /// The callback runs on a private background thread for every mouse
    /// button, scroll, or (macOS / Windows) keyboard event. It must return
    /// [`EventDisposition`] quickly - blocking it stalls input delivery
    /// system-wide.
    ///
    /// On macOS, returns [`HookError::AccessibilityDenied`] when Accessibility
    /// permission has not been granted. On Linux, returns
    /// `HookError::NoDeviceFound` when no mouse device is accessible (key
    /// events are not yet captured there). On Windows, installs `WH_MOUSE_LL`
    /// and `WH_KEYBOARD_LL` low-level hooks.
    pub fn start(
        cb: impl Fn(HookEvent) -> EventDisposition + Send + Sync + 'static,
    ) -> Result<Self, HookError> {
        Backend::start(cb).map(|inner| Self { inner: Some(inner) })
    }

    /// Stop the hook and release OS resources.
    ///
    /// Signals background threads to exit and blocks until they join. Calling
    /// this explicitly is preferred over relying on `Drop` when errors in
    /// cleanup should be visible. `Drop` calls this automatically.
    pub fn stop(mut self) {
        self.shutdown();
    }

    /// Whether the platform worker is still able to deliver events.
    ///
    /// A Windows message-pump error is terminal: the worker clears its callback
    /// so native input passes through, and this method then returns `false`
    /// even though the [`Hook`] handle has not yet been dropped.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.inner.as_ref().is_some_and(Backend::is_running)
    }

    /// Tear down the platform hook if it is still running. Idempotent: the
    /// first call takes `inner`, so the `Drop` after an explicit [`Self::stop`]
    /// is a no-op.
    fn shutdown(&mut self) {
        if let Some(inner) = self.inner.take() {
            Backend::stop(inner);
        }
    }

    /// Returns `true` when the process has the permissions required to install
    /// the hook.
    ///
    /// On macOS this is a live capability check, not just a read of the
    /// Accessibility trust flag: that flag keeps reporting `true` after the
    /// user deletes the app's row from System Settings, so it is paired with a
    /// throwaway event tap that only succeeds while the grant really stands.
    /// Poll it for as long as a hook is installed - an active tap that outlives
    /// its permission wedges system input until reboot. On Linux and Windows
    /// this always returns `true`; those platforms enforce permissions at a
    /// lower layer (device-node ownership / group membership on Linux; the
    /// Windows low-level hook needs no separate privacy grant).
    #[must_use]
    pub fn has_accessibility() -> bool {
        Backend::has_accessibility()
    }

    /// Show the macOS Accessibility permission dialog and register this
    /// process in System Settings -> Privacy & Security -> Accessibility.
    ///
    /// Unlike [`Self::has_accessibility`], this passes the
    /// `kAXTrustedCheckOptionPrompt` option, so macOS surfaces the native
    /// "open System Settings" dialog the first time and lists the app there
    /// (otherwise the user would have to add the binary by hand). Called for
    /// its side effect; the resulting trust state is observed separately via
    /// [`Self::has_accessibility`]. No-op on non-macOS.
    pub fn prompt_accessibility() {
        Backend::prompt_accessibility();
    }

    /// Enumerate every event tap currently installed in this login session.
    ///
    /// A read-only diagnostic snapshot for spotting input contention - e.g. a
    /// competing app holding an *active* [`TapLocation::Hid`] tap (the classic
    /// "another driver is also intercepting the mouse" cause of pointer lag),
    /// or OpenLogi's own tap being unexpectedly disabled. Needs no Accessibility
    /// grant; the call sees every process's taps regardless of who asks.
    ///
    /// Returns an empty vector on non-macOS targets, which have no equivalent
    /// global tap registry.
    #[must_use]
    pub fn list_event_taps() -> Vec<EventTapInfo> {
        Backend::list_event_taps()
    }
}

/// Return the currently frontmost application.
///
/// [`ForegroundApp::id`] defines the platform-specific identifier that per-app
/// profiles match. [`ForegroundApp::display_name`] is the platform's application
/// name, falling back to the identifier.
///
/// `None` when no app is frontmost, when reading fails, or on an unsupported
/// platform - including a pure-Wayland session with no backend (see
/// `linux::detect_frontmost_source`). Costs one X11 round-trip on Linux and a
/// handful of `objc_msgSend`s on macOS. Callers can use
/// [`watch_frontmost_application_changes`] to drive reads from native platform
/// events instead of polling.
#[must_use]
pub fn frontmost_application() -> Option<ForegroundApp> {
    Backend::frontmost_app()
}

/// Return the Safari process captured by the latest macOS foreground-app
/// observation without querying AppKit on the caller's thread.
///
/// This is a nonblocking atomic snapshot for input callbacks. It returns
/// `None` when Safari is not frontmost and on non-macOS platforms.
#[must_use]
pub fn frontmost_safari_pid() -> Option<i32> {
    #[cfg(target_os = "macos")]
    {
        macos::frontmost_safari_pid()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Whether macOS Secure Event Input is on in this login session.
///
/// While it is, macOS delivers no key presses to any event tap - this crate's
/// included - so [`HookEvent::Key`] stops arriving and key bindings do not
/// fire. Mouse events keep arriving. Always `false` off macOS, where no such
/// mode exists.
#[must_use]
pub fn secure_input_enabled() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::secure_input_enabled()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// The app macOS attributes Secure Event Input to.
///
/// The attribution is the window server's: a background process that turns
/// it on is attributed to the frontmost app. `None` when it is off, when the
/// pid does not resolve to a running app, and always off macOS.
#[must_use]
pub fn secure_input_app() -> Option<ForegroundApp> {
    #[cfg(target_os = "macos")]
    {
        macos::secure_input_app()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Failure to install or operate a native foreground-application observer.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ForegroundApplicationObserverError {
    /// This target has no foreground-application event source.
    #[error("foreground-application observation is unsupported on this platform")]
    Unsupported,
    /// The selected platform observer failed.
    #[error("foreground-application observer failed: {0}")]
    Platform(String),
}

/// RAII owner of the current platform's foreground-application observer.
///
/// Dropping this value synchronously unregisters the native observer and stops
/// any worker it owns.
#[must_use]
pub struct ForegroundApplicationObserver {
    #[cfg(target_os = "macos")]
    platform: macos::ForegroundApplicationObserver,
    #[cfg(target_os = "linux")]
    platform: linux::ForegroundApplicationObserver,
    #[cfg(target_os = "windows")]
    platform: windows::foreground::ForegroundApplicationObserver,
}

impl ForegroundApplicationObserver {
    /// Return an error if a fallible observer worker has stopped delivering.
    ///
    /// Native macOS registration has no independently observable worker
    /// health, so it relies on the consumer's idle recovery read.
    pub fn check_health(&self) -> Result<(), ForegroundApplicationObserverError> {
        #[cfg(target_os = "linux")]
        {
            self.platform
                .check_health()
                .map_err(|error| ForegroundApplicationObserverError::Platform(error.to_owned()))
        }
        #[cfg(target_os = "windows")]
        {
            self.platform
                .check_health()
                .map_err(|error| ForegroundApplicationObserverError::Platform(error.to_string()))
        }
        #[cfg(target_os = "macos")]
        {
            let _ = &self.platform;
            Ok(())
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            Err(ForegroundApplicationObserverError::Unsupported)
        }
    }
}

/// Observe native foreground-application changes.
///
/// The callback is an invalidation, not another source of application identity:
/// call [`frontmost_application`] to read the authoritative current value. It
/// may run on any thread, must return quickly, and is invoked once after native
/// registration so the consumer can seed its state without a polling read.
pub fn watch_frontmost_application_changes(
    on_change: impl Fn() + Send + Sync + 'static,
) -> Result<ForegroundApplicationObserver, ForegroundApplicationObserverError> {
    let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(on_change);

    #[cfg(target_os = "macos")]
    {
        let native_callback = Arc::clone(&on_change);
        let platform = macos::watch_frontmost_application_activations(move |_| native_callback());
        on_change();
        Ok(ForegroundApplicationObserver { platform })
    }
    #[cfg(target_os = "linux")]
    {
        let platform = linux::watch_frontmost_application_activations(move |_| on_change())
            .map_err(|error| ForegroundApplicationObserverError::Platform(error.to_string()))?;
        Ok(ForegroundApplicationObserver { platform })
    }
    #[cfg(target_os = "windows")]
    {
        let platform = windows::foreground::watch_frontmost_application_activations(move |_| {
            on_change();
        })
        .map_err(|error| ForegroundApplicationObserverError::Platform(error.to_string()))?;
        Ok(ForegroundApplicationObserver { platform })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = on_change;
        Err(ForegroundApplicationObserverError::Unsupported)
    }
}

/// Observe macOS foreground-application activations.
///
/// Each callback carries the application from AppKit's activation notification;
/// it may run on any thread and must return quickly. Dropping the returned
/// handle unregisters the native observer and releases its block.
#[cfg(target_os = "macos")]
pub fn watch_frontmost_application_activations(
    on_activation: impl Fn(Option<ForegroundApp>) + Send + Sync + 'static,
) -> ForegroundApplicationObserver {
    ForegroundApplicationObserver {
        platform: macos::watch_frontmost_application_activations(on_activation),
    }
}

/// Return the current global cursor position without installing an input hook.
///
/// Returns `None` on unsupported platforms and on native Wayland, where the
/// compositor deliberately does not expose global pointer coordinates.
#[must_use]
pub fn cursor_position() -> Option<CursorPosition> {
    Backend::cursor_position()
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(any(target_os = "windows", test))]
mod windows;

#[cfg(test)]
mod tests;
