#![expect(unsafe_code, reason = "Win32 clipboard and global-memory FFI")]

use std::{
    collections::VecDeque,
    ffi::{OsString, c_void},
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr, slice,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    thread,
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        LibraryLoader::GetModuleHandleW,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
    },
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
};

use super::{
    ClipboardError, ClipboardProvider, ClipboardSnapshot, DEFAULT_MAX_FILE_TRANSFER_BYTES,
    MAX_CLIPBOARD_BYTES, RemoteClipboardPayload, bmp_to_dib, collect_local_files_with_limit,
    decode_cf_hdrop_utf16, decode_cf_html, decode_utf16le_nul, default_staging_root, dib_to_bmp,
    encode_cf_hdrop_utf16, encode_cf_html, encode_utf16le_nul, prune_stale_staging_dirs,
    stage_remote_files_with_limit, trim_png_padding,
};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

const OPEN_RETRIES: usize = 10;
const OPEN_RETRY_DELAY: Duration = Duration::from_millis(8);
const MAX_STAGED_GENERATIONS: usize = 8;

/// Win32 clipboard provider supporting UTF-8 text (`CF_UNICODETEXT`), PNG
/// (`"PNG"`), DIB/BMP (`CF_DIB`), and staged files (`CF_HDROP`) with zero-lock
/// sequence polling and self-write echo suppression.
#[derive(Debug)]
pub struct SystemClipboard {
    staging_root: PathBuf,
    max_file_bytes: u64,
    state: Mutex<Win32ClipboardState>,
}

#[derive(Debug)]
struct Win32ClipboardState {
    last_polled_seq: u64,
    suppressed_seq: Option<u64>,
    last_digest: Option<[u8; 32]>,
    staged_dirs: VecDeque<PathBuf>,
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClipboard {
    /// Creates a system clipboard handle staging incoming files under
    /// `%TEMP%/FluentLogi/FlowClipboard`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_staging_root(default_staging_root())
    }

    /// Creates a system clipboard handle with an explicit staging directory.
    #[must_use]
    pub fn with_staging_root(staging_root: PathBuf) -> Self {
        Self::with_staging_root_and_limit(staging_root, DEFAULT_MAX_FILE_TRANSFER_BYTES)
    }

    /// Creates a system clipboard handle with an explicit staging directory
    /// and configurable cumulative file transfer limit (`0` = unlimited),
    /// pruning stale staging generations left by prior sessions.
    #[must_use]
    pub fn with_staging_root_and_limit(staging_root: PathBuf, max_file_bytes: u64) -> Self {
        prune_stale_staging_dirs(&staging_root, MAX_STAGED_GENERATIONS);
        let initial_seq = current_sequence_number();
        Self {
            staging_root,
            max_file_bytes,
            state: Mutex::new(Win32ClipboardState {
                last_polled_seq: initial_seq,
                suppressed_seq: None,
                last_digest: None,
                staged_dirs: VecDeque::new(),
            }),
        }
    }
}

impl ClipboardProvider for SystemClipboard {
    fn sequence_number(&self) -> u64 {
        current_sequence_number()
    }

    fn poll_local_change(&self) -> Result<Option<ClipboardSnapshot>, ClipboardError> {
        let seq = current_sequence_number();
        if seq == 0 {
            return Ok(None);
        }
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if seq == state.last_polled_seq || state.suppressed_seq == Some(seq) {
                return Ok(None);
            }
        }

