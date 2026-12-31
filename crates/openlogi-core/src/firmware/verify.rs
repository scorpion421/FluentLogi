//! Firmware bundle verification (`firmware.jcat` + `SHA-256` + `*.metainfo.xml`
//! + 16-byte Logitech `0x00d0` DFU header + `0x00d1` RDFU JSON + `.zip`-in-`.cab`
//! unwrapping) and LVFS `firmware.xml` catalog parsing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;

use flate2::read::{DeflateDecoder, GzDecoder};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::cab::{self, CAB_MAGIC, CabError, MAX_CAB_UNCOMPRESSED_BYTES};
use super::{
    FirmwareBundleFormat, LvfsUpdateCandidate, VerifiedFirmwareBundle,
    is_hard_blocked_class3_prefix,
};

/// Base HTTPS URL used to resolve relative `<location>` entries in LVFS
/// `firmware.xml.zst` / `firmware.xml.xz` catalogs.
pub const LVFS_DOWNLOADS_BASE_URL: &str = "https://cdn.fwupd.org/downloads/";

/// Required packet alignment (`16` bytes) for HID++ 2.0 `0x00d0` DFU images.
pub const DFU_PACKET_ALIGNMENT: usize = 16;

/// Minimum valid `.dfu` binary length (`32` bytes: 16-byte header + at least one 16-byte packet).
pub const MIN_DFU_BUNDLE_BYTES: usize = 32;

/// Maximum accepted `.dfu` / RDFU binary length (`16 MiB`).
pub const MAX_DFU_BUNDLE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum decompressed size (`1 MiB`) allowed when inflating `firmware.jcat`.
const MAX_JCAT_BYTES: u64 = 1024 * 1024;

/// ZIP local file header signature (`PK\x03\x04`).
const ZIP_LOCAL_HEADER_MAGIC: &[u8; 4] = b"PK\x03\x04";

/// Fully verified firmware bundle ready to hand off to the DFU transfer engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedFirmwareBundle {
    /// Verified high-level bundle metadata and warnings.
    pub meta: VerifiedFirmwareBundle,
    /// First 16 bytes of the `.dfu` image (`0x00d0` `dfuStart` header), or for
    /// `0x00d1` RDFU JSON bundles `[fw_entity, magic[0..10], 0, 0, 0, 0, 0]`.
    pub dfu_header: [u8; 16],
    /// Remaining 16-byte-aligned firmware data and signature packets after
    /// `dfu_header` (`0x00d0`), or concatenated block bytes (`0x00d1` RDFU).
    pub dfu_payload: Vec<u8>,
    /// Per-block binary payloads for `0x00d1` RDFU JSON bundles (empty for
    /// `0x00d0` `.dfu` images).
    pub rdfu_blocks: Vec<Vec<u8>>,
    /// Optional 12-hex uppercase `modelId` declared in `0x00d1` RDFU JSON
    /// metadata (e.g. `Some("B03400000000")`), validated against live `0x0003`
    /// hardware `model_id` when both are non-zero.
    pub rdfu_model_id: Option<String>,
}

/// Errors returned when loading, unpacking, or verifying a firmware bundle.
#[derive(Debug, Error)]
pub enum BundleVerifyError {
    /// Underlying filesystem read failure.
    #[error("failed to read firmware bundle: {0}")]
    Io(#[from] std::io::Error),
    /// Cabinet archive extraction error.
    #[error("failed to extract LVFS cabinet archive: {0}")]
    Cab(#[from] CabError),
    /// Bundle file exceeds maximum read cap before extraction.
    #[error("firmware bundle file size ({size} bytes) exceeds {max_bytes} byte safety limit")]
    FileTooLarge {
        /// Observed file size in bytes.
        size: u64,
        /// Maximum permitted size in bytes.
        max_bytes: u64,
    },
    /// Firmware `.dfu` binary violates size bounds or 16-byte packet alignment.
    #[error("invalid firmware payload size ({size} bytes): {reason}")]
    InvalidPayloadSize {
        /// Observed byte length.
        size: usize,
        /// Violated constraint description.
        reason: &'static str,
    },
    /// The 16-byte Logitech DFU header or RDFU JSON container is malformed.
    #[error("invalid Logitech DFU header: {0}")]
    InvalidDfuHeader(String),
    /// Firmware image targets a permanently blocked Class 3 family (`RQR*` or `U00*`).
    #[error("firmware prefix '{prefix}' belongs to a permanently blocked Class 3 legacy family")]
    HardBlockedClass3 {
        /// Rejected firmware prefix.
        prefix: String,
    },
    /// A required file is missing from the LVFS `.cab` or `.zip` archive.
    #[error("missing required LVFS archive entry: {0}")]
    MissingArchiveEntry(&'static str),
    /// `firmware.jcat` could not be decompressed or parsed cleanly.
    #[error("invalid firmware.jcat manifest: {0}")]
    InvalidJcat(String),
    /// `*.metainfo.xml` is invalid UTF-8 or lacks a required content checksum.
    #[error("invalid metainfo.xml manifest: {0}")]
    InvalidMetainfo(String),
    /// Computed SHA-256 digest disagreed with `firmware.jcat` or `metainfo.xml`.
    #[error(
        "SHA-256 integrity mismatch for {entry} ({source_manifest}): expected {expected}, got {actual}"
    )]
    ChecksumMismatch {
        /// Entry filename that failed verification.
        entry: String,
        /// Manifest that declared the expected digest.
        source_manifest: &'static str,
        /// Expected lowercase hex digest.
        expected: String,
        /// Computed lowercase hex digest.
        actual: String,
    },
}

/// Decoded fields from the 16-byte Logitech HID++ 2.0 `0x00d0` DFU header (or
/// equivalent `0x00d1` RDFU metadata).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDfuHeader {
    /// Target HID++ firmware entity index (byte `0`).
    pub target_entity_index: u8,
    /// Encryption mode byte (byte `11` in canonical `0x00d0` layout).
    pub encryption_mode: u8,
    /// Three-character uppercase ASCII firmware prefix (e.g. `"MPM"`, `"MPK"`, `"RBM"`).
    pub magic_prefix: String,
    /// Firmware major version parsed from the header or bundle metadata.
    pub major: u8,
    /// Firmware minor version parsed from the header or bundle metadata.
    pub minor: u8,
    /// Firmware build number parsed from the header or bundle metadata.
    pub build: u16,
    /// Security level byte (byte `13`).
    pub security_level: u8,
}

struct ParsedJcat {
    sha256_by_id: BTreeMap<String, String>,
    pkcs7_signature_present: bool,
}

struct ParsedMetainfo {
    component_id: Option<String>,
    release_version: Option<String>,
    release_notes: Option<String>,
    content_sha256_by_file: BTreeMap<String, String>,
    fallback_content_sha256: Option<String>,
}

struct DecodedFirmwarePayload {
    dfu_header: [u8; 16],
    dfu_payload: Vec<u8>,
    rdfu_blocks: Vec<Vec<u8>>,
    rdfu_model_id: Option<String>,
    parsed: ParsedDfuHeader,
}

/// Read a `.cab`, `.dfu`, or `.rdfu`/`.json` file from disk and run full
/// format, header, and cryptographic integrity verification.
pub fn load_and_verify_bundle(path: &Path) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_CAB_UNCOMPRESSED_BYTES {
        return Err(BundleVerifyError::FileTooLarge {
            size: meta.len(),
            max_bytes: MAX_CAB_UNCOMPRESSED_BYTES,
        });
    }
    let bytes = std::fs::read(path)?;
    parse_and_verify_bundle_bytes(&path.display().to_string(), &bytes)
}

/// Parse and verify an LVFS `.cab` archive, a standalone signed `.dfu` image,
/// or a standalone `0x00d1` RDFU JSON container already loaded into memory.
pub fn parse_and_verify_bundle_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    let ext_is_cab = Path::new(source_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cab"));
    if bytes.starts_with(CAB_MAGIC) {
        verify_lvfs_cab_bytes(source_name, bytes)
    } else if ext_is_cab {
        Err(BundleVerifyError::InvalidDfuHeader(
            "file has .cab extension but is missing the Microsoft Cabinet (MSCF) magic header"
                .to_owned(),
        ))
    } else if looks_like_rdfu_json(bytes) {
        verify_raw_rdfu_bytes(source_name, bytes)
    } else {
        verify_raw_dfu_bytes(source_name, bytes)
    }
}

/// Parse and validate the 16-byte Logitech `0x00d0` `dfuStart` header.
///
/// Verified HID++ 2.0 `0x00d0` wire layout:
/// - Byte `0`: `target_entity_index` (`fwEntity`)
/// - Bytes `1..11`: 10-byte `magicStr` (typically null-padded ASCII beginning
///   with `[A-Z0-9]{3}`, e.g. `"MPM22"`, `"RBM24"`)
/// - Byte `11`: `encryption_mode` (`encrypt`)
/// - Byte `12`: flags (`flag`)
/// - Byte `13`: `security_level` (`securLvl`)
/// - Bytes `14..16`: reserved / optional big-endian `build`
pub fn parse_dfu_header(header: &[u8; 16]) -> Result<ParsedDfuHeader, BundleVerifyError> {
    parse_dfu_header_with_hint(header, None)
}

