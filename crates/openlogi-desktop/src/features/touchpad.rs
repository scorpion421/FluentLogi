//! Native Windows Fluent 2 `DetailTab::Touchpad` (`HID++ 0x6501 Gestures2` and
//! `0x6100 TouchpadRawXy`) panel for wireless and integrated Logitech touchpads
//! (`K400 Plus`, `K400 Pro`, `K830`, `T650`, `Casa`).

use std::rc::Rc;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollableElement as _,
    slider::Slider,
    v_flex,
};
use openlogi_core::binding::{Action, GestureDirection};
use openlogi_core::device::DeviceKind;
use openlogi_core::hid::TouchpadConfig;
use openlogi_ui::action_icons::TOUCHPAD_ICON;

use crate::features::binding_editor::{
    ActionOffer, PickFn, action_icon_path, action_rows_with, compact_panel,
    current_device_has_sensor_3d, paired_flow_peer_actions,
};
use crate::state::{AppState, Load, StateEvent};
use crate::ui::action::localized_action_label_with_state;
use crate::ui::commit_slider::{CommitSlider, SliderRange};
use crate::ui::components::{
    PanelCard, Toggle, control_button, control_input, localize_placeholder, toggle_row,
};
use crate::ui::slider_row::SliderRow;
use crate::ui::theme::{self, FocusRingStyle as _, Palette, PressableStyle as _, Typography as _};

const MULTIFINGER_DIRECTIONS: [GestureDirection; 5] = [
    GestureDirection::Up,
    GestureDirection::Down,
    GestureDirection::Left,
    GestureDirection::Right,
    GestureDirection::Click,
];

fn direction_label(dir: GestureDirection) -> SharedString {
    match dir {
        GestureDirection::Up => tr!("touchpad.swipe_up"),
        GestureDirection::Down => tr!("touchpad.swipe_down"),
        GestureDirection::Left => tr!("touchpad.swipe_left"),
        GestureDirection::Right => tr!("touchpad.swipe_right"),
        GestureDirection::Click => tr!("touchpad.three_finger_tap"),
    }
}

/// Stateful `DetailTab::Touchpad` view.
pub struct TouchpadPanel {
    scroll_speed: CommitSlider<u8>,
    open_direction: Option<GestureDirection>,
    search_input: Option<Entity<InputState>>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl TouchpadPanel {
    /// Construct the Touchpad settings panel.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let initial_speed = AppState::try_read(cx)
            .map_or(TouchpadConfig::DEFAULT_SCROLL_SPEED_PERCENT, |s| {
                s.current_touchpad_config().scroll_speed_percent
            });
        let scroll_speed = CommitSlider::new(
            SliderRange::new(
                TouchpadConfig::MIN_SCROLL_SPEED_PERCENT,
                TouchpadConfig::MAX_SCROLL_SPEED_PERCENT,
            ),
            initial_speed,
            cx,
            |_, pct, cx| {
                AppState::apply(cx, |state| {
                    let mut cfg = state.current_touchpad_config();
                    cfg.scroll_speed_percent = pct;
                    state.commit_touchpad_config(&cfg)
                });
            },
        );
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::TouchpadChanged(_)
                    | StateEvent::SmartActionsChanged
                    | StateEvent::DeviceConfigChanged(_)
                    | StateEvent::LanguageChanged
            )
        });
        Self {
            scroll_speed,
            open_direction: None,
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

    fn toggle_direction(&mut self, dir: GestureDirection, cx: &mut Context<Self>) {
        self.open_direction = (self.open_direction != Some(dir)).then_some(dir);
        cx.notify();
    }
}

impl Render for TouchpadPanel {
    #[expect(
        clippy::too_many_lines,
        reason = "assembles capability-gated Point & Click, Scroll & Zoom, Multi-finger Gestures, and Reset cards"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_search(window, cx);
        if let Some(search) = &self.search_input {
            localize_placeholder(search, tr!("actions.search_actions"), window, cx);
        }

        let pal = theme::palette(cx);
        let (tp_cfg, live_support, persistent, is_touch_mouse) = AppState::try_read(cx)
            .map_or_else(
                || (TouchpadConfig::default(), None, false, false),
                |state| {
                    let sup = match state.current_touchpad_load() {
                        Some(Load::Ready(info)) => Some(info.support),
                        _ => None,
                    };
                    let touch_mouse = state
                        .current_record()
                        .is_some_and(|record| record.kind == DeviceKind::Mouse);
                    (
                        state.current_touchpad_config(),
                        sup,
                        state.current_device_is_persistent(),
                        touch_mouse,
                    )
                },
            );
        self.scroll_speed
            .sync(tp_cfg.scroll_speed_percent, window, cx);

