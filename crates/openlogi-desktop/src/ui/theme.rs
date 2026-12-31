//! FluentLogi UI theme, Fluent 2 typography, dual focus ring, and shared sizes.
//!
//! Two layers:
//!
//! - **Brand / status** colors are fixed `u32` constants. They are saturated
//!   enough to read on both light and dark backgrounds, so they stay crisp across
//!   OS appearances (the FluentLogi accent blue, the connectivity dots).
//! - **Surface / text** colors flip with the appearance and live in
//!   [`Palette`], chosen by [`palette`] from the active gpui-component theme
//!   mode (plus Windows DWM System Accent and High Contrast overrides when active).

use std::sync::OnceLock;

use gpui::{
    App, BoxShadow, FontWeight, Global, Hsla, Pixels, Rems, Rgba, SharedString,
    StatefulInteractiveElement, Styled, Window, px, rems, rgb,
};
use gpui_kit::component::{
    ActiveTheme as _, Theme, ThemeMode, ThemeRegistry, scroll::ScrollbarMode,
};
use openlogi_core::config::{Appearance, UiScale};

use crate::platform::windows_fluent::{WindowsSystemStyle, derive_fluent_accent, window_has_mica};
use crate::state::AppState;

use super::spacing::DynamicSpacing;

// The brand accent lives in `openlogi-ui` so the overlay paints the same blue
// this app does - it cannot depend on this crate, and a local copy is how the
// ring ended up with a blue of its own. Re-exported so screens keep reading it
// off `theme::`, beside the status hues and the appearance-derived [`Palette`].
pub use openlogi_ui::color::accent;

/// Status colors for the connectivity readouts. Fixed like the accent, while the
/// overlay draws no status, so they stay with the desktop app.
pub const STATUS_CONNECTED: u32 = 0x0022_c55e;
pub const STATUS_CONNECTING: u32 = 0x00ea_b308;
pub const STATUS_OFFLINE: u32 = 0x006b_7280;
/// Ring color for a device the user disabled ("Manage this device" off).
#[cfg(test)]
pub const STATUS_DISABLED: u32 = 0x00ef_4444;

/// Sizes that several components need to agree on (strict 4px Fluent 2 grid).
pub const HEADER_H: f32 = 48.;
pub const FOOTER_H: f32 = 40.;
pub const NAV_RAIL_W: f32 = 220.;
pub const DETAIL_RAIL_W: f32 = 168.;
/// Minimum interactive hit height of standalone form controls on the 4px grid:
/// buttons, text inputs, selects, and tabs (`32px`).
pub const CONTROL_H: f32 = 32.;
/// Secondary compact height for nested micro-controls inside cards, chips, and
/// tracks (`24px`, strict 4px grid).
pub const COMPACT_CONTROL_H: f32 = 24.;

/// Fluent 2 semantic corner-radius bounds.
///
/// - `DEFAULT_CONTROL_RADIUS` (`4px`): `ControlCornerRadius` for buttons, inputs,
///   selects, list rows, and segmented items.
/// - `DEFAULT_CARD_RADIUS` (`8px`): `OverlayCornerRadius` for cards, panels,
///   dialogs, and menus.
/// - `MAX_CARD_RADIUS` (`12px`, strictly `< 16px`): caps any user `ui_radius`
///   preference or third-party theme so cards never become oversized pills.
pub const DEFAULT_CONTROL_RADIUS: f32 = 4.;
pub const DEFAULT_CARD_RADIUS: f32 = 8.;
pub const MAX_CONTROL_RADIUS: f32 = 8.;
pub const MAX_CARD_RADIUS: f32 = 12.;

const BASE_REM_SIZE: f32 = 16.;

/// Tracks whether a Windows High Contrast theme is currently applied on this
/// GPUI [`App`] context, isolated per app/test instance.
#[derive(Clone, Copy, Debug, Default)]
struct HighContrastState(bool);

impl Global for HighContrastState {}

/// Platform monospace font family reserved for paths, IDs, endpoints, and logs.
#[must_use]
pub const fn mono_font_family() -> &'static str {
    if cfg!(target_os = "windows") {
        "Cascadia Mono"
    } else {
        "monospace"
    }
}

fn select_windows_ui_font(installed: &[String]) -> &'static str {
    if installed.is_empty() {
        return "Segoe UI";
    }
    for candidate in ["Segoe UI Variable", "Segoe UI Variable Text", "Segoe UI"] {
        if installed.iter().any(|name| name == candidate) {
            return candidate;
        }
    }
    ".SystemUIFont"
}

fn select_windows_mono_font(installed: &[String]) -> &'static str {
    let preferred = mono_font_family();
    if installed.is_empty() {
        return preferred;
    }
    for candidate in [preferred, "Consolas", "Courier New"] {
        if installed.iter().any(|name| name == candidate) {
            return candidate;
        }
    }
    ".SystemUIFont"
}

fn cached_installed_fonts(cx: &App) -> Vec<String> {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    let probe = cx.text_system().all_font_names();
    if probe.is_empty() {
        // Headless `NoopTextSystem` reports an empty font list; avoid caching
        // that empty vector across tests that use real fonts.
        return probe;
    }
    FONTS.get_or_init(|| probe).clone()
}

/// Preferred UI font family for the host OS (`Segoe UI Variable` on Windows 11,
/// falling back cleanly to `Segoe UI` on Windows 10).
#[must_use]
pub fn ui_font_family(cx: &App) -> SharedString {
    if cfg!(target_os = "windows") {
        let installed = cached_installed_fonts(cx);
        SharedString::new_static(select_windows_ui_font(&installed))
    } else {
        cx.theme().font_family.clone()
    }
}

#[cfg(not(target_os = "windows"))]
fn resolved_non_windows_mono_font() -> &'static str {
    mono_font_family()
}

#[cfg(target_os = "windows")]
fn resolved_windows_mono_font(cx: &App) -> SharedString {
    let installed = cached_installed_fonts(cx);
    SharedString::new_static(select_windows_mono_font(&installed))
}

/// Maximum-width scale for detail-tab content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentWidth {
    /// Compact explanatory copy and empty-state text (440 px at 100%).
    Narrow,
    /// A single compact settings card (560 px at 100%).
    Small,
    /// A wider single panel (680 px at 100%).
    Medium,
    /// A two-column settings layout (920 px at 100%).
    Large,
    /// A device visual beside its controls (980 px at 100%).
    ExtraLarge,
    /// The widest workspace layout (1040 px at 100%).
    DoubleExtraLarge,
}

impl ContentWidth {
    /// Resolve this semantic width in scalable rem units.
    #[must_use]
    pub const fn rems(self) -> Rems {
        match self {
            Self::Narrow => rems(27.5),
            Self::Small => rems(35.),
            Self::Medium => rems(42.5),
            Self::Large => rems(57.5),
            Self::ExtraLarge => rems(61.25),
            Self::DoubleExtraLarge => rems(65.),
        }
    }
}

/// Semantic spacing tokens on the 4px Fluent 2 grid.
pub const SCREEN_PAD: DynamicSpacing = DynamicSpacing::Base20;
pub const CARD_PAD: DynamicSpacing = DynamicSpacing::Base16;
pub const CARD_GAP: DynamicSpacing = DynamicSpacing::Base12;