fn parse_dfu_header_with_hint(
    header: &[u8; 16],
    prefix_hint: Option<&str>,
) -> Result<ParsedDfuHeader, BundleVerifyError> {
    // Always enforce Class 3 hard-block regardless of whether a legacy image
    // places the ASCII prefix at bytes 1..4 or 2..5 or in metadata.
    for candidate_slice in [&header[1..4], &header[2..5]] {
        if let Ok(text) = std::str::from_utf8(candidate_slice)
            && is_hard_blocked_class3_prefix(text)
        {
            return Err(BundleVerifyError::HardBlockedClass3 {
                prefix: text.to_ascii_uppercase(),
            });
        }
    }
    if let Some(hint) = prefix_hint
        && is_hard_blocked_class3_prefix(hint)
    {
        return Err(BundleVerifyError::HardBlockedClass3 {
            prefix: hint.trim().to_ascii_uppercase(),
        });
    }

    if header[0] > 0x1f {
        return Err(BundleVerifyError::InvalidDfuHeader(format!(
            "target firmware entity index ({:#04x}) is out of range (expected 0x00..=0x1f)",
            header[0]
        )));
    }
    if header[11] > 0x0f {
        return Err(BundleVerifyError::InvalidDfuHeader(format!(
            "encryption mode byte ({:#04x}) is out of range for Logitech 0x00d0 DFU",
            header[11]
        )));
    }

    let canonical_prefix = &header[1..4];
    let has_ascii_prefix = canonical_prefix[0].is_ascii_uppercase()
        && canonical_prefix
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    let has_lowercase_ascii_prefix = canonical_prefix.iter().all(u8::is_ascii_alphanumeric)
        && canonical_prefix.iter().any(u8::is_ascii_lowercase);

    if has_lowercase_ascii_prefix {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "magic prefix bytes 1..4 must be uppercase ASCII [A-Z0-9]{3}".to_owned(),
        ));
    }

    let (magic_prefix, major, minor, mut build) = if has_ascii_prefix {
        let prefix = std::str::from_utf8(canonical_prefix)
            .map_err(|_| BundleVerifyError::InvalidDfuHeader("non-UTF-8 magic prefix".to_owned()))?
            .to_owned();
        let tail_slice = &header[4..11];
        let tail_end = tail_slice
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(tail_slice.len());
        let tail_bytes = &tail_slice[..tail_end];
        let tail_str = std::str::from_utf8(tail_bytes).unwrap_or("");
        let (maj, min, bld) = parse_version_triplet(tail_str).unwrap_or((0, 0, 0));
        (prefix, maj, min, bld)
    } else if let Some(hint_prefix) = prefix_hint.and_then(extract_prefix_from_hint) {
        if is_hard_blocked_class3_prefix(&hint_prefix) {
            return Err(BundleVerifyError::HardBlockedClass3 {
                prefix: hint_prefix,
            });
        }
        (hint_prefix, 0, 0, 0)
    } else {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "magic prefix bytes 1..4 must be uppercase ASCII [A-Z0-9]{3}".to_owned(),
        ));
    };

    if build == 0 {
        build = u16::from_be_bytes([header[14], header[15]]);
    }

    Ok(ParsedDfuHeader {
        target_entity_index: header[0],
        encryption_mode: header[11],
        magic_prefix,
        major,
        minor,
        build,
        security_level: header[13],
    })
}

fn verify_lvfs_cab_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    let entries = cab::extract_cab_entries(bytes)?;

    let (_, jcat_bytes) = entries
        .iter()
        .find(|(name, _)| basename(name).eq_ignore_ascii_case("firmware.jcat"))
        .ok_or(BundleVerifyError::MissingArchiveEntry("firmware.jcat"))?;
    let jcat = parse_jcat_bytes(jcat_bytes)?;

    let (metainfo_name, metainfo_bytes) = entries
        .iter()
        .find(|(name, _)| name.to_ascii_lowercase().ends_with(".metainfo.xml"))
        .ok_or(BundleVerifyError::MissingArchiveEntry("*.metainfo.xml"))?;

    // If firmware.jcat covers metainfo.xml, verify its digest as well.
    if let Some(expected_meta_sha) = lookup_by_name(&jcat.sha256_by_id, metainfo_name) {
        let actual_meta_sha = sha256_hex(metainfo_bytes);
        if actual_meta_sha != expected_meta_sha {
            return Err(BundleVerifyError::ChecksumMismatch {
                entry: metainfo_name.clone(),
                source_manifest: "firmware.jcat",
                expected: expected_meta_sha.to_owned(),
                actual: actual_meta_sha,
            });
        }
    }

    let metainfo_xml = std::str::from_utf8(metainfo_bytes)
        .map_err(|_| BundleVerifyError::InvalidMetainfo("metainfo.xml is not UTF-8".to_owned()))?;
    let metainfo = parse_metainfo_xml(metainfo_xml);

    let (payload_name, payload_bytes) = locate_cab_payload(&entries, &metainfo, &jcat)?;
    let actual_sha256 = verify_cab_payload_checksums(payload_name, payload_bytes, &jcat, &metainfo)?;

    // Some LVFS Logitech .cab bundles (e.g. Bolt receiver FU_TYPE_ZIP_FIRMWARE)
    // wrap the .dfu or .rdfu payload inside a .zip entry after verifying the
    // outer archive checksum.
    let unwrapped_zip: Option<(String, Vec<u8>)> = if payload_bytes.starts_with(ZIP_LOCAL_HEADER_MAGIC)
        || Path::new(payload_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        Some(extract_zip_firmware_entry(payload_bytes)?)
    } else {
        None
    };

    let (inner_name, inner_bytes): (&str, &[u8]) = match unwrapped_zip.as_ref() {
        Some((name, data)) => (name.as_str(), data.as_slice()),
        None => (payload_name, payload_bytes),
    };

    enforce_not_class3_hints([
        metainfo.component_id.as_deref(),
        metainfo.release_version.as_deref(),
        Some(payload_name),
        Some(inner_name),
    ])?;

    let prefix_hint = metainfo
        .release_version
        .as_deref()
        .or(metainfo.component_id.as_deref())
        .or_else(|| Some(basename(inner_name)));

    let mut decoded = if looks_like_rdfu_json(inner_bytes) {
        parse_rdfu_json_bytes(inner_bytes, prefix_hint)?
    } else {
        let (dfu_header, dfu_payload, parsed) = split_and_parse_dfu(inner_bytes, prefix_hint)?;
        DecodedFirmwarePayload {
            dfu_header,
            dfu_payload,
            rdfu_blocks: Vec::new(),
            rdfu_model_id: None,
            parsed,
        }
    };

    if let Some(release_ver) = metainfo.release_version.as_deref() {
        apply_version_fallback(&mut decoded.parsed, release_ver);
    }
    apply_version_fallback(&mut decoded.parsed, basename(inner_name));

    let mut warnings = Vec::new();
    if !jcat.pkcs7_signature_present {
        warnings.push(
            "firmware.jcat does not contain a PKCS#7 or GPG signature blob; chip hardware signature verification (0x00d0/0x00d1) remains mandatory."
                .to_owned(),
        );
    }

    let payload_len = u64::try_from(decoded.dfu_payload.len()).unwrap_or(u64::MAX);
    Ok(LoadedFirmwareBundle {
        meta: VerifiedFirmwareBundle {
            source_path: source_name.to_owned(),
            format: FirmwareBundleFormat::LvfsCab,
            sha256_hex: actual_sha256,
            magic_prefix: decoded.parsed.magic_prefix,
            target_entity_index: decoded.parsed.target_entity_index,
            major: decoded.parsed.major,
            minor: decoded.parsed.minor,
            build: decoded.parsed.build,
            security_level: decoded.parsed.security_level,
            payload_len,
            jcat_verified: true,
            pkcs7_signature_present: jcat.pkcs7_signature_present,
            release_notes: metainfo.release_notes,
            warnings,
        },
        dfu_header: decoded.dfu_header,
        dfu_payload: decoded.dfu_payload,
        rdfu_blocks: decoded.rdfu_blocks,
        rdfu_model_id: decoded.rdfu_model_id,
    })
}

fn verify_cab_payload_checksums(
    payload_name: &str,
    payload_bytes: &[u8],
    jcat: &ParsedJcat,
    metainfo: &ParsedMetainfo,
) -> Result<String, BundleVerifyError> {
    let actual_sha256 = sha256_hex(payload_bytes);

    let expected_jcat_sha = lookup_by_name(&jcat.sha256_by_id, payload_name).ok_or_else(|| {
        BundleVerifyError::InvalidJcat(format!(
            "missing SHA-256 digest in firmware.jcat for payload '{payload_name}'"
        ))
    })?;
    if actual_sha256 != expected_jcat_sha {
        return Err(BundleVerifyError::ChecksumMismatch {
            entry: payload_name.to_owned(),
            source_manifest: "firmware.jcat",
            expected: expected_jcat_sha.to_owned(),
            actual: actual_sha256,
        });
    }

    let expected_meta_sha = lookup_by_name(&metainfo.content_sha256_by_file, payload_name)
        .or(metainfo.fallback_content_sha256.as_deref())
        .ok_or_else(|| {
            BundleVerifyError::InvalidMetainfo(format!(
                "missing content SHA-256 checksum in metainfo.xml for payload '{payload_name}'"
            ))
        })?;
    if actual_sha256 != expected_meta_sha {
        return Err(BundleVerifyError::ChecksumMismatch {
            entry: payload_name.to_owned(),
            source_manifest: "metainfo.xml",
            expected: expected_meta_sha.to_owned(),
            actual: actual_sha256,
        });
    }

    Ok(actual_sha256)
}

