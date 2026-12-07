//! The Windows 11 caption controls of a window without a native caption
//! ([`crate::windows::CAPTION_IN_HEADER`]).
//!
//! Uses standard Windows 11 `46x32` rectangular caption cells pinned flush to
//! the top-right corner of the window, `#C42B1C` Close hover fill, and native
//! [`WindowControlArea`] hit-test regions so Win11 Snap Layouts keep working on
//! Maximize hover.

use std::sync::OnceLock;

use gpui::{
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rgba,
    StatefulInteractiveElement as _, Styled as _, Window, WindowControlArea, px, rgb,
};
use gpui_kit::component::h_flex;

use crate::ui::theme::{CONTROL_H, HEADER_H, Palette, Typography as _};

const GLYPH_FONT_FLUENT: &str = "Segoe Fluent Icons";
/// Ships with every supported Windows release, serving as fallback on Windows 10.
const GLYPH_FONT_MDL2: &str = "Segoe MDL2 Assets";
const GLYPH_MINIMIZE: &str = "\u{E921}";
const GLYPH_MAXIMIZE: &str = "\u{E922}";
const GLYPH_RESTORE: &str = "\u{E923}";
const GLYPH_CLOSE: &str = "\u{E8BB}";

/// Standard Windows 11 `46x32` caption button geometry.
const CELL_W: Pixels = px(46.);
const CORNER_CELL_W: Pixels = px(46.);
const CELL_H: Pixels = px(CONTROL_H);
/// Room the top bar reserves for the three `46x32` controls (`3 * 46 = 138`).
pub(crate) const CONTROLS_W: Pixels = px(138.);

/// The red Windows 11 uses for a hovered close button (`#C42B1C`).
fn close_hover() -> Rgba {
    rgb(0x00c4_2b1c)
}

/// Slightly deeper pressed red for the close button (`#B12618`).
fn close_active() -> Rgba {
    rgb(0x00b1_2618)
}

fn select_caption_glyph_font(installed: &[String]) -> &'static str {
    if installed.iter().any(|name| name == GLYPH_FONT_FLUENT) {
        GLYPH_FONT_FLUENT
    } else {
        GLYPH_FONT_MDL2
    }
}

fn caption_glyph_font(window: &Window) -> &'static str {
    static FONT: OnceLock<&'static str> = OnceLock::new();
    let names = window.text_system().all_font_names();
    if names.is_empty() {
        // Headless test text systems return no installed families; avoid
        // caching an empty probe permanently.
        return GLYPH_FONT_MDL2;
    }
    FONT.get_or_init(|| select_caption_glyph_font(&names))
}

#[derive(Clone, Copy)]
struct Hover {
    fill: Hsla,
    active_fill: Hsla,
    text: Hsla,
}

fn button(
    id: &'static str,
    glyph: &'static str,
    area: WindowControlArea,
    cell_w: Pixels,
    hover: Hover,
    glyph_font: &'static str,
    pal: Palette,
) -> impl IntoElement {
    let Hover {
        fill,
        active_fill,
        text,
    } = hover;
    h_flex()
        .id(id)
        .w(cell_w)
        .h(CELL_H)
        .items_center()
        .justify_center()
        // A control over a drag region must win the hit test.
        .occlude()
        .window_control_area(area)
        .font_family(glyph_font)
        .text_size(px(10.))
        .text_color(pal.text_primary)
        .hover(move |style| style.bg(fill).text_color(text))
        .active(move |style| style.bg(active_fill).text_color(text))
        .child(glyph)
}

/// Minimize, maximize, and close, pinned to the window's top-right corner so no
/// page layout can push them out of it.
pub(crate) fn window_controls(window: &Window, pal: Palette) -> impl IntoElement {
    let glyph_font = caption_glyph_font(window);
    let neutral = || Hover {
        fill: pal.control_hover,
        active_fill: pal.control_active,
        text: pal.text_primary,
    };
    h_flex()
        .absolute()
        .top_0()
        .right_0()
        .child(button(
            "caption-minimize",
            GLYPH_MINIMIZE,
            WindowControlArea::Min,
            CELL_W,
            neutral(),
            glyph_font,
            pal,
        ))
        .child(button(
            "caption-maximize",
            if window.is_maximized() {
                GLYPH_RESTORE
            } else {
                GLYPH_MAXIMIZE
            },
            WindowControlArea::Max,
            CELL_W,
            neutral(),
            glyph_font,
            pal,
        ))
        .child(button(
            "caption-close",
            GLYPH_CLOSE,
            WindowControlArea::Close,
            CORNER_CELL_W,
            Hover {
                fill: close_hover().into(),
                active_fill: close_active().into(),
                text: gpui::white(),
            },
            glyph_font,
            pal,
        ))
}

/// The drag strip for a frame with no top bar: loading, error, and permission
/// screens. Titled like the taskbar entry.
pub(crate) fn caption_row(pal: Palette) -> impl IntoElement {
    h_flex()
        .id("caption-row")
        .flex_shrink_0()
        .h(px(HEADER_H))
        .px_5()
        .items_center()
        .border_b_1()
        .border_color(pal.border)
        .text_caption()
        .text_color(pal.text_muted)
        .window_control_area(WindowControlArea::Drag)
        .child("FluentLogi")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_11_caption_geometry_matches_standard_46x32_cells() {
        assert_eq!(CELL_W, px(46.));
        assert_eq!(CORNER_CELL_W, px(46.));
        assert_eq!(CELL_H, px(32.));
        assert_eq!(CONTROLS_W, px(138.));
        assert_eq!(close_hover(), rgb(0x00c4_2b1c));
    }

    #[test]
    fn caption_glyph_font_prefers_segoe_fluent_icons_with_mdl2_fallback() {
        let win11 = vec![
            "Segoe UI".to_string(),
            "Segoe MDL2 Assets".to_string(),
            "Segoe Fluent Icons".to_string(),
        ];
        assert_eq!(select_caption_glyph_font(&win11), "Segoe Fluent Icons");

        let win10 = vec!["Segoe UI".to_string(), "Segoe MDL2 Assets".to_string()];
        assert_eq!(select_caption_glyph_font(&win10), "Segoe MDL2 Assets");
    }
}
