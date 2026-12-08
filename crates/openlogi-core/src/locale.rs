//! Locale negotiation and runtime external TOML catalog overrides.
//!
//! Shared by every process that renders localized text - the settings app
//! picks the locale from its stored [`AppSettings`](crate::config::AppSettings),
//! the agent from the same setting for its menu-bar tray, and the overlay
//! helper from the code the agent hands it per invocation. Keeping one
//! implementation is what stops the processes from disagreeing about, say,
//! whether `zh-Hant-HK` is Hong Kong or Taiwan.
//!
//! Compiled-in fallback catalogs live in `crates/openlogi-ui/locales/`. At
//! runtime, editable `*.toml` catalogs from [`crate::paths::locale_search_dirs`]
//! are loaded on top so users can edit any shipped translation or add a new
//! `<code >.toml` file directly on disk (inside `<portable_root>/locales/` for
//! portable distributions or `<install_root>/locales/` and
//! `<config_dir>/locales/` for installed copies).
//!
//! Setting the locale is global: `rust_i18n` stores it in a process-wide atomic
//! that gpui-component reads too, so in the settings app
//! [`crate::locale::activate`] re-localizes the framework's own widget strings
//! alongside ours.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use fluent_langneg::{LanguageIdentifier, NegotiationStrategy, negotiate_languages};

/// Locales the GUI ships, as `(code, native name)`. The codes match the
/// `locales/*.toml` filenames; a subset (`en`, `zh-CN`, `zh-HK`, `it`) also
/// matches gpui-component's bundled `ui.yml`, so choosing one localizes the
/// framework's own widgets too. Under a locale the framework doesn't bundle, our
/// app strings localize but gpui-component's built-in widget strings fall back
/// to English.
/// Order here is the order shown in the Settings picker (after "Follow system"):
/// native-name alphabetical within each script.
pub const SUPPORTED: &[(&str, &str)] = &[
    ("be", "Беларуская"),
    ("cs", "Čeština"),
    ("da", "Dansk"),
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("nb", "Norsk"),
    ("pl", "Polski"),
    ("pt-PT", "Português"),
    ("pt-BR", "Português - Brasil"),
    ("fi", "Suomi"),
    ("sv", "Svenska"),
    ("tr", "Türkçe"),
    ("el", "Ελληνικά"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("ja", "日本語"),
    ("zh-CN", "简体中文"),
    ("zh-HK", "繁體中文（香港）"),
    ("zh-TW", "正體中文（臺灣）"),
    ("ko", "한국어"),
];

/// Resolve the locale to apply, preferring an explicit stored `setting`, then
/// the system locale, and finally `"en"`. An unrecognized stored code is
/// treated as "follow system" rather than failing.
fn resolve(setting: Option<&str>) -> &'static str {
    setting
        .and_then(match_supported)
        .or_else(|| {
            sys_locale::get_locale()
                .as_deref()
                .and_then(match_supported)
        })
        .unwrap_or("en")
}

/// Collapse an arbitrary BCP-47 locale onto one of [`SUPPORTED`], or `None`,
/// by matching its primary subtag. Three families need more than a primary-tag
/// match:
/// - `zh` is decided by examining all subtags for script and region: explicit
///   `Hans` → `zh-CN` (always wins); `hk` / `mo` region → `zh-HK`; `tw` region
///   or bare `Hant` script → `zh-TW`; no recognized indicator → `zh-CN`. So
///   `zh-Hans-HK` stays Simplified (script wins), `zh-Hant-HK` resolves to Hong
///   Kong (region wins over generic script), and bare `zh-Hant` → Taiwan.
/// - `pt` splits on region: a `br` subtag → `pt-BR`, otherwise `pt-PT`.
/// - Norwegian's `nb` / `nn` / the macrolanguage `no` all fold onto `nb`
///   (the catalog ships Bokmål, shown as "Norsk").
fn match_supported(code: &str) -> Option<&'static str> {
    let requested = code.replace('_', "-").parse::<LanguageIdentifier>().ok()?;
    special_locale(&requested).or_else(|| lookup_supported(&requested))
}

