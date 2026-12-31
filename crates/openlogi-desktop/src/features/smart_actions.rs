//! Windows Fluent 2 Smart Actions 2.0 Studio (`Route::SmartActions`):
//! two-column master-detail workspace for reusable local automations, live
//! input-sequence recording, buttonless global-hotkey and app-event triggers,
//! window management, and native Logitech hardware workflow operations.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyDownEvent, KeyUpEvent, Modifiers, ModifiersChangedEvent, ParentElement as _,
    PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
    v_flex,
};
use openlogi_core::binding::{KeyCombo, KeyboardUsage, WorkflowStep};
use openlogi_core::config::{
    AppLifecycleEvent, SequenceEvent, SequenceModifier, SequenceTiming, SmartAction,
    SmartActionBundle, SmartActionCategory, SmartActionRepeatMode, SmartActionTrigger,
    WindowManagementOp, builtin_smart_action_templates,
};
use openlogi_core::smart_actions::{
    DEFAULT_MAX_LOOP_ITERATIONS, DEFAULT_REPEAT_INTERVAL_MS, DEFAULT_SEQUENCE_FIXED_DELAY_MS,
    MAX_LOOP_ITERATIONS_CAP, MAX_REPEAT_INTERVAL_MS, MIN_REPEAT_INTERVAL_MS,
};
use openlogi_ui::action_icons::SMART_ACTIONS_ICON;

use crate::features::binding_editor::{
    OpenTargetModeSet, OpenTargetState, Recording, RecordsShortcut, ShortcutRecorder,
    open_target_fields,
};
use crate::features::workflow_editor::{
    DELAY_PRESETS_MS, MOUSE_BUTTONS, SYSTEM_STEP_ACTIONS, WorkflowDraft, WorkflowStepKind,
    device_op_matches, device_op_needs_param, device_op_seed, device_workflow_choices,
    mouse_button_short_label, move_step_down, move_step_up, remove_step, step_presentation,
    upsert_step, window_op_label,
};
use crate::state::{AppState, StateEvent};
use crate::ui::action::localized_action_label;
use crate::ui::components::{
    Pill, Toggle, control_button, control_input, info_bar, localize_placeholder,
};
use crate::ui::theme::{
    self, FocusRingStyle as _, Palette, PressableStyle as _, SelectableStyle as _, Typography as _,
};

const STUDIO_LIST_W: f32 = 296.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LibraryFilter {
    #[default]
    All,
    Active,
    Templates,
}

