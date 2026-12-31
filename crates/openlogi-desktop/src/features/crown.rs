//! Native Windows Fluent 2 `DetailTab::Crown` (`HID++ 0x4600 Crown`) panel for
//! Logitech Craft and rotary dial devices: live Ratchet / Free-spin switching,
//! per-application rotary profiles, 2-way Turn and Press + Turn presets, open
//! Actions Ring adjustment, and Short/Long Press + Capacitive Tap bindings.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::binding::{Action, RingAdjustSpec};
use openlogi_core::hid::{CrownConfig, CrownTactileMode};
use openlogi_ipc::CrownPluginServerStatus;
use openlogi_ui::action_icons::CROWN_ICON;

use crate::features::binding_editor::{
    ActionOffer, PickFn, action_icon_path, action_rows_with, compact_panel,
    current_device_has_sensor_3d, paired_flow_peer_actions,
};
use crate::state::{AppState, Load, StateEvent};
use crate::ui::action::localized_action_label_with_state;
use crate::ui::components::{
    PanelCard, Pill, Toggle, control_button, control_input, localize_placeholder, toggle_row,
};
use crate::ui::theme::{
    self, FocusRingStyle as _, Palette, PressableStyle as _, SelectableStyle as _, Typography as _,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrownActionSlot {
    ShortPress,
    LongPress,
    SingleTap,
    DoubleTap,
}

const TWO_WAY_PRESETS: [Option<RingAdjustSpec>; 13] = [
    None,
    Some(RingAdjustSpec::SystemVolume),
    Some(RingAdjustSpec::DisplayBrightness),
    Some(RingAdjustSpec::Zoom),
    Some(RingAdjustSpec::BrowserTabs),
    Some(RingAdjustSpec::VirtualDesktops),
    Some(RingAdjustSpec::ApplicationSwitcher),
    Some(RingAdjustSpec::MediaTrack),
    Some(RingAdjustSpec::HistoryNavigation),
    Some(RingAdjustSpec::BrushSize),
    Some(RingAdjustSpec::KeyboardBacklight),
    Some(RingAdjustSpec::MouseDpi),
    Some(RingAdjustSpec::HorizontalScroll),
];

fn preset_label(spec: Option<&RingAdjustSpec>) -> SharedString {
    match spec {
        None => tr!("crown.adjust_off"),
        Some(RingAdjustSpec::SystemVolume) => tr!("action_ring.adjust_system_volume"),
        Some(RingAdjustSpec::DisplayBrightness) => tr!("action_ring.adjust_display_brightness"),
        Some(RingAdjustSpec::Zoom) => tr!("action_ring.adjust_zoom"),
        Some(RingAdjustSpec::BrowserTabs) => tr!("action_ring.adjust_browser_tabs"),
        Some(RingAdjustSpec::VirtualDesktops) => tr!("action_ring.adjust_virtual_desktops"),
        Some(RingAdjustSpec::ApplicationSwitcher) => tr!("action_ring.adjust_application_switcher"),
        Some(RingAdjustSpec::MediaTrack) => tr!("action_ring.adjust_media_track"),
        Some(RingAdjustSpec::HistoryNavigation) => tr!("action_ring.adjust_history_navigation"),
        Some(RingAdjustSpec::BrushSize) => tr!("action_ring.adjust_brush_size"),
        Some(RingAdjustSpec::KeyboardBacklight) => tr!("action_ring.adjust_keyboard_backlight"),
        Some(RingAdjustSpec::MouseDpi) => tr!("action_ring.adjust_mouse_dpi"),
        Some(RingAdjustSpec::HorizontalScroll) => tr!("action_ring.adjust_horizontal_scroll"),
        Some(RingAdjustSpec::CustomPair { .. }) => tr!("action_ring.adjust_custom_pair"),
    }
}

/// Stateful `DetailTab::Crown` view.
pub struct CrownPanel {
    open_slot: Option<CrownActionSlot>,
    search_input: Option<Entity<InputState>>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl CrownPanel {
    /// Construct the Crown settings panel.
    pub fn new(cx: &mut Context<Self>) -> Self {
        if let Some(state) = AppState::try_read(cx) {
            state.refresh_crown_plugin_server_status();
        }
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::CrownChanged(_)
                    | StateEvent::SmartActionsChanged
                    | StateEvent::DeviceConfigChanged(_)
                    | StateEvent::LanguageChanged
            )
        });
        Self {
            open_slot: None,
            search_input: None,
            state_obs,
        }
    }

    fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(tr!("actions.search_actions")));
            cx.subscribe(&input, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.search_input = Some(input);
        }
    }

    fn toggle_slot(&mut self, slot: CrownActionSlot, cx: &mut Context<Self>) {
        self.open_slot = (self.open_slot != Some(slot)).then_some(slot);
        cx.notify();
    }
}

