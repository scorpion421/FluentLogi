//! Shared Windows 11 Fluent 2 styling tokens for transient overlay windows.
//!
//! All greys are constructed through [`openlogi_ui::color::neutral`] to respect
//! the `ui-neutral-owner` repository invariant. Typography stays strictly on
//! Regular (400) and Semibold (600) weights with `Segoe UI Variable` on
//! Windows, avoiding `FontWeight::BOLD` and oversized pill radii.

use gpui::{BoxShadow, FontWeight, Hsla, Pixels, Size, Styled, point, px};
use openlogi_ui::color::{self, neutral};

pub(crate) use crate::platform::OverlayHighContrast;

/// Fluent 2 `OverlayCornerRadius` (`8px`) shared by transient overlay cards,
/// indicators, label bubbles, and the Actions Ring center pill.
pub(crate) const OVERLAY_RADIUS: f32 = 8.0;
/// Fluent 2 `ControlCornerRadius` (`4px`) for compact pills, badges, and buttons.
pub(crate) const CONTROL_RADIUS: f32 = 4.0;
/// Clear space around elevated overlay cards so Fluent 2 drop shadows never
/// clip against the transparent window edge.
pub(crate) const STACK_INSET: f32 = 12.0;

/// Compact `4px`-tall progress track used by the keyboard-backlight indicator.
pub(crate) const PROGRESS_TRACK_HEIGHT: f32 = 4.0;
/// `2px` corner radius matching [`PROGRESS_TRACK_HEIGHT`].
pub(crate) const PROGRESS_TRACK_RADIUS: f32 = 2.0;

/// Fluent 2 Dark Charcoal surface (`#2C2C2C`) at 95% opacity.
pub(crate) const SURFACE_DARK: Hsla = neutral(44.0 / 255.0, 0.95);
/// Fluent 2 Light elevated surface (`#FFFFFF`) at 95% opacity.
pub(crate) const SURFACE_LIGHT: Hsla = neutral(1.0, 0.95);

/// Crisp `1px` hairline border (`rgba(255, 255, 255, 0.08)`) for dark overlays.
pub(crate) const BORDER_DARK: Hsla = neutral(1.0, 0.08);
/// Crisp `1px` hairline border (`rgba(0, 0, 0, 0.08)`) for light overlays.
pub(crate) const BORDER_LIGHT: Hsla = neutral(0.0, 0.08);

/// Primary text (`#FFFFFF`) on dark Fluent surfaces.
pub(crate) const TEXT_PRIMARY_DARK: Hsla = neutral(1.0, 1.0);
/// Secondary text (`#CFCFCF`) on dark Fluent surfaces.
pub(crate) const TEXT_SECONDARY_DARK: Hsla = neutral(207.0 / 255.0, 1.0);
/// Primary text (`#1A1A1A`) on light Fluent surfaces.
pub(crate) const TEXT_PRIMARY_LIGHT: Hsla = neutral(26.0 / 255.0, 1.0);
/// Secondary text (`#606060`) on light Fluent surfaces.
pub(crate) const TEXT_SECONDARY_LIGHT: Hsla = neutral(96.0 / 255.0, 1.0);

fn opacity_factor(opacity_percent: u8) -> f32 {
    f32::from(opacity_percent.clamp(
        openlogi_core::config::HudOverlaySettings::MIN_OPACITY_PERCENT,
        openlogi_core::config::HudOverlaySettings::MAX_OPACITY_PERCENT,
    )) / 100.0
}

/// Text and glyph alpha multiplier paired with [`surface_dark`] so low-opacity
/// HUD overlays soften harmoniously while staying legible.
#[must_use]
pub(crate) fn content_alpha(opacity_percent: u8) -> f32 {
    (0.55 + 0.45 * opacity_factor(opacity_percent)).clamp(0.65, 1.0)
}

/// Fluent 2 Dark Charcoal surface (`#2C2C2C`) scaled to `opacity_percent`.
#[must_use]
pub(crate) fn surface_dark(opacity_percent: u8) -> Hsla {
    neutral(44.0 / 255.0, opacity_factor(opacity_percent))
}

/// Hairline border scaled smoothly with `opacity_percent`.
#[must_use]
pub(crate) fn border_dark(opacity_percent: u8) -> Hsla {
    let a = opacity_factor(opacity_percent);
    neutral(1.0, 0.08 * (0.4 + 0.6 * a))
}

/// Primary dark-surface text (`#FFFFFF`) softened gently at lower opacities.
#[must_use]
pub(crate) fn text_primary_dark(opacity_percent: u8) -> Hsla {
    neutral(1.0, content_alpha(opacity_percent))
}