        // Capability-gate controls against live 0x6501 descriptors when online,
        // while keeping all switches pre-configurable for sleeping offline devices.
        let show_tap = live_support.is_none_or(|s| s.tap_to_click || s.raw_xy);
        let show_natural = live_support.is_none_or(|s| s.natural_scroll || s.raw_xy);
        let show_vertical_scroll = live_support.is_none_or(|s| s.vertical_scroll || s.raw_xy);
        let show_horizontal_scroll = live_support.is_none_or(|s| s.horizontal_scroll || s.raw_xy);
        let show_zoom = live_support.is_none_or(|s| s.pinch_to_zoom || s.raw_xy);
        let show_multifinger = live_support.is_none_or(|s| s.multifinger_gestures)
            || !tp_cfg.three_finger_gestures.is_empty();

        let touch_mouse_intro = (is_touch_mouse && !show_tap).then(|| {
            div()
                .debug_selector(|| "touch-mouse-surface-description".into())
                .w_full()
                .p_3()
                .rounded(pal.card_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("classic_secrets.touch_mouse_surface_description"))
        });

        let point_card = show_tap.then(|| {
            PanelCard::new(
                tr!("touchpad.point_click_title"),
                Icon::empty().path(TOUCHPAD_ICON),
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        div()
                            .when(is_touch_mouse, |d| {
                                d.debug_selector(|| "touch-mouse-surface-description".into())
                            })
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(if is_touch_mouse {
                                tr!("classic_secrets.touch_mouse_surface_description")
                            } else {
                                tr!("touchpad.point_click_description")
                            }),
                    )
                    .child(toggle_row(
                        "touchpad-tap-to-click-row",
                        pal,
                        tr!("touchpad.tap_to_click"),
                        tr!("touchpad.tap_to_click_description"),
                        Toggle::new("touchpad-tap-to-click")
                            .selected(tp_cfg.tap_to_click)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_touchpad_config();
                                    cfg.tap_to_click = on;
                                    state.commit_touchpad_config(&cfg)
                                });
                            }),
                    )),
            )
            .fill()
        });

        let speed_val = self.scroll_speed.value(cx);
        let scroll_card = PanelCard::new(
            tr!("touchpad.scroll_zoom_title"),
            Icon::empty().path(TOUCHPAD_ICON),
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("touchpad.scroll_zoom_description")),
                )
                .when(show_natural, |col| {
                    col.child(toggle_row(
                        "touchpad-natural-scroll-row",
                        pal,
                        tr!("touchpad.natural_scroll"),
                        tr!("touchpad.natural_scroll_description"),
                        Toggle::new("touchpad-natural-scroll")
                            .selected(tp_cfg.natural_scroll)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_touchpad_config();
                                    cfg.natural_scroll = on;
                                    state.commit_touchpad_config(&cfg)
                                });
                            }),
                    ))
                })
                .when(show_vertical_scroll, |col| {
                    col.child(toggle_row(
                        "touchpad-vertical-scroll-row",
                        pal,
                        tr!("touchpad.vertical_scroll"),
                        tr!("touchpad.vertical_scroll_description"),
                        Toggle::new("touchpad-vertical-scroll")
                            .selected(tp_cfg.vertical_scroll)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_touchpad_config();
                                    cfg.vertical_scroll = on;
                                    state.commit_touchpad_config(&cfg)
                                });
                            }),
                    ))
                })
                .when(show_horizontal_scroll, |col| {
                    col.child(toggle_row(
                        "touchpad-horizontal-scroll-row",
                        pal,
                        tr!("touchpad.horizontal_scroll"),
                        tr!("touchpad.horizontal_scroll_description"),
                        Toggle::new("touchpad-horizontal-scroll")
                            .selected(tp_cfg.horizontal_scroll)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_touchpad_config();
                                    cfg.horizontal_scroll = on;
                                    state.commit_touchpad_config(&cfg)
                                });
                            }),
                    ))
                })
                .when(show_zoom, |col| {
                    col.child(toggle_row(
                        "touchpad-pinch-zoom-row",
                        pal,
                        tr!("touchpad.pinch_to_zoom"),
                        tr!("touchpad.pinch_to_zoom_description"),
                        Toggle::new("touchpad-pinch-zoom")
                            .selected(tp_cfg.pinch_to_zoom)
                            .disabled(!persistent)
                            .on_change(|enabled, _, cx| {
                                let on = *enabled;
                                AppState::apply(cx, |state| {
                                    let mut cfg = state.current_touchpad_config();
                                    cfg.pinch_to_zoom = on;
                                    state.commit_touchpad_config(&cfg)
                                });
                            }),
                    ))
                })
                .child(
                    SliderRow::new(
                        tr!("touchpad.scroll_speed"),
                        Slider::new(self.scroll_speed.slider())
                            .horizontal()
                            .disabled(!persistent),
                    )
                    .value(format!("{speed_val}%"), ["200%"])
                    .when(
                        speed_val == TouchpadConfig::DEFAULT_SCROLL_SPEED_PERCENT,
                        |r| r.marker(tr!("common.default")),
                    )
                    .description(tr!("touchpad.scroll_speed_description"))
                    .compact(),
                ),
        )
        .fill();

        let multifinger_card = show_multifinger.then(|| {
            PanelCard::new(
                tr!("touchpad.multifinger_title"),
                Icon::empty().path("action-icons/move.svg"),
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("touchpad.multifinger_description")),
                    )
                    .children(MULTIFINGER_DIRECTIONS.into_iter().map(|dir| {
                        let current = tp_cfg
                            .three_finger_gestures
                            .get(&dir)
                            .cloned()
                            .unwrap_or(Action::None);
                        self.render_gesture_row(dir, &current, persistent, pal, cx)
                    })),
            )
            .fill()
        });

        let reset_card = PanelCard::new(
            tr!("touchpad.reset_title"),
            Icon::empty().path("action-icons/rotate-ccw.svg"),
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("touchpad.reset_description")),
                )
                .child(
                    control_button("touchpad-reset-defaults")
                        .debug_selector(|| "touchpad-reset-defaults".into())
                        .outline()
                        .disabled(!persistent)
                        .label(tr!("touchpad.reset_button"))
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::commit_reset_touchpad);
                        }),
                ),
        )
        .fill();

        v_flex()
            .debug_selector(|| "touchpad-panel".into())
            .w_full()
            .gap_3()
            .when_some(touch_mouse_intro, ParentElement::child)
            .when_some(point_card, ParentElement::child)
            .child(scroll_card)
            .when_some(multifinger_card, ParentElement::child)
            .child(reset_card)
    }
}

