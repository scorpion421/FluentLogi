//! Tray menu customization page (`Settings -> Tray menu`):
//! 1. Tray icon visibility and left-click action selector.
//! 2. Interactive menu structure editor with insertion targeting, reordering,
//!    built-in item catalog, custom command / section label builder, and live
//!    Fluent 2 visual mini-preview.

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use openlogi_core::config::{
    SmoothWheelMode, TrayLeftClickAction, TrayMenuConfig, TrayMenuEntry, TrayMenuItemKind,
};

use super::{AppState, SettingField, SettingGroup, SettingItem, SettingPage, StateEvent, theme};
use crate::ui::components::{Toggle, control_button, control_input, localize_placeholder};
use crate::ui::theme::{Palette, SelectableStyle as _, Typography as _};

/// Interactive Fluent 2 tray menu structure editor and live preview.
pub(super) struct TrayMenuEditor {
    selected_index: Option<usize>,
    label_input: Entity<InputState>,
    target_input: Entity<InputState>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl TrayMenuEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let label_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("tray.custom_label_placeholder"))
        });
        let target_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("tray.custom_target_placeholder"))
        });
        cx.subscribe_in(
            &label_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_custom_entry(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &target_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_custom_entry(window, cx);
                }
            },
        )
        .detach();
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::SettingsChanged | StateEvent::LanguageChanged
            )
        });
        Self {
            selected_index: None,
            label_input,
            target_input,
            state_obs,
        }
    }

    fn insert_entry(&mut self, entry: TrayMenuEntry, cx: &mut Context<Self>) {
        let mut menu = current_tray_menu(cx);
        let pos = menu.insert_after(self.selected_index, entry);
        self.selected_index = Some(pos);
        AppState::apply(cx, |state| state.commit_tray_menu(menu));
        cx.notify();
    }

    fn move_entry(&mut self, index: usize, up: bool, cx: &mut Context<Self>) {
        let mut menu = current_tray_menu(cx);
        let moved = if up {
            menu.move_up(index)
        } else {
            menu.move_down(index)
        };
        if let Some(new_index) = moved {
            self.selected_index = Some(new_index);
            AppState::apply(cx, |state| state.commit_tray_menu(menu));
            cx.notify();
        }
    }

    fn remove_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut menu = current_tray_menu(cx);
        if !menu.remove_at(index) {
            return;
        }
        self.selected_index = match self.selected_index {
            Some(sel) if sel == index => None,
            Some(sel) if sel > index => Some(sel - 1),
            other => other,
        };
        AppState::apply(cx, |state| state.commit_tray_menu(menu));
        cx.notify();
    }

    fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        self.selected_index = None;
        AppState::apply(cx, |state| {
            state.commit_tray_menu(TrayMenuConfig::default())
        });
        cx.notify();
    }

    fn add_custom_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        if label.is_empty() {
            return;
        }
        let target = self.target_input.read(cx).value().trim().to_string();
        let item = if target.is_empty() {
            TrayMenuItemKind::SectionLabel { text: label }
        } else {
            TrayMenuItemKind::CustomCommand { label, target }
        };
        self.insert_entry(TrayMenuEntry::new(item), cx);
        self.label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.target_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn render_toolbar(is_default: bool, cx: &mut Context<Self>) -> gpui::Div {
        h_flex()
            .debug_selector(|| "tray-menu-toolbar".into())
            .w_full()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                control_button("tray-add-separator")
                    .debug_selector(|| "tray-add-separator".into())
                    .accessibility_label(tr!("tray.add_separator"))
                    .outline()
                    .icon(IconName::Plus)
                    .label(tr!("tray.add_separator"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.insert_entry(TrayMenuEntry::new(TrayMenuItemKind::Separator), cx);
                    })),
            )
            .child(
                control_button("tray-add-section-label")
                    .debug_selector(|| "tray-add-section-label".into())
                    .accessibility_label(tr!("tray.add_section_label"))
                    .outline()
                    .icon(IconName::Plus)
                    .label(tr!("tray.add_section_label"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.insert_entry(
                            TrayMenuEntry::new(TrayMenuItemKind::SectionLabel {
                                text: tr!("tray.item_section_label").to_string(),
                            }),
                            cx,
                        );
                    })),
            )
            .when(cfg!(target_os = "windows"), |bar| {
                bar.child(
                    control_button("tray-preview-flyout")
                        .debug_selector(|| "tray-preview-flyout".into())
                        .accessibility_label(tr!("tray.preview_flyout"))
                        .primary()
                        .icon(IconName::Eye)
                        .label(tr!("tray.preview_flyout"))
                        .on_click(|_, _, cx| {
                            if let Some(state) = AppState::try_read(cx) {
                                state.preview_tray_flyout();
                            }
                        }),
                )
            })
            .child(
                control_button("tray-reset-default")
                    .debug_selector(|| "tray-reset-default".into())
                    .accessibility_label(tr!("tray.reset_menu"))
                    .outline()
                    .disabled(is_default)
                    .icon(IconName::RotateCw)
                    .label(tr!("tray.reset_menu"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset_defaults(cx);
                    })),
            )
    }

    fn render_structure_list(
        &self,
        items: &[TrayMenuEntry],
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let total = items.len();
        v_flex()
            .debug_selector(|| "tray-menu-structure-list".into())
            .w_full()
            .p_2()
            .gap_1()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| self.render_structure_row(index, total, entry, pal, cx)),
            )
    }

    fn render_structure_row(
        &self,
        index: usize,
        total: usize,
        entry: &TrayMenuEntry,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let selected = self.selected_index == Some(index);
        let title = entry_display_title(&entry.item);
        let subtitle = entry_display_subtitle(&entry.item);
        let view = cx.entity();

        h_flex()
            .id(("tray-row", index))
            .debug_selector(move || format!("tray-row-{index}"))
            .w_full()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(pal.control_radius)
            .selected_border(selected, pal)
            .bg(pal.control)
            .selected_palette_fill(selected, pal)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_index = Some(index);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(22.))
                    .flex_none()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(format!("{}", index + 1)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_body()
                            .text_color(if entry.enabled {
                                pal.text_primary
                            } else {
                                pal.text_muted
                            })
                            .truncate()
                            .child(title.clone()),
                    )
                    .when_some(subtitle, |col, sub| {
                        col.child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .truncate()
                                .child(sub),
                        )
                    }),
            )
            .child(row_controls(index, total, entry.enabled, title, view))
    }

    fn render_catalog_section(pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = TrayMenuItemKind::CATALOG
            .iter()
            .enumerate()
            .map(|(ix, kind)| {
                let item = kind.clone();
                let label = item_catalog_label(kind);
                control_button(("tray-catalog", ix))
                    .debug_selector(move || format!("tray-catalog-{ix}"))
                    .accessibility_label(label.clone())
                    .outline()
                    .icon(IconName::Plus)
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.insert_entry(TrayMenuEntry::new(item.clone()), cx);
                    }))
            });

        v_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .text_subheading()
                    .text_color(pal.text_primary)
                    .child(tr!("tray.catalog_heading")),
            )
            .child(h_flex().w_full().flex_wrap().gap_1p5().children(buttons))
    }

    fn render_custom_builder(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        v_flex()
            .debug_selector(|| "tray-custom-item-builder".into())
            .w_full()
            .p_3()
            .gap_2()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .child(
                div()
                    .text_subheading()
                    .text_color(pal.text_primary)
                    .child(tr!("tray.custom_item_heading")),
            )
            .child(control_input(&self.label_input))
            .child(control_input(&self.target_input))
            .child(
                h_flex().w_full().justify_end().child(
                    control_button("tray-add-custom")
                        .debug_selector(|| "tray-add-custom".into())
                        .accessibility_label(tr!("tray.add_custom_item"))
                        .primary()
                        .icon(IconName::Plus)
                        .label(tr!("tray.add_custom_item"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_custom_entry(window, cx);
                        })),
                ),
            )
    }
}

