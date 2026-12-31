//! Docked Fluent 2 Binding Inspector for the Actions Ring Studio, unified with
//! the Mouse Buttons and Keyboard Keys inspectors (`Current action` card, live
//! `Search actions...` with shortcut & ring-interlink matching, `Record`
//! shortcut recorder, `application_editor`, `command_editor`, 24px Power Tools
//! pill bar, 2-way wheel presets, and slot presentation options).

use std::rc::Rc;

use crate::ui::theme::FocusRingStyle as _;
use gpui::{
    App, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement as _, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon, IconName, Selectable as _, button::Button, h_flex, input::InputState,
    scroll::ScrollableElement as _, v_flex,
};
use openlogi_core::binding::{
    Action, ActionRingEntry, ActionRingIcon, ActionRingSlot, Category, ClickCount, MouseButton,
    RingAction, RingAdjustSpec, RingSlotAccent, WorkflowStep,
};
use openlogi_ui::action_icons::ACTIONS_RING_ICON;

use super::action_icons::action_icon_path;
use super::{ActionRingPanel, accent_preview_color, entry_caption, entry_tooltip_caption};
use crate::features::binding_editor::{
    PickFn, action_shortcut_search_hint, application_editor, command_editor, compact_panel,
    current_device_has_sensor_3d, editor_section, paired_flow_peer_actions, ui_action_category,
};
use crate::features::workflow_editor::{
    MOUSE_BUTTONS, WorkflowDraft, WorkflowEditorCallbacks, mouse_button_short_label,
    render_workflow_editor,
};
use crate::state::AppState;
use crate::ui::action::localized_action_label;
use crate::ui::components::{MenuRow, Pill, Toggle, control_button, control_input};
use crate::ui::theme::{Palette, PressableStyle as _, SelectableStyle as _, Typography as _};

pub(super) const RING_INSPECTOR_W: f32 = 352.0;
const CATALOG_LIST_MAX_H: f32 = 280.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RingPowerTool {
    TypeText,
    ModifiedClick,
    Workflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent keyboard modifier toggle pills matching Mouse ModifiedClickDraft"
)]
pub(super) struct RingModifiedClickDraft {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub button: MouseButton,
    pub count: ClickCount,
}

impl Default for RingModifiedClickDraft {
    fn default() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: false,
            win: false,
            button: MouseButton::Left,
            count: ClickCount::Single,
        }
    }
}

impl RingModifiedClickDraft {
    #[must_use]
    pub(super) fn from_action(action: Option<&Action>) -> Self {
        let Some(Action::ModifiedClick(spec)) = action else {
            return Self::default();
        };
        let mods = spec.modifiers.rendered_label();
        let has = |needle: &str| {
            mods.split('+')
                .any(|part| part.eq_ignore_ascii_case(needle))
        };
        Self {
            ctrl: has("Ctrl") || has("Control"),
            shift: has("Shift"),
            alt: has("Alt") || has("Option"),
            win: has("Win") || has("Cmd") || has("Command") || has("Super"),
            button: spec.button,
            count: spec.count,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotShortcutError {
    Unrecognized,
    ShiftedSymbol,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent per-field validation flags matching Mouse InvalidDrafts"
)]
pub(super) struct RingInvalidDrafts {
    pub shortcut: Option<SlotShortcutError>,
    pub application: bool,
    pub command: bool,
    pub type_text: bool,
    pub modified_click: bool,
}

/// Inline Smart Actions (`Action::Workflow`) editor state for the slot inspector.
pub(super) struct WorkflowSlotProps<'a> {
    pub(super) steps: &'a [WorkflowStep],
    pub(super) draft: &'a WorkflowDraft,
    pub(super) input: &'a Entity<InputState>,
    pub(super) open_target: Option<&'a Entity<crate::features::binding_editor::OpenTargetState>>,
    pub(super) callbacks: WorkflowEditorCallbacks,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent inspector disclosure flags and stacked responsive mode"
)]
pub(super) struct SlotInspectorContext<'a> {
    pub slot: ActionRingSlot,
    pub current: Option<&'a ActionRingEntry>,
    pub active_sub_ring: Option<&'a str>,
    pub assignable_sub_rings: &'a [String],
    pub picker_open: bool,
    pub icon_gallery_open: bool,
    pub expanded_tool: Option<RingPowerTool>,
    pub modified_click: RingModifiedClickDraft,
    pub invalid: RingInvalidDrafts,
    pub slot_shortcut_recording: bool,
    pub slot_shortcut_focus: &'a FocusHandle,
    pub search_input: &'a Entity<InputState>,
    pub custom_label_input: &'a Entity<InputState>,
    pub application_target: &'a Entity<crate::features::binding_editor::OpenTargetState>,
    pub shortcut_input: &'a Entity<InputState>,
    pub shell_command_input: &'a Entity<InputState>,
    pub type_text_input: &'a Entity<InputState>,
    pub custom_icon_path_input: &'a Entity<InputState>,
    pub icon_import_error: Option<&'a str>,
    pub workflow: WorkflowSlotProps<'a>,
    pub stacked: bool,
    pub view: &'a Entity<ActionRingPanel>,
}

pub(super) fn docked_slot_inspector(
    ctx: &SlotInspectorContext<'_>,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let stacked = ctx.stacked;
    let body = build_inspector_body(ctx, pal, cx);

    if stacked {
        return v_flex()
            .debug_selector(|| "ring-slot-editor".into())
            .w_full()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .p_4()
            .child(body);
    }

    v_flex()
        .debug_selector(|| "ring-slot-editor".into())
        .w(px(RING_INSPECTOR_W))
        .h_full()
        .min_h_0()
        .flex_shrink_0()
        .border_l_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            div()
                .id("ring-slot-inspector-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p_4()
                .child(body),
        )
}

