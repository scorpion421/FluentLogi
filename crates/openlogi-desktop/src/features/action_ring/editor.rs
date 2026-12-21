//! Categorized searchable action library, custom label, 2-way analog adjuster,
//! keep-open & semantic accent controls, and portable custom icon picker for
//! one Actions Ring slot.

use std::rc::Rc;

use gpui::{
    App, Entity, InteractiveElement, IntoElement, ParentElement, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _, px, rgb, svg,
};
use gpui_kit::component::{
    Icon, IconName, Selectable as _,
    button::Button,
    h_flex,
    input::InputState,
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::binding::{
    Action, ActionRingEntry, ActionRingIcon, ActionRingSlot, ApplicationTarget, Category, KeyCombo,
    RingAction, RingAdjustSpec, RingSlotAccent, WorkflowStep,
};

use super::accent_preview_color;
use super::action_icons::action_icon_path;
use crate::features::binding_editor::editor_section;
use crate::features::keyboard::editors::PowerUserKind;
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowEditorCallbacks, render_workflow_editor,
};
use crate::state::AppState;
use crate::ui::action::localized_action_label;
use crate::ui::components::{MenuRow, Pill, Toggle, control_input};
use crate::ui::theme::{self, Palette, Typography as _};

/// Height of the fade over the library's bottom edge.
const LIBRARY_FADE_H: f32 = 24.;

pub(super) type ToggleCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Single-field search, custom label, Power User, and custom icon inputs exposed by the slot editor.
pub(super) struct PowerUserInputs {
    pub(super) search: Entity<InputState>,
    pub(super) custom_label: Entity<InputState>,
    pub(super) type_text: Entity<InputState>,
    pub(super) applescript: Entity<InputState>,
    pub(super) shell_command: Entity<InputState>,
    pub(super) custom_icon_path: Entity<InputState>,
    pub(super) icon_import_error: Option<String>,
    pub(super) on_browse_icon: Option<ToggleCallback>,
}

