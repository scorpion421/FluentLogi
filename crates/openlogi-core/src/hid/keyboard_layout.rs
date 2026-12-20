//! Read-only factory physical keyboard layout identifiers reported by HID++
//! `0x4540` (`KeyboardInternationalLayouts`).
//!
//! Discriminants follow Logitech's authoritative `logi.protocol.keyboard.Layout`
//! table (`0x01..=0x23`), verified against Logi Options+ and live hardware
//! (`MX Mechanical` reporting `0x04` = German ISO). Note that Logitech's table
//! is distinct from USB HID `bCountryCode`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Physical keycap geometry family implied by a factory keyboard layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PhysicalFormFactor {
    /// Standard ANSI physical geometry (horizontal Enter, wide Left Shift).
    Ansi,
    /// European / international ISO geometry (vertical Enter, split Left Shift, Alt Gr).
    Iso,
    /// Japanese Industrial Standards (JIS) geometry.
    Jis,
    /// Brazilian ABNT2 geometry.
    Abnt2,
}

impl PhysicalFormFactor {
    /// Canonical uppercase standard code (`"ANSI"`, `"ISO"`, `"JIS"`, `"ABNT2"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ansi => "ANSI",
            Self::Iso => "ISO",
            Self::Jis => "JIS",
            Self::Abnt2 => "ABNT2",
        }
    }
}

/// Factory-flashed physical keyboard layout reported by HID++ `0x4540`.
///
/// Crosses the agent-GUI IPC inside `PairedDevice` and persists optionally in
/// `DeviceIdentity` so sleeping keyboards keep their physical layout metadata.
/// Append new variants only (`bincode` encodes variant indices positionally).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PhysicalKeyboardLayout {
    /// `0x01` - US English (ANSI).
    Us,
    /// `0x02` - US International (ISO).
    International,
    /// `0x03` - UK English (ISO).
    Uk,
    /// `0x04` - German QWERTZ (ISO).
    German,
    /// `0x05` - French AZERTY (ISO).
    French,
    /// `0x06` - Russian (ANSI).
    Russian,
    /// `0x07` - Pan-Nordic (ISO).
    Nordic,
    /// `0x08` - Korean.
    Korean,
    /// `0x09` - Japanese (JIS).
    Japanese,
    /// `0x0a` - Chinese (ANSI).
    Chinese,
    /// `0x0b` - Swiss QWERTZ (ISO).
    Swiss,
    /// `0x0c` - Turkish (ISO).
    Turkish,
    /// `0x0d` - Spanish (ISO).
    Spanish,
    /// `0x0e` - Italian (ISO).
    Italian,
    /// `0x0f` - Thai (ANSI).
    Thai,
    /// `0x10` - International 2 (ISO).
    International2,
    /// `0x11` - Belgian AZERTY (ISO).
    Belgian,
    /// `0x12` - Portuguese (ISO).
    Portuguese,
    /// `0x13` - Brazilian Portuguese (ABNT2).
    PortugueseBrazilian,
    /// `0x14` - Arabic.
    Arabic,
    /// `0x15` - Ukrainian.
    Ukrainian,
    /// `0x16` - Hungarian (ISO).
    Hungarian,
    /// `0x17` - Czech (ISO).
    Czech,
    /// `0x18` - Farsi.
    Farsi,
    /// `0x19` - Russian (ISO).
    RussianIso,
    /// `0x1a` - Bijoy.
    Bijoy,
    /// `0x1b` - Japanese International (JIS).
    JapaneseInternational,
    /// `0x1c` - Korean (ANSI).
    KoreanAnsi,
    /// `0x1d` - German GS-certified QWERTZ (ISO).
    GermanGsCertified,
    /// `0x1e` - Croatian / Slovenian (ISO).
    CroatianSlovenian,
    /// `0x1f` - Czech / Slovak (ISO).
    CzechSlovakian,
    /// `0x20` - Hindi.
    Hindi,
    /// `0x21` - Hebrew.
    Hebrew,
    /// `0x22` - Canadian French (ISO).
    CanadianFrench,
    /// `0x23` - Kazakh.
    Kazakh,
    /// Any future non-zero firmware layout code (`0x24..=0xff`) preserved losslessly.
    Unknown(u8),
}

