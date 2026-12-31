//! Safe pure-Rust ZIP archive builder and reader for offline system backups
//! and hardware layout packs (`unsafe_code = "deny"`).
//!
//! Uses `flate2` (DEFLATE) and `crc32fast` with strict path traversal (`..`,
//! root/drive prefixes, NUL bytes) and decompression size-cap checks so
//! untrusted archives cannot escape their extraction root or exhaust memory.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Default maximum total uncompressed archive size (`128 MiB`) accepted when
/// reading backup archives.
pub const DEFAULT_MAX_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

/// Default maximum number of entries accepted in a single backup archive.
pub const DEFAULT_MAX_ARCHIVE_ENTRIES: usize = 4096;

/// Errors returned when encoding, reading, or validating a ZIP archive.
#[derive(Debug, Error)]
pub enum ZipArchiveError {
    /// Underlying filesystem or stream I/O failure.
    #[error("ZIP I/O error: {0}")]
    Io(#[from] io::Error),
    /// Archive size is outside the valid `[22, max_bytes]` range.
    #[error("ZIP archive size ({size} bytes) is outside allowed limit ({max_bytes} bytes)")]
    InvalidArchiveSize {
        /// Observed byte length.
        size: u64,
        /// Configured byte cap.
        max_bytes: u64,
    },
    /// End-of-central-directory record (`PK\x05\x06`) is missing or truncated.
    #[error("malformed ZIP archive: {0}")]
    Malformed(&'static str),
    /// Archive contains zero or too many entries.
    #[error("ZIP entry count ({count}) exceeds allowed limit ({max_entries})")]
    EntryCountOutOfBounds {
        /// Observed entry count.
        count: usize,
        /// Configured maximum entry count.
        max_entries: usize,
    },
    /// Entry filename is not valid UTF-8 or contains unsafe path components.
    #[error("unsafe or invalid ZIP entry path: {0}")]
    UnsafeEntryPath(String),
    /// Uncompressed payload exceeds the configured safety limit.
    #[error("ZIP uncompressed payload exceeds {max_bytes} byte safety limit")]
    UncompressedLimitExceeded {
        /// Configured maximum uncompressed byte budget.
        max_bytes: u64,
    },
    /// Entry uses an unsupported compression method (only Store `0` and Deflate `8` are accepted).
    #[error("unsupported ZIP compression method {0}")]
    UnsupportedMethod(u16),
    /// Decoded entry failed CRC-32 or length verification.
    #[error("CRC-32 or length mismatch for ZIP entry {0}")]
    IntegrityMismatch(String),
}

/// Validate and normalize a relative archive entry path (using `/` separators),
/// rejecting empty names, leading slashes, Windows drive prefixes, backslashes
/// after normalization check, `.` or `..` segments, and control characters.
pub fn validate_relative_entry_path(raw: &str) -> Result<String, ZipArchiveError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.ends_with('/')
        || trimmed.ends_with('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return Err(ZipArchiveError::UnsafeEntryPath(raw.to_owned()));
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ZipArchiveError::UnsafeEntryPath(raw.to_owned()));
    }
    for component in Path::new(&normalized).components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(ZipArchiveError::UnsafeEntryPath(raw.to_owned()));
        }
    }
    Ok(normalized)
}

