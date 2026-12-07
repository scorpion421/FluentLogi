//! Selective per-application smooth-scrolling editor with live target preview.
//!
//! Shared between the device Pointer tab's Scrolling card
//! ([`SmoothPolicyScope::SelectedDevice`]) and `Settings -> General`
//! ([`SmoothPolicyScope::General`]).

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup},
    h_flex,
    input::{InputEvent, InputState},
    tooltip::Tooltip,
    v_flex,
};
use openlogi_core::app::{
    SmoothEvaluation, SmoothReason, SmoothVerdict, normalize_app_pattern,
};
use openlogi_core::config::{MouseProfileTarget, SmoothWheelMode, SmoothWheelPolicy};

use crate::features::profiles::{
    AppCatalogPicker, ProfileIconCache, app_pattern_picker_popover, profile_name,
};
use crate::state::{AppState, StateEvent};
use crate::ui::components::{
    Toggle, control_button, control_input, localize_placeholder, toggle_row,
};
use crate::ui::theme::{
    self, FocusRingStyle as _, Palette, PressableStyle as _, SelectableStyle as _, Typography as _,
};

/// Which smooth-scrolling policy a [`SmoothPolicyEditor`] reads and mutates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmoothPolicyScope {
    /// App-wide OS-hook smooth scrolling in `Settings -> General`.
    General,
    /// Active mouse's diverted HID++ smooth wheel on the Pointer tab.
    SelectedDevice,
}

impl SmoothPolicyScope {
    const fn id_prefix(self) -> &'static str {
        match self {
            Self::General => "general-smooth",
            Self::SelectedDevice => "device-smooth",
        }
    }

    const fn enabled_picker_id(self) -> &'static str {
        match self {
            Self::General => "general-smooth-enabled",
            Self::SelectedDevice => "device-smooth-enabled",
        }
    }

    const fn disabled_picker_id(self) -> &'static str {
        match self {
            Self::General => "general-smooth-disabled",
            Self::SelectedDevice => "device-smooth-disabled",
        }
    }
}

/// Which rule list a section edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PatternKind {
    Enabled,
    Disabled,
}

/// Interactive Fluent 2 `SettingsCard`-styled editor for a [`SmoothWheelPolicy`].
pub struct SmoothPolicyEditor {
    scope: SmoothPolicyScope,
    enabled_input: Entity<InputState>,
    disabled_input: Entity<InputState>,
    enabled_catalog: Entity<AppCatalogPicker>,
    disabled_catalog: Entity<AppCatalogPicker>,
    icons: ProfileIconCache,
    #[expect(dead_code, reason = "held to repaint when enabled picker state changes")]
    enabled_catalog_obs: Subscription,
    #[expect(dead_code, reason = "held to repaint when excluded picker state changes")]
    disabled_catalog_obs: Subscription,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

#[derive(Clone)]
struct TargetPreview {
    id: String,
    display_name: String,
    executable: String,
    evaluation: SmoothEvaluation,
}

impl SmoothPolicyEditor {
    /// Build a policy editor bound to `scope`.
    pub fn new(
        scope: SmoothPolicyScope,
        icons: ProfileIconCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = tr!("pointer.smooth_pattern_placeholder");
        let enabled_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let disabled_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));

        cx.subscribe_in(
            &enabled_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_input(input, PatternKind::Enabled, window, cx);
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &disabled_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_input(input, PatternKind::Disabled, window, cx);
                }
            },
        )
        .detach();

        let enabled_catalog = cx.new(|cx| AppCatalogPicker::new(icons.clone(), window, cx));
        let disabled_catalog = cx.new(|cx| AppCatalogPicker::new(icons.clone(), window, cx));
        let enabled_catalog_obs = cx.observe(&enabled_catalog, |_, _, cx| cx.notify());
        let disabled_catalog_obs = cx.observe(&disabled_catalog, |_, _, cx| cx.notify());

        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::SettingsChanged
                    | StateEvent::DeviceConfigChanged(_)
                    | StateEvent::ForegroundChanged
                    | StateEvent::LanguageChanged
            )
        });

        Self {
            scope,
            enabled_input,
            disabled_input,
            enabled_catalog,
            disabled_catalog,
            icons,
            enabled_catalog_obs,
            disabled_catalog_obs,
            state_obs,
        }
    }

    fn submit_input(
        &self,
        input: &Entity<InputState>,
        kind: PatternKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = input.read(cx).value().to_string();
        if normalize_app_pattern(&raw).is_empty() {
            return;
        }
        commit_add_pattern(self.scope, kind, &raw, cx);
        input.update(cx, |state, cx| state.set_value("", window, cx));
    }
}