impl Render for CrownPanel {
    #[expect(
        clippy::too_many_lines,
        reason = "assembles per-app bar and four Fluent 2 Crown configuration cards"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_search(window, cx);
        if let Some(search) = &self.search_input {
            localize_placeholder(search, tr!("actions.search_actions"), window, cx);
        }

        let pal = theme::palette(cx);
        let (crown_cfg, editing_app, live_state, persistent, recent_apps, plugin_status) =
            AppState::try_read(cx).map_or_else(
                || {
                    (
                        CrownConfig::default(),
                        None,
                        None,
                        false,
                        Vec::new(),
                        CrownPluginServerStatus::default(),
                    )
                },
                |state| {
                    let live = match state.current_crown_load() {
                        Some(Load::Ready(info)) => Some(**info),
                        _ => None,
                    };
                    let recents = state
                        .recent_apps()
                        .take(4)
                        .map(|(id, name)| (id.to_owned(), name.to_owned()))
                        .collect();
                    (
                        state.current_crown_config(),
                        state.editing_crown_app().map(str::to_owned),
                        live,
                        state.current_device_is_persistent(),
                        recents,
                        state.crown_plugin_server_status().clone(),
                    )
                },
            );

        let app_ovr = editing_app
            .as_deref()
            .and_then(|app| crown_cfg.per_app.get(app));
        let effective_mode = app_ovr
            .and_then(|o| o.tactile_mode)
            .unwrap_or(crown_cfg.tactile_mode);
        let effective_turn = app_ovr
            .and_then(|o| o.turn_adjust.clone())
            .or_else(|| crown_cfg.turn_adjust.clone());
        let effective_press_turn = app_ovr
            .and_then(|o| o.press_turn_adjust.clone())
            .or_else(|| crown_cfg.press_turn_adjust.clone());
        let effective_short_press = app_ovr
            .and_then(|o| o.short_press.clone())
            .unwrap_or_else(|| crown_cfg.short_press.clone());
        let active_tool_cycle: Vec<RingAdjustSpec> = if editing_app.is_some() {
            app_ovr.map_or_else(Vec::new, |o| o.tool_cycle.clone())
        } else {
            crown_cfg.tool_cycle.clone()
        };
        let active_tool_tactile_modes: BTreeMap<usize, CrownTactileMode> = if editing_app.is_some()
        {
            app_ovr.map_or_else(BTreeMap::new, |o| o.tool_tactile_modes.clone())
        } else {
            crown_cfg.tool_tactile_modes.clone()
        };
        let supports_touch = live_state.is_none_or(|s| s.supports_touch_tap)
            || !matches!(crown_cfg.tap, Action::None)
            || !matches!(crown_cfg.double_tap, Action::None);

        let app_profiles_bar = render_crown_profile_bar(
            &crown_cfg.per_app.keys().cloned().collect::<Vec<_>>(),
            editing_app.as_deref(),
            &recent_apps,
            persistent,
            pal,
        );