impl Render for TrayMenuEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(
            &self.label_input,
            tr!("tray.custom_label_placeholder"),
            window,
            cx,
        );
        localize_placeholder(
            &self.target_input,
            tr!("tray.custom_target_placeholder"),
            window,
            cx,
        );

        let pal = theme::palette(cx);
        let menu = current_tray_menu(cx);
        let (smooth_on, momentum_on) = AppState::try_read(cx).map_or((false, false), |state| {
            let settings = state.app_settings();
            (
                settings.effective_smooth_scroll_policy().mode == SmoothWheelMode::Selective,
                settings.momentum_scrolling.enabled,
            )
        });

        v_flex()
            .debug_selector(|| "tray-menu-editor".into())
            .w_full()
            .min_w_0()
            .gap_3()
            .child(Self::render_toolbar(menu.is_default(), cx))
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("tray.insert_hint")),
            )
            .child(self.render_structure_list(&menu.items, pal, cx))
            .child(Self::render_catalog_section(pal, cx))
            .child(self.render_custom_builder(pal, cx))
            .child(render_live_preview(
                &menu.items,
                smooth_on,
                momentum_on,
                pal,
            ))
    }
}

/// Build the `Tray menu` Settings page with icon behavior and menu structure groups.
pub(super) fn tray_menu_page(editor: Entity<TrayMenuEditor>) -> SettingPage {
    let visibility_item = SettingItem::new(
        if cfg!(target_os = "macos") {
            tr!("app.show_in_menu_bar")
        } else {
            tr!("app.show_in_the_notification_area")
        },
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().show_in_menu_bar),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_show_in_menu_bar(enabled));
            },
        ),
    )
    .description(if cfg!(target_os = "macos") {
        tr!("app.menu_bar_visibility_description")
    } else {
        tr!("app.notification_area_visibility_description")
    });

    let left_click_item = SettingItem::new(
        tr!("tray.left_click_action"),
        SettingField::render(|_, _, cx| left_click_segment(cx)),
    )
    .layout(gpui::Axis::Vertical)
    .description(tr!("tray.left_click_action_description"));

    let icon_group = SettingGroup::new()
        .title(tr!("tray.settings_icon_group"))
        .description(tr!("tray.settings_icon_group_description"))
        .item(visibility_item)
        .item(left_click_item);

    let layout_group = SettingGroup::new()
        .title(tr!("tray.settings_layout_group"))
        .description(tr!("tray.settings_layout_group_description"))
        .item(
            SettingItem::render(move |_, _, _| editor.clone()).keywords([
                tr!("tray.settings_layout_group"),
                tr!("tray.catalog_heading"),
            ]),
        );

    SettingPage::new(tr!("tray.settings_page_title"))
        .icon(IconName::Menu)
        .resettable(false)
        .group(icon_group)
        .group(layout_group)
}

