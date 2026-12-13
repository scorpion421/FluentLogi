//! Cross-platform clipboard representations, staging, bulk-stream helpers, and
//! OS clipboard providers for Flow.
//!
//! [`ClipboardProvider`] abstracts local clipboard change detection, snapshot
//! reading, and remote payload committing with self-write suppression.
//! [`SystemClipboard`] talks to Win32 (`CF_UNICODETEXT`, registered `"PNG"`,
//! `CF_DIB`, and staged `CF_HDROP` files) on Windows and acts as a clean no-op
//! elsewhere, while [`MemoryClipboard`] provides a deterministic in-memory
//! implementation for unit and integration tests on every platform.

#[cfg(target_os = "windows")]
mod win32;

use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::UNIX_EPOCH,
};

use buffa::Message;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    frame::{Envelope, FrameError, FrameKind, InboundRole, MAX_CHUNK_LEN},
    generated as proto,
    transport::{BulkRpcResponse, FlowConnection, TransportError, message_envelope},
};

#[cfg(target_os = "windows")]
pub use win32::SystemClipboard;

/// UTF-8 plain-text clipboard representation MIME.
pub const MIME_TEXT_UTF8: &str = "text/plain;charset=utf-8";
/// Lossless PNG image clipboard representation MIME.
pub const MIME_IMAGE_PNG: &str = "image/png";
/// Standard BMP image clipboard representation MIME (14-byte `BITMAPFILEHEADER` + DIB).
pub const MIME_IMAGE_BMP: &str = "image/bmp";
/// Flow file-list clipboard representation MIME whose payload is [`proto::FileList`].
pub const MIME_FILE_LIST: &str = "application/x-openlogi-files";
/// Bulk response MIME carried in [`proto::ClipboardData`] for [`proto::FileFetch`].
pub const MIME_OCTET_STREAM: &str = "application/octet-stream";

/// Maximum cumulative byte budget for one clipboard generation (64 MiB).
pub const MAX_CLIPBOARD_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of files permitted in a single clipboard file list.
pub const MAX_CLIPBOARD_FILES: usize = 256;
/// Maximum raw byte slice per [`proto::Chunk`] so protobuf tag + varint stay
/// strictly within [`MAX_CHUNK_LEN`] (64 KiB).
pub const MAX_CHUNK_DATA_LEN: usize = MAX_CHUNK_LEN - 16;

/// `DROPFILES` header size in bytes (`pFiles` + `POINT` + `fNC` + `fWide`).
pub const DROPFILES_HEADER_LEN: usize = 20;

const BMP_FILE_HEADER_LEN: usize = 14;
const MIN_DIB_HEADER_LEN: usize = 40;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;
const MAX_DIRECTORY_WALK_DEPTH: usize = 16;
const INITIAL_BULK_BUFFER_CAP: usize = 256 * 1024;

/// Errors raised while reading, staging, validating, or writing clipboard data.
#[derive(Debug, Error)]
pub enum ClipboardError {
    /// Native OS clipboard access or locking failed.
    #[error("clipboard access failed: {0}")]
    Access(String),
    /// Filesystem staging or reading failed.
    #[error("clipboard I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// Payload exceeds [`MAX_CLIPBOARD_BYTES`].
    #[error("clipboard payload of {size} bytes exceeds limit of {max} bytes")]
    TooLarge {
        /// Observed or declared byte length.
        size: u64,
        /// Configured ceiling.
        max: u64,
    },
    /// File count exceeds [`MAX_CLIPBOARD_FILES`].
    #[error("clipboard file count {count} exceeds limit of {max}")]
    TooManyFiles {
        /// Observed or declared file count.
        count: usize,
        /// Configured ceiling.
        max: usize,
    },
    /// A file entry used an unsafe or malformed relative path.
    #[error("invalid clipboard relative path: {0}")]
    InvalidRelativePath(String),
    /// Assembled bytes did not match their declared SHA-256 digest or length.
    #[error("clipboard payload integrity mismatch")]
    IntegrityMismatch,
    /// Clipboard format bytes or offset were malformed.
    #[error("invalid clipboard format or offset: {0}")]
    InvalidFormat(String),
}

/// Errors raised while streaming a [`proto::ClipboardFetch`] or [`proto::FileFetch`] response.
#[derive(Debug, Error)]
pub enum BulkFetchError {
    /// Underlying QUIC stream or frame validation failed.
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// Clipboard size, integrity, or format check failed.
    #[error(transparent)]
    Clipboard(#[from] ClipboardError),
    /// The peer rejected the fetch with a protocol [`proto::Error`] frame.
    #[error("peer rejected clipboard fetch ({code:?}): {detail}")]
    PeerRejected {
        /// Decoded protocol error code.
        code: i32,
        /// Diagnostic detail string from the peer.
        detail: String,
    },
}

/// Backing bytes for one locally copied file in a [`ClipboardSnapshot`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipboardFileSource {
    /// A regular file on disk, read lazily when a peer issues `FileFetch`.
    Path(PathBuf),
    /// In-memory bytes held by [`MemoryClipboard`] in tests.
    Bytes(Arc<[u8]>),
}

/// Metadata and lazy byte source for one locally copied file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalClipboardFile {
    /// Sanitized `/`-separated relative path.
    pub relative_path: String,
    /// File size in bytes at snapshot time.
    pub size_bytes: u64,
    /// Last-modified timestamp in Unix milliseconds, or `0` when unknown.
    pub modified_at_ms: u64,
    /// Where the file's bytes live when serving `FileFetch`.
    pub source: ClipboardFileSource,
}

/// Point-in-time snapshot of local clipboard representations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClipboardSnapshot {
    /// UTF-8 plain text (`text/plain;charset=utf-8`).
    pub text: Option<String>,
    /// PNG image bytes (`image/png`).
    pub image_png: Option<Arc<[u8]>>,
    /// BMP image bytes (`image/bmp`, 14-byte `BITMAPFILEHEADER` + `CF_DIB`).
    pub image_bmp: Option<Arc<[u8]>>,
    /// Copied files (`application/x-openlogi-files`).
    pub files: Vec<LocalClipboardFile>,
}