/// WCAG / Fluent 2 minimum contrast for normal body and caption text (`4.5:1`).
const MIN_TEXT_CONTRAST: f32 = 4.5;

/// WCAG / Fluent 2 minimum contrast for non-text indicators and focus rings (`3.0:1`).
const MIN_NON_TEXT_CONTRAST: f32 = 3.;

/// Chroma below which a theme's `primary` is a neutral rather than a chromatic
/// accent that can mark selection.
const MIN_ACCENT_CHROMA: f32 = 0.15;

/// Responsive bounds for a device card in the Home grid.
pub const GALLERY_CARD_MIN_W: Rems = rems(14.75);
pub const GALLERY_CARD_MAX_W: Rems = rems(25.3125);
pub const GALLERY_PHOTO_H: f32 = 196.;

/// Appearance-dependent surface, text, accent, and geometry tokens for bespoke
/// desktop surfaces. Resolved per render via [`palette`].
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// Opaque window and page background (`#F3F3F3` Light / `#202020` Dark).
    pub page: Hsla,
    /// Elevated card and panel surface (`#FFFFFF` Light / `#2C2C2C` Dark).
    pub panel: Hsla,
    /// Resting fill for bespoke interactive controls.
    pub control: Hsla,
    /// Hover fill for bespoke interactive controls.
    pub control_hover: Hsla,
    /// Pressed fill for bespoke interactive controls.
    pub control_active: Hsla,
    /// Muted, non-interactive fill for tracks and disabled illustrations.
    pub muted: Hsla,
    /// Crisp 1px hairline border between cards, controls, and canvas.
    pub border: Hsla,
    /// Primary foreground text (`#1A1A1A` Light / `#FFFFFF` Dark).
    pub text_primary: Hsla,
    /// Secondary labels and metadata (`#5C5C5C` Light / `#CFCFCF` Dark).
    pub text_muted: Hsla,
    /// Active theme / Windows DWM / High Contrast accent color.
    pub accent: Hsla,
    /// Corner radius for cards, panels, dialogs, and popovers (`8px` default,
    /// strictly capped `< 16px`).
    pub card_radius: Pixels,
    /// Corner radius for buttons, inputs, rows, and chips (`4px` default).
    pub control_radius: Pixels,
    /// Keyboard focus outer stroke token; see [`FocusRingStyle::focus_ring`].
    pub ring: Hsla,
    /// Accent text color adjusted to clear `4.5:1` on both `page` and `panel`.
    pub text_accent: Hsla,
    /// Error and critical status color adjusted to clear `4.5:1` on `page`/`panel`
    /// and `3.0:1` on `muted` tracks (or High Contrast highlight when active).
    pub text_danger: Hsla,
    /// Success status color adjusted to clear `4.5:1` on `page`/`panel` and
    /// `3.0:1` on `muted` tracks (or High Contrast highlight when active).
    pub status_success: Hsla,
    /// Caution/warning status color adjusted to clear `4.5:1` on `page`/`panel`
    /// and `3.0:1` on `muted` tracks (or High Contrast highlight when active).
    pub status_warning: Hsla,
    /// Whether Windows High Contrast mode is currently active.
    pub is_high_contrast: bool,
}

/// Active UI font family currently installed on the global [`Theme`].
#[must_use]
pub fn active_ui_font(cx: &App) -> SharedString {
    cx.theme().font_family.clone()
}

/// Root window canvas background: transparent when native Windows 11 DWM Mica
/// is active behind `window` so the Mica backdrop tints the window frame and
/// navigation layer, falling back to solid `pal.page` (`#F3F3F3` / `#202020`)
/// whenever opaque or in headless GPUI tests.
#[must_use]
pub fn window_canvas_bg(window: &Window, pal: Palette) -> Hsla {
    if window_has_mica(window) {
        gpui::transparent_black()
    } else {
        pal.page
    }
}