fn current_tray_menu(cx: &App) -> TrayMenuConfig {
    AppState::try_read(cx).map_or_else(TrayMenuConfig::default, |state| {
        state.app_settings().tray_menu.clone()
    })
}

fn left_click_segment(cx: &App) -> ButtonGroup {
    let selected = current_tray_menu(cx).left_click;
    ButtonGroup::new("tray-left-click-action")
        .outline()
        .children(
            TrayLeftClickAction::ALL
                .into_iter()
                .enumerate()
                .map(|(ix, action)| {
                    let active = selected == action;
                    let label = left_click_label(action);
                    Button::new(("tray-left-click", ix))
                        .debug_selector(move || format!("tray-left-click-{ix}"))
                        .accessibility_label(label.clone())
                        .label(label)
                        .selected(active)
                        .selected_segment(active, cx)
                }),
        )
        .on_click(|indices, _, cx| {
            if let Some(&action) = indices
                .first()
                .and_then(|&index| TrayLeftClickAction::ALL.get(index))
            {
                let mut menu = current_tray_menu(cx);
                menu.left_click = action;
                AppState::apply(cx, |state| state.commit_tray_menu(menu));
            }
        })
}

fn row_controls(
    index: usize,
    total: usize,
    enabled: bool,
    title: SharedString,
    view: Entity<TrayMenuEditor>,
) -> gpui::Div {
    let up_view = view.clone();
    let down_view = view.clone();

    h_flex()
        .items_center()
        .gap_1()
        .flex_none()
        .child(
            Toggle::new(("tray-row-toggle", index))
                .selected(enabled)
                .accessibility_label(title)
                .on_change(move |checked, _, cx| {
                    let mut menu = current_tray_menu(cx);
                    if menu.set_enabled(index, *checked) {
                        AppState::apply(cx, |state| state.commit_tray_menu(menu));
                    }
                }),
        )
        .child(
            Button::new(("tray-row-up", index))
                .accessibility_label(tr!("tray.move_up"))
                .compact()
                .ghost()
                .icon(IconName::ArrowUp)
                .disabled(index == 0)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    up_view.update(cx, |this, cx| this.move_entry(index, true, cx));
                }),
        )
        .child(
            Button::new(("tray-row-down", index))
                .accessibility_label(tr!("tray.move_down"))
                .compact()
                .ghost()
                .icon(IconName::ArrowDown)
                .disabled(index + 1 >= total)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    down_view.update(cx, |this, cx| this.move_entry(index, false, cx));
                }),
        )
        .child(
            Button::new(("tray-row-remove", index))
                .accessibility_label(tr!("tray.remove_item"))
                .compact()
                .ghost()
                .icon(IconName::Close)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |this, cx| this.remove_entry(index, cx));
                }),
        )
}