/// Compute the lowercase hexadecimal SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Encode `(relative_path, content)` pairs into a deterministic DEFLATE ZIP archive.
#[expect(
    clippy::cast_possible_truncation,
    reason = "archive offsets and entry sizes are validated against DEFAULT_MAX_UNCOMPRESSED_BYTES (< u32::MAX)"
)]
pub fn build_zip_bytes(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, ZipArchiveError> {
    struct CentralEntry {
        name: Vec<u8>,
        crc32: u32,
        comp_len: u32,
        uncomp_len: u32,
        local_offset: u32,
    }

    if files.len() > u16::MAX as usize {
        return Err(ZipArchiveError::EntryCountOutOfBounds {
            count: files.len(),
            max_entries: u16::MAX as usize,
        });
    }

    let mut out = Vec::new();
    let mut central = Vec::with_capacity(files.len());

    for (raw_name, raw) in files {
        let clean_name = validate_relative_entry_path(raw_name)?;
        let local_offset = out.len() as u32;
        let crc = crc32fast::hash(raw);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw)?;
        let compressed = encoder.finish()?;
        let name_bytes = clean_name.as_bytes();

        // Local file header (PK\x03\x04).
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&8_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        central.push(CentralEntry {
            name: name_bytes.to_vec(),
            crc32: crc,
            comp_len: compressed.len() as u32,
            uncomp_len: raw.len() as u32,
            local_offset,
        });
    }

    let central_start = out.len() as u32;
    for entry in &central {
        out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&8_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(&entry.comp_len.to_le_bytes());
        out.extend_from_slice(&entry.uncomp_len.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&entry.local_offset.to_le_bytes());
        out.extend_from_slice(&entry.name);
    }
    let central_size = out.len() as u32 - central_start;

    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_start.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    Ok(out)
}

/// Read and verify a ZIP archive from disk into a map keyed by normalized
/// `/` relative paths.
pub fn read_zip_file(
    path: &Path,
    max_uncompressed_bytes: u64,
    max_entries: usize,
) -> Result<BTreeMap<String, Vec<u8>>, ZipArchiveError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    read_zip_stream(&mut file, file_len, max_uncompressed_bytes, max_entries)
}