fn build_inspector_body(ctx: &SlotInspectorContext<'_>, pal: Palette, cx: &App) -> gpui::Div {
    let slot = ctx.slot;
    let current = ctx.current;
    let current_action = current.map(ActionRingEntry::action).cloned();
    let status_summary = current.map_or_else(
        || tr!("action_ring.empty_slot"),
        |entry| SharedString::from(entry_tooltip_caption(entry)),
    );
    let jump_ring = current_action.as_ref().and_then(|act| match act {
        Action::OpenSubRing(sub_id) => Some((
            Some(sub_id.clone()),
            tr!("action_ring.edit_sub_ring_folder"),
        )),
        Action::OpenMainRing => Some((None, tr!("action_ring.back_to_main_ring"))),
        _ => None,
    });

    v_flex()
        .w_full()
        .gap_3()
        .child(slot_inspector_heading(
            slot,
            status_summary,
            current.is_some(),
            pal,
        ))
        .child(slot_current_action_card(
            current,
            ctx.picker_open,
            ctx.view,
            pal,
        ))
        .when_some(jump_ring, |panel, (target_ring, jump_label)| {
            panel.child(
                control_button("ring-jump-target-ring")
                    .debug_selector(|| "ring-jump-target-ring".into())
                    .w_full()
                    .icon(IconName::FolderOpen)
                    .label(jump_label)
                    .on_click(move |_, _, cx| {
                        let next_ring = target_ring.clone();
                        AppState::apply(cx, |state| {
                            state.set_editing_action_ring_sub_ring(next_ring)
                        });
                    }),
            )
        })
        .when(ctx.picker_open, |panel| {
            panel.child(unified_action_picker_section(
                ctx,
                current_action.as_ref(),
                pal,
                cx,
            ))
        })
        .child(two_way_adjust_editor(
            slot,
            current.and_then(ActionRingEntry::adjust),
            current_action.as_ref(),
            pal,
        ))
        .when_some(current, |panel, entry| {
            panel.child(slot_presentation_editor(ctx, entry, pal))
        })
}

fn slot_inspector_heading(
    slot: ActionRingSlot,
    status: SharedString,
    populated: bool,
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_heading().child(slot_title(slot)))
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(pal.control_radius)
                                .bg(pal.muted)
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(format!("#{}", slot.number_badge())),
                        ),
                )
                .when(populated, |row| {
                    row.child(
                        Button::new("ring-clear-slot")
                            .outline()
                            .compact()
                            .label(tr!("action_ring.clear_slot"))
                            .on_click(move |_, _, cx| commit_slot(slot, None, cx)),
                    )
                }),
        )
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(status),
        )
}

fn slot_current_action_card(
    current: Option<&ActionRingEntry>,
    picker_open: bool,
    view: &Entity<ActionRingPanel>,
    pal: Palette,
) -> impl IntoElement {
    let toggle_view = view.clone();
    let (icon_path, value) = current.map_or_else(
        || ("action-icons/ban.svg", tr!("action_ring.empty_slot")),
        |entry| {
            let icon = entry.custom_icon().map_or_else(
                || action_icon_path(entry.action()),
                ActionRingIcon::asset_path,
            );
            (icon, entry_caption(entry))
        },
    );
    let accessible = value.clone();

    BaseButton::new("ring-current-action")
        .debug_selector(|| "ring-current-action".into())
        .accessibility_label(accessible)
        .aria_expanded(picker_open)
        .flex()
        .flex_col()
        .items_stretch()
        .gap_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .p_3()
        .cursor_pointer()
        .pressable_fill(false, pal)
        .focus_visible(move |card| card.focus_ring(pal))
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("actions.current_action")),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            svg()
                                .path(icon_path)
                                .size_4()
                                .flex_none()
                                .text_color(pal.text_muted),
                        )
                        .child(div().min_w_0().truncate().text_body().child(value)),
                )
                .child(
                    svg()
                        .path(if picker_open {
                            "action-icons/chevrons-up.svg"
                        } else {
                            "action-icons/chevrons-down.svg"
                        })
                        .size_3()
                        .flex_none()
                        .text_color(pal.text_muted),
                ),
        )
        .on_click(move |_, _, cx| {
            toggle_view.update(cx, ActionRingPanel::toggle_picker);
        })
}