impl ClipboardSnapshot {
    /// Returns whether no supported representation is present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_none()
            && self.image_png.is_none()
            && self.image_bmp.is_none()
            && self.files.is_empty()
    }

    /// Returns the total byte footprint across all representations in this snapshot.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        let text_len = self
            .text
            .as_ref()
            .map_or(0, |t| u64::try_from(t.len()).unwrap_or(u64::MAX));
        let png_len = self
            .image_png
            .as_ref()
            .map_or(0, |b| u64::try_from(b.len()).unwrap_or(u64::MAX));
        let bmp_len = self
            .image_bmp
            .as_ref()
            .map_or(0, |b| u64::try_from(b.len()).unwrap_or(u64::MAX));
        let files_len = self
            .files
            .iter()
            .fold(0_u64, |acc, f| acc.saturating_add(f.size_bytes));
        text_len
            .saturating_add(png_len)
            .saturating_add(bmp_len)
            .saturating_add(files_len)
    }

    /// Validates cumulative size, file count, and every file's relative path.
    pub fn validate(&self) -> Result<(), ClipboardError> {
        if self.files.len() > MAX_CLIPBOARD_FILES {
            return Err(ClipboardError::TooManyFiles {
                count: self.files.len(),
                max: MAX_CLIPBOARD_FILES,
            });
        }
        let total = self.total_bytes();
        if total > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                size: total,
                max: MAX_CLIPBOARD_BYTES,
            });
        }
        for file in &self.files {
            sanitize_relative_path(&file.relative_path)?;
        }
        Ok(())
    }

    /// Computes a canonical content digest shared with [`RemoteClipboardPayload`]
    /// so self-writes and OS synthesized-format touches never echo back.
    #[must_use]
    pub fn content_digest(&self) -> [u8; 32] {
        compute_content_digest(
            self.text.as_deref(),
            self.image_png.as_deref(),
            self.image_bmp.as_deref(),
            self.files
                .iter()
                .map(|f| (f.relative_path.as_str(), f.size_bytes)),
        )
    }

    /// Encodes `self.files` into a protobuf [`proto::FileList`] payload.
    pub fn encoded_file_list(&self) -> Result<Vec<u8>, FrameError> {
        let list = proto::FileList {
            files: self
                .files
                .iter()
                .map(|file| proto::FileEntry {
                    relative_path: file.relative_path.clone(),
                    size_bytes: file.size_bytes,
                    modified_at_ms: file.modified_at_ms,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        Ok(list.try_encode_to_vec()?)
    }

    /// Builds a [`proto::ClipboardAnnounce`] for `sequence`, gating the
    /// file-list representation on `allow_files`.
    #[must_use]
    pub fn announce(&self, sequence: u64, allow_files: bool) -> Option<proto::ClipboardAnnounce> {
        let mut formats = Vec::new();
        if let Some(text) = &self.text {
            formats.push(format_descriptor(MIME_TEXT_UTF8, text.as_bytes()));
        }
        if let Some(png) = &self.image_png {
            formats.push(format_descriptor(MIME_IMAGE_PNG, png));
        }
        if let Some(bmp) = &self.image_bmp {
            formats.push(format_descriptor(MIME_IMAGE_BMP, bmp));
        }
        if allow_files
            && !self.files.is_empty()
            && let Ok(encoded) = self.encoded_file_list()
        {
            formats.push(format_descriptor(MIME_FILE_LIST, &encoded));
        }
        (!formats.is_empty()).then_some(proto::ClipboardAnnounce {
            sequence,
            formats,
            ..Default::default()
        })
    }

    /// Resolves the complete byte buffer for an announced `mime` representation,
    /// then slices from `offset`, returning `(total_size, tail_bytes)`.
    pub fn representation_slice(
        &self,
        mime: &str,
        offset: u64,
        allow_files: bool,
    ) -> Result<(u64, Vec<u8>), ClipboardError> {
        let bytes: Vec<u8> =
            match mime {
                MIME_TEXT_UTF8 => self
                    .text
                    .as_ref()
                    .map(|t| t.as_bytes().to_vec())
                    .ok_or_else(|| {
                        ClipboardError::InvalidFormat("text format unavailable".into())
                    })?,
                MIME_IMAGE_PNG => self.image_png.as_ref().map(|b| b.to_vec()).ok_or_else(|| {
                    ClipboardError::InvalidFormat("PNG format unavailable".into())
                })?,
                MIME_IMAGE_BMP => self.image_bmp.as_ref().map(|b| b.to_vec()).ok_or_else(|| {
                    ClipboardError::InvalidFormat("BMP format unavailable".into())
                })?,
                MIME_FILE_LIST if allow_files && !self.files.is_empty() => self
                    .encoded_file_list()
                    .map_err(|e| ClipboardError::InvalidFormat(e.to_string()))?,
                other => {
                    return Err(ClipboardError::InvalidFormat(format!(
                        "unsupported or unannounced clipboard MIME {other:?}"
                    )));
                }
            };
        let total = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if total > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                size: total,
                max: MAX_CLIPBOARD_BYTES,
            });
        }
        if offset > total {
            return Err(ClipboardError::InvalidFormat(format!(
                "offset {offset} exceeds representation length {total}"
            )));
        }
        let start = usize::try_from(offset).unwrap_or(bytes.len());
        Ok((total, bytes[start..].to_vec()))
    }

    /// Reads file `file_index` starting at `offset`, returning `(total_size, tail_bytes)`.
    pub fn file_slice(
        &self,
        file_index: usize,
        offset: u64,
    ) -> Result<(u64, Vec<u8>), ClipboardError> {
        let entry = self.files.get(file_index).ok_or_else(|| {
            ClipboardError::InvalidFormat(format!("file index {file_index} out of bounds"))
        })?;
        if entry.size_bytes > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                size: entry.size_bytes,
                max: MAX_CLIPBOARD_BYTES,
            });
        }
        match &entry.source {
            ClipboardFileSource::Bytes(bytes) => {
                let total = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                if total > MAX_CLIPBOARD_BYTES {
                    return Err(ClipboardError::TooLarge {
                        size: total,
                        max: MAX_CLIPBOARD_BYTES,
                    });
                }
                if offset > total {
                    return Err(ClipboardError::InvalidFormat(format!(
                        "file offset {offset} exceeds size {total}"
                    )));
                }
                let start = usize::try_from(offset).unwrap_or(bytes.len());
                Ok((total, bytes[start..].to_vec()))
            }
            ClipboardFileSource::Path(path) => {
                let mut file = File::open(path)?;
                let actual_size = file.metadata()?.len();
                if actual_size > MAX_CLIPBOARD_BYTES {
                    return Err(ClipboardError::TooLarge {
                        size: actual_size,
                        max: MAX_CLIPBOARD_BYTES,
                    });
                }
                if offset > actual_size {
                    return Err(ClipboardError::InvalidFormat(format!(
                        "file offset {offset} exceeds file size {actual_size}"
                    )));
                }
                file.seek(SeekFrom::Start(offset))?;
                let remaining = actual_size - offset;
                let cap = usize::try_from(remaining).map_err(|_| ClipboardError::TooLarge {
                    size: remaining,
                    max: MAX_CLIPBOARD_BYTES,
                })?;
                let mut out = Vec::with_capacity(cap.min(INITIAL_BULK_BUFFER_CAP));
                let max_read = remaining.saturating_add(1);
                file.take(max_read).read_to_end(&mut out)?;
                if u64::try_from(out.len()).unwrap_or(u64::MAX) != remaining {
                    return Err(ClipboardError::InvalidFormat(
                        "source file size changed during clipboard transfer".to_owned(),
                    ));
                }
                Ok((actual_size, out))
            }
        }
    }
}