fn special_locale(requested: &LanguageIdentifier) -> Option<&'static str> {
    match requested.language.as_str() {
        "nb" | "nn" | "no" => Some("nb"),
        "pt" => {
            if requested
                .region
                .as_ref()
                .is_some_and(|region| region.as_str() == "BR")
            {
                Some("pt-BR")
            } else {
                Some("pt-PT")
            }
        }
        "zh" => {
            let script = requested.script.as_ref().map(ToString::to_string);
            let region = requested.region.as_ref().map(ToString::to_string);
            match (script.as_deref(), region.as_deref()) {
                (Some("Hans"), _) => Some("zh-CN"),
                (_, Some("HK" | "MO")) => Some("zh-HK"),
                (_, Some("TW")) | (Some("Hant"), _) => Some("zh-TW"),
                _ => Some("zh-CN"),
            }
        }
        _ => None,
    }
}

fn lookup_supported(requested: &LanguageIdentifier) -> Option<&'static str> {
    let available = supported_langids();
    let matched = negotiate_languages(
        std::slice::from_ref(requested),
        &available,
        None,
        NegotiationStrategy::Lookup,
    )
    .into_iter()
    .next()?;
    let matched = matched.to_string();
    SUPPORTED
        .iter()
        .find_map(|(code, _)| (*code == matched).then_some(*code))
}

fn supported_langids() -> Vec<LanguageIdentifier> {
    SUPPORTED
        .iter()
        .filter_map(|(code, _)| code.parse().ok())
        .collect()
}

/// Runtime-loaded overrides from user-editable `locales/*.toml` files.
#[derive(Debug, Default)]
struct ExternalCatalog {
    active_code: String,
    active: HashMap<String, String>,
    fallback_en: HashMap<String, String>,
}

static EXTERNAL_CATALOG: LazyLock<RwLock<ExternalCatalog>> =
    LazyLock::new(|| RwLock::new(ExternalCatalog::default()));

/// Parse a flat or sectioned TOML locale catalog (`[section]\nkey = "value"`)
/// into dotted `"section.key" -> "value"` entries.
#[must_use]
pub fn parse_locale_toml(content: &str) -> HashMap<String, String> {
    let Ok(table) = content.parse::<toml::Table>() else {
        return HashMap::new();
    };
    let mut entries = HashMap::new();
    flatten_toml_table("", &table, &mut entries);
    entries
}

fn flatten_toml_table(prefix: &str, table: &toml::Table, out: &mut HashMap<String, String>) {
    for (key, value) in table {
        let dotted = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::String(text) => {
                out.insert(dotted, text.clone());
            }
            toml::Value::Table(nested) => flatten_toml_table(&dotted, nested, out),
            _ => {}
        }
    }
}

/// Apply `%{name}` placeholder substitutions to a localized template string.
#[must_use]
pub fn interpolate(template: &str, vars: &[(&str, &str)]) -> String {
    if vars.is_empty() || !template.contains("%{") {
        return template.to_owned();
    }
    let mut result = template.to_owned();
    for (name, value) in vars {
        let placeholder = format!("%{{{name}}}");
        if result.contains(&placeholder) {
            result = result.replace(&placeholder, value);
        }
    }
    result
}

/// Look up `key` in the currently loaded external `locales/*.toml` override
/// catalog, applying `vars` placeholder substitutions. Returns `None` when the
/// external catalog has no override for `key`, letting callers fall back to the
/// compiled-in `rust_i18n` catalog.
#[must_use]
pub fn lookup(key: &str, vars: &[(&str, &str)]) -> Option<String> {
    let guard = EXTERNAL_CATALOG.read().ok()?;
    let template = guard.active.get(key).or_else(|| {
        (guard.active_code == "en")
            .then(|| guard.fallback_en.get(key))
            .flatten()
    })?;
    Some(interpolate(template, vars))
}

#[cfg(feature = "fs")]
fn load_merged_catalog_from_dirs(
    code: &str,
    dirs: &[std::path::PathBuf],
) -> HashMap<String, String> {
    let mut merged = HashMap::new();
    // Iterate lowest-priority to highest-priority so higher-priority directories
    // (such as user overrides in `<config_dir>/locales`) win per key.
    for dir in dirs.iter().rev() {
        let path = dir.join(format!("{code}.toml"));
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        match content.parse::<toml::Table>() {
            Ok(table) => flatten_toml_table("", &table, &mut merged),
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "ignoring invalid external locale catalog"
                );
            }
        }
    }
    merged
}