fn unified_action_picker_section(
    ctx: &SlotInspectorContext<'_>,
    current_action: Option<&Action>,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let slot = ctx.slot;
    let query = ctx.search_input.read(cx).value().trim().to_lowercase();
    let flow_extra = paired_flow_peer_actions(cx);
    let mut rows = Vec::new();
    if let Some(nav_section) = ring_navigation_section(
        slot,
        current_action,
        ctx.active_sub_ring.is_some(),
        ctx.assignable_sub_rings,
        &query,
        pal,
    ) {
        rows.push(nav_section);
    }
    let has_sensor_3d = current_device_has_sensor_3d(cx);
    rows.extend(action_sections(
        slot,
        current_action,
        &flow_extra,
        has_sensor_3d,
        &query,
        pal,
    ));

    let on_pick: PickFn = Rc::new(move |picked, _window, cx| {
        commit_action(slot, picked, cx);
    });
    let app_invalid_view = ctx.view.clone();
    let cmd_invalid_view = ctx.view.clone();

    v_flex()
        .w_full()
        .gap_2p5()
        .child(
            div()
                .debug_selector(|| "ring-search-actions".into())
                .child(control_input(ctx.search_input).cleanable(true)),
        )
        .child(
            compact_panel(pal)
                .debug_selector(|| "ring-action-catalog-panel".into())
                .child(if rows.is_empty() {
                    div()
                        .debug_selector(|| "ring-no-actions-found".into())
                        .px_2p5()
                        .py_2()
                        .text_body()
                        .text_color(pal.text_muted)
                        .child(tr!("actions.no_actions_found"))
                        .into_any_element()
                } else {
                    div()
                        .id("ring-action-library")
                        .max_h(px(CATALOG_LIST_MAX_H))
                        .overflow_y_scrollbar()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .children(rows)
                        .into_any_element()
                }),
        )
        .child(ring_custom_shortcut_editor(ctx, pal))
        .child(application_editor(
            "ring",
            ctx.application_target,
            ctx.invalid.application,
            Rc::new(move |cx| {
                app_invalid_view.update(cx, |panel, cx| {
                    panel.set_invalid(|inv| inv.application = true, cx);
                });
            }),
            &on_pick,
            pal,
        ))
        .child(command_editor(
            "ring",
            ctx.shell_command_input,
            ctx.invalid.command,
            Rc::new(move |cx| {
                cmd_invalid_view.update(cx, |panel, cx| {
                    panel.set_invalid(|inv| inv.command = true, cx);
                });
            }),
            &on_pick,
            pal,
        ))
        .child(ring_power_tools_launcher(ctx, pal))
}

fn ring_navigation_section(
    slot: ActionRingSlot,
    current: Option<&Action>,
    in_sub_ring: bool,
    sub_ring_ids: &[String],
    query: &str,
    pal: Palette,
) -> Option<gpui::Div> {
    let section_heading = tr!("action_ring.sub_rings");
    let section_matches = !query.is_empty()
        && (section_heading.to_lowercase().contains(query)
            || "ring".contains(query)
            || "sub-ring".contains(query)
            || "unterring".contains(query));

    let show_main_ring = in_sub_ring && {
        let label = tr!("action_ring.back_to_main_ring");
        let default_ring = tr!("presets.default_ring");
        query.is_empty()
            || section_matches
            || label.to_lowercase().contains(query)
            || default_ring.to_lowercase().contains(query)
            || "main ring".contains(query)
            || "hauptring".contains(query)
    };

    let matching_subs: Vec<(usize, String)> = sub_ring_ids
        .iter()
        .enumerate()
        .filter(|(_, sub_id)| {
            let row_label = tr!("action_ring.open_sub_ring", name => sub_id.as_str());
            query.is_empty()
                || section_matches
                || sub_id.to_lowercase().contains(query)
                || row_label.to_lowercase().contains(query)
        })
        .map(|(idx, id)| (idx, id.clone()))
        .collect();

    if !show_main_ring && matching_subs.is_empty() {
        return None;
    }

    Some(
        v_flex()
            .debug_selector(|| "ring-navigation-section".into())
            .child(editor_section(section_heading, pal))
            .when(show_main_ring, |sec| {
                sec.child(ring_nav_menu_row(
                    "ring-open-main-ring",
                    "ring-open-main-ring".to_owned(),
                    ACTIONS_RING_ICON,
                    tr!("action_ring.back_to_main_ring"),
                    current == Some(&Action::OpenMainRing),
                    slot,
                    Action::OpenMainRing,
                    pal,
                ))
            })
            .children(matching_subs.into_iter().map(|(index, sub_id)| {
                let action = Action::OpenSubRing(sub_id.clone());
                let selected = current == Some(&action);
                ring_nav_menu_row(
                    ("ring-open-sub-ring", index),
                    format!("ring-open-sub-ring-{index}"),
                    "action-icons/folder.svg",
                    tr!("action_ring.open_sub_ring", name => sub_id.as_str()),
                    selected,
                    slot,
                    action,
                    pal,
                )
            })),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared menu row builder for Main Ring and Sub-ring interlinking entries"
)]
fn ring_nav_menu_row(
    id: impl Into<gpui::ElementId>,
    selector: String,
    icon_path: &'static str,
    label: SharedString,
    selected: bool,
    slot: ActionRingSlot,
    action: Action,
    pal: Palette,
) -> MenuRow {
    MenuRow::new(id)
        .debug_selector(move || selector.clone())
        .role(Role::MenuItem)
        .aria_label(label.clone())
        .selected(selected)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    svg()
                        .path(icon_path)
                        .size_4()
                        .flex_none()
                        .text_color(pal.text_muted),
                )
                .child(div().flex_1().min_w_0().truncate().child(label)),
        )
        .when(selected, |row| {
            row.child(
                Icon::new(IconName::Check)
                    .size_3()
                    .flex_none()
                    .text_color(pal.accent),
            )
        })
        .on_click(move |_, _, cx| commit_action(slot, action.clone(), cx))
}

