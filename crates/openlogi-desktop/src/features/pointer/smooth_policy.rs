//! Selective per-application smooth-scrolling editor with live target preview.
//!
//! Shared between the device Pointer tab's Scrolling card
//! ([`SmoothPolicyScope::SelectedDevice`]) and `Settings -> General`
//! ([`SmoothPolicyScope::General`]).

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, CursorStyle, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    tooltip::Tooltip,
    v_flex,
};
use openlogi_core::app::{SmoothEvaluation, SmoothReason, SmoothVerdict, normalize_app_pattern};
use openlogi_core::binding::KeyCombo;
use openlogi_core::config::{SmoothWheelMode, SmoothWheelPolicy};

use crate::features::binding_editor::{Recording, RecordsShortcut, ShortcutRecorder};
use crate::features::profiles::{
    AppCatalogPicker, ProfileIconCache, app_pattern_picker_popover, profile_name,
};
use crate::platform::windows_fluent::{
    self, CrosshairEvent, PickedWindowTarget, crosshair_picker_supported,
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
    /// Unified smooth-scrolling policy in `Settings -> General` shared by all mice.
    General,
}

impl SmoothPolicyScope {
    const fn id_prefix(self) -> &'static str {
        match self {
            Self::General => "general-smooth",
        }
    }

    const fn enabled_picker_id(self) -> &'static str {
        match self {
            Self::General => "general-smooth-enabled",
        }
    }

    const fn disabled_picker_id(self) -> &'static str {
        match self {
            Self::General => "general-smooth-disabled",
        }
    }
}

/// Which rule list a section edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PatternKind {
    Enabled,
    Disabled,
}

/// Active drag state for the Windows crosshair window picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum CrosshairState {
    #[default]
    Idle,
    Picking {
        hovered: Option<PickedWindowTarget>,
    },
}

/// Validation feedback for the global smooth-scrolling hotkey recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotkeyRecordError {
    Unsupported,
    ShiftedSymbol,
}