#[cfg(feature = "fs")]
fn discover_custom_locales_in_dirs(dirs: &[std::path::PathBuf]) -> Vec<(String, String)> {
    let mut custom: Vec<(String, String)> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let code = stem.trim();
            if code.is_empty()
                || SUPPORTED.iter().any(|(builtin, _)| *builtin == code)
                || custom.iter().any(|(existing, _)| existing == code)
            {
                continue;
            }
            let display_name = std::fs::read_to_string(&path)
                .ok()
                .map(|content| parse_locale_toml(&content))
                .and_then(|map| map.get("_meta.name").cloned())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| code.to_owned());
            custom.push((code.to_owned(), display_name));
        }
    }
    custom.sort_by(|a, b| a.0.cmp(&b.0));
    custom
}

/// Every locale available in the Settings language picker: the 24 shipped
/// languages followed by any user-added `*.toml` catalogs discovered in
/// [`crate::paths::locale_search_dirs`].
#[must_use]
pub fn available_locales() -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = SUPPORTED
        .iter()
        .map(|(code, name)| ((*code).to_owned(), (*name).to_owned()))
        .collect();
    #[cfg(feature = "fs")]
    {
        let dirs = crate::paths::locale_search_dirs();
        list.extend(discover_custom_locales_in_dirs(&dirs));
    }
    list
}

fn resolve_code(setting: Option<&str>) -> String {
    if let Some(requested) = setting {
        let trimmed = requested.trim();
        if let Some(builtin) = match_supported(trimmed) {
            return builtin.to_owned();
        }
        #[cfg(feature = "fs")]
        {
            let dirs = crate::paths::locale_search_dirs();
            if dirs
                .iter()
                .any(|dir| dir.join(format!("{trimmed}.toml")).is_file())
            {
                return trimmed.to_owned();
            }
        }
    }
    resolve(None).to_owned()
}

/// Switch the process-global locale to the resolution of `language`
/// (`None` = follow system) and load any external `locales/*.toml` overrides
/// from disk.
///
/// The caller is responsible for refreshing any open window afterwards; views
/// already rendered do not re-read the locale on their own.
pub fn activate(language: Option<&str>) {
    let resolved = resolve_code(language);
    let builtin_code = match_supported(&resolved).unwrap_or("en");
    rust_i18n::set_locale(builtin_code);
    load_external_for(&resolved);
}

/// Reload external `locales/*.toml` files from disk for the active locale so
/// live edits to translation files take effect without restarting.
pub fn reload_external_catalogs() {
    let code = EXTERNAL_CATALOG
        .read()
        .ok()
        .map(|guard| guard.active_code.clone())
        .filter(|code| !code.is_empty())
        .unwrap_or_else(|| rust_i18n::locale().to_string());
    load_external_for(&code);
}