/// One transferred file ready to be staged and placed onto the receiver's clipboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteClipboardFile {
    /// Sanitized `/`-separated relative path.
    pub relative_path: String,
    /// Modification timestamp in Unix milliseconds, or `0`.
    pub modified_at_ms: u64,
    /// Complete verified file contents.
    pub data: Vec<u8>,
}

/// Assembled clipboard payload fetched from a trusted Flow peer over mTLS QUIC.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RemoteClipboardPayload {
    /// UTF-8 plain text, when fetched.
    pub text: Option<String>,
    /// PNG image bytes, when fetched.
    pub image_png: Option<Vec<u8>>,
    /// BMP image bytes, when fetched.
    pub image_bmp: Option<Vec<u8>>,
    /// Transferred files, when fetched.
    pub files: Vec<RemoteClipboardFile>,
}

impl RemoteClipboardPayload {
    /// Returns whether no representation was fetched.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_none()
            && self.image_png.is_none()
            && self.image_bmp.is_none()
            && self.files.is_empty()
    }

    /// Returns the cumulative byte count across all fetched representations.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        let text_len = self
            .text
            .as_ref()
            .map_or(0, |t| u64::try_from(t.len()).unwrap_or(u64::MAX));
        let png_len = self
            .image_png
            .as_ref()
            .map_or(0, |b| u64::try_from(b.len()).unwrap_or(u64::MAX));
        let bmp_len = self
            .image_bmp
            .as_ref()
            .map_or(0, |b| u64::try_from(b.len()).unwrap_or(u64::MAX));
        let files_len = self.files.iter().fold(0_u64, |acc, f| {
            acc.saturating_add(u64::try_from(f.data.len()).unwrap_or(u64::MAX))
        });
        text_len
            .saturating_add(png_len)
            .saturating_add(bmp_len)
            .saturating_add(files_len)
    }

    /// Validates non-emptiness, cumulative size limit, file count, and path safety.
    pub fn validate(&self) -> Result<(), ClipboardError> {
        if self.is_empty() {
            return Err(ClipboardError::InvalidFormat(
                "remote clipboard payload is empty".to_owned(),
            ));
        }
        if self.files.len() > MAX_CLIPBOARD_FILES {
            return Err(ClipboardError::TooManyFiles {
                count: self.files.len(),
                max: MAX_CLIPBOARD_FILES,
            });
        }
        let total = self.total_bytes();
        if total > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                size: total,
                max: MAX_CLIPBOARD_BYTES,
            });
        }
        let mut seen_paths = BTreeSet::new();
        for file in &self.files {
            sanitize_relative_path(&file.relative_path)?;
            let folded = file.relative_path.to_ascii_lowercase();
            if !seen_paths.insert(folded) {
                return Err(ClipboardError::InvalidRelativePath(format!(
                    "duplicate relative file path {:?}",
                    file.relative_path
                )));
            }
        }
        Ok(())
    }

    /// Computes the canonical content digest matching [`ClipboardSnapshot::content_digest`].
    #[must_use]
    pub fn content_digest(&self) -> [u8; 32] {
        compute_content_digest(
            self.text.as_deref(),
            self.image_png.as_deref(),
            self.image_bmp.as_deref(),
            self.files.iter().map(|f| {
                (
                    f.relative_path.as_str(),
                    u64::try_from(f.data.len()).unwrap_or(u64::MAX),
                )
            }),
        )
    }

    /// Converts this remote payload into an in-memory [`ClipboardSnapshot`].
    #[must_use]
    pub fn to_memory_snapshot(&self) -> ClipboardSnapshot {
        ClipboardSnapshot {
            text: self.text.clone(),
            image_png: self.image_png.as_ref().map(|b| Arc::from(b.as_slice())),
            image_bmp: self.image_bmp.as_ref().map(|b| Arc::from(b.as_slice())),
            files: self
                .files
                .iter()
                .map(|file| LocalClipboardFile {
                    relative_path: file.relative_path.clone(),
                    size_bytes: u64::try_from(file.data.len()).unwrap_or(u64::MAX),
                    modified_at_ms: file.modified_at_ms,
                    source: ClipboardFileSource::Bytes(Arc::from(file.data.as_slice())),
                })
                .collect(),
        }
    }
}

/// Platform clipboard interface for zero-lock sequence polling, snapshot capture,
/// and echo-suppressed remote clipboard commits.
pub trait ClipboardProvider: Send + Sync {
    /// Returns a fast zero-lock OS clipboard sequence counter, or `0` when
    /// sequence tracking is unavailable.
    fn sequence_number(&self) -> u64;

    /// Captures a new local clipboard snapshot if the clipboard changed since
    /// the previous poll and was not produced by [`Self::write_remote`].
    fn poll_local_change(&self) -> Result<Option<ClipboardSnapshot>, ClipboardError>;

    /// Commits a remote clipboard payload to the local clipboard and records the
    /// resulting sequence number and digest so the watcher does not re-announce it.
    fn write_remote(
        &self,
        generation: u64,
        payload: &RemoteClipboardPayload,
    ) -> Result<(), ClipboardError>;
}

/// Returns the default temporary staging root (`%TEMP%/FluentLogi/FlowClipboard`).
#[must_use]
pub fn default_staging_root() -> PathBuf {
    std::env::temp_dir()
        .join("FluentLogi")
        .join("FlowClipboard")
}

/// Result of staging a generation's transferred files on disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedClipboardFiles {
    /// Generation-specific directory holding the staged files.
    pub generation_dir: PathBuf,
    /// Top-level absolute paths under `generation_dir` placed into `CF_HDROP`.
    pub drop_paths: Vec<PathBuf>,
}

/// Sanitizes a protocol `FileEntry.relative_path` (`/`-separated) into a safe
/// relative [`PathBuf`], rejecting empty paths, absolute paths, `..` traversal,
/// backslashes, drive prefixes, NTFS alternate data streams (`:`), control
/// characters, trailing dots/spaces, and Windows reserved device names.
pub fn sanitize_relative_path(raw: &str) -> Result<PathBuf, ClipboardError> {
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
        || raw.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(ClipboardError::InvalidRelativePath(raw.to_owned()));
    }

    let mut out = PathBuf::new();
    for segment in raw.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(':')
            || segment.ends_with('.')
            || segment.ends_with(' ')
            || is_windows_reserved_device(segment)
        {
            return Err(ClipboardError::InvalidRelativePath(raw.to_owned()));
        }
        out.push(segment);
    }

    if out.as_os_str().is_empty()
        || !out
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(ClipboardError::InvalidRelativePath(raw.to_owned()));
    }
    Ok(out)
}

