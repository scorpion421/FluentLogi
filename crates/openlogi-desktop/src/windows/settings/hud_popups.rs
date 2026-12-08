//! Floating status popups (`Bildschirmhinweise`) configuration group on
//! Settings -> General: lock-key and low-battery toggles, visual 7-anchor
//! screen-position picker, target display, opacity, edge margin, display
//! duration, live preview, and reset.

use gpui::{
    App, Entity, InteractiveElement as _, ParentElement as _, SharedString, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{h_flex, v_flex};
use openlogi_core::config::{HudDisplayTarget, HudOverlaySettings, HudPosition};

use super::{AppState, SettingField, SettingGroup, SettingItem, Slider, SliderState, theme};
use crate::ui::commit_slider::SliderUnit as _;
use crate::ui::slider_row::SliderRow;
use crate::ui::theme::{FocusRingStyle as _, PressableStyle as _, Typography as _};

/// Sliders owned by [`super::SettingsView`] for floating status popup tuning.
pub(super) struct HudPopupSliders {
    pub(super) opacity: Entity<SliderState>,
    pub(super) margin: Entity<SliderState>,
    /// Tenths of a second (`8..=50` mapping to `800..=5000 ms`).
    pub(super) duration_tenths: Entity<SliderState>,
}

/// Build the dedicated `Floating status popups` (`Bildschirmhinweise`) group.
pub(super) fn hud_popups_group(
    lock_key_item: SettingItem,
    low_battery_item: SettingItem,
    sliders: HudPopupSliders,
) -> SettingGroup {
    let HudPopupSliders {
        opacity,
        margin,
        duration_tenths,
    } = sliders;

    SettingGroup::new()
        .title(tr!("app.hud_popups_title"))
        .description(tr!("app.hud_popups_description"))
        .item(lock_key_item)
        .item(low_battery_item)
        .item(
            SettingItem::new(
                tr!("app.hud_position"),
                SettingField::render(|_, _, cx| position_grid_picker(cx)),
            )
            .layout(gpui::Axis::Vertical)
            .description(tr!("app.hud_position_description")),
        )
        .item(
            SettingItem::new(
                tr!("app.hud_display"),
                SettingField::render(|_, _, cx| display_target_segment(cx)),
            )
            .description(tr!("app.hud_display_description")),
        )
        .item(hud_opacity_item(opacity))
        .item(hud_margin_item(margin))
        .item(hud_duration_item(duration_tenths))
        .item(SettingItem::render(|_, _, cx| hud_actions_row(cx)))
}

fn current_hud(cx: &App) -> HudOverlaySettings {
    AppState::try_read(cx).map_or_else(HudOverlaySettings::default, |state| {
        state.app_settings().hud_overlay.resolved()
    })
}

fn update_hud(cx: &mut App, mutate: impl FnOnce(&mut HudOverlaySettings)) {
    let mut hud = current_hud(cx);
    mutate(&mut hud);
    AppState::apply(cx, |state| state.commit_hud_overlay(hud));
}

pub(super) fn position_label(position: HudPosition) -> SharedString {
    match position {
        HudPosition::TopLeft => tr!("app.hud_pos_top_left"),
        HudPosition::TopCenter => tr!("app.hud_pos_top_center"),
        HudPosition::TopRight => tr!("app.hud_pos_top_right"),
        HudPosition::Center => tr!("app.hud_pos_center"),
        HudPosition::BottomLeft => tr!("app.hud_pos_bottom_left"),
        HudPosition::BottomCenter => tr!("app.hud_pos_bottom_center"),
        HudPosition::BottomRight => tr!("app.hud_pos_bottom_right"),
    }
}

fn display_label(target: HudDisplayTarget) -> SharedString {
    match target {
        HudDisplayTarget::ActiveCursor => tr!("app.hud_display_cursor"),
        HudDisplayTarget::Primary => tr!("app.hud_display_primary"),
    }
}

/// Visual 16:10 miniature screen grid with 7 selectable Fluent 2 anchor cells.
fn position_grid_picker(cx: &App) -> gpui::Div {
    let pal = theme::palette(cx);
    let accent = cx.theme().primary;
    let on_accent = cx.theme().primary_foreground;
    let selected = current_hud(cx).position;

    let cell = |id: &'static str, pos: HudPosition| {
        let active = selected == pos;
        let label = position_label(pos);
        BaseButton::new(id)
            .debug_selector(move || id.into())
            .accessibility_label(label.clone())
            .flex_1()
            .h(px(26.))
            .rounded(pal.control_radius)
            .border_1()
            .border_color(if active { accent } else { pal.border })
            .bg(if active { accent } else { pal.control })
            .text_color(if active { on_accent } else { pal.text_muted })
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .when(!active, |btn| btn.pressable_fill(false, pal))
            .focus_visible(move |s| s.focus_ring(pal))
            .child(
                div()
                    .w(px(14.))
                    .h(px(4.))
                    .rounded(px(2.))
                    .bg(if active { on_accent } else { pal.border }),
            )
            .on_click(move |_, _, cx| {
                update_hud(cx, |hud| hud.position = pos);
            })
    };

    h_flex()
        .items_center()
        .gap_4()
        .child(
            v_flex()
                .w(px(228.))
                .p_2()
                .gap_1p5()
                .rounded(pal.card_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(cell("hud-pos-top-left", HudPosition::TopLeft))
                        .child(cell("hud-pos-top-center", HudPosition::TopCenter))
                        .child(cell("hud-pos-top-right", HudPosition::TopRight)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(div().flex_1().h(px(26.)))
                        .child(cell("hud-pos-center", HudPosition::Center))
                        .child(div().flex_1().h(px(26.))),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(cell("hud-pos-bottom-left", HudPosition::BottomLeft))
                        .child(cell("hud-pos-bottom-center", HudPosition::BottomCenter))
                        .child(cell("hud-pos-bottom-right", HudPosition::BottomRight)),
                ),
        )
        .child(
            div()
                .text_caption()
                .text_color(pal.text_primary)
                .child(position_label(selected)),
        )
}

fn display_target_segment(cx: &App) -> gpui::Div {
    let pal = theme::palette(cx);
    let accent = cx.theme().primary;
    let on_accent = cx.theme().primary_foreground;
    let selected = current_hud(cx).display;

    h_flex()
        .items_center()
        .gap_1()
        .children(HudDisplayTarget::ALL.into_iter().map(|target| {
            let active = selected == target;
            let id = match target {
                HudDisplayTarget::ActiveCursor => "hud-display-cursor",
                HudDisplayTarget::Primary => "hud-display-primary",
            };
            let label = display_label(target);
            BaseButton::new(id)
                .debug_selector(move || id.into())
                .accessibility_label(label.clone())
                .px_2p5()
                .py_1()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(if active { accent } else { pal.border })
                .bg(if active { accent } else { pal.control })
                .text_caption()
                .text_color(if active { on_accent } else { pal.text_primary })
                .cursor_pointer()
                .when(!active, |btn| btn.pressable_fill(false, pal))
                .focus_visible(move |s| s.focus_ring(pal))
                .child(label)
                .on_click(move |_, _, cx| {
                    update_hud(cx, |hud| hud.display = target);
                })
        }))
}

fn hud_opacity_item(slider: Entity<SliderState>) -> SettingItem {
    let title = tr!("app.hud_opacity");
    let description = tr!("app.hud_opacity_description");
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let value = u8::from_slider(slider.read(cx).value().start());
            SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                .value(format!("{value}%"), ["100%"])
                .when(
                    value == HudOverlaySettings::DEFAULT_OPACITY_PERCENT,
                    |row| row.marker(tr!("common.default")),
                )
                .description(description.clone())
                .compact()
        }
    })
    .keywords([title, description])
}