fn commit_add_pattern(scope: SmoothPolicyScope, kind: PatternKind, raw: &str, cx: &mut App) {
    let raw = raw.to_string();
    AppState::apply(cx, move |state| match (scope, kind) {
        (SmoothPolicyScope::General, PatternKind::Enabled) => {
            state.commit_add_smooth_scroll_enabled_app(&raw)
        }
        (SmoothPolicyScope::General, PatternKind::Disabled) => {
            state.commit_add_smooth_scroll_disabled_app(&raw)
        }
        (SmoothPolicyScope::SelectedDevice, PatternKind::Enabled) => {
            state.commit_add_current_smooth_wheel_enabled_app(&raw)
        }
        (SmoothPolicyScope::SelectedDevice, PatternKind::Disabled) => {
            state.commit_add_current_smooth_wheel_disabled_app(&raw)
        }
    });
}

fn commit_remove_pattern(scope: SmoothPolicyScope, kind: PatternKind, pattern: &str, cx: &mut App) {
    let pattern = pattern.to_string();
    AppState::apply(cx, move |state| match (scope, kind) {
        (SmoothPolicyScope::General, PatternKind::Enabled) => {
            state.commit_remove_smooth_scroll_enabled_app(&pattern)
        }
        (SmoothPolicyScope::General, PatternKind::Disabled) => {
            state.commit_remove_smooth_scroll_disabled_app(&pattern)
        }
        (SmoothPolicyScope::SelectedDevice, PatternKind::Enabled) => {
            state.commit_remove_current_smooth_wheel_enabled_app(&pattern)
        }
        (SmoothPolicyScope::SelectedDevice, PatternKind::Disabled) => {
            state.commit_remove_current_smooth_wheel_disabled_app(&pattern)
        }
    });
}

fn read_snapshot(
    scope: SmoothPolicyScope,
    cx: &App,
) -> (SmoothWheelPolicy, bool, MouseProfileTarget, Option<TargetPreview>) {
    let Some(state) = AppState::try_read(cx) else {
        return (
            SmoothWheelPolicy::default(),
            scope == SmoothPolicyScope::General,
            MouseProfileTarget::Pointer,
            None,
        );
    };
    let (policy, available) = match scope {
        SmoothPolicyScope::General => (state.smooth_scroll_policy(), true),
        SmoothPolicyScope::SelectedDevice => (
            state.current_smooth_wheel_policy(),
            state.current_hires_wheel_supported() || state.current_smooth_wheel(),
        ),
    };
    let target_mode = state.app_settings().mouse_profile_target;
    let preview = state.smooth_scroll_target_app().map(|app| {
        let resolved_name = profile_name(state, &app.id);
        let display_name = if app.display_name.is_empty() || app.display_name == app.id {
            resolved_name
        } else {
            app.display_name.clone()
        };
        let executable = normalize_app_pattern(&app.id);
        let evaluation = policy.evaluate(Some(&app.id));
        TargetPreview {
            id: app.id.clone(),
            display_name,
            executable,
            evaluation,
        }
    });
    (policy, available, target_mode, preview)
}

fn reason_label(reason: &SmoothReason) -> SharedString {
    match reason {
        SmoothReason::ModeOff => tr!("pointer.smooth_reason_mode_off"),
        SmoothReason::ModeAlways => tr!("pointer.smooth_reason_mode_always"),
        SmoothReason::NoTargetApp => tr!("pointer.smooth_reason_no_target"),
        SmoothReason::MatchedDisabled(pattern) => {
            tr!("pointer.smooth_reason_disabled", pattern => pattern.clone())
        }
        SmoothReason::MatchedBuiltinBrowser(pattern) => {
            tr!("pointer.smooth_reason_browser", pattern => pattern.clone())
        }
        SmoothReason::MatchedEnabled(pattern) => {
            tr!("pointer.smooth_reason_enabled", pattern => pattern.clone())
        }
        SmoothReason::UnmatchedFallback => tr!("pointer.smooth_reason_unmatched"),
    }
}

