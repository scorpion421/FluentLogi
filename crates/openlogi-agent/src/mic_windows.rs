//! Windows CoreAudio global microphone mute via raw COM vtable FFI.
//!
//! Uses `IMMDeviceEnumerator` -> `IMMDevice` -> `IAudioEndpointVolume` on the
//! default capture communications endpoint (falling back to the default capture
//! console endpoint) with zero extra crates beyond `windows-sys`.

#![expect(
    unsafe_code,
    reason = "raw CoreAudio COM vtable FFI for global microphone mute"
)]

use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::core::GUID;

/// `CLSID_MMDeviceEnumerator` (`BCDE0395-E52F-467C-8E3D-C4579291692E`).
static CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xBCDE_0395,
    data2: 0xE52F,
    data3: 0x467C,
    data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
};

/// `IID_IMMDeviceEnumerator` (`A95664D2-9614-4F35-A746-DE8DB63617E6`).
static IID_IMM_DEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xA956_64D2,
    data2: 0x9614,
    data3: 0x4F35,
    data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
};

/// `IID_IAudioEndpointVolume` (`5CDF2C82-841E-4546-9722-0CF74078229A`).
static IID_I_AUDIO_ENDPOINT_VOLUME: GUID = GUID {
    data1: 0x5CDF_2C82,
    data2: 0x841E,
    data3: 0x4546,
    data4: [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A],
};

/// `EDataFlow::eRender`.
const E_RENDER: i32 = 0;
/// `EDataFlow::eCapture`.
const E_CAPTURE: i32 = 1;
/// `ERole::eConsole`.
const E_CONSOLE: i32 = 0;
/// `ERole::eMultimedia`.
const E_MULTIMEDIA: i32 = 1;
/// `ERole::eCommunications`.
const E_COMMUNICATIONS: i32 = 2;
/// `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` (`0x80070490`).
const E_NOTFOUND: i32 = -2_147_023_728;

/// RAII guard for per-thread COM initialization.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: `CoInitializeEx` with a null reserved pointer is safe on any
        // thread; `Drop` calls `CoUninitialize` only when this call succeeded
        // with `S_OK` or `S_FALSE`.
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED.cast_unsigned()) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM in STA mode; CoreAudio calls still
            // succeed without matching `CoUninitialize`.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("CoInitializeEx failed: {hr:#010x}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: balanced with a successful `CoInitializeEx` on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// RAII wrapper around a non-null COM interface pointer that calls
/// `IUnknown::Release` on drop.
struct ComPtr(*mut c_void);

impl ComPtr {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    /// Read a COM vtable slot pointer.
    ///
    /// # Safety
    /// Caller must ensure `self.0` points to a valid COM object whose vtable
    /// contains at least `index + 1` entries.
    unsafe fn vtable_entry(&self, index: usize) -> *const c_void {
        // SAFETY: every COM interface starts with a pointer to its vtable array.
        let vtable = unsafe { *self.0.cast::<*const *const c_void>() };
        // SAFETY: caller guarantees `index` is within the interface's vtable.
        unsafe { *vtable.add(index) }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if self.0.is_null() {
            return;
        }
        // SAFETY: slot 2 on every COM interface is `IUnknown::Release`.
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute::<
                *const c_void,
                unsafe extern "system" fn(*mut c_void) -> u32,
            >(
                self.vtable_entry(2)
            );
            let _ = release(self.0);
        }
    }
}

type GetDefaultAudioEndpointFn =
    unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
type ActivateFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, u32, *mut c_void, *mut *mut c_void) -> i32;
type SetMuteFn = unsafe extern "system" fn(*mut c_void, i32, *const GUID) -> i32;
type GetMuteFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
type GetMasterVolumeLevelScalarFn = unsafe extern "system" fn(*mut c_void, *mut f32) -> i32;