fn render_live_preview(
    items: &[TrayMenuEntry],
    smooth_on: bool,
    momentum_on: bool,
    pal: Palette,
) -> gpui::Div {
    let rows = items
        .iter()
        .filter(|entry| entry.enabled)
        .map(|entry| preview_node(&entry.item, smooth_on, momentum_on, pal));

    v_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .text_subheading()
                .text_color(pal.text_primary)
                .child(tr!("tray.preview_heading")),
        )
        .child(
            v_flex()
                .debug_selector(|| "tray-live-preview".into())
                .w(px(260.))
                .p_1p5()
                .gap_0p5()
                .rounded(pal.card_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .children(rows),
        )
}

fn preview_node(
    kind: &TrayMenuItemKind,
    smooth_on: bool,
    momentum_on: bool,
    pal: Palette,
) -> gpui::Div {
    match kind {
        TrayMenuItemKind::Separator => div().my_1().mx_1().h(px(1.)).bg(pal.border),
        TrayMenuItemKind::SectionLabel { text } => div()
            .px_2()
            .pt_1()
            .pb_0p5()
            .text_caption()
            .text_color(pal.text_muted)
            .child(text.clone()),
        other => {
            let label = item_catalog_label(other);
            let state_badge = match other {
                TrayMenuItemKind::ToggleSmoothScrolling => Some(if smooth_on {
                    tr!("tray.state_on")
                } else {
                    tr!("tray.state_off")
                }),
                TrayMenuItemKind::ToggleMomentumScrolling => Some(if momentum_on {
                    tr!("tray.state_on")
                } else {
                    tr!("tray.state_off")
                }),
                _ => None,
            };
            let has_submenu = matches!(
                other,
                TrayMenuItemKind::ConnectedDevices | TrayMenuItemKind::AllDevices
            );
            let is_quit = matches!(other, TrayMenuItemKind::Quit);
            h_flex()
                .w_full()
                .h(px(theme::CONTROL_H))
                .px_2()
                .items_center()
                .justify_between()
                .gap_2()
                .rounded(pal.control_radius)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_body()
                        .text_color(if is_quit {
                            pal.text_danger
                        } else {
                            pal.text_primary
                        })
                        .child(label),
                )
                .when_some(state_badge, |row, badge| {
                    row.child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(pal.control_radius)
                            .bg(pal.muted)
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(badge),
                    )
                })
                .when(has_submenu, |row| {
                    row.child(
                        Icon::new(IconName::ChevronRight)
                            .size_3p5()
                            .text_color(pal.text_muted),
                    )
                })
        }
    }
}