        let (text, html, image_png, image_bmp, drop_paths) = read_system_clipboard()?;
        let files = if drop_paths.is_empty() {
            Vec::new()
        } else {
            collect_local_files_with_limit(&drop_paths, self.max_file_bytes)?
        };
        let snapshot = ClipboardSnapshot {
            text,
            html,
            image_png,
            image_bmp,
            files,
        };

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let post_seq = current_sequence_number();
        if state.suppressed_seq == Some(seq) || state.suppressed_seq == Some(post_seq) {
            state.last_polled_seq = state.last_polled_seq.max(post_seq);
            return Ok(None);
        }
        if post_seq != seq {
            // Clipboard changed mid-read; let the next poll capture a consistent snapshot.
            return Ok(None);
        }
        state.last_polled_seq = state.last_polled_seq.max(seq);
        if snapshot.is_empty() {
            return Ok(None);
        }
        snapshot.validate_with_limit(self.max_file_bytes)?;
        let digest = snapshot.content_digest();
        if state.last_digest == Some(digest) {
            return Ok(None);
        }
        state.last_digest = Some(digest);
        Ok(Some(snapshot))
    }

    fn capture_current(&self) -> Result<Option<ClipboardSnapshot>, ClipboardError> {
        let (text, html, image_png, image_bmp, drop_paths) = read_system_clipboard()?;
        let files = if drop_paths.is_empty() {
            Vec::new()
        } else {
            collect_local_files_with_limit(&drop_paths, self.max_file_bytes)?
        };
        let snapshot = ClipboardSnapshot {
            text,
            html,
            image_png,
            image_bmp,
            files,
        };
        if snapshot.is_empty() {
            return Ok(None);
        }
        snapshot.validate_with_limit(self.max_file_bytes)?;
        Ok(Some(snapshot))
    }

    fn write_remote(
        &self,
        generation: u64,
        payload: &RemoteClipboardPayload,
    ) -> Result<(), ClipboardError> {
        payload.validate_with_limit(self.max_file_bytes)?;

        let text_utf16 = payload.text.as_deref().map(encode_utf16le_nul);
        let html_cf = payload.html.as_deref().map(encode_cf_html);
        let png_bytes = payload.image_png.as_deref();
        let dib_bytes = payload.image_bmp.as_deref().map(bmp_to_dib).transpose()?;

        let staged = if !payload.pre_staged_drop_paths.is_empty() || payload.files.is_empty() {
            None
        } else {
            Some(stage_remote_files_with_limit(
                &self.staging_root,
                generation,
                &payload.files,
                self.max_file_bytes,
            )?)
        };
        let drop_slice: Option<&[PathBuf]> = if payload.pre_staged_drop_paths.is_empty() {
            staged.as_ref().map(|s| s.drop_paths.as_slice())
        } else {
            Some(&payload.pre_staged_drop_paths)
        };
        let hdrop_bytes = if let Some(paths) = drop_slice {
            let wide_paths: Vec<Vec<u16>> = paths
                .iter()
                .map(|path| path.as_os_str().encode_wide().collect())
                .collect();
            Some(encode_cf_hdrop_utf16(&wide_paths)?)
        } else {
            None
        };

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let write_result = write_system_clipboard(
            text_utf16.as_deref(),
            html_cf.as_deref(),
            png_bytes,
            dib_bytes.as_deref(),
            hdrop_bytes.as_deref(),
        );
        if let Err(error) = write_result {
            if let Some(staged_files) = staged {
                let _ = fs::remove_dir_all(&staged_files.generation_dir);
            }
            return Err(error);
        }

        let post_seq = current_sequence_number();
        state.suppressed_seq = Some(post_seq);
        state.last_polled_seq = post_seq;
        state.last_digest = Some(payload.content_digest());

        if let Some(staged_files) = staged {
            state.staged_dirs.push_back(staged_files.generation_dir);
            while state.staged_dirs.len() > MAX_STAGED_GENERATIONS {
                if let Some(old_dir) = state.staged_dirs.pop_front() {
                    let _ = fs::remove_dir_all(old_dir);
                }
            }
        }
        Ok(())
    }
}

fn current_sequence_number() -> u64 {
    // SAFETY: GetClipboardSequenceNumber takes no pointers and is thread-safe.
    u64::from(unsafe { GetClipboardSequenceNumber() })
}

fn png_clipboard_format() -> u32 {
    static FORMAT: OnceLock<u32> = OnceLock::new();
    *FORMAT.get_or_init(|| {
        const PNG_WIDE: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];
        // SAFETY: PNG_WIDE is a static NUL-terminated UTF-16 string.
        unsafe { RegisterClipboardFormatW(PNG_WIDE.as_ptr()) }
    })
}

fn html_clipboard_format() -> u32 {
    static FORMAT: OnceLock<u32> = OnceLock::new();
    *FORMAT.get_or_init(|| {
        const HTML_WIDE: [u16; 12] = [
            b'H' as u16,
            b'T' as u16,
            b'M' as u16,
            b'L' as u16,
            b' ' as u16,
            b'F' as u16,
            b'o' as u16,
            b'r' as u16,
            b'm' as u16,
            b'a' as u16,
            b't' as u16,
            0,
        ];
        // SAFETY: HTML_WIDE is a static NUL-terminated UTF-16 string.
        unsafe { RegisterClipboardFormatW(HTML_WIDE.as_ptr()) }
    })
}

struct ClipboardOwnerWindow(HWND);