fn is_windows_reserved_device(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Stages `files` safely under `staging_root/{generation}`, enforcing path
/// sanitization, case-insensitive uniqueness, `create_new` anti-symlink writes,
/// and [`MAX_CLIPBOARD_BYTES`].
pub fn stage_remote_files(
    staging_root: &Path,
    generation: u64,
    files: &[RemoteClipboardFile],
) -> Result<StagedClipboardFiles, ClipboardError> {
    if files.is_empty() {
        return Err(ClipboardError::InvalidFormat(
            "cannot stage an empty file list".to_owned(),
        ));
    }
    if files.len() > MAX_CLIPBOARD_FILES {
        return Err(ClipboardError::TooManyFiles {
            count: files.len(),
            max: MAX_CLIPBOARD_FILES,
        });
    }

    let mut total_bytes = 0_u64;
    let mut seen_folded = BTreeSet::new();
    let mut sanitized_paths = Vec::with_capacity(files.len());
    for file in files {
        let len = u64::try_from(file.data.len()).unwrap_or(u64::MAX);
        total_bytes = total_bytes.saturating_add(len);
        if total_bytes > MAX_CLIPBOARD_BYTES {
            return Err(ClipboardError::TooLarge {
                size: total_bytes,
                max: MAX_CLIPBOARD_BYTES,
            });
        }
        let rel = sanitize_relative_path(&file.relative_path)?;
        if !seen_folded.insert(file.relative_path.to_ascii_lowercase()) {
            return Err(ClipboardError::InvalidRelativePath(format!(
                "duplicate staged path {:?}",
                file.relative_path
            )));
        }
        sanitized_paths.push(rel);
    }

    let generation_dir = staging_root.join(generation.to_string());
    if generation_dir.exists() {
        fs::remove_dir_all(&generation_dir)?;
    }
    fs::create_dir_all(&generation_dir)?;

    let write_outcome = (|| -> Result<Vec<PathBuf>, ClipboardError> {
        let mut top_level_names: Vec<OsString> = Vec::new();
        for (file, rel) in files.iter().zip(&sanitized_paths) {
            if let Some(Component::Normal(first)) = rel.components().next()
                && !top_level_names
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(first))
            {
                top_level_names.push(first.to_os_string());
            }
            let target = generation_dir.join(rel);
            if !target.starts_with(&generation_dir) {
                return Err(ClipboardError::InvalidRelativePath(
                    file.relative_path.clone(),
                ));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut handle = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            handle.write_all(&file.data)?;
        }
        Ok(top_level_names
            .into_iter()
            .map(|name| generation_dir.join(name))
            .collect())
    })();

    match write_outcome {
        Ok(drop_paths) => Ok(StagedClipboardFiles {
            generation_dir,
            drop_paths,
        }),
        Err(error) => {
            let _ = fs::remove_dir_all(&generation_dir);
            Err(error)
        }
    }
}

/// Collects regular non-symlink files from a list of local clipboard paths
/// (such as `CF_HDROP` selections), enforcing [`MAX_CLIPBOARD_FILES`] and
/// [`MAX_CLIPBOARD_BYTES`].
pub fn collect_local_files(paths: &[PathBuf]) -> Result<Vec<LocalClipboardFile>, ClipboardError> {
    let mut out = Vec::new();
    let mut total_bytes = 0_u64;
    let mut seen_folded = BTreeSet::new();

    for root in paths {
        let Ok(meta) = fs::symlink_metadata(root) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = root.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if sanitize_relative_path(name).is_err() {
            continue;
        }
        if meta.is_file() {
            push_local_file(
                &mut out,
                &mut total_bytes,
                &mut seen_folded,
                name.to_owned(),
                root.clone(),
                &meta,
            )?;
        } else if meta.is_dir() {
            walk_local_dir(root, name, 0, &mut out, &mut total_bytes, &mut seen_folded)?;
        }
    }
    Ok(out)
}

fn walk_local_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut Vec<LocalClipboardFile>,
    total_bytes: &mut u64,
    seen_folded: &mut BTreeSet<String>,
) -> Result<(), ClipboardError> {
    if depth >= MAX_DIRECTORY_WALK_DEPTH {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();

    for child in entries {
        let Ok(meta) = fs::symlink_metadata(&child) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let rel = format!("{prefix}/{name}");
        if sanitize_relative_path(&rel).is_err() {
            continue;
        }
        if meta.is_file() {
            push_local_file(out, total_bytes, seen_folded, rel, child, &meta)?;
        } else if meta.is_dir() {
            walk_local_dir(&child, &rel, depth + 1, out, total_bytes, seen_folded)?;
        }
    }
    Ok(())
}

fn push_local_file(
    out: &mut Vec<LocalClipboardFile>,
    total_bytes: &mut u64,
    seen_folded: &mut BTreeSet<String>,
    relative_path: String,
    path: PathBuf,
    meta: &fs::Metadata,
) -> Result<(), ClipboardError> {
    if !seen_folded.insert(relative_path.to_ascii_lowercase()) {
        return Ok(());
    }
    if out.len() >= MAX_CLIPBOARD_FILES {
        return Err(ClipboardError::TooManyFiles {
            count: out.len() + 1,
            max: MAX_CLIPBOARD_FILES,
        });
    }
    let size_bytes = meta.len();
    *total_bytes = total_bytes.saturating_add(size_bytes);
    if *total_bytes > MAX_CLIPBOARD_BYTES {
        return Err(ClipboardError::TooLarge {
            size: *total_bytes,
            max: MAX_CLIPBOARD_BYTES,
        });
    }
    let modified_at_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    out.push(LocalClipboardFile {
        relative_path,
        size_bytes,
        modified_at_ms,
        source: ClipboardFileSource::Path(path),
    });
    Ok(())
}

/// Encodes a UTF-8 string into NUL-terminated UTF-16LE bytes for `CF_UNICODETEXT`.
#[must_use]
pub fn encode_utf16le_nul(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len().saturating_add(1).saturating_mul(2));
    for unit in text.encode_utf16() {
        if unit != 0 {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

/// Decodes NUL-terminated UTF-16LE bytes from `CF_UNICODETEXT` into UTF-8.
pub fn decode_utf16le_nul(bytes: &[u8]) -> Result<String, ClipboardError> {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for &pair in bytes.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(pair);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units)
        .map_err(|e| ClipboardError::InvalidFormat(format!("invalid UTF-16 clipboard text: {e}")))
}

/// Encodes UTF-16 path slices into a Win32 `CF_HDROP` (`DROPFILES` + double-NUL
/// UTF-16LE list) memory image.
pub fn encode_cf_hdrop_utf16(wide_paths: &[Vec<u16>]) -> Result<Vec<u8>, ClipboardError> {
    if wide_paths.is_empty() {
        return Err(ClipboardError::InvalidFormat(
            "CF_HDROP requires at least one path".to_owned(),
        ));
    }
    let header_len_u32 = u32::try_from(DROPFILES_HEADER_LEN).unwrap_or(20);
    let units_total: usize = wide_paths.iter().map(|p| p.len() + 1).sum::<usize>() + 1;
    let mut out = Vec::with_capacity(DROPFILES_HEADER_LEN + units_total * 2);
    // DROPFILES: pFiles (u32 = 20), pt.x (i32 = 0), pt.y (i32 = 0), fNC (i32 = 0), fWide (i32 = 1)
    out.extend_from_slice(&header_len_u32.to_le_bytes());
    out.extend_from_slice(&0_i32.to_le_bytes());
    out.extend_from_slice(&0_i32.to_le_bytes());
    out.extend_from_slice(&0_i32.to_le_bytes());
    out.extend_from_slice(&1_i32.to_le_bytes());

    for path in wide_paths {
        if path.is_empty() || path.contains(&0) {
            return Err(ClipboardError::InvalidFormat(
                "CF_HDROP path is empty or contains an embedded NUL".to_owned(),
            ));
        }
        for &unit in path {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&0_u16.to_le_bytes());
    }
    out.extend_from_slice(&0_u16.to_le_bytes());
    Ok(out)
}

/// Decodes a wide (`fWide != 0`) `CF_HDROP` `DROPFILES` byte buffer into UTF-16 path vectors.
pub fn decode_cf_hdrop_utf16(bytes: &[u8]) -> Result<Vec<Vec<u16>>, ClipboardError> {
    if bytes.len() < DROPFILES_HEADER_LEN + 4 {
        return Err(ClipboardError::InvalidFormat(
            "CF_HDROP buffer shorter than DROPFILES header".to_owned(),
        ));
    }
    let offset = usize::try_from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .unwrap_or(usize::MAX);
    let f_wide = i32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if f_wide == 0 || offset < DROPFILES_HEADER_LEN || offset >= bytes.len() {
        return Err(ClipboardError::InvalidFormat(
            "unsupported or out-of-bounds DROPFILES header".to_owned(),
        ));
    }

    let mut paths = Vec::new();
    let mut current = Vec::new();
    for &pair in bytes[offset..].as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(pair);
        if unit == 0 {
            if current.is_empty() {
                break;
            }
            paths.push(std::mem::take(&mut current));
        } else {
            current.push(unit);
        }
    }
    if paths.is_empty() {
        return Err(ClipboardError::InvalidFormat(
            "CF_HDROP buffer contained no paths".to_owned(),
        ));
    }
    Ok(paths)
}

/// Trims trailing `GlobalAlloc` slack bytes past the PNG `IEND` chunk when `bytes`
/// contains a complete valid PNG stream; otherwise returns `bytes` unchanged.
#[must_use]
pub fn trim_png_padding(bytes: &[u8]) -> &[u8] {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if !bytes.starts_with(&PNG_SIG) {
        return bytes;
    }
    let mut pos = PNG_SIG.len();
    while let Some(header) = bytes.get(pos..pos + 8) {
        let Ok(chunk_len) = usize::try_from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ])) else {
            return bytes;
        };
        let chunk_type = &header[4..8];
        let Some(next) = pos.checked_add(12).and_then(|p| p.checked_add(chunk_len)) else {
            return bytes;
        };
        if next > bytes.len() {
            return bytes;
        }
        if chunk_type == b"IEND" {
            return &bytes[..next];
        }
        pos = next;
    }
    bytes
}

