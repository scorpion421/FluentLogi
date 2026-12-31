//! Firmware bundle verification (`firmware.jcat` + `SHA-256` + `*.metainfo.xml`
//! + 16-byte Logitech DFU header) and LVFS `firmware.xml` catalog parsing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::cab::{self, CAB_MAGIC, CabError, MAX_CAB_UNCOMPRESSED_BYTES};
use super::{
    FirmwareBundleFormat, LvfsUpdateCandidate, VerifiedFirmwareBundle,
    is_hard_blocked_class3_prefix,
};

/// Required packet alignment (`16` bytes) for HID++ 2.0 `0x00d0`/`0x00d1` DFU images.
pub const DFU_PACKET_ALIGNMENT: usize = 16;

/// Minimum valid `.dfu` binary length (`32` bytes: 16-byte header + at least one 16-byte packet).
pub const MIN_DFU_BUNDLE_BYTES: usize = 32;

/// Maximum accepted `.dfu` binary length (`16 MiB`).
pub const MAX_DFU_BUNDLE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum decompressed size (`1 MiB`) allowed when inflating `firmware.jcat`.
const MAX_JCAT_BYTES: u64 = 1024 * 1024;

/// Fully verified firmware bundle ready to hand off to the DFU transfer engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedFirmwareBundle {
    /// Verified high-level bundle metadata and warnings.
    pub meta: VerifiedFirmwareBundle,
    /// First 16 bytes of the `.dfu` image (the `0x00d0` `dfuStart` header).
    pub dfu_header: [u8; 16],
    /// Remaining 16-byte-aligned firmware data and signature packets after `dfu_header`.
    pub dfu_payload: Vec<u8>,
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
    /// The 16-byte Logitech DFU header is malformed or has an invalid magic prefix.
    #[error("invalid Logitech DFU header: {0}")]
    InvalidDfuHeader(String),
    /// Firmware image targets a permanently blocked Class 3 family (`RQR*` or `U00*`).
    #[error("firmware prefix '{prefix}' belongs to a permanently blocked Class 3 legacy family")]
    HardBlockedClass3 {
        /// Rejected firmware prefix.
        prefix: String,
    },
    /// A required file is missing from the LVFS `.cab` archive.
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

/// Decoded fields from the 16-byte Logitech HID++ 2.0 `0x00d0` DFU header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDfuHeader {
    /// Target HID++ firmware entity index (byte `0`).
    pub target_entity_index: u8,
    /// Encryption mode byte (byte `1`).
    pub encryption_mode: u8,
    /// Three-character uppercase ASCII firmware prefix (bytes `2..5`).
    pub magic_prefix: String,
    /// Firmware major version parsed from the header.
    pub major: u8,
    /// Firmware minor version parsed from the header.
    pub minor: u8,
    /// Firmware build number parsed from the header.
    pub build: u16,
    /// Security level byte (byte `13`).
    pub security_level: u8,
}

struct ParsedJcat {
    sha256_by_id: BTreeMap<String, String>,
    pkcs7_signature_present: bool,
}

struct ParsedMetainfo {
    release_version: Option<String>,
    release_notes: Option<String>,
    content_sha256_by_file: BTreeMap<String, String>,
    fallback_content_sha256: Option<String>,
}

/// Read a `.cab` or `.dfu` file from disk and run full format, header, and
/// cryptographic integrity verification.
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

/// Parse and verify either an LVFS `.cab` archive or a raw signed `.dfu` image
/// already loaded into memory.
pub fn parse_and_verify_bundle_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    if bytes.starts_with(CAB_MAGIC) {
        verify_lvfs_cab_bytes(source_name, bytes)
    } else {
        verify_raw_dfu_bytes(source_name, bytes)
    }
}