impl ClipboardOwnerWindow {
    fn create() -> Result<Self, ClipboardError> {
        const STATIC_CLASS: &[u16] = &[
            b'S' as u16,
            b'T' as u16,
            b'A' as u16,
            b'T' as u16,
            b'I' as u16,
            b'C' as u16,
            0,
        ];
        // SAFETY: Built-in Win32 `"STATIC"` message-only window owned by the calling thread.
        let hwnd = unsafe {
            let hinstance = GetModuleHandleW(ptr::null());
            CreateWindowExW(
                0,
                STATIC_CLASS.as_ptr(),
                STATIC_CLASS.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(ClipboardError::Access(
                "CreateWindowExW(HWND_MESSAGE) for clipboard owner failed".to_owned(),
            ));
        }
        Ok(Self(hwnd))
    }
}

impl Drop for ClipboardOwnerWindow {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Destroyed on the same thread that created `self.0`.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
}

struct ClipboardGuard {
    _owner: Option<ClipboardOwnerWindow>,
}

impl ClipboardGuard {
    fn open_for_read() -> Result<Self, ClipboardError> {
        Self::open_inner(None)
    }

    fn open_for_write() -> Result<Self, ClipboardError> {
        let owner = ClipboardOwnerWindow::create()?;
        Self::open_inner(Some(owner))
    }

    fn open_inner(owner: Option<ClipboardOwnerWindow>) -> Result<Self, ClipboardError> {
        let hwnd = owner.as_ref().map_or(ptr::null_mut(), |w| w.0);
        for attempt in 0..OPEN_RETRIES {
            // SAFETY: `hwnd` is either NULL (read-only) or a live message-only window owned
            // by this thread (required so EmptyClipboard + SetClipboardData has a non-null owner).
            if unsafe { OpenClipboard(hwnd) } != 0 {
                return Ok(Self { _owner: owner });
            }
            if attempt + 1 < OPEN_RETRIES {
                thread::sleep(OPEN_RETRY_DELAY);
            }
        }
        Err(ClipboardError::Access(
            "OpenClipboard failed after retries".to_owned(),
        ))
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: ClipboardGuard is only constructed after a successful OpenClipboard call.
        // CloseClipboard runs before `_owner` drops so the owner HWND outlives the session.
        let _ = unsafe { CloseClipboard() };
    }
}

struct GlobalLockGuard {
    handle: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(handle: HGLOBAL) -> Result<Self, ClipboardError> {
        // SAFETY: `handle` is a valid HGLOBAL returned by GlobalAlloc or GetClipboardData.
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return Err(ClipboardError::Access(
                "GlobalLock returned null".to_owned(),
            ));
        }
        Ok(Self { handle, ptr })
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Matches the successful GlobalLock in GlobalLockGuard::lock.
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}

struct GlobalAllocGuard(HGLOBAL);

impl GlobalAllocGuard {
    fn alloc_and_copy(bytes: &[u8]) -> Result<Self, ClipboardError> {
        // SAFETY: GMEM_MOVEABLE requests a standard moveable clipboard memory block.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
        if handle.is_null() {
            return Err(ClipboardError::Access(
                "GlobalAlloc returned null".to_owned(),
            ));
        }
        let guard = Self(handle);
        if !bytes.is_empty() {
            let lock = GlobalLockGuard::lock(guard.0)?;
            // SAFETY: `lock.ptr` points to a newly allocated buffer of `bytes.len()` bytes
            // that does not overlap `bytes`.
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), lock.ptr.cast::<u8>(), bytes.len());
            }
        }
        Ok(guard)
    }

    fn into_clipboard_handle(mut self) -> HANDLE {
        let handle = self.0;
        self.0 = ptr::null_mut();
        handle
    }
}

impl Drop for GlobalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by GlobalAlloc and ownership was not transferred
            // to the Win32 clipboard via SetClipboardData.
            let _ = unsafe { GlobalFree(self.0) };
        }
    }
}