fn verify_raw_dfu_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    enforce_not_class3_hint_or_extension(source_name)?;
    let (dfu_header, dfu_payload, mut parsed_hdr) = split_and_parse_dfu(bytes, None)?;
    let actual_sha256 = sha256_hex(bytes);
    apply_version_fallback(&mut parsed_hdr, basename(source_name));

    let payload_len = u64::try_from(dfu_payload.len()).unwrap_or(u64::MAX);
    Ok(LoadedFirmwareBundle {
        meta: VerifiedFirmwareBundle {
            source_path: source_name.to_owned(),
            format: FirmwareBundleFormat::SignedDfu,
            sha256_hex: actual_sha256,
            magic_prefix: parsed_hdr.magic_prefix,
            target_entity_index: parsed_hdr.target_entity_index,
            major: parsed_hdr.major,
            minor: parsed_hdr.minor,
            build: parsed_hdr.build,
            security_level: parsed_hdr.security_level,
            payload_len,
            jcat_verified: false,
            pkcs7_signature_present: false,
            release_notes: None,
            warnings: vec![
                "Local .dfu file is not wrapped in an LVFS JCat archive; chip hardware signature verification (0x00d0/0x00d1) remains mandatory."
                    .to_owned(),
            ],
        },
        dfu_header,
        dfu_payload,
        rdfu_blocks: Vec::new(),
        rdfu_model_id: None,
    })
}

fn verify_raw_rdfu_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    let hint = basename(source_name);
    let mut decoded = parse_rdfu_json_bytes(bytes, Some(hint))?;
    let actual_sha256 = sha256_hex(bytes);
    apply_version_fallback(&mut decoded.parsed, hint);

    let payload_len = u64::try_from(decoded.dfu_payload.len()).unwrap_or(u64::MAX);
    Ok(LoadedFirmwareBundle {
        meta: VerifiedFirmwareBundle {
            source_path: source_name.to_owned(),
            format: FirmwareBundleFormat::SignedDfu,
            sha256_hex: actual_sha256,
            magic_prefix: decoded.parsed.magic_prefix,
            target_entity_index: decoded.parsed.target_entity_index,
            major: decoded.parsed.major,
            minor: decoded.parsed.minor,
            build: decoded.parsed.build,
            security_level: decoded.parsed.security_level,
            payload_len,
            jcat_verified: false,
            pkcs7_signature_present: false,
            release_notes: None,
            warnings: vec![
                "Local RDFU JSON bundle is not wrapped in an LVFS JCat archive; chip hardware signature verification (0x00d1) remains mandatory."
                    .to_owned(),
            ],
        },
        dfu_header: decoded.dfu_header,
        dfu_payload: decoded.dfu_payload,
        rdfu_blocks: decoded.rdfu_blocks,
        rdfu_model_id: decoded.rdfu_model_id,
    })
}

fn looks_like_rdfu_json(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .copied()
        .find(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        == Some(b'{')
}

/// Parse Logitech's official `0x00d1` RDFU JSON firmware container:
/// ```json
/// {
///   "fileVersion": "1",
///   "contents": [{ "entity": "0", "magicStr": "0x...", "payload": "0", "name": "MPM22", "revision": "02", "build": "0009" }],
///   "payloads": { "0": { "blocks": [{ "data": "<hex>" }] } }
/// }
/// ```
fn parse_rdfu_json_bytes(
    bytes: &[u8],
    prefix_hint: Option<&str>,
) -> Result<DecodedFirmwarePayload, BundleVerifyError> {
    if bytes.len() > MAX_DFU_BUNDLE_BYTES {
        return Err(BundleVerifyError::InvalidPayloadSize {
            size: bytes.len(),
            reason: "RDFU JSON container exceeds 16 MiB maximum size",
        });
    }

    let root: Value = serde_json::from_slice(bytes)
        .map_err(|err| BundleVerifyError::InvalidDfuHeader(format!("invalid RDFU JSON: {err}")))?;
    validate_rdfu_file_version(&root)?;

    let entry = root
        .get("contents")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| {
            BundleVerifyError::InvalidDfuHeader(
                "RDFU JSON missing non-empty contents array".to_owned(),
            )
        })?;

    let entity_index = parse_json_u8(entry.get("entity")).ok_or_else(|| {
        BundleVerifyError::InvalidDfuHeader(
            "RDFU content entry missing valid entity index".to_owned(),
        )
    })?;
    let magic_raw = entry
        .get("magicStr")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            BundleVerifyError::InvalidDfuHeader("RDFU content entry missing magicStr".to_owned())
        })?;
    let magic = decode_rdfu_magic_10(magic_raw)?;
    let payload_key = json_string_or_number(entry.get("payload")).ok_or_else(|| {
        BundleVerifyError::InvalidDfuHeader("RDFU content entry missing payload key".to_owned())
    })?;

    let (rdfu_blocks, dfu_payload) = decode_rdfu_blocks(&root, &payload_key)?;
    let parsed = parse_rdfu_entry_metadata(entry, entity_index, &magic, prefix_hint)?;
    let rdfu_model_id = parse_rdfu_model_id(entry.get("modelId"));

    let mut dfu_header = [0u8; 16];
    dfu_header[0] = entity_index;
    dfu_header[1..11].copy_from_slice(&magic);

    Ok(DecodedFirmwarePayload {
        dfu_header,
        dfu_payload,
        rdfu_blocks,
        rdfu_model_id,
        parsed,
    })
}

fn validate_rdfu_file_version(root: &Value) -> Result<(), BundleVerifyError> {
    let file_version = json_string_or_number(root.get("fileVersion")).unwrap_or_default();
    if file_version.trim() != "1" {
        return Err(BundleVerifyError::InvalidDfuHeader(format!(
            "unsupported RDFU fileVersion '{file_version}' (expected '1')"
        )));
    }
    Ok(())
}

fn json_string_or_number(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_rdfu_entry_metadata(
    entry: &Value,
    entity_index: u8,
    magic: &[u8; 10],
    prefix_hint: Option<&str>,
) -> Result<ParsedDfuHeader, BundleVerifyError> {
    let name_str = entry.get("name").and_then(Value::as_str).unwrap_or("");
    let magic_prefix = extract_prefix_from_hint(name_str)
        .or_else(|| prefix_hint.and_then(extract_prefix_from_hint))
        .or_else(|| {
            std::str::from_utf8(&magic[..3])
                .ok()
                .and_then(extract_prefix_from_hint)
        })
        .ok_or_else(|| {
            BundleVerifyError::InvalidDfuHeader(
                "RDFU bundle does not declare an uppercase [A-Z0-9]{3} firmware prefix".to_owned(),
            )
        })?;

    if is_hard_blocked_class3_prefix(&magic_prefix) {
        return Err(BundleVerifyError::HardBlockedClass3 {
            prefix: magic_prefix,
        });
    }

    let (mut major, mut minor, mut build) = parse_version_triplet(name_str).unwrap_or((0, 0, 0));
    if major == 0
        && let Some(maj) = name_str
            .get(3..)
            .and_then(|s| s.trim().parse::<u8>().ok())
    {
        major = maj;
    }
    if let Some(rev) = parse_rdfu_version_u8(entry.get("revision")) {
        minor = rev;
    }
    if let Some(bld) = parse_rdfu_build_u16(entry.get("build")) {
        build = bld;
    }

    Ok(ParsedDfuHeader {
        target_entity_index: entity_index,
        encryption_mode: 0,
        magic_prefix,
        major,
        minor,
        build,
        security_level: 0,
    })
}

fn decode_rdfu_blocks(
    root: &Value,
    payload_key: &str,
) -> Result<(Vec<Vec<u8>>, Vec<u8>), BundleVerifyError> {
    let blocks_arr = root
        .get("payloads")
        .and_then(|p| p.get(payload_key))
        .and_then(|p| p.get("blocks"))
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| {
            BundleVerifyError::InvalidDfuHeader(format!(
                "RDFU payloads['{payload_key}'].blocks is missing or empty"
            ))
        })?;

    let mut rdfu_blocks = Vec::with_capacity(blocks_arr.len());
    let mut flat_payload = Vec::new();
    for (idx, block_obj) in blocks_arr.iter().enumerate() {
        let hex_data = block_obj
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                BundleVerifyError::InvalidDfuHeader(format!(
                    "RDFU block #{idx} is missing hex 'data' field"
                ))
            })?;
        let decoded = decode_hex_bytes(hex_data).ok_or_else(|| {
            BundleVerifyError::InvalidDfuHeader(format!(
                "RDFU block #{idx} contains invalid hexadecimal data"
            ))
        })?;
        if decoded.is_empty() {
            return Err(BundleVerifyError::InvalidDfuHeader(format!(
                "RDFU block #{idx} must not be empty"
            )));
        }
        if flat_payload.len().saturating_add(decoded.len()) > MAX_DFU_BUNDLE_BYTES {
            return Err(BundleVerifyError::InvalidPayloadSize {
                size: flat_payload.len().saturating_add(decoded.len()),
                reason: "RDFU decoded block payload exceeds 16 MiB maximum size",
            });
        }
        flat_payload.extend_from_slice(&decoded);
        rdfu_blocks.push(decoded);
    }
    Ok((rdfu_blocks, flat_payload))
}

fn parse_json_u8(val: Option<&Value>) -> Option<u8> {
    match val? {
        Value::Number(n) => n.as_u64().and_then(|v| u8::try_from(v).ok()),
        Value::String(s) => {
            let trimmed = s.trim();
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u8::from_str_radix(hex, 16).ok()
            } else {
                trimmed.parse::<u8>().ok()
            }
        }
        _ => None,
    }
}

fn parse_json_u16(val: Option<&Value>) -> Option<u16> {
    match val? {
        Value::Number(n) => n.as_u64().and_then(|v| u16::try_from(v).ok()),
        Value::String(s) => {
            let trimmed = s.trim();
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u16::from_str_radix(hex, 16).ok()
            } else {
                trimmed.parse::<u16>().ok()
            }
        }
        _ => None,
    }
}