/// Interactive Fluent 2 `SettingsCard`-styled editor for a [`SmoothWheelPolicy`].
pub struct SmoothPolicyEditor {
    scope: SmoothPolicyScope,
    enabled_input: Entity<InputState>,
    disabled_input: Entity<InputState>,
    enabled_catalog: Entity<AppCatalogPicker>,
    disabled_catalog: Entity<AppCatalogPicker>,
    icons: ProfileIconCache,
    crosshair: CrosshairState,
    picked_target: Option<PickedWindowTarget>,
    picker_task: Option<Task<()>>,
    hotkey_focus: FocusHandle,
    hotkey_recorder: Option<ShortcutRecorder>,
    hotkey_error: Option<HotkeyRecordError>,
    #[expect(
        dead_code,
        reason = "held to repaint when enabled picker state changes"
    )]
    enabled_catalog_obs: Subscription,
    #[expect(
        dead_code,
        reason = "held to repaint when excluded picker state changes"
    )]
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
            crosshair: CrosshairState::Idle,
            picked_target: None,
            picker_task: None,
            hotkey_focus: cx.focus_handle(),
            hotkey_recorder: None,
            hotkey_error: None,
            enabled_catalog_obs,
            disabled_catalog_obs,
            state_obs,
        }
    }

    fn toggle_hotkey_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hotkey_recorder.take().is_some() {
            if let Some(state) = AppState::try_read(cx) {
                state.set_smooth_scroll_hotkey_recording(false);
            }
            cx.notify();
            return;
        }
        self.hotkey_error = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(true);
        }
        self.hotkey_recorder = Some(ShortcutRecorder::start(&self.hotkey_focus, window, cx));
        cx.notify();
    }

    fn begin_crosshair_pick(&mut self, cx: &mut Context<Self>) {
        if !crosshair_picker_supported() {
            return;
        }
        self.crosshair = CrosshairState::Picking { hovered: None };
        cx.notify();

        let rx = windows_fluent::start_window_crosshair_pick();
        self.picker_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let mut finished = false;
                let mut latest_hover: Option<Option<PickedWindowTarget>> = None;
                let mut final_pick: Option<Option<PickedWindowTarget>> = None;
                let mut cancelled = false;

                while let Ok(event) = rx.try_recv() {
                    match event {
                        CrosshairEvent::Hover(target) => latest_hover = Some(target),
                        CrosshairEvent::Picked(target) => {
                            final_pick = Some(target);
                            finished = true;
                        }
                        CrosshairEvent::Cancelled => {
                            cancelled = true;
                            finished = true;
                        }
                    }
                }

                if let Some(target) = final_pick {
                    let _ = this.update(cx, |editor, cx| {
                        editor.crosshair = CrosshairState::Idle;
                        if target.is_some() {
                            editor.picked_target = target;
                        }
                        editor.picker_task = None;
                        cx.notify();
                    });
                    break;
                }
                if cancelled {
                    let _ = this.update(cx, |editor, cx| {
                        editor.crosshair = CrosshairState::Idle;
                        editor.picker_task = None;
                        cx.notify();
                    });
                    break;
                }
                if let Some(hovered) = latest_hover {
                    let still_alive = this
                        .update(cx, |editor, cx| {
                            editor.crosshair = CrosshairState::Picking { hovered };
                            cx.notify();
                        })
                        .is_ok();
                    if !still_alive {
                        break;
                    }
                }
                if finished {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
        }));
    }

    fn clear_picked_target(&mut self, cx: &mut Context<Self>) {
        self.picked_target = None;
        cx.notify();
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

impl RecordsShortcut for SmoothPolicyEditor {
    fn shortcut_recorded(
        &mut self,
        recording: Recording,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hotkey_recorder = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(false);
        }
        match recording {
            Recording::Chord(combo) => {
                self.hotkey_error = None;
                AppState::apply(cx, move |state| {
                    state.commit_smooth_scroll_hotkey(Some(combo))
                });
            }
            Recording::Cancelled => {}
            Recording::Unsupported => {
                self.hotkey_error = Some(HotkeyRecordError::Unsupported);
            }
            Recording::ShiftedSymbol => {
                self.hotkey_error = Some(HotkeyRecordError::ShiftedSymbol);
            }
        }
        cx.notify();
    }
}

fn commit_add_pattern(_scope: SmoothPolicyScope, kind: PatternKind, raw: &str, cx: &mut App) {
    let raw = raw.to_string();
    AppState::apply(cx, move |state| match kind {
        PatternKind::Enabled => state.commit_add_smooth_scroll_enabled_app(&raw),
        PatternKind::Disabled => state.commit_add_smooth_scroll_disabled_app(&raw),
    });
}

fn commit_remove_pattern(
    _scope: SmoothPolicyScope,
    kind: PatternKind,
    pattern: &str,
    cx: &mut App,
) {
    let pattern = pattern.to_string();
    AppState::apply(cx, move |state| match kind {
        PatternKind::Enabled => state.commit_remove_smooth_scroll_enabled_app(&pattern),
        PatternKind::Disabled => state.commit_remove_smooth_scroll_disabled_app(&pattern),
    });
}

fn read_snapshot(
    _scope: SmoothPolicyScope,
    cx: &App,
) -> (SmoothWheelPolicy, Option<TargetPreview>) {
    let Some(state) = AppState::try_read(cx) else {
        return (SmoothWheelPolicy::default(), None);
    };
    let policy = state.smooth_scroll_policy();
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
    (policy, preview)
}