impl PhysicalKeyboardLayout {
    /// Decodes a raw `0x4540` `getKeyboardLayout` byte.
    ///
    /// Byte `0x00` (`INVALID_LAYOUT`) indicates that the keyboard firmware did
    /// not record a physical layout and maps to `None`.
    #[must_use]
    pub const fn from_raw(code: u8) -> Option<Self> {
        match code {
            0x00 => None,
            0x01 => Some(Self::Us),
            0x02 => Some(Self::International),
            0x03 => Some(Self::Uk),
            0x04 => Some(Self::German),
            0x05 => Some(Self::French),
            0x06 => Some(Self::Russian),
            0x07 => Some(Self::Nordic),
            0x08 => Some(Self::Korean),
            0x09 => Some(Self::Japanese),
            0x0a => Some(Self::Chinese),
            0x0b => Some(Self::Swiss),
            0x0c => Some(Self::Turkish),
            0x0d => Some(Self::Spanish),
            0x0e => Some(Self::Italian),
            0x0f => Some(Self::Thai),
            0x10 => Some(Self::International2),
            0x11 => Some(Self::Belgian),
            0x12 => Some(Self::Portuguese),
            0x13 => Some(Self::PortugueseBrazilian),
            0x14 => Some(Self::Arabic),
            0x15 => Some(Self::Ukrainian),
            0x16 => Some(Self::Hungarian),
            0x17 => Some(Self::Czech),
            0x18 => Some(Self::Farsi),
            0x19 => Some(Self::RussianIso),
            0x1a => Some(Self::Bijoy),
            0x1b => Some(Self::JapaneseInternational),
            0x1c => Some(Self::KoreanAnsi),
            0x1d => Some(Self::GermanGsCertified),
            0x1e => Some(Self::CroatianSlovenian),
            0x1f => Some(Self::CzechSlovakian),
            0x20 => Some(Self::Hindi),
            0x21 => Some(Self::Hebrew),
            0x22 => Some(Self::CanadianFrench),
            0x23 => Some(Self::Kazakh),
            other => Some(Self::Unknown(other)),
        }
    }

    /// Raw non-zero HID++ `0x4540` byte corresponding to this layout.
    #[must_use]
    pub const fn raw_code(self) -> u8 {
        match self {
            Self::Us => 0x01,
            Self::International => 0x02,
            Self::Uk => 0x03,
            Self::German => 0x04,
            Self::French => 0x05,
            Self::Russian => 0x06,
            Self::Nordic => 0x07,
            Self::Korean => 0x08,
            Self::Japanese => 0x09,
            Self::Chinese => 0x0a,
            Self::Swiss => 0x0b,
            Self::Turkish => 0x0c,
            Self::Spanish => 0x0d,
            Self::Italian => 0x0e,
            Self::Thai => 0x0f,
            Self::International2 => 0x10,
            Self::Belgian => 0x11,
            Self::Portuguese => 0x12,
            Self::PortugueseBrazilian => 0x13,
            Self::Arabic => 0x14,
            Self::Ukrainian => 0x15,
            Self::Hungarian => 0x16,
            Self::Czech => 0x17,
            Self::Farsi => 0x18,
            Self::RussianIso => 0x19,
            Self::Bijoy => 0x1a,
            Self::JapaneseInternational => 0x1b,
            Self::KoreanAnsi => 0x1c,
            Self::GermanGsCertified => 0x1d,
            Self::CroatianSlovenian => 0x1e,
            Self::CzechSlovakian => 0x1f,
            Self::Hindi => 0x20,
            Self::Hebrew => 0x21,
            Self::CanadianFrench => 0x22,
            Self::Kazakh => 0x23,
            Self::Unknown(code) => code,
        }
    }

    /// Physical form factor (`ANSI`, `ISO`, `JIS`, or `ABNT2`) when known.
    #[must_use]
    pub const fn form_factor(self) -> Option<PhysicalFormFactor> {
        match self {
            Self::Us
            | Self::Russian
            | Self::Korean
            | Self::Chinese
            | Self::Thai
            | Self::KoreanAnsi => Some(PhysicalFormFactor::Ansi),
            Self::International
            | Self::Uk
            | Self::German
            | Self::French
            | Self::Nordic
            | Self::Swiss
            | Self::Turkish
            | Self::Spanish
            | Self::Italian
            | Self::International2
            | Self::Belgian
            | Self::Portuguese
            | Self::Hungarian
            | Self::Czech
            | Self::RussianIso
            | Self::GermanGsCertified
            | Self::CroatianSlovenian
            | Self::CzechSlovakian
            | Self::CanadianFrench => Some(PhysicalFormFactor::Iso),
            Self::Japanese | Self::JapaneseInternational => Some(PhysicalFormFactor::Jis),
            Self::PortugueseBrazilian => Some(PhysicalFormFactor::Abnt2),
            Self::Arabic
            | Self::Ukrainian
            | Self::Farsi
            | Self::Bijoy
            | Self::Hindi
            | Self::Hebrew
            | Self::Kazakh
            | Self::Unknown(_) => None,
        }
    }