/// Decode an RDFU JSON `"revision"` field using the same packed-BCD-with-hex
/// fallback as HID++ `0x0003` (`"02"` -> `2`, `"15"` -> `15`, `"0a"` -> `10`).
fn parse_rdfu_version_u8(val: Option<&Value>) -> Option<u8> {
    match val? {
        Value::Number(n) => n.as_u64().and_then(|v| u8::try_from(v).ok()),
        Value::String(s) => {
            let trimmed = s.trim();
            let raw_hex = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
                .unwrap_or(trimmed);
            if raw_hex.is_empty() || raw_hex.len() > 2 {
                return parse_json_u8(val);
            }
            let raw = u8::from_str_radix(raw_hex, 16).ok()?;
            let hi = (raw >> 4) & 0x0f;
            let lo = raw & 0x0f;
            if hi <= 9 && lo <= 9 {
                Some(hi * 10 + lo)
            } else {
                Some(raw.min(99))
            }
        }
        _ => None,
    }
}

/// Decode an RDFU JSON `"build"` field using the same packed-BCD-with-hex
/// fallback as HID++ `0x0003` (`"0015"` -> `15`, `"00a9"` -> `169`), matching
/// Logi Options+ `convertToBCDIfNeeded` and `fwupd` hex build parsing.
fn parse_rdfu_build_u16(val: Option<&Value>) -> Option<u16> {
    match val? {
        Value::Number(n) => n.as_u64().and_then(|v| u16::try_from(v).ok()),
        Value::String(s) => {
            let trimmed = s.trim();
            let raw_hex = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
                .unwrap_or(trimmed);
            if raw_hex.is_empty() || raw_hex.len() > 4 {
                return parse_json_u16(val);
            }
            let raw = u16::from_str_radix(raw_hex, 16).ok()?;
            let d3 = (raw >> 12) & 0x0f;
            let d2 = (raw >> 8) & 0x0f;
            let d1 = (raw >> 4) & 0x0f;
            let d0 = raw & 0x0f;
            if d3 <= 9 && d2 <= 9 && d1 <= 9 && d0 <= 9 {
                Some(d3 * 1000 + d2 * 100 + d1 * 10 + d0)
            } else {
                Some(raw.min(9999))
            }
        }
        _ => None,
    }
}

/// Normalize an optional RDFU JSON `"modelId"` field (e.g. `"0xB03400000000"`
/// or `"B03400000000"`) into a 12-character uppercase hex string, ignoring
/// absent or all-zero placeholders.
fn parse_rdfu_model_id(val: Option<&Value>) -> Option<String> {
    let raw = val?.as_str()?.trim();
    let hex = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    if !is_hex_of_len(hex, 12) {
        return None;
    }
    let upper = hex.to_ascii_uppercase();
    (upper != "000000000000").then_some(upper)
}

/// Reject Class 3 (`RQR*` / `U00*`) metadata hints and Unifying ICP `.shex` /
/// `.hex` payloads immediately before `.dfu` 16-byte alignment checks.
fn enforce_not_class3_hints<'a>(
    hints: impl IntoIterator<Item = Option<&'a str>>,
) -> Result<(), BundleVerifyError> {
    for hint in hints.into_iter().flatten() {
        enforce_not_class3_hint_or_extension(hint)?;
    }
    Ok(())
}

fn enforce_not_class3_hint_or_extension(hint: &str) -> Result<(), BundleVerifyError> {
    for token in hint.trim().split(['.', '/', '\\', '_', '-', ' ']) {
        if token.len() >= 3 && is_hard_blocked_class3_prefix(token) {
            return Err(BundleVerifyError::HardBlockedClass3 {
                prefix: token.to_ascii_uppercase(),
            });
        }
    }
    if Path::new(hint).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("shex") || ext.eq_ignore_ascii_case("hex")
    }) {
        return Err(BundleVerifyError::HardBlockedClass3 {
            prefix: "RQR".to_owned(),
        });
    }
    Ok(())
}

fn decode_rdfu_magic_10(raw: &str) -> Result<[u8; 10], BundleVerifyError> {
    let trimmed = raw.trim();
    let hex_str = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let bytes = decode_hex_bytes(hex_str).ok_or_else(|| {
        BundleVerifyError::InvalidDfuHeader("RDFU magicStr is not valid hex".to_owned())
    })?;
    if bytes.len() != 10 {
        return Err(BundleVerifyError::InvalidDfuHeader(format!(
            "RDFU magicStr must decode to exactly 10 bytes (got {})",
            bytes.len()
        )));
    }
    let mut magic = [0u8; 10];
    magic.copy_from_slice(&bytes);
    Ok(magic)
}

fn decode_hex_bytes(raw: &str) -> Option<Vec<u8>> {
    let cleaned: Vec<u8> = raw
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .collect();
    if !cleaned.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Extract the firmware payload entry (`.dfu`, `.rdfu`, `.json`, or `.bin`)
/// from a `.zip` archive wrapped inside an LVFS `.cab` bundle.
///
/// Supports ZIP Stored (`0`) and Deflate (`8`) compression methods using the
/// workspace's existing `flate2` crate with strict `MAX_DFU_BUNDLE_BYTES` caps.
fn extract_zip_firmware_entry(zip_bytes: &[u8]) -> Result<(String, Vec<u8>), BundleVerifyError> {
    // Scan End-of-Central-Directory (EOCD) signature `PK\x05\x06` from the end.
    let eocd_pos = find_zip_eocd(zip_bytes).ok_or_else(|| {
        BundleVerifyError::InvalidDfuHeader("invalid ZIP archive inside .cab: missing EOCD".to_owned())
    })?;
    if eocd_pos + 22 > zip_bytes.len() {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "truncated ZIP EOCD header".to_owned(),
        ));
    }
    let entry_count =
        usize::from(u16::from_le_bytes([zip_bytes[eocd_pos + 10], zip_bytes[eocd_pos + 11]]));
    let cd_offset = usize::try_from(u32::from_le_bytes([
        zip_bytes[eocd_pos + 16],
        zip_bytes[eocd_pos + 17],
        zip_bytes[eocd_pos + 18],
        zip_bytes[eocd_pos + 19],
    ]))
    .unwrap_or(usize::MAX);

    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > zip_bytes.len() || &zip_bytes[pos..pos + 4] != b"PK\x01\x02" {
            return Err(BundleVerifyError::InvalidDfuHeader(
                "corrupt ZIP central directory entry".to_owned(),
            ));
        }
        let method = u16::from_le_bytes([zip_bytes[pos + 10], zip_bytes[pos + 11]]);
        let comp_size = usize::try_from(u32::from_le_bytes([
            zip_bytes[pos + 20],
            zip_bytes[pos + 21],
            zip_bytes[pos + 22],
            zip_bytes[pos + 23],
        ]))
        .unwrap_or(usize::MAX);
        let uncomp_size = usize::try_from(u32::from_le_bytes([
            zip_bytes[pos + 24],
            zip_bytes[pos + 25],
            zip_bytes[pos + 26],
            zip_bytes[pos + 27],
        ]))
        .unwrap_or(usize::MAX);
        let name_len = usize::from(u16::from_le_bytes([zip_bytes[pos + 28], zip_bytes[pos + 29]]));
        let extra_len = usize::from(u16::from_le_bytes([zip_bytes[pos + 30], zip_bytes[pos + 31]]));
        let comment_len =
            usize::from(u16::from_le_bytes([zip_bytes[pos + 32], zip_bytes[pos + 33]]));
        let local_offset = usize::try_from(u32::from_le_bytes([
            zip_bytes[pos + 42],
            zip_bytes[pos + 43],
            zip_bytes[pos + 44],
            zip_bytes[pos + 45],
        ]))
        .unwrap_or(usize::MAX);

        let name_start = pos + 46;
        let name_end = name_start.saturating_add(name_len);
        if name_end > zip_bytes.len() {
            return Err(BundleVerifyError::InvalidDfuHeader(
                "ZIP entry filename out of bounds".to_owned(),
            ));
        }
        let entry_name = String::from_utf8_lossy(&zip_bytes[name_start..name_end]).into_owned();
        pos = name_end
            .saturating_add(extra_len)
            .saturating_add(comment_len);

        if !is_inner_firmware_extension(&entry_name) {
            continue;
        }
        if uncomp_size > MAX_DFU_BUNDLE_BYTES {
            return Err(BundleVerifyError::InvalidPayloadSize {
                size: uncomp_size,
                reason: "ZIP firmware entry exceeds 16 MiB safety limit",
            });
        }
        let extracted =
            inflate_zip_entry_payload(zip_bytes, local_offset, comp_size, method, &entry_name)?;
        return Ok((entry_name, extracted));
    }

    Err(BundleVerifyError::MissingArchiveEntry(
        "firmware payload (*.dfu, *.rdfu, *.json, or *.bin) inside .zip",
    ))
}

fn inflate_zip_entry_payload(
    zip_bytes: &[u8],
    local_offset: usize,
    comp_size: usize,
    method: u16,
    entry_name: &str,
) -> Result<Vec<u8>, BundleVerifyError> {
    if local_offset + 30 > zip_bytes.len()
        || &zip_bytes[local_offset..local_offset + 4] != ZIP_LOCAL_HEADER_MAGIC
    {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "corrupt ZIP local file header".to_owned(),
        ));
    }
    let lfh_name_len = usize::from(u16::from_le_bytes([
        zip_bytes[local_offset + 26],
        zip_bytes[local_offset + 27],
    ]));
    let lfh_extra_len = usize::from(u16::from_le_bytes([
        zip_bytes[local_offset + 28],
        zip_bytes[local_offset + 29],
    ]));
    let data_start = local_offset
        .saturating_add(30)
        .saturating_add(lfh_name_len)
        .saturating_add(lfh_extra_len);
    let data_end = data_start.saturating_add(comp_size);
    if data_end > zip_bytes.len() {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "ZIP entry payload extends past end of archive".to_owned(),
        ));
    }

    let comp_slice = &zip_bytes[data_start..data_end];
    match method {
        0 => Ok(comp_slice.to_vec()),
        8 => {
            let cap = u64::try_from(MAX_DFU_BUNDLE_BYTES).unwrap_or(u64::MAX);
            let mut out = Vec::new();
            DeflateDecoder::new(comp_slice)
                .take(cap.saturating_add(1))
                .read_to_end(&mut out)
                .map_err(|err| {
                    BundleVerifyError::InvalidDfuHeader(format!(
                        "failed to inflate ZIP firmware entry '{entry_name}': {err}"
                    ))
                })?;
            if out.len() > MAX_DFU_BUNDLE_BYTES {
                return Err(BundleVerifyError::InvalidPayloadSize {
                    size: out.len(),
                    reason: "inflated ZIP firmware entry exceeds 16 MiB safety limit",
                });
            }
            Ok(out)
        }
        other => Err(BundleVerifyError::InvalidDfuHeader(format!(
            "unsupported ZIP compression method {other} for '{entry_name}'"
        ))),
    }
}