fn dib_header_and_table_len(dib: &[u8]) -> Result<usize, ClipboardError> {
    if dib.len() < MIN_DIB_HEADER_LEN {
        return Err(ClipboardError::InvalidFormat(
            "CF_DIB payload shorter than BITMAPINFOHEADER".to_owned(),
        ));
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    let header_len = usize::try_from(header_size)
        .map_err(|_| ClipboardError::InvalidFormat("invalid DIB header size".to_owned()))?;
    if header_len < MIN_DIB_HEADER_LEN || header_len > dib.len() {
        return Err(ClipboardError::InvalidFormat(
            "DIB header size out of bounds".to_owned(),
        ));
    }
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);

    let mask_bytes: usize = if header_size == 40 {
        match compression {
            BI_BITFIELDS => 12,
            BI_ALPHABITFIELDS => 16,
            _ => 0,
        }
    } else {
        0
    };
    let palette_entries: u32 = if clr_used > 0 {
        clr_used
    } else if matches!(bit_count, 1 | 4 | 8) {
        1_u32 << u32::from(bit_count)
    } else {
        0
    };
    let palette_bytes = usize::try_from(palette_entries)
        .ok()
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| ClipboardError::InvalidFormat("DIB palette overflow".to_owned()))?;
    let prefix = header_len
        .checked_add(mask_bytes)
        .and_then(|n| n.checked_add(palette_bytes))
        .ok_or_else(|| ClipboardError::InvalidFormat("DIB prefix overflow".to_owned()))?;
    if prefix > dib.len() {
        return Err(ClipboardError::InvalidFormat(
            "DIB color table exceeds buffer length".to_owned(),
        ));
    }
    Ok(prefix)
}

/// Wraps a raw Win32 `CF_DIB` buffer in a 14-byte `BITMAPFILEHEADER` (`image/bmp`).
pub fn dib_to_bmp(dib: &[u8]) -> Result<Vec<u8>, ClipboardError> {
    let prefix_len = dib_header_and_table_len(dib)?;
    let total_len = BMP_FILE_HEADER_LEN
        .checked_add(dib.len())
        .ok_or_else(|| ClipboardError::InvalidFormat("BMP size overflow".to_owned()))?;
    let total_u64 = u64::try_from(total_len).unwrap_or(u64::MAX);
    if total_u64 > MAX_CLIPBOARD_BYTES {
        return Err(ClipboardError::TooLarge {
            size: total_u64,
            max: MAX_CLIPBOARD_BYTES,
        });
    }
    let file_size = u32::try_from(total_len)
        .map_err(|_| ClipboardError::InvalidFormat("BMP exceeds u32 size".to_owned()))?;
    let off_bits = u32::try_from(BMP_FILE_HEADER_LEN + prefix_len)
        .map_err(|_| ClipboardError::InvalidFormat("BMP pixel offset overflow".to_owned()))?;

    let mut bmp = Vec::with_capacity(total_len);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0_u32.to_le_bytes());
    bmp.extend_from_slice(&off_bits.to_le_bytes());
    bmp.extend_from_slice(dib);
    Ok(bmp)
}