/// Parse and validate the 16-byte Logitech `0x00d0` DFU header.
///
/// Layout:
/// - Byte `0`: `target_entity_index` (`fwEntity`)
/// - Byte `1`: `encryption_mode` (`encrypt`)
/// - Bytes `2..12`: 10-byte null-padded ASCII `magicStr` beginning with `[A-Z0-9]{3}`
/// - Byte `12`: flags
/// - Byte `13`: `security_level` (`securLvl`)
/// - Bytes `14..16`: optional big-endian `build` when not carried in `magicStr`
pub fn parse_dfu_header(header: &[u8; 16]) -> Result<ParsedDfuHeader, BundleVerifyError> {
    let prefix_bytes = &header[2..5];
    if !prefix_bytes
        .iter()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "magic prefix bytes 2..5 must be uppercase ASCII [A-Z0-9]{3}".to_owned(),
        ));
    }

    let magic_prefix = std::str::from_utf8(prefix_bytes)
        .map_err(|_| BundleVerifyError::InvalidDfuHeader("non-UTF-8 magic prefix".to_owned()))?
        .to_owned();

    if is_hard_blocked_class3_prefix(&magic_prefix) {
        return Err(BundleVerifyError::HardBlockedClass3 {
            prefix: magic_prefix,
        });
    }

    // Validate the rest of magicStr (bytes 5..12) up to the first NUL byte.
    let tail_slice = &header[5..12];
    let tail_end = tail_slice
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(tail_slice.len());
    let tail_bytes = &tail_slice[..tail_end];
    if !tail_bytes
        .iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        return Err(BundleVerifyError::InvalidDfuHeader(
            "magicStr tail contains non-ASCII control bytes".to_owned(),
        ));
    }
    let tail_str = std::str::from_utf8(tail_bytes).unwrap_or("");
    let (major, minor, mut build) = parse_version_triplet(tail_str).unwrap_or((0, 0, 0));
    if build == 0 {
        build = u16::from_be_bytes([header[14], header[15]]);
    }

    Ok(ParsedDfuHeader {
        target_entity_index: header[0],
        encryption_mode: header[1],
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

    let (dfu_header, dfu_payload, mut parsed_hdr) = split_and_parse_dfu(payload_bytes)?;
    if let Some(release_ver) = metainfo.release_version.as_deref() {
        apply_version_fallback(&mut parsed_hdr, release_ver);
    }

    let mut warnings = Vec::new();
    if !jcat.pkcs7_signature_present {
        warnings.push(
            "firmware.jcat does not contain a PKCS#7 or GPG signature blob; chip hardware signature verification (0x00d0/0x00d1) remains mandatory."
                .to_owned(),
        );
    }

    let payload_len = u64::try_from(dfu_payload.len()).unwrap_or(u64::MAX);
    Ok(LoadedFirmwareBundle {
        meta: VerifiedFirmwareBundle {
            source_path: source_name.to_owned(),
            format: FirmwareBundleFormat::LvfsCab,
            sha256_hex: actual_sha256,
            magic_prefix: parsed_hdr.magic_prefix,
            target_entity_index: parsed_hdr.target_entity_index,
            major: parsed_hdr.major,
            minor: parsed_hdr.minor,
            build: parsed_hdr.build,
            security_level: parsed_hdr.security_level,
            payload_len,
            jcat_verified: true,
            pkcs7_signature_present: jcat.pkcs7_signature_present,
            release_notes: metainfo.release_notes,
            warnings,
        },
        dfu_header,
        dfu_payload,
    })
}

fn verify_raw_dfu_bytes(
    source_name: &str,
    bytes: &[u8],
) -> Result<LoadedFirmwareBundle, BundleVerifyError> {
    let (dfu_header, dfu_payload, mut parsed_hdr) = split_and_parse_dfu(bytes)?;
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
    })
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
    let parsed = parse_dfu_header(&header)?;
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

    // 2. Otherwise look for a .dfu or .bin entry referenced in firmware.jcat.
    if let Some((name, data)) = entries.iter().find(|(entry_name, _)| {
        is_payload_extension(entry_name) && lookup_by_name(&jcat.sha256_by_id, entry_name).is_some()
    }) {
        return Ok((name.as_str(), data.as_slice()));
    }

    // 3. Fallback to any .dfu or .bin entry in the archive.
    if let Some((name, data)) = entries
        .iter()
        .find(|(entry_name, _)| is_payload_extension(entry_name))
    {
        return Ok((name.as_str(), data.as_slice()));
    }

    Err(BundleVerifyError::MissingArchiveEntry(
        "firmware payload (*.dfu or *.bin)",
    ))
}

/// Parse an LVFS `firmware.xml` AppStream catalog and return matching
/// `com.logitech.*` firmware candidates whose `<provides><firmware type="flashed">`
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
        if !component_id.to_ascii_lowercase().starts_with("com.logitech.") {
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
        let url = decode_xml_entities(loc_body.trim());
        if url.starts_with("https://") {
            return Some(url);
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
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dfu") || ext.eq_ignore_ascii_case("bin"))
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
    use flate2::write::GzEncoder;

    use super::*;
    use crate::firmware::cab::build_test_cab;
    use crate::firmware::{
        DfuProtocolClass, FirmwareCompatibilityError, FirmwareEntityKind, FirmwareEntityRecord,
        FirmwareInventoryReport, FirmwareSecurityAdvisory, FirmwareTransportKind,
        check_bundle_compatibility,
    };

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
        header[1] = 0x01; // AES encryption flag
        header[2..5].copy_from_slice(&prefix);
        let copy_len = ver_tail.len().min(7);
        header[5..5 + copy_len].copy_from_slice(&ver_tail[..copy_len]);
        header[12] = 0x00;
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
        assert_eq!(loaded.meta.payload_len, 8 * 16);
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
    fn parses_lvfs_catalog_xml_for_matching_logitech_guids() {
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
        <location>https://fwupd.org/downloads/logitech-bolt-0016.cab</location>
        <checksum type="sha256" target="container" filename="logitech-bolt-0016.cab">{sha_bolt}</checksum>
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
            "https://fwupd.org/downloads/logitech-bolt-0016.cab"
        );
        assert_eq!(item.sha256_hex, sha_bolt);
        assert_eq!(item.size_bytes, 98_304);
        assert_eq!(item.release_notes, "Security fixes & pairing improvements.");
        assert_eq!(item.matched_guid, "cc4cbfa9-bf9d-540b-b92b-172ce31013c1");
    }
}