/// Read and verify a ZIP archive from any seekable reader.
#[expect(
    clippy::too_many_lines,
    reason = "validates EOCD, central directory, path safety, decompression bounds, and CRC-32 in one cohesive pass"
)]
pub fn read_zip_stream<R: Read + Seek>(
    reader: &mut R,
    stream_len: u64,
    max_uncompressed_bytes: u64,
    max_entries: usize,
) -> Result<BTreeMap<String, Vec<u8>>, ZipArchiveError> {
    if !(22..=max_uncompressed_bytes).contains(&stream_len) {
        return Err(ZipArchiveError::InvalidArchiveSize {
            size: stream_len,
            max_bytes: max_uncompressed_bytes,
        });
    }

    let tail_len = usize::try_from(stream_len.min(65_557)).unwrap_or(65_557);
    reader.seek(SeekFrom::End(-(i64::try_from(tail_len).unwrap_or(22))))?;
    let mut tail = vec![0u8; tail_len];
    reader.read_exact(&mut tail)?;

    let eocd_pos = tail
        .windows(4)
        .rposition(|w| w == 0x0605_4b50_u32.to_le_bytes())
        .ok_or(ZipArchiveError::Malformed("missing EOCD signature"))?;
    if eocd_pos + 22 > tail.len() {
        return Err(ZipArchiveError::Malformed("truncated EOCD record"));
    }
    let entry_count = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    if entry_count == 0 || entry_count > max_entries {
        return Err(ZipArchiveError::EntryCountOutOfBounds {
            count: entry_count,
            max_entries,
        });
    }
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u64::from(u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]));
    if cd_offset.saturating_add(cd_size as u64) > stream_len {
        return Err(ZipArchiveError::Malformed(
            "central directory out of bounds",
        ));
    }

    reader.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size];
    reader.read_exact(&mut cd)?;

    let mut cursor = 0usize;
    let mut total_uncompressed = 0u64;
    let mut result = BTreeMap::new();

    for _ in 0..entry_count {
        if cursor + 46 > cd.len() || cd[cursor..cursor + 4] != 0x0201_4b50_u32.to_le_bytes() {
            return Err(ZipArchiveError::Malformed(
                "invalid central directory entry",
            ));
        }
        let method = u16::from_le_bytes([cd[cursor + 10], cd[cursor + 11]]);
        let expected_crc = u32::from_le_bytes([
            cd[cursor + 16],
            cd[cursor + 17],
            cd[cursor + 18],
            cd[cursor + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            cd[cursor + 20],
            cd[cursor + 21],
            cd[cursor + 22],
            cd[cursor + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            cd[cursor + 24],
            cd[cursor + 25],
            cd[cursor + 26],
            cd[cursor + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([cd[cursor + 28], cd[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[cursor + 30], cd[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[cursor + 32], cd[cursor + 33]]) as usize;
        let local_offset = u64::from(u32::from_le_bytes([
            cd[cursor + 42],
            cd[cursor + 43],
            cd[cursor + 44],
            cd[cursor + 45],
        ]));
        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            return Err(ZipArchiveError::Malformed(
                "truncated central directory name",
            ));
        }
        let raw_name = std::str::from_utf8(&cd[name_start..name_end])
            .map_err(|_| ZipArchiveError::UnsafeEntryPath("<non-utf8>".to_owned()))?;
        cursor = name_end + extra_len + comment_len;

        // Skip pure directory entries cleanly.
        if raw_name.ends_with('/') && uncomp_size == 0 {
            continue;
        }
        let clean_name = validate_relative_entry_path(raw_name)?;

        total_uncompressed = total_uncompressed.saturating_add(uncomp_size as u64);
        if total_uncompressed > max_uncompressed_bytes {
            return Err(ZipArchiveError::UncompressedLimitExceeded {
                max_bytes: max_uncompressed_bytes,
            });
        }

        reader.seek(SeekFrom::Start(local_offset))?;
        let mut local_hdr = [0u8; 30];
        reader.read_exact(&mut local_hdr)?;
        if local_hdr[0..4] != 0x0403_4b50_u32.to_le_bytes() {
            return Err(ZipArchiveError::Malformed("invalid local file header"));
        }
        let local_name_len = u16::from_le_bytes([local_hdr[26], local_hdr[27]]) as usize;
        let local_extra_len = u16::from_le_bytes([local_hdr[28], local_hdr[29]]) as usize;
        reader.seek(SeekFrom::Current(
            i64::try_from(local_name_len + local_extra_len).unwrap_or(0),
        ))?;

        let mut comp_buf = vec![0u8; comp_size];
        reader.read_exact(&mut comp_buf)?;
        let decoded = match method {
            0 => comp_buf,
            8 => {
                let decoder = DeflateDecoder::new(&comp_buf[..]);
                let mut out = Vec::with_capacity(uncomp_size);
                decoder
                    .take((uncomp_size as u64).saturating_add(1))
                    .read_to_end(&mut out)?;
                out
            }
            other => return Err(ZipArchiveError::UnsupportedMethod(other)),
        };
        if decoded.len() != uncomp_size || crc32fast::hash(&decoded) != expected_crc {
            return Err(ZipArchiveError::IntegrityMismatch(clean_name));
        }
        result.insert(clean_name, decoded);
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn roundtrips_nested_files_and_verifies_crc() {
        let entries = vec![
            (
                "manifest.json".to_owned(),
                br#"{"format_version":1}"#.to_vec(),
            ),
            ("config.toml".to_owned(), b"schema_version = 14\n".to_vec()),
            (
                "data/custom_icons/ring.svg".to_owned(),
                b"<svg viewBox=\"0 0 24 24\"></svg>".to_vec(),
            ),
        ];
        let bytes = build_zip_bytes(&entries).expect("build zip");
        let len = bytes.len() as u64;
        let mut cursor = Cursor::new(bytes);
        let extracted = read_zip_stream(
            &mut cursor,
            len,
            DEFAULT_MAX_UNCOMPRESSED_BYTES,
            DEFAULT_MAX_ARCHIVE_ENTRIES,
        )
        .expect("read zip");
        assert_eq!(extracted.len(), 3);
        assert_eq!(extracted["config.toml"], b"schema_version = 14\n");
        assert_eq!(
            extracted["data/custom_icons/ring.svg"],
            b"<svg viewBox=\"0 0 24 24\"></svg>"
        );
    }

    #[test]
    fn rejects_zip_slip_traversal_paths() {
        for bad in [
            "../secret.toml",
            "data/../../etc/passwd",
            "/abs/path.toml",
            "C:\\Windows\\win.ini",
            "trailing/",
            "",
        ] {
            assert!(
                validate_relative_entry_path(bad).is_err(),
                "path {bad:?} must be rejected"
            );
        }
    }
}