fn contrast_ratio(foreground: Hsla, background: Hsla) -> f32 {
    fn luminance(color: Rgba) -> f32 {
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    let background = background.to_rgb();
    let foreground = background.blend(foreground.to_rgb());
    let (lighter, darker) = {
        let foreground = luminance(foreground);
        let background = luminance(background);
        if foreground > background {
            (foreground, background)
        } else {
            (background, foreground)
        }
    };
    (lighter + 0.05) / (darker + 0.05)
}

fn minimum_surface_contrast(color: Hsla, background: Hsla, surface: Hsla) -> f32 {
    contrast_ratio(color, background).min(contrast_ratio(color, surface))
}

fn accessible_muted_text(muted: Hsla, foreground: Hsla, background: Hsla, surface: Hsla) -> Hsla {
    if minimum_surface_contrast(muted, background, surface) >= MIN_TEXT_CONTRAST {
        return muted;
    }

    let softened = foreground.opacity(0.6);
    if minimum_surface_contrast(softened, background, surface) >= MIN_TEXT_CONTRAST {
        return softened;
    }

    [foreground, Hsla::black(), Hsla::white()]
        .into_iter()
        .max_by(|a, b| {
            minimum_surface_contrast(*a, background, surface)
                .total_cmp(&minimum_surface_contrast(*b, background, surface))
        })
        .unwrap_or(foreground)
}

/// `color` with its hue and saturation kept and its lightness moved away from
/// `background` until it meets [`MIN_TEXT_CONTRAST`] on both surfaces.
fn legible_tint(color: Hsla, background: Hsla, surface: Hsla) -> Hsla {
    let step = if background.l > 0.5 { -0.02 } else { 0.02 };
    let mut tint = color;
    while minimum_surface_contrast(tint, background, surface) < MIN_TEXT_CONTRAST
        && (0.0..=1.0).contains(&(tint.l + step))
    {
        tint.l += step;
    }
    tint
}

/// `color` with its hue and saturation kept and its lightness moved away from
/// `background` until it meets [`MIN_TEXT_CONTRAST`] on `background`/`surface`
/// and [`MIN_NON_TEXT_CONTRAST`] on `muted` tracks (such as battery bars).
fn legible_status_tint(color: Hsla, background: Hsla, surface: Hsla, muted: Hsla) -> Hsla {
    let step = if background.l > 0.5 { -0.02 } else { 0.02 };
    let mut tint = color;
    while (minimum_surface_contrast(tint, background, surface) < MIN_TEXT_CONTRAST
        || contrast_ratio(tint, muted) < MIN_NON_TEXT_CONTRAST)
        && (0.0..=1.0).contains(&(tint.l + step))
    {
        tint.l += step;
    }
    tint
}

fn color_chroma(color: Hsla) -> f32 {
    (1. - (2. * color.l - 1.).abs()) * color.s
}

/// Repair the contrast the active theme leaves too low.
fn normalize_theme_contrast(theme: &mut Theme) {
    normalize_theme_text_contrast(theme);
    normalize_theme_accent(theme, false);
}

fn normalize_theme_text_contrast(theme: &mut Theme) {
    theme.muted_foreground = accessible_muted_text(
        theme.muted_foreground,
        theme.foreground,
        theme.background,
        theme.group_box,
    );
}

/// Ensure `theme.accent` stands out at `>= 3.0:1` against `secondary` and
/// `background` while keeping `accent_foreground` at `>= 4.5:1`. When
/// `realign_to_primary` is `true` (e.g. after applying a live Windows DWM
/// `AccentColor` to `theme.primary`), `accent` is re-derived along `primary`'s
/// hue even if the JSON fallback accent already stood out.
fn normalize_theme_accent(theme: &mut Theme, realign_to_primary: bool) {
    let stands_out = |fill: Hsla| {
        contrast_ratio(fill, theme.secondary).min(contrast_ratio(fill, theme.background))
            >= MIN_NON_TEXT_CONTRAST
    };
    if !realign_to_primary && stands_out(theme.accent) {
        return;
    }

    let primary = theme.primary;
    let base = if color_chroma(primary) >= MIN_ACCENT_CHROMA {
        primary
    } else {
        accent()
    };
    let row_contrast = |fill: Hsla| contrast_ratio(theme.foreground, fill).min(MIN_TEXT_CONTRAST);
    let text_contrast = contrast_ratio(theme.foreground, theme.background);
    let distance = |fill: Hsla| (fill.l - base.l).abs();
    let Some(fill) = (0..=1000u16)
        .map(|step| Hsla {
            l: f32::from(step) / 1000.,
            a: 1.,
            ..base
        })
        .filter(|fill| {
            stands_out(*fill) && contrast_ratio(*fill, theme.background) <= text_contrast
        })
        .max_by(|a, b| {
            row_contrast(*a)
                .total_cmp(&row_contrast(*b))
                .then_with(|| distance(*b).total_cmp(&distance(*a)))
        })
    else {
        return;
    };

    theme.accent_foreground = [
        theme.accent_foreground,
        theme.primary_foreground,
        Hsla::white(),
    ]
    .into_iter()
    .find(|label| contrast_ratio(*label, fill) >= MIN_TEXT_CONTRAST)
    .unwrap_or(Hsla::black());
    theme.accent = fill;
    theme.tokens.accent = fill.into();
}

/// Apply Windows High Contrast colors or live DWM `AccentColor` to `theme`.
///
/// - When `style.high_contrast` is `Some(hc)`, system contrast colors override
///   surfaces, borders, text, and selection fills with 100% opaque brushes.
/// - Otherwise, when `is_fluent_default` is `true` and `style.accent_color` is
///   present, `primary`, `ring`, links, sliders, and `accent` adopt the live
///   Windows system accent (lightness-adjusted for Light/Dark contrast).
pub(crate) fn apply_windows_system_style(
    theme: &mut Theme,
    style: &WindowsSystemStyle,
    is_fluent_default: bool,
) {
    if let Some(hc) = style.high_contrast {
        theme.background = hc.window;
        theme.group_box = hc.window;
        theme.group_box_foreground = hc.window_text;
        theme.accordion = hc.window;
        theme.sidebar = hc.window;
        theme.sidebar_foreground = hc.window_text;
        theme.sidebar_border = hc.window_text;
        theme.sidebar_accent = hc.highlight;
        theme.sidebar_accent_foreground = hc.highlight_text;
        theme.sidebar_primary = hc.highlight;
        theme.sidebar_primary_foreground = hc.highlight_text;
        theme.title_bar = hc.window;
        theme.title_bar_border = hc.window_text;
        theme.popover = hc.window;
        theme.popover_foreground = hc.window_text;
        theme.colors.list = hc.window;
        theme.list_hover = hc.button_face;
        theme.table = hc.window;
        theme.table_hover = hc.button_face;
        theme.tab_bar = hc.window;
        theme.tab_active = hc.button_face;
        theme.tab_active_foreground = hc.button_text;
        theme.foreground = hc.window_text;
        theme.caret = hc.window_text;
        theme.muted = hc.button_face;
        theme.muted_foreground =
            if minimum_surface_contrast(hc.gray_text, hc.window, hc.button_face)
                >= MIN_TEXT_CONTRAST
            {
                hc.gray_text
            } else {
                hc.window_text
            };
        theme.border = hc.window_text;
        theme.window_border = hc.window_text;
        theme.input = hc.button_text;
        theme.secondary = hc.button_face;
        theme.secondary_hover = hc.button_face;
        theme.secondary_active = hc.button_face;
        theme.secondary_foreground = hc.button_text;
        theme.primary = hc.highlight;
        theme.primary_hover = hc.highlight;
        theme.primary_active = hc.highlight;
        theme.primary_foreground = hc.highlight_text;
        theme.accent = hc.highlight;
        theme.accent_foreground = hc.highlight_text;
        theme.tokens.accent = hc.highlight.into();
        theme.ring = hc.highlight;
        theme.selection = hc.highlight;
        theme.link = hc.highlight;
        theme.link_hover = hc.highlight;
        theme.link_active = hc.highlight;
        theme.progress_bar = hc.highlight;
        theme.slider_bar = hc.highlight;
        theme.slider_thumb = hc.window_text;
        return;
    }

    if is_fluent_default && style.accent_color.is_some() {
        let tokens = derive_fluent_accent(style.accent_color, theme.is_dark());
        theme.primary = tokens.primary;
        theme.primary_hover = tokens.primary_hover;
        theme.primary_active = tokens.primary_active;
        theme.primary_foreground = tokens.primary_foreground;
        theme.ring = tokens.primary;
        theme.link = tokens.primary;
        theme.link_hover = tokens.primary_hover;
        theme.link_active = tokens.primary_active;
        theme.progress_bar = tokens.primary;
        theme.slider_bar = tokens.primary;
        theme.drag_border = tokens.primary;
        theme.sidebar_primary = tokens.primary;
        theme.sidebar_primary_foreground = tokens.primary_foreground;
        normalize_theme_accent(theme, true);
    }
}

/// Apply an optional user `ui_radius` override while enforcing concentricity
/// (`card_radius >= control_radius`) and the Fluent 2 `< 16px` anti-pill cap.
fn apply_radius_override(theme: &mut Theme, ui_radius: Option<u8>, is_fluent_default: bool) {
    if let Some(r) = ui_radius {
        if r == 0 {
            theme.radius = px(0.);
            theme.radius_lg = px(0.);
        } else {
            let control = f32::from(r).min(MAX_CONTROL_RADIUS);
            let card = (f32::from(r) * 2.).max(control).min(MAX_CARD_RADIUS);
            theme.radius = px(control);
            theme.radius_lg = px(card);
        }
    } else if is_fluent_default {
        theme.radius = px(DEFAULT_CONTROL_RADIUS);
        theme.radius_lg = px(DEFAULT_CARD_RADIUS);
    } else {
        theme.radius = theme.radius.min(px(MAX_CONTROL_RADIUS));
        theme.radius_lg = theme.radius_lg.min(px(MAX_CARD_RADIUS));
    }
}

/// Resolve the active theme's chromatic accent (or High Contrast highlight),
/// falling back to [`accent`] when `primary` is an achromatic neutral.
#[must_use]
pub fn active_accent(cx: &App) -> Hsla {
    let t = cx.theme();
    let high_contrast = cx
        .try_global::<HighContrastState>()
        .is_some_and(|state| state.0);
    if high_contrast || color_chroma(t.primary) >= MIN_ACCENT_CHROMA {
        t.primary
    } else {
        accent()
    }
}

/// Derive the app palette from the active gpui-component theme's semantic
/// tokens so bespoke surfaces re-skin seamlessly with framework widgets.
#[must_use]
pub fn palette(cx: &App) -> Palette {
    let t = cx.theme();
    let is_high_contrast = cx
        .try_global::<HighContrastState>()
        .is_some_and(|state| state.0);
    let accent_color = active_accent(cx);
    let text_danger = if is_high_contrast {
        legible_tint(t.primary, t.background, t.group_box)
    } else {
        legible_status_tint(t.danger, t.background, t.group_box, t.muted)
    };
    let text_accent = legible_tint(accent_color, t.background, t.group_box);
    let (status_success, status_warning) = if is_high_contrast {
        (text_accent, text_accent)
    } else {
        (
            legible_status_tint(
                rgb(STATUS_CONNECTED).into(),
                t.background,
                t.group_box,
                t.muted,
            ),
            legible_status_tint(
                rgb(STATUS_CONNECTING).into(),
                t.background,
                t.group_box,
                t.muted,
            ),
        )
    };
    Palette {
        page: t.background,
        panel: t.group_box,
        control: t.secondary,
        control_hover: t.secondary_hover,
        control_active: t.secondary_active,
        muted: t.muted,
        border: t.border,
        text_primary: t.foreground,
        text_muted: t.muted_foreground,
        accent: accent_color,
        card_radius: t.radius_lg.min(px(MAX_CARD_RADIUS)),
        control_radius: t.radius.min(px(MAX_CONTROL_RADIUS)),
        ring: t.ring,
        text_accent,
        text_danger,
        status_success,
        status_warning,
        is_high_contrast,
    }
}

/// Bundled FluentLogi theme JSON (Light + Dark).
const OPENLOGI_THEME_JSON: &str = include_str!("../../themes/openlogi.json");

// Defines `static UPSTREAM_THEME_JSON: &[&str]` from build-time-embedded copies.
include!(concat!(env!("OUT_DIR"), "/builtin_themes.rs"));

/// The default brand theme names - slots [`apply_from_settings`] falls back to.
pub const OPENLOGI_LIGHT: &str = "FluentLogi Light";
pub const OPENLOGI_DARK: &str = "FluentLogi Dark";

/// Register every bundled theme into the [`ThemeRegistry`]. Call once at
/// startup, after `gpui_kit::init`.
pub fn register_builtin_themes(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    for json in std::iter::once(OPENLOGI_THEME_JSON).chain(UPSTREAM_THEME_JSON.iter().copied()) {
        if let Err(error) = registry.load_themes_from_str(json) {
            tracing::warn!(%error, "failed to load a bundled theme");
        }
    }
}

/// Show scrollbars the way the platform setting asks. Call once at startup,
/// after `gpui_kit::init`.
pub fn sync_scrollbar_mode(cx: &mut App) {
    Theme::set_scrollbar_mode(scrollbar_mode(cx.should_auto_hide_scrollbars()), cx);
}

fn scrollbar_mode(platform_auto_hides: bool) -> ScrollbarMode {
    if platform_auto_hides {
        ScrollbarMode::Scrolling
    } else {
        ScrollbarMode::Always
    }
}

pub(crate) fn rem_size(scale: UiScale) -> Pixels {
    px(BASE_REM_SIZE * f32::from(scale.percent()) / 100.)
}

/// Apply one semantic interface scale to a window.
pub(crate) fn apply_scale(window: &mut Window, scale: UiScale) {
    window.set_rem_size(rem_size(scale));
}

/// Apply the stored interface scale to one desktop window.
pub fn apply_ui_scale(window: &mut Window, cx: &App) {
    let scale =
        AppState::try_read(cx).map_or_else(UiScale::default, |state| state.app_settings().ui_scale);
    apply_scale(window, scale);
}

/// Resolve the user's stored appearance preference and apply it to the global
/// [`Theme`], synchronizing native window chrome (DWM dark mode, rounded
/// corners, and conditional Windows 11 Mica backdrop) and Windows System
/// Accent / High Contrast overrides.
pub fn apply_from_settings(window: Option<&mut Window>, cx: &mut App) {
    let (appearance, light_name, dark_name, radius) = AppState::try_read(cx).map_or_else(
        || (Appearance::default(), None, None, None),
        |state| {
            let s = state.app_settings();
            (
                s.appearance,
                s.theme_light.clone(),
                s.theme_dark.clone(),
                s.ui_radius,
            )
        },
    );

    crate::platform::os::set_app_appearance(appearance);

    let os_appearance = window
        .as_ref()
        .map_or_else(|| cx.window_appearance(), |w| w.appearance());

    let (light, dark) = {
        let registry = ThemeRegistry::global(cx);
        let pick = |name: Option<&str>, fallback: &str| {
            name.and_then(|n| registry.themes().get(n).cloned())
                .or_else(|| registry.themes().get(fallback).cloned())
        };
        (
            pick(light_name.as_deref(), OPENLOGI_LIGHT),
            pick(dark_name.as_deref(), OPENLOGI_DARK),
        )
    };
    {
        let theme = Theme::global_mut(cx);
        if let Some(light) = light {
            theme.light_theme = light;
        }
        if let Some(dark) = dark {
            theme.dark_theme = dark;
        }
    }

    let mode = match appearance {
        Appearance::System => ThemeMode::from(os_appearance),
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    Theme::change(mode, None, cx);

    #[cfg(all(target_os = "windows", not(test)))]
    let win_style = Some(crate::platform::windows_fluent::query_windows_system_style());
    #[cfg(not(all(target_os = "windows", not(test))))]
    let win_style: Option<WindowsSystemStyle> = None;

    let preferred_ui_font = ui_font_family(cx);
    #[cfg(target_os = "windows")]
    let preferred_mono_font = resolved_windows_mono_font(cx);

    let (is_dark, is_fluent_default, high_contrast) = Theme::update(cx, |theme| {
        let active_config = if theme.is_dark() {
            &theme.dark_theme
        } else {
            &theme.light_theme
        };
        let is_fluent = active_config.name.as_ref() == OPENLOGI_LIGHT
            || active_config.name.as_ref() == OPENLOGI_DARK;

        if cfg!(target_os = "windows") && active_config.font_family.is_none() {
            theme.font_family = preferred_ui_font;
        }
        #[cfg(target_os = "windows")]
        if active_config.mono_font_family.is_none() {
            theme.mono_font_family = preferred_mono_font;
        }

        normalize_theme_contrast(theme);

        let mut hc_active = false;
        if let Some(style) = &win_style {
            hc_active = style.high_contrast.is_some();
            apply_windows_system_style(theme, style, is_fluent);
        }

        apply_radius_override(theme, radius, is_fluent);
        (theme.is_dark(), is_fluent, hc_active)
    });

    cx.set_global(HighContrastState(high_contrast));

    let mica_eligible = is_fluent_default && !high_contrast;
    if let Some(win) = window {
        crate::platform::os::sync_window_chrome(win, is_dark, mica_eligible);
    }

    // Also update DWM chrome across every open window (and defer any window
    // currently borrowed out of GPUI's storage while dispatching a click).
    let mut deferred = Vec::new();
    for handle in cx.windows() {
        if handle
            .update(cx, |_, win, _| {
                crate::platform::os::sync_window_chrome(win, is_dark, mica_eligible);
            })
            .is_err()
        {
            deferred.push(handle);
        }
    }
    if !deferred.is_empty() {
        cx.defer(move |cx| {
            for handle in deferred {
                let _ = handle.update(cx, |_, win, _| {
                    crate::platform::os::sync_window_chrome(win, is_dark, mica_eligible);
                    win.refresh();
                });
            }
        });
    }
}

/// Faint `12%` accent fill for `base` marking a selected row, chip, or pill.
#[must_use]
pub fn accent_tint_for(base: Hsla) -> Hsla {
    base.opacity(0.12)
}

/// [`accent_tint_for`] deepened to `18%` for hover on an already-selected item.
#[must_use]
pub fn accent_tint_hover_for(base: Hsla) -> Hsla {
    base.opacity(0.18)
}

/// [`accent_tint_hover_for`] deepened to `24%` while a selected item is pressed.
#[must_use]
pub fn accent_tint_active_for(base: Hsla) -> Hsla {
    base.opacity(0.24)
}

/// Faint accent fill derived from the active theme accent (`cx.theme().primary`
/// or [`accent`] fallback).
#[must_use]
#[expect(
    dead_code,
    reason = "exposed for Milestone 4 theme-aware selection surfaces"
)]
pub fn active_accent_tint(cx: &App) -> Hsla {
    accent_tint_for(active_accent(cx))
}

