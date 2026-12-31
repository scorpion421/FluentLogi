//! Lazy embedded locale catalog backend for `rust-i18n`.
//!
//! Instead of letting `rust_i18n::i18n!` code-generate 39,600 inlined
//! `HashMap::insert` calls inside a single closure in every binary crate
//! (which triggers quadratic LLVM optimization time and multi-gigabyte memory
//! spikes during release builds), this backend embeds the 24 TOML files via
//! `include_str!` and parses each language on first lookup into a process-wide
//! `OnceLock`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use openlogi_core::locale::parse_locale_toml;
use rust_i18n::Backend;

const LOCALE_SOURCES: [(&str, &str); 24] = [
    ("be", include_str!("../locales/be.toml")),
    ("cs", include_str!("../locales/cs.toml")),
    ("da", include_str!("../locales/da.toml")),
    ("de", include_str!("../locales/de.toml")),
    ("el", include_str!("../locales/el.toml")),
    ("en", include_str!("../locales/en.toml")),
    ("es", include_str!("../locales/es.toml")),
    ("fi", include_str!("../locales/fi.toml")),
    ("fr", include_str!("../locales/fr.toml")),
    ("it", include_str!("../locales/it.toml")),
    ("ja", include_str!("../locales/ja.toml")),
    ("ko", include_str!("../locales/ko.toml")),
    ("nb", include_str!("../locales/nb.toml")),
    ("nl", include_str!("../locales/nl.toml")),
    ("pl", include_str!("../locales/pl.toml")),
    ("pt-BR", include_str!("../locales/pt-BR.toml")),
    ("pt-PT", include_str!("../locales/pt-PT.toml")),
    ("ru", include_str!("../locales/ru.toml")),
    ("sv", include_str!("../locales/sv.toml")),
    ("tr", include_str!("../locales/tr.toml")),
    ("uk", include_str!("../locales/uk.toml")),
    ("zh-CN", include_str!("../locales/zh-CN.toml")),
    ("zh-HK", include_str!("../locales/zh-HK.toml")),
    ("zh-TW", include_str!("../locales/zh-TW.toml")),
];

static PARSED_CATALOGS: [OnceLock<HashMap<String, String>>; 24] = [const { OnceLock::new() }; 24];

fn catalog_for(locale: &str) -> Option<&'static HashMap<String, String>> {
    let idx = LOCALE_SOURCES
        .binary_search_by_key(&locale, |(code, _)| *code)
        .ok()?;
    let (_, raw) = LOCALE_SOURCES.get(idx)?;
    let slot = PARSED_CATALOGS.get(idx)?;
    Some(slot.get_or_init(|| parse_locale_toml(raw)))
}

/// Zero-size `rust-i18n` backend backed by lazily parsed `include_str!` TOML
/// catalogs.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmbeddedLocalesBackend;

impl Backend for EmbeddedLocalesBackend {
    fn available_locales(&self) -> Vec<Cow<'_, str>> {
        LOCALE_SOURCES
            .iter()
            .map(|(code, _)| Cow::Borrowed(*code))
            .collect()
    }

    fn translate(&self, locale: &str, key: &str) -> Option<Cow<'_, str>> {
        catalog_for(locale)?
            .get(key)
            .map(|value| Cow::Borrowed(value.as_str()))
    }

    fn messages_for_locale(&self, locale: &str) -> Option<Vec<(Cow<'_, str>, Cow<'_, str>)>> {
        let catalog = catalog_for(locale)?;
        Some(
            catalog
                .iter()
                .map(|(key, value)| (Cow::Borrowed(key.as_str()), Cow::Borrowed(value.as_str())))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use openlogi_core::locale::SUPPORTED;
    use rust_i18n::Backend;

    use super::{EmbeddedLocalesBackend, LOCALE_SOURCES};

    #[test]
    fn all_supported_locales_are_sorted_and_resolve_translations() {
        assert!(
            LOCALE_SOURCES.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "LOCALE_SOURCES must remain strictly sorted for binary_search_by_key"
        );

        let backend = EmbeddedLocalesBackend;
        let available: BTreeSet<String> = backend
            .available_locales()
            .into_iter()
            .map(std::borrow::Cow::into_owned)
            .collect();
        let supported: BTreeSet<String> = SUPPORTED
            .iter()
            .map(|(code, _)| (*code).to_owned())
            .collect();
        assert_eq!(available, supported);

        for (code, _) in SUPPORTED {
            let messages = backend.messages_for_locale(code);
            assert!(
                messages.as_ref().is_some_and(|entries| !entries.is_empty()),
                "locale {code} must parse non-empty embedded translations"
            );
            let sample = backend.translate(code, "common.on");
            assert!(
                sample.as_deref().is_some_and(|text| !text.is_empty()),
                "locale {code} must resolve common.on"
            );
        }
    }
}
