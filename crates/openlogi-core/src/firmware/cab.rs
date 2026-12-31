//! Pure-Rust Microsoft Cabinet (`MSCF`) archive extractor for LVFS firmware
//! packages (`unsafe_code = "deny"`).
//!
//! Supports `TYPE_NONE` (uncompressed) and `TYPE_MSZIP` (single-block and
//! multi-block RFC 1951 DEFLATE with 32 KiB sliding-window dictionary
//! carryover across `CFDATA` blocks), strict path-traversal rejection, and a
//! hard 64 MiB uncompressed memory cap.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path};

use flate2::read::DeflateDecoder;
use thiserror::Error;

/// Cabinet signature magic (`"MSCF"`).
pub const CAB_MAGIC: &[u8; 4] = b"MSCF";

/// Hard upper bound (`64 MiB`) on total uncompressed cabinet payload bytes to
/// prevent decompression bombs from exhausting host memory.
pub const MAX_CAB_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum sliding window carried between consecutive `MSZIP` `CFDATA` blocks.
const MSZIP_WINDOW_BYTES: usize = 32 * 1024;

/// `CFHEADER.flags` bit indicating a preceding multi-volume cabinet.
const CFHDR_PREV_CABINET: u16 = 0x0001;
/// `CFHEADER.flags` bit indicating a following multi-volume cabinet.
const CFHDR_NEXT_CABINET: u16 = 0x0002;
/// `CFHEADER.flags` bit indicating header/folder/data reserve size fields.
const CFHDR_RESERVE_PRESENT: u16 = 0x0004;

/// `CFFOLDER.typeCompress` mask for the compression algorithm nibble.
const COMP_TYPE_MASK: u16 = 0x000F;
/// Stored uncompressed data (`TYPE_NONE`).
const COMP_TYPE_NONE: u16 = 0;
/// MSZIP DEFLATE compression (`TYPE_MSZIP`).
const COMP_TYPE_MSZIP: u16 = 1;