fn ring_custom_shortcut_editor(ctx: &SlotInspectorContext<'_>, pal: Palette) -> impl IntoElement {
    let recording = ctx.slot_shortcut_recording;
    let record_view = ctx.view.clone();
    let add_view = ctx.view.clone();

    v_flex()
        .debug_selector(|| "ring-custom-shortcut".into())
        .gap_1()
        .child(editor_section(tr!("action_ring.custom_shortcut"), pal))
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(120.0))
                        .debug_selector(|| "ring-custom-shortcut-input".into())
                        .child(control_input(ctx.shortcut_input).cleanable(true)),
                )
                .child(
                    div().track_focus(ctx.slot_shortcut_focus).child(
                        control_button("ring-custom-shortcut-record")
                            .debug_selector(|| "ring-custom-shortcut-record".into())
                            .selected(recording)
                            .label(if recording {
                                tr!("common.cancel")
                            } else {
                                tr!("actions.record_shortcut")
                            })
                            .on_click(move |_, window, cx| {
                                record_view.update(cx, |panel, cx| {
                                    panel.toggle_slot_shortcut_recording(window, cx);
                                });
                            }),
                    ),
                )
                .child(
                    control_button("ring-add-shortcut")
                        .debug_selector(|| "ring-add-shortcut".into())
                        .label(tr!("common.add"))
                        .on_click(move |_, _, cx| {
                            add_view.update(cx, ActionRingPanel::commit_slot_shortcut_from_input);
                        }),
                ),
        )
        .when(recording, |editor| {
            editor.child(
                div()
                    .debug_selector(|| "ring-custom-shortcut-recording".into())
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("actions.press_the_shortcut_to_record")),
            )
        })
        .when_some(ctx.invalid.shortcut, |editor, error| {
            editor.child(
                div()
                    .debug_selector(|| "ring-custom-shortcut-error".into())
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(match error {
                        SlotShortcutError::Unrecognized => {
                            tr!("action_ring.custom_action_invalid_input")
                        }
                        SlotShortcutError::ShiftedSymbol => {
                            tr!("actions.shifted_symbol_unrecordable")
                        }
                    }),
            )
        })
}

fn ring_power_tools_launcher(ctx: &SlotInspectorContext<'_>, pal: Palette) -> impl IntoElement {
    let expanded = ctx.expanded_tool;
    let tools = [
        (
            RingPowerTool::TypeText,
            "type-text",
            tr!("actions.workflow_step_type_text"),
        ),
        (
            RingPowerTool::ModifiedClick,
            "modified-click",
            tr!("actions.modified_click"),
        ),
        (
            RingPowerTool::Workflow,
            "smart-actions",
            tr!("actions.smart_actions"),
        ),
    ];

    let launcher_row = h_flex()
        .w_full()
        .flex_wrap()
        .gap_1()
        .children(tools.into_iter().map(|(tool, slug, label)| {
            let view = ctx.view.clone();
            Pill::new(SharedString::from(format!("ring-tool-{slug}")), label)
                .selected(expanded == Some(tool))
                .on_click(move |_, window, cx| {
                    view.update(cx, |panel, cx| {
                        panel.toggle_power_tool(tool, window, cx);
                    });
                })
        }));

    let body = expanded.map(|tool| match tool {
        RingPowerTool::TypeText => ring_type_text_editor(ctx, pal).into_any_element(),
        RingPowerTool::ModifiedClick => ring_modified_click_editor(ctx, pal).into_any_element(),
        RingPowerTool::Workflow => render_workflow_editor(
            "ring-wf",
            ctx.workflow.steps,
            ctx.workflow.draft,
            ctx.workflow.input,
            ctx.workflow.open_target,
            ctx.workflow.callbacks.clone(),
            pal,
        )
        .into_any_element(),
    });

    v_flex()
        .w_full()
        .gap_1p5()
        .child(launcher_row)
        .children(body)
}