fn hud_margin_item(slider: Entity<SliderState>) -> SettingItem {
    let title = tr!("app.hud_margin");
    let description = tr!("app.hud_margin_description");
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let value = u16::from_slider(slider.read(cx).value().start());
            SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                .value(format!("{value} px"), ["120 px"])
                .when(value == HudOverlaySettings::DEFAULT_MARGIN_PX, |row| {
                    row.marker(tr!("common.default"))
                })
                .description(description.clone())
                .compact()
        }
    })
    .keywords([title, description])
}

fn hud_duration_item(slider: Entity<SliderState>) -> SettingItem {
    let title = tr!("app.hud_duration");
    let description = tr!("app.hud_duration_description");
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let tenths = u8::from_slider(slider.read(cx).value().start());
            let label = format!("{}.{} s", tenths / 10, tenths % 10);
            SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                .value(label, ["5.0 s"])
                .when(
                    u16::from(tenths) * 100 == HudOverlaySettings::DEFAULT_DURATION_MS,
                    |row| row.marker(tr!("common.default")),
                )
                .description(description.clone())
                .compact()
        }
    })
    .keywords([title, description])
}

fn hud_actions_row(cx: &App) -> gpui::Div {
    let pal = theme::palette(cx);
    let is_default = current_hud(cx).is_default();
    let accent = cx.theme().primary;
    let on_accent = cx.theme().primary_foreground;

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            BaseButton::new("hud-preview-button")
                .debug_selector(|| "hud-preview-button".into())
                .accessibility_label(tr!("app.hud_preview"))
                .px_3()
                .py_1()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(accent)
                .bg(accent)
                .text_caption()
                .text_color(on_accent)
                .cursor_pointer()
                .focus_visible(move |s| s.focus_ring(pal))
                .child(tr!("app.hud_preview"))
                .on_click(|_, _, cx| {
                    if let Some(state) = AppState::try_read(cx) {
                        state.preview_hud_overlay();
                    }
                }),
        )
        .child(
            BaseButton::new("hud-reset-defaults")
                .debug_selector(|| "hud-reset-defaults".into())
                .accessibility_label(tr!("app.hud_reset_defaults"))
                .px_2p5()
                .py_1()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(pal.border)
                .text_caption()
                .text_color(pal.text_primary)
                .bg(pal.control)
                .when(!is_default, |btn| btn.cursor_pointer().pressable_fill(false, pal))
                .when(is_default, |btn| btn.opacity(0.5))
                .disabled(is_default)
                .focus_visible(move |s| s.focus_ring(pal))
                .child(tr!("app.hud_reset_defaults"))
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.commit_hud_overlay(HudOverlaySettings::default())
                    });
                }),
        )
}