fn reason_label(reason: &SmoothReason) -> SharedString {
    match reason {
        SmoothReason::ModeOff => tr!("pointer.smooth_reason_mode_off"),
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
        let (policy, preview) = read_snapshot(scope, cx);

        let mode_group = ButtonGroup::new(SharedString::from(format!("{prefix}-mode")))
            .w_full()
            .outline()
            .child(
                Button::new((prefix, 0usize))
                    .debug_selector(move || format!("{prefix}-mode-off"))
                    .flex_1()
                    .label(tr!("pointer.smooth_mode_off"))
                    .selected(policy.mode == SmoothWheelMode::Off)
                    .selected_segment(policy.mode == SmoothWheelMode::Off, cx),
            )
            .child(
                Button::new((prefix, 1usize))
                    .debug_selector(move || format!("{prefix}-mode-selective"))
                    .flex_1()
                    .label(tr!("pointer.smooth_mode_selective"))
                    .selected(policy.mode == SmoothWheelMode::Selective)
                    .selected_segment(policy.mode == SmoothWheelMode::Selective, cx),
            )
            .on_click(move |indices, _window, cx| {
                let Some(&mode) = indices
                    .first()
                    .and_then(|&index| SmoothWheelMode::ALL.get(index))
                else {
                    return;
                };
                AppState::apply(cx, |state| state.commit_smooth_scroll_mode(mode));
            });

        let hotkey = AppState::try_read(cx).and_then(|state| state.smooth_scroll_hotkey().cloned());
        let hotkey_card = toggle_hotkey_card(
            prefix,
            hotkey.as_ref(),
            &self.hotkey_focus,
            self.hotkey_recorder.is_some(),
            self.hotkey_error,
            pal,
            cx,
        );

        if policy.mode != SmoothWheelMode::Selective {
            return v_flex()
                .w_full()
                .min_w_0()
                .gap_3()
                .child(mode_group)
                .child(hotkey_card)
                .into_any_element();
        }

        let switches_card = settings_subcard(
            pal,
            toggle_row(
                "general-smooth-builtin-browsers-row",
                pal,
                tr!("pointer.smooth_builtin_browsers"),
                tr!("pointer.smooth_builtin_browsers_description"),
                Toggle::new(SharedString::from(format!("{prefix}-builtin-browsers")))
                    .selected(policy.include_builtin_browsers)
                    .on_change(move |include, _window, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_smooth_scroll_builtin_browsers(*include)
                        });
                    }),
            ),
        );

        let live_target_card = if crosshair_picker_supported() {
            crosshair_target_picker_card(
                scope,
                &policy,
                &self.crosshair,
                self.picked_target.as_ref(),
                pal,
                cx,
            )
            .into_any_element()
        } else {
            live_target_indicator(scope, preview.as_ref(), pal).into_any_element()
        };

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
            .child(hotkey_card)
            .child(switches_card)
            .child(live_target_card)
            .child(enabled_card)
            .child(disabled_card)
            .into_any_element()
    }
}

fn hotkey_status_column(
    prefix: &'static str,
    is_recording: bool,
    error: Option<HotkeyRecordError>,
    pal: Palette,
) -> gpui::Div {
    let mut left = v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            div()
                .text_subheading()
                .text_color(pal.text_primary)
                .child(tr!("pointer.smooth_toggle_hotkey")),
        )
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("pointer.smooth_toggle_hotkey_description")),
        );
    if is_recording {
        left = left.child(
            div()
                .debug_selector(move || format!("{prefix}-hotkey-recording"))
                .text_caption()
                .text_color(pal.accent)
                .child(tr!("actions.press_the_shortcut_to_record")),
        );
    } else if let Some(err) = error {
        left = left.child(
            div()
                .debug_selector(move || format!("{prefix}-hotkey-error"))
                .text_caption()
                .text_color(pal.text_danger)
                .child(match err {
                    HotkeyRecordError::Unsupported => {
                        tr!("action_ring.custom_action_invalid_input")
                    }
                    HotkeyRecordError::ShiftedSymbol => {
                        tr!("actions.shifted_symbol_unrecordable")
                    }
                }),
        );
    }
    left
}

