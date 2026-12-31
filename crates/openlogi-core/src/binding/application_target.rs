//! Validated operating-system launch targets.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Strip Win32 extended-length verbatim prefixes (`\\?\C:\...` and
/// `\\?\UNC\server\share\...`) returned by `std::fs::canonicalize` on Windows.
///
/// Win32 `ShellExecuteExW` rejects `\\?\` verbatim paths and users expect
/// standard drive or UNC paths in UI inputs and configuration files.
/// Non-filesystem device namespaces such as `\\?\Volume{GUID}\` and all URLs
/// or POSIX paths are returned untouched.
#[must_use]
pub fn strip_windows_verbatim_prefix(path: &str) -> Cow<'_, str> {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return Cow::Borrowed(path);
    };
    if rest
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
        && rest.len() > 4
    {
        return Cow::Owned(format!(r"\\{}", &rest[4..]));
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes.get(2).is_none_or(|b| matches!(b, b'\\' | b'/'))
    {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(path)
}

/// Why an application launch target could not be constructed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ApplicationTargetError {
    /// The launch path or URL was blank.
    #[error("application path must not be empty")]
    EmptyPath,
}

/// Validated application, folder, filesystem, or URL target.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "ApplicationTargetWire", into = "ApplicationTargetWire")]
pub struct ApplicationTarget {
    path: String,
    display_name: String,
}

impl ApplicationTarget {
    /// Validate a platform path or URL and its user-facing name.
    pub fn new(
        path: impl Into<String>,
        display_name: impl Into<String>,
    ) -> Result<Self, ApplicationTargetError> {
        let raw = path.into();
        let path = strip_windows_verbatim_prefix(raw.trim()).into_owned();
        if path.is_empty() {
            return Err(ApplicationTargetError::EmptyPath);
        }
        let requested_name = display_name.into();
        let display_name = if requested_name.trim().is_empty() {
            std::path::Path::new(&path)
                .file_stem()
                .and_then(std::ffi::OsStr::to_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(path.as_str())
                .to_string()
        } else {
            requested_name.trim().to_string()
        };
        Ok(Self { path, display_name })
    }

    /// Platform path or URL passed to the operating system. A leading `~` is
    /// expanded by the injector immediately before opening.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Name displayed in configuration and overlay UI.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplicationTargetWire {
    path: String,
    #[serde(default)]
    display_name: String,
}

impl TryFrom<ApplicationTargetWire> for ApplicationTarget {
    type Error = ApplicationTargetError;

    fn try_from(target: ApplicationTargetWire) -> Result<Self, Self::Error> {
        Self::new(target.path, target.display_name)
    }
}

impl From<ApplicationTarget> for ApplicationTargetWire {
    fn from(target: ApplicationTarget) -> Self {
        Self {
            path: target.path,
            display_name: target.display_name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_derives_display_name() {
        let target =
            ApplicationTarget::new("/Applications/Safari.app", "").expect("valid target failed");
        assert_eq!(target.path(), "/Applications/Safari.app");
        assert_eq!(target.display_name(), "Safari");
        assert_eq!(
            ApplicationTarget::new("  ", "Safari"),
            Err(ApplicationTargetError::EmptyPath)
        );
    }

    #[test]
    fn roundtrips_as_a_human_readable_target_table() {
        let target =
            ApplicationTarget::new("https://example.test", "Example").expect("valid target failed");
        let encoded = toml::to_string(&target).expect("target serialization failed");
        assert!(encoded.contains("path = \"https://example.test\""));
        assert_eq!(toml::from_str::<ApplicationTarget>(&encoded), Ok(target));
    }

    #[test]
    fn strips_windows_verbatim_prefixes_and_preserves_unc_and_device_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Program Files\Shotcut\shotcut.exe"),
            r"C:\Program Files\Shotcut\shotcut.exe"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\fileserver\tools\app.exe"),
            r"\\fileserver\tools\app.exe"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\unc\fileserver\tools\app.exe"),
            r"\\fileserver\tools\app.exe"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\Volume{1234-5678}\"),
            r"\\?\Volume{1234-5678}\"
        );
        assert_eq!(
            strip_windows_verbatim_prefix("https://example.com"),
            "https://example.com"
        );

        let healed = ApplicationTarget::new(r"\\?\C:\Program Files\Shotcut\shotcut.exe", "")
            .expect("verbatim Windows path should normalize");
        assert_eq!(healed.path(), r"C:\Program Files\Shotcut\shotcut.exe");
        assert_eq!(healed.display_name(), "shotcut");

        let unc = ApplicationTarget::new(r"\\?\UNC\nas\share\tool.exe", "Tool")
            .expect("verbatim UNC path should normalize");
        assert_eq!(unc.path(), r"\\nas\share\tool.exe");
        assert_eq!(unc.display_name(), "Tool");
    }
}