fn find_zip_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let min_pos = bytes.len().saturating_sub(22 + 65_535);
    let mut idx = bytes.len() - 22;
    loop {
        if &bytes[idx..idx + 4] == b"PK\x05\x06" {
            return Some(idx);
        }
        if idx == min_pos {
            break;
        }
        idx -= 1;
    }
    None
}

fn extract_prefix_from_hint(hint: &str) -> Option<String> {
    let trimmed = hint.trim();
    // Handle AppStream component IDs like "com.logitech.MPM22.firmware".
    for token in trimmed.split(['.', '/', '\\', '_', '-', ' ']) {
        if token.len() >= 3 {
            let candidate = &token[..3];
            if candidate
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && candidate.bytes().any(|b| b.is_ascii_uppercase())
            {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

fn apply_version_fallback(parsed_hdr: &mut ParsedDfuHeader, version_hint: &str) {
    let trimmed = version_hint.trim();
    let stripped = trimmed
        .get(..3)
        .filter(|prefix| prefix.eq_ignore_ascii_case(&parsed_hdr.magic_prefix))
        .and_then(|_| trimmed.get(3..))
        .unwrap_or(trimmed);
    if let Some((maj, min, bld)) = parse_version_triplet(stripped) {
        if parsed_hdr.major == 0 && parsed_hdr.minor == 0 && parsed_hdr.build == 0 {
            parsed_hdr.major = maj;
            parsed_hdr.minor = min;
            parsed_hdr.build = bld;
        } else if parsed_hdr.build == 0 && parsed_hdr.major == maj && parsed_hdr.minor == min {
            parsed_hdr.build = bld;
        }
    }
}

fn split_and_parse_dfu(
    bytes: &[u8],
    prefix_hint: Option<&str>,
) -> Result<([u8; 16], Vec<u8>, ParsedDfuHeader), BundleVerifyError> {
    if bytes.len() < MIN_DFU_BUNDLE_BYTES {
        return Err(BundleVerifyError::InvalidPayloadSize {
            size: bytes.len(),
            reason: "must be at least 32 bytes (16-byte header + 16-byte packet)",
        });
    }
    if bytes.len() > MAX_DFU_BUNDLE_BYTES {
        return Err(BundleVerifyError::InvalidPayloadSize {
            size: bytes.len(),
            reason: "exceeds 16 MiB maximum firmware image size",
        });
    }
    if !bytes.len().is_multiple_of(DFU_PACKET_ALIGNMENT) {
        return Err(BundleVerifyError::InvalidPayloadSize {
            size: bytes.len(),
            reason: "must be a multiple of 16 bytes for HID++ 0x00d0 packet alignment",
        });
    }

    let mut header = [0u8; 16];
    header.copy_from_slice(&bytes[..16]);
    let parsed = parse_dfu_header_with_hint(&header, prefix_hint)?;
    Ok((header, bytes[16..].to_vec(), parsed))
}

fn parse_jcat_bytes(raw: &[u8]) -> Result<ParsedJcat, BundleVerifyError> {
    let json_bytes = if raw.starts_with(&[0x1F, 0x8B]) {
        let mut out = Vec::new();
        GzDecoder::new(raw)
            .take(MAX_JCAT_BYTES.saturating_add(1))
            .read_to_end(&mut out)
            .map_err(|err| BundleVerifyError::InvalidJcat(err.to_string()))?;
        if u64::try_from(out.len()).unwrap_or(u64::MAX) > MAX_JCAT_BYTES {
            return Err(BundleVerifyError::InvalidJcat(
                "decompressed firmware.jcat exceeds 1 MiB safety cap".to_owned(),
            ));
        }
        out
    } else {
        raw.to_vec()
    };

    let root: Value = serde_json::from_slice(&json_bytes)
        .map_err(|err| BundleVerifyError::InvalidJcat(err.to_string()))?;
    let items = root
        .get("Items")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleVerifyError::InvalidJcat("missing Items array".to_owned()))?;

    let mut sha256_by_id = BTreeMap::new();
    let mut pkcs7_signature_present = false;

    for item in items {
        let mut ids: Vec<String> = Vec::new();
        if let Some(id) = item.get("Id").and_then(Value::as_str) {
            ids.push(id.to_ascii_lowercase());
        }
        if let Some(aliases) = item.get("AliasIds").and_then(Value::as_array) {
            for alias in aliases.iter().filter_map(Value::as_str) {
                ids.push(alias.to_ascii_lowercase());
            }
        }

        let Some(blobs) = item.get("Blobs").and_then(Value::as_array) else {
            continue;
        };
        for blob in blobs {
            let kind = blob.get("Kind").and_then(Value::as_u64).unwrap_or(0);
            let data = blob
                .get("Data")
                .and_then(Value::as_str)
                .map_or("", str::trim);
            if kind == 1 && is_hex_of_len(data, 64) {
                let digest = data.to_ascii_lowercase();
                for id in &ids {
                    sha256_by_id.insert(id.clone(), digest.clone());
                }
            } else if (kind == 2 || kind == 3 || (kind == 4 && !is_hex_of_len(data, 40)))
                && !data.is_empty()
            {
                pkcs7_signature_present = true;
            }
        }
    }

    Ok(ParsedJcat {
        sha256_by_id,
        pkcs7_signature_present,
    })
}

fn parse_metainfo_xml(xml: &str) -> ParsedMetainfo {
    let component_id = find_elements(xml, "id")
        .into_iter()
        .next()
        .map(|(_, body)| decode_xml_entities(body.trim()))
        .filter(|id| !id.is_empty());
    let mut release_version = None;
    let mut release_notes = None;
    let mut content_sha256_by_file = BTreeMap::new();
    let mut fallback_content_sha256 = None;

    for (attrs, body) in find_elements(xml, "release") {
        if release_version.is_none() {
            release_version = extract_attr(attrs, "version").filter(|val| !val.is_empty());
        }
        if release_notes.is_none()
            && let Some((_, desc_body)) = find_elements(body, "description").into_iter().next()
        {
            let cleaned = strip_xml_tags(desc_body);
            if !cleaned.is_empty() {
                release_notes = Some(cleaned);
            }
        }
        for (ck_attrs, ck_body) in find_elements(body, "checksum") {
            let target = extract_attr(ck_attrs, "target").unwrap_or_default();
            if target.eq_ignore_ascii_case("container") {
                continue;
            }
            let ck_type = extract_attr(ck_attrs, "type").unwrap_or_default();
            let digest = ck_body.trim().to_ascii_lowercase();
            let is_sha256 = (ck_type.is_empty() || ck_type.eq_ignore_ascii_case("sha256"))
                && is_hex_of_len(&digest, 64);
            if !is_sha256 {
                continue;
            }
            if let Some(filename) = extract_attr(ck_attrs, "filename").filter(|f| !f.is_empty()) {
                content_sha256_by_file.insert(filename.to_ascii_lowercase(), digest.clone());
            }
            if fallback_content_sha256.is_none() {
                fallback_content_sha256 = Some(digest);
            }
        }
    }

    ParsedMetainfo {
        component_id,
        release_version,
        release_notes,
        content_sha256_by_file,
        fallback_content_sha256,
    }
}

fn locate_cab_payload<'a>(
    entries: &'a BTreeMap<String, Vec<u8>>,
    metainfo: &ParsedMetainfo,
    jcat: &ParsedJcat,
) -> Result<(&'a str, &'a [u8]), BundleVerifyError> {
    // 1. Prefer an entry explicitly named by metainfo.xml content checksums.
    for target_name in metainfo.content_sha256_by_file.keys() {
        if let Some((name, data)) = entries.iter().find(|(entry_name, _)| {
            entry_name.eq_ignore_ascii_case(target_name)
                || basename(entry_name).eq_ignore_ascii_case(basename(target_name))
        }) {
            return Ok((name.as_str(), data.as_slice()));
        }
    }

    // 2. Otherwise look for a firmware payload entry referenced in firmware.jcat.
    if let Some((name, data)) = entries.iter().find(|(entry_name, _)| {
        is_payload_extension(entry_name) && lookup_by_name(&jcat.sha256_by_id, entry_name).is_some()
    }) {
        return Ok((name.as_str(), data.as_slice()));
    }

    // 3. Fallback to any firmware payload entry in the archive.
    if let Some((name, data)) = entries
        .iter()
        .find(|(entry_name, _)| is_payload_extension(entry_name))
    {
        return Ok((name.as_str(), data.as_slice()));
    }

    Err(BundleVerifyError::MissingArchiveEntry(
        "firmware payload (*.dfu, *.rdfu, *.json, *.zip, or *.bin)",
    ))
}

/// Parse an LVFS `firmware.xml` AppStream catalog and return matching
/// Logitech firmware candidates whose `<provides><firmware type="flashed">`
/// GUID matches one of `match_guids`.
#[must_use]
pub fn parse_lvfs_catalog_xml(
    xml: &str,
    match_guids: &[String],
    device_name_hint: &str,
) -> Vec<LvfsUpdateCandidate> {
    let normalized_guids: Vec<String> = match_guids
        .iter()
        .map(|guid| normalize_guid(guid))
        .filter(|guid| !guid.is_empty())
        .collect();
    if normalized_guids.is_empty() {
        return Vec::new();
    }

    let mut candidates = Vec::new();
    for (_, comp_body) in find_elements(xml, "component") {
        let Some((_, id_body)) = find_elements(comp_body, "id").into_iter().next() else {
            continue;
        };
        let component_id = decode_xml_entities(id_body.trim());
        if !is_logitech_component(&component_id, comp_body) {
            continue;
        }

        let Some(matched_guid) = find_matching_flashed_guid(comp_body, &normalized_guids) else {
            continue;
        };

        let comp_name = find_elements(comp_body, "name")
            .into_iter()
            .next()
            .map(|(_, body)| decode_xml_entities(body.trim()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| device_name_hint.trim().to_owned());
        let summary = find_elements(comp_body, "summary")
            .into_iter()
            .next()
            .map_or_else(String::new, |(_, body)| decode_xml_entities(body.trim()));

        for (rel_attrs, rel_body) in find_elements(comp_body, "release") {
            let Some(version) = extract_attr(rel_attrs, "version").filter(|v| !v.is_empty()) else {
                continue;
            };
            let Some(download_url) = extract_release_download_url(rel_body) else {
                continue;
            };
            let Some(sha256_hex) = extract_release_container_sha256(rel_body) else {
                continue;
            };
            let size_bytes = extract_release_download_size(rel_body);
            let release_notes = find_elements(rel_body, "description")
                .into_iter()
                .next()
                .map_or_else(String::new, |(_, desc)| strip_xml_tags(desc));

            candidates.push(LvfsUpdateCandidate {
                component_id: component_id.clone(),
                name: comp_name.clone(),
                version,
                summary: summary.clone(),
                download_url,
                sha256_hex,
                release_notes,
                size_bytes,
                matched_guid: matched_guid.clone(),
            });
        }
    }

    candidates
}

fn is_logitech_component(component_id: &str, comp_body: &str) -> bool {
    let lower_id = component_id.to_ascii_lowercase();
    if lower_id.starts_with("com.logitech.") || lower_id.starts_with("org.logitech.") {
        return true;
    }
    for (dev_attrs, dev_body) in find_elements(comp_body, "developer") {
        if extract_attr(dev_attrs, "id")
            .is_some_and(|id| id.to_ascii_lowercase().contains("logitech"))
            || dev_body.to_ascii_lowercase().contains("logitech")
        {
            return true;
        }
    }
    if find_elements(comp_body, "developer_name")
        .into_iter()
        .any(|(_, body)| body.trim().eq_ignore_ascii_case("logitech"))
    {
        return true;
    }
    for (val_attrs, val_body) in find_elements(comp_body, "value") {
        if extract_attr(val_attrs, "key")
            .is_some_and(|key| key.eq_ignore_ascii_case("LVFS::UpdateProtocol"))
            && val_body.trim().to_ascii_lowercase().starts_with("com.logitech.")
        {
            return true;
        }
    }
    false
}

fn find_matching_flashed_guid(comp_body: &str, wanted: &[String]) -> Option<String> {
    for (_, provides_body) in find_elements(comp_body, "provides") {
        for (fw_attrs, fw_body) in find_elements(provides_body, "firmware") {
            let fw_type = extract_attr(fw_attrs, "type").unwrap_or_default();
            if !fw_type.eq_ignore_ascii_case("flashed") {
                continue;
            }
            let guid = normalize_guid(fw_body);
            if wanted.iter().any(|target| target == &guid) {
                return Some(guid);
            }
        }
    }
    None
}

fn extract_release_download_url(rel_body: &str) -> Option<String> {
    for (_, loc_body) in find_elements(rel_body, "location") {
        let raw = decode_xml_entities(loc_body.trim());
        if raw.is_empty() {
            continue;
        }
        if raw.starts_with("https://") {
            return Some(raw);
        }
        // Real LVFS firmware.xml.zst / firmware.xml.xz catalogs store relative
        // archive filenames such as `66f5f908...-Logitech-...cab` under
        // `https://cdn.fwupd.org/downloads/`.
        if !raw.contains("://")
            && !raw.contains("..")
            && !raw.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            let clean = raw.trim_start_matches('/');
            if !clean.is_empty() {
                return Some(format!("{LVFS_DOWNLOADS_BASE_URL}{clean}"));
            }
        }
    }
    None
}

fn extract_release_container_sha256(rel_body: &str) -> Option<String> {
    let mut fallback: Option<String> = None;
    for (attrs, body) in find_elements(rel_body, "checksum") {
        let ck_type = extract_attr(attrs, "type").unwrap_or_default();
        let digest = body.trim().to_ascii_lowercase();
        if (!ck_type.is_empty() && !ck_type.eq_ignore_ascii_case("sha256"))
            || !is_hex_of_len(&digest, 64)
        {
            continue;
        }
        let target = extract_attr(attrs, "target").unwrap_or_default();
        if target.eq_ignore_ascii_case("container") {
            return Some(digest);
        }
        if fallback.is_none() {
            fallback = Some(digest);
        }
    }
    fallback
}

fn extract_release_download_size(rel_body: &str) -> u64 {
    let mut fallback = 0u64;
    for (attrs, body) in find_elements(rel_body, "size") {
        let Ok(parsed) = body.trim().parse::<u64>() else {
            continue;
        };
        let kind = extract_attr(attrs, "type").unwrap_or_default();
        if kind.eq_ignore_ascii_case("download") {
            return parsed;
        }
        if fallback == 0 {
            fallback = parsed;
        }
    }
    fallback
}

fn normalize_guid(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim()
        .to_ascii_lowercase()
}

fn lookup_by_name<'a>(map: &'a BTreeMap<String, String>, filename: &str) -> Option<&'a str> {
    let lower = filename.to_ascii_lowercase();
    if let Some(found) = map.get(&lower) {
        return Some(found.as_str());
    }
    let base = basename(&lower);
    map.get(base).map(String::as_str)
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn is_payload_extension(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("dfu")
            || ext.eq_ignore_ascii_case("rdfu")
            || ext.eq_ignore_ascii_case("json")
            || ext.eq_ignore_ascii_case("zip")
            || ext.eq_ignore_ascii_case("bin")
    })
}