        let edit_app_for_mode = editing_app.clone();
        let tactile_card = PanelCard::new(
            tr!("crown.tactile_card_title"),
            Icon::empty().path(CROWN_ICON),
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("crown.tactile_card_description")),
                )
                .child(
                    ButtonGroup::new("crown-tactile-mode")
                        .w_full()
                        .outline()
                        .disabled(!persistent)
                        .children(CrownTactileMode::ALL.map(|mode| {
                            let (id, label) = match mode {
                                CrownTactileMode::Ratchet => {
                                    ("crown-mode-ratchet", tr!("crown.mode_ratchet"))
                                }
                                CrownTactileMode::FreeSpin => {
                                    ("crown-mode-freespin", tr!("crown.mode_free_spin"))
                                }
                            };
                            let app_key = edit_app_for_mode.clone();
                            Button::new(id)
                                .debug_selector(move || id.into())
                                .flex_1()
                                .label(label)
                                .selected(effective_mode == mode)
                                .selected_segment(persistent && effective_mode == mode, cx)
                                .on_click(move |_, _, cx| {
                                    let target_app = app_key.clone();
                                    AppState::apply(cx, |state| {
                                        if let Some(app) = target_app {
                                            state.commit_crown_app_override(&app, |ovr| {
                                                ovr.tactile_mode = Some(mode);
                                            })
                                        } else {
                                            let mut cfg = state.current_crown_config();
                                            cfg.tactile_mode = mode;
                                            state.commit_crown_config(&cfg)
                                        }
                                    });
                                })
                        })),
                ),
        )
        .fill();

        let rotation_card = PanelCard::new(
            tr!("crown.rotation_card_title"),
            Icon::empty().path(CROWN_ICON),
            v_flex()
                .w_full()
                .gap_4()
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("crown.rotation_card_description")),
                )
                .child(render_preset_group(
                    "crown-turn",
                    tr!("crown.turn_label"),
                    effective_turn.as_ref(),
                    editing_app.as_deref(),
                    false,
                    persistent,
                    pal,
                ))
                .child(render_preset_group(
                    "crown-press-turn",
                    tr!("crown.press_turn_label"),
                    effective_press_turn.as_ref(),
                    editing_app.as_deref(),
                    true,
                    persistent,
                    pal,
                ))
                .when(editing_app.is_none(), |col| {
                    col.child(toggle_row(
                        "crown-adjust-open-ring-row",
                        pal,
                        tr!("crown.adjust_open_ring"),
                        tr!("crown.adjust_open_ring_description"),
                        Toggle::new("crown-adjust-open-ring")
                            .selected(crown_cfg.adjust_open_actions_ring)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_crown_config();
                                    cfg.adjust_open_actions_ring = on;
                                    state.commit_crown_config(&cfg)
                                });
                            }),
                    ))
                }),
        )
        .fill();

        let press_card = PanelCard::new(
            tr!("crown.press_card_title"),
            Icon::empty().path("action-icons/circle-dot.svg"),
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("crown.press_card_description")),
                )
                .child(self.render_action_slot(
                    CrownActionSlot::ShortPress,
                    tr!("crown.short_press_label"),
                    &effective_short_press,
                    editing_app.clone(),
                    persistent,
                    pal,
                    cx,
                ))
                .when(editing_app.is_none(), |col| {
                    col.child(self.render_action_slot(
                        CrownActionSlot::LongPress,
                        tr!("crown.long_press_label"),
                        &crown_cfg.long_press,
                        None,
                        persistent,
                        pal,
                        cx,
                    ))
                }),
        )
        .fill();

        let tool_cycle_card = render_tool_cycle_card(
            &active_tool_cycle,
            &active_tool_tactile_modes,
            &crown_cfg.tap,
            editing_app.as_deref(),
            persistent,
            pal,
            cx,
        );

        let plugin_server_card = render_plugin_server_card(
            crown_cfg.enable_plugin_websocket,
            &plugin_status,
            persistent,
            pal,
        );

        let touch_card = (editing_app.is_none()).then(|| {
            let effective_single_tap =
                if active_tool_cycle.len() >= 2 && matches!(crown_cfg.tap, Action::None) {
                    &Action::CycleCrownTool
                } else {
                    &crown_cfg.tap
                };
            let tap_overrides_cycle = active_tool_cycle.len() >= 2
                && !matches!(crown_cfg.tap, Action::None | Action::CycleCrownTool);
            PanelCard::new(
                tr!("crown.touch_card_title"),
                Icon::empty().path("action-icons/dot.svg"),
                v_flex()
                    .debug_selector(|| "crown-touch-card".into())
                    .w_full()
                    .gap_3()
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("crown.touch_card_description")),
                    )
                    .child(toggle_row(
                        "crown-show-touch-hud-row",
                        pal,
                        tr!("crown.show_touch_hud"),
                        tr!("crown.show_touch_hud_description"),
                        Toggle::new("crown-show-touch-hud")
                            .selected(crown_cfg.show_touch_hud)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_crown_config();
                                    cfg.show_touch_hud = on;
                                    state.commit_crown_config(&cfg)
                                });
                            }),
                    ))
                    .when(supports_touch, |col| {
                        col.child(self.render_action_slot(
                            CrownActionSlot::SingleTap,
                            tr!("crown.single_tap_label"),
                            effective_single_tap,
                            None,
                            persistent,
                            pal,
                            cx,
                        ))
                        .when(tap_overrides_cycle, |c| {
                            c.child(render_tap_cycle_conflict_bar(
                                "crown-touch-switch-tap-to-cycle",
                                &crown_cfg.tap,
                                persistent,
                                pal,
                                cx,
                            ))
                        })
                        .child(self.render_action_slot(
                            CrownActionSlot::DoubleTap,
                            tr!("crown.double_tap_label"),
                            &crown_cfg.double_tap,
                            None,
                            persistent,
                            pal,
                            cx,
                        ))
                    }),
            )
            .fill()
        });

        v_flex()
            .debug_selector(|| "crown-panel".into())
            .w_full()
            .gap_3()
            .child(app_profiles_bar)
            .child(tactile_card)
            .child(rotation_card)
            .child(tool_cycle_card)
            .child(press_card)
            .when_some(touch_card, ParentElement::child)
            .child(plugin_server_card)
            .child(
                h_flex().w_full().justify_end().child(
                    control_button("crown-reset-defaults")
                        .debug_selector(|| "crown-reset-defaults".into())
                        .outline()
                        .disabled(!persistent)
                        .label(tr!("crown.reset_crown"))
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::commit_reset_crown);
                        }),
                ),
            )
    }
}

