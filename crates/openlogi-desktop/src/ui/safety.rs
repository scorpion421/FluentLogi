//! Shared Windows 11 Fluent 2 safety `InfoBar` components for Stage 0 and
//! Stage 2-5 workflows: emergency safe mode banner, non-blocking 15-second
//! revert countdown, Last-Left-Click-Standing critical notice, and per-control
//! tier warnings.

use gpui::{App, FontWeight, InteractiveElement, ParentElement, Styled, div, px};
use gpui_kit::component::{Icon, IconName, button::ButtonVariants as _, h_flex, v_flex};
use openlogi_core::binding::WarningTier;

use crate::state::AppState;
use crate::ui::components::control_button;
use crate::ui::theme::{Palette, Typography as _};

/// Global Fluent 2 `Caution` `InfoBar` shown whenever the agent is in
/// emergency panic safe mode (all custom remaps paused).
#[must_use]
pub(crate) fn panic_safe_mode_banner(pal: Palette, cx: &App) -> Option<gpui::Div> {
    if !AppState::try_read(cx).is_some_and(AppState::is_panic_safe_mode) {
        return None;
    }
    let caution = pal.status_warning;
    Some(
        h_flex()
            .debug_selector(|| "panic-safe-mode-banner".into())
            .flex_shrink_0()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .border_b_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .px_5()
            .py_2p5()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2p5()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_4()
                            .flex_none()
                            .text_color(caution),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_body()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(tr!("safety.safe_mode_banner_title")),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_muted)
                                    .child(tr!("safety.safe_mode_banner_description")),
                            ),
                    ),
            )
            .child(
                control_button("panic-safe-mode-resume")
                    .debug_selector(|| "panic-safe-mode-resume".into())
                    .primary()
                    .label(tr!("safety.resume_remaps"))
                    .on_click(|_, _, cx| {
                        AppState::update(cx, |state, _| state.resume_from_panic());
                    }),
            ),
    )
}

/// Non-blocking inline Fluent 2 `Caution` `InfoBar` with a live 15-second
/// revert countdown whenever a Tier 2 critical control (`LeftClick`,
/// `RightClick`, `Caps Lock`, `Left Shift`, `Left Ctrl`, `Left Win`, `Left
/// Alt`, `Delete`) was just remapped.
#[must_use]
pub(crate) fn pending_safety_revert_banner(pal: Palette, cx: &App) -> Option<gpui::Div> {
    let pending = AppState::try_read(cx)?.pending_safety_revert()?.clone();
    let caution = pal.status_warning;
    let secs = pending.remaining_secs.to_string();
    Some(
        v_flex()
            .debug_selector(|| "safety-revert-infobar".into())
            .w_full()
            .gap_2()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(caution)
            .bg(pal.panel)
            .p_3()
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_4()
                            .flex_none()
                            .text_color(caution),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_body()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(tr!("safety.revert_countdown_title")),
                            )
                            .child(div().text_caption().text_color(pal.text_muted).child(tr!(
                                "safety.revert_countdown_description",
                                seconds => secs.clone()
                            ))),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        control_button("safety-revert-now")
                            .debug_selector(|| "safety-revert-now".into())
                            .outline()
                            .label(tr!("safety.revert_now"))
                            .on_click(|_, _, cx| {
                                AppState::apply(cx, AppState::revert_safety_change_now);
                            }),
                    )
                    .child(
                        control_button("safety-keep-change")
                            .debug_selector(|| "safety-keep-change".into())
                            .primary()
                            .label(tr!("safety.keep_change_seconds", seconds => secs))
                            .on_click(|_, _, cx| {
                                AppState::apply(cx, AppState::confirm_safety_revert);
                            }),
                    ),
            ),
    )
}