    /// Stable localization catalog key for known layouts, or `None` for
    /// [`Self::Unknown`] (which formats as `Layout 0xNN`).
    #[must_use]
    pub const fn translation_key(self) -> Option<&'static str> {
        match self {
            Self::Us => Some("keyboard.layout_us"),
            Self::International => Some("keyboard.layout_international"),
            Self::Uk => Some("keyboard.layout_uk"),
            Self::German => Some("keyboard.layout_german"),
            Self::French => Some("keyboard.layout_french"),
            Self::Russian => Some("keyboard.layout_russian"),
            Self::Nordic => Some("keyboard.layout_nordic"),
            Self::Korean => Some("keyboard.layout_korean"),
            Self::Japanese => Some("keyboard.layout_japanese"),
            Self::Chinese => Some("keyboard.layout_chinese"),
            Self::Swiss => Some("keyboard.layout_swiss"),
            Self::Turkish => Some("keyboard.layout_turkish"),
            Self::Spanish => Some("keyboard.layout_spanish"),
            Self::Italian => Some("keyboard.layout_italian"),
            Self::Thai => Some("keyboard.layout_thai"),
            Self::International2 => Some("keyboard.layout_international_2"),
            Self::Belgian => Some("keyboard.layout_belgian"),
            Self::Portuguese => Some("keyboard.layout_portuguese"),
            Self::PortugueseBrazilian => Some("keyboard.layout_portuguese_brazilian"),
            Self::Arabic => Some("keyboard.layout_arabic"),
            Self::Ukrainian => Some("keyboard.layout_ukrainian"),
            Self::Hungarian => Some("keyboard.layout_hungarian"),
            Self::Czech => Some("keyboard.layout_czech"),
            Self::Farsi => Some("keyboard.layout_farsi"),
            Self::RussianIso => Some("keyboard.layout_russian_iso"),
            Self::Bijoy => Some("keyboard.layout_bijoy"),
            Self::JapaneseInternational => Some("keyboard.layout_japanese_international"),
            Self::KoreanAnsi => Some("keyboard.layout_korean_ansi"),
            Self::GermanGsCertified => Some("keyboard.layout_german_gs"),
            Self::CroatianSlovenian => Some("keyboard.layout_croatian_slovenian"),
            Self::CzechSlovakian => Some("keyboard.layout_czech_slovakian"),
            Self::Hindi => Some("keyboard.layout_hindi"),
            Self::Hebrew => Some("keyboard.layout_hebrew"),
            Self::CanadianFrench => Some("keyboard.layout_canadian_french"),
            Self::Kazakh => Some("keyboard.layout_kazakh"),
            Self::Unknown(_) => None,
        }
    }

    /// Region-accurate translation key for extended `0x1b04` keycaps whose
    /// physical printed legend differs from US-ANSI (`0x010b` Grave/`^`/`²`,
    /// `0x011e` Backslash/`#`/`*`, and `0x0112` Right Alt/`Alt Gr`).
    ///
    /// Purely visual: bindings continue to address the underlying `0x1b04` CID.
    #[must_use]
    pub const fn regional_cid_translation_key(self, cid: u16) -> Option<&'static str> {
        match (self, cid) {
            (Self::German | Self::GermanGsCertified | Self::Swiss, 0x010b) => {
                Some("keyboard.regional_circumflex_key")
            }
            (Self::German | Self::GermanGsCertified | Self::Swiss | Self::Uk, 0x011e) => {
                Some("keyboard.regional_hash_key")
            }
            (Self::French | Self::Belgian, 0x010b) => {
                Some("keyboard.regional_superscript_two_key")
            }
            (Self::French | Self::Belgian, 0x011e) => Some("keyboard.regional_asterisk_key"),
            (_, 0x0112) => match self.form_factor() {
                Some(PhysicalFormFactor::Iso | PhysicalFormFactor::Abnt2) => {
                    Some("keyboard.regional_alt_gr_key")
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Canonical English label for CLI output and diagnostic reports.
    #[must_use]
    pub fn english_label(self) -> String {
        match self {
            Self::Us => "US English (ANSI)".to_owned(),
            Self::International => "US International (ISO)".to_owned(),
            Self::Uk => "UK English (ISO)".to_owned(),
            Self::German => "German (ISO)".to_owned(),
            Self::French => "French (ISO)".to_owned(),
            Self::Russian => "Russian (ANSI)".to_owned(),
            Self::Nordic => "Nordic (ISO)".to_owned(),
            Self::Korean => "Korean".to_owned(),
            Self::Japanese => "Japanese (JIS)".to_owned(),
            Self::Chinese => "Chinese (ANSI)".to_owned(),
            Self::Swiss => "Swiss (ISO)".to_owned(),
            Self::Turkish => "Turkish (ISO)".to_owned(),
            Self::Spanish => "Spanish (ISO)".to_owned(),
            Self::Italian => "Italian (ISO)".to_owned(),
            Self::Thai => "Thai (ANSI)".to_owned(),
            Self::International2 => "International 2 (ISO)".to_owned(),
            Self::Belgian => "Belgian (ISO)".to_owned(),
            Self::Portuguese => "Portuguese (ISO)".to_owned(),
            Self::PortugueseBrazilian => "Brazilian Portuguese (ABNT2)".to_owned(),
            Self::Arabic => "Arabic".to_owned(),
            Self::Ukrainian => "Ukrainian".to_owned(),
            Self::Hungarian => "Hungarian (ISO)".to_owned(),
            Self::Czech => "Czech (ISO)".to_owned(),
            Self::Farsi => "Farsi".to_owned(),
            Self::RussianIso => "Russian (ISO)".to_owned(),
            Self::Bijoy => "Bijoy".to_owned(),
            Self::JapaneseInternational => "Japanese International (JIS)".to_owned(),
            Self::KoreanAnsi => "Korean (ANSI)".to_owned(),
            Self::GermanGsCertified => "German GS (ISO)".to_owned(),
            Self::CroatianSlovenian => "Croatian / Slovenian (ISO)".to_owned(),
            Self::CzechSlovakian => "Czech / Slovak (ISO)".to_owned(),
            Self::Hindi => "Hindi".to_owned(),
            Self::Hebrew => "Hebrew".to_owned(),
            Self::CanadianFrench => "Canadian French (ISO)".to_owned(),
            Self::Kazakh => "Kazakh".to_owned(),
            Self::Unknown(code) => format!("Layout 0x{code:02x}"),
        }
    }
}

impl fmt::Display for PhysicalKeyboardLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.english_label())
    }
}