impl CrownPanel {
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "renders expandable Fluent 2 action picker row for one Crown press or tap gesture"
    )]
    fn render_action_slot(
        &self,
        slot: CrownActionSlot,
        title: SharedString,
        current: &Action,
        editing_app: Option<String>,
        persistent: bool,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let expanded = self.open_slot == Some(slot);
        let label = localized_action_label_with_state(current, cx);
        let icon_path = action_icon_path(current);
        let view = cx.entity();

        let query = self
            .search_input
            .as_ref()
            .map_or_else(String::new, |i| i.read(cx).value().to_string());
        let extra = paired_flow_peer_actions(cx);
        let view_close = view.clone();
        let on_pick: PickFn = Rc::new(move |picked, _win, cx| {
            let app_target = editing_app.clone();
            AppState::apply(cx, |state| {
                if let (CrownActionSlot::ShortPress, Some(app)) = (slot, app_target) {
                    state.commit_crown_app_override(&app, |o| o.short_press = Some(picked.clone()))
                } else {
                    let mut cfg = state.current_crown_config();
                    match slot {
                        CrownActionSlot::ShortPress => cfg.short_press = picked.clone(),
                        CrownActionSlot::LongPress => cfg.long_press = picked.clone(),
                        CrownActionSlot::SingleTap => cfg.tap = picked.clone(),
                        CrownActionSlot::DoubleTap => cfg.double_tap = picked.clone(),
                    }
                    state.commit_crown_config(&cfg)
                }
            });
            view_close.update(cx, |this, cx| {
                this.open_slot = None;
                cx.notify();
            });
        });

        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_body()
                            .text_color(pal.text_primary)
                            .child(title),
                    )
                    .child(
                        BaseButton::new(SharedString::from(format!("crown-slot-{slot:?}")))
                            .disabled(!persistent)
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(theme::CONTROL_H))
                            .min_w_0()
                            .max_w_full()
                            .px_3()
                            .rounded(pal.control_radius)
                            .border_1()
                            .border_color(if expanded { pal.accent } else { pal.border })
                            .bg(pal.control)
                            .cursor_pointer()
                            .pressable_fill(false, pal)
                            .focus_visible(move |s| s.focus_ring(pal))
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size_4()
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
                                    .child(label),
                            )
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| this.toggle_slot(slot, cx));
                            }),
                    ),
            )
            .when(expanded, |col| {
                let hidden_actions: &[Action] = if current_device_has_sensor_3d(cx) {
                    &[]
                } else {
                    &[Action::PresenterAirMouse]
                };
                let rows = action_rows_with(
                    "crown-pick",
                    Some(current),
                    &query,
                    ActionOffer {
                        extra: &extra,
                        hidden: hidden_actions,
                    },
                    &on_pick,
                    pal,
                );
                col.when_some(self.search_input.as_ref(), |c, inp| {
                    c.child(control_input(inp).cleanable(true))
                })
                .child(
                    compact_panel(pal).child(
                        div()
                            .id(SharedString::from(format!("crown-picker-scroll-{slot:?}")))
                            .max_h(px(240.0))
                            .overflow_y_scrollbar()
                            .children(rows),
                    ),
                )
            })
    }
}

fn render_crown_profile_bar(
    app_keys: &[String],
    editing_app: Option<&str>,
    recent_apps: &[(String, String)],
    persistent: bool,
    pal: Palette,
) -> gpui::Div {
    let addable: Vec<(String, String)> = recent_apps
        .iter()
        .filter(|(id, _)| !app_keys.contains(id))
        .cloned()
        .collect();

    v_flex()
        .w_full()
        .p_3()
        .gap_2()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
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
                        .child(
                            Pill::new("crown-prof-default", tr!("profiles.default_profile"))
                                .selected(editing_app.is_none())
                                .disabled(!persistent)
                                .on_click(|_, _, cx| {
                                    AppState::apply(cx, |state| state.set_editing_crown_app(None));
                                }),
                        )
                        .children(app_keys.iter().enumerate().map(|(ix, key)| {
                            let target = key.clone();
                            Pill::new(("crown-prof-app", ix), SharedString::from(key.clone()))
                                .selected(editing_app == Some(key.as_str()))
                                .disabled(!persistent)
                                .on_click(move |_, _, cx| {
                                    let next = target.clone();
                                    AppState::apply(cx, |state| {
                                        state.set_editing_crown_app(Some(next))
                                    });
                                })
                        })),
                )
                .when_some(editing_app.map(str::to_owned), |row, active_app| {
                    row.child(
                        Button::new("crown-remove-app-prof")
                            .ghost()
                            .compact()
                            .disabled(!persistent)
                            .icon(IconName::Close)
                            .label(tr!("profiles.remove_profile"))
                            .on_click(move |_, _, cx| {
                                let rm = active_app.clone();
                                AppState::apply(cx, |state| {
                                    state.commit_remove_crown_app_profile(&rm)
                                });
                            }),
                    )
                }),
        )
        .when(persistent && !addable.is_empty(), |col| {
            col.child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("profiles.add_app_profile")),
                    )
                    .children(addable.into_iter().enumerate().map(|(ix, (id, name))| {
                        Pill::new(
                            ("crown-add-app", ix),
                            SharedString::from(format!("+ {name}")),
                        )
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.commit_add_crown_app_profile(&id));
                        })
                    })),
            )
        })
}