/// Secondary dark-surface text (`#CFCFCF`) softened gently at lower opacities.
#[must_use]
pub(crate) fn text_secondary_dark(opacity_percent: u8) -> Hsla {
    neutral(207.0 / 255.0, content_alpha(opacity_percent))
}

/// Subtle translucent progress track fill scaled with `opacity_percent`.
#[must_use]
pub(crate) fn progress_track_dark(opacity_percent: u8) -> Hsla {
    neutral(1.0, 0.16 * opacity_factor(opacity_percent))
}

/// Expand a logical card `size` by [`STACK_INSET`] on all four sides to leave
/// room for [`card_shadow`].
#[must_use]
pub(crate) fn with_shadow_inset(size: Size<Pixels>) -> Size<Pixels> {
    Size::new(
        px(size.width.as_f32() + 2.0 * STACK_INSET),
        px(size.height.as_f32() + 2.0 * STACK_INSET),
    )
}

/// Active Windows High-Contrast palette, or `None` when High Contrast is off.
#[must_use]
pub(crate) fn high_contrast() -> Option<OverlayHighContrast> {
    crate::platform::query_high_contrast()
}

/// Fluent 2 elevated overlay surface (`#2C2C2C` dark / `#FFFFFF` light) scaled
/// to `opacity_percent`, or opaque `COLOR_WINDOW` in High Contrast.
#[must_use]
pub(crate) fn surface_for(dark: bool, opacity_percent: u8) -> Hsla {
    surface_with_hc(dark, opacity_percent, high_contrast())
}

fn surface_with_hc(dark: bool, opacity_percent: u8, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla { a: 1.0, ..hc.window };
    }
    if dark {
        surface_dark(opacity_percent)
    } else {
        neutral(1.0, opacity_factor(opacity_percent))
    }
}

/// Crisp `1px` hairline border for dark or light overlay surfaces, scaled with
/// `opacity_percent`, or solid `COLOR_WINDOWTEXT` in High Contrast.
#[must_use]
pub(crate) fn border_for(dark: bool, opacity_percent: u8) -> Hsla {
    border_with_hc(dark, opacity_percent, high_contrast())
}

fn border_with_hc(dark: bool, opacity_percent: u8, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.window_text
        };
    }
    if dark {
        border_dark(opacity_percent)
    } else {
        let a = opacity_factor(opacity_percent);
        neutral(0.0, 0.08 * (0.4 + 0.6 * a))
    }
}

/// Primary text (`#FFFFFF` dark / `#1A1A1A` light) softened at lower opacities,
/// or opaque `COLOR_WINDOWTEXT` in High Contrast.
#[must_use]
pub(crate) fn text_primary_for(dark: bool, opacity_percent: u8) -> Hsla {
    text_primary_with_hc(dark, opacity_percent, high_contrast())
}

fn text_primary_with_hc(dark: bool, opacity_percent: u8, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.window_text
        };
    }
    if dark {
        text_primary_dark(opacity_percent)
    } else {
        neutral(TEXT_PRIMARY_LIGHT.l, content_alpha(opacity_percent))
    }
}

/// Secondary text (`#CFCFCF` dark / `#606060` light) softened at lower opacities,
/// or opaque `COLOR_BTNTEXT` in High Contrast.
#[must_use]
pub(crate) fn text_secondary_for(dark: bool, opacity_percent: u8) -> Hsla {
    text_secondary_with_hc(dark, opacity_percent, high_contrast())
}

fn text_secondary_with_hc(
    dark: bool,
    opacity_percent: u8,
    hc: Option<OverlayHighContrast>,
) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.btn_text
        };
    }
    if dark {
        text_secondary_dark(opacity_percent)
    } else {
        neutral(TEXT_SECONDARY_LIGHT.l, content_alpha(opacity_percent))
    }
}

/// Fluent 2 disabled text (`0.36` alpha white in dark / `0.36` alpha black in
/// light), or `COLOR_GRAYTEXT` in High Contrast.
#[must_use]
pub(crate) fn text_disabled_for(dark: bool) -> Hsla {
    text_disabled_with_hc(dark, high_contrast())
}

fn text_disabled_with_hc(dark: bool, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.gray_text
        };
    }
    if dark {
        neutral(1.0, 0.36)
    } else {
        neutral(0.0, 0.36)
    }
}

/// Accessible Fluent 2 accent color (`accent_at_lightness(0.68)` ~6.9:1 on dark
/// `#2C2C2C`, `#005FB8` on light `#FFFFFF`, or `COLOR_HIGHLIGHT` in High Contrast).
#[must_use]
pub(crate) fn accent_for(dark: bool, opacity_percent: u8) -> Hsla {
    accent_with_hc(dark, opacity_percent, high_contrast())
}