fn ring_type_text_editor(ctx: &SlotInspectorContext<'_>, pal: Palette) -> impl IntoElement {
    let slot = ctx.slot;
    let submit_input = ctx.type_text_input.clone();
    let invalid_view = ctx.view.clone();
    v_flex()
        .gap_1()
        .child(editor_section(tr!("actions.type_text_heading"), pal))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(control_input(ctx.type_text_input).cleanable(true)),
                )
                .child(
                    control_button("ring-add-type-text")
                        .label(tr!("common.add"))
                        .on_click(move |_, _, cx| {
                            let text = submit_input.read(cx).value().to_string();
                            if text.is_empty() {
                                invalid_view.update(cx, |panel, cx| {
                                    panel.set_invalid(|inv| inv.type_text = true, cx);
                                });
                            } else {
                                commit_action(slot, Action::TypeText(text), cx);
                            }
                        }),
                ),
        )
        .when(ctx.invalid.type_text, |col| {
            col.child(
                div()
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
}

fn click_count_label(count: ClickCount) -> SharedString {
    match count {
        ClickCount::Single => tr!("classic_gems.click_count_single"),
        ClickCount::Double => tr!("classic_gems.click_count_double"),
        ClickCount::Triple => tr!("classic_gems.click_count_triple"),
    }
}

fn ring_modified_click_editor(ctx: &SlotInspectorContext<'_>, pal: Palette) -> impl IntoElement {
    let draft = ctx.modified_click;
    let modifiers = [
        ("ctrl", "Ctrl", draft.ctrl),
        ("shift", "Shift", draft.shift),
        ("alt", "Alt", draft.alt),
        ("win", "Win", draft.win),
    ];
    let commit_view = ctx.view.clone();

    v_flex()
        .gap_1p5()
        .p_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(editor_section(tr!("actions.modified_click"), pal))
        .child(
            h_flex()
                .flex_wrap()
                .gap_1()
                .children(modifiers.into_iter().map(|(slug, label, active)| {
                    let view = ctx.view.clone();
                    Pill::new(
                        SharedString::from(format!("ring-modclick-{slug}")),
                        SharedString::new_static(label),
                    )
                    .selected(active)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |panel, cx| {
                            panel.update_modified_click(
                                |mc| match slug {
                                    "ctrl" => mc.ctrl = !mc.ctrl,
                                    "shift" => mc.shift = !mc.shift,
                                    "alt" => mc.alt = !mc.alt,
                                    "win" => mc.win = !mc.win,
                                    _ => {}
                                },
                                cx,
                            );
                        });
                    })
                })),
        )
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("classic_gems.click_count_label")),
                )
                .children(ClickCount::ALL.into_iter().enumerate().map(|(idx, count)| {
                    let view = ctx.view.clone();
                    Pill::new(("ring-modclick-count", idx), click_count_label(count))
                        .selected(draft.count == count)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |panel, cx| {
                                panel.update_modified_click(|mc| mc.count = count, cx);
                            });
                        })
                })),
        )
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(h_flex().flex_wrap().gap_1().children(
                    MOUSE_BUTTONS.into_iter().enumerate().map(|(idx, button)| {
                        let view = ctx.view.clone();
                        Pill::new(("ring-modclick-btn", idx), mouse_button_short_label(button))
                            .selected(draft.button == button)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |panel, cx| {
                                    panel.update_modified_click(|mc| mc.button = button, cx);
                                });
                            })
                    }),
                ))
                .child(
                    Button::new("ring-modclick-add")
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, _, cx| {
                            commit_view.update(cx, ActionRingPanel::commit_modified_click);
                        }),
                ),
        )
        .when(ctx.invalid.modified_click, |col| {
            col.child(
                div()
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
}

fn custom_slot_label_row(
    slot: ActionRingSlot,
    custom_label_input: &Entity<InputState>,
    has_custom_label: bool,
    pal: Palette,
) -> impl IntoElement {
    let save_label_input = custom_label_input.clone();
    let clear_label_input = custom_label_input.clone();
    v_flex()
        .gap_1()
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("action_ring.custom_label")),
        )
        .child(
            h_flex()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(control_input(custom_label_input).cleanable(true)),
                )
                .child(
                    Button::new("ring-save-custom-label")
                        .compact()
                        .label(tr!("common.save"))
                        .on_click(move |_, _, cx| {
                            let val = save_label_input.read(cx).value().trim().to_string();
                            AppState::apply(cx, |state| {
                                state.commit_action_ring_label(
                                    slot,
                                    (!val.is_empty()).then_some(val),
                                )
                            });
                        }),
                )
                .when(has_custom_label, |row| {
                    row.child(
                        Button::new("ring-clear-custom-label")
                            .compact()
                            .label(tr!("common.clear"))
                            .on_click(move |_, window, cx| {
                                clear_label_input.update(cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                                AppState::apply(cx, |state| {
                                    state.commit_action_ring_label(slot, None)
                                });
                            }),
                    )
                }),
        )
}

fn slot_presentation_editor(
    ctx: &SlotInspectorContext<'_>,
    entry: &ActionRingEntry,
    pal: Palette,
) -> impl IntoElement {
    let slot = ctx.slot;
    let has_custom_label = entry.custom_label().is_some();
    let keep_open = entry.keep_open();
    let current_accent = entry.accent();
    let is_ring_nav = matches!(
        entry.action(),
        Action::OpenSubRing(_) | Action::OpenMainRing
    );
    let has_overrides = has_custom_label
        || entry.custom_icon().is_some()
        || entry.custom_icon_path().is_some()
        || current_accent.is_some();

    v_flex()
        .gap_2p5()
        .p_2p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(custom_slot_label_row(
            slot,
            ctx.custom_label_input,
            has_custom_label,
            pal,
        ))
        .when(!is_ring_nav, |col| {
            col.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_primary)
                            .child(tr!("action_ring.keep_open_after_click")),
                    )
                    .child(
                        Toggle::new("ring-slot-keep-open")
                            .selected(keep_open)
                            .on_change(move |enabled, _, cx| {
                                AppState::apply(cx, |state| {
                                    state.commit_action_ring_keep_open(slot, *enabled)
                                });
                            }),
                    ),
            )
        })
        .child(slot_accent_picker(slot, current_accent, pal))
        .child(collapsible_icon_editor(ctx, entry, pal))
        .when(has_overrides, |col| {
            col.child(
                Button::new("ring-reset-slot-presentation")
                    .outline()
                    .compact()
                    .icon(IconName::Undo)
                    .label(tr!("action_ring.reset_slot_presentation"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_reset_action_ring_slot_presentation(slot)
                        });
                    }),
            )
        })
}

fn slot_accent_picker(
    slot: ActionRingSlot,
    current_accent: Option<RingSlotAccent>,
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("action_ring.slot_accent")),
        )
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(
                    Pill::new("ring-accent-default", tr!("action_ring.accent_default"))
                        .selected(current_accent.is_none())
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| {
                                state.commit_action_ring_accent(slot, None)
                            });
                        }),
                )
                .children(
                    RingSlotAccent::ALL
                        .into_iter()
                        .enumerate()
                        .map(move |(idx, accent)| {
                            let label = accent_label(accent);
                            let is_selected = current_accent == Some(accent);
                            let swatch = accent_preview_color(accent, pal.page.l < 0.5);
                            Button::new(("ring-accent-swatch", idx))
                                .compact()
                                .outline()
                                .tooltip(label.clone())
                                .when(is_selected, |b| {
                                    b.selected_border(true, pal)
                                        .selected_palette_fill(true, pal)
                                })
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .size(px(10.0))
                                                .flex_none()
                                                .rounded_full()
                                                .bg(swatch),
                                        )
                                        .child(label),
                                )
                                .on_click(move |_, _, cx| {
                                    AppState::apply(cx, |state| {
                                        state.commit_action_ring_accent(slot, Some(accent))
                                    });
                                })
                        }),
                ),
        )
}