fn render_preset_group(
    id_prefix: &'static str,
    heading: SharedString,
    current: Option<&RingAdjustSpec>,
    editing_app: Option<&str>,
    is_press_turn: bool,
    persistent: bool,
    pal: Palette,
) -> gpui::Div {
    let app_owned = editing_app.map(str::to_owned);
    v_flex()
        .w_full()
        .gap_1p5()
        .child(
            div()
                .text_body()
                .text_color(pal.text_primary)
                .child(heading),
        )
        .child(h_flex().w_full().flex_wrap().gap_1().children(
            TWO_WAY_PRESETS.iter().enumerate().map(|(ix, opt_spec)| {
                let selected = current == opt_spec.as_ref();
                let chosen = opt_spec.clone();
                let app_key = app_owned.clone();
                Pill::new(
                    SharedString::from(format!("{id_prefix}-preset-{ix}")),
                    preset_label(opt_spec.as_ref()),
                )
                .selected(selected)
                .disabled(!persistent)
                .on_click(move |_, _, cx| {
                    if !persistent {
                        return;
                    }
                    let next = chosen.clone();
                    let target_app = app_key.clone();
                    AppState::apply(cx, |state| {
                        if let Some(app) = target_app {
                            state.commit_crown_app_override(&app, |ovr| {
                                if is_press_turn {
                                    ovr.press_turn_adjust = next;
                                } else {
                                    ovr.turn_adjust = next;
                                }
                            })
                        } else {
                            let mut cfg = state.current_crown_config();
                            if is_press_turn {
                                cfg.press_turn_adjust = next;
                            } else {
                                cfg.turn_adjust = next;
                            }
                            state.commit_crown_config(&cfg)
                        }
                    });
                })
            }),
        ))
}

fn swap_tool_tactile_modes(
    modes: &mut BTreeMap<usize, CrownTactileMode>,
    a: usize,
    b: usize,
) {
    let mode_a = modes.remove(&a);
    let mode_b = modes.remove(&b);
    if let Some(m) = mode_a {
        modes.insert(b, m);
    }
    if let Some(m) = mode_b {
        modes.insert(a, m);
    }
}

fn commit_crown_tool_swap(
    editing_app: Option<String>,
    a: usize,
    b: usize,
    cx: &mut gpui::App,
) {
    AppState::apply(cx, |state| {
        if let Some(app) = editing_app {
            state.commit_crown_app_override(&app, |ovr| {
                if a < ovr.tool_cycle.len() && b < ovr.tool_cycle.len() {
                    ovr.tool_cycle.swap(a, b);
                    swap_tool_tactile_modes(&mut ovr.tool_tactile_modes, a, b);
                }
            })
        } else {
            let mut cfg = state.current_crown_config();
            if a < cfg.tool_cycle.len() && b < cfg.tool_cycle.len() {
                cfg.tool_cycle.swap(a, b);
                swap_tool_tactile_modes(&mut cfg.tool_tactile_modes, a, b);
            }
            state.commit_crown_config(&cfg)
        }
    });
}

fn commit_crown_tool_remove(editing_app: Option<String>, idx: usize, cx: &mut gpui::App) {
    AppState::apply(cx, |state| {
        if let Some(app) = editing_app {
            state.commit_crown_app_override(&app, |ovr| {
                let _ = ovr.remove_tool_at(idx);
            })
        } else {
            let mut cfg = state.current_crown_config();
            let _ = cfg.remove_tool_at(idx);
            state.commit_crown_config(&cfg)
        }
    });
}

fn commit_crown_tool_tactile_mode(
    editing_app: Option<String>,
    idx: usize,
    mode: Option<CrownTactileMode>,
    cx: &mut gpui::App,
) {
    AppState::apply(cx, |state| {
        if let Some(app) = editing_app {
            state.commit_crown_app_override(&app, |ovr| {
                if let Some(m) = mode {
                    ovr.tool_tactile_modes.insert(idx, m);
                } else {
                    ovr.tool_tactile_modes.remove(&idx);
                }
                ovr.prune_tool_tactile_modes();
            })
        } else {
            let mut cfg = state.current_crown_config();
            if let Some(m) = mode {
                cfg.tool_tactile_modes.insert(idx, m);
            } else {
                cfg.tool_tactile_modes.remove(&idx);
            }
            cfg.prune_tool_tactile_modes();
            state.commit_crown_config(&cfg)
        }
    });
}