fn toggle_hotkey_card(
    prefix: &'static str,
    hotkey: Option<&KeyCombo>,
    focus: &FocusHandle,
    is_recording: bool,
    error: Option<HotkeyRecordError>,
    pal: Palette,
    cx: &mut Context<SmoothPolicyEditor>,
) -> impl IntoElement + use<> {
    let chord_label = hotkey.map_or_else(
        || tr!("pointer.smooth_toggle_hotkey_unset"),
        |combo| SharedString::from(combo.rendered_label()),
    );
    let has_hotkey = hotkey.is_some();
    let left = hotkey_status_column(prefix, is_recording, error, pal);

    let badge = div()
        .debug_selector(move || format!("{prefix}-hotkey-value"))
        .h(px(32.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(pal.control_radius)
        .border_1()
        .selected_border(is_recording, pal)
        .bg(pal.control)
        .font_family(theme::mono_font_family())
        .text_caption()
        .text_color(if has_hotkey {
            pal.text_primary
        } else {
            pal.text_muted
        })
        .child(chord_label);

    let record_btn = div().track_focus(focus).child(
        control_button(SharedString::from(format!("{prefix}-hotkey-record")))
            .debug_selector(move || format!("{prefix}-hotkey-record"))
            .selected(is_recording)
            .label(if is_recording {
                tr!("common.cancel")
            } else {
                tr!("actions.record_shortcut")
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_hotkey_recording(window, cx);
            })),
    );

    let mut controls = h_flex()
        .flex_none()
        .items_center()
        .gap_2()
        .child(badge)
        .child(record_btn);
    if has_hotkey && !is_recording {
        controls = controls.child(
            control_button(SharedString::from(format!("{prefix}-hotkey-clear")))
                .debug_selector(move || format!("{prefix}-hotkey-clear"))
                .label(tr!("pointer.smooth_target_clear"))
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| state.commit_smooth_scroll_hotkey(None));
                }),
        );
    }

    settings_subcard(
        pal,
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_3()
            .flex_wrap()
            .child(left)
            .child(controls),
    )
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

