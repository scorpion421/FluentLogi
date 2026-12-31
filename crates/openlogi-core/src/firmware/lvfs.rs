//! Read-only LVFS AppStream `firmware.xml` catalog parser.
//!
//! Matches connected Logitech device GUIDs against public LVFS metadata purely
//! for informational update checks. FluentLogi never downloads or flashes
//! firmware payloads.

use super::LvfsUpdateCandidate;

/// Base HTTPS URL used to resolve relative `<location>` entries in LVFS
/// `firmware.xml.zst` / `firmware.xml.xz` catalogs.
pub const LVFS_DOWNLOADS_BASE_URL: &str = "https://cdn.fwupd.org/downloads/";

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
        if !raw.contains("://")
            && !raw.contains("..")
            && !raw
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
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

fn is_hex_of_len(text: &str, expected_len: usize) -> bool {
    text.len() == expected_len && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Lightweight, panic-free XML element scanner returning `(raw_attrs, inner_xml)`
/// for every `<tag ...>...</tag>` pair in `xml`.
fn find_elements<'a>(xml: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    let mut results = Vec::new();
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut cursor = 0usize;

    while let Some(rel_start) = xml[cursor..].find(&open_prefix) {
        let tag_start = cursor + rel_start;
        let after_name = tag_start + open_prefix.len();
        let Some(next_byte) = xml.as_bytes().get(after_name).copied() else {
            break;
        };
        if !matches!(next_byte, b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n') {
            cursor = after_name;
            continue;
        }
        let Some(rel_gt) = xml[after_name..].find('>') else {
            break;
        };
        let gt_pos = after_name + rel_gt;
        let raw_attrs = xml[after_name..gt_pos].trim();
        if raw_attrs.ends_with('/') {
            cursor = gt_pos + 1;
            continue;
        }
        let body_start = gt_pos + 1;
        let Some(rel_close) = xml[body_start..].find(&close_tag) else {
            break;
        };
        let body_end = body_start + rel_close;
        results.push((raw_attrs, &xml[body_start..body_end]));
        cursor = body_end + close_tag.len();
    }

    results
}

fn extract_attr(raw_attrs: &str, name: &str) -> Option<String> {
    let bytes = raw_attrs.as_bytes();
    let mut idx = 0usize;

    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let key_start = idx;
        while idx < bytes.len()
            && !bytes[idx].is_ascii_whitespace()
            && bytes[idx] != b'='
            && bytes[idx] != b'/'
        {
            idx += 1;
        }
        let key = &raw_attrs[key_start..idx];
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() || bytes[idx] != b'=' {
            idx += 1;
            continue;
        }
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let quote = bytes[idx];
        if quote != b'"' && quote != b'\'' {
            let val_start = idx;
            while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if key.eq_ignore_ascii_case(name) {
                return Some(decode_xml_entities(&raw_attrs[val_start..idx]));
            }
            continue;
        }
        idx += 1;
        let val_start = idx;
        while idx < bytes.len() && bytes[idx] != quote {
            idx += 1;
        }
        let val = &raw_attrs[val_start..idx];
        if idx < bytes.len() {
            idx += 1;
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(decode_xml_entities(val));
        }
    }

    None
}

fn strip_xml_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => {
                in_tag = true;
                if !out.ends_with([' ', '\n']) && !out.is_empty() {
                    out.push(' ');
                }
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = decode_xml_entities(&out);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_xml_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_matching_logitech_lvfs_component_with_relative_location() {
        let sha = "a".repeat(64);
        let xml = format!(
            r#"<components>
                <component type="firmware">
                    <id>com.logitech.Unifying.RQR12.signed.firmware</id>
                    <name>Unifying</name>
                    <summary>Logitech Unifying receiver</summary>
                    <developer id="com.logitech"><name>Logitech</name></developer>
                    <provides>
                        <firmware type="flashed">9d131a0c-a606-580f-8eda-80587250b8d6</firmware>
                    </provides>
                    <releases>
                        <release version="RQR12.11_B0032">
                            <location>abcd-Logitech-RQR12.cab</location>
                            <checksum type="sha256" target="container">{sha}</checksum>
                            <size type="download">81638</size>
                            <description><p>Security patch for MouseJack.</p></description>
                        </release>
                    </releases>
                </component>
            </components>"#
        );

        let hits = parse_lvfs_catalog_xml(
            &xml,
            &["9D131A0C-A606-580F-8EDA-80587250B8D6".to_owned()],
            "Unifying Receiver",
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].version, "RQR12.11_B0032");
        assert_eq!(
            hits[0].download_url,
            "https://cdn.fwupd.org/downloads/abcd-Logitech-RQR12.cab"
        );
        assert_eq!(hits[0].sha256_hex, sha);
        assert_eq!(hits[0].size_bytes, 81638);
        assert_eq!(hits[0].release_notes, "Security patch for MouseJack.");
    }

    #[test]
    fn ignores_non_logitech_components_even_on_matching_guid() {
        let sha = "b".repeat(64);
        let xml = format!(
            r#"<components>
                <component type="firmware">
                    <id>com.example.Other.firmware</id>
                    <developer_name>OtherVendor</developer_name>
                    <provides>
                        <firmware type="flashed">9d131a0c-a606-580f-8eda-80587250b8d6</firmware>
                    </provides>
                    <releases>
                        <release version="1.0.0">
                            <location>https://cdn.fwupd.org/downloads/other.cab</location>
                            <checksum type="sha256" target="container">{sha}</checksum>
                        </release>
                    </releases>
                </component>
            </components>"#
        );

        let hits = parse_lvfs_catalog_xml(
            &xml,
            &["9d131a0c-a606-580f-8eda-80587250b8d6".to_owned()],
            "Other",
        );
        assert!(hits.is_empty());
    }
}