fn accent_label(accent: RingSlotAccent) -> SharedString {
    match accent {
        RingSlotAccent::Blue => tr!("action_ring.accent_blue"),
        RingSlotAccent::Teal => tr!("action_ring.accent_teal"),
        RingSlotAccent::Green => tr!("action_ring.accent_green"),
        RingSlotAccent::Amber => tr!("action_ring.accent_amber"),
        RingSlotAccent::Coral => tr!("action_ring.accent_coral"),
        RingSlotAccent::Slate => tr!("action_ring.accent_slate"),
    }
}

#[expect(
    clippy::expect_used,
    reason = "Undo and Redo are statically valid RingAction fallbacks"
)]
fn default_custom_pair(seed: Option<Action>) -> RingAdjustSpec {
    let inc_act = seed
        .and_then(|a| RingAction::new(a).ok())
        .unwrap_or_else(|| RingAction::new(Action::Redo).expect("Redo is valid"));
    let dec_act = RingAction::new(Action::Undo).expect("Undo is valid");
    RingAdjustSpec::CustomPair {
        decrement: Box::new(dec_act),
        increment: Box::new(inc_act),
    }
}

fn custom_pair_card(
    slot: ActionRingSlot,
    dec: Box<RingAction>,
    inc: Box<RingAction>,
    current_action: Option<&Action>,
    pal: Palette,
) -> impl IntoElement {
    let dec_label = localized_action_label(dec.action());
    let inc_label = localized_action_label(inc.action());
    let action_for_dec = current_action.cloned();
    let action_for_inc = current_action.cloned();
    let inc_keep = inc;
    let dec_keep = dec;

    v_flex()
        .p_2()
        .gap_1p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_primary)
                        .truncate()
                        .child(format!("(-) {dec_label}")),
                )
                .when_some(action_for_dec, move |row, act| {
                    let keep = inc_keep.clone();
                    row.child(
                        Button::new("ring-custom-pair-use-dec")
                            .outline()
                            .compact()
                            .label(tr!("action_ring.use_slot_action_as_minus"))
                            .on_click(move |_, _, cx| {
                                if let Ok(next_dec) = RingAction::new(act.clone()) {
                                    let pair = RingAdjustSpec::CustomPair {
                                        decrement: Box::new(next_dec),
                                        increment: keep.clone(),
                                    };
                                    AppState::apply(cx, |state| {
                                        state.commit_action_ring_adjust(slot, Some(pair))
                                    });
                                }
                            }),
                    )
                }),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_primary)
                        .truncate()
                        .child(format!("(+) {inc_label}")),
                )
                .when_some(action_for_inc, move |row, act| {
                    let keep = dec_keep.clone();
                    row.child(
                        Button::new("ring-custom-pair-use-inc")
                            .outline()
                            .compact()
                            .label(tr!("action_ring.use_slot_action_as_plus"))
                            .on_click(move |_, _, cx| {
                                if let Ok(next_inc) = RingAction::new(act.clone()) {
                                    let pair = RingAdjustSpec::CustomPair {
                                        decrement: keep.clone(),
                                        increment: Box::new(next_inc),
                                    };
                                    AppState::apply(cx, |state| {
                                        state.commit_action_ring_adjust(slot, Some(pair))
                                    });
                                }
                            }),
                    )
                }),
        )
}

fn two_way_adjust_editor(
    slot: ActionRingSlot,
    current_adjust: Option<&RingAdjustSpec>,
    current_action: Option<&Action>,
    pal: Palette,
) -> impl IntoElement {
    let custom_pair_active = matches!(current_adjust, Some(RingAdjustSpec::CustomPair { .. }));
    let seed_action = current_action.cloned();

    v_flex()
        .debug_selector(|| "ring-two-way-adjust-editor".into())
        .p_2p5()
        .gap_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_subheading()
                        .child(tr!("action_ring.two_way_adjustment")),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("action_ring.two_way_adjustment_description")),
                ),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_1()
                .child(
                    Pill::new("ring-adjust-off", tr!("tray.state_off"))
                        .selected(current_adjust.is_none())
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| {
                                state.commit_action_ring_adjust(slot, None)
                            });
                        }),
                )
                .children(RingAdjustSpec::PRESETS.into_iter().enumerate().map(
                    move |(idx, preset)| {
                        let selected = current_adjust == Some(&preset);
                        let label = SharedString::from(
                            rust_i18n::t!(preset.translation_key()).into_owned(),
                        );
                        let to_commit = preset.clone();
                        Pill::new(("ring-adjust-preset", idx), label)
                            .selected(selected)
                            .on_click(move |_, _, cx| {
                                let chosen = to_commit.clone();
                                AppState::apply(cx, |state| {
                                    state.commit_action_ring_adjust(slot, Some(chosen))
                                });
                            })
                    },
                ))
                .child(
                    Pill::new(
                        "ring-adjust-custom-pair",
                        tr!("action_ring.adjust_custom_pair"),
                    )
                    .selected(custom_pair_active)
                    .on_click(move |_, _, cx| {
                        let pair = default_custom_pair(seed_action.clone());
                        AppState::apply(cx, |state| {
                            state.commit_action_ring_adjust(slot, Some(pair))
                        });
                    }),
                ),
        )
        .when_some(
            match current_adjust {
                Some(RingAdjustSpec::CustomPair {
                    decrement,
                    increment,
                }) => Some((decrement.clone(), increment.clone())),
                _ => None,
            },
            move |col, (dec, inc)| col.child(custom_pair_card(slot, dec, inc, current_action, pal)),
        )
}