/// Faint brand-accent fill (`12%` opacity) derived directly from [`accent`].
#[cfg(test)]
#[must_use]
pub(crate) fn accent_tint() -> Hsla {
    accent_tint_for(accent())
}

/// [`accent_tint`] deepened (`18%` opacity) for hover on a selected row.
#[cfg(test)]
#[must_use]
fn accent_tint_hover() -> Hsla {
    accent_tint_hover_for(accent())
}

/// [`accent_tint_hover`] deepened (`24%` opacity) while a selected row is pressed.
#[cfg(test)]
fn accent_tint_active() -> Hsla {
    accent_tint_active_for(accent())
}

/// Hover and pressed feedback for bespoke interactive controls.
pub trait PressableStyle: StatefulInteractiveElement + Sized {
    /// The hover and pressed fills of a control whose resting fill is
    /// [`Palette::control`], or the active accent tint when `selected`.
    #[must_use]
    fn pressable_fill(self, selected: bool, pal: Palette) -> Self {
        let (hover, active) = if selected {
            (
                accent_tint_hover_for(pal.accent),
                accent_tint_active_for(pal.accent),
            )
        } else {
            (pal.control_hover, pal.control_active)
        };
        self.hover(move |style| style.bg(hover))
            .active(move |style| style.bg(active))
    }
}