/// Inline Smart Actions (`Action::Workflow`) editor state for the slot editor.
pub(super) struct WorkflowSlotProps<'a> {
    pub(super) open: bool,
    pub(super) steps: &'a [WorkflowStep],
    pub(super) draft: &'a WorkflowDraft,
    pub(super) input: &'a Entity<InputState>,
    pub(super) on_toggle: ToggleCallback,
    pub(super) callbacks: WorkflowEditorCallbacks,
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "slot editor aggregates search, slot presentation, 2-way adjustment, power-user inputs, sub-ring list, and inline workflow editor"
)]
pub(super) fn action_library(
    slot: ActionRingSlot,
    current: Option<&ActionRingEntry>,
    application_input: &Entity<InputState>,
    shortcut_input: &Entity<InputState>,
    power_user: &PowerUserInputs,
    sub_ring_ids: &[String],
    workflow: Option<WorkflowSlotProps<'_>>,
    library_scroll: &ScrollHandle,
    pal: Palette,
    cx: &gpui::App,
) -> impl IntoElement {
    let current_action = current.map(ActionRingEntry::action).cloned();
    let current_label = current.map_or_else(
        || tr!("action_ring.empty_slot"),
        |entry| {
            entry.custom_label().map_or_else(
                || localized_action_label(entry.action()),
                |label| SharedString::from(label.to_owned()),
            )
        },
    );
    let query = power_user.search.read(cx).value().trim().to_ascii_lowercase();
    let filtered_sub_rings: Vec<String> = sub_ring_ids
        .iter()
        .filter(|sub_id| query.is_empty() || sub_id.to_ascii_lowercase().contains(&query))
        .cloned()
        .collect();

    v_flex()
        .debug_selector(|| "ring-slot-editor".into())
        .flex_1()
        .min_w(px(280.0))
        .max_w(px(360.0))
        .h(px(540.0))
        .overflow_hidden()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            v_flex()
                .flex_none()
                .gap_1p5()
                .border_b_1()
                .border_color(pal.border)
                .p_3()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(div().text_subheading().child(slot_title(slot)))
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
                        .child(
                            Button::new("ring-clear-slot")
                                .compact()
                                .label(tr!("action_ring.clear_slot"))
                                .on_click(move |_, _, cx| commit_slot(slot, None, cx)),
                        ),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(current_label),
                )
                .child(control_input(&power_user.search).cleanable(true)),
        )
        .child(action_rows_scroller(
            v_flex()
                .p_1p5()
                .gap_1()
                .pb(px(LIBRARY_FADE_H))
                .when_some(current, |library, entry| {
                    library.child(slot_presentation_editor(
                        slot,
                        entry,
                        &power_user.custom_label,
                        pal,
                    ))
                })
                .child(two_way_adjust_editor(
                    slot,
                    current.and_then(ActionRingEntry::adjust),
                    current_action.as_ref(),
                    pal,
                ))
                .when_some(current_action.as_ref(), |library, action| {
                    library.child(icon_editor(
                        slot,
                        action,
                        current.and_then(ActionRingEntry::custom_icon),
                        current.and_then(ActionRingEntry::custom_icon_path),
                        &power_user.custom_icon_path,
                        power_user.icon_import_error.as_deref(),
                        power_user.on_browse_icon.clone(),
                        pal,
                    ))
                })
                .when(query.is_empty(), |library| {
                    library
                        .when_some(workflow, |lib, wf| {
                            lib.child(workflow_slot_section(wf, pal))
                        })
                        .child(path_editor(slot, application_input, pal))
                        .child(text_action_editor(
                            slot,
                            PowerUserKind::TypeText,
                            &power_user.type_text,
                            pal,
                        ))
                        .when(cfg!(target_os = "macos"), |lib| {
                            lib.child(text_action_editor(
                                slot,
                                PowerUserKind::RunAppleScript,
                                &power_user.applescript,
                                pal,
                            ))
                        })
                        .child(text_action_editor(
                            slot,
                            PowerUserKind::RunShellCommand,
                            &power_user.shell_command,
                            pal,
                        ))
                })
                .when(!filtered_sub_rings.is_empty(), |library| {
                    library.child(sub_ring_action_section(
                        slot,
                        current_action.as_ref(),
                        &filtered_sub_rings,
                        pal,
                    ))
                })
                .children(action_sections(
                    slot,
                    current_action.as_ref(),
                    &crate::features::binding_editor::paired_flow_peer_actions(cx),
                    &query,
                    pal,
                )),
            library_scroll,
            pal,
        ))
        .child(
            div()
                .flex_none()
                .border_t_1()
                .border_color(pal.border)
                .px_1p5()
                .pb_2()
                .child(shortcut_editor(slot, shortcut_input, pal)),
        )
}