#[cfg(test)]
mod tests {
    use super::{PhysicalFormFactor, PhysicalKeyboardLayout};

    #[test]
    fn zero_is_unspecified_and_every_nonzero_byte_roundtrips() {
        assert_eq!(PhysicalKeyboardLayout::from_raw(0x00), None);
        for code in 1u8..=u8::MAX {
            let Some(layout) = PhysicalKeyboardLayout::from_raw(code) else {
                panic!("every non-zero byte maps");
            };
            assert_eq!(layout.raw_code(), code, "code 0x{code:02x} must roundtrip");
            if code <= 0x23 {
                assert!(
                    !matches!(layout, PhysicalKeyboardLayout::Unknown(_)),
                    "0x{code:02x} is a known Logitech layout discriminant"
                );
                assert!(layout.translation_key().is_some());
            } else {
                assert_eq!(layout, PhysicalKeyboardLayout::Unknown(code));
                assert_eq!(layout.translation_key(), None);
            }
        }
    }

    #[test]
    fn mx_mechanical_german_0x04_resolves_iso_and_regional_key_legends() {
        let Some(layout) = PhysicalKeyboardLayout::from_raw(0x04) else {
            panic!("0x04 maps to German");
        };
        assert_eq!(layout, PhysicalKeyboardLayout::German);
        assert_eq!(layout.form_factor(), Some(PhysicalFormFactor::Iso));
        assert_eq!(layout.english_label(), "German (ISO)");
        assert_eq!(
            layout.regional_cid_translation_key(0x010b),
            Some("keyboard.regional_circumflex_key")
        );
        assert_eq!(
            layout.regional_cid_translation_key(0x011e),
            Some("keyboard.regional_hash_key")
        );
        assert_eq!(
            layout.regional_cid_translation_key(0x0112),
            Some("keyboard.regional_alt_gr_key")
        );
        assert_eq!(layout.regional_cid_translation_key(0x010c), None);

        let Some(us) = PhysicalKeyboardLayout::from_raw(0x01) else {
            panic!("0x01 maps to Us");
        };
        assert_eq!(us.form_factor(), Some(PhysicalFormFactor::Ansi));
        assert_eq!(us.regional_cid_translation_key(0x010b), None);
        assert_eq!(us.regional_cid_translation_key(0x011e), None);
        assert_eq!(us.regional_cid_translation_key(0x0112), None);
    }
}