fn is_inner_firmware_extension(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("dfu")
            || ext.eq_ignore_ascii_case("rdfu")
            || ext.eq_ignore_ascii_case("json")
            || ext.eq_ignore_ascii_case("bin")
    })
}

fn is_hex_of_len(text: &str, expected_len: usize) -> bool {
    text.len() == expected_len && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Compute lowercase hexadecimal SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Parse `(major, minor, build)` from common Logitech version encodings such as
/// `"22.01.0006"`, `"MPM22.01_B0006"`, `"22.01"`, `"2201"`, or `"2201006"`.
fn parse_version_triplet(raw: &str) -> Option<(u8, u8, u16)> {
    // Find the first ASCII digit so leading prefixes like "MPM" or "RBM" are skipped.
    let start = raw.bytes().position(|byte| byte.is_ascii_digit())?;
    let tail = &raw[start..];

    // Check compact numeric form without separators first (e.g. "2201" or "2201006").
    let leading_digits_len = tail
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    let after_leading = tail.get(leading_digits_len..).unwrap_or("");
    if (leading_digits_len == 4 || leading_digits_len == 7 || leading_digits_len == 8)
        && (after_leading.is_empty() || !after_leading.starts_with('.'))
    {
        let digits = &tail[..leading_digits_len];
        let major = digits.get(0..2)?.parse::<u8>().ok()?;
        let minor = digits.get(2..4)?.parse::<u8>().ok()?;
        let build = if leading_digits_len > 4 {
            digits.get(4..)?.parse::<u16>().ok()?
        } else {
            0
        };
        return Some((major, minor, build));
    }

    // Separated numeric tokens: "22.01.0006", "22.01_B0006", "22.01".
    let mut nums = Vec::with_capacity(3);
    let mut idx = 0usize;
    let bytes = tail.as_bytes();
    while idx < bytes.len() && nums.len() < 3 {
        while idx < bytes.len() && !bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        let num_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx > num_start {
            nums.push(&tail[num_start..idx]);
        }
    }

    if nums.len() < 2 {
        return None;
    }
    let major = nums[0].parse::<u8>().ok()?;
    let minor = nums[1].parse::<u8>().ok()?;
    let build = if let Some(raw_build) = nums.get(2) {
        raw_build.parse::<u16>().ok()?
    } else {
        0
    };
    Some((major, minor, build))
}

/// Lightweight, panic-free XML element scanner returning `(raw_attrs, inner_xml)`
/// for every `<tag ...>...</tag>` pair in `xml`.
fn find_elements<'a>(xml: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    let mut results = Vec::new();
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut search_from = 0usize;

    while let Some(rel_start) = xml[search_from..].find(&open_prefix) {
        let start = search_from + rel_start;
        let after_name = start + open_prefix.len();
        let Some(next_byte) = xml.as_bytes().get(after_name).copied() else {
            break;
        };
        if !matches!(next_byte, b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n') {
            search_from = after_name;
            continue;
        }

        let Some(gt_rel) = xml[after_name..].find('>') else {
            break;
        };
        let gt_pos = after_name + gt_rel;
        let raw_attrs = &xml[after_name..gt_pos];

        // Self-closing tag `<tag .../>` has no body.
        if raw_attrs.trim_end().ends_with('/') {
            search_from = gt_pos + 1;
            continue;
        }

        let body_start = gt_pos + 1;
        let Some(close_rel) = xml[body_start..].find(&close_tag) else {
            break;
        };
        let body_end = body_start + close_rel;
        results.push((raw_attrs, &xml[body_start..body_end]));
        search_from = body_end + close_tag.len();
    }

    results
}