impl<E: StatefulInteractiveElement> PressableStyle for E {}

/// Chaining helpers expressing the single "selected" visual state.
pub trait SelectableStyle: Styled + Sized {
    /// A 1px accent border when `selected`, the neutral hairline otherwise.
    #[must_use]
    fn selected_border(self, selected: bool, pal: Palette) -> Self {
        self.border_1()
            .border_color(if selected { pal.accent } else { pal.border })
    }

    /// A faint accent fill derived from `pal.accent` when `selected`.
    #[must_use]
    fn selected_palette_fill(self, selected: bool, pal: Palette) -> Self {
        if selected {
            self.bg(accent_tint_for(pal.accent))
        } else {
            self
        }
    }

    /// The theme's solid `accent` fill and its foreground when `selected`, used
    /// for `ButtonGroup` segments.
    #[must_use]
    fn selected_segment(self, selected: bool, cx: &App) -> Self {
        if selected {
            let theme = cx.theme();
            self.bg(theme.accent).text_color(theme.accent_foreground)
        } else {
            self
        }
    }
}

impl<E: Styled> SelectableStyle for E {}

/// Fluent 2 dual-ring focus stroke geometry:
/// - inner `1px` contrast separator (`pal.panel`), painted over
/// - outer `2px` high-contrast stroke (`3px` total spread) clearing `>= 3.0:1`.
const FOCUS_RING_INNER_SPREAD: Pixels = px(1.);
const FOCUS_RING_OUTER_SPREAD: Pixels = px(3.);

/// Resolve the outer `2px` focus stroke color so it clears `>= 3.0:1` on both
/// `pal.page` and `pal.panel`.
#[must_use]
pub fn focus_outer_color(pal: Palette) -> Hsla {
    let mut ring = pal.ring;
    ring.a = 1.;
    if minimum_surface_contrast(ring, pal.page, pal.panel) >= MIN_NON_TEXT_CONTRAST {
        ring
    } else {
        let mut fallback = pal.text_primary;
        fallback.a = 1.;
        fallback
    }
}

/// Fluent 2 dual-ring keyboard-focus look (`FocusStrokeColorInner` +
/// `FocusStrokeColorOuter`) for bespoke controls, without layout shift.
pub trait FocusRingStyle: Styled + Sized {
    /// Style a `focus_visible` refinement with the Fluent 2 dual focus ring.
    #[must_use]
    fn focus_ring(self, pal: Palette) -> Self {
        let outer = focus_outer_color(pal);
        let mut inner = pal.panel;
        inner.a = 1.;
        self.border_color(outer).shadow(vec![
            BoxShadow {
                color: outer,
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: FOCUS_RING_OUTER_SPREAD,
                inset: false,
            },
            BoxShadow {
                color: inner,
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: FOCUS_RING_INNER_SPREAD,
                inset: false,
            },
        ])
    }
}

impl<E: Styled> FocusRingStyle for E {}

/// Strict 2-font-size Fluent 2 type ramp (`Segoe UI Variable`),
/// using only `14px` (`0.875rem`) and `12px` (`0.75rem`) with `Regular (400)`
/// and `Semibold (600)` weights (zero `FontWeight::BOLD`).
pub trait Typography: Styled + Sized {
    /// Primary page header (`14 / 20 epx`, Semibold `600`).
    #[must_use]
    fn text_title(self) -> Self {
        self.text_size(rems(0.875))
            .line_height(rems(1.25))
            .font_weight(FontWeight::SEMIBOLD)
    }

    /// Section heading / sub-view title (`14 / 20 epx`, Semibold `600`).
    #[must_use]
    fn text_heading(self) -> Self {
        self.text_size(rems(0.875))
            .line_height(rems(1.25))
            .font_weight(FontWeight::SEMIBOLD)
    }

    /// Card title / field group label (`14 / 20 epx`, Semibold `600`).
    #[must_use]
    fn text_subheading(self) -> Self {
        self.text_size(rems(0.875))
            .line_height(rems(1.25))
            .font_weight(FontWeight::SEMIBOLD)
    }