#[derive(Clone)]
struct StudioBanner {
    title: SharedString,
    message: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RepeatChoice {
    Once,
    WhileHeld,
    ToggleLoop,
}

/// Stateful Fluent 2 Smart Actions Studio view.
pub struct SmartActionsPanel {
    focus_handle: FocusHandle,
    hotkey_focus: FocusHandle,
    sequence_focus: FocusHandle,
    filter: LibraryFilter,
    selected_id: Option<String>,
    loaded_id: Option<String>,
    delete_armed: Option<String>,
    banner: Option<StudioBanner>,
    active_hotkey_recorder: Option<ShortcutRecorder>,
    hotkey_error: Option<SharedString>,
    // Live input sequence recorder state.
    sequence_recording: bool,
    sequence_interceptor: Option<Subscription>,
    sequence_focus_out: Option<Subscription>,
    sequence_last_edge_at: Option<Instant>,
    sequence_held_mods: Modifiers,
    sequence_events: Vec<SequenceEvent>,
    sequence_timing: SequenceTiming,
    // App trigger builder state.
    app_event_draft: AppLifecycleEvent,
    app_once_per_session: bool,
    // Step composer state.
    step_draft: WorkflowDraft,
    // Lazy-initialized inputs bound to GPUI Window on first render.
    search_input: Option<Entity<InputState>>,
    name_input: Option<Entity<InputState>>,
    desc_input: Option<Entity<InputState>>,
    app_trigger_input: Option<Entity<InputState>>,
    app_cooldown_input: Option<Entity<InputState>>,
    repeat_interval_input: Option<Entity<InputState>>,
    repeat_cap_input: Option<Entity<InputState>>,
    step_payload_input: Option<Entity<InputState>>,
    step_open_target: Option<Entity<OpenTargetState>>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl Focusable for SmartActionsPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SmartActionsPanel {
    /// Construct the Smart Actions Studio entity and subscribe to library and locale updates.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state_obs = cx.subscribe(&AppState::global(cx), |this, _, event: &StateEvent, cx| {
            if matches!(
                event,
                StateEvent::SmartActionsChanged
                    | StateEvent::BindingsChanged(_)
                    | StateEvent::SettingsChanged
                    | StateEvent::LanguageChanged
            ) {
                this.ensure_valid_selection(cx);
                cx.notify();
            }
        });
        let initial_id =
            AppState::try_read(cx).and_then(|s| s.smart_actions().keys().next().cloned());
        Self {
            focus_handle: cx.focus_handle(),
            hotkey_focus: cx.focus_handle(),
            sequence_focus: cx.focus_handle(),
            filter: LibraryFilter::All,
            selected_id: initial_id,
            loaded_id: None,
            delete_armed: None,
            banner: None,
            active_hotkey_recorder: None,
            hotkey_error: None,
            sequence_recording: false,
            sequence_interceptor: None,
            sequence_focus_out: None,
            sequence_last_edge_at: None,
            sequence_held_mods: Modifiers::default(),
            sequence_events: Vec::new(),
            sequence_timing: SequenceTiming::Recorded,
            app_event_draft: AppLifecycleEvent::Focused,
            app_once_per_session: false,
            step_draft: WorkflowDraft::default(),
            search_input: None,
            name_input: None,
            desc_input: None,
            app_trigger_input: None,
            app_cooldown_input: None,
            repeat_interval_input: None,
            repeat_cap_input: None,
            step_payload_input: None,
            step_open_target: None,
            state_obs,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "lazily initializes all eight window-bound Studio InputState entities and event subscriptions"
    )]
    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_none() {
            let search = cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr!("smart_actions.search_placeholder"))
            });
            cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.search_input = Some(search);
        }
        if self.name_input.is_none() {
            let name_in = cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr!("smart_actions.name_placeholder"))
            });
            cx.subscribe(&name_in, |this, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = input.read(cx).value().trim().to_owned();
                    if !val.is_empty() {
                        this.mutate_selected(cx, |sa| sa.name = val);
                    }
                }
            })
            .detach();
            self.name_input = Some(name_in);
        }
        if self.desc_input.is_none() {
            let desc_in = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr!("smart_actions.description_placeholder"))
            });
            cx.subscribe(&desc_in, |this, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let val = input.read(cx).value().trim().to_owned();
                    this.mutate_selected(cx, |sa| {
                        sa.description = (!val.is_empty()).then_some(val);
                    });
                }
            })
            .detach();
            self.desc_input = Some(desc_in);
        }
        if self.app_trigger_input.is_none() {
            self.app_trigger_input = Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr!("smart_actions.app_placeholder"))
            }));
        }
        if self.app_cooldown_input.is_none() {
            self.app_cooldown_input = Some(cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("0");
                input.set_value("0", window, cx);
                input
            }));
        }
        if self.repeat_interval_input.is_none() {
            let interval_in = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("150");
                input.set_value(DEFAULT_REPEAT_INTERVAL_MS.to_string(), window, cx);
                input
            });
            cx.subscribe(&interval_in, |this, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    && let Ok(ms) = input.read(cx).value().trim().parse::<u32>()
                {
                    let clamped = ms.clamp(MIN_REPEAT_INTERVAL_MS, MAX_REPEAT_INTERVAL_MS);
                    this.mutate_selected(cx, |sa| match &mut sa.repeat_mode {
                        SmartActionRepeatMode::WhileHeld { interval_ms }
                        | SmartActionRepeatMode::ToggleLoop { interval_ms, .. } => {
                            *interval_ms = clamped;
                        }
                        SmartActionRepeatMode::Once => {}
                    });
                }
            })
            .detach();
            self.repeat_interval_input = Some(interval_in);
        }
        if self.repeat_cap_input.is_none() {
            let cap_in = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("500");
                input.set_value(DEFAULT_MAX_LOOP_ITERATIONS.to_string(), window, cx);
                input
            });
            cx.subscribe(&cap_in, |this, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    && let Ok(cap) = input.read(cx).value().trim().parse::<u32>()
                {
                    let clamped = cap.clamp(1, MAX_LOOP_ITERATIONS_CAP);
                    this.mutate_selected(cx, |sa| {
                        if let SmartActionRepeatMode::ToggleLoop { max_iterations, .. } =
                            &mut sa.repeat_mode
                        {
                            *max_iterations = clamped;
                        }
                    });
                }
            })
            .detach();
            self.repeat_cap_input = Some(cap_in);
        }
        if self.step_payload_input.is_none() {
            let payload_in = cx.new(|cx| {
                InputState::new(window, cx).placeholder(WorkflowStepKind::PressKey.placeholder())
            });
            cx.subscribe_in(
                &payload_in,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.submit_step(window, cx);
                    }
                },
            )
            .detach();
            self.step_payload_input = Some(payload_in.clone());
            let view_weak = cx.weak_entity();
            let on_edit: std::rc::Rc<dyn Fn(&mut App)> = std::rc::Rc::new(move |cx| {
                let _ = view_weak.update(cx, |this, cx| {
                    this.step_draft.invalid = false;
                    cx.notify();
                });
            });
            self.step_open_target = Some(cx.new(|cx| {
                OpenTargetState::new_with_input(
                    payload_in,
                    OpenTargetModeSet::FilesystemOnly,
                    "",
                    Some(on_edit),
                    window,
                    cx,
                )
            }));
        }
    }

    fn ensure_valid_selection(&mut self, cx: &App) {
        let Some(state) = AppState::try_read(cx) else {
            return;
        };
        if let Some(sel) = &self.selected_id
            && state.smart_actions().contains_key(sel)
        {
            return;
        }
        self.selected_id = state.smart_actions().keys().next().cloned();
        self.loaded_id = None;
    }

    fn sync_loaded_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_valid_selection(cx);
        if self.loaded_id == self.selected_id {
            return;
        }
        self.stop_sequence_recording(cx);
        if self.active_hotkey_recorder.take().is_some()
            && let Some(state) = AppState::try_read(cx)
        {
            state.set_smooth_scroll_hotkey_recording(false);
        }
        self.delete_armed = None;
        self.loaded_id.clone_from(&self.selected_id);
        self.step_draft = WorkflowDraft::default();
        let selected = self.selected_action(cx);
        if let Some(action) = selected {
            if let Some(name_in) = &self.name_input {
                name_in.update(cx, |i, cx| i.set_value(action.name.clone(), window, cx));
            }
            if let Some(desc_in) = &self.desc_input {
                let d = action.description.unwrap_or_default();
                desc_in.update(cx, |i, cx| i.set_value(d, window, cx));
            }
            let (interval_str, cap_str) = match action.repeat_mode {
                SmartActionRepeatMode::Once => (
                    DEFAULT_REPEAT_INTERVAL_MS.to_string(),
                    DEFAULT_MAX_LOOP_ITERATIONS.to_string(),
                ),
                SmartActionRepeatMode::WhileHeld { interval_ms } => (
                    interval_ms.to_string(),
                    DEFAULT_MAX_LOOP_ITERATIONS.to_string(),
                ),
                SmartActionRepeatMode::ToggleLoop {
                    interval_ms,
                    max_iterations,
                } => (interval_ms.to_string(), max_iterations.to_string()),
            };
            if let Some(int_in) = &self.repeat_interval_input {
                int_in.update(cx, |i, cx| i.set_value(interval_str, window, cx));
            }
            if let Some(cap_in) = &self.repeat_cap_input {
                cap_in.update(cx, |i, cx| i.set_value(cap_str, window, cx));
            }
        }
        if let Some(step_in) = &self.step_payload_input {
            step_in.update(cx, |i, cx| i.set_value("", window, cx));
        }
        if let Some(ot) = &self.step_open_target {
            ot.update(cx, |s, cx| s.reset("", window, cx));
        }
    }

    fn flush_pending_metadata_edits(&mut self, cx: &mut Context<Self>) {
        let Some(mut current) = self.selected_action(cx) else {
            return;
        };
        let mut changed = false;
        if let Some(name_in) = &self.name_input {
            let val = name_in.read(cx).value().trim().to_owned();
            if !val.is_empty() && val != current.name {
                current.name = val;
                changed = true;
            }
        }
        if let Some(desc_in) = &self.desc_input {
            let val = desc_in.read(cx).value().trim().to_owned();
            let next_desc = (!val.is_empty()).then_some(val);
            if next_desc != current.description {
                current.description = next_desc;
                changed = true;
            }
        }
        if changed {
            AppState::apply(cx, |state| state.commit_upsert_smart_action(current));
        }
    }

    fn selected_action(&self, cx: &App) -> Option<SmartAction> {
        let id = self.selected_id.as_ref()?;
        AppState::try_read(cx)?.smart_actions().get(id).cloned()
    }

    fn mutate_selected(&mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut SmartAction)) {
        let Some(mut current) = self.selected_action(cx) else {
            return;
        };
        mutate(&mut current);
        AppState::apply(cx, |state| state.commit_upsert_smart_action(current));
        cx.notify();
    }

    fn create_new_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_pending_metadata_edits(cx);
        let default_name = tr!("smart_actions.default_new_name").to_string();
        let id = AppState::try_read(cx).map_or_else(
            || "new-smart-action".to_owned(),
            |s| s.next_unique_smart_action_id(&default_name),
        );
        let action = SmartAction {
            id: id.clone(),
            name: default_name,
            description: None,
            icon: None,
            enabled: true,
            category: SmartActionCategory::General,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: Vec::new(),
        };
        AppState::apply(cx, |state| state.commit_upsert_smart_action(action));
        self.filter = LibraryFilter::All;
        self.selected_id = Some(id);
        self.loaded_id = None;
        self.sync_loaded_action(window, cx);
        cx.notify();
    }

    fn add_template_to_library(
        &mut self,
        mut template: SmartAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_pending_metadata_edits(cx);
        let id = AppState::try_read(cx).map_or_else(
            || template.id.clone(),
            |s| s.next_unique_smart_action_id(&template.id),
        );
        template.id.clone_from(&id);
        let added_name = template.name.clone();
        AppState::apply(cx, |state| state.commit_upsert_smart_action(template));
        self.filter = LibraryFilter::All;
        self.selected_id = Some(id);
        self.loaded_id = None;
        self.banner = Some(StudioBanner {
            title: tr!("smart_actions.templates_heading"),
            message: tr!("smart_actions.template_added", name => added_name),
        });
        self.sync_loaded_action(window, cx);
        cx.notify();
    }

    fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_pending_metadata_edits(cx);
        let Some(mut copy) = self.selected_action(cx) else {
            return;
        };
        copy.name = format!("{} (2)", copy.name);
        copy.id = AppState::try_read(cx).map_or_else(
            || format!("{}-copy", copy.id),
            |s| s.next_unique_smart_action_id(&copy.name),
        );
        let new_id = copy.id.clone();
        AppState::apply(cx, |state| state.commit_upsert_smart_action(copy));
        self.selected_id = Some(new_id);
        self.loaded_id = None;
        self.sync_loaded_action(window, cx);
        cx.notify();
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_armed = None;
        let Some(id) = self.selected_id.take() else {
            return;
        };
        AppState::apply(cx, |state| state.commit_remove_smart_action(&id));
        self.loaded_id = None;
        self.sync_loaded_action(window, cx);
        cx.notify();
    }

    fn prompt_import_bundle(cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("smart_actions.import_prompt")),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read_res = std::fs::read_to_string(&path);
            let _ = this.update(cx, |panel, cx| match read_res {
                Ok(raw) => match SmartActionBundle::parse_auto(&raw, !cfg!(target_os = "macos")) {
                    Ok(bundle) => {
                        let mut count = 0usize;
                        AppState::apply(cx, |state| {
                            let (n, ev) = state.commit_import_smart_action_bundle(&bundle, false);
                            count = n;
                            ev
                        });
                        panel.banner = Some(StudioBanner {
                            title: tr!("smart_actions.title"),
                            message: tr!("smart_actions.import_success", count => count),
                        });
                        panel.loaded_id = None;
                        cx.notify();
                    }
                    Err(error) => {
                        panel.banner = Some(StudioBanner {
                            title: tr!("smart_actions.title"),
                            message: tr!("smart_actions.io_failed", error => error.to_string()),
                        });
                        cx.notify();
                    }
                },
                Err(error) => {
                    panel.banner = Some(StudioBanner {
                        title: tr!("smart_actions.title"),
                        message: tr!("smart_actions.io_failed", error => error.to_string()),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn prompt_export_bundle(&mut self, only_selected: bool, cx: &mut Context<Self>) {
        let default_dir = openlogi_core::paths::config_path()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = if only_selected {
            self.selected_id.as_deref().map_or_else(
                || "smart-actions.toml".to_owned(),
                |id| format!("{id}.toml"),
            )
        } else {
            "fluentlogi-smart-actions.toml".to_owned()
        };
        let target_id = only_selected.then(|| self.selected_id.clone()).flatten();
        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |panel, cx| {
                let Some(bundle) = AppState::try_read(cx)
                    .map(|s| s.export_smart_action_bundle(target_id.as_deref()))
                else {
                    return;
                };
                let count = bundle.smart_actions.len();
                let is_json = path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
                let serialized = if is_json {
                    bundle.to_json()
                } else {
                    bundle.to_toml()
                };
                match serialized
                    .map_err(|e| e.to_string())
                    .and_then(|body| std::fs::write(&path, body).map_err(|e| e.to_string()))
                {
                    Ok(()) => {
                        panel.banner = Some(StudioBanner {
                            title: tr!("smart_actions.title"),
                            message: tr!(
                                "smart_actions.export_success",
                                count => count,
                                path => path.display().to_string()
                            ),
                        });
                    }
                    Err(err) => {
                        panel.banner = Some(StudioBanner {
                            title: tr!("smart_actions.title"),
                            message: tr!("smart_actions.io_failed", error => err),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_hotkey_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_hotkey_recorder.take().is_some() {
            if let Some(state) = AppState::try_read(cx) {
                state.set_smooth_scroll_hotkey_recording(false);
            }
            cx.notify();
            return;
        }
        self.stop_sequence_recording(cx);
        self.hotkey_error = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(true);
        }
        self.active_hotkey_recorder = Some(ShortcutRecorder::start(&self.hotkey_focus, window, cx));
        cx.notify();
    }

    fn add_app_trigger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app_in) = &self.app_trigger_input else {
            return;
        };
        let app = app_in.read(cx).value().trim().to_owned();
        if app.is_empty() {
            return;
        }
        let cooldown_seconds = self
            .app_cooldown_input
            .as_ref()
            .and_then(|i| i.read(cx).value().trim().parse::<u32>().ok())
            .unwrap_or(0)
            .min(86_400);
        let event = self.app_event_draft;
        let once_per_session = self.app_once_per_session;
        let new_trig = SmartActionTrigger::AppEvent {
            app,
            event,
            cooldown_seconds,
            once_per_session,
        };
        self.mutate_selected(cx, |sa| {
            if !sa.triggers.contains(&new_trig) {
                sa.triggers.push(new_trig);
            }
        });
        if let Some(app_in) = &self.app_trigger_input {
            app_in.update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    fn start_sequence_recording(
        &mut self,
        clear_existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_hotkey_recorder.take().is_some()
            && let Some(state) = AppState::try_read(cx)
        {
            state.set_smooth_scroll_hotkey_recording(false);
        }
        if clear_existing {
            self.sequence_events.clear();
        }
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(true);
        }
        self.sequence_recording = true;
        self.sequence_last_edge_at = Some(Instant::now());
        self.sequence_held_mods = window.modifiers();
        window.focus(&self.sequence_focus, cx);

        let area = self.sequence_focus.clone();
        let target = window.window_handle();
        let view = cx.weak_entity();
        self.sequence_interceptor = Some(cx.intercept_keystrokes(move |ev, win, cx| {
            if win.window_handle() == target && area.contains_focused(win, cx) {
                if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    let _ = view.update(cx, Self::stop_sequence_recording);
                    return;
                }
                cx.stop_propagation();
            }
        }));
        self.sequence_focus_out = Some(cx.on_focus_out(
            &self.sequence_focus,
            window,
            |this, _, _window, cx| {
                this.stop_sequence_recording(cx);
            },
        ));
        cx.notify();
    }

    fn stop_sequence_recording(&mut self, cx: &mut Context<Self>) {
        if !self.sequence_recording {
            return;
        }
        self.sequence_recording = false;
        self.sequence_interceptor = None;
        self.sequence_focus_out = None;
        self.sequence_last_edge_at = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(false);
        }
        cx.notify();
    }

    fn push_recorded_edge(&mut self, edge: SequenceEvent) {
        let now = Instant::now();
        if let Some(prev) = self.sequence_last_edge_at {
            let elapsed_ms = u32::try_from(now.saturating_duration_since(prev).as_millis())
                .unwrap_or(60_000)
                .min(60_000);
            if !self.sequence_events.is_empty() && elapsed_ms >= 5 {
                self.sequence_events.push(SequenceEvent::WaitMs(elapsed_ms));
            }
        }
        self.sequence_last_edge_at = Some(now);
        self.sequence_events.push(edge);
    }

    fn handle_sequence_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sequence_recording {
            return;
        }
        let prev = self.sequence_held_mods;
        let next = event.modifiers;
        self.sequence_held_mods = next;
        for (was_down, is_down, which) in [
            (prev.control, next.control, SequenceModifier::LeftCtrl),
            (prev.shift, next.shift, SequenceModifier::LeftShift),
            (prev.alt, next.alt, SequenceModifier::LeftAlt),
            (prev.platform, next.platform, SequenceModifier::LeftSuper),
        ] {
            if !was_down && is_down {
                self.push_recorded_edge(SequenceEvent::ModifierDown(which));
            } else if was_down && !is_down {
                self.push_recorded_edge(SequenceEvent::ModifierUp(which));
            }
        }
        cx.notify();
    }

    fn handle_sequence_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sequence_recording || event.is_held {
            return;
        }
        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
            self.stop_sequence_recording(cx);
            return;
        }
        if let Some(usage) = parse_gpui_bare_key(&event.keystroke.key) {
            self.push_recorded_edge(SequenceEvent::KeyDown(usage));
            cx.notify();
        }
    }

    fn handle_sequence_key_up(
        &mut self,
        event: &KeyUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sequence_recording {
            return;
        }
        if let Some(usage) = parse_gpui_bare_key(&event.keystroke.key) {
            self.push_recorded_edge(SequenceEvent::KeyUp(usage));
            cx.notify();
        }
    }

    fn insert_recorded_sequence_step(&mut self, cx: &mut Context<Self>) {
        self.stop_sequence_recording(cx);
        if self.sequence_events.is_empty() {
            return;
        }
        let events = std::mem::take(&mut self.sequence_events);
        let timing = self.sequence_timing;
        self.mutate_selected(cx, |sa| {
            sa.steps
                .push(WorkflowStep::InputSequence { events, timing });
        });
    }

    fn submit_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .step_payload_input
            .as_ref()
            .map_or_else(String::new, |i| i.read(cx).value().to_string());
        let step_opt = if self.step_draft.kind == WorkflowStepKind::OpenApplication
            && let Some(ot) = &self.step_open_target
        {
            ot.read(cx)
                .build_target(cx)
                .ok()
                .map(WorkflowStep::OpenApplication)
        } else {
            self.step_draft.build_step(&raw)
        };
        let Some(step) = step_opt else {
            self.step_draft.invalid = true;
            cx.notify();
            return;
        };
        let mut editing = self.step_draft.editing_index;
        self.mutate_selected(cx, |sa| {
            upsert_step(&mut sa.steps, &mut editing, step);
        });
        self.step_draft.editing_index = editing;
        self.step_draft.invalid = false;
        self.step_draft.preserved_sequence = None;
        if let Some(input) = &self.step_payload_input {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        if self.step_draft.kind == WorkflowStepKind::OpenApplication
            && let Some(ot) = &self.step_open_target
        {
            ot.update(cx, |s, cx| s.reset("", window, cx));
        }
        cx.notify();
    }
}

impl RecordsShortcut for SmartActionsPanel {
    fn shortcut_recorded(
        &mut self,
        recording: Recording,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_hotkey_recorder = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(false);
        }
        match recording {
            Recording::Chord(combo) => {
                self.hotkey_error = None;
                let trig = SmartActionTrigger::GlobalHotkey { shortcut: combo };
                self.mutate_selected(cx, |sa| {
                    if !sa.triggers.contains(&trig) {
                        sa.triggers.push(trig);
                    }
                });
            }
            Recording::Cancelled => {
                self.hotkey_error = None;
            }
            Recording::Unsupported => {
                self.hotkey_error = Some(tr!("action_ring.shortcut_unsupported"));
            }
            Recording::ShiftedSymbol => {
                self.hotkey_error = Some(tr!("action_ring.shortcut_shifted_symbol"));
            }
        }
        cx.notify();
    }
}

fn parse_gpui_bare_key(key: &str) -> Option<KeyboardUsage> {
    let token = match key {
        "+" => "Plus",
        other => other,
    };
    token.parse::<KeyCombo>().ok().map(|combo| combo.key())
}

fn category_label(cat: SmartActionCategory) -> SharedString {
    match cat {
        SmartActionCategory::General => tr!("smart_actions.category_general"),
        SmartActionCategory::Productivity => tr!("smart_actions.category_productivity"),
        SmartActionCategory::Meetings => tr!("smart_actions.category_meetings"),
        SmartActionCategory::Creative => tr!("smart_actions.category_creative"),
        SmartActionCategory::WindowLayout => tr!("smart_actions.category_window_layout"),
        SmartActionCategory::System => tr!("smart_actions.category_system"),
    }
}

fn app_event_label(ev: AppLifecycleEvent) -> SharedString {
    match ev {
        AppLifecycleEvent::Focused => tr!("smart_actions.app_event_focused"),
        AppLifecycleEvent::Launched => tr!("smart_actions.app_event_launched"),
        AppLifecycleEvent::Closed => tr!("smart_actions.app_event_closed"),
    }
}

fn format_sequence_chip(ev: SequenceEvent) -> String {
    let key_name = |k: KeyboardUsage| {
        KeyCombo::new(openlogi_core::binding::Modifiers::empty(), k).rendered_label()
    };
    match ev {
        SequenceEvent::KeyDown(k) => format!("Down {}", key_name(k)),
        SequenceEvent::KeyUp(k) => format!("Up {}", key_name(k)),
        SequenceEvent::ModifierDown(m) => format!("Down {}", m.label()),
        SequenceEvent::ModifierUp(m) => format!("Up {}", m.label()),
        SequenceEvent::MouseDown(b) => format!("Down {}", b.click_label()),
        SequenceEvent::MouseUp(b) => format!("Up {}", b.click_label()),
        SequenceEvent::WaitMs(ms) => format!("{ms} ms"),
    }
}

type InspectorRuntimeSnapshot = (bool, Option<String>, Vec<String>, Vec<(String, String)>);

impl Render for SmartActionsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        self.sync_loaded_action(window, cx);

        if let Some(search) = &self.search_input {
            localize_placeholder(search, tr!("smart_actions.search_placeholder"), window, cx);
        }
        if let Some(step_in) = &self.step_payload_input {
            localize_placeholder(step_in, self.step_draft.kind.placeholder(), window, cx);
        }

        let pal = theme::palette(cx);
        let left_rail = self.render_master_rail(pal, cx);
        let right_pane = self.render_detail_inspector(pal, cx);

        h_flex()
            .debug_selector(|| "smart-actions-studio".into())
            .size_full()
            .min_w_0()
            .min_h_0()
            .items_stretch()
            .track_focus(&self.focus_handle)
            .child(left_rail)
            .child(right_pane)
    }
}