fn render_tool_tactile_selector(
    idx: usize,
    current_mode: Option<CrownTactileMode>,
    editing_app: Option<&str>,
    persistent: bool,
    cx: &gpui::App,
) -> ButtonGroup {
    let options: [(Option<CrownTactileMode>, &'static str, SharedString); 3] = [
        (None, "default", tr!("crown.tool_tactile_default")),
        (
            Some(CrownTactileMode::Ratchet),
            "ratchet",
            tr!("crown.mode_ratchet"),
        ),
        (
            Some(CrownTactileMode::FreeSpin),
            "freespin",
            tr!("crown.mode_free_spin"),
        ),
    ];
    ButtonGroup::new(("crown-tool-tactile-group", idx))
        .outline()
        .disabled(!persistent)
        .children(options.into_iter().map(|(opt_mode, slug, label)| {
            let selected = current_mode == opt_mode;
            let app_target = editing_app.map(str::to_owned);
            let selector = format!("crown-tool-tactile-{idx}-{slug}");
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .compact()
                .label(label)
                .selected(selected)
                .selected_segment(persistent && selected, cx)
                .on_click(move |_, _, cx| {
                    commit_crown_tool_tactile_mode(app_target.clone(), idx, opt_mode, cx);
                })
        }))
}

fn render_plugin_server_card(
    enabled: bool,
    status: &CrownPluginServerStatus,
    persistent: bool,
    pal: Palette,
) -> PanelCard {
    let status_caption: SharedString = if !enabled || !status.listening {
        tr!("crown.plugin_server_status_off")
    } else if status.connected_clients == 0 {
        tr!("crown.plugin_server_status_idle")
    } else {
        let base = tr!(
            "crown.plugin_server_status_connected",
            count => status.connected_clients.to_string()
        );
        match status
            .active_plugin_app
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(app) => SharedString::from(format!("{base} ({app})")),
            None => base,
        }
    };

    PanelCard::new(
        tr!("crown.plugin_server_title"),
        Icon::empty().path(CROWN_ICON),
        v_flex()
            .debug_selector(|| "crown-plugin-server-card".into())
            .w_full()
            .gap_3()
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("crown.plugin_server_description")),
            )
            .child(toggle_row(
                "crown-plugin-server-enable-row",
                pal,
                tr!("crown.plugin_server_enable"),
                status_caption,
                Toggle::new("crown-plugin-server-enable")
                    .selected(enabled)
                    .disabled(!persistent)
                    .on_change(|checked, _, cx| {
                        let on = *checked;
                        AppState::apply(cx, |state| {
                            let mut cfg = state.current_crown_config();
                            cfg.enable_plugin_websocket = on;
                            state.commit_crown_config(&cfg)
                        });
                    }),
            )),
    )
    .fill()
}

fn commit_crown_tool_cycle(
    editing_app: Option<String>,
    next_cycle: Vec<RingAdjustSpec>,
    cx: &mut gpui::App,
) {
    AppState::apply(cx, |state| {
        if let Some(app) = editing_app {
            state.commit_crown_app_override(&app, |ovr| {
                ovr.tool_cycle = next_cycle;
            })
        } else {
            let mut cfg = state.current_crown_config();
            cfg.tool_cycle = next_cycle;
            state.commit_crown_config(&cfg)
        }
    });
}

fn render_tap_cycle_conflict_bar(
    button_id: &'static str,
    current_tap: &Action,
    persistent: bool,
    pal: Palette,
    cx: &gpui::App,
) -> gpui::Div {
    let current_label = localized_action_label_with_state(current_tap, cx);
    let summary = format!("{}: {}", tr!("crown.single_tap_label"), current_label);
    h_flex()
        .debug_selector(move || format!("{button_id}-bar"))
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.muted)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_caption()
                .text_color(pal.text_muted)
                .child(summary),
        )
        .child(
            Button::new(button_id)
                .debug_selector(move || button_id.into())
                .outline()
                .compact()
                .disabled(!persistent)
                .label(tr!("actions.cycle_crown_tool"))
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        let mut cfg = state.current_crown_config();
                        cfg.tap = Action::CycleCrownTool;
                        state.commit_crown_config(&cfg)
                    });
                }),
        )
}