fn load_external_for(code: &str) {
    #[cfg(feature = "fs")]
    let (active, fallback_en) = {
        let dirs = crate::paths::locale_search_dirs();
        let active = load_merged_catalog_from_dirs(code, &dirs);
        let fallback_en = if code == "en" {
            HashMap::new()
        } else {
            load_merged_catalog_from_dirs("en", &dirs)
        };
        (active, fallback_en)
    };
    #[cfg(not(feature = "fs"))]
    let (active, fallback_en) = (HashMap::new(), HashMap::new());

    if let Ok(mut guard) = EXTERNAL_CATALOG.write() {
        code.clone_into(&mut guard.active_code);
        guard.active = active;
        guard.fallback_en = fallback_en;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_locale_variants() {
        assert_eq!(match_supported("zh-Hans-CN"), Some("zh-CN"));
        assert_eq!(match_supported("zh-CN"), Some("zh-CN"));
        assert_eq!(match_supported("zh-Hans-HK"), Some("zh-CN"));
        assert_eq!(match_supported("zh-Hant-TW"), Some("zh-TW"));
        assert_eq!(match_supported("zh-TW"), Some("zh-TW"));
        assert_eq!(match_supported("zh-Hant"), Some("zh-TW"));
        assert_eq!(match_supported("zh-HK"), Some("zh-HK"));
        assert_eq!(match_supported("zh-Hant-HK"), Some("zh-HK"));
        assert_eq!(match_supported("cs"), Some("cs"));
        assert_eq!(match_supported("cs-CZ"), Some("cs"));
        assert_eq!(match_supported("cs_CZ"), Some("cs"));
        assert_eq!(match_supported("ja"), Some("ja"));
        assert_eq!(match_supported("ja-JP"), Some("ja"));
        assert_eq!(match_supported("ru"), Some("ru"));
        assert_eq!(match_supported("ru-RU"), Some("ru"));
        assert_eq!(match_supported("uk"), Some("uk"));
        assert_eq!(match_supported("uk-UA"), Some("uk"));
        assert_eq!(match_supported("en-US"), Some("en"));
        assert_eq!(match_supported("it"), Some("it"));
        assert_eq!(match_supported("it-IT"), Some("it"));
        assert_eq!(match_supported("fr-FR"), Some("fr"));
        assert_eq!(match_supported("de"), Some("de"));
        assert_eq!(match_supported("ko-KR"), Some("ko"));
        assert_eq!(match_supported("pt"), Some("pt-PT"));
        assert_eq!(match_supported("pt-PT"), Some("pt-PT"));
        assert_eq!(match_supported("pt-BR"), Some("pt-BR"));
        assert_eq!(match_supported("tr"), Some("tr"));
        assert_eq!(match_supported("tr-TR"), Some("tr"));
        assert_eq!(match_supported("nb-NO"), Some("nb"));
        assert_eq!(match_supported("no"), Some("nb"));
        assert_eq!(match_supported("nn"), Some("nb"));
        assert_eq!(match_supported("be"), Some("be"));
        assert_eq!(match_supported("be-BY"), Some("be"));
        assert_eq!(match_supported("klingon"), None);
    }

    #[test]
    fn explicit_setting_wins_over_system() {
        assert_eq!(resolve(Some("zh-CN")), "zh-CN");
        assert_eq!(resolve(Some("cs")), "cs");
        // An unknown stored code falls through to system/`en`, never panics.
        assert!(
            SUPPORTED
                .iter()
                .any(|(c, _)| *c == resolve(Some("klingon")))
        );
    }

    #[test]
    fn parse_locale_toml_flattens_sections_and_interpolates_placeholders() {
        let parsed = parse_locale_toml(
            r#"
[_meta]
name = "Deutsch (Benutzer)"

[receivers]
receivers = "Empfaenger Custom"

[device]
device_count_plural = "%{count} Geraete (%{kind})"
"#,
        );
        assert_eq!(
            parsed.get("_meta.name").map(String::as_str),
            Some("Deutsch (Benutzer)")
        );
        assert_eq!(
            parsed.get("receivers.receivers").map(String::as_str),
            Some("Empfaenger Custom")
        );
        let rendered = interpolate(
            parsed.get("device.device_count_plural").unwrap(),
            &[("count", "3"), ("kind", "Bolt")],
        );
        assert_eq!(rendered, "3 Geraete (Bolt)");
    }

    #[cfg(feature = "fs")]
    #[test]
    fn external_locale_dirs_merge_priority_and_discover_custom_catalogs() {
        let high = tempfile::tempdir().expect("high dir");
        let low = tempfile::tempdir().expect("low dir");

        std::fs::write(
            low.path().join("de.toml"),
            "[receivers]\nreceivers = \"Shipped\"\nother = \"FromShipped\"\n",
        )
        .expect("write low de");
        std::fs::write(
            high.path().join("de.toml"),
            "[receivers]\nreceivers = \"UserOverride\"\n",
        )
        .expect("write high de");
        std::fs::write(
            high.path().join("de-AT.toml"),
            "[_meta]\nname = \"Deutsch (AT)\"\n[app]\nsettings = \"Einstellungen\"\n",
        )
        .expect("write custom locale");

        let dirs = vec![high.path().to_path_buf(), low.path().to_path_buf()];
        let merged = load_merged_catalog_from_dirs("de", &dirs);
        assert_eq!(
            merged.get("receivers.receivers").map(String::as_str),
            Some("UserOverride")
        );
        assert_eq!(
            merged.get("receivers.other").map(String::as_str),
            Some("FromShipped")
        );

        let custom = discover_custom_locales_in_dirs(&dirs);
        assert_eq!(
            custom,
            vec![("de-AT".to_owned(), "Deutsch (AT)".to_owned())]
        );
    }
}