fn slot_presentation_editor(
    slot: ActionRingSlot,
    entry: &ActionRingEntry,
    custom_label_input: &Entity<InputState>,
    pal: Palette,
) -> impl IntoElement {
    let save_label_input = custom_label_input.clone();
    let clear_label_input = custom_label_input.clone();
    let has_custom_label = entry.custom_label().is_some();
    let keep_open = entry.keep_open();
    let current_accent = entry.accent();
    let is_folder = matches!(entry.action(), Action::OpenSubRing(_));

    v_flex()
        .gap_2()
        .p_1p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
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
                ),
        )
        .when(!is_folder, |col| {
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
                            AppState::apply(cx, |state| state.commit_action_ring_accent(slot, None));
                        }),
                )
                .children(RingSlotAccent::ALL.into_iter().enumerate().map(
                    move |(idx, accent)| {
                        let label = accent_label(accent);
                        let swatch = accent_preview_color(accent);
                        Button::new(("ring-accent-swatch", idx))
                            .compact()
                            .outline()
                            .selected(current_accent == Some(accent))
                            .tooltip(label.clone())
                            .child(div().size(px(10.0)).rounded_full().bg(swatch))
                            .label(label)
                            .on_click(move |_, _, cx| {
                                AppState::apply(cx, |state| {
                                    state.commit_action_ring_accent(slot, Some(accent))
                                });
                            })
                    },
                )),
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
        .mx_1p5()
        .p_2()
        .gap_1p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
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
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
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
        .gap_1p5()
        .child(editor_section(tr!("action_ring.two_way_adjustment"), pal))
        .child(
            div()
                .px_1p5()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("action_ring.two_way_adjustment_description")),
        )
        .child(
            h_flex()
                .px_1p5()
                .flex_wrap()
                .gap_1()
                .child(
                    Pill::new("ring-adjust-off", tr!("tray.state_off"))
                        .selected(current_adjust.is_none())
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.commit_action_ring_adjust(slot, None));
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

fn workflow_slot_section(wf: WorkflowSlotProps<'_>, pal: Palette) -> impl IntoElement {
    let on_toggle = wf.on_toggle;
    v_flex()
        .gap_1p5()
        .child(editor_section(tr!("actions.smart_actions"), pal))
        .child(
            h_flex().items_center().gap_2().child(
                Pill::new("ring-smart-actions-toggle", tr!("actions.smart_actions"))
                    .selected(wf.open)
                    .on_click(move |_, window, cx| on_toggle(window, cx)),
            ),
        )
        .when(wf.open, |section| {
            section.child(render_workflow_editor(
                "ring-wf",
                wf.steps,
                wf.draft,
                wf.input,
                wf.callbacks,
                pal,
            ))
        })
}

fn sub_ring_action_section(
    slot: ActionRingSlot,
    current: Option<&Action>,
    sub_ring_ids: &[String],
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .child(editor_section(tr!("action_ring.sub_rings"), pal))
        .children(sub_ring_ids.iter().enumerate().map(|(index, sub_id)| {
            let action = Action::OpenSubRing(sub_id.clone());
            let selected = current == Some(&action);
            let label = tr!("action_ring.open_sub_ring", name => sub_id.as_str());
            let action_to_commit = action;
            MenuRow::new(("ring-open-sub-ring", index))
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .selected(selected)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::Folder)
                                .size_4()
                                .text_color(pal.text_muted),
                        )
                        .child(label),
                )
                .when(selected, |row| {
                    row.child(
                        Icon::new(IconName::Check)
                            .size_3()
                            .text_color(rgb(theme::ACCENT_BLUE)),
                    )
                })
                .on_click(move |_, _, cx| {
                    commit_action(slot, action_to_commit.clone(), cx);
                })
        }))
}

