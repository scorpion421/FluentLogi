//! Native Windows 11 filtered file-open dialog helpers.
//!
//! GPUI's built-in `prompt_for_paths` lacks file-extension filter support and
//! maps `PathPromptOptions::prompt` to the OK button label rather than the
//! window title. This module invokes Win32 `GetOpenFileNameW` (which Windows 11
//! backs with the modern Explorer Common Item Dialog) with an explicit
//! extension filter (`*.cab;*.dfu` and no `*.*` wildcard fallback), proper
//! window caption, and native OS-localized Open/Cancel buttons.

use std::path::{Path, PathBuf};

use tokio::sync::oneshot;

/// Check whether `path` carries one of `allowed_extensions` (ASCII case-insensitive,
/// without leading dot).
#[must_use]
pub fn has_allowed_extension(path: &Path, allowed_extensions: &[&str]) -> bool {
    let Some(ext) = path.extension().and_then(|os| os.to_str()) else {
        return false;
    };
    allowed_extensions
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed.trim_start_matches('.')))
}

/// Build a double-null-terminated UTF-16 Win32 `lpstrFilter` buffer containing
/// ONLY the specified extensions (for example `"Logitech firmware (*.cab; *.dfu)\0*.cab;*.dfu\0\0"`),
/// intentionally omitting any `*.*` ("All files") fallback.
#[must_use]
pub fn encode_win32_filter(label: &str, extensions: &[&str]) -> Vec<u16> {
    let clean_exts: Vec<String> = extensions
        .iter()
        .map(|ext| ext.trim().trim_start_matches('.').replace('\0', ""))
        .filter(|ext| !ext.is_empty())
        .collect();

    let display_glob = clean_exts
        .iter()
        .map(|ext| format!("*.{ext}"))
        .collect::<Vec<_>>()
        .join("; ");
    let filter_spec = clean_exts
        .iter()
        .map(|ext| format!("*.{ext}"))
        .collect::<Vec<_>>()
        .join(";");

    let clean_label = label.replace('\0', "");
    let display = if clean_label.contains("*.") {
        clean_label
    } else {
        format!("{clean_label} ({display_glob})")
    };

    let mut wide = Vec::with_capacity(display.len() + filter_spec.len() + 3);
    wide.extend(display.encode_utf16());
    wide.push(0);
    wide.extend(filter_spec.encode_utf16());
    wide.push(0);
    wide.push(0);
    wide
}

/// Strip Win32 extended-length verbatim prefixes (`\\?\UNC\...` -> `\\...`,
/// `\\?\C:\...` -> `C:\...`) if returned by a shell extension.
#[must_use]
fn strip_verbatim_prefix(raw: String) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw
    }
}