fn left_click_label(action: TrayLeftClickAction) -> SharedString {
    match action {
        TrayLeftClickAction::ShowApp => tr!("tray.left_click_show_app"),
        TrayLeftClickAction::OpenTrayMenu => tr!("tray.left_click_open_menu"),
        TrayLeftClickAction::ToggleSmoothScrolling => tr!("tray.left_click_toggle_smooth"),
        TrayLeftClickAction::OpenSettings => tr!("tray.left_click_open_settings"),
    }
}

fn entry_display_title(kind: &TrayMenuItemKind) -> SharedString {
    match kind {
        TrayMenuItemKind::Separator => {
            SharedString::from(format!("--- {} ---", tr!("tray.item_separator")))
        }
        TrayMenuItemKind::SectionLabel { text } => SharedString::from(text.clone()),
        TrayMenuItemKind::CustomCommand { label, .. }
        | TrayMenuItemKind::CustomShortcut { label, .. } => SharedString::from(label.clone()),
        other => item_catalog_label(other),
    }
}

fn entry_display_subtitle(kind: &TrayMenuItemKind) -> Option<SharedString> {
    match kind {
        TrayMenuItemKind::CustomCommand { target, .. } => Some(SharedString::from(target.clone())),
        TrayMenuItemKind::CustomShortcut { chord, .. } => {
            Some(SharedString::from(chord.rendered_label()))
        }
        TrayMenuItemKind::SectionLabel { .. } => Some(tr!("tray.item_section_label")),
        _ => None,
    }
}

fn item_catalog_label(kind: &TrayMenuItemKind) -> SharedString {
    match kind {
        TrayMenuItemKind::ConnectedDevices => tr!("tray.item_connected_devices"),
        TrayMenuItemKind::AllDevices => tr!("tray.item_all_devices"),
        TrayMenuItemKind::ToggleSmoothScrolling => tr!("tray.item_toggle_smooth_scroll"),
        TrayMenuItemKind::ToggleMomentumScrolling => tr!("tray.item_toggle_momentum"),
        TrayMenuItemKind::CycleDpi => tr!("tray.item_cycle_dpi"),
        TrayMenuItemKind::ToggleSmartShift => tr!("tray.item_toggle_smartshift"),
        TrayMenuItemKind::ActiveProfile => tr!("tray.item_active_profile"),
        TrayMenuItemKind::FlowStatus => tr!("tray.item_flow_status"),
        TrayMenuItemKind::AddDevice => tr!("tray.item_add_device"),
        TrayMenuItemKind::ShowApp => tr!("tray.item_show_app"),
        TrayMenuItemKind::OpenSettings => tr!("tray.item_open_settings"),
        TrayMenuItemKind::OpenPopupsSettings => tr!("tray.item_open_popups"),
        TrayMenuItemKind::CustomizeTrayMenu => tr!("tray.item_customize_menu"),
        TrayMenuItemKind::CheckForUpdates => tr!("tray.item_check_updates"),
        TrayMenuItemKind::ReloadConfig => tr!("tray.item_reload_config"),
        TrayMenuItemKind::CustomCommand { label, .. }
        | TrayMenuItemKind::CustomShortcut { label, .. } => SharedString::from(label.clone()),
        TrayMenuItemKind::SectionLabel { text } => SharedString::from(text.clone()),
        TrayMenuItemKind::Separator => tr!("tray.item_separator"),
        TrayMenuItemKind::Quit => tr!("tray.item_quit"),
    }
}