fn extract_attr(raw_attrs: &str, name: &str) -> Option<String> {
    let mut rest = raw_attrs;
    while !rest.is_empty() {
        rest = rest.trim_start();
        let eq_pos = rest.find('=')?;
        let key = rest[..eq_pos].trim();
        let after_eq = rest[eq_pos + 1..].trim_start();
        let quote = after_eq.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let quote_char = char::from(quote);
        let value_start = &after_eq[1..];
        let end_quote = value_start.find(quote_char)?;
        let value = &value_start[..end_quote];
        if key.eq_ignore_ascii_case(name) {
            return Some(decode_xml_entities(value));
        }
        rest = &value_start[end_quote + 1..];
    }
    None
}

fn strip_xml_tags(raw: &str) -> String {
    let mut plain = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => {
                in_tag = true;
                if !plain.ends_with([' ', '\n']) && !plain.is_empty() {
                    plain.push(' ');
                }
            }
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }
    let decoded = decode_xml_entities(&plain);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_xml_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder};

    use super::*;
    use crate::firmware::cab::build_test_cab;
    use crate::firmware::{
        DfuProtocolClass, FirmwareCompatibilityError, FirmwareEntityKind, FirmwareEntityRecord,
        FirmwareInventoryReport, FirmwareSecurityAdvisory, FirmwareTransportKind,
        check_bundle_compatibility,
    };

    /// Build a synthetic `0x00d0` `.dfu` image using Logitech's verified
    /// 16-byte `dfuStart` layout (`byte[0]=fwEntity`, `bytes[1..11]=magicStr`,
    /// `byte[11]=encrypt`, `byte[12]=flag`, `byte[13]=securLvl`).
    fn make_dfu_image(
        entity_index: u8,
        prefix: [u8; 3],
        ver_tail: &[u8],
        security_level: u8,
        build: u16,
        extra_packets: usize,
    ) -> Vec<u8> {
        let mut header = [0u8; 16];
        header[0] = entity_index;
        header[1..4].copy_from_slice(&prefix);
        let copy_len = ver_tail.len().min(7);
        header[4..4 + copy_len].copy_from_slice(&ver_tail[..copy_len]);
        header[11] = 0x01; // AES encryption mode
        header[12] = 0x00; // flags
        header[13] = security_level;
        header[14..16].copy_from_slice(&build.to_be_bytes());

        let mut image = Vec::with_capacity(16 + extra_packets * 16);
        image.extend_from_slice(&header);
        for pkt in 0..extra_packets {
            let fill = u8::try_from((pkt + 1) % 255).unwrap_or(1);
            image.extend_from_slice(&[fill; 16]);
        }
        image
    }

    fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        let _ = encoder.write_all(raw);
        encoder.finish().unwrap_or_default()
    }

    fn build_single_entry_zip(entry_name: &str, payload: &[u8], deflate: bool) -> Vec<u8> {
        let (method, compressed) = if deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            let _ = enc.write_all(payload);
            (8u16, enc.finish().unwrap_or_default())
        } else {
            (0u16, payload.to_vec())
        };
        let crc = crc32fast::hash(payload);
        let name_bytes = entry_name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
        let comp_len = u32::try_from(compressed.len()).unwrap_or(0);
        let uncomp_len = u32::try_from(payload.len()).unwrap_or(0);

        let mut out = Vec::new();
        // Local file header
        out.extend_from_slice(ZIP_LOCAL_HEADER_MAGIC);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        let cd_offset = u32::try_from(out.len()).unwrap_or(0);
        // Central directory header
        out.extend_from_slice(b"PK\x01\x02");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name_bytes);

        let cd_size = u32::try_from(out.len()).unwrap_or(0) - cd_offset;
        // EOCD
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn build_synthetic_lvfs_cab(
        dfu_filename: &str,
        dfu_bytes: &[u8],
        jcat_sha256_override: Option<&str>,
        meta_sha256_override: Option<&str>,
    ) -> Vec<u8> {
        let actual_sha = sha256_hex(dfu_bytes);
        let jcat_sha = jcat_sha256_override.unwrap_or(&actual_sha);
        let meta_sha = meta_sha256_override.unwrap_or(&actual_sha);

        let metainfo = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<component type="firmware">
  <id>com.logitech.MPM22.firmware</id>
  <name>MX Master 3S</name>
  <releases>
    <release version="MPM22.02_B0009">
      <checksum filename="{dfu_filename}" target="content" type="sha256">{meta_sha}</checksum>
      <description><p>Improves Bolt wireless stability &amp; battery reporting.</p></description>
    </release>
  </releases>
</component>"#
        );
        let jcat_json = format!(
            r#"{{
  "JcatVersionMajor": 0,
  "JcatVersionMinor": 1,
  "Items": [
    {{
      "Id": "{dfu_filename}",
      "Blobs": [
        {{ "Kind": 1, "Flags": 1, "Data": "{jcat_sha}" }},
        {{ "Kind": 4, "Flags": 1, "Data": "-----BEGIN PKCS7-----\nMII...\n-----END PKCS7-----" }}
      ]
    }}
  ]
}}"#
        );
        let jcat_gz = gzip_bytes(jcat_json.as_bytes());
        build_test_cab(
            &[
                ("firmware.jcat", &jcat_gz),
                ("firmware.metainfo.xml", metainfo.as_bytes()),
                (dfu_filename, dfu_bytes),
            ],
            true,
        )
    }

    #[test]
    fn verifies_valid_lvfs_cab_and_extracts_header_and_metadata() {
        let dfu = make_dfu_image(0, *b"MPM", b"22.02", 2, 9, 8);
        let cab = build_synthetic_lvfs_cab("MPM22.02_B0009.dfu", &dfu, None, None);

        let Ok(loaded) = parse_and_verify_bundle_bytes("mx-master-3s.cab", &cab) else {
            panic!("expected valid LVFS .cab verification");
        };
        assert_eq!(loaded.meta.format, FirmwareBundleFormat::LvfsCab);
        assert_eq!(loaded.meta.magic_prefix, "MPM");
        assert_eq!(loaded.meta.target_entity_index, 0);
        assert_eq!(loaded.meta.major, 22);
        assert_eq!(loaded.meta.minor, 2);
        assert_eq!(loaded.meta.build, 9);
        assert_eq!(loaded.meta.security_level, 2);
        assert_eq!(loaded.meta.version_string(), "22.02.0009");
        assert!(loaded.meta.jcat_verified);
        assert!(loaded.meta.pkcs7_signature_present);
        assert_eq!(
            loaded.meta.release_notes.as_deref(),
            Some("Improves Bolt wireless stability & battery reporting.")
        );
        assert_eq!(loaded.dfu_header, dfu[..16]);
        assert_eq!(loaded.dfu_payload, dfu[16..]);
        assert!(loaded.rdfu_blocks.is_empty());
        assert_eq!(loaded.meta.payload_len, 8 * 16);
    }

    #[test]
    fn verifies_zip_wrapped_dfu_inside_lvfs_cab() {
        let dfu = make_dfu_image(0, *b"MPM", b"22.02", 2, 9, 4);
        let zip_bytes = build_single_entry_zip("MPM22.02_B0009.dfu", &dfu, true);
        let cab = build_synthetic_lvfs_cab("firmware.zip", &zip_bytes, None, None);

        let Ok(loaded) = parse_and_verify_bundle_bytes("bolt-zip-wrapped.cab", &cab) else {
            panic!("expected valid ZIP-wrapped LVFS .cab verification");
        };
        assert_eq!(loaded.meta.magic_prefix, "MPM");
        assert_eq!(loaded.dfu_header, dfu[..16]);
        assert_eq!(loaded.dfu_payload, dfu[16..]);
        assert!(loaded.meta.jcat_verified);
    }

    #[test]
    fn parses_rdfu_json_bundle_with_ten_byte_magic_and_blocks() {
        let block0 = "00112233445566778899aabbccddeeff0102030405060708090a0b0c0d0e0f10";
        let block1 = "ffeeddccbbaa99887766554433221100";
        let rdfu_json = format!(
            r#"{{
  "fileVersion": "1",
  "contents": [
    {{
      "entity": "0",
      "modelId": "0xb03400000000",
      "magicStr": "0x0102030405060708090a",
      "payload": "0",
      "name": "MPM30",
      "revision": "02",
      "build": "00a9"
    }}
  ],
  "payloads": {{
    "0": {{
      "blocks": [
        {{ "data": "{block0}" }},
        {{ "data": "{block1}" }}
      ]
    }}
  }}
}}"#
        );

        let Ok(loaded) = parse_and_verify_bundle_bytes("MPM30.02_B0015.rdfu", rdfu_json.as_bytes())
        else {
            panic!("expected valid RDFU JSON bundle");
        };
        assert_eq!(loaded.meta.magic_prefix, "MPM");
        assert_eq!(loaded.meta.target_entity_index, 0);
        assert_eq!(loaded.meta.major, 30);
        assert_eq!(loaded.meta.minor, 2);
        assert_eq!(loaded.meta.build, 169);
        assert_eq!(loaded.rdfu_model_id.as_deref(), Some("B03400000000"));
        assert_eq!(loaded.dfu_header[0], 0);
        assert_eq!(
            loaded.dfu_header[1..11],
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
        );
        assert_eq!(loaded.rdfu_blocks.len(), 2);
        assert_eq!(loaded.rdfu_blocks[0].len(), 32);
        assert_eq!(loaded.rdfu_blocks[1].len(), 16);
        assert_eq!(loaded.meta.payload_len, 48);
    }

    #[test]
    fn tampered_payload_fails_jcat_and_metainfo_sha256_checks() {
        let dfu = make_dfu_image(0, *b"MPM", b"22.02", 1, 9, 4);
        let bad_sha = "f".repeat(64);

        let cab_bad_jcat =
            build_synthetic_lvfs_cab("MPM22.02_B0009.dfu", &dfu, Some(&bad_sha), None);
        assert!(matches!(
            parse_and_verify_bundle_bytes("tampered-jcat.cab", &cab_bad_jcat),
            Err(BundleVerifyError::ChecksumMismatch {
                source_manifest: "firmware.jcat",
                ..
            })
        ));

        let cab_bad_meta =
            build_synthetic_lvfs_cab("MPM22.02_B0009.dfu", &dfu, None, Some(&bad_sha));
        assert!(matches!(
            parse_and_verify_bundle_bytes("tampered-meta.cab", &cab_bad_meta),
            Err(BundleVerifyError::ChecksumMismatch {
                source_manifest: "metainfo.xml",
                ..
            })
        ));
    }

    #[test]
    fn validates_local_dfu_alignment_prefix_and_class3_block() {
        // Valid standalone .dfu carries mandatory hardware verification warning.
        let valid_dfu = make_dfu_image(0, *b"MPM", b"22.03", 1, 12, 4);
        let Ok(loaded) = parse_and_verify_bundle_bytes("MPM22.03_B0012.dfu", &valid_dfu) else {
            panic!("expected valid local .dfu");
        };
        assert_eq!(loaded.meta.format, FirmwareBundleFormat::SignedDfu);
        assert!(!loaded.meta.jcat_verified);
        assert!(!loaded.meta.warnings.is_empty());

        // Misaligned payload (not a multiple of 16 bytes) rejected.
        let mut misaligned = valid_dfu.clone();
        misaligned.push(0xFF);
        assert!(matches!(
            parse_and_verify_bundle_bytes("bad-align.dfu", &misaligned),
            Err(BundleVerifyError::InvalidPayloadSize { .. })
        ));

        // Too small (< 32 bytes) rejected.
        assert!(matches!(
            parse_and_verify_bundle_bytes("tiny.dfu", &valid_dfu[..16]),
            Err(BundleVerifyError::InvalidPayloadSize { .. })
        ));

        // Non-ASCII / lowercase prefix rejected.
        let bad_prefix = make_dfu_image(0, *b"mpm", b"22.03", 1, 12, 2);
        assert!(matches!(
            parse_and_verify_bundle_bytes("bad-prefix.dfu", &bad_prefix),
            Err(BundleVerifyError::InvalidDfuHeader(_))
        ));

        // Class 3 RQR / U00 prefix permanently rejected.
        let rqr_dfu = make_dfu_image(0, *b"RQR", b"12.08", 0, 30, 2);
        assert!(matches!(
            parse_and_verify_bundle_bytes("RQR12.08.dfu", &rqr_dfu),
            Err(BundleVerifyError::HardBlockedClass3 { .. })
        ));

        let u00_dfu = make_dfu_image(0, *b"U00", b"07.01", 0, 1, 2);
        assert!(matches!(
            parse_and_verify_bundle_bytes("U0007.dfu", &u00_dfu),
            Err(BundleVerifyError::HardBlockedClass3 { .. })
        ));

        // LVFS Unifying .cab containing non-16B-aligned RQR12.11_B0032.shex must
        // fail immediately with HardBlockedClass3 rather than InvalidPayloadSize.
        let shex_payload = b"S315000068009876543210\r\n";
        let unifying_cab =
            build_synthetic_lvfs_cab("RQR12.11_B0032.shex", shex_payload, None, None);
        assert!(matches!(
            parse_and_verify_bundle_bytes("unifying-rqr12.cab", &unifying_cab),
            Err(BundleVerifyError::HardBlockedClass3 { ref prefix }) if prefix == "RQR12"
        ));

        // Corrupt or HTML error file saved as .cab must fail with explicit MSCF header error.
        assert!(matches!(
            parse_and_verify_bundle_bytes("corrupt-download.cab", b"<html>404 Not Found</html>______"),
            Err(BundleVerifyError::InvalidDfuHeader(ref msg)) if msg.contains("MSCF")
        ));

        // Arbitrary 32-byte ASCII text file renamed to .dfu must be rejected by header bounds.
        assert!(matches!(
            parse_and_verify_bundle_bytes("renamed-notes.dfu", b"README_THIS_IS_NOT_FIRMWARE_DATA"),
            Err(BundleVerifyError::InvalidDfuHeader(_))
        ));
    }

    #[test]
    fn end_to_end_compatibility_checks_mpk_on_mpm_downgrade_and_rqr12_bastille() {
        let mpm_report = FirmwareInventoryReport {
            device_key: "mx-3s".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities: vec![FirmwareEntityRecord {
                entity_index: 0,
                kind: FirmwareEntityKind::MainApplication,
                prefix: "MPM".to_owned(),
                major: 22,
                minor: 1,
                build: 6,
                active: true,
                transport_pid: Some(0xB034),
            }],
            protocol_class: DfuProtocolClass::SignedBootloaderD0,
            in_bootloader_recovery: false,
            battery_percent: Some(90),
            charging: false,
            advisories: Vec::new(),
            lvfs_guid_hint: None,
        };

        let mpk_dfu = make_dfu_image(0, *b"MPK", b"22.02", 1, 1, 2);
        let Ok(mpk_bundle) = parse_and_verify_bundle_bytes("MPK22.02.dfu", &mpk_dfu) else {
            panic!("expected valid MPK dfu");
        };
        assert!(matches!(
            check_bundle_compatibility(&mpk_bundle.meta, &mpm_report),
            Err(FirmwareCompatibilityError::PrefixMismatch { .. })
        ));

        let older_mpm_dfu = make_dfu_image(0, *b"MPM", b"22.01", 1, 5, 2);
        let Ok(older_bundle) = parse_and_verify_bundle_bytes("MPM22.01_B0005.dfu", &older_mpm_dfu)
        else {
            panic!("expected valid older MPM dfu");
        };
        assert!(matches!(
            check_bundle_compatibility(&older_bundle.meta, &mpm_report),
            Err(FirmwareCompatibilityError::DowngradeBlocked { .. })
        ));

        // RQR12.07 triggers Bastille advisory and Class 3 hard-block.
        let rqr_entities = vec![FirmwareEntityRecord {
            entity_index: 0,
            kind: FirmwareEntityKind::MainApplication,
            prefix: "RQR12".to_owned(),
            major: 12,
            minor: 7,
            build: 29,
            active: true,
            transport_pid: Some(0xC52B),
        }];
        let advisories = FirmwareInventoryReport::detect_security_advisories(
            &rqr_entities,
            DfuProtocolClass::RawIcpFlashHardBlocked,
            false,
        );
        assert!(advisories.iter().any(|adv| matches!(
            adv,
            FirmwareSecurityAdvisory::BastilleMouseJack { current_version, .. }
                if current_version == "12.07.0029"
        )));
        assert!(advisories.iter().any(|adv| matches!(
            adv,
            FirmwareSecurityAdvisory::HardBlockedClass3 { prefix } if prefix == "RQR12"
        )));
    }

    #[test]
    fn parses_lvfs_catalog_xml_for_absolute_and_relative_locations() {
        let sha_bolt = "a".repeat(64);
        let sha_other = "b".repeat(64);
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<components origin="lvfs" version="0.9">
  <component type="firmware">
    <id>com.vendor.unrelated.firmware</id>
    <name>Other Vendor</name>
    <provides>
      <firmware type="flashed">cc4cbfa9-bf9d-540b-b92b-172ce31013c1</firmware>
    </provides>
    <releases>
      <release version="1.0.0">
        <location>https://fwupd.org/downloads/other.cab</location>
        <checksum type="sha256" target="container">{sha_other}</checksum>
      </release>
    </releases>
  </component>
  <component type="firmware">
    <id>com.logitech.RBM24.firmware</id>
    <name>Logi Bolt Receiver</name>
    <summary>Firmware for the Logitech Bolt Receiver</summary>
    <provides>
      <firmware type="flashed">CC4CBFA9-BF9D-540B-B92B-172CE31013C1</firmware>
    </provides>
    <releases>
      <release version="RBM24.00_B0016">
        <location>66f5f908-logitech-bolt-0016.cab</location>
        <checksum type="sha256" target="container" filename="66f5f908-logitech-bolt-0016.cab">{sha_bolt}</checksum>
        <checksum type="sha256" target="content" filename="RBM24.00_B0016.dfu">{sha_other}</checksum>
        <size type="download">98304</size>
        <description><p>Security fixes &amp; pairing improvements.</p></description>
      </release>
    </releases>
  </component>
</components>"#
        );

        let matches = parse_lvfs_catalog_xml(
            &xml,
            &["{cc4cbfa9-bf9d-540b-b92b-172ce31013c1}".to_owned()],
            "Fallback Name",
        );
        assert_eq!(matches.len(), 1);
        let item = &matches[0];
        assert_eq!(item.component_id, "com.logitech.RBM24.firmware");
        assert_eq!(item.name, "Logi Bolt Receiver");
        assert_eq!(item.version, "RBM24.00_B0016");
        assert_eq!(
            item.download_url,
            "https://cdn.fwupd.org/downloads/66f5f908-logitech-bolt-0016.cab"
        );
        assert_eq!(item.sha256_hex, sha_bolt);
        assert_eq!(item.size_bytes, 98_304);
        assert_eq!(item.release_notes, "Security fixes & pairing improvements.");
        assert_eq!(item.matched_guid, "cc4cbfa9-bf9d-540b-b92b-172ce31013c1");
    }
}