/// Strips a 14-byte `BITMAPFILEHEADER` from an `image/bmp` buffer to recover a
/// contiguous Win32 `CF_DIB` payload.
pub fn bmp_to_dib(bmp: &[u8]) -> Result<Vec<u8>, ClipboardError> {
    if bmp.len() <= BMP_FILE_HEADER_LEN + MIN_DIB_HEADER_LEN || !bmp.starts_with(b"BM") {
        return Err(ClipboardError::InvalidFormat(
            "invalid BMP file header".to_owned(),
        ));
    }
    let off_bits = usize::try_from(u32::from_le_bytes([bmp[10], bmp[11], bmp[12], bmp[13]]))
        .unwrap_or(usize::MAX);
    let dib_body = &bmp[BMP_FILE_HEADER_LEN..];
    let prefix_len = dib_header_and_table_len(dib_body)?;
    let tight_off = BMP_FILE_HEADER_LEN + prefix_len;
    if off_bits < tight_off || off_bits > bmp.len() {
        return Err(ClipboardError::InvalidFormat(
            "BMP bfOffBits is out of bounds".to_owned(),
        ));
    }
    if off_bits == tight_off {
        return Ok(dib_body.to_vec());
    }
    let mut out = Vec::with_capacity(prefix_len + (bmp.len() - off_bits));
    out.extend_from_slice(&dib_body[..prefix_len]);
    out.extend_from_slice(&bmp[off_bits..]);
    Ok(out)
}

/// Decodes an `application/x-openlogi-files` payload into a [`proto::FileList`].
pub fn decode_file_list(bytes: &[u8]) -> Result<proto::FileList, ClipboardError> {
    proto::FileList::decode_from_slice(bytes).map_err(|error| {
        ClipboardError::InvalidFormat(format!("invalid FileList payload: {error}"))
    })
}

/// Encodes `ClipboardData`, `Chunk`* (capped to [`MAX_CHUNK_DATA_LEN`]), and
/// `ChunkEnd` (carrying the SHA-256 of `tail`) for [`crate::transport::IncomingRpc::respond_bulk`].
pub fn encode_bulk_frames(
    sequence: u64,
    mime: &str,
    total_size: u64,
    tail: &[u8],
) -> Result<(Envelope, Vec<Envelope>, Envelope), TransportError> {
    let head = message_envelope(
        FrameKind::ClipboardData,
        &proto::ClipboardData {
            sequence,
            mime: mime.to_owned(),
            total_size,
            ..Default::default()
        },
    )?;
    let mut chunks = Vec::with_capacity(tail.len().div_ceil(MAX_CHUNK_DATA_LEN));
    for slice in tail.chunks(MAX_CHUNK_DATA_LEN) {
        chunks.push(message_envelope(
            FrameKind::Chunk,
            &proto::Chunk {
                data: slice.to_vec(),
                ..Default::default()
            },
        )?);
    }
    let sha256 = Sha256::digest(tail);
    let end = message_envelope(
        FrameKind::ChunkEnd,
        &proto::ChunkEnd {
            sha256: Some(sha256.to_vec()),
            ..Default::default()
        },
    )?;
    Ok((head, chunks, end))
}

/// Executes a bulk `ClipboardFetch` or `FileFetch` RPC over `connection`,
/// enforcing `max_bytes`, stream completion, `ChunkEnd.sha256`, and optional
/// announced `expected_sha256`.
pub async fn fetch_bulk_bytes(
    connection: &FlowConnection,
    request: Envelope,
    expected_sequence: u64,
    expected_mime: &str,
    max_bytes: u64,
    expected_sha256: Option<&[u8]>,
) -> Result<Vec<u8>, BulkFetchError> {
    let ceiling = max_bytes.min(MAX_CLIPBOARD_BYTES);
    match connection.call_bulk(request).await? {
        BulkRpcResponse::Error(err_frame) => {
            let decoded = err_frame
                .decode::<proto::Error>(InboundRole::Request)
                .map_err(|_| TransportError::InvalidPayload(FrameKind::Error))?;
            Err(BulkFetchError::PeerRejected {
                code: decoded.code.to_i32(),
                detail: decoded.detail,
            })
        }
        BulkRpcResponse::Data(mut stream) => {
            let head = stream
                .head()
                .decode::<proto::ClipboardData>(InboundRole::Request)
                .map_err(|_| TransportError::InvalidPayload(FrameKind::ClipboardData))?;
            if head.sequence != expected_sequence || head.mime != expected_mime {
                return Err(ClipboardError::InvalidFormat(format!(
                    "ClipboardData head mismatch (got seq={} mime={:?}, expected seq={} mime={:?})",
                    head.sequence, head.mime, expected_sequence, expected_mime
                ))
                .into());
            }
            if head.total_size > ceiling {
                return Err(ClipboardError::TooLarge {
                    size: head.total_size,
                    max: ceiling,
                }
                .into());
            }
            let expected_len =
                usize::try_from(head.total_size).map_err(|_| ClipboardError::TooLarge {
                    size: head.total_size,
                    max: ceiling,
                })?;

            let mut assembled = Vec::with_capacity(expected_len.min(INITIAL_BULK_BUFFER_CAP));
            let mut chunk_end_sha256: Option<Vec<u8>> = None;
            let mut saw_end = false;

            while let Some(frame) = stream.next_frame().await? {
                match frame.kind {
                    FrameKind::Chunk => {
                        let chunk = frame
                            .decode::<proto::Chunk>(InboundRole::Request)
                            .map_err(|_| TransportError::InvalidPayload(FrameKind::Chunk))?;
                        let next_len = assembled.len().saturating_add(chunk.data.len());
                        if next_len > expected_len {
                            return Err(ClipboardError::TooLarge {
                                size: u64::try_from(next_len).unwrap_or(u64::MAX),
                                max: head.total_size,
                            }
                            .into());
                        }
                        assembled.extend_from_slice(&chunk.data);
                    }
                    FrameKind::ChunkEnd => {
                        let end = frame
                            .decode::<proto::ChunkEnd>(InboundRole::Request)
                            .map_err(|_| TransportError::InvalidPayload(FrameKind::ChunkEnd))?;
                        chunk_end_sha256 = end.sha256;
                        saw_end = true;
                        break;
                    }
                    other => return Err(TransportError::UnexpectedResponse(other).into()),
                }
            }

            if !saw_end || assembled.len() != expected_len {
                return Err(ClipboardError::IntegrityMismatch.into());
            }
            let digest = Sha256::digest(&assembled);
            if let Some(ref end_sha) = chunk_end_sha256
                && end_sha.as_slice() != digest.as_slice()
            {
                return Err(ClipboardError::IntegrityMismatch.into());
            }
            if let Some(announced_sha) = expected_sha256
                && announced_sha != digest.as_slice()
            {
                return Err(ClipboardError::IntegrityMismatch.into());
            }
            Ok(assembled)
        }
    }
}