impl Render for SmoothPolicyEditor {
    #[expect(
        clippy::too_many_lines,
        reason = "assembles the mode switcher, toggles, live target indicator, and rule cards"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholder = tr!("pointer.smooth_pattern_placeholder");
        localize_placeholder(&self.enabled_input, placeholder.clone(), window, cx);
        localize_placeholder(&self.disabled_input, placeholder, window, cx);

        let pal = theme::palette(cx);
        let scope = self.scope;
        let prefix = scope.id_prefix();
        let (policy, available, profile_target, preview) = read_snapshot(scope, cx);

        let mode_group = ButtonGroup::new(SharedString::from(format!("{prefix}-mode")))
            .w_full()
            .outline()
            .disabled(!available)
            .child(
                Button::new((prefix, 0usize))
                    .debug_selector(move || format!("{prefix}-mode-off"))
                    .flex_1()
                    .label(tr!("pointer.smooth_mode_off"))
                    .selected(policy.mode == SmoothWheelMode::Off)
                    .selected_segment(available && policy.mode == SmoothWheelMode::Off, cx),
            )
            .child(
                Button::new((prefix, 1usize))
                    .debug_selector(move || format!("{prefix}-mode-selective"))
                    .flex_1()
                    .label(tr!("pointer.smooth_mode_selective"))
                    .selected(policy.mode == SmoothWheelMode::Selective)
                    .selected_segment(available && policy.mode == SmoothWheelMode::Selective, cx),
            )
            .child(
                Button::new((prefix, 2usize))
                    .debug_selector(move || format!("{prefix}-mode-always"))
                    .flex_1()
                    .label(tr!("pointer.smooth_mode_always"))
                    .selected(policy.mode == SmoothWheelMode::Always)
                    .selected_segment(available && policy.mode == SmoothWheelMode::Always, cx),
            )
            .on_click(move |indices, window, cx| {
                let Some(&mode) = indices
                    .first()
                    .and_then(|&index| SmoothWheelMode::ALL.get(index))
                else {
                    return;
                };
                match scope {
                    SmoothPolicyScope::General => {
                        AppState::apply(cx, |state| state.commit_smooth_scroll_mode(mode));
                    }
                    SmoothPolicyScope::SelectedDevice => {
                        let gliding = AppState::try_read(cx)
                            .is_some_and(|state| state.current_momentum_scrolling().enabled);
                        if mode == SmoothWheelMode::Off && gliding {
                            super::momentum::confirm_turning_off_with_smooth_wheel(window, cx);
                        } else {
                            AppState::apply(cx, |state| {
                                state.commit_current_smooth_wheel_mode(mode)
                            });
                        }
                    }
                }
            });

        if policy.mode != SmoothWheelMode::Selective {
            return v_flex()
                .w_full()
                .min_w_0()
                .gap_3()
                .child(mode_group)
                .into_any_element();
        }

        let browsers_selector = match scope {
            SmoothPolicyScope::General => "general-smooth-builtin-browsers-row",
            SmoothPolicyScope::SelectedDevice => "device-smooth-builtin-browsers-row",
        };
        let pointer_selector = match scope {
            SmoothPolicyScope::General => "general-smooth-follow-pointer-row",
            SmoothPolicyScope::SelectedDevice => "device-smooth-follow-pointer-row",
        };

        let switches_card = settings_subcard(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(toggle_row(
                    browsers_selector,
                    pal,
                    tr!("pointer.smooth_builtin_browsers"),
                    tr!("pointer.smooth_builtin_browsers_description"),
                    Toggle::new(SharedString::from(format!("{prefix}-builtin-browsers")))
                        .selected(policy.include_builtin_browsers)
                        .on_change(move |include, _window, cx| match scope {
                            SmoothPolicyScope::General => {
                                AppState::apply(cx, |state| {
                                    state.commit_smooth_scroll_builtin_browsers(*include)
                                });
                            }
                            SmoothPolicyScope::SelectedDevice => {
                                AppState::apply(cx, |state| {
                                    state.commit_current_smooth_wheel_builtin_browsers(*include)
                                });
                            }
                        }),
                ))
                .child(div().h(px(1.)).w_full().bg(pal.border))
                .child(toggle_row(
                    pointer_selector,
                    pal,
                    tr!("pointer.smooth_follow_pointer"),
                    tr!("pointer.smooth_follow_pointer_description"),
                    Toggle::new(SharedString::from(format!("{prefix}-follow-pointer")))
                        .selected(profile_target == MouseProfileTarget::Pointer)
                        .on_change(|follow_pointer, _window, cx| {
                            let next = if *follow_pointer {
                                MouseProfileTarget::Pointer
                            } else {
                                MouseProfileTarget::Focused
                            };
                            AppState::apply(cx, |state| state.commit_mouse_profile_target(next));
                        }),
                )),
        );