fn slot_title(slot: ActionRingSlot) -> gpui::SharedString {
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

fn action_rows_scroller(
    content: impl IntoElement,
    scroll: &ScrollHandle,
    pal: Palette,
) -> impl IntoElement {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("ring-action-library")
                .size_full()
                .track_scroll(scroll)
                .overflow_y_scroll()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(content),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(LIBRARY_FADE_H))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(pal.panel.opacity(0.), 0.),
                    linear_color_stop(pal.panel, 1.),
                )),
        )
        .vertical_scrollbar(scroll)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "icon editor bundles action default icon, built-in icon catalog, portable Browse dialog, and manual path fallback"
)]
fn icon_editor(
    slot: ActionRingSlot,
    action: &Action,
    current: Option<ActionRingIcon>,
    current_custom_path: Option<&str>,
    custom_path_input: &Entity<InputState>,
    import_error: Option<&str>,
    on_browse_icon: Option<ToggleCallback>,
    pal: Palette,
) -> impl IntoElement {
    let default_path = action_icon_path(action);
    let default = icon_button(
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
    let save_input = custom_path_input.clone();
    let clear_input = custom_path_input.clone();
    let custom_caption = current_custom_path.map(|path| SharedString::from(path.to_owned()));
    let error_caption = import_error.map(|err| SharedString::from(err.to_owned()));

    v_flex()
        .gap_1p5()
        .child(editor_section(tr!("action_ring.icon"), pal))
        .child(
            h_flex().flex_wrap().gap_1().child(default).children(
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
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("action_ring.custom_icon_file")),
                        )
                        .when_some(on_browse_icon, |row, on_browse| {
                            row.child(
                                Button::new("ring-browse-custom-icon")
                                    .outline()
                                    .compact()
                                    .icon(IconName::FolderOpen)
                                    .label(tr!("action_ring.browse_icon"))
                                    .on_click(move |_, window, cx| on_browse(window, cx)),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(control_input(custom_path_input).cleanable(true)),
                        )
                        .child(
                            Button::new("ring-save-custom-icon-path")
                                .compact()
                                .label(tr!("common.save"))
                                .on_click(move |_, _, cx| {
                                    let path = save_input.read(cx).value().trim().to_string();
                                    let value = (!path.is_empty()).then_some(path);
                                    commit_custom_icon_path(slot, value, cx);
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
                .when_some(custom_caption, |col, path| {
                    col.child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .truncate()
                            .child(path),
                    )
                })
                .when_some(error_caption, |col, err| {
                    col.child(
                        div()
                            .text_caption()
                            .text_color(pal.text_danger)
                            .child(err),
                    )
                }),
        )
}

fn icon_button(
    id: impl Into<gpui::ElementId>,
    path: &'static str,
    label: impl Into<gpui::SharedString>,
    selected: bool,
    pal: Palette,
) -> Button {
    Button::new(id)
        .size(px(32.0))
        .rounded(pal.control_radius)
        .selected(selected)
        .icon(Icon::empty().path(path).text_color(pal.text_muted))
        .tooltip(label)
}

fn shortcut_editor(
    slot: ActionRingSlot,
    input: &Entity<InputState>,
    pal: Palette,
) -> impl IntoElement {
    let submit_input = input.clone();
    v_flex()
        .debug_selector(|| "ring-custom-shortcut".into())
        .gap_1()
        .child(editor_section(tr!("action_ring.custom_shortcut"), pal))
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(control_input(input).cleanable(true)),
                )
                .child(
                    Button::new("ring-add-shortcut")
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, _, cx| {
                            let shortcut = submit_input.read(cx).value().to_string();
                            if let Ok(combo) = shortcut.parse::<KeyCombo>() {
                                commit_action(slot, Action::CustomShortcut(combo), cx);
                            }
                        }),
                ),
        )
}

fn path_editor(slot: ActionRingSlot, input: &Entity<InputState>, pal: Palette) -> impl IntoElement {
    let submit_input = input.clone();
    v_flex()
        .gap_1()
        .child(editor_section(
            tr!("action_ring.open_application_or_folder"),
            pal,
        ))
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(control_input(input).cleanable(true)),
                )
                .child(
                    Button::new("ring-add-path")
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, _, cx| {
                            let path = submit_input.read(cx).value().to_string();
                            if let Ok(target) = ApplicationTarget::new(path, "") {
                                commit_action(slot, Action::OpenApplication(target), cx);
                            }
                        }),
                ),
        )
}

fn text_action_editor(
    slot: ActionRingSlot,
    kind: PowerUserKind,
    input: &Entity<InputState>,
    pal: Palette,
) -> impl IntoElement {
    let submit_input = input.clone();
    v_flex()
        .gap_1()
        .child(editor_section(tr!(kind.heading_key()), pal))
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(control_input(input).cleanable(true)),
                )
                .child(
                    Button::new(("ring-add-power-user", kind as usize))
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, _, cx| {
                            let text = submit_input.read(cx).value().to_string();
                            if let Some(action) = power_user_action(kind, text) {
                                commit_action(slot, action, cx);
                            }
                        }),
                ),
        )
}