fn accent_with_hc(dark: bool, opacity_percent: u8, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.highlight
        };
    }
    let base = if dark {
        color::accent_at_lightness(0.68)
    } else {
        color::accent()
    };
    Hsla {
        a: content_alpha(opacity_percent),
        ..base
    }
}

/// Accessible muted glyph color (`neutral(0.60, a)` in dark, `neutral(0.42, a)`
/// >= 4.5:1 on `#FFFFFF` in light, or `COLOR_GRAYTEXT` in High Contrast).
#[must_use]
pub(crate) fn inactive_glyph_for(dark: bool, opacity_percent: u8) -> Hsla {
    inactive_glyph_with_hc(dark, opacity_percent, high_contrast())
}

fn inactive_glyph_with_hc(
    dark: bool,
    opacity_percent: u8,
    hc: Option<OverlayHighContrast>,
) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.gray_text
        };
    }
    let alpha = content_alpha(opacity_percent);
    if dark {
        neutral(0.60, alpha)
    } else {
        neutral(0.42, alpha)
    }
}

/// Subtle progress track fill for dark or light overlay cards, or
/// `COLOR_GRAYTEXT` in High Contrast.
#[must_use]
pub(crate) fn progress_track_for(dark: bool, opacity_percent: u8) -> Hsla {
    progress_track_with_hc(dark, opacity_percent, high_contrast())
}

fn progress_track_with_hc(
    dark: bool,
    opacity_percent: u8,
    hc: Option<OverlayHighContrast>,
) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.gray_text
        };
    }
    if dark {
        progress_track_dark(opacity_percent)
    } else {
        neutral(0.0, 0.14 * opacity_factor(opacity_percent))
    }
}

/// Subtle Fluent 2 elevation shadow sized to fit inside [`STACK_INSET`], empty
/// in High Contrast mode.
#[must_use]
pub(crate) fn card_shadow(dark: bool) -> Vec<BoxShadow> {
    card_shadow_with_hc(dark, high_contrast())
}

fn card_shadow_with_hc(dark: bool, hc: Option<OverlayHighContrast>) -> Vec<BoxShadow> {
    if hc.is_some() {
        return Vec::new();
    }
    vec![BoxShadow {
        color: neutral(0.0, if dark { 0.36 } else { 0.16 }),
        offset: point(px(0.0), px(2.0)),
        blur_radius: px(10.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// Fluent 2 subtle hover fill for interactive menu rows, or `COLOR_HIGHLIGHT`
/// in High Contrast.
#[must_use]
pub(crate) fn row_hover_for(dark: bool) -> Hsla {
    row_hover_with_hc(dark, high_contrast())
}

fn row_hover_with_hc(dark: bool, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.highlight
        };
    }
    if dark {
        neutral(1.0, 0.06)
    } else {
        neutral(0.0, 0.04)
    }
}

/// Fluent 2 `1px` hairline divider stroke for dark or light surfaces, or
/// `COLOR_WINDOWTEXT` in High Contrast.
#[must_use]
pub(crate) fn separator_for(dark: bool) -> Hsla {
    separator_with_hc(dark, high_contrast())
}

fn separator_with_hc(dark: bool, hc: Option<OverlayHighContrast>) -> Hsla {
    if let Some(hc) = hc {
        return Hsla {
            a: 1.0,
            ..hc.window_text
        };
    }
    if dark {
        neutral(1.0, 0.08)
    } else {
        neutral(0.0, 0.08)
    }
}

/// Windows 11 system UI font family for overlay surfaces.
#[cfg_attr(
    not(any(target_os = "windows", test)),
    expect(
        dead_code,
        reason = "applied only on Windows targets and verified in tests"
    )
)]
pub(crate) const WINDOWS_FONT_FAMILY: &str = "Segoe UI Variable";

/// Fluent 2 heading/label weight (Semibold 600, never Bold 700).
pub(crate) const TITLE_WEIGHT: FontWeight = FontWeight::SEMIBOLD;
/// Fluent 2 body/caption weight (Regular 400).
pub(crate) const BODY_WEIGHT: FontWeight = FontWeight::NORMAL;

/// Look up `key` in external user-editable `locales/*.toml` overrides before
/// falling back to the compiled-in `rust_i18n` catalog.
#[must_use]
pub(crate) fn tr_overlay(key: &str) -> String {
    tr_overlay_with(key, &[])
}