/// Errors returned while validating or extracting a Microsoft Cabinet archive.
#[derive(Debug, Error)]
pub enum CabError {
    /// Archive does not begin with `"MSCF"` or is shorter than the 36-byte header.
    #[error("invalid cabinet signature or truncated header")]
    InvalidHeader,
    /// Structural offsets, counts, or slices are out of bounds or inconsistent.
    #[error("malformed cabinet archive: {0}")]
    Malformed(&'static str),
    /// A folder uses a compression algorithm other than `TYPE_NONE` or `TYPE_MSZIP`.
    #[error("unsupported cabinet compression type {0}")]
    UnsupportedCompression(u16),
    /// Multi-volume or split-folder cabinet files are not supported.
    #[error("multi-volume or split-folder cabinet archives are not supported")]
    MultiVolumeUnsupported,
    /// Entry filename is not valid UTF-8 or contains unsafe path segments.
    #[error("unsafe or invalid cabinet entry filename: {0}")]
    UnsafeFilename(String),
    /// An `MSZIP` block is missing its `"CK"` marker or failed DEFLATE decoding.
    #[error("failed to decompress MSZIP block: {0}")]
    DecompressionFailed(String),
    /// Uncompressed folder or file bytes exceed [`MAX_CAB_UNCOMPRESSED_BYTES`].
    #[error("cabinet uncompressed size exceeds {max_bytes} byte safety limit")]
    SizeLimitExceeded {
        /// Configured maximum uncompressed byte limit.
        max_bytes: u64,
    },
}

struct CabFolder {
    coff_cab_start: usize,
    c_cfdata: u16,
    comp_type: u16,
}

struct CabFileEntry {
    name: String,
    cb_file: usize,
    uoff_folder_start: usize,
    i_folder: usize,
}

/// Extract all files from a single-volume `MSCF` cabinet archive into a map of
/// sanitized relative entry names to file bytes.
pub fn extract_cab_entries(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, CabError> {
    if bytes.len() < 36 || !bytes.starts_with(CAB_MAGIC) {
        return Err(CabError::InvalidHeader);
    }

    let cb_cabinet = usize::try_from(read_u32_le(bytes, 8)?)
        .map_err(|_| CabError::Malformed("cabinet size overflow"))?;
    if cb_cabinet < 36 || cb_cabinet > bytes.len() {
        return Err(CabError::Malformed("cbCabinet out of bounds"));
    }
    let cab = &bytes[..cb_cabinet];

    let coff_files = usize::try_from(read_u32_le(cab, 16)?)
        .map_err(|_| CabError::Malformed("coffFiles overflow"))?;
    let c_folders = usize::from(read_u16_le(cab, 26)?);
    let c_files = usize::from(read_u16_le(cab, 28)?);
    let flags = read_u16_le(cab, 30)?;

    if (flags & (CFHDR_PREV_CABINET | CFHDR_NEXT_CABINET)) != 0 {
        return Err(CabError::MultiVolumeUnsupported);
    }

    let mut cursor = 36usize;
    let mut cb_cffolder = 0usize;
    let mut cb_cfdata = 0usize;
    if (flags & CFHDR_RESERVE_PRESENT) != 0 {
        let cb_cfheader = usize::from(read_u16_le(cab, cursor)?);
        cb_cffolder = usize::from(*cab.get(cursor + 2).ok_or(CabError::InvalidHeader)?);
        cb_cfdata = usize::from(*cab.get(cursor + 3).ok_or(CabError::InvalidHeader)?);
        cursor = cursor
            .checked_add(4)
            .and_then(|pos| pos.checked_add(cb_cfheader))
            .ok_or(CabError::Malformed("reserved header overflow"))?;
        if cursor > cab.len() {
            return Err(CabError::Malformed("reserved header truncated"));
        }
    }

    let folders = parse_folders(cab, &mut cursor, c_folders, cb_cffolder)?;
    let files = parse_files(cab, coff_files, c_files, folders.len())?;

    let mut total_folder_bytes = 0u64;
    let mut decoded_folders: Vec<Vec<u8>> = Vec::with_capacity(folders.len());
    for folder in &folders {
        let folder_data =
            decompress_folder(cab, folder, cb_cfdata, &mut total_folder_bytes)?;
        decoded_folders.push(folder_data);
    }

    let mut entries = BTreeMap::new();
    let mut total_output_bytes = 0u64;
    for file in files {
        let file_len_u64 = u64::try_from(file.cb_file)
            .map_err(|_| CabError::SizeLimitExceeded {
                max_bytes: MAX_CAB_UNCOMPRESSED_BYTES,
            })?;
        total_output_bytes = total_output_bytes.saturating_add(file_len_u64);
        if total_output_bytes > MAX_CAB_UNCOMPRESSED_BYTES {
            return Err(CabError::SizeLimitExceeded {
                max_bytes: MAX_CAB_UNCOMPRESSED_BYTES,
            });
        }

        let folder_buf = decoded_folders
            .get(file.i_folder)
            .ok_or(CabError::Malformed("file folder index out of range"))?;
        let end = file
            .uoff_folder_start
            .checked_add(file.cb_file)
            .ok_or(CabError::Malformed("file offset overflow"))?;
        let slice = folder_buf
            .get(file.uoff_folder_start..end)
            .ok_or(CabError::Malformed("file slice exceeds folder size"))?;
        entries.insert(file.name, slice.to_vec());
    }

    Ok(entries)
}

fn parse_folders(
    cab: &[u8],
    cursor: &mut usize,
    c_folders: usize,
    cb_cffolder: usize,
) -> Result<Vec<CabFolder>, CabError> {
    let mut folders = Vec::with_capacity(c_folders);
    for _ in 0..c_folders {
        let coff_cab_start = usize::try_from(read_u32_le(cab, *cursor)?)
            .map_err(|_| CabError::Malformed("folder coffCabStart overflow"))?;
        let c_cfdata = read_u16_le(cab, *cursor + 4)?;
        let type_compress = read_u16_le(cab, *cursor + 6)?;
        let comp_type = type_compress & COMP_TYPE_MASK;
        if comp_type != COMP_TYPE_NONE && comp_type != COMP_TYPE_MSZIP {
            return Err(CabError::UnsupportedCompression(comp_type));
        }

        *cursor = cursor
            .checked_add(8)
            .and_then(|pos| pos.checked_add(cb_cffolder))
            .ok_or(CabError::Malformed("folder entry overflow"))?;
        if *cursor > cab.len() {
            return Err(CabError::Malformed("CFFOLDER table truncated"));
        }

        folders.push(CabFolder {
            coff_cab_start,
            c_cfdata,
            comp_type,
        });
    }
    Ok(folders)
}

fn parse_files(
    cab: &[u8],
    coff_files: usize,
    c_files: usize,
    folder_count: usize,
) -> Result<Vec<CabFileEntry>, CabError> {
    if coff_files > cab.len() {
        return Err(CabError::Malformed("coffFiles exceeds cabinet length"));
    }
    let mut cursor = coff_files;
    let mut files = Vec::with_capacity(c_files);
    for _ in 0..c_files {
        let cb_file = usize::try_from(read_u32_le(cab, cursor)?)
            .map_err(|_| CabError::Malformed("cbFile overflow"))?;
        let uoff_folder_start = usize::try_from(read_u32_le(cab, cursor + 4)?)
            .map_err(|_| CabError::Malformed("uoffFolderStart overflow"))?;
        let i_folder_raw = read_u16_le(cab, cursor + 8)?;
        if i_folder_raw >= 0xFFFD {
            return Err(CabError::MultiVolumeUnsupported);
        }
        let i_folder = usize::from(i_folder_raw);
        if i_folder >= folder_count {
            return Err(CabError::Malformed("CFFILE references nonexistent folder"));
        }
        cursor = cursor
            .checked_add(16)
            .ok_or(CabError::Malformed("CFFILE cursor overflow"))?;

        let name_slice = cab
            .get(cursor..)
            .ok_or(CabError::Malformed("CFFILE filename truncated"))?;
        let nul_rel = name_slice
            .iter()
            .position(|&byte| byte == 0)
            .ok_or(CabError::Malformed("unterminated CFFILE filename"))?;
        let raw_name = std::str::from_utf8(&name_slice[..nul_rel])
            .map_err(|_| CabError::UnsafeFilename("<non-utf8>".to_owned()))?;
        let clean_name = sanitize_cab_filename(raw_name)?;
        cursor = cursor
            .checked_add(nul_rel + 1)
            .ok_or(CabError::Malformed("CFFILE filename advance overflow"))?;

        files.push(CabFileEntry {
            name: clean_name,
            cb_file,
            uoff_folder_start,
            i_folder,
        });
    }
    Ok(files)
}

fn decompress_folder(
    cab: &[u8],
    folder: &CabFolder,
    cb_cfdata: usize,
    total_uncompressed: &mut u64,
) -> Result<Vec<u8>, CabError> {
    if folder.coff_cab_start > cab.len() {
        return Err(CabError::Malformed("folder CFDATA offset out of bounds"));
    }

    let mut cursor = folder.coff_cab_start;
    let mut output = Vec::new();
    let mut mszip_dict: Vec<u8> = Vec::new();

    for _ in 0..folder.c_cfdata {
        let cb_data_off = cursor
            .checked_add(4)
            .ok_or(CabError::Malformed("CFDATA cbData offset overflow"))?;
        let cb_uncomp_off = cursor
            .checked_add(6)
            .ok_or(CabError::Malformed("CFDATA cbUncomp offset overflow"))?;
        let cb_data = usize::from(read_u16_le(cab, cb_data_off)?);
        let cb_uncomp_u16 = read_u16_le(cab, cb_uncomp_off)?;
        let cb_uncomp = usize::from(cb_uncomp_u16);
        let payload_start = cursor
            .checked_add(8)
            .and_then(|pos| pos.checked_add(cb_cfdata))
            .ok_or(CabError::Malformed("CFDATA header overflow"))?;
        let payload_end = payload_start
            .checked_add(cb_data)
            .ok_or(CabError::Malformed("CFDATA payload overflow"))?;
        let payload = cab
            .get(payload_start..payload_end)
            .ok_or(CabError::Malformed("CFDATA block truncated"))?;
        cursor = payload_end;

        *total_uncompressed = total_uncompressed.saturating_add(u64::from(cb_uncomp_u16));
        if *total_uncompressed > MAX_CAB_UNCOMPRESSED_BYTES {
            return Err(CabError::SizeLimitExceeded {
                max_bytes: MAX_CAB_UNCOMPRESSED_BYTES,
            });
        }

        match folder.comp_type {
            COMP_TYPE_NONE => {
                if cb_data != cb_uncomp {
                    return Err(CabError::Malformed(
                        "TYPE_NONE block cbData does not match cbUncomp",
                    ));
                }
                output.extend_from_slice(payload);
            }
            COMP_TYPE_MSZIP => {
                let decoded = decode_mszip_block(payload, cb_uncomp, &mszip_dict)?;
                output.extend_from_slice(&decoded);
                update_sliding_window(&mut mszip_dict, &decoded);
            }
            other => return Err(CabError::UnsupportedCompression(other)),
        }
    }

    Ok(output)
}

/// Decode a single `MSZIP` `CFDATA` block.
///
/// Each `MSZIP` block begins with the 2-byte `"CK"` signature followed by a raw
/// RFC 1951 DEFLATE stream whose 32 KiB LZ77 sliding window is pre-seeded with
/// the uncompressed bytes of the previous block. To stay 100% pure-Rust across
/// `flate2` backends (including `miniz_oxide` which does not expose C zlib's
/// `inflateSetDictionary`), we prepend a non-final RFC 1951 stored block
/// (`BTYPE=00`, `BFINAL=0`) containing `prev_dict` so the decoder natively
/// populates its 32 KiB sliding window before decoding the `CFDATA` stream.
fn decode_mszip_block(
    payload: &[u8],
    cb_uncomp: usize,
    prev_dict: &[u8],
) -> Result<Vec<u8>, CabError> {
    if cb_uncomp == 0 && payload.is_empty() {
        return Ok(Vec::new());
    }
    if payload.len() < 2 || &payload[0..2] != b"CK" {
        return Err(CabError::DecompressionFailed(
            "missing CK signature on MSZIP block".to_owned(),
        ));
    }
    let deflate_stream = &payload[2..];

    let mut combined_stream = Vec::with_capacity(
        if prev_dict.is_empty() {
            deflate_stream.len()
        } else {
            5 + prev_dict.len() + deflate_stream.len()
        },
    );
    if !prev_dict.is_empty() {
        let dict_len = u16::try_from(prev_dict.len()).map_err(|_| {
            CabError::DecompressionFailed("MSZIP dictionary exceeds 32 KiB window".to_owned())
        })?;
        // Non-final stored DEFLATE block (BFINAL=0, BTYPE=00) seeds the LZ77 window.
        combined_stream.push(0x00);
        combined_stream.extend_from_slice(&dict_len.to_le_bytes());
        combined_stream.extend_from_slice(&(!dict_len).to_le_bytes());
        combined_stream.extend_from_slice(prev_dict);
    }
    combined_stream.extend_from_slice(deflate_stream);

    let expected_total = prev_dict
        .len()
        .checked_add(cb_uncomp)
        .ok_or_else(|| CabError::DecompressionFailed("MSZIP length overflow".to_owned()))?;
    let expected_total_u64 = u64::try_from(expected_total).map_err(|_| {
        CabError::SizeLimitExceeded {
            max_bytes: MAX_CAB_UNCOMPRESSED_BYTES,
        }
    })?;

    let mut expanded = Vec::with_capacity(expected_total);
    DeflateDecoder::new(combined_stream.as_slice())
        .take(expected_total_u64.saturating_add(1))
        .read_to_end(&mut expanded)
        .map_err(|err| CabError::DecompressionFailed(err.to_string()))?;

    if expanded.len() != expected_total {
        return Err(CabError::DecompressionFailed(format!(
            "expected {cb_uncomp} uncompressed bytes, decoded {}",
            expanded.len().saturating_sub(prev_dict.len())
        )));
    }

    Ok(expanded.split_off(prev_dict.len()))
}

fn update_sliding_window(window: &mut Vec<u8>, newly_decoded: &[u8]) {
    if newly_decoded.len() >= MSZIP_WINDOW_BYTES {
        window.clear();
        let start = newly_decoded.len() - MSZIP_WINDOW_BYTES;
        window.extend_from_slice(&newly_decoded[start..]);
        return;
    }
    let overflow = (window.len() + newly_decoded.len()).saturating_sub(MSZIP_WINDOW_BYTES);
    if overflow > 0 {
        window.drain(..overflow);
    }
    window.extend_from_slice(newly_decoded);
}

fn sanitize_cab_filename(raw: &str) -> Result<String, CabError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.ends_with('/')
        || trimmed.ends_with('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return Err(CabError::UnsafeFilename(raw.to_owned()));
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(CabError::UnsafeFilename(raw.to_owned()));
    }
    for component in Path::new(&normalized).components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(CabError::UnsafeFilename(raw.to_owned()));
        }
    }
    Ok(normalized)
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, CabError> {
    let end = offset
        .checked_add(2)
        .ok_or(CabError::Malformed("u16 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or(CabError::Malformed("unexpected end of cabinet reading u16"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, CabError> {
    let end = offset
        .checked_add(4)
        .ok_or(CabError::Malformed("u32 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or(CabError::Malformed("unexpected end of cabinet reading u32"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
fn build_test_cfdata_block(chunk: &[u8], use_mszip: bool) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    let payload = if use_mszip {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        let _ = encoder.write_all(chunk);
        let compressed = encoder.finish().unwrap_or_default();
        let mut out = Vec::with_capacity(2 + compressed.len());
        out.extend_from_slice(b"CK");
        out.extend_from_slice(&compressed);
        out
    } else {
        chunk.to_vec()
    };
    let mut block = Vec::with_capacity(8 + payload.len());
    block.extend_from_slice(&0u32.to_le_bytes());
    block.extend_from_slice(&u16::try_from(payload.len()).unwrap_or(0).to_le_bytes());
    block.extend_from_slice(&u16::try_from(chunk.len()).unwrap_or(0).to_le_bytes());
    block.extend_from_slice(&payload);
    block
}

/// Build a synthetic single-folder `MSCF` cabinet archive in memory for tests
/// in this module and sibling verification tests.
#[cfg(test)]
pub(crate) fn build_test_cab(files: &[(&str, &[u8])], use_mszip: bool) -> Vec<u8> {
    let mut folder_raw = Vec::new();
    let mut file_meta: Vec<(&str, u32, u32)> = Vec::with_capacity(files.len());
    for &(name, data) in files {
        let start = u32::try_from(folder_raw.len()).unwrap_or(0);
        let len = u32::try_from(data.len()).unwrap_or(0);
        folder_raw.extend_from_slice(data);
        file_meta.push((name, len, start));
    }

    let mut cfdata_blocks: Vec<Vec<u8>> = Vec::new();
    if folder_raw.is_empty() {
        cfdata_blocks.push(build_test_cfdata_block(&[], use_mszip));
    } else {
        for chunk in folder_raw.chunks(MSZIP_WINDOW_BYTES) {
            cfdata_blocks.push(build_test_cfdata_block(chunk, use_mszip));
        }
    }

    // Header (36) + 1 CFFOLDER (8) = 44 bytes before CFFILE table.
    let coff_files: u32 = 44;
    let mut cffile_table = Vec::new();
    for (name, cb_file, uoff_folder_start) in &file_meta {
        cffile_table.extend_from_slice(&cb_file.to_le_bytes());
        cffile_table.extend_from_slice(&uoff_folder_start.to_le_bytes());
        cffile_table.extend_from_slice(&0u16.to_le_bytes()); // iFolder = 0
        cffile_table.extend_from_slice(&0u16.to_le_bytes()); // date
        cffile_table.extend_from_slice(&0u16.to_le_bytes()); // time
        cffile_table.extend_from_slice(&0x0080u16.to_le_bytes()); // UTF-8 attribs
        cffile_table.extend_from_slice(name.as_bytes());
        cffile_table.push(0);
    }

    let coff_cab_start = coff_files + u32::try_from(cffile_table.len()).unwrap_or(0);
    let cfdata_bytes: Vec<u8> = cfdata_blocks.iter().flatten().copied().collect();
    let cb_cabinet = coff_cab_start + u32::try_from(cfdata_bytes.len()).unwrap_or(0);

    let mut out = Vec::with_capacity(usize::try_from(cb_cabinet).unwrap_or(0));
    out.extend_from_slice(CAB_MAGIC);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&cb_cabinet.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&coff_files.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(3); // versionMinor
    out.push(1); // versionMajor
    out.extend_from_slice(&1u16.to_le_bytes()); // cFolders
    out.extend_from_slice(&u16::try_from(files.len()).unwrap_or(0).to_le_bytes()); // cFiles
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&0u16.to_le_bytes()); // setID
    out.extend_from_slice(&0u16.to_le_bytes()); // iCabinet

    // CFFOLDER (8 bytes)
    out.extend_from_slice(&coff_cab_start.to_le_bytes());
    out.extend_from_slice(&u16::try_from(cfdata_blocks.len()).unwrap_or(0).to_le_bytes());
    let comp_type = if use_mszip {
        COMP_TYPE_MSZIP
    } else {
        COMP_TYPE_NONE
    };
    out.extend_from_slice(&comp_type.to_le_bytes());

    out.extend_from_slice(&cffile_table);
    out.extend_from_slice(&cfdata_bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_type_none_and_multi_block_mszip_archives() {
        let large_payload: Vec<u8> = (0..70_000usize)
            .map(|idx| u8::try_from((idx * 31 + 7) % 251).unwrap_or(0))
            .collect();
        let files: Vec<(&str, &[u8])> = vec![
            ("firmware.metainfo.xml", b"<component/>"),
            ("firmware.dfu", &large_payload),
        ];

        for use_mszip in [false, true] {
            let cab_bytes = build_test_cab(&files, use_mszip);
            let Ok(extracted) = extract_cab_entries(&cab_bytes) else {
                panic!("expected valid cab extraction (mszip={use_mszip})");
            };
            assert_eq!(extracted.len(), 2);
            assert_eq!(extracted["firmware.metainfo.xml"], b"<component/>");
            assert_eq!(extracted["firmware.dfu"], large_payload);
        }
    }

    #[test]
    fn rejects_corrupt_magic_and_path_traversal() {
        assert!(matches!(
            extract_cab_entries(b"NOT_A_CAB_FILE"),
            Err(CabError::InvalidHeader)
        ));

        let traversal_cab = build_test_cab(&[("../evil.dfu", b"payload")], false);
        assert!(matches!(
            extract_cab_entries(&traversal_cab),
            Err(CabError::UnsafeFilename(_))
        ));

        let abs_cab = build_test_cab(&[("/etc/passwd", b"payload")], false);
        assert!(matches!(
            extract_cab_entries(&abs_cab),
            Err(CabError::UnsafeFilename(_))
        ));
    }

    #[test]
    fn rejects_cab_exceeding_uncompressed_memory_cap() {
        // Craft a single-folder TYPE_NONE cab whose CFDATA declares more than
        // 64 MiB via overlapping CFFILE entries referencing the same buffer.
        let one_mib = vec![0xAAu8; 1024 * 1024];
        let mut cffile_entries = Vec::new();
        for idx in 0..65usize {
            let name = format!("f{idx}.bin");
            cffile_entries.push(name);
        }

        // Build manually so all 65 CFFILE entries point at offset 0 of the 1 MiB folder.
        let coff_files: u32 = 44;
        let mut cffile_table = Vec::new();
        let file_len: u32 = 1024 * 1024;
        for name in &cffile_entries {
            cffile_table.extend_from_slice(&file_len.to_le_bytes());
            cffile_table.extend_from_slice(&0u32.to_le_bytes());
            cffile_table.extend_from_slice(&0u16.to_le_bytes());
            cffile_table.extend_from_slice(&0u16.to_le_bytes());
            cffile_table.extend_from_slice(&0u16.to_le_bytes());
            cffile_table.extend_from_slice(&0x0080u16.to_le_bytes());
            cffile_table.extend_from_slice(name.as_bytes());
            cffile_table.push(0);
        }

        let mut cfdata = Vec::new();
        for chunk in one_mib.chunks(32 * 1024) {
            cfdata.extend_from_slice(&0u32.to_le_bytes());
            cfdata.extend_from_slice(&u16::try_from(chunk.len()).unwrap_or(0).to_le_bytes());
            cfdata.extend_from_slice(&u16::try_from(chunk.len()).unwrap_or(0).to_le_bytes());
            cfdata.extend_from_slice(chunk);
        }

        let coff_cab_start = coff_files + u32::try_from(cffile_table.len()).unwrap_or(0);
        let cb_cabinet = coff_cab_start + u32::try_from(cfdata.len()).unwrap_or(0);
        let mut cab = Vec::with_capacity(usize::try_from(cb_cabinet).unwrap_or(0));
        cab.extend_from_slice(CAB_MAGIC);
        cab.extend_from_slice(&0u32.to_le_bytes());
        cab.extend_from_slice(&cb_cabinet.to_le_bytes());
        cab.extend_from_slice(&0u32.to_le_bytes());
        cab.extend_from_slice(&coff_files.to_le_bytes());
        cab.extend_from_slice(&0u32.to_le_bytes());
        cab.push(3);
        cab.push(1);
        cab.extend_from_slice(&1u16.to_le_bytes());
        cab.extend_from_slice(&65u16.to_le_bytes());
        cab.extend_from_slice(&0u16.to_le_bytes());
        cab.extend_from_slice(&0u16.to_le_bytes());
        cab.extend_from_slice(&0u16.to_le_bytes());
        cab.extend_from_slice(&coff_cab_start.to_le_bytes());
        cab.extend_from_slice(&32u16.to_le_bytes());
        cab.extend_from_slice(&COMP_TYPE_NONE.to_le_bytes());
        cab.extend_from_slice(&cffile_table);
        cab.extend_from_slice(&cfdata);

        assert!(matches!(
            extract_cab_entries(&cab),
            Err(CabError::SizeLimitExceeded {
                max_bytes: MAX_CAB_UNCOMPRESSED_BYTES
            })
        ));
    }
}