/// Inline Fluent 2 `Critical` `InfoBar` shown when the `Last-Left-Click-
/// Standing` invariant blocked a remap that would leave zero reachable left
/// clicks.
#[must_use]
pub(crate) fn last_left_click_blocked_banner(pal: Palette, cx: &App) -> Option<gpui::Div> {
    let message = AppState::try_read(cx)?
        .last_left_click_blocked_notice()?
        .to_owned();
    Some(
        v_flex()
            .debug_selector(|| "last-left-click-blocked-infobar".into())
            .w_full()
            .gap_2()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(pal.text_danger)
            .bg(pal.panel)
            .p_3()
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_4()
                            .flex_none()
                            .text_color(pal.text_danger),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_caption()
                            .text_color(pal.text_primary)
                            .child(message),
                    ),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    control_button("last-left-click-dismiss")
                        .outline()
                        .label(tr!("common.dismiss"))
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::dismiss_left_click_blocked_notice);
                        }),
                ),
            ),
    )
}

/// Compact inline Fluent 2 tier notice for the selected key or mouse button.
#[must_use]
pub(crate) fn control_warning_infobar(tier: WarningTier, pal: Palette) -> Option<gpui::Div> {
    match tier {
        WarningTier::None => None,
        WarningTier::ExtendedInfo => Some(
            h_flex()
                .w_full()
                .items_start()
                .gap_2()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.control)
                .px_2p5()
                .py_2()
                .child(
                    Icon::new(IconName::Info)
                        .size_3p5()
                        .flex_none()
                        .text_color(pal.text_muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("safety.tier1_informational_note")),
                ),
        ),
        WarningTier::CautionRevert15s => {
            let caution = pal.status_warning;
            Some(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .rounded(pal.control_radius)
                    .border_1()
                    .border_color(caution)
                    .bg(pal.control)
                    .px_2p5()
                    .py_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_3p5()
                            .flex_none()
                            .text_color(caution),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_caption()
                            .text_color(pal.text_primary)
                            .child(tr!("safety.tier2_caution_note")),
                    ),
            )
        }
        WarningTier::CriticalGuard => Some(
            h_flex()
                .w_full()
                .items_start()
                .gap_2()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(pal.text_danger)
                .bg(pal.control)
                .px_2p5()
                .py_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size_3p5()
                        .flex_none()
                        .text_color(pal.text_danger),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_primary)
                        .child(tr!("safety.tier3_critical_note")),
                ),
        ),
    }
}

/// Compact muted status badge used for extended/critical badges.
#[must_use]
pub(crate) fn panic_chord_hint(pal: Palette) -> gpui::Div {
    div()
        .w_full()
        .text_caption()
        .text_color(pal.text_muted)
        .pt(px(2.))
        .child(tr!("safety.panic_chord_hint"))
}

/// Non-destructive Fluent 2 `Caution` `InfoBar` shown at the top of the main
/// window whenever a critical firmware flash phase is active or an accidental
/// close attempt was intercepted.
#[must_use]
pub(crate) fn firmware_write_guard_banner(pal: Palette, cx: &App) -> Option<gpui::Div> {
    let state = AppState::try_read(cx)?;
    let writing = state.is_firmware_write_in_progress();
    let blocked = state.firmware_close_blocked_notice();
    if !writing && !blocked {
        return None;
    }
    let device_name = state
        .active_dfu_session()
        .map_or_else(|| "FluentLogi".to_owned(), |s| s.device_name.clone());
    let body = if blocked {
        tr!("firmware.close_guard_blocked_body", device => device_name)
    } else {
        tr!("firmware.close_guard_active_body", device => device_name)
    };
    let mut row = h_flex()
        .debug_selector(|| "firmware-write-guard-banner".into())
        .flex_shrink_0()
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .border_b_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .px_5()
        .py_2p5()
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2p5()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size_4()
                        .flex_none()
                        .text_color(pal.status_warning),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_body()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_primary)
                                .child(tr!("firmware.close_guard_title")),
                        )
                        .child(div().text_caption().text_color(pal.text_muted).child(body)),
                ),
        );
    if blocked {
        row = row.child(
            control_button("firmware-close-guard-dismiss")
                .debug_selector(|| "firmware-close-guard-dismiss".into())
                .outline()
                .label(tr!("common.dismiss"))
                .on_click(|_, _, cx| {
                    AppState::apply(cx, AppState::dismiss_firmware_close_blocked);
                }),
        );
    }
    Some(row)
}