/// Look up `key` with `%{name}` placeholder substitutions in external
/// `locales/*.toml` overrides before falling back to the compiled-in catalog.
#[must_use]
pub(crate) fn tr_overlay_with(key: &str, vars: &[(&str, &str)]) -> String {
    openlogi_core::locale::lookup(key, vars)
        .unwrap_or_else(|| openlogi_core::locale::interpolate(&rust_i18n::t!(key), vars))
}

/// Apply the Fluent 2 overlay font family on Windows while preserving native
/// system fonts on macOS and Linux.
pub(crate) fn apply_overlay_font<E: Styled>(element: E) -> E {
    #[cfg(target_os = "windows")]
    {
        element.font_family(WINDOWS_FONT_FAMILY)
    }
    #[cfg(not(target_os = "windows"))]
    {
        element
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_geometry_uses_fluent_8px_radius_and_4px_progress_track() {
        assert_eq!(OVERLAY_RADIUS, 8.0);
        const {
            assert!(
                OVERLAY_RADIUS < 16.0,
                "overlay surfaces must never use pill radii"
            );
        }
        assert_eq!(PROGRESS_TRACK_HEIGHT, 4.0);
        assert_eq!(PROGRESS_TRACK_RADIUS, 2.0);
    }

    #[test]
    fn overlay_surface_and_text_tokens_match_fluent_dark_charcoal_palette() {
        assert!((SURFACE_DARK.l - (44.0 / 255.0)).abs() < f32::EPSILON);
        assert!((SURFACE_DARK.a - 0.95).abs() < f32::EPSILON);
        assert!((BORDER_DARK.l - 1.0).abs() < f32::EPSILON);
        assert!((BORDER_DARK.a - 0.08).abs() < f32::EPSILON);
        assert!((TEXT_PRIMARY_DARK.l - 1.0).abs() < f32::EPSILON);
        assert!((TEXT_PRIMARY_DARK.a - 1.0).abs() < f32::EPSILON);
        assert!((TEXT_SECONDARY_DARK.l - (207.0 / 255.0)).abs() < f32::EPSILON);
        assert!((TEXT_SECONDARY_DARK.a - 1.0).abs() < f32::EPSILON);
        assert!((SURFACE_LIGHT.l - 1.0).abs() < f32::EPSILON);
        assert!((BORDER_LIGHT.l - 0.0).abs() < f32::EPSILON);
        assert!((BORDER_LIGHT.a - 0.08).abs() < f32::EPSILON);
        assert!((TEXT_PRIMARY_LIGHT.l - (26.0 / 255.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn overlay_typography_uses_regular_and_semibold_without_bold() {
        assert_eq!(WINDOWS_FONT_FAMILY, "Segoe UI Variable");
        assert_eq!(TITLE_WEIGHT, FontWeight::SEMIBOLD);
        assert_eq!(BODY_WEIGHT, FontWeight::NORMAL);
        assert_ne!(TITLE_WEIGHT, FontWeight::BOLD);
        assert_ne!(BODY_WEIGHT, FontWeight::BOLD);
    }

    #[test]
    fn opacity_scaled_overlay_tokens_clamp_and_track_alpha() {
        assert!((surface_dark(95).a - 0.95).abs() < 1e-6);
        assert!((surface_dark(100).a - 1.0).abs() < 1e-6);
        assert!((surface_dark(10).a - 0.30).abs() < 1e-6);
        assert!(text_primary_dark(30).a >= 0.65);
        assert!(text_primary_dark(100).a >= 0.99);
        assert!(border_dark(30).a < border_dark(100).a);
    }

    #[test]
    fn light_and_dark_surface_helpers_stay_achromatic_and_legible() {
        assert!((surface_for(true, 95).l - SURFACE_DARK.l).abs() < 1e-6);
        assert!((surface_for(false, 95).l - SURFACE_LIGHT.l).abs() < 1e-6);
        assert!((text_primary_for(false, 100).l - TEXT_PRIMARY_LIGHT.l).abs() < 1e-6);
        assert!((text_secondary_for(false, 100).l - TEXT_SECONDARY_LIGHT.l).abs() < 1e-6);
        assert!(row_hover_for(true).a > 0.0 && row_hover_for(false).a > 0.0);
        assert!(separator_for(true).a > 0.0 && separator_for(false).a > 0.0);
    }

    #[test]
    fn accent_inactive_disabled_track_and_shadow_helpers_adapt_to_theme_and_high_contrast() {
        let dark_accent = accent_with_hc(true, 100, None);
        let light_accent = accent_with_hc(false, 100, None);
        assert!((dark_accent.l - 0.68).abs() < 1e-5);
        assert!((light_accent.l - color::accent().l).abs() < 1e-5);
        assert!(dark_accent.l > light_accent.l);

        let dark_inactive = inactive_glyph_with_hc(true, 100, None);
        let light_inactive = inactive_glyph_with_hc(false, 100, None);
        assert!((dark_inactive.l - 0.60).abs() < 1e-5);
        assert!((light_inactive.l - 0.42).abs() < 1e-5);

        assert!((text_disabled_with_hc(true, None).a - 0.36).abs() < 1e-5);
        assert!((text_disabled_with_hc(false, None).a - 0.36).abs() < 1e-5);
        assert!(progress_track_with_hc(false, 95, None).a > 0.0);
        assert_eq!(card_shadow_with_hc(true, None).len(), 1);
        assert_eq!(card_shadow_with_hc(false, None).len(), 1);

        let hc = OverlayHighContrast {
            window: gpui::rgb(0x0000_0000).into(),
            window_text: gpui::rgb(0x00FF_FFFF).into(),
            gray_text: gpui::rgb(0x003F_F23F).into(),
            highlight: gpui::rgb(0x001A_EBFF).into(),
            highlight_text: gpui::rgb(0x0000_0000).into(),
            btn_text: gpui::rgb(0x00FF_FF00).into(),
        };
        assert!((surface_with_hc(true, 40, Some(hc)).a - 1.0).abs() < 1e-6);
        assert_eq!(surface_with_hc(false, 40, Some(hc)), hc.window);
        assert_eq!(border_with_hc(true, 40, Some(hc)), hc.window_text);
        assert_eq!(text_primary_with_hc(false, 40, Some(hc)), hc.window_text);
        assert_eq!(text_secondary_with_hc(true, 40, Some(hc)), hc.btn_text);
        assert_eq!(text_disabled_with_hc(true, Some(hc)), hc.gray_text);
        assert_eq!(accent_with_hc(true, 40, Some(hc)), hc.highlight);
        assert_eq!(inactive_glyph_with_hc(false, 40, Some(hc)), hc.gray_text);
        assert_eq!(row_hover_with_hc(true, Some(hc)), hc.highlight);
        assert_eq!(separator_with_hc(false, Some(hc)), hc.window_text);
        assert!(card_shadow_with_hc(true, Some(hc)).is_empty());
    }

    #[test]
    fn overlay_views_never_use_font_weight_bold() {
        for (name, source) in [
            ("fluent.rs", include_str!("fluent.rs")),
            ("notice.rs", include_str!("notice.rs")),
            ("lock_key.rs", include_str!("lock_key.rs")),
            ("smooth_scroll.rs", include_str!("smooth_scroll.rs")),
            ("status_toast.rs", include_str!("status_toast.rs")),
            ("dpi_scrub.rs", include_str!("dpi_scrub.rs")),
            ("crown_hud.rs", include_str!("crown_hud.rs")),
            ("flow_edge_flash.rs", include_str!("flow_edge_flash.rs")),
            ("tray_flyout.rs", include_str!("tray_flyout.rs")),
            ("backlight.rs", include_str!("backlight.rs")),
            ("ring.rs", include_str!("ring.rs")),
        ] {
            let code_before_tests = source.split("#[cfg(test)]").next().unwrap_or(source);
            let uses_bold = code_before_tests.lines().any(|line| {
                let trimmed = line.trim_start();
                !trimmed.starts_with("//") && trimmed.contains("FontWeight::BOLD")
            });
            assert!(!uses_bold, "{name} must not use FontWeight::BOLD");
        }
    }

    #[test]
    fn tr_overlay_resolves_catalog_keys_in_active_locale() {
        let _lock = crate::tests::LOCALE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        openlogi_core::locale::activate(Some("de"));
        let de_backlight = tr_overlay("device.backlight");
        let de_ambient = tr_overlay("classic_gems.backlight_off_ambient");
        openlogi_core::locale::activate(Some("en"));
        let en_backlight = tr_overlay("device.backlight");
        let en_ambient = tr_overlay("classic_gems.backlight_off_ambient");

        assert_ne!(en_backlight, "device.backlight");
        assert_ne!(de_backlight, "device.backlight");
        assert_ne!(de_backlight, en_backlight);
        assert_ne!(en_ambient, "classic_gems.backlight_off_ambient");
        assert_ne!(de_ambient, en_ambient);
        let pct = tr_overlay_with("classic_secrets.pointer_speed_unit_percent", &[("value", "65")]);
        assert!(pct.contains("65"), "interpolated speed label missing value: {pct}");
        assert!(!pct.contains("%{value}"), "unreplaced placeholder in {pct}");
    }
}