impl TouchpadPanel {
    #[expect(
        clippy::too_many_lines,
        reason = "renders expandable Fluent 2 action picker row for one touchpad swipe direction"
    )]
    fn render_gesture_row(
        &self,
        dir: GestureDirection,
        current: &Action,
        persistent: bool,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let expanded = self.open_direction == Some(dir);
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
            AppState::apply(cx, |state| {
                let mut cfg = state.current_touchpad_config();
                if matches!(picked, Action::None) {
                    cfg.three_finger_gestures.remove(&dir);
                } else {
                    cfg.three_finger_gestures.insert(dir, picked.clone());
                }
                state.commit_touchpad_config(&cfg)
            });
            view_close.update(cx, |this, cx| {
                this.open_direction = None;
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
                            .child(direction_label(dir)),
                    )
                    .child(
                        BaseButton::new(SharedString::from(format!("tp-gesture-{dir:?}")))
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
                                view.update(cx, |this, cx| this.toggle_direction(dir, cx));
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
                    "tp-pick",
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
                            .id(SharedString::from(format!("tp-picker-scroll-{dir:?}")))
                            .max_h(px(240.0))
                            .overflow_y_scrollbar()
                            .children(rows),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::assets::AssetResolver;
    use crate::state::tests::direct_inventory;
    use crate::state::tests::fn_lock::keyboard_inventory;
    use crate::state::{AppState, Sources};
    use openlogi_core::config::Config;

    #[gpui::test]
    fn touch_mouse_renders_tailored_surface_description(cx: &mut gpui::TestAppContext) {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);

        let mut mouse_inv = direct_inventory([0x71, 0x62, 0x00, 0x01]);
        if let Some(caps) = mouse_inv.paired[0].capabilities.as_mut() {
            caps.touchpad = true;
        }
        cx.update(|cx| {
            let resolver = AssetResolver::new();
            let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources {
                    inventories: &[mouse_inv],
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                })
            });
            AppState::set_global(state, cx);
        });

        let (panel, vcx) = cx.add_window_view(|_, cx| TouchpadPanel::new(cx));
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            vcx.debug_bounds("touch-mouse-surface-description")
                .is_some(),
            "DeviceKind::Mouse touch mouse must display touch_mouse_surface_description"
        );
        drop(panel);
        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();

        let mut kb_inv = keyboard_inventory(true);
        if let Some(caps) = kb_inv.paired[0].capabilities.as_mut() {
            caps.touchpad = true;
        }
        cx.update(|cx| {
            let resolver = AssetResolver::new();
            let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources {
                    inventories: &[kb_inv],
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                })
            });
            AppState::set_global(state, cx);
        });

        let (kb_panel, kvcx) = cx.add_window_view(|_, cx| TouchpadPanel::new(cx));
        kvcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            kvcx.debug_bounds("touch-mouse-surface-description")
                .is_none(),
            "integrated keyboard touchpad must keep standard touchpad copy"
        );
        drop(kb_panel);
        kvcx.update(|window, _| window.remove_window());
        kvcx.run_until_parked();
    }
}