#[expect(
    clippy::too_many_lines,
    reason = "multi-tool tap cycle card lays out ordered tool rows, tactile selectors, reorder/remove controls, tap-cycle conflict hint, and preset add pills"
)]
fn render_tool_cycle_card(
    cycle: &[RingAdjustSpec],
    tool_tactile_modes: &BTreeMap<usize, CrownTactileMode>,
    crown_tap: &Action,
    editing_app: Option<&str>,
    persistent: bool,
    pal: Palette,
    cx: &gpui::App,
) -> PanelCard {
    let app_owned = editing_app.map(str::to_owned);
    let total = cycle.len();
    let tap_overrides_cycle =
        total >= 2 && !matches!(crown_tap, Action::None | Action::CycleCrownTool);

    PanelCard::new(
        tr!("crown.tool_cycle_title"),
        Icon::empty().path(CROWN_ICON),
        v_flex()
            .debug_selector(|| "crown-tool-cycle-card".into())
            .w_full()
            .gap_3()
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("crown.tool_cycle_description")),
            )
            .child(
                div()
                    .debug_selector(|| "crown-shift-tap-reverse-hint".into())
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("crown.shift_tap_reverse_hint")),
            )
            .when(tap_overrides_cycle, |col| {
                col.child(render_tap_cycle_conflict_bar(
                    "crown-cycle-switch-tap-to-cycle",
                    crown_tap,
                    persistent,
                    pal,
                    cx,
                ))
            })
            .when(!cycle.is_empty(), |col| {
                col.child(
                    v_flex().w_full().gap_1p5().children(
                        cycle
                            .iter()
                            .enumerate()
                            .map(|(idx, spec)| {
                                let label = preset_label(Some(spec));
                                let tool_mode = tool_tactile_modes.get(&idx).copied();
                                let up_app = app_owned.clone();
                                let down_app = app_owned.clone();
                                let rm_app = app_owned.clone();
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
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
                                        h_flex()
                                            .min_w_0()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_caption()
                                                    .text_color(pal.text_muted)
                                                    .child(format!("{}.", idx + 1)),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_body()
                                                    .text_color(pal.text_primary)
                                                    .child(label),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1p5()
                                            .child(render_tool_tactile_selector(
                                                idx,
                                                tool_mode,
                                                editing_app,
                                                persistent,
                                                cx,
                                            ))
                                            .child(
                                                Button::new(("crown-cycle-up", idx))
                                                    .ghost()
                                                    .compact()
                                                    .disabled(!persistent || idx == 0)
                                                    .icon(IconName::ChevronUp)
                                                    .on_click(move |_, _, cx| {
                                                        if idx > 0 {
                                                            commit_crown_tool_swap(
                                                                up_app.clone(),
                                                                idx - 1,
                                                                idx,
                                                                cx,
                                                            );
                                                        }
                                                    }),
                                            )
                                            .child(
                                                Button::new(("crown-cycle-down", idx))
                                                    .ghost()
                                                    .compact()
                                                    .disabled(!persistent || idx + 1 >= total)
                                                    .icon(IconName::ChevronDown)
                                                    .on_click(move |_, _, cx| {
                                                        if idx + 1 < total {
                                                            commit_crown_tool_swap(
                                                                down_app.clone(),
                                                                idx,
                                                                idx + 1,
                                                                cx,
                                                            );
                                                        }
                                                    }),
                                            )
                                            .child(
                                                Button::new(("crown-cycle-remove", idx))
                                                    .debug_selector(move || {
                                                        format!("crown-cycle-remove-{idx}")
                                                    })
                                                    .ghost()
                                                    .compact()
                                                    .disabled(!persistent)
                                                    .icon(IconName::Close)
                                                    .label(tr!("crown.remove_cycle_tool"))
                                                    .on_click(move |_, _, cx| {
                                                        commit_crown_tool_remove(
                                                            rm_app.clone(),
                                                            idx,
                                                            cx,
                                                        );
                                                    }),
                                            ),
                                    )
                            }),
                    ),
                )
            })
            .child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("crown.add_cycle_tool")),
                    )
                    .child(
                        h_flex().w_full().flex_wrap().gap_1().children(
                            RingAdjustSpec::PRESETS
                                .iter()
                                .enumerate()
                                .map(|(ix, spec)| {
                                    let chosen = spec.clone();
                                    let base_cycle = cycle.to_vec();
                                    let add_app = app_owned.clone();
                                    let pill_label = SharedString::from(format!(
                                        "+ {}",
                                        preset_label(Some(spec))
                                    ));
                                    Pill::new(("crown-add-cycle-tool", ix), pill_label)
                                        .disabled(!persistent)
                                        .on_click(move |_, _, cx| {
                                            if !persistent {
                                                return;
                                            }
                                            let mut next = base_cycle.clone();
                                            next.push(chosen.clone());
                                            commit_crown_tool_cycle(add_app.clone(), next, cx);
                                        })
                                }),
                        ),
                    ),
            ),
    )
    .fill()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::assets::AssetResolver;
    use crate::state::tests::fn_lock::keyboard_inventory;
    use crate::state::{AppState, Sources};
    use openlogi_core::config::Config;

    #[gpui::test]
    fn crown_panel_shows_tap_cycle_conflict_and_hides_global_touch_card_in_app_profile(
        cx: &mut gpui::TestAppContext,
    ) {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);

        let mut kb_inv = keyboard_inventory(true);
        if let Some(caps) = kb_inv.paired[0].capabilities.as_mut() {
            caps.crown = true;
        }
        cx.update(|cx| {
            let resolver = AssetResolver::new();
            let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                let mut state = AppState::new(Sources {
                    inventories: &[kb_inv],
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                });
                let cfg = CrownConfig {
                    tool_cycle: vec![RingAdjustSpec::BrushSize, RingAdjustSpec::Zoom],
                    tap: Action::PlayPause,
                    ..CrownConfig::default()
                };
                let _ = state.commit_crown_config(&cfg);
                state
            });
            AppState::set_global(state, cx);
        });

        let (panel, vcx) = cx.add_window_view(|_, cx| CrownPanel::new(cx));
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        // Default scope shows both Touch card and tap-cycle conflict bar because `tap = PlayPause`.
        assert!(vcx.debug_bounds("crown-touch-card").is_some());
        assert!(
            vcx.debug_bounds("crown-cycle-switch-tap-to-cycle-bar")
                .is_some()
        );

        // Switching to an app profile hides device-global `crown-touch-card`.
        vcx.update(|_, cx| {
            AppState::apply(cx, |state| {
                state.commit_add_crown_app_profile("exe:photoshop.exe")
            });
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            vcx.debug_bounds("crown-touch-card").is_none(),
            "device-global Touch card must hide while editing an app profile"
        );

        // Returning to Default and setting `tap = CycleCrownTool` clears the conflict bar.
        vcx.update(|_, cx| {
            AppState::apply(cx, |state| {
                let _ = state.set_editing_crown_app(None);
                let mut cfg = state.current_crown_config();
                cfg.tap = Action::CycleCrownTool;
                state.commit_crown_config(&cfg)
            });
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("crown-touch-card").is_some());
        assert!(
            vcx.debug_bounds("crown-cycle-switch-tap-to-cycle-bar")
                .is_none()
        );

        drop(panel);
        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn crown_panel_renders_shift_tap_hint_tool_tactile_modes_remove_shift_and_plugin_server(
        cx: &mut gpui::TestAppContext,
    ) {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);

        let mut kb_inv = keyboard_inventory(true);
        if let Some(caps) = kb_inv.paired[0].capabilities.as_mut() {
            caps.crown = true;
        }
        let mut rx_opt = None;
        cx.update(|cx| {
            let resolver = AssetResolver::new();
            let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
            rx_opt = Some(rx);
            let state = cx.new(|_| {
                let mut state = AppState::new(Sources {
                    inventories: &[kb_inv],
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                });
                let cfg = CrownConfig {
                    tool_cycle: vec![
                        RingAdjustSpec::BrushSize,
                        RingAdjustSpec::Zoom,
                        RingAdjustSpec::SystemVolume,
                    ],
                    tool_tactile_modes: BTreeMap::from([
                        (0, CrownTactileMode::Ratchet),
                        (2, CrownTactileMode::FreeSpin),
                    ]),
                    enable_plugin_websocket: true,
                    ..CrownConfig::default()
                };
                let _ = state.commit_crown_config(&cfg);
                let _ = state.apply_crown_plugin_server_status(CrownPluginServerStatus {
                    listening: true,
                    connected_clients: 1,
                    active_plugin_app: Some("Blender".into()),
                });
                state
            });
            AppState::set_global(state, cx);
        });

        let (panel, vcx) = cx.add_window_view(|_, cx| CrownPanel::new(cx));
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(vcx.debug_bounds("crown-shift-tap-reverse-hint").is_some());
        assert!(vcx.debug_bounds("crown-tool-tactile-0-ratchet").is_some());
        assert!(vcx.debug_bounds("crown-tool-tactile-2-freespin").is_some());
        assert!(vcx.debug_bounds("crown-plugin-server-card").is_some());

        // Removing tool 0 shifts tool 2's FreeSpin override down to index 1.
        vcx.update(|_, cx| {
            commit_crown_tool_remove(None, 0, cx);
            let cfg = AppState::try_read(cx).unwrap().current_crown_config();
            assert_eq!(
                cfg.tool_cycle,
                vec![RingAdjustSpec::Zoom, RingAdjustSpec::SystemVolume]
            );
            assert_eq!(cfg.tool_tactile_modes.get(&0), None);
            assert_eq!(
                cfg.tool_tactile_modes.get(&1),
                Some(&CrownTactileMode::FreeSpin)
            );
        });

        drop(panel);
        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();
        drop(rx_opt);
    }
}