/// Open the default capture endpoint's `IAudioEndpointVolume` interface,
/// preferring `eCommunications` and falling back to `eConsole`.
fn open_default_capture_volume() -> Result<Option<ComPtr>, String> {
    let mut enumerator_raw: *mut c_void = ptr::null_mut();
    // SAFETY: valid CLSID/IID pointers and out-pointer; wrapped in `ComPtr` on success.
    let hr = unsafe {
        CoCreateInstance(
            &raw const CLSID_MM_DEVICE_ENUMERATOR,
            ptr::null_mut(),
            CLSCTX_ALL,
            &raw const IID_IMM_DEVICE_ENUMERATOR,
            &raw mut enumerator_raw,
        )
    };
    if hr < 0 || enumerator_raw.is_null() {
        return Err(format!(
            "CoCreateInstance(MMDeviceEnumerator) failed: {hr:#010x}"
        ));
    }
    let enumerator = ComPtr(enumerator_raw);

    let device = if let Ok(Some(dev)) = get_default_capture_device(&enumerator, E_COMMUNICATIONS) {
        dev
    } else {
        let Some(dev) = get_default_capture_device(&enumerator, E_CONSOLE)? else {
            return Ok(None);
        };
        dev
    };

    let mut volume_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `IMMDevice::Activate` is vtable slot 3 on `IMMDevice`.
    let hr = unsafe {
        let activate: ActivateFn =
            std::mem::transmute::<*const c_void, ActivateFn>(device.vtable_entry(3));
        activate(
            device.as_ptr(),
            &raw const IID_I_AUDIO_ENDPOINT_VOLUME,
            CLSCTX_ALL,
            ptr::null_mut(),
            &raw mut volume_raw,
        )
    };
    if hr < 0 || volume_raw.is_null() {
        return Err(format!(
            "IMMDevice::Activate(IAudioEndpointVolume) failed: {hr:#010x}"
        ));
    }
    Ok(Some(ComPtr(volume_raw)))
}

fn get_default_capture_device(enumerator: &ComPtr, role: i32) -> Result<Option<ComPtr>, String> {
    get_default_endpoint_device(enumerator, E_CAPTURE, role)
}

fn get_default_endpoint_device(
    enumerator: &ComPtr,
    data_flow: i32,
    role: i32,
) -> Result<Option<ComPtr>, String> {
    let mut device_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `IMMDeviceEnumerator::GetDefaultAudioEndpoint` is vtable slot 4.
    let hr = unsafe {
        let get_default: GetDefaultAudioEndpointFn = std::mem::transmute::<
            *const c_void,
            GetDefaultAudioEndpointFn,
        >(enumerator.vtable_entry(4));
        get_default(enumerator.as_ptr(), data_flow, role, &raw mut device_raw)
    };
    if hr == E_NOTFOUND {
        return Ok(None);
    }
    if hr < 0 || device_raw.is_null() {
        return Err(format!(
            "IMMDeviceEnumerator::GetDefaultAudioEndpoint(flow={data_flow}, role={role}) failed: {hr:#010x}"
        ));
    }
    Ok(Some(ComPtr(device_raw)))
}

fn open_default_render_volume() -> Result<Option<ComPtr>, String> {
    let mut enumerator_raw: *mut c_void = ptr::null_mut();
    // SAFETY: valid CLSID/IID pointers and out-pointer; wrapped in `ComPtr` on success.
    let hr = unsafe {
        CoCreateInstance(
            &raw const CLSID_MM_DEVICE_ENUMERATOR,
            ptr::null_mut(),
            CLSCTX_ALL,
            &raw const IID_IMM_DEVICE_ENUMERATOR,
            &raw mut enumerator_raw,
        )
    };
    if hr < 0 || enumerator_raw.is_null() {
        return Err(format!(
            "CoCreateInstance(MMDeviceEnumerator) failed: {hr:#010x}"
        ));
    }
    let enumerator = ComPtr(enumerator_raw);

    let device =
        if let Ok(Some(dev)) = get_default_endpoint_device(&enumerator, E_RENDER, E_MULTIMEDIA) {
            dev
        } else {
            let Some(dev) = get_default_endpoint_device(&enumerator, E_RENDER, E_CONSOLE)? else {
                return Ok(None);
            };
            dev
        };

    let mut volume_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `IMMDevice::Activate` is vtable slot 3 on `IMMDevice`.
    let hr = unsafe {
        let activate: ActivateFn =
            std::mem::transmute::<*const c_void, ActivateFn>(device.vtable_entry(3));
        activate(
            device.as_ptr(),
            &raw const IID_I_AUDIO_ENDPOINT_VOLUME,
            CLSCTX_ALL,
            ptr::null_mut(),
            &raw mut volume_raw,
        )
    };
    if hr < 0 || volume_raw.is_null() {
        return Err(format!(
            "IMMDevice::Activate(IAudioEndpointVolume) failed: {hr:#010x}"
        ));
    }
    Ok(Some(ComPtr(volume_raw)))
}