impl SmartActionsPanel {
    #[expect(
        clippy::too_many_lines,
        reason = "master rail renders search, filter pills, create/import/export bar, library items, and starter templates"
    )]
    fn render_master_rail(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let query = self
            .search_input
            .as_ref()
            .map_or_else(String::new, |i| i.read(cx).value().trim().to_lowercase());
        let (actions, running_ids): (Vec<SmartAction>, Vec<String>) = AppState::try_read(cx)
            .map_or_else(
                || (Vec::new(), Vec::new()),
                |state| {
                    (
                        state.smart_actions().values().cloned().collect(),
                        state.smart_action_runtime_status().running_ids.clone(),
                    )
                },
            );

        let filtered_actions: Vec<SmartAction> = actions
            .into_iter()
            .filter(|sa| match self.filter {
                LibraryFilter::All => true,
                LibraryFilter::Active => sa.enabled,
                LibraryFilter::Templates => false,
            })
            .filter(|sa| {
                query.is_empty()
                    || sa.name.to_lowercase().contains(&query)
                    || sa.id.to_lowercase().contains(&query)
                    || sa
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            })
            .collect();

        let show_templates = self.filter == LibraryFilter::Templates || filtered_actions.is_empty();
        let templates: Vec<SmartAction> = if show_templates {
            builtin_smart_action_templates()
                .into_iter()
                .filter(|tpl| {
                    query.is_empty()
                        || tpl.name.to_lowercase().contains(&query)
                        || tpl
                            .description
                            .as_deref()
                            .is_some_and(|d| d.to_lowercase().contains(&query))
                })
                .collect()
        } else {
            Vec::new()
        };

        let view = cx.entity();

        v_flex()
            .debug_selector(|| "smart-actions-master-rail".into())
            .w(px(STUDIO_LIST_W))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .border_r_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .p_3()
            .gap_2p5()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        control_button("smart-actions-new")
                            .debug_selector(|| "smart-actions-new".into())
                            .primary()
                            .icon(IconName::Plus)
                            .label(tr!("smart_actions.new_action"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.create_new_action(window, cx);
                            })),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("smart-actions-import")
                                    .debug_selector(|| "smart-actions-import".into())
                                    .outline()
                                    .compact()
                                    .label(tr!("smart_actions.import_button"))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        Self::prompt_import_bundle(cx);
                                    })),
                            )
                            .child(
                                Button::new("smart-actions-export")
                                    .debug_selector(|| "smart-actions-export".into())
                                    .outline()
                                    .compact()
                                    .label(tr!("smart_actions.export_button"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.prompt_export_bundle(false, cx);
                                    })),
                            ),
                    ),
            )
            .when_some(self.search_input.as_ref(), |col, search| {
                col.child(control_input(search).cleanable(true))
            })
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_1()
                    .children(
                        [
                            (LibraryFilter::All, "all", tr!("smart_actions.filter_all")),
                            (
                                LibraryFilter::Active,
                                "active",
                                tr!("smart_actions.filter_active"),
                            ),
                            (
                                LibraryFilter::Templates,
                                "templates",
                                tr!("smart_actions.filter_templates"),
                            ),
                        ]
                        .into_iter()
                        .map(|(mode, slug, label)| {
                            let v = view.clone();
                            Pill::new(SharedString::from(format!("sa-filter-{slug}")), label)
                                .selected(self.filter == mode)
                                .on_click(move |_, _, cx| {
                                    v.update(cx, |this, cx| {
                                        this.filter = mode;
                                        cx.notify();
                                    });
                                })
                        }),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("smart-actions-list-scroll")
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(
                        v_flex()
                            .w_full()
                            .gap_1p5()
                            .when(
                                self.filter != LibraryFilter::Templates
                                    && filtered_actions.is_empty(),
                                |col| {
                                    col.child(
                                        v_flex()
                                            .w_full()
                                            .p_3()
                                            .gap_1()
                                            .rounded(pal.card_radius)
                                            .border_1()
                                            .border_color(pal.border)
                                            .bg(pal.control)
                                            .child(
                                                div()
                                                    .text_body()
                                                    .text_color(pal.text_primary)
                                                    .child(tr!("smart_actions.empty_library_title")),
                                            )
                                            .child(
                                                div()
                                                    .text_caption()
                                                    .text_color(pal.text_muted)
                                                    .child(tr!(
                                                        "smart_actions.empty_library_description"
                                                    )),
                                            ),
                                    )
                                },
                            )
                            .children(filtered_actions.into_iter().map(|sa| {
                                let selected = self.selected_id.as_deref() == Some(sa.id.as_str());
                                let is_running = running_ids.contains(&sa.id);
                                let select_id = sa.id.clone();
                                let toggle_action = sa.clone();
                                let step_count = sa.steps.len();
                                let trig_count = sa.triggers.len();
                                let v_sel = view.clone();
                                let badge_fill = cx.theme().primary;
                                let badge_text = cx.theme().primary_foreground;

                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .px_2p5()
                                    .py_2()
                                    .rounded(pal.control_radius)
                                    .border_1()
                                    .border_color(if selected { pal.accent } else { pal.border })
                                    .selected_palette_fill(selected, pal)
                                    .child(
                                        BaseButton::new(SharedString::from(format!(
                                            "sa-row-{}",
                                            sa.id
                                        )))
                                        .debug_selector({
                                            let id = sa.id.clone();
                                            move || format!("sa-select-{id}")
                                        })
                                        .accessibility_label(sa.name.clone())
                                        .flex()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .items_start()
                                        .gap_0p5()
                                        .rounded(pal.control_radius)
                                        .cursor_pointer()
                                        .pressable_fill(selected, pal)
                                        .focus_visible(move |s| s.focus_ring(pal))
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .min_w_0()
                                                .items_center()
                                                .gap_1p5()
                                                .child(
                                                    svg()
                                                        .path(SMART_ACTIONS_ICON)
                                                        .size_3p5()
                                                        .flex_none()
                                                        .text_color(pal.text_muted),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_body()
                                                        .text_color(pal.text_primary)
                                                        .child(sa.name.clone()),
                                                )
                                                .when(is_running, |row| {
                                                    row.child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded(pal.control_radius)
                                                            .bg(badge_fill)
                                                            .text_caption()
                                                            .text_color(badge_text)
                                                            .child(tr!(
                                                                "smart_actions.running_badge"
                                                            )),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .text_caption()
                                                .text_color(pal.text_muted)
                                                .truncate()
                                                .child(format!(
                                                    "{} · {step_count} steps · {trig_count} triggers",
                                                    category_label(sa.category)
                                                )),
                                        )
                                        .on_click(move |_, window, cx| {
                                            let id = select_id.clone();
                                            v_sel.update(cx, |this, cx| {
                                                this.flush_pending_metadata_edits(cx);
                                                this.selected_id = Some(id);
                                                this.loaded_id = None;
                                                this.sync_loaded_action(window, cx);
                                                cx.notify();
                                            });
                                        }),
                                    )
                                    .child(
                                        Toggle::new(SharedString::from(format!(
                                            "sa-toggle-{}",
                                            sa.id
                                        )))
                                        .selected(sa.enabled)
                                        .on_change(move |enabled, _, cx| {
                                            let mut updated = toggle_action.clone();
                                            updated.enabled = *enabled;
                                            AppState::apply(cx, |state| {
                                                state.commit_upsert_smart_action(updated)
                                            });
                                        }),
                                    )
                            }))
                            .when(!templates.is_empty(), |col| {
                                col.child(
                                    div()
                                        .pt_2()
                                        .text_subheading()
                                        .text_color(pal.text_primary)
                                        .child(tr!("smart_actions.templates_heading")),
                                )
                                .children(templates.into_iter().map(|tpl| {
                                    let v_add = view.clone();
                                    let tpl_to_add = tpl.clone();
                                    v_flex()
                                        .w_full()
                                        .p_2p5()
                                        .gap_1p5()
                                        .rounded(pal.card_radius)
                                        .border_1()
                                        .border_color(pal.border)
                                        .bg(pal.control)
                                        .child(
                                            div()
                                                .text_body()
                                                .text_color(pal.text_primary)
                                                .child(tpl.name.clone()),
                                        )
                                        .when_some(tpl.description.clone(), |c, d| {
                                            c.child(
                                                div()
                                                    .text_caption()
                                                    .text_color(pal.text_muted)
                                                    .child(d),
                                            )
                                        })
                                        .child(
                                            h_flex().w_full().justify_end().child(
                                                Button::new(SharedString::from(format!(
                                                    "sa-add-tpl-{}",
                                                    tpl.id
                                                )))
                                                .debug_selector({
                                                    let id = tpl.id.clone();
                                                    move || format!("sa-add-tpl-{id}")
                                                })
                                                .outline()
                                                .compact()
                                                .icon(IconName::Plus)
                                                .label(tr!("smart_actions.add_template"))
                                                .on_click(move |_, window, cx| {
                                                    let item = tpl_to_add.clone();
                                                    v_add.update(cx, |this, cx| {
                                                        this.add_template_to_library(
                                                            item, window, cx,
                                                        );
                                                    });
                                                }),
                                            ),
                                        )
                                }))
                            }),
                            ),
                    ),
            )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "detail pane renders header, triggers, repeat mode, live sequence recorder, and step builder cards"
    )]
    fn render_detail_inspector(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let Some(action) = self.selected_action(cx) else {
            return v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .gap_3()
                .child(
                    div()
                        .text_body()
                        .text_color(pal.text_muted)
                        .child(tr!("smart_actions.inspector_empty")),
                )
                .when_some(self.banner.clone(), |col, banner| {
                    col.child(info_bar(
                        "sa-empty-banner",
                        pal,
                        banner.title,
                        banner.message,
                        tr!("common.done"),
                        cx.listener(|this, _, _, cx| {
                            this.banner = None;
                            cx.notify();
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.banner = None;
                            cx.notify();
                        }),
                    ))
                });
        };

        let (any_running, conflict_msg, bound_hw, recent_apps): InspectorRuntimeSnapshot =
            AppState::try_read(cx).map_or_else(
                || (false, None, Vec::new(), Vec::new()),
                |state| {
                    let status = state.smart_action_runtime_status();
                    (
                        !status.running_ids.is_empty(),
                        status.hotkey_conflicts.get(&action.id).cloned(),
                        state.bound_hardware_for_smart_action(&action.id),
                        state
                            .recent_apps()
                            .take(5)
                            .map(|(id, name)| (id.to_owned(), name.to_owned()))
                            .collect(),
                    )
                },
            );

        let view = cx.entity();
        let test_id = action.id.clone();
        let delete_armed = self.delete_armed.as_deref() == Some(action.id.as_str());
        let arm_delete_id = action.id.clone();
        let on_arm_delete = cx.listener(move |this, _, _, cx| {
            this.delete_armed = Some(arm_delete_id.clone());
            cx.notify();
        });

        let header_card = studio_card(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .max_w_full()
                                .truncate()
                                .text_heading()
                                .text_color(pal.text_primary)
                                .child(action.name.clone()),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    control_button("sa-test-run")
                                        .debug_selector(|| "sa-test-run".into())
                                        .primary()
                                        .disabled(action.steps.is_empty())
                                        .label(tr!("smart_actions.test_run"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.flush_pending_metadata_edits(cx);
                                            if let Some(state) = AppState::try_read(cx) {
                                                state.test_run_smart_action(test_id.clone());
                                            }
                                        })),
                                )
                                .when(any_running, |row| {
                                    row.child(
                                        control_button("sa-stop-active")
                                            .debug_selector(|| "sa-stop-active".into())
                                            .outline()
                                            .label(tr!("smart_actions.stop_active"))
                                            .on_click(|_, _, cx| {
                                                if let Some(state) = AppState::try_read(cx) {
                                                    state.stop_active_smart_actions();
                                                }
                                            }),
                                    )
                                })
                                .child(
                                    control_button("sa-duplicate")
                                        .outline()
                                        .label(tr!("smart_actions.duplicate_action"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.duplicate_selected(window, cx);
                                        })),
                                )
                                .when(!delete_armed, |row| {
                                    row.child(
                                        control_button("sa-delete")
                                            .debug_selector(|| "sa-delete".into())
                                            .outline()
                                            .label(tr!("smart_actions.delete_action"))
                                            .on_click(on_arm_delete),
                                    )
                                })
                                .when(delete_armed, |row| {
                                    row.child(
                                        control_button("sa-delete-confirm")
                                            .debug_selector(|| "sa-delete-confirm".into())
                                            .danger()
                                            .label(tr!("smart_actions.delete_action"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.delete_selected(window, cx);
                                            })),
                                    )
                                    .child(
                                        control_button("sa-delete-cancel")
                                            .debug_selector(|| "sa-delete-cancel".into())
                                            .ghost()
                                            .label(tr!("common.cancel"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.delete_armed = None;
                                                cx.notify();
                                            })),
                                    )
                                }),
                        ),
                )
                .when_some(self.name_input.as_ref(), |col, name_in| {
                    col.child(labeled_field(
                        tr!("smart_actions.name_label"),
                        control_input(name_in),
                        pal,
                    ))
                })
                .when_some(self.desc_input.as_ref(), |col, desc_in| {
                    col.child(labeled_field(
                        tr!("smart_actions.description_label"),
                        control_input(desc_in),
                        pal,
                    ))
                })
                .child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("smart_actions.category_label")),
                        )
                        .child(h_flex().w_full().flex_wrap().gap_1().children(
                            SmartActionCategory::ALL.into_iter().map(|cat| {
                                let v = view.clone();
                                Pill::new(
                                    SharedString::from(format!("sa-cat-{cat:?}")),
                                    category_label(cat),
                                )
                                .selected(action.category == cat)
                                .on_click(move |_, _, cx| {
                                    v.update(cx, |this, cx| {
                                        this.mutate_selected(cx, |sa| sa.category = cat);
                                    });
                                })
                            }),
                        )),
                ),
        );

        let triggers_card = self.render_triggers_card(
            &action,
            conflict_msg.as_deref(),
            &bound_hw,
            &recent_apps,
            pal,
            cx,
        );
        let repeat_card = self.render_repeat_card(&action, pal, cx);
        let recorder_card = self.render_sequence_recorder_card(pal, cx);
        let steps_card = self.render_steps_card(&action, pal, cx);

        v_flex().flex_1().h_full().min_w_0().min_h_0().child(
            div()
                .id("smart-actions-inspector-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p_5()
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(860.0))
                        .gap_4()
                        .when_some(self.banner.clone(), |col, banner| {
                            col.child(info_bar(
                                "sa-banner",
                                pal,
                                banner.title,
                                banner.message,
                                tr!("common.done"),
                                cx.listener(|this, _, _, cx| {
                                    this.banner = None;
                                    cx.notify();
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.banner = None;
                                    cx.notify();
                                }),
                            ))
                        })
                        .child(header_card)
                        .child(triggers_card)
                        .child(repeat_card)
                        .child(recorder_card)
                        .child(steps_card),
                ),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "triggers card groups global shortcuts, app lifecycle rules, and reverse hardware bindings"
    )]
    fn render_triggers_card(
        &self,
        action: &SmartAction,
        conflict_msg: Option<&str>,
        bound_hw: &[String],
        recent_apps: &[(String, String)],
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let recording_hk = self.active_hotkey_recorder.is_some();
        let view = cx.entity();

        let hotkey_rows: Vec<_> = action
            .triggers
            .iter()
            .enumerate()
            .filter_map(|(idx, trig)| match trig {
                SmartActionTrigger::GlobalHotkey { shortcut } => {
                    let v = view.clone();
                    Some(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .px_2p5()
                            .py_1()
                            .rounded(pal.control_radius)
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.control)
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(shortcut.rendered_label()),
                            )
                            .child(
                                Button::new(("sa-rm-hk", idx))
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Close)
                                    .on_click(move |_, _, cx| {
                                        v.update(cx, |this, cx| {
                                            this.mutate_selected(cx, |sa| {
                                                if idx < sa.triggers.len() {
                                                    sa.triggers.remove(idx);
                                                }
                                            });
                                        });
                                    }),
                            ),
                    )
                }
                SmartActionTrigger::AppEvent { .. } => None,
            })
            .collect();

        let app_rows: Vec<_> = action
            .triggers
            .iter()
            .enumerate()
            .filter_map(|(idx, trig)| match trig {
                SmartActionTrigger::AppEvent {
                    app,
                    event,
                    cooldown_seconds,
                    once_per_session,
                } => {
                    let v = view.clone();
                    let mut summary = format!("{} · {}", app, app_event_label(*event));
                    if *cooldown_seconds > 0 {
                        let _ = write!(summary, " · {cooldown_seconds}s");
                    }
                    if *once_per_session {
                        let _ = write!(summary, " · {}", tr!("smart_actions.app_once_per_session"));
                    }
                    Some(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2p5()
                            .py_1p5()
                            .rounded(pal.control_radius)
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.control)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(summary),
                            )
                            .child(
                                Button::new(("sa-rm-app-trig", idx))
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Close)
                                    .on_click(move |_, _, cx| {
                                        v.update(cx, |this, cx| {
                                            this.mutate_selected(cx, |sa| {
                                                if idx < sa.triggers.len() {
                                                    sa.triggers.remove(idx);
                                                }
                                            });
                                        });
                                    }),
                            ),
                    )
                }
                SmartActionTrigger::GlobalHotkey { .. } => None,
            })
            .collect();

        studio_card(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(card_heading(
                    tr!("smart_actions.triggers_title"),
                    tr!("smart_actions.triggers_description"),
                    pal,
                ))
                // Global hotkeys
                .child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(pal.text_muted)
                                        .child(tr!("smart_actions.global_hotkey_heading")),
                                )
                                .child(
                                    div().track_focus(&self.hotkey_focus).child(
                                        Button::new("sa-record-hotkey")
                                            .debug_selector(|| "sa-record-hotkey".into())
                                            .outline()
                                            .compact()
                                            .selected(recording_hk)
                                            .label(if recording_hk {
                                                tr!("action_ring.press_shortcut_prompt")
                                            } else {
                                                tr!("smart_actions.add_global_hotkey")
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_hotkey_recording(window, cx);
                                            })),
                                    ),
                                ),
                        )
                        .when(!hotkey_rows.is_empty(), |col| {
                            col.child(h_flex().w_full().flex_wrap().gap_1p5().children(hotkey_rows))
                        })
                        .when_some(self.hotkey_error.clone(), |col, err| {
                            col.child(div().text_caption().text_color(pal.text_danger).child(err))
                        })
                        .when_some(conflict_msg, |col, conflict| {
                            col.child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_danger)
                                    .child(tr!(
                                        "smart_actions.hotkey_conflict_warning",
                                        shortcut => conflict
                                    )),
                            )
                        }),
                )
                // App lifecycle triggers
                .child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("smart_actions.app_triggers_heading")),
                        )
                        .when(!app_rows.is_empty(), |col| {
                            col.child(v_flex().w_full().gap_1().children(app_rows))
                        })
                        .when(!recent_apps.is_empty(), |col| {
                            col.child(
                                h_flex().w_full().flex_wrap().gap_1().children(
                                    recent_apps.iter().enumerate().map(|(ix, (app_id, name))| {
                                        let fill_id = app_id.clone();
                                        let app_in = self.app_trigger_input.clone();
                                        Pill::new(("sa-recent-app", ix), SharedString::from(name.clone()))
                                            .on_click(move |_, window, cx| {
                                                if let Some(inp) = &app_in {
                                                    let v = fill_id.clone();
                                                    inp.update(cx, |i, cx| i.set_value(v, window, cx));
                                                }
                                            })
                                    }),
                                ),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .when_some(self.app_trigger_input.as_ref(), |row, app_in| {
                                    row.child(div().flex_1().min_w(px(180.)).child(control_input(app_in)))
                                })
                                .children(AppLifecycleEvent::ALL.into_iter().map(|ev| {
                                    let v = view.clone();
                                    Pill::new(
                                        SharedString::from(format!("sa-appev-{ev:?}")),
                                        app_event_label(ev),
                                    )
                                    .selected(self.app_event_draft == ev)
                                    .on_click(move |_, _, cx| {
                                        v.update(cx, |this, cx| {
                                            this.app_event_draft = ev;
                                            cx.notify();
                                        });
                                    })
                                })),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_caption()
                                                .text_color(pal.text_muted)
                                                .child(tr!("smart_actions.app_cooldown_label")),
                                        )
                                        .when_some(self.app_cooldown_input.as_ref(), |row, cd_in| {
                                            row.child(div().w(px(72.)).child(control_input(cd_in)))
                                        })
                                        .child(
                                            Toggle::new("sa-app-once-session")
                                                .selected(self.app_once_per_session)
                                                .label(Some(tr!("smart_actions.app_once_per_session")))
                                                .on_change({
                                                    let v = view.clone();
                                                    move |on, _, cx| {
                                                        let on = *on;
                                                        v.update(cx, |this, cx| {
                                                            this.app_once_per_session = on;
                                                            cx.notify();
                                                        });
                                                    }
                                                }),
                                        ),
                                )
                                .child(
                                    Button::new("sa-add-app-trigger")
                                        .debug_selector(|| "sa-add-app-trigger".into())
                                        .outline()
                                        .compact()
                                        .label(tr!("smart_actions.add_app_trigger"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_app_trigger(window, cx);
                                        })),
                                ),
                        ),
                )
                // Reverse hardware bindings
                .child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("smart_actions.bound_hardware_heading")),
                        )
                        .child(if bound_hw.is_empty() {
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("smart_actions.no_bound_hardware"))
                                .into_any_element()
                        } else {
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .gap_1p5()
                                .children(bound_hw.iter().map(|badge| {
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(pal.control_radius)
                                        .border_1()
                                        .border_color(pal.border)
                                        .bg(pal.control)
                                        .text_caption()
                                        .text_color(pal.text_primary)
                                        .child(badge.clone())
                                }))
                                .into_any_element()
                        }),
                ),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders repeat mode selector pills alongside conditional interval and safety-cap inputs"
    )]
    fn render_repeat_card(
        &self,
        action: &SmartAction,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let current_choice = match action.repeat_mode {
            SmartActionRepeatMode::Once => RepeatChoice::Once,
            SmartActionRepeatMode::WhileHeld { .. } => RepeatChoice::WhileHeld,
            SmartActionRepeatMode::ToggleLoop { .. } => RepeatChoice::ToggleLoop,
        };
        let view = cx.entity();

        studio_card(
            pal,
            v_flex()
                .w_full()
                .gap_2p5()
                .child(
                    div()
                        .text_subheading()
                        .text_color(pal.text_primary)
                        .child(tr!("smart_actions.repeat_title")),
                )
                .child(
                    h_flex().w_full().flex_wrap().gap_1p5().children(
                        [
                            (RepeatChoice::Once, "once", tr!("smart_actions.repeat_once")),
                            (
                                RepeatChoice::WhileHeld,
                                "held",
                                tr!("smart_actions.repeat_while_held"),
                            ),
                            (
                                RepeatChoice::ToggleLoop,
                                "loop",
                                tr!("smart_actions.repeat_toggle_loop"),
                            ),
                        ]
                        .into_iter()
                        .map(|(choice, slug, label)| {
                            let v = view.clone();
                            Pill::new(SharedString::from(format!("sa-repeat-{slug}")), label)
                                .selected(current_choice == choice)
                                .on_click(move |_, _, cx| {
                                    v.update(cx, |this, cx| {
                                        let interval = this
                                            .repeat_interval_input
                                            .as_ref()
                                            .and_then(|i| i.read(cx).value().trim().parse().ok())
                                            .unwrap_or(DEFAULT_REPEAT_INTERVAL_MS);
                                        let cap = this
                                            .repeat_cap_input
                                            .as_ref()
                                            .and_then(|i| i.read(cx).value().trim().parse().ok())
                                            .unwrap_or(DEFAULT_MAX_LOOP_ITERATIONS);
                                        let next = match choice {
                                            RepeatChoice::Once => SmartActionRepeatMode::Once,
                                            RepeatChoice::WhileHeld => {
                                                SmartActionRepeatMode::WhileHeld {
                                                    interval_ms: interval,
                                                }
                                            }
                                            RepeatChoice::ToggleLoop => {
                                                SmartActionRepeatMode::ToggleLoop {
                                                    interval_ms: interval,
                                                    max_iterations: cap,
                                                }
                                            }
                                        }
                                        .clamped();
                                        this.mutate_selected(cx, |sa| sa.repeat_mode = next);
                                    });
                                })
                        }),
                    ),
                )
                .when(current_choice != RepeatChoice::Once, |col| {
                    col.child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .when_some(self.repeat_interval_input.as_ref(), |row, int_in| {
                                row.child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_caption()
                                                .text_color(pal.text_muted)
                                                .child(tr!("smart_actions.repeat_interval_ms")),
                                        )
                                        .child(div().w(px(92.)).child(control_input(int_in))),
                                )
                            })
                            .when(current_choice == RepeatChoice::ToggleLoop, |row| {
                                row.when_some(self.repeat_cap_input.as_ref(), |r, cap_in| {
                                    r.child(
                                        h_flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_caption()
                                                    .text_color(pal.text_muted)
                                                    .child(tr!(
                                                        "smart_actions.repeat_max_iterations"
                                                    )),
                                            )
                                            .child(div().w(px(92.)).child(control_input(cap_in))),
                                    )
                                })
                            }),
                    )
                }),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders live sequence recorder controls, timing mode pills, and interactive event chips"
    )]
    fn render_sequence_recorder_card(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let view = cx.entity();
        let recording = self.sequence_recording;
        let has_events = !self.sequence_events.is_empty();

        studio_card(
            pal,
            v_flex()
                .debug_selector(|| "sa-sequence-recorder-card".into())
                .w_full()
                .gap_2p5()
                .track_focus(&self.sequence_focus)
                .on_modifiers_changed(cx.listener(Self::handle_sequence_modifiers))
                .on_key_down(cx.listener(Self::handle_sequence_key_down))
                .on_key_up(cx.listener(Self::handle_sequence_key_up))
                .child(card_heading(
                    tr!("smart_actions.recorder_title"),
                    tr!("smart_actions.recorder_description"),
                    pal,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .child(if recording {
                                    Button::new("sa-seq-stop")
                                        .debug_selector(|| "sa-seq-stop".into())
                                        .primary()
                                        .compact()
                                        .label(tr!("smart_actions.recorder_stop"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.stop_sequence_recording(cx);
                                        }))
                                } else {
                                    Button::new("sa-seq-start")
                                        .debug_selector(|| "sa-seq-start".into())
                                        .outline()
                                        .compact()
                                        .label(tr!("smart_actions.recorder_start"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.start_sequence_recording(true, window, cx);
                                        }))
                                })
                                .when(!recording && has_events, |row| {
                                    row.child(
                                        Button::new("sa-seq-continue")
                                            .outline()
                                            .compact()
                                            .label(tr!("smart_actions.recorder_continue"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.start_sequence_recording(false, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("sa-seq-clear")
                                            .ghost()
                                            .compact()
                                            .label(tr!("smart_actions.recorder_clear"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.sequence_events.clear();
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                        .child(
                            Button::new("sa-seq-insert")
                                .debug_selector(|| "sa-seq-insert".into())
                                .primary()
                                .compact()
                                .disabled(!has_events)
                                .label(tr!("smart_actions.recorder_insert_step"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.insert_recorded_sequence_step(cx);
                                })),
                        ),
                )
                .child(
                    h_flex().w_full().flex_wrap().gap_1().children(
                        [
                            (
                                SequenceTiming::Recorded,
                                "recorded",
                                tr!("smart_actions.recorder_timing_recorded"),
                            ),
                            (
                                SequenceTiming::FixedDelay {
                                    millis: DEFAULT_SEQUENCE_FIXED_DELAY_MS,
                                },
                                "fixed",
                                tr!("smart_actions.recorder_timing_fixed"),
                            ),
                            (
                                SequenceTiming::Instant,
                                "instant",
                                tr!("smart_actions.recorder_timing_instant"),
                            ),
                        ]
                        .into_iter()
                        .map(|(mode, slug, label)| {
                            let v = view.clone();
                            Pill::new(SharedString::from(format!("sa-seq-timing-{slug}")), label)
                                .selected(self.sequence_timing == mode)
                                .on_click(move |_, _, cx| {
                                    v.update(cx, |this, cx| {
                                        this.sequence_timing = mode;
                                        cx.notify();
                                    });
                                })
                        }),
                    ),
                )
                .child(if has_events {
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap_1()
                        .p_2p5()
                        .rounded(pal.control_radius)
                        .border_1()
                        .border_color(if recording { pal.accent } else { pal.border })
                        .bg(pal.page)
                        .children(self.sequence_events.iter().enumerate().map(|(ix, ev)| {
                            let v = view.clone();
                            let is_wait = matches!(ev, SequenceEvent::WaitMs(_));
                            let chip_text = format_sequence_chip(*ev);
                            let remove_hint = tr!("tray.remove_item");
                            let tooltip_text = format!("{chip_text} ({remove_hint})");
                            BaseButton::new(("sa-seq-chip", ix))
                                .accessibility_label(tooltip_text.clone())
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tooltip_text.clone()).build(window, cx)
                                })
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_0p5()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(pal.border)
                                .bg(if is_wait { pal.muted } else { pal.panel })
                                .text_caption()
                                .text_color(if is_wait {
                                    pal.text_muted
                                } else {
                                    pal.text_primary
                                })
                                .cursor_pointer()
                                .pressable_fill(false, pal)
                                .focus_visible(move |s| s.focus_ring(pal))
                                .child(chip_text)
                                .on_click(move |_, _, cx| {
                                    v.update(cx, |this, cx| {
                                        if ix < this.sequence_events.len() {
                                            this.sequence_events.remove(ix);
                                            cx.notify();
                                        }
                                    });
                                })
                        }))
                        .into_any_element()
                } else {
                    div()
                        .p_2p5()
                        .rounded(pal.control_radius)
                        .border_1()
                        .border_color(if recording { pal.accent } else { pal.border })
                        .bg(pal.page)
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("smart_actions.recorder_empty"))
                        .into_any_element()
                }),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "step builder renders ordered workflow steps and the multi-kind Fluent 2 step composer"
    )]
    fn render_steps_card(
        &self,
        action: &SmartAction,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let view = cx.entity();
        let step_count = action.steps.len();
        let editing = self.step_draft.editing_index;

        let step_rows: Vec<_> = action
            .steps
            .iter()
            .enumerate()
            .map(|(idx, step)| {
                let (kind_label, icon_path, preview) = step_presentation(step);
                let is_editing = editing == Some(idx);
                let step_for_edit = step.clone();
                let v_edit = view.clone();
                let v_up = view.clone();
                let v_down = view.clone();
                let v_rm = view.clone();

                let step_aria = format!("{}. {kind_label}: {preview}", idx + 1);
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .py_1p5()
                    .rounded(pal.control_radius)
                    .border_1()
                    .border_color(if is_editing { pal.accent } else { pal.border })
                    .bg(pal.control)
                    .selected_palette_fill(is_editing, pal)
                    .child(
                        BaseButton::new(("sa-edit-step", idx))
                            .accessibility_label(step_aria)
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .rounded(pal.control_radius)
                            .cursor_pointer()
                            .pressable_fill(is_editing, pal)
                            .focus_visible(move |s| s.focus_ring(pal))
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_muted)
                                    .child(format!("{}.", idx + 1)),
                            )
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size_4()
                                    .flex_none()
                                    .text_color(pal.text_muted),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(pal.text_muted)
                                            .child(kind_label),
                                    )
                                    .child(
                                        div()
                                            .text_body()
                                            .text_color(pal.text_primary)
                                            .truncate()
                                            .child(preview),
                                    ),
                            )
                            .on_click(move |_, window, cx| {
                                let loaded_step = step_for_edit.clone();
                                v_edit.update(cx, |this, cx| {
                                    let seed = this.step_draft.load_step(idx, &loaded_step);
                                    let seed_for_ot = seed.clone();
                                    if let Some(inp) = &this.step_payload_input {
                                        inp.update(cx, |i, cx| i.set_value(seed, window, cx));
                                    }
                                    if this.step_draft.kind == WorkflowStepKind::OpenApplication
                                        && let Some(ot) = &this.step_open_target
                                    {
                                        ot.update(cx, |s, cx| s.reset(&seed_for_ot, window, cx));
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new(("sa-step-up", idx))
                            .ghost()
                            .compact()
                            .disabled(idx == 0)
                            .icon(IconName::ArrowUp)
                            .on_click(move |_, _, cx| {
                                v_up.update(cx, |this, cx| {
                                    let mut ed = this.step_draft.editing_index;
                                    this.mutate_selected(cx, |sa| {
                                        let _ = move_step_up(&mut sa.steps, idx, &mut ed);
                                    });
                                    this.step_draft.editing_index = ed;
                                });
                            }),
                    )
                    .child(
                        Button::new(("sa-step-down", idx))
                            .ghost()
                            .compact()
                            .disabled(idx + 1 >= step_count)
                            .icon(IconName::ArrowDown)
                            .on_click(move |_, _, cx| {
                                v_down.update(cx, |this, cx| {
                                    let mut ed = this.step_draft.editing_index;
                                    this.mutate_selected(cx, |sa| {
                                        let _ = move_step_down(&mut sa.steps, idx, &mut ed);
                                    });
                                    this.step_draft.editing_index = ed;
                                });
                            }),
                    )
                    .child(
                        Button::new(("sa-step-rm", idx))
                            .ghost()
                            .compact()
                            .icon(IconName::Close)
                            .on_click(move |_, _, cx| {
                                v_rm.update(cx, |this, cx| {
                                    let mut ed = this.step_draft.editing_index;
                                    this.mutate_selected(cx, |sa| {
                                        let _ = remove_step(&mut sa.steps, idx, &mut ed);
                                    });
                                    this.step_draft.editing_index = ed;
                                });
                            }),
                    )
            })
            .collect();

        let kind_pills =
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(WorkflowStepKind::ALL.into_iter().map(|kind| {
                    let v = view.clone();
                    Pill::new(
                        SharedString::from(format!("sa-step-kind-{kind:?}")),
                        kind.label(),
                    )
                    .selected(self.step_draft.kind == kind)
                    .on_click(move |_, window, cx| {
                        v.update(cx, |this, cx| {
                            this.step_draft.kind = kind;
                            this.step_draft.invalid = false;
                            if let Some(inp) = &this.step_payload_input {
                                inp.update(cx, |i, cx| {
                                    i.set_value("", window, cx);
                                    if kind != WorkflowStepKind::OpenApplication {
                                        i.set_placeholder(kind.placeholder(), window, cx);
                                    }
                                });
                            }
                            if kind == WorkflowStepKind::OpenApplication
                                && let Some(ot) = &this.step_open_target
                            {
                                ot.update(cx, |s, cx| s.reset("", window, cx));
                            }
                            cx.notify();
                        });
                    })
                }));

        let composer_details = self.render_step_composer_details(pal, cx);

        studio_card(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(card_heading(
                    tr!("smart_actions.steps_title"),
                    tr!("smart_actions.steps_description"),
                    pal,
                ))
                .when(!step_rows.is_empty(), |col| {
                    col.child(v_flex().w_full().gap_1p5().children(step_rows))
                })
                .child(
                    v_flex()
                        .w_full()
                        .gap_2p5()
                        .p_3()
                        .rounded(pal.control_radius)
                        .border_1()
                        .border_color(pal.border)
                        .bg(pal.page)
                        .child(kind_pills)
                        .child(composer_details)
                        .when(self.step_draft.invalid, |col| {
                            col.child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_danger)
                                    .child(tr!("action_ring.custom_action_invalid_input")),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .gap_2()
                                .when(editing.is_some(), |row| {
                                    row.child(
                                        Button::new("sa-cancel-step-edit")
                                            .ghost()
                                            .compact()
                                            .label(tr!("common.cancel"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.step_draft.clear_edit();
                                                if let Some(inp) = &this.step_payload_input {
                                                    inp.update(cx, |i, cx| {
                                                        i.set_value("", window, cx);
                                                    });
                                                }
                                                if let Some(ot) = &this.step_open_target {
                                                    ot.update(cx, |s, cx| s.reset("", window, cx));
                                                }
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("sa-submit-step")
                                        .debug_selector(|| "sa-submit-step".into())
                                        .primary()
                                        .compact()
                                        .label(if editing.is_some() {
                                            tr!("common.save")
                                        } else {
                                            tr!("actions.add_workflow_step")
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_step(window, cx);
                                        })),
                                ),
                        ),
                ),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders dedicated Fluent 2 controls for each WorkflowStepKind variant"
    )]
    fn render_step_composer_details(
        &self,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let view = cx.entity();
        match self.step_draft.kind {
            WorkflowStepKind::ClickMouse => h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(MOUSE_BUTTONS.into_iter().map(|btn| {
                    let v = view.clone();
                    Pill::new(
                        SharedString::from(format!("sa-mouse-{btn:?}")),
                        mouse_button_short_label(btn),
                    )
                    .selected(self.step_draft.mouse_button == btn)
                    .on_click(move |_, _, cx| {
                        v.update(cx, |this, cx| {
                            this.step_draft.mouse_button = btn;
                            cx.notify();
                        });
                    })
                }))
                .into_any_element(),
            WorkflowStepKind::Delay => v_flex()
                .w_full()
                .gap_1p5()
                .child(h_flex().w_full().flex_wrap().gap_1().children(
                    DELAY_PRESETS_MS.into_iter().map(|ms| {
                        let v = view.clone();
                        Pill::new(
                            SharedString::from(format!("sa-delay-{ms}")),
                            SharedString::from(format!("{ms} ms")),
                        )
                        .selected(self.step_draft.delay_ms == ms)
                        .on_click(move |_, window, cx| {
                            v.update(cx, |this, cx| {
                                this.step_draft.delay_ms = ms;
                                if let Some(inp) = &this.step_payload_input {
                                    inp.update(cx, |i, cx| {
                                        i.set_value(ms.to_string(), window, cx);
                                    });
                                }
                                cx.notify();
                            });
                        })
                    }),
                ))
                .when_some(self.step_payload_input.as_ref(), |col, inp| {
                    col.child(control_input(inp).cleanable(true))
                })
                .into_any_element(),
            WorkflowStepKind::WindowManagement => v_flex()
                .w_full()
                .gap_1p5()
                .child(h_flex().w_full().flex_wrap().gap_1().children(
                    WindowManagementOp::ALL.into_iter().map(|op| {
                        let v = view.clone();
                        Pill::new(
                            SharedString::from(format!("sa-winop-{op:?}")),
                            window_op_label(op),
                        )
                        .selected(self.step_draft.window_op == op)
                        .on_click(move |_, _, cx| {
                            v.update(cx, |this, cx| {
                                this.step_draft.window_op = op;
                                cx.notify();
                            });
                        })
                    }),
                ))
                .when_some(self.step_payload_input.as_ref(), |col, inp| {
                    col.child(control_input(inp).cleanable(true))
                })
                .into_any_element(),
            WorkflowStepKind::SystemAction => h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(SYSTEM_STEP_ACTIONS.iter().enumerate().map(|(ix, act)| {
                    let v = view.clone();
                    let chosen = act.clone();
                    let selected = self.step_draft.system_action == *act;
                    Pill::new(("sa-sysact", ix), localized_action_label(act))
                        .selected(selected)
                        .on_click(move |_, _, cx| {
                            let c = chosen.clone();
                            v.update(cx, |this, cx| {
                                this.step_draft.system_action = c;
                                cx.notify();
                            });
                        })
                }))
                .into_any_element(),
            WorkflowStepKind::DeviceControl => {
                let needs_param = device_op_needs_param(&self.step_draft.device_op);
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(h_flex().w_full().flex_wrap().gap_1().children(
                        device_workflow_choices().into_iter().map(|(slug, label, op)| {
                            let v = view.clone();
                            let selected = device_op_matches(&self.step_draft.device_op, &op);
                            let seed = device_op_seed(&op);
                            Pill::new(SharedString::from(format!("sa-devop-{slug}")), label)
                                .selected(selected)
                                .on_click(move |_, window, cx| {
                                    let next_op = op.clone();
                                    let s = seed.clone();
                                    v.update(cx, |this, cx| {
                                        this.step_draft.device_op = next_op;
                                        if let Some(inp) = &this.step_payload_input {
                                            inp.update(cx, |i, cx| {
                                                i.set_value(s, window, cx);
                                            });
                                        }
                                        cx.notify();
                                    });
                                })
                        }),
                    ))
                    .when(needs_param, |col| {
                        col.when_some(self.step_payload_input.as_ref(), |c, inp| {
                            c.child(control_input(inp).cleanable(true))
                        })
                    })
                    .into_any_element()
            }
            WorkflowStepKind::OpenApplication => self.step_open_target.as_ref().map_or_else(
                || div().into_any_element(),
                |ot| open_target_fields("sa-step", ot, pal).into_any_element(),
            ),
            WorkflowStepKind::PressKey
            | WorkflowStepKind::TypeText
            | WorkflowStepKind::OpenUrl
            | WorkflowStepKind::RunShellCommand => self.step_payload_input.as_ref().map_or_else(
                || div().into_any_element(),
                |inp| control_input(inp).cleanable(true).into_any_element(),
            ),
            WorkflowStepKind::InputSequence => div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("smart_actions.recorder_description"))
                .into_any_element(),
        }
    }
}

fn studio_card(pal: Palette, body: impl IntoElement) -> gpui::Div {
    v_flex()
        .w_full()
        .p_4()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(body)
}

fn card_heading(title: SharedString, subtitle: SharedString, pal: Palette) -> gpui::Div {
    v_flex()
        .w_full()
        .gap_0p5()
        .child(
            div()
                .text_subheading()
                .text_color(pal.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(subtitle),
        )
}

fn labeled_field(label: SharedString, field: impl IntoElement, pal: Palette) -> gpui::Div {
    v_flex()
        .w_full()
        .gap_1()
        .child(div().text_caption().text_color(pal.text_muted).child(label))
        .child(field)
}
