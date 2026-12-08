//! Shared Windows 11 Fluent 2 styling tokens for transient overlay windows.
//!
//! All greys are constructed through [`openlogi_ui::color::neutral`] to respect
//! the `ui-neutral-owner` repository invariant. Typography stays strictly on
//! Regular (400) and Semibold (600) weights with `Segoe UI Variable` on
//! Windows, avoiding `FontWeight::BOLD` and oversized pill radii.

use gpui::{FontWeight, Hsla, Styled};
use openlogi_ui::color::neutral;

/// Fluent 2 `OverlayCornerRadius` (`8px`) shared by transient overlay cards,
/// indicators, label bubbles, and the Actions Ring center pill.
pub(crate) const OVERLAY_RADIUS: f32 = 8.0;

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
    fn overlay_views_never_use_font_weight_bold() {
        for (name, source) in [
            ("fluent.rs", include_str!("fluent.rs")),
            ("notice.rs", include_str!("notice.rs")),
            ("lock_key.rs", include_str!("lock_key.rs")),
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
}