fn get_master_volume_scalar(volume: &ComPtr) -> Result<f32, String> {
    let mut level: f32 = 0.0;
    // SAFETY: `IAudioEndpointVolume::GetMasterVolumeLevelScalar` is vtable slot 9.
    let hr = unsafe {
        let get_scalar: GetMasterVolumeLevelScalarFn = std::mem::transmute::<
            *const c_void,
            GetMasterVolumeLevelScalarFn,
        >(volume.vtable_entry(9));
        get_scalar(volume.as_ptr(), &raw mut level)
    };
    if hr < 0 {
        return Err(format!(
            "IAudioEndpointVolume::GetMasterVolumeLevelScalar failed: {hr:#010x}"
        ));
    }
    Ok(level.clamp(0.0, 1.0))
}

fn get_mute(volume: &ComPtr) -> Result<bool, String> {
    let mut muted: i32 = 0;
    // SAFETY: `IAudioEndpointVolume::GetMute` is vtable slot 15.
    let hr = unsafe {
        let get_mute_fn: GetMuteFn =
            std::mem::transmute::<*const c_void, GetMuteFn>(volume.vtable_entry(15));
        get_mute_fn(volume.as_ptr(), &raw mut muted)
    };
    if hr < 0 {
        return Err(format!("IAudioEndpointVolume::GetMute failed: {hr:#010x}"));
    }
    Ok(muted != 0)
}

fn set_mute(volume: &ComPtr, muted: bool) -> Result<(), String> {
    // SAFETY: `IAudioEndpointVolume::SetMute` is vtable slot 14.
    let hr = unsafe {
        let set_mute_fn: SetMuteFn =
            std::mem::transmute::<*const c_void, SetMuteFn>(volume.vtable_entry(14));
        set_mute_fn(volume.as_ptr(), i32::from(muted), ptr::null())
    };
    if hr < 0 {
        return Err(format!("IAudioEndpointVolume::SetMute failed: {hr:#010x}"));
    }
    Ok(())
}

/// Read the system default speaker/headphone volume percentage (`0..=100`) and
/// mute state (`Ok(None)` when no render endpoint is present).
pub(crate) fn read_master_speaker_volume() -> Result<Option<(u8, bool)>, String> {
    let _com = ComGuard::init()?;
    let Some(volume) = open_default_render_volume()? else {
        return Ok(None);
    };
    let scalar = get_master_volume_scalar(&volume)?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "scalar is clamped to 0.0..=1.0 so rounded percentage is in 0..=100"
    )]
    let percent = (scalar * 100.0).round() as u8;
    let muted = get_mute(&volume)?;
    Ok(Some((percent, muted)))
}

/// Read the system default microphone mute state (`Ok(None)` when no capture
/// endpoint is present).
pub(crate) fn read_mic_mute() -> Result<Option<bool>, String> {
    let _com = ComGuard::init()?;
    let Some(volume) = open_default_capture_volume()? else {
        return Ok(None);
    };
    Ok(Some(get_mute(&volume)?))
}

/// Set the system default microphone mute state and return the resulting state.
pub(crate) fn set_mic_mute(muted: bool) -> Result<bool, String> {
    let _com = ComGuard::init()?;
    let Some(volume) = open_default_capture_volume()? else {
        return Err("no active capture microphone found".to_string());
    };
    set_mute(&volume, muted)?;
    Ok(muted)
}

/// Toggle the system default microphone mute state and return the new state.
pub(crate) fn toggle_mic_mute() -> Result<bool, String> {
    let _com = ComGuard::init()?;
    let Some(volume) = open_default_capture_volume()? else {
        return Err("no active capture microphone found".to_string());
    };
    let current = get_mute(&volume)?;
    let next = !current;
    set_mute(&volume, next)?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids_match_windows_sdk_constants() {
        assert_eq!(CLSID_MM_DEVICE_ENUMERATOR.data1, 0xBCDE_0395);
        assert_eq!(IID_IMM_DEVICE_ENUMERATOR.data1, 0xA956_64D2);
        assert_eq!(IID_I_AUDIO_ENDPOINT_VOLUME.data1, 0x5CDF_2C82);
    }
}