    /// Primary prose, table cells, and form labels (`14 / 20 epx`, Regular `400`).
    #[must_use]
    fn text_body(self) -> Self {
        self.text_size(rems(0.875))
            .line_height(rems(1.25))
            .font_weight(FontWeight::NORMAL)
    }

    /// Captions, footnotes, and secondary metadata (`12 / 16 epx`, Regular `400`).
    #[must_use]
    fn text_caption(self) -> Self {
        self.text_size(rems(0.75))
            .line_height(rems(1.0))
            .font_weight(FontWeight::NORMAL)
    }
}

impl<E: Styled> Typography for E {}

#[cfg(test)]
mod tests {
    use gpui::{div, point};
    use gpui_kit::component::button::Button;

    use crate::platform::windows_fluent::{WindowsContrastColors, decode_abgr_rgb};

    use super::*;

    #[gpui::test]
    fn bundled_theme_picker_keeps_upstream_and_openlogi_themes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_builtin_themes(cx);
            let themes = ThemeRegistry::global(cx).themes();
            for name in [
                OPENLOGI_LIGHT,
                OPENLOGI_DARK,
                "Catppuccin Latte",
                "Catppuccin Mocha",
            ] {
                assert!(themes.contains_key(name), "missing bundled theme: {name}");
            }
        });
    }

    #[test]
    fn scrollbar_mode_follows_the_platform_setting() {
        assert_eq!(scrollbar_mode(false), ScrollbarMode::Always);
        assert_eq!(scrollbar_mode(true), ScrollbarMode::Scrolling);
    }

    #[gpui::test]
    fn the_synced_scrollbar_mode_holds_across_a_theme_change(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_builtin_themes(cx);
            sync_scrollbar_mode(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            assert_eq!(cx.theme().scrollbar_mode, ScrollbarMode::Always);
            assert_eq!(
                gpui_kit::base::Theme::global(cx).scrollbar.mode(),
                ScrollbarMode::Always
            );
        });
    }

    #[test]
    fn content_width_scale_preserves_the_standard_layout() {
        assert_eq!(
            [
                ContentWidth::Narrow,
                ContentWidth::Small,
                ContentWidth::Medium,
                ContentWidth::Large,
                ContentWidth::ExtraLarge,
                ContentWidth::DoubleExtraLarge,
            ]
            .map(|width| width.rems().to_pixels(px(BASE_REM_SIZE))),
            [px(440.), px(560.), px(680.), px(920.), px(980.), px(1040.),]
        );
    }

    #[test]
    fn ui_scale_presets_map_to_expected_rem_sizes() {
        assert_eq!(
            UiScale::ALL.map(rem_size),
            [px(14.4), px(16.), px(17.6), px(20.)]
        );
    }

    #[test]
    fn openlogi_theme_text_pairs_meet_normal_text_contrast() {
        let Ok(theme_set) = serde_json::from_str::<serde_json::Value>(OPENLOGI_THEME_JSON) else {
            panic!("FluentLogi theme JSON should parse");
        };
        let Some(themes) = theme_set["themes"].as_array() else {
            panic!("FluentLogi theme JSON should contain themes");
        };

        for theme in themes {
            let name = theme["name"].as_str().unwrap_or("unnamed theme");
            let colors = &theme["colors"];
            for (foreground, background) in [
                ("accent.foreground", "accent.background"),
                // A Select dropdown's highlighted row draws `foreground` on `accent`.
                ("foreground", "accent.background"),
                ("primary.foreground", "primary.background"),
                ("danger.foreground", "danger.background"),
                ("info.foreground", "info.background"),
                ("success.foreground", "success.background"),
                ("warning.foreground", "warning.background"),
            ] {
                let foreground = theme_color(colors, foreground);
                let background = theme_color(colors, background);
                assert!(
                    contrast_ratio(foreground, background) >= MIN_TEXT_CONTRAST,
                    "{name}: {foreground:?} on {background:?} is below {MIN_TEXT_CONTRAST}:1"
                );
            }
        }
    }

    #[test]
    fn fluent_2_light_and_dark_surfaces_radii_and_contrast_match_spec() {
        assert_eq!(CONTROL_H, 32.);

        let Ok(theme_set) = serde_json::from_str::<serde_json::Value>(OPENLOGI_THEME_JSON) else {
            panic!("FluentLogi theme JSON should parse");
        };
        let themes = theme_set["themes"].as_array().expect("themes array");
        assert_eq!(themes.len(), 2);

        let light = &themes[0];
        assert_eq!(light["name"].as_str(), Some(OPENLOGI_LIGHT));
        assert_eq!(light["radius"].as_u64(), Some(4));
        assert_eq!(light["radius.lg"].as_u64(), Some(8));
        assert_eq!(light["colors"]["background"].as_str(), Some("#f3f3f3"));
        assert_eq!(
            light["colors"]["group_box.background"].as_str(),
            Some("#ffffff")
        );
        assert_eq!(light["colors"]["border"].as_str(), Some("#e3e3e3"));
        assert_eq!(light["colors"]["foreground"].as_str(), Some("#1a1a1a"));
        assert_eq!(
            light["colors"]["muted.foreground"].as_str(),
            Some("#5c5c5c")
        );
        assert_eq!(
            light["colors"]["primary.background"].as_str(),
            Some("#005fb8")
        );

        let dark = &themes[1];
        assert_eq!(dark["name"].as_str(), Some(OPENLOGI_DARK));
        assert_eq!(dark["radius"].as_u64(), Some(4));
        assert_eq!(dark["radius.lg"].as_u64(), Some(8));
        assert_eq!(dark["colors"]["background"].as_str(), Some("#202020"));
        assert_eq!(
            dark["colors"]["group_box.background"].as_str(),
            Some("#2c2c2c")
        );
        assert_eq!(dark["colors"]["border"].as_str(), Some("#383838"));
        assert_eq!(dark["colors"]["foreground"].as_str(), Some("#ffffff"));
        assert_eq!(dark["colors"]["muted.foreground"].as_str(), Some("#cfcfcf"));
        assert_eq!(
            dark["colors"]["secondary.background"].as_str(),
            Some("#323232")
        );
        assert_eq!(
            dark["colors"]["primary.background"].as_str(),
            Some("#60cdff")
        );
        assert_eq!(
            dark["colors"]["primary.foreground"].as_str(),
            Some("#141414")
        );

        // Verify primary/muted text contrast >= 4.5:1 on both page and card in Light and Dark.
        for entry in [light, dark] {
            let name = entry["name"].as_str().unwrap_or("theme");
            let c = &entry["colors"];
            let page = theme_color(c, "background");
            let card = theme_color(c, "group_box.background");
            let fg = theme_color(c, "foreground");
            let muted = theme_color(c, "muted.foreground");
            let primary = theme_color(c, "primary.background");
            let ring = theme_color(c, "ring");

            assert!(
                minimum_surface_contrast(fg, page, card) >= MIN_TEXT_CONTRAST,
                "{name}: foreground fails 4.5:1"
            );
            assert!(
                minimum_surface_contrast(muted, page, card) >= MIN_TEXT_CONTRAST,
                "{name}: muted.foreground fails 4.5:1"
            );
            assert!(
                minimum_surface_contrast(primary, page, card) >= MIN_NON_TEXT_CONTRAST,
                "{name}: primary fails 3.0:1 non-text contrast"
            );
            assert!(
                minimum_surface_contrast(ring, page, card) >= MIN_NON_TEXT_CONTRAST,
                "{name}: focus ring fails 3.0:1 non-text contrast"
            );
        }
    }

    #[gpui::test]
    fn palette_enforces_8px_4px_radii_anti_pill_cap_and_dual_focus_ring(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_builtin_themes(cx);

            let registry = ThemeRegistry::global(cx);
            let light = registry.themes().get(OPENLOGI_LIGHT).cloned().unwrap();
            let dark = registry.themes().get(OPENLOGI_DARK).cloned().unwrap();
            {
                let theme = Theme::global_mut(cx);
                theme.light_theme = light;
                theme.dark_theme = dark;
            }
            Theme::change(ThemeMode::Light, None, cx);

            let pal = palette(cx);
            assert_eq!(pal.card_radius, px(8.));
            assert_eq!(pal.control_radius, px(4.));
            assert!(pal.card_radius < px(16.), "anti-pill invariant (< 16px)");

            // Oversized user `ui_radius` is capped strictly below 16px.
            Theme::update(cx, |theme| apply_radius_override(theme, Some(32), true));
            let capped = palette(cx);
            assert_eq!(capped.card_radius, px(12.));
            assert_eq!(capped.control_radius, px(8.));
            assert!(capped.card_radius < px(16.));

            // Dual focus ring paints outer 3px spread + inner 1px panel separator.
            let mut focused = div().focus_ring(pal);
            let shadows = focused
                .style()
                .box_shadow
                .as_ref()
                .expect("dual focus ring shadows");
            assert_eq!(shadows.len(), 2);
            assert_eq!(shadows[0].spread_radius, px(3.));
            assert_eq!(shadows[0].offset, point(px(0.), px(0.)));
            assert_eq!(shadows[1].spread_radius, px(1.));
            assert!(
                minimum_surface_contrast(shadows[0].color, pal.page, pal.panel)
                    >= MIN_NON_TEXT_CONTRAST
            );
        });
    }

    #[test]
    fn fluent_2_typography_uses_exact_microsoft_ramp_without_bold() {
        let rem = px(BASE_REM_SIZE);
        let mut distinct_sizes = Vec::new();
        let mut check =
            |el: gpui::Div, expected_px: f32, expected_lh: f32, expected_weight: FontWeight| {
                let mut el = el;
                let text = &el.style().text;
                let size_px = text.font_size.unwrap().to_pixels(rem);
                assert_eq!(size_px, px(expected_px));
                assert_eq!(
                    text.line_height
                        .unwrap()
                        .to_pixels(px(expected_px).into(), rem),
                    px(expected_lh)
                );
                assert_eq!(text.font_weight, Some(expected_weight));
                assert_ne!(text.font_weight, Some(FontWeight::BOLD));
                if !distinct_sizes.contains(&size_px) {
                    distinct_sizes.push(size_px);
                }
            };

        check(div().text_title(), 14., 20., FontWeight::SEMIBOLD);
        check(div().text_heading(), 14., 20., FontWeight::SEMIBOLD);
        check(div().text_subheading(), 14., 20., FontWeight::SEMIBOLD);
        check(div().text_body(), 14., 20., FontWeight::NORMAL);
        check(div().text_caption(), 12., 16., FontWeight::NORMAL);
        assert_eq!(
            distinct_sizes,
            vec![px(14.), px(12.)],
            "typography scale must expose at most 2 distinct font sizes"
        );
        assert_eq!(CONTROL_H, 32.);
        assert_eq!(COMPACT_CONTROL_H, 24.);
    }

    #[test]
    fn windows_font_selection_prefers_segoe_ui_variable_and_cascadia_mono() {
        let win11 = vec![
            "Segoe UI".to_string(),
            "Segoe UI Variable".to_string(),
            "Consolas".to_string(),
            "Cascadia Mono".to_string(),
        ];
        assert_eq!(select_windows_ui_font(&win11), "Segoe UI Variable");
        assert_eq!(select_windows_mono_font(&win11), "Cascadia Mono");

        let win10 = vec!["Segoe UI".to_string(), "Consolas".to_string()];
        assert_eq!(select_windows_ui_font(&win10), "Segoe UI");
        assert_eq!(select_windows_mono_font(&win10), "Consolas");
    }

    #[gpui::test]
    fn windows_system_accent_and_high_contrast_override_fluent_theme(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_builtin_themes(cx);
            let dark = ThemeRegistry::global(cx)
                .themes()
                .get(OPENLOGI_DARK)
                .cloned()
                .unwrap();
            Theme::global_mut(cx).dark_theme = dark;
            Theme::change(ThemeMode::Dark, None, cx);

            // Custom plum DWM accent (`0xFF981788` -> `#881798`) lifts for dark contrast.
            let accent_style = WindowsSystemStyle {
                high_contrast: None,
                transparency_enabled: true,
                accent_color: Some(decode_abgr_rgb(0xFF98_1788)),
            };
            Theme::update(cx, |theme| {
                apply_windows_system_style(theme, &accent_style, true);
            });
            let pal = palette(cx);
            assert!(minimum_surface_contrast(pal.accent, pal.page, pal.panel) >= MIN_TEXT_CONTRAST);

            // High Contrast overrides surfaces, borders, and text with 100% opaque colors.
            let hc_yellow: Hsla = rgb(0x00ff_ff00).into();
            let hc_style = WindowsSystemStyle {
                high_contrast: Some(WindowsContrastColors {
                    window: Hsla::black(),
                    window_text: Hsla::white(),
                    highlight: hc_yellow,
                    highlight_text: Hsla::black(),
                    button_face: Hsla::black(),
                    button_text: Hsla::white(),
                    gray_text: rgb(0x003f_f23f).into(),
                }),
                transparency_enabled: true,
                accent_color: None,
            };
            Theme::update(cx, |theme| {
                apply_windows_system_style(theme, &hc_style, false);
            });
            cx.set_global(HighContrastState(true));
            let hc_pal = palette(cx);
            assert_eq!(hc_pal.page, Hsla::black());
            assert_eq!(hc_pal.panel, Hsla::black());
            assert_eq!(hc_pal.text_primary, Hsla::white());
            assert_eq!(hc_pal.border, Hsla::white());
            assert_eq!(hc_pal.accent, hc_yellow);
        });
    }

    #[gpui::test]
    fn selected_segment_stands_out_in_every_bundled_theme(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_builtin_themes(cx);
            let mut unselected = Button::new("segment").selected_segment(false, cx);
            assert!(
                unselected.style().background.is_none(),
                "an unselected segment keeps the stock fill"
            );

            let configs: Vec<_> = ThemeRegistry::global(cx)
                .themes()
                .values()
                .cloned()
                .collect();
            let mut failures = Vec::new();
            for config in configs {
                let (name, mode) = (config.name.clone(), config.mode);
                let theme = Theme::global_mut(cx);
                if mode.is_dark() {
                    theme.dark_theme = config;
                } else {
                    theme.light_theme = config;
                }
                Theme::change(mode, None, cx);
                normalize_theme_contrast(Theme::global_mut(cx));

                let mut selected = Button::new("segment").selected_segment(true, cx);
                let style = selected.style();
                let Some(fill) = style
                    .background
                    .as_ref()
                    .and_then(gpui::Fill::color)
                    .and_then(|background| background.as_solid())
                else {
                    panic!("{name}: a selected segment should take a solid fill");
                };
                let Some(label) = style.text.color else {
                    panic!("{name}: a selected segment should set its label color");
                };
                let theme = cx.theme();
                let on_surfaces = contrast_ratio(fill, theme.secondary)
                    .min(contrast_ratio(fill, theme.background));
                let label = contrast_ratio(label, fill);
                if on_surfaces < MIN_NON_TEXT_CONTRAST || label < MIN_TEXT_CONTRAST {
                    failures.push(format!(
                        "{name}: fill {on_surfaces:.2}:1 on its surfaces, label {label:.2}:1"
                    ));
                }
                if gpui::Background::from(theme.tokens.accent) != fill.into() {
                    failures.push(format!("{name}: a checked Toggle paints another fill"));
                }
            }
            failures.sort();
            assert!(
                failures.is_empty(),
                "selected segments that do not stand out:\n{}",
                failures.join("\n")
            );
        });
    }

    #[test]
    fn status_and_accent_text_tokens_clear_wcag_in_light_and_dark_themes() {
        let Ok(theme_set) = serde_json::from_str::<serde_json::Value>(OPENLOGI_THEME_JSON) else {
            panic!("FluentLogi theme JSON should parse");
        };
        let Some(themes) = theme_set["themes"].as_array() else {
            panic!("FluentLogi theme JSON should contain themes");
        };

        for theme in themes {
            let name = theme["name"].as_str().unwrap_or("unnamed theme");
            let c = &theme["colors"];
            let page = theme_color(c, "background");
            let panel = theme_color(c, "group_box.background");
            let muted = theme_color(c, "muted.background");
            let primary = theme_color(c, "primary.background");

            let text_accent = legible_tint(primary, page, panel);
            assert!(
                minimum_surface_contrast(text_accent, page, panel) >= MIN_TEXT_CONTRAST,
                "{name}: text_accent fails 4.5:1"
            );

            for (label, raw) in [
                ("status_success", STATUS_CONNECTED),
                ("status_warning", STATUS_CONNECTING),
                ("status_danger", STATUS_DISABLED),
            ] {
                let color = legible_status_tint(rgb(raw).into(), page, panel, muted);
                assert!(
                    minimum_surface_contrast(color, page, panel) >= MIN_TEXT_CONTRAST,
                    "{name}: {label} fails 4.5:1 on page/panel"
                );
                assert!(
                    contrast_ratio(color, muted) >= MIN_NON_TEXT_CONTRAST,
                    "{name}: {label} fails 3.0:1 on muted track"
                );
            }
        }
    }

    #[test]
    fn danger_text_reads_on_page_and_card_in_both_openlogi_themes() {
        let Ok(theme_set) = serde_json::from_str::<serde_json::Value>(OPENLOGI_THEME_JSON) else {
            panic!("FluentLogi theme JSON should parse");
        };
        let Some(themes) = theme_set["themes"].as_array() else {
            panic!("FluentLogi theme JSON should contain themes");
        };

        for theme in themes {
            let name = theme["name"].as_str().unwrap_or("unnamed theme");
            let colors = &theme["colors"];
            let danger = theme_color(colors, "danger.background");
            let page = theme_color(colors, "background");
            let card = theme_color(colors, "group_box.background");

            let text = legible_tint(danger, page, card);
            for (surface, color) in [("page", page), ("card", card)] {
                let ratio = contrast_ratio(text, color);
                assert!(
                    ratio >= MIN_TEXT_CONTRAST,
                    "{name}: danger text is {ratio:.2}:1 on the {surface}"
                );
            }
            assert!(
                (text.h - danger.h).abs() < 1e-3 && (text.s - danger.s).abs() < 1e-3,
                "{name}: danger text keeps the danger hue"
            );
        }
    }

    #[test]
    fn muted_text_is_adjusted_for_page_and_content_surfaces() {
        let background: Hsla = rgb(0xff_ffff).into();
        let surface: Hsla = rgb(0xf5_f5f5).into();
        let muted: Hsla = rgb(0x73_7373).into();
        let foreground: Hsla = rgb(0x1a_1a1a).into();

        let adjusted = accessible_muted_text(muted, foreground, background, surface);

        assert!(contrast_ratio(adjusted, background) >= MIN_TEXT_CONTRAST);
        assert!(contrast_ratio(adjusted, surface) >= MIN_TEXT_CONTRAST);
        assert_ne!(
            adjusted, foreground,
            "muted hierarchy should remain visible"
        );
    }

    #[test]
    fn compliant_muted_text_is_preserved() {
        let background: Hsla = rgb(0xf3_f3f3).into();
        let surface: Hsla = rgb(0xff_ffff).into();
        let muted: Hsla = rgb(0x5c_5c5c).into();
        let foreground: Hsla = rgb(0x1a_1a1a).into();

        assert_eq!(
            accessible_muted_text(muted, foreground, background, surface),
            muted
        );
    }

    fn theme_color(colors: &serde_json::Value, key: &str) -> Hsla {
        let Some(value) = colors[key].as_str() else {
            panic!("{key} should be a color string");
        };
        let Ok(color) = Rgba::try_from(value) else {
            panic!("{key} should be a six-digit hex color");
        };
        color.into()
    }

    #[test]
    fn accent_tint_matches_accent() {
        let a = accent();
        let t = accent_tint();
        assert!((a.h - t.h).abs() < 0.02, "hue {} vs {}", a.h, t.h);
        assert!((a.s - t.s).abs() < 0.05, "sat {} vs {}", a.s, t.s);
        assert!((a.l - t.l).abs() < 0.05, "light {} vs {}", a.l, t.l);
    }

    #[test]
    fn accent_tint_hover_matches_accent() {
        let a = accent();
        let th = accent_tint_hover();
        assert!((a.h - th.h).abs() < 0.02, "hue {} vs {}", a.h, th.h);
        assert!((a.s - th.s).abs() < 0.05, "sat {} vs {}", a.s, th.s);
        assert!((a.l - th.l).abs() < 0.05, "light {} vs {}", a.l, th.l);
        assert!(
            th.a > accent_tint().a,
            "hover tint should sit deeper than the resting tint"
        );
    }

    #[test]
    fn accent_tint_active_sits_deeper_than_hover() {
        let a = accent();
        let ta = accent_tint_active();
        assert!((a.h - ta.h).abs() < 0.02, "hue {} vs {}", a.h, ta.h);
        assert!((a.s - ta.s).abs() < 0.05, "sat {} vs {}", a.s, ta.s);
        assert!((a.l - ta.l).abs() < 0.05, "light {} vs {}", a.l, ta.l);
        assert!(
            ta.a > accent_tint_hover().a,
            "pressed tint should sit deeper than the hover tint"
        );
    }
}