/// Open a native Windows 11 Explorer file-open dialog on a dedicated background
/// OS thread, strictly filtered to `extensions` (no `*.*` option), and deliver
/// the chosen [`PathBuf`] (or `None` on cancel) over the returned receiver.
#[must_use]
pub fn pick_open_file_filtered(
    title: String,
    filter_label: String,
    extensions: &'static [&'static str],
) -> oneshot::Receiver<Option<PathBuf>> {
    let (tx, rx) = oneshot::channel();
    let spawn_res = std::thread::Builder::new()
        .name("fluentlogi-file-dialog".to_owned())
        .spawn(move || {
            let picked = show_open_file_dialog_blocking(&title, &filter_label, extensions);
            let _ = tx.send(picked);
        });
    if spawn_res.is_err() {
        tracing::warn!("failed to spawn native file-open dialog thread");
    }
    rx
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Win32 GetOpenFileNameW FFI for native Windows 11 extension-filtered file picker"
)]
fn show_open_file_dialog_blocking(
    title: &str,
    filter_label: &str,
    extensions: &[&str],
) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let filter_wide = encode_win32_filter(filter_label, extensions);
    let mut title_wide: Vec<u16> = title.replace('\0', "").encode_utf16().collect();
    title_wide.push(0);

    let default_ext: Option<Vec<u16>> = extensions.first().map(|ext| {
        let mut v: Vec<u16> = ext
            .trim()
            .trim_start_matches('.')
            .replace('\0', "")
            .encode_utf16()
            .collect();
        v.push(0);
        v
    });

    // 32,768 UTF-16 code units comfortably covers Win32 extended paths.
    let mut file_buf = vec![0u16; 32_768];
    let struct_size = u32::try_from(std::mem::size_of::<OPENFILENAMEW>()).ok()?;
    let max_file = u32::try_from(file_buf.len()).ok()?;

    // SAFETY: `OPENFILENAMEW` is a plain C data structure where all-zero bits
    // represent null pointers and zeroed numeric fields; every pointer assigned
    // below references a live `Vec<u16>` that outlives `GetOpenFileNameW`.
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = struct_size;
    ofn.lpstrFilter = filter_wide.as_ptr();
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = max_file;
    ofn.lpstrTitle = title_wide.as_ptr();
    if let Some(ext_buf) = default_ext.as_ref() {
        ofn.lpstrDefExt = ext_buf.as_ptr();
    }
    ofn.Flags =
        OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;

    // SAFETY: `ofn` points to a valid, properly sized `OPENFILENAMEW` whose
    // UTF-16 buffers are null-terminated (double-null-terminated for
    // `lpstrFilter`) and remain alive and exclusively borrowed for the call.
    let accepted = unsafe { GetOpenFileNameW(&raw mut ofn) };
    if accepted == 0 {
        return None;
    }

    let len = file_buf
        .iter()
        .position(|&ch| ch == 0)
        .unwrap_or(file_buf.len());
    if len == 0 {
        return None;
    }
    let decoded = strip_verbatim_prefix(String::from_utf16_lossy(&file_buf[..len]));
    (!decoded.trim().is_empty()).then(|| PathBuf::from(decoded))
}

#[cfg(not(target_os = "windows"))]
fn show_open_file_dialog_blocking(
    _title: &str,
    _filter_label: &str,
    _extensions: &[&str],
) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{encode_win32_filter, has_allowed_extension, strip_verbatim_prefix};

    #[test]
    fn win32_filter_encodes_strict_cab_and_dfu_pair_without_wildcard_all_files() {
        let wide = encode_win32_filter("Logitech firmware packages", &["cab", ".dfu"]);
        assert!(
            wide.ends_with(&[0, 0]),
            "Win32 lpstrFilter must be double-null-terminated"
        );

        let parts: Vec<String> = wide[..wide.len() - 1]
            .split(|&c| c == 0)
            .filter(|slice| !slice.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        assert_eq!(
            parts,
            vec![
                "Logitech firmware packages (*.cab; *.dfu)".to_owned(),
                "*.cab;*.dfu".to_owned(),
            ]
        );
        assert!(
            !parts.iter().any(|p| p.contains("*.*")),
            "filter must never include an All files (*.*) entry"
        );
    }

    #[test]
    fn allowed_extension_check_accepts_only_cab_and_dfu_case_insensitively() {
        for valid in [
            "C:\\Downloads\\LogiBolt.cab",
            "D:\\Firmware\\MPM22.02_B0009.DFU",
            "mx-master-3s.Cab",
        ] {
            assert!(
                has_allowed_extension(Path::new(valid), &["cab", "dfu"]),
                "expected {valid} to be accepted"
            );
        }

        for rejected in [
            "C:\\Users\\Docs\\YogaDNS Log.txt",
            "C:\\Users\\Docs\\report.pdf",
            "C:\\Downloads\\archive.zip",
            "C:\\Downloads\\RQR12.11.shex",
            "C:\\Downloads\\no_extension",
        ] {
            assert!(
                !has_allowed_extension(Path::new(rejected), &["cab", "dfu"]),
                "expected {rejected} to be rejected"
            );
        }
    }

    #[test]
    fn strips_windows_verbatim_path_prefixes() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\Temp\fw.cab".to_owned()),
            r"C:\Temp\fw.cab"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\nas\share\fw.dfu".to_owned()),
            r"\\nas\share\fw.dfu"
        );
        assert_eq!(
            strip_verbatim_prefix(r"D:\Firmware\fw.dfu".to_owned()),
            r"D:\Firmware\fw.dfu"
        );
    }
}