#[expect(
    clippy::too_many_lines,
    reason = "collapsible icon editor bundles active icon header, 60-icon catalog grid, portable Browse dialog, and manual path fallback"
)]
fn collapsible_icon_editor(
    ctx: &SlotInspectorContext<'_>,
    entry: &ActionRingEntry,
    pal: Palette,
) -> impl IntoElement {
    let slot = ctx.slot;
    let current = entry.custom_icon();
    let current_custom_path = entry.custom_icon_path();
    let default_path = action_icon_path(entry.action());
    let active_preview_path = current.map_or(default_path, ActionRingIcon::asset_path);
    let gallery_open = ctx.icon_gallery_open;
    let toggle_view = ctx.view.clone();
    let browse_view = ctx.view.clone();
    let save_input = ctx.custom_icon_path_input.clone();
    let clear_input = ctx.custom_icon_path_input.clone();
    let custom_caption = current_custom_path.map(|path| SharedString::from(path.to_owned()));
    let error_caption = ctx
        .icon_import_error
        .map(|err| SharedString::from(err.to_owned()));

    v_flex()
        .gap_1p5()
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
                        .gap_1p5()
                        .child(
                            svg()
                                .path(active_preview_path)
                                .size_4()
                                .flex_none()
                                .text_color(pal.text_primary),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("action_ring.icon")),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Button::new("ring-toggle-icon-gallery")
                                .outline()
                                .compact()
                                .when(gallery_open, |b| {
                                    b.selected_border(true, pal)
                                        .selected_palette_fill(true, pal)
                                })
                                .label(tr!("action_ring.icon"))
                                .on_click(move |_, _, cx| {
                                    toggle_view.update(cx, ActionRingPanel::toggle_icon_gallery);
                                }),
                        )
                        .child(
                            Button::new("ring-browse-custom-icon")
                                .outline()
                                .compact()
                                .icon(IconName::FolderOpen)
                                .label(tr!("action_ring.browse_icon"))
                                .on_click(move |_, _, cx| {
                                    browse_view.update(cx, |panel, cx| {
                                        panel.browse_custom_icon(slot, cx);
                                    });
                                }),
                        ),
                ),
        )
        .when(gallery_open, |col| {
            let default_btn = icon_button(
                "ring-default-icon",
                default_path,
                tr!("action_ring.use_action_icon"),
                current.is_none() && current_custom_path.is_none(),
                pal,
            )
            .on_click(move |_, _, cx| {
                commit_icon(slot, None, cx);
                commit_custom_icon_path(slot, None, cx);
            });
            col.child(
                h_flex().flex_wrap().gap_1().child(default_btn).children(
                    ActionRingIcon::ALL
                        .into_iter()
                        .enumerate()
                        .map(move |(index, icon)| {
                            icon_button(
                                ("ring-custom-icon", index),
                                icon.asset_path(),
                                rust_i18n::t!(icon.translation_key()),
                                current == Some(icon) && current_custom_path.is_none(),
                                pal,
                            )
                            .on_click(move |_, _, cx| {
                                commit_custom_icon_path(slot, None, cx);
                                commit_icon(slot, Some(icon), cx);
                            })
                        }),
                ),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(control_input(ctx.custom_icon_path_input).cleanable(true)),
                    )
                    .child(
                        Button::new("ring-save-custom-icon-path")
                            .compact()
                            .label(tr!("common.save"))
                            .on_click(move |_, _, cx| {
                                let path = save_input.read(cx).value().trim().to_string();
                                commit_custom_icon_path(
                                    slot,
                                    (!path.is_empty()).then_some(path),
                                    cx,
                                );
                            }),
                    )
                    .when(current_custom_path.is_some(), |row| {
                        row.child(
                            Button::new("ring-clear-custom-icon-path")
                                .compact()
                                .label(tr!("common.clear"))
                                .on_click(move |_, window, cx| {
                                    clear_input.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                    });
                                    commit_custom_icon_path(slot, None, cx);
                                }),
                        )
                    }),
            )
        })
        .when_some(custom_caption, |col, path| {
            col.child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .truncate()
                    .child(path),
            )
        })
        .when_some(error_caption, |col, msg| {
            col.child(div().text_caption().text_color(pal.text_danger).child(msg))
        })
}

fn icon_button(
    id: impl Into<gpui::ElementId>,
    path: &'static str,
    label: impl Into<SharedString>,
    selected: bool,
    pal: Palette,
) -> Button {
    Button::new(id)
        .size(px(32.0))
        .rounded(pal.control_radius)
        .when(selected, |b| {
            b.selected_border(true, pal)
                .selected_palette_fill(true, pal)
        })
        .icon(Icon::empty().path(path).text_color(if selected {
            pal.text_primary
        } else {
            pal.text_muted
        }))
        .tooltip(label)
}

fn slot_title(slot: ActionRingSlot) -> SharedString {
    match slot {
        ActionRingSlot::Top => tr!("action_ring.top_slot"),
        ActionRingSlot::TopRight => tr!("action_ring.top_right_slot"),
        ActionRingSlot::Right => tr!("action_ring.right_slot"),
        ActionRingSlot::BottomRight => tr!("action_ring.bottom_right_slot"),
        ActionRingSlot::Bottom => tr!("action_ring.bottom_slot"),
        ActionRingSlot::BottomLeft => tr!("action_ring.bottom_left_slot"),
        ActionRingSlot::Left => tr!("action_ring.left_slot"),
        ActionRingSlot::TopLeft => tr!("action_ring.top_left_slot"),
    }
}