        let live_target_card = live_target_indicator(scope, preview.as_ref(), pal);

        let enabled_card = pattern_list_card(
            scope,
            PatternKind::Enabled,
            tr!("pointer.smooth_enabled_apps"),
            tr!("pointer.smooth_enabled_apps_description"),
            &policy.enabled_apps,
            &self.enabled_input,
            &self.enabled_catalog,
            &self.icons,
            pal,
            cx,
        );

        let disabled_card = pattern_list_card(
            scope,
            PatternKind::Disabled,
            tr!("pointer.smooth_disabled_apps"),
            tr!("pointer.smooth_disabled_apps_description"),
            &policy.disabled_apps,
            &self.disabled_input,
            &self.disabled_catalog,
            &self.icons,
            pal,
            cx,
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .child(mode_group)
            .child(switches_card)
            .child(live_target_card)
            .child(enabled_card)
            .child(disabled_card)
            .into_any_element()
    }
}

fn settings_subcard(pal: Palette, body: impl IntoElement) -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .p_3()
        .child(body)
}

fn live_target_indicator(
    scope: SmoothPolicyScope,
    preview: Option<&TargetPreview>,
    pal: Palette,
) -> impl IntoElement {
    let prefix = scope.id_prefix();
    let Some(target) = preview else {
        return settings_subcard(
            pal,
            v_flex()
                .debug_selector(move || format!("{prefix}-live-target"))
                .w_full()
                .gap_1()
                .child(
                    div()
                        .text_subheading()
                        .text_color(pal.text_primary)
                        .child(tr!("pointer.smooth_live_target")),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("pointer.smooth_live_target_none")),
                ),
        );
    };

    let is_smooth = target.evaluation.verdict == SmoothVerdict::SmoothHiDpi;
    let verdict_text = if is_smooth {
        tr!("pointer.smooth_verdict_hidpi")
    } else {
        tr!("pointer.smooth_verdict_standard")
    };
    let reason = reason_label(&target.evaluation.reason);

    settings_subcard(
        pal,
        v_flex()
            .debug_selector(move || format!("{prefix}-live-target"))
            .w_full()
            .min_w_0()
            .gap_2p5()
            .child(live_target_header(is_smooth, verdict_text, pal))
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .truncate()
                                    .text_body()
                                    .text_color(pal.text_primary)
                                    .child(target.display_name.clone()),
                            )
                            .when(!target.executable.is_empty(), |row| {
                                row.child(
                                    div()
                                        .font_family(theme::mono_font_family())
                                        .text_caption()
                                        .text_color(pal.text_muted)
                                        .child(target.executable.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(reason),
                    ),
            )
            .child(live_target_actions(scope, &target.id)),
    )
}

fn live_target_header(
    is_smooth: bool,
    verdict_text: SharedString,
    pal: Palette,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_2()
        .flex_wrap()
        .child(
            div()
                .text_subheading()
                .text_color(pal.text_primary)
                .child(tr!("pointer.smooth_live_target")),
        )
        .child(
            h_flex()
                .px_2()
                .py_0p5()
                .rounded(pal.control_radius)
                .selected_border(is_smooth, pal)
                .selected_palette_fill(is_smooth, pal)
                .when(!is_smooth, |badge| badge.bg(pal.muted))
                .text_caption()
                .text_color(pal.text_primary)
                .child(verdict_text),
        )
}

fn live_target_actions(scope: SmoothPolicyScope, target_id: &str) -> impl IntoElement {
    let prefix = scope.id_prefix();
    let allow_id = target_id.to_owned();
    let exclude_id = target_id.to_owned();
    h_flex()
        .w_full()
        .gap_2()
        .flex_wrap()
        .child(
            control_button(SharedString::from(format!("{prefix}-live-allow")))
                .debug_selector(move || format!("{prefix}-live-allow"))
                .outline()
                .label(tr!("pointer.smooth_allow"))
                .on_click(move |_, _, cx| {
                    commit_add_pattern(scope, PatternKind::Enabled, &allow_id, cx);
                }),
        )
        .child(
            control_button(SharedString::from(format!("{prefix}-live-exclude")))
                .debug_selector(move || format!("{prefix}-live-exclude"))
                .outline()
                .label(tr!("pointer.smooth_exclude"))
                .on_click(move |_, _, cx| {
                    commit_add_pattern(scope, PatternKind::Disabled, &exclude_id, cx);
                }),
        )
}