fn format_descriptor(mime: &str, bytes: &[u8]) -> proto::ClipboardFormat {
    let digest = Sha256::digest(bytes);
    proto::ClipboardFormat {
        mime: mime.to_owned(),
        size_bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        sha256: Some(digest.to_vec()),
        ..Default::default()
    }
}

fn compute_content_digest<'a>(
    text: Option<&str>,
    png: Option<&[u8]>,
    bmp: Option<&[u8]>,
    files: impl IntoIterator<Item = (&'a str, u64)>,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"openlogi-flow-clipboard-v1\0");
    if let Some(text) = text {
        hasher.update([1_u8]);
        hasher.update(u64::try_from(text.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(text.as_bytes());
    } else {
        hasher.update([0_u8]);
    }
    if let Some(png) = png {
        hasher.update([1_u8]);
        hasher.update(u64::try_from(png.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(png);
    } else {
        hasher.update([0_u8]);
    }
    if let Some(bmp) = bmp {
        hasher.update([1_u8]);
        hasher.update(u64::try_from(bmp.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(bmp);
    } else {
        hasher.update([0_u8]);
    }
    let mut sorted_files: Vec<(&'a str, u64)> = files.into_iter().collect();
    sorted_files.sort_by(|a, b| a.0.cmp(b.0));
    hasher.update(
        u64::try_from(sorted_files.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    for (rel_path, size) in sorted_files {
        hasher.update(
            u64::try_from(rel_path.len())
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        hasher.update(rel_path.as_bytes());
        hasher.update(size.to_le_bytes());
    }
    hasher.finalize().into()
}

/// No-op OS clipboard implementation on non-Windows targets.
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Default)]
pub struct SystemClipboard;

#[cfg(not(target_os = "windows"))]
impl SystemClipboard {
    /// Creates a new no-op system clipboard handle.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(not(target_os = "windows"))]
impl ClipboardProvider for SystemClipboard {
    fn sequence_number(&self) -> u64 {
        0
    }

    fn poll_local_change(&self) -> Result<Option<ClipboardSnapshot>, ClipboardError> {
        Ok(None)
    }

    fn write_remote(
        &self,
        _generation: u64,
        payload: &RemoteClipboardPayload,
    ) -> Result<(), ClipboardError> {
        payload.validate()
    }
}

/// Deterministic in-memory [`ClipboardProvider`] test double with optional
/// filesystem staging verification and full self-write suppression.
#[derive(Debug)]
pub struct MemoryClipboard {
    sequence: AtomicU64,
    staging_root: Option<PathBuf>,
    state: Mutex<MemoryState>,
}

#[derive(Debug, Default)]
struct MemoryState {
    current: ClipboardSnapshot,
    last_polled_seq: u64,
    suppressed_seq: Option<u64>,
    last_digest: Option<[u8; 32]>,
    staged_generations: Vec<(u64, StagedClipboardFiles)>,
}

impl Default for MemoryClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryClipboard {
    /// Creates an empty in-memory clipboard double.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sequence: AtomicU64::new(0),
            staging_root: None,
            state: Mutex::new(MemoryState {
                current: ClipboardSnapshot {
                    text: None,
                    image_png: None,
                    image_bmp: None,
                    files: Vec::new(),
                },
                last_polled_seq: 0,
                suppressed_seq: None,
                last_digest: None,
                staged_generations: Vec::new(),
            }),
        }
    }

    /// Creates an in-memory clipboard double that also stages received remote
    /// files on disk under `staging_root/{generation}`.
    #[must_use]
    pub const fn with_staging_root(staging_root: PathBuf) -> Self {
        Self {
            sequence: AtomicU64::new(0),
            staging_root: Some(staging_root),
            state: Mutex::new(MemoryState {
                current: ClipboardSnapshot {
                    text: None,
                    image_png: None,
                    image_bmp: None,
                    files: Vec::new(),
                },
                last_polled_seq: 0,
                suppressed_seq: None,
                last_digest: None,
                staged_generations: Vec::new(),
            }),
        }
    }

    /// Simulates a local user copy, advancing the sequence counter without
    /// self-write suppression.
    pub fn set_local(&self, snapshot: ClipboardSnapshot) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.current = snapshot;
        self.sequence.fetch_add(1, Ordering::AcqRel);
    }

    /// Simulates copying UTF-8 plain text locally.
    pub fn set_local_text(&self, text: impl Into<String>) {
        self.set_local(ClipboardSnapshot {
            text: Some(text.into()),
            ..Default::default()
        });
    }

    /// Simulates copying a PNG image locally.
    pub fn set_local_png(&self, png: impl Into<Vec<u8>>) {
        let vec = png.into();
        self.set_local(ClipboardSnapshot {
            image_png: Some(Arc::from(vec.as_slice())),
            ..Default::default()
        });
    }

    /// Simulates copying in-memory files locally.
    pub fn set_local_files(&self, files: impl IntoIterator<Item = (String, Vec<u8>)>) {
        let entries = files
            .into_iter()
            .map(|(relative_path, data)| LocalClipboardFile {
                relative_path,
                size_bytes: u64::try_from(data.len()).unwrap_or(u64::MAX),
                modified_at_ms: 0,
                source: ClipboardFileSource::Bytes(Arc::from(data.as_slice())),
            })
            .collect();
        self.set_local(ClipboardSnapshot {
            files: entries,
            ..Default::default()
        });
    }

    /// Returns a clone of the current clipboard snapshot.
    #[must_use]
    pub fn snapshot(&self) -> ClipboardSnapshot {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current
            .clone()
    }

    /// Returns the filesystem staging records produced by [`Self::write_remote`].
    #[must_use]
    pub fn staged_generations(&self) -> Vec<(u64, StagedClipboardFiles)> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .staged_generations
            .clone()
    }
}

impl ClipboardProvider for MemoryClipboard {
    fn sequence_number(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    fn poll_local_change(&self) -> Result<Option<ClipboardSnapshot>, ClipboardError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let seq = self.sequence.load(Ordering::Acquire);
        if seq == 0 || seq == state.last_polled_seq {
            return Ok(None);
        }
        state.last_polled_seq = seq;
        if state.suppressed_seq == Some(seq) {
            return Ok(None);
        }
        if state.current.is_empty() {
            return Ok(None);
        }
        state.current.validate()?;
        let digest = state.current.content_digest();
        if state.last_digest == Some(digest) {
            return Ok(None);
        }
        state.last_digest = Some(digest);
        Ok(Some(state.current.clone()))
    }

    fn write_remote(
        &self,
        generation: u64,
        payload: &RemoteClipboardPayload,
    ) -> Result<(), ClipboardError> {
        payload.validate()?;
        let staged = if let Some(root) = &self.staging_root
            && !payload.files.is_empty()
        {
            Some(stage_remote_files(root, generation, &payload.files)?)
        } else {
            None
        };

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.current = payload.to_memory_snapshot();
        if let Some(staged) = staged {
            state.staged_generations.push((generation, staged));
        }
        let next_seq = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
        state.suppressed_seq = Some(next_seq);
        state.last_polled_seq = next_seq;
        state.last_digest = Some(payload.content_digest());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct TempTestDir(PathBuf);

    impl TempTestDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "openlogi-flow-clip-test-{}-{tag}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitize_relative_path_blocks_traversal_drives_streams_and_devices() {
        assert_eq!(
            sanitize_relative_path("report.pdf").unwrap(),
            PathBuf::from("report.pdf")
        );
        assert_eq!(
            sanitize_relative_path("screenshots/2026/capture.png").unwrap(),
            Path::new("screenshots").join("2026").join("capture.png")
        );

        for malicious in [
            "",
            ".",
            "..",
            "../secret.txt",
            "docs/../../etc/passwd",
            "/etc/passwd",
            "docs//empty.txt",
            "docs/",
            "docs\\evil.txt",
            "C:/Windows/System32/cmd.exe",
            "C:evil.txt",
            "note.txt:Zone.Identifier",
            "CON",
            "con.txt",
            "LPT1.log",
            "trailing.",
            "trailing ",
            "bad\0name.txt",
        ] {
            assert!(
                matches!(
                    sanitize_relative_path(malicious),
                    Err(ClipboardError::InvalidRelativePath(_))
                ),
                "expected {malicious:?} to be rejected"
            );
        }
    }

    #[test]
    fn stage_remote_files_creates_hierarchy_and_collects_top_level_drop_paths() {
        let tmp = TempTestDir::new("stage");
        let files = vec![
            RemoteClipboardFile {
                relative_path: "readme.txt".to_owned(),
                modified_at_ms: 1_700_000_000_000,
                data: b"hello flow".to_vec(),
            },
            RemoteClipboardFile {
                relative_path: "album/one.bin".to_owned(),
                modified_at_ms: 0,
                data: vec![1, 2, 3],
            },
            RemoteClipboardFile {
                relative_path: "album/nested/two.bin".to_owned(),
                modified_at_ms: 0,
                data: vec![4, 5],
            },
        ];

        let staged = stage_remote_files(&tmp.0, 7, &files).unwrap();
        assert_eq!(staged.generation_dir, tmp.0.join("7"));
        assert_eq!(
            staged.drop_paths,
            vec![
                tmp.0.join("7").join("readme.txt"),
                tmp.0.join("7").join("album")
            ]
        );
        assert_eq!(
            fs::read(tmp.0.join("7").join("readme.txt")).unwrap(),
            b"hello flow"
        );
        assert_eq!(
            fs::read(tmp.0.join("7").join("album").join("nested").join("two.bin")).unwrap(),
            vec![4, 5]
        );

        let collected = collect_local_files(&staged.drop_paths).unwrap();
        assert_eq!(collected.len(), 3);
        let (_, slice) = ClipboardSnapshot {
            files: collected,
            ..Default::default()
        }
        .file_slice(0, 6)
        .unwrap();
        assert_eq!(slice, b"flow");
    }

    #[test]
    fn utf16_and_cf_hdrop_binary_layouts_round_trip() {
        let encoded = encode_utf16le_nul("FluentLogi Flow");
        assert_eq!(decode_utf16le_nul(&encoded).unwrap(), "FluentLogi Flow");

        let p1: Vec<u16> = "C:\\Temp\\FlowClipboard\\1\\a.txt".encode_utf16().collect();
        let p2: Vec<u16> = "C:\\Temp\\FlowClipboard\\1\\b.png".encode_utf16().collect();
        let hdrop = encode_cf_hdrop_utf16(&[p1.clone(), p2.clone()]).unwrap();
        assert_eq!(&hdrop[0..4], &20_u32.to_le_bytes());
        assert_eq!(&hdrop[16..20], &1_i32.to_le_bytes());
        assert_eq!(decode_cf_hdrop_utf16(&hdrop).unwrap(), vec![p1, p2]);
    }

    #[test]
    fn dib_and_bmp_round_trip_and_png_padding_trims_cleanly() {
        // Minimal 1x1 32-bpp BGRA BITMAPINFOHEADER (40 bytes) + 4 pixel bytes.
        let mut dib = vec![0_u8; 44];
        dib[0..4].copy_from_slice(&40_u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1_i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1_i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1_u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32_u16.to_le_bytes());
        dib[40..44].copy_from_slice(&[0x11, 0x22, 0x33, 0xff]);

        let bmp = dib_to_bmp(&dib).unwrap();
        assert!(bmp.starts_with(b"BM"));
        assert_eq!(bmp_to_dib(&bmp).unwrap(), dib);

        // Minimal PNG signature + 0-byte IEND chunk + 5 trailing GlobalAlloc slack bytes.
        let mut padded_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        padded_png.extend_from_slice(&0_u32.to_be_bytes());
        padded_png.extend_from_slice(b"IEND");
        padded_png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        let valid_len = padded_png.len();
        padded_png.extend_from_slice(&[0, 0, 0, 0, 0]);
        assert_eq!(trim_png_padding(&padded_png).len(), valid_len);
    }

    #[test]
    fn memory_clipboard_suppresses_remote_self_writes_until_new_local_copy() {
        let clip = MemoryClipboard::new();
        assert_eq!(clip.sequence_number(), 0);
        assert!(clip.poll_local_change().unwrap().is_none());

        clip.write_remote(
            1,
            &RemoteClipboardPayload {
                text: Some("from peer".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            clip.poll_local_change().unwrap().is_none(),
            "remote write must not echo back as a local change"
        );

        // Even if the sequence number bumps without content changing (simulating
        // an OS clipboard-history touch), the matching digest still suppresses echo.
        clip.set_local_text("from peer");
        assert!(clip.poll_local_change().unwrap().is_none());

        // A genuinely new local copy is detected once.
        clip.set_local_text("fresh local copy");
        let change = clip.poll_local_change().unwrap().expect("new local copy");
        assert_eq!(change.text.as_deref(), Some("fresh local copy"));
        assert!(clip.poll_local_change().unwrap().is_none());
    }

    #[test]
    fn encode_bulk_frames_keeps_every_chunk_within_max_chunk_len() {
        let payload = vec![0x5a_u8; MAX_CHUNK_DATA_LEN * 2 + 123];
        let (head, chunks, end) =
            encode_bulk_frames(9, MIME_OCTET_STREAM, payload.len() as u64, &payload).unwrap();
        assert_eq!(head.kind, FrameKind::ClipboardData);
        assert_eq!(chunks.len(), 3);
        for chunk in &chunks {
            assert!(chunk.payload.len() <= MAX_CHUNK_LEN);
        }
        assert_eq!(end.kind, FrameKind::ChunkEnd);
    }
}