pub(super) fn action_matches_query(
    action: &Action,
    localized: &str,
    category_matches: bool,
    query: &str,
) -> bool {
    query.is_empty()
        || category_matches
        || localized.to_lowercase().contains(query)
        || action.label().to_lowercase().contains(query)
        || action_shortcut_search_hint(action).contains(query)
}

fn action_sections(
    slot: ActionRingSlot,
    current: Option<&Action>,
    extra_actions: &[Action],
    has_sensor_3d: bool,
    query: &str,
    pal: Palette,
) -> Vec<gpui::Div> {
    let mut index = 0usize;
    let mut rendered = Vec::new();
    for (category, actions) in ring_catalog_with_extra(extra_actions) {
        let category_label = rust_i18n::t!(category.translation_key());
        let category_matches = !query.is_empty()
            && (category_label.to_lowercase().contains(query)
                || category.label().to_lowercase().contains(query));
        let matching: Vec<(usize, Action, SharedString)> = actions
            .into_iter()
            .filter(|action| {
                has_sensor_3d || !action.is_presenter_air_mouse() || current == Some(action)
            })
            .map(|action| {
                let row_index = index;
                index += 1;
                (row_index, action)
            })
            .filter_map(|(row_index, action)| {
                let label = localized_action_label(&action);
                action_matches_query(&action, label.as_ref(), category_matches, query)
                    .then_some((row_index, action, label))
            })
            .collect();
        if matching.is_empty() {
            continue;
        }
        rendered.push(
            v_flex()
                .child(editor_section(category_label.into_owned(), pal))
                .children(matching.into_iter().map(|(row_index, action, label)| {
                    let selected = current == Some(&action);
                    let action_to_commit = action.clone();
                    let debug_action = action;
                    let icon_path = action_icon_path(&action_to_commit);
                    MenuRow::new(("ring-action", row_index))
                        .debug_selector(move || format!("ring-action-{debug_action:?}"))
                        .role(Role::MenuItem)
                        .aria_label(label.clone())
                        .selected(selected)
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size_4()
                                        .flex_none()
                                        .text_color(pal.text_muted),
                                )
                                .child(div().flex_1().min_w_0().truncate().child(label)),
                        )
                        .when(selected, |row| {
                            row.child(
                                Icon::new(IconName::Check)
                                    .size_3()
                                    .flex_none()
                                    .text_color(pal.accent),
                            )
                        })
                        .on_click(move |_, _, cx| {
                            commit_action(slot, action_to_commit.clone(), cx);
                        })
                })),
        );
    }
    rendered
}

fn ring_catalog_with_extra(extra: &[Action]) -> Vec<(Category, Vec<Action>)> {
    let mut sections: Vec<(Category, Vec<Action>)> = Vec::new();
    for action in Action::catalog().into_iter().chain(extra.iter().cloned()) {
        if RingAction::new(action.clone()).is_err() {
            continue;
        }
        let category = ui_action_category(&action);
        if let Some((_, actions)) = sections
            .iter_mut()
            .find(|(candidate, _)| *candidate == category)
        {
            if !actions.contains(&action) {
                actions.push(action);
            }
        } else {
            sections.push((category, vec![action]));
        }
    }
    sections
}

fn commit_action(slot: ActionRingSlot, action: Action, cx: &mut App) {
    let Ok(action) = RingAction::new(action) else {
        return;
    };
    commit_slot(slot, Some(action), cx);
}

fn commit_slot(slot: ActionRingSlot, action: Option<RingAction>, cx: &mut App) {
    AppState::apply(cx, |state| state.commit_action_ring_slot(slot, action));
}

fn commit_icon(slot: ActionRingSlot, icon: Option<ActionRingIcon>, cx: &mut App) {
    AppState::apply(cx, |state| state.commit_action_ring_icon(slot, icon));
}

fn commit_custom_icon_path(slot: ActionRingSlot, path: Option<String>, cx: &mut App) {
    AppState::apply(cx, |state| {
        state.commit_action_ring_custom_icon_path(slot, path)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_query_matches_labels_categories_and_keyboard_shortcut_hints() {
        assert!(action_matches_query(
            &Action::Copy,
            "Kopieren",
            false,
            "ctrl+c"
        ));
        assert!(action_matches_query(
            &Action::Copy,
            "Kopieren",
            false,
            "strg+c"
        ));
        assert!(action_matches_query(
            &Action::OpenFileExplorer,
            "Open File Explorer",
            false,
            "win+e"
        ));
        assert!(action_matches_query(
            &Action::CloseWindow,
            "Close Window",
            false,
            "alt+f4"
        ));
        assert!(!action_matches_query(
            &Action::Copy,
            "Copy",
            false,
            "alt+f4"
        ));
    }

    #[test]
    fn ring_modified_click_draft_seeds_modifiers_button_and_click_count() {
        use openlogi_core::binding::{BareModifiers, ModifiedClick};

        let mods: BareModifiers = "Alt+Shift".parse().expect("valid modifiers");
        let action = Action::ModifiedClick(ModifiedClick::with_count(
            mods,
            MouseButton::Middle,
            ClickCount::Triple,
        ));
        let draft = RingModifiedClickDraft::from_action(Some(&action));
        assert!(!draft.ctrl);
        assert!(draft.shift);
        assert!(draft.alt);
        assert!(!draft.win);
        assert_eq!(draft.button, MouseButton::Middle);
        assert_eq!(draft.count, ClickCount::Triple);
        assert_eq!(
            RingModifiedClickDraft::from_action(Some(&Action::Copy)),
            RingModifiedClickDraft::default()
        );
    }
}