fn read_format_bytes(format: u32, max_bytes: usize) -> Result<Option<Vec<u8>>, ClipboardError> {
    if format == 0 {
        return Ok(None);
    }
    // SAFETY: Caller holds an open ClipboardGuard; IsClipboardFormatAvailable checks format presence.
    if unsafe { IsClipboardFormatAvailable(format) } == 0 {
        return Ok(None);
    }
    // SAFETY: Caller holds an open ClipboardGuard; the returned handle belongs to the clipboard.
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return Ok(None);
    }
    // SAFETY: `handle` is a non-null global clipboard handle valid while the clipboard stays open.
    let size = unsafe { GlobalSize(handle) };
    if size == 0 {
        return Ok(None);
    }
    if size > max_bytes {
        return Err(ClipboardError::TooLarge {
            size: u64::try_from(size).unwrap_or(u64::MAX),
            max: u64::try_from(max_bytes).unwrap_or(MAX_CLIPBOARD_BYTES),
        });
    }
    let lock = GlobalLockGuard::lock(handle)?;
    // SAFETY: `lock.ptr` is locked for the duration of `lock` and `GlobalSize` returned `size`.
    let data = unsafe { slice::from_raw_parts(lock.ptr.cast::<u8>(), size) }.to_vec();
    Ok(Some(data))
}

fn set_format_bytes(format: u32, bytes: &[u8]) -> Result<(), ClipboardError> {
    if format == 0 {
        return Ok(());
    }
    let alloc = GlobalAllocGuard::alloc_and_copy(bytes)?;
    let raw = alloc.0;
    // SAFETY: Caller holds an open ClipboardGuard after EmptyClipboard, and `raw` is a
    // valid GMEM_MOVEABLE handle whose contents are unlocked.
    let placed = unsafe { SetClipboardData(format, raw) };
    if placed.is_null() {
        return Err(ClipboardError::Access(format!(
            "SetClipboardData failed for format {format}"
        )));
    }
    // Ownership of the HGLOBAL moved to the system clipboard.
    let _ = alloc.into_clipboard_handle();
    Ok(())
}

type CapturedClipboard = (
    Option<String>,
    Option<String>,
    Option<Arc<[u8]>>,
    Option<Arc<[u8]>>,
    Vec<PathBuf>,
);

fn read_system_clipboard() -> Result<CapturedClipboard, ClipboardError> {
    let max_bytes = usize::try_from(MAX_CLIPBOARD_BYTES).unwrap_or(usize::MAX);
    let _guard = ClipboardGuard::open_for_read()?;

    let text = match read_format_bytes(CF_UNICODETEXT, max_bytes)? {
        Some(raw) => decode_utf16le_nul(&raw)
            .ok()
            .filter(|decoded| !decoded.is_empty()),
        None => None,
    };

    let html = match read_format_bytes(html_clipboard_format(), max_bytes)? {
        Some(raw) => decode_cf_html(&raw),
        None => None,
    };

    let png_format = png_clipboard_format();
    let image_png = read_format_bytes(png_format, max_bytes)?.map(|raw| {
        let trimmed = trim_png_padding(&raw);
        Arc::from(trimmed)
    });

    // Only capture uncompressed CF_DIB when no PNG representation is already present,
    // avoiding duplicate multi-megabyte transfers for screenshots.
    let image_bmp = if image_png.is_none() {
        match read_format_bytes(CF_DIB, max_bytes)? {
            Some(dib) => Some(Arc::from(dib_to_bmp(&dib)?.as_slice())),
            None => None,
        }
    } else {
        None
    };

    let drop_paths = match read_format_bytes(CF_HDROP, max_bytes)? {
        Some(raw) => decode_cf_hdrop_utf16(&raw)?
            .into_iter()
            .map(|units| PathBuf::from(OsString::from_wide(&units)))
            .collect(),
        None => Vec::new(),
    };

    Ok((text, html, image_png, image_bmp, drop_paths))
}

fn write_system_clipboard(
    text_utf16: Option<&[u8]>,
    html_cf: Option<&[u8]>,
    png_bytes: Option<&[u8]>,
    dib_bytes: Option<&[u8]>,
    hdrop_bytes: Option<&[u8]>,
) -> Result<(), ClipboardError> {
    let _guard = ClipboardGuard::open_for_write()?;
    // SAFETY: Caller holds an open ClipboardGuard; EmptyClipboard claims ownership before writes.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(ClipboardError::Access("EmptyClipboard failed".to_owned()));
    }
    if let Some(bytes) = text_utf16 {
        set_format_bytes(CF_UNICODETEXT, bytes)?;
    }
    if let Some(bytes) = html_cf {
        set_format_bytes(html_clipboard_format(), bytes)?;
    }
    if let Some(bytes) = png_bytes {
        set_format_bytes(png_clipboard_format(), bytes)?;
    }
    if let Some(bytes) = dib_bytes {
        set_format_bytes(CF_DIB, bytes)?;
    }
    if let Some(bytes) = hdrop_bytes {
        set_format_bytes(CF_HDROP, bytes)?;
    }
    Ok(())
}