fn power_user_action(kind: PowerUserKind, text: String) -> Option<Action> {
    if text.is_empty() {
        return None;
    }
    match kind {
        PowerUserKind::TypeText => Some(Action::TypeText(text)),
        PowerUserKind::RunAppleScript => Some(Action::RunAppleScript(text)),
        PowerUserKind::RunShellCommand => Some(Action::RunShellCommand(text)),
        PowerUserKind::CustomShortcut
        | PowerUserKind::HoldModifier
        | PowerUserKind::OpenApplication
        | PowerUserKind::Workflow => None,
    }
}

fn action_matches_query(action: &Action, localized: &str, query: &str) -> bool {
    query.is_empty()
        || localized.to_ascii_lowercase().contains(query)
        || action.label().to_ascii_lowercase().contains(query)
}

fn action_sections(
    slot: ActionRingSlot,
    current: Option<&Action>,
    extra_actions: &[Action],
    query: &str,
    pal: Palette,
) -> Vec<gpui::Div> {
    let mut index = 0usize;
    let mut rendered = Vec::new();
    for (category, actions) in ring_catalog_with_extra(extra_actions) {
        let matching: Vec<(usize, Action, SharedString)> = actions
            .into_iter()
            .filter_map(|action| {
                let label = localized_action_label(&action);
                if action_matches_query(&action, label.as_ref(), query) {
                    let row_index = index;
                    index += 1;
                    Some((row_index, action, label))
                } else {
                    None
                }
            })
            .collect();
        if matching.is_empty() {
            continue;
        }
        rendered.push(
            v_flex()
                .child(editor_section(
                    rust_i18n::t!(category.translation_key()),
                    pal,
                ))
                .children(matching.into_iter().map(|(row_index, action, label)| {
                    let selected = current == Some(&action);
                    let action_to_commit = action.clone();
                    let icon_path = action_icon_path(&action);
                    MenuRow::new(("ring-action", row_index))
                        .role(Role::MenuItem)
                        .aria_label(label.clone())
                        .selected(selected)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size_4()
                                        .flex_none()
                                        .text_color(pal.text_muted),
                                )
                                .child(label),
                        )
                        .when(selected, |row| {
                            row.child(
                                Icon::new(IconName::Check)
                                    .size_3()
                                    .text_color(rgb(theme::ACCENT_BLUE)),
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
        let category = action.category();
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

fn commit_action(slot: ActionRingSlot, action: Action, cx: &mut gpui::App) {
    let Ok(action) = RingAction::new(action) else {
        return;
    };
    commit_slot(slot, Some(action), cx);
}

fn commit_slot(slot: ActionRingSlot, action: Option<RingAction>, cx: &mut gpui::App) {
    AppState::apply(cx, |state| state.commit_action_ring_slot(slot, action));
}

fn commit_icon(slot: ActionRingSlot, icon: Option<ActionRingIcon>, cx: &mut gpui::App) {
    AppState::apply(cx, |state| state.commit_action_ring_icon(slot, icon));
}

fn commit_custom_icon_path(slot: ActionRingSlot, path: Option<String>, cx: &mut gpui::App) {
    AppState::apply(cx, |state| {
        state.commit_action_ring_custom_icon_path(slot, path)
    });
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, Render, ScrollDelta, ScrollEvent, ScrollHandle, TestAppContext,
        Window, point, px,
    };

    use super::*;

    struct SlotEditorView {
        application: Entity<InputState>,
        shortcut: Entity<InputState>,
        power_user: PowerUserInputs,
        library_scroll: ScrollHandle,
    }

    impl Render for SlotEditorView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let cut = RingAction::new(Action::Cut).expect("Cut is a ring action");
            h_flex().w(px(640.0)).items_start().child(action_library(
                ActionRingSlot::Top,
                Some(&ActionRingEntry::new(cut)),
                &self.application,
                &self.shortcut,
                &self.power_user,
                &[],
                None,
                &self.library_scroll,
                theme::palette(cx),
                cx,
            ))
        }
    }

    struct NestedScrollView {
        page_scroll: ScrollHandle,
        sidebar_scroll: ScrollHandle,
    }

    impl Render for NestedScrollView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("page-scroll")
                .w(px(160.0))
                .h(px(120.0))
                .track_scroll(&self.page_scroll)
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .h(px(300.0))
                        .child(
                            v_flex()
                                .w(px(160.0))
                                .h(px(100.0))
                                .child(action_rows_scroller(
                                    div().h(px(240.0)),
                                    &self.sidebar_scroll,
                                    theme::palette(cx),
                                )),
                        )
                        .child(div().h(px(200.0))),
                )
        }
    }

    #[gpui::test]
    fn sidebar_scroll_does_not_move_the_page(cx: &mut TestAppContext) {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);
        let page_scroll = ScrollHandle::new();
        let sidebar_scroll = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let page_scroll = page_scroll.clone();
            let sidebar_scroll = sidebar_scroll.clone();
            move |_, _| NestedScrollView {
                page_scroll,
                sidebar_scroll,
            }
        });
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));

        let overlay_before = cx
            .debug_bounds("scrollbar-overlay")
            .expect("scrollbar overlay should exist");
        assert_eq!(overlay_before.origin, point(px(0.0), px(0.0)));
        assert_eq!(overlay_before.size, gpui::size(px(160.0), px(100.0)));

        cx.simulate_event(ScrollEvent {
            position: point(px(80.0), px(50.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-20.0))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));

        assert_eq!(sidebar_scroll.offset().y, px(-20.0));
        assert_eq!(page_scroll.offset().y, px(0.0));

        let overlay_after_sidebar_scroll = cx
            .debug_bounds("scrollbar-overlay")
            .expect("scrollbar overlay should exist");
        assert_eq!(overlay_after_sidebar_scroll.origin, point(px(0.0), px(0.0)));
        assert_eq!(
            overlay_after_sidebar_scroll.size,
            gpui::size(px(160.0), px(100.0))
        );

        cx.simulate_click(point(px(155.0), px(80.0)), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));

        assert!(sidebar_scroll.offset().y < px(-20.0));
        assert_eq!(page_scroll.offset().y, px(0.0));

        cx.simulate_event(ScrollEvent {
            position: point(px(10.0), px(110.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-15.0))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));

        assert_eq!(page_scroll.offset().y, px(-15.0));

        let overlay_after_page_scroll = cx
            .debug_bounds("scrollbar-overlay")
            .expect("scrollbar overlay should exist");
        assert_eq!(overlay_after_page_scroll.origin, point(px(0.0), px(-15.0)));
    }

    #[gpui::test]
    fn custom_shortcut_stays_inside_the_slot_editor(cx: &mut TestAppContext) {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);
        let library_scroll = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let library_scroll = library_scroll.clone();
            move |window, cx| {
                let mut input = || cx.new(|cx| InputState::new(window, cx));
                SlotEditorView {
                    application: input(),
                    shortcut: input(),
                    power_user: PowerUserInputs {
                        search: input(),
                        custom_label: input(),
                        type_text: input(),
                        applescript: input(),
                        shell_command: input(),
                        custom_icon_path: input(),
                        icon_import_error: None,
                        on_browse_icon: None,
                    },
                    library_scroll,
                }
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let card = cx
            .debug_bounds("ring-slot-editor")
            .expect("the slot editor renders");
        let shortcut = cx
            .debug_bounds("ring-custom-shortcut")
            .expect("the custom shortcut editor renders");
        assert!(
            shortcut.top() >= card.top() && shortcut.bottom() <= card.bottom(),
            "custom shortcut {shortcut:?} is cut off by the slot editor {card:?}"
        );
    }
}