/// Interactive drag-and-drop crosshair window picker (Windows).
#[expect(
    clippy::too_many_lines,
    reason = "composes the crosshair handle, live/pinned process summary, and Allow/Exclude/Clear actions"
)]
fn crosshair_target_picker_card(
    scope: SmoothPolicyScope,
    policy: &SmoothWheelPolicy,
    crosshair: &CrosshairState,
    picked: Option<&PickedWindowTarget>,
    pal: Palette,
    cx: &mut Context<SmoothPolicyEditor>,
) -> impl IntoElement + use<> {
    let prefix = scope.id_prefix();
    let is_picking = matches!(crosshair, CrosshairState::Picking { .. });
    let active_target = match crosshair {
        CrosshairState::Picking { hovered } => hovered.as_ref(),
        CrosshairState::Idle => picked,
    };

    let evaluation = active_target.map(|target| policy.evaluate(Some(&target.executable_name)));
    let header_badge = evaluation.as_ref().map(|eval| {
        let is_smooth = eval.verdict == SmoothVerdict::SmoothHiDpi;
        let text = if is_smooth {
            tr!("pointer.smooth_verdict_hidpi")
        } else {
            tr!("pointer.smooth_verdict_standard")
        };
        (is_smooth, text)
    });

    let reticle_color = if is_picking {
        pal.accent
    } else {
        pal.text_primary
    };
    let crosshair_handle = div()
        .id(SharedString::from(format!("{prefix}-crosshair-handle")))
        .debug_selector(move || format!("{prefix}-crosshair-handle"))
        .size(px(40.))
        .flex_none()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .rounded(pal.control_radius)
        .border_1()
        .selected_border(is_picking, pal)
        .selected_palette_fill(is_picking, pal)
        .when(!is_picking, |el| el.bg(pal.control))
        .cursor(CursorStyle::Crosshair)
        .tooltip(|window, cx| {
            Tooltip::new(tr!("pointer.smooth_crosshair_tooltip")).build(window, cx)
        })
        // Outer circle + 4 crisp crosshair arms drawn geometrically.
        .child(
            div()
                .size(px(16.))
                .rounded_full()
                .border_2()
                .border_color(reticle_color),
        )
        .child(div().absolute().w(px(2.)).h(px(6.)).top(px(6.)).bg(reticle_color))
        .child(
            div()
                .absolute()
                .w(px(2.))
                .h(px(6.))
                .bottom(px(6.))
                .bg(reticle_color),
        )
        .child(div().absolute().h(px(2.)).w(px(6.)).left(px(6.)).bg(reticle_color))
        .child(
            div()
                .absolute()
                .h(px(2.))
                .w(px(6.))
                .right(px(6.))
                .bg(reticle_color),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.begin_crosshair_pick(cx);
            }),
        );

    let summary_body = if is_picking {
        let mut col = v_flex().flex_1().min_w_0().gap_0p5().child(
            div()
                .text_body()
                .text_color(pal.text_primary)
                .child(tr!("pointer.smooth_crosshair_dragging")),
        );
        if let Some(target) = active_target {
            col = col.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .truncate()
                            .text_caption()
                            .text_color(pal.text_primary)
                            .child(target.window_title.clone()),
                    )
                    .child(
                        div()
                            .font_family(theme::mono_font_family())
                            .text_caption()
                            .text_color(pal.accent)
                            .child(target.executable_name.clone()),
                    ),
            );
        }
        col
    } else if let (Some(target), Some(eval)) = (active_target, evaluation.as_ref()) {
        let mut col = v_flex()
            .flex_1()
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
                            .child(target.window_title.clone()),
                    )
                    .child(
                        div()
                            .font_family(theme::mono_font_family())
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(target.executable_name.clone()),
                    ),
            )
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(reason_label(&eval.reason)),
            );
        if target.elevated_above_self {
            col = col.child(
                div()
                    .text_caption()
                    .text_color(pal.accent)
                    .child(tr!("pointer.smooth_target_elevated_note")),
            );
        }
        col
    } else {
        v_flex().flex_1().min_w_0().gap_0p5().child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("pointer.smooth_crosshair_hint")),
        )
    };

    let header = h_flex()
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
                .child(tr!("pointer.smooth_target_picker")),
        )
        .when_some(header_badge, |row, (is_smooth, verdict_text)| {
            row.child(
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
        });

    let actions = (!is_picking).then(|| {
        picked.map(|target| {
            let allow_name = target.executable_name.clone();
            let exclude_name = target.executable_name.clone();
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
                            commit_add_pattern(scope, PatternKind::Enabled, &allow_name, cx);
                        }),
                )
                .child(
                    control_button(SharedString::from(format!("{prefix}-live-exclude")))
                        .debug_selector(move || format!("{prefix}-live-exclude"))
                        .outline()
                        .label(tr!("pointer.smooth_exclude"))
                        .on_click(move |_, _, cx| {
                            commit_add_pattern(scope, PatternKind::Disabled, &exclude_name, cx);
                        }),
                )
                .child(
                    control_button(SharedString::from(format!("{prefix}-live-clear")))
                        .debug_selector(move || format!("{prefix}-live-clear"))
                        .ghost()
                        .label(tr!("pointer.smooth_target_clear"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_picked_target(cx);
                        })),
                )
        })
    });

    settings_subcard(
        pal,
        v_flex()
            .debug_selector(move || format!("{prefix}-live-target"))
            .w_full()
            .min_w_0()
            .gap_2p5()
            .child(header)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .child(crosshair_handle)
                    .child(summary_body),
            )
            .when_some(actions.flatten(), gpui::ParentElement::child),
    )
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
        .h(px(theme::CONTROL_H))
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
            .size(px(theme::COMPACT_CONTROL_H))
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