#[expect(
    clippy::too_many_arguments,
    reason = "each argument names one independent binding of the pattern-list section"
)]
fn pattern_list_card(
    scope: SmoothPolicyScope,
    kind: PatternKind,
    heading: SharedString,
    description: SharedString,
    patterns: &[String],
    input: &Entity<InputState>,
    catalog: &Entity<AppCatalogPicker>,
    icons: &ProfileIconCache,
    pal: Palette,
    cx: &mut Context<SmoothPolicyEditor>,
) -> impl IntoElement + use<> {
    let prefix = scope.id_prefix();
    let kind_slug = match kind {
        PatternKind::Enabled => "enabled",
        PatternKind::Disabled => "disabled",
    };
    let picker_id = match kind {
        PatternKind::Enabled => scope.enabled_picker_id(),
        PatternKind::Disabled => scope.disabled_picker_id(),
    };
    let picker = app_pattern_picker_popover(
        picker_id,
        patterns,
        catalog,
        icons,
        move |picked, cx| {
            commit_add_pattern(scope, kind, &picked, cx);
        },
        pal,
        cx,
    );

    let input_for_button = input.clone();
    let chips: Vec<_> = patterns
        .iter()
        .enumerate()
        .map(|(index, pattern)| pattern_chip(scope, kind, index, pattern, pal))
        .collect();

    settings_subcard(
        pal,
        v_flex()
            .w_full()
            .min_w_0()
            .gap_2p5()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .text_subheading()
                            .text_color(pal.text_primary)
                            .child(heading),
                    )
                    .child(picker),
            )
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(description),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(control_input(input).cleanable(true)),
                    )
                    .child(
                        control_button(SharedString::from(format!("{prefix}-{kind_slug}-add")))
                            .debug_selector(move || format!("{prefix}-{kind_slug}-add"))
                            .outline()
                            .label(tr!("common.add"))
                            .on_click(move |_, window, cx| {
                                let raw = input_for_button.read(cx).value().to_string();
                                if normalize_app_pattern(&raw).is_empty() {
                                    return;
                                }
                                commit_add_pattern(scope, kind, &raw, cx);
                                input_for_button
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                            }),
                    ),
            )
            .child(if chips.is_empty() {
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("pointer.smooth_no_apps_configured"))
                    .into_any_element()
            } else {
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .gap_1p5()
                    .children(chips)
                    .into_any_element()
            }),
    )
}

fn pattern_chip(
    scope: SmoothPolicyScope,
    kind: PatternKind,
    index: usize,
    pattern: &str,
    pal: Palette,
) -> impl IntoElement {
    let prefix = scope.id_prefix();
    let kind_slug = match kind {
        PatternKind::Enabled => "enabled",
        PatternKind::Disabled => "disabled",
    };
    let label = pattern.to_string();
    let to_remove = label.clone();
    let remove_a11y = tr!("common.remove_named_item", name => label.clone());
    let tip = remove_a11y.clone();

    h_flex()
        .h(px(28.))
        .max_w_full()
        .min_w_0()
        .pl_2()
        .pr_1()
        .gap_1()
        .items_center()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(theme::mono_font_family())
                .text_caption()
                .text_color(pal.text_primary)
                .child(label),
        )
        .child(
            BaseButton::new(SharedString::from(format!(
                "{prefix}-{kind_slug}-remove-{index}"
            )))
            .debug_selector(move || format!("{prefix}-{kind_slug}-remove-{index}"))
            .accessibility_label(remove_a11y)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .size_5()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(pal.control_radius)
            .text_color(pal.text_muted)
            .cursor_pointer()
            .pressable_fill(false, pal)
            .focus_visible(move |style| style.focus_ring(pal))
            .child(Icon::new(IconName::Close).size_3())
            .on_click(move |_, _, cx| {
                commit_remove_pattern(scope, kind, &to_remove, cx);
            }),
        )
}
