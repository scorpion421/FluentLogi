//! Tray icon mouseover tooltip customizer (`Settings -> Tray menu`):
//! per-device detail toggles (battery, connection type, active DPI, wheel mode,
//! compact format), ordered status line list with reorder/toggle/remove,
//! 1-click status line catalog, custom text builder, UTF-16 character budget
//! badge, and live Windows 11 mouseover preview card.

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use openlogi_core::config::{
    SmoothWheelMode, TrayMenuConfig, TrayTooltipConfig, TrayTooltipEntry, TrayTooltipItemKind,
};
use openlogi_core::device::{BatteryInfo, BatteryLevel, BatteryStatus};
use openlogi_core::diagnostics::ConnectionKind;
use openlogi_core::hid::{SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus};

use super::{AppState, StateEvent, theme};
use crate::state::DeviceRecord;
use crate::ui::components::{Toggle, control_button, control_input, localize_placeholder};
use crate::ui::theme::{
    FocusRingStyle as _, Palette, PressableStyle as _, SelectableStyle as _, Typography as _,
};

/// Interactive Fluent 2 editor for `[app_settings.tray_menu.tooltip]`.
pub(super) struct TrayTooltipEditor {
    selected_index: Option<usize>,
    custom_input: Entity<InputState>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl TrayTooltipEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let custom_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("tray.tooltip_custom_placeholder"))
        });
        cx.subscribe_in(
            &custom_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_custom_line(window, cx);
                }
            },
        )
        .detach();
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::SettingsChanged
                    | StateEvent::InventoryChanged
                    | StateEvent::ForegroundChanged
                    | StateEvent::DpiChanged(_)
                    | StateEvent::SmartShiftChanged(_)
                    | StateEvent::LanguageChanged
            )
        });
        Self {
            selected_index: None,
            custom_input,
            state_obs,
        }
    }

    fn insert_entry(&mut self, entry: TrayTooltipEntry, cx: &mut Context<Self>) {
        let mut menu = current_tray_menu(cx);
        let pos = menu.tooltip.insert_after(self.selected_index, entry);
        self.selected_index = Some(pos);
        AppState::apply(cx, |state| state.commit_tray_menu(menu));
        cx.notify();
    }

    fn move_entry(&mut self, index: usize, up: bool, cx: &mut Context<Self>) {
        let mut menu = current_tray_menu(cx);
        let moved = if up {
            menu.tooltip.move_up(index)
        } else {
            menu.tooltip.move_down(index)
        };
        if let Some(new_index) = moved {
            self.selected_index = Some(new_index);
            AppState::apply(cx, |state| state.commit_tray_menu(menu));
            cx.notify();
        }
    }

    fn remove_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut menu = current_tray_menu(cx);
        if !menu.tooltip.remove_at(index) {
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
        let mut menu = current_tray_menu(cx);
        menu.tooltip = TrayTooltipConfig::default();
        AppState::apply(cx, |state| state.commit_tray_menu(menu));
        cx.notify();
    }

    fn add_custom_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.custom_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.insert_entry(
            TrayTooltipEntry::new(TrayTooltipItemKind::CustomText { text }),
            cx,
        );
        self.custom_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn render_toolbar(
        is_default: bool,
        used_units: usize,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let over_limit = used_units > TrayTooltipConfig::MAX_UTF16_UNITS;
        let budget_label = tr!(
            "tray.tooltip_char_limit",
            used => used_units,
            max => TrayTooltipConfig::MAX_UTF16_UNITS
        );
        h_flex()
            .debug_selector(|| "tray-tooltip-toolbar".into())
            .w_full()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                control_button("tray-tooltip-reset-default")
                    .debug_selector(|| "tray-tooltip-reset-default".into())
                    .accessibility_label(tr!("tray.reset_menu"))
                    .outline()
                    .disabled(is_default)
                    .icon(IconName::RotateCw)
                    .label(tr!("tray.reset_menu"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset_defaults(cx);
                    })),
            )
            .child(
                div()
                    .debug_selector(|| "tray-tooltip-char-budget".into())
                    .px_2()
                    .py_0p5()
                    .rounded(pal.control_radius)
                    .border_1()
                    .border_color(if over_limit {
                        pal.text_danger
                    } else {
                        pal.border
                    })
                    .bg(pal.muted)
                    .text_caption()
                    .text_color(if over_limit {
                        pal.text_danger
                    } else {
                        pal.text_muted
                    })
                    .child(budget_label),
            )
    }

    fn render_detail_toggles(tooltip: &TrayTooltipConfig, pal: Palette, cx: &App) -> gpui::Div {
        struct DetailToggle {
            id: &'static str,
            label: SharedString,
            active: bool,
            setter: fn(&mut TrayTooltipConfig, bool),
        }

        let toggles = [
            DetailToggle {
                id: "tray-tooltip-detail-battery",
                label: tr!("tray.tooltip_detail_battery"),
                active: tooltip.show_battery,
                setter: |cfg, v| cfg.show_battery = v,
            },
            DetailToggle {
                id: "tray-tooltip-detail-connection",
                label: tr!("tray.tooltip_detail_connection"),
                active: tooltip.show_connection,
                setter: |cfg, v| cfg.show_connection = v,
            },
            DetailToggle {
                id: "tray-tooltip-detail-dpi",
                label: tr!("tray.tooltip_detail_dpi"),
                active: tooltip.show_dpi,
                setter: |cfg, v| cfg.show_dpi = v,
            },
            DetailToggle {
                id: "tray-tooltip-detail-wheel",
                label: tr!("tray.tooltip_detail_wheel"),
                active: tooltip.show_wheel_mode,
                setter: |cfg, v| cfg.show_wheel_mode = v,
            },
            DetailToggle {
                id: "tray-tooltip-detail-compact",
                label: tr!("tray.tooltip_compact_format"),
                active: tooltip.compact,
                setter: |cfg, v| cfg.compact = v,
            },
        ];

        let buttons = toggles.into_iter().map(|toggle| {
            let DetailToggle {
                id,
                label,
                active,
                setter,
            } = toggle;
            control_button(id)
                .debug_selector(move || id.into())
                .accessibility_label(label.clone())
                .outline()
                .label(label)
                .selected(active)
                .selected_segment(active, cx)
                .on_click(move |_, _, cx| {
                    let mut menu = current_tray_menu(cx);
                    setter(&mut menu.tooltip, !active);
                    AppState::apply(cx, |state| state.commit_tray_menu(menu));
                })
        });

        v_flex()
            .w_full()
            .gap_1p5()
            .child(
                div()
                    .text_subheading()
                    .text_color(pal.text_primary)
                    .child(tr!("tray.tooltip_device_details_heading")),
            )
            .child(h_flex().w_full().flex_wrap().gap_1p5().children(buttons))
    }

    fn render_structure_list(
        &self,
        items: &[TrayTooltipEntry],
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let total = items.len();
        v_flex()
            .debug_selector(|| "tray-tooltip-structure-list".into())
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
        entry: &TrayTooltipEntry,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> BaseButton {
        let selected = self.selected_index == Some(index);
        let title = tooltip_entry_title(&entry.item);
        let subtitle = tooltip_entry_subtitle(&entry.item);
        let view = cx.entity();

        BaseButton::new(("tray-tooltip-row", index))
            .debug_selector(move || format!("tray-tooltip-row-{index}"))
            .role(Role::ListItem)
            .accessibility_label(title.clone())
            .aria_selected(selected)
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(pal.control_radius)
            .selected_border(selected, pal)
            .bg(pal.control)
            .selected_palette_fill(selected, pal)
            .pressable_fill(selected, pal)
            .cursor_pointer()
            .focus_visible(move |style| style.focus_ring(pal))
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
            .child(tooltip_row_controls(
                index,
                total,
                entry.enabled,
                title,
                view,
            ))
    }

    fn render_catalog_section(pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = TrayTooltipItemKind::CATALOG
            .iter()
            .enumerate()
            .map(|(ix, kind)| {
                let item = kind.clone();
                let label = tooltip_catalog_label(kind);
                control_button(("tray-tooltip-catalog", ix))
                    .debug_selector(move || format!("tray-tooltip-catalog-{ix}"))
                    .accessibility_label(label.clone())
                    .outline()
                    .icon(IconName::Plus)
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.insert_entry(TrayTooltipEntry::new(item.clone()), cx);
                    }))
            });

        v_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .text_subheading()
                    .text_color(pal.text_primary)
                    .child(tr!("tray.tooltip_catalog_heading")),
            )
            .child(h_flex().w_full().flex_wrap().gap_1p5().children(buttons))
    }

    fn render_custom_builder(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        v_flex()
            .debug_selector(|| "tray-tooltip-custom-builder".into())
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
                    .child(tr!("tray.tooltip_custom_heading")),
            )
            .child(control_input(&self.custom_input))
            .child(
                h_flex().w_full().justify_end().child(
                    control_button("tray-tooltip-add-custom")
                        .debug_selector(|| "tray-tooltip-add-custom".into())
                        .accessibility_label(tr!("tray.add_custom_item"))
                        .primary()
                        .icon(IconName::Plus)
                        .label(tr!("tray.add_custom_item"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_custom_line(window, cx);
                        })),
                ),
            )
    }
}

impl Render for TrayTooltipEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(
            &self.custom_input,
            tr!("tray.tooltip_custom_placeholder"),
            window,
            cx,
        );

        let pal = theme::palette(cx);
        let menu = current_tray_menu(cx);
        let raw_preview = build_tooltip_preview_text(&menu.tooltip, AppState::try_read(cx));
        let used_units = raw_preview.encode_utf16().count();
        let shown_preview = truncate_tooltip_preview(&raw_preview);

        v_flex()
            .debug_selector(|| "tray-tooltip-editor".into())
            .w_full()
            .min_w_0()
            .gap_3()
            .child(Self::render_toolbar(
                menu.tooltip.is_default(),
                used_units,
                pal,
                cx,
            ))
            .child(Self::render_detail_toggles(&menu.tooltip, pal, cx))
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("tray.insert_hint")),
            )
            .child(self.render_structure_list(&menu.tooltip.items, pal, cx))
            .child(Self::render_catalog_section(pal, cx))
            .child(self.render_custom_builder(pal, cx))
            .child(render_tooltip_preview_card(&shown_preview, pal))
    }
}

fn current_tray_menu(cx: &App) -> TrayMenuConfig {
    AppState::try_read(cx).map_or_else(TrayMenuConfig::default, |state| {
        state.app_settings().tray_menu.clone()
    })
}

fn tooltip_row_controls(
    index: usize,
    total: usize,
    enabled: bool,
    title: SharedString,
    view: Entity<TrayTooltipEditor>,
) -> gpui::Div {
    let up_view = view.clone();
    let down_view = view.clone();

    h_flex()
        .items_center()
        .gap_1()
        .flex_none()
        .child(
            div()
                .id(("tray-tooltip-toggle-guard", index))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    Toggle::new(("tray-tooltip-toggle", index))
                        .selected(enabled)
                        .accessibility_label(title)
                        .on_change(move |checked, _, cx| {
                            cx.stop_propagation();
                            let mut menu = current_tray_menu(cx);
                            if menu.tooltip.set_enabled(index, *checked) {
                                AppState::apply(cx, |state| state.commit_tray_menu(menu));
                            }
                        }),
                ),
        )
        .child(
            Button::new(("tray-tooltip-up", index))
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
            Button::new(("tray-tooltip-down", index))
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
            Button::new(("tray-tooltip-remove", index))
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

fn render_tooltip_preview_card(shown_preview: &str, pal: Palette) -> gpui::Div {
    let lines = shown_preview.lines().map(|line| {
        div()
            .w_full()
            .min_w_0()
            .text_caption()
            .text_color(pal.text_primary)
            .child(SharedString::from(line.to_owned()))
    });

    v_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .text_subheading()
                .text_color(pal.text_primary)
                .child(tr!("tray.tooltip_preview_heading")),
        )
        .child(
            v_flex()
                .debug_selector(|| "tray-tooltip-live-preview".into())
                .max_w(px(340.))
                .px_3()
                .py_2()
                .gap_0p5()
                .rounded(pal.card_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .children(lines),
        )
}

pub(super) fn build_tooltip_preview_text(
    tooltip: &TrayTooltipConfig,
    state: Option<&AppState>,
) -> String {
    let (smooth_on, momentum_on) = state.map_or((false, false), |st| {
        let settings = st.app_settings();
        (
            settings.effective_smooth_scroll_policy().mode == SmoothWheelMode::Selective,
            settings.momentum_scrolling.enabled,
        )
    });
    let devices = state.map_or(&[][..], AppState::devices);
    let mut lines = Vec::new();

    for entry in tooltip.items.iter().filter(|e| e.enabled) {
        append_preview_tooltip_line(
            &entry.item,
            tooltip,
            state,
            devices,
            smooth_on,
            momentum_on,
            &mut lines,
        );
    }

    if lines.is_empty() {
        "FluentLogi".to_owned()
    } else {
        lines.join("\n")
    }
}

fn append_preview_tooltip_line(
    item: &TrayTooltipItemKind,
    tooltip: &TrayTooltipConfig,
    state: Option<&AppState>,
    devices: &[DeviceRecord],
    smooth_on: bool,
    momentum_on: bool,
    lines: &mut Vec<String>,
) {
    match item {
        TrayTooltipItemKind::AppHeader => lines.push("FluentLogi".to_owned()),
        TrayTooltipItemKind::ConnectedDevices => {
            let mut any = false;
            for dev in devices.iter().filter(|d| d.is_online()) {
                any = true;
                lines.push(format_preview_device_line(dev, tooltip, state));
            }
            if !any {
                lines.push(tr!("tray.tooltip_no_devices").to_string());
            }
        }
        TrayTooltipItemKind::BatterySummary => {
            let parts: Vec<String> = devices
                .iter()
                .filter(|d| d.is_online())
                .filter_map(|dev| {
                    let battery = dev.battery.as_ref()?;
                    Some(format!(
                        "{} {}",
                        dev.display_name,
                        format_preview_battery(battery)
                    ))
                })
                .collect();
            if !parts.is_empty() {
                lines.push(format!("{}: {}", tr!("device.battery"), parts.join(", ")));
            }
        }
        TrayTooltipItemKind::OfflineDevices => {
            for dev in devices.iter().filter(|d| !d.is_online()) {
                if tooltip.show_battery
                    && let Some(battery) = dev.battery.as_ref()
                {
                    lines.push(format!(
                        "{}: {} ({})",
                        dev.display_name,
                        tr!("device.offline"),
                        format_preview_battery(battery)
                    ));
                } else {
                    lines.push(format!("{}: {}", dev.display_name, tr!("device.offline")));
                }
            }
        }
        TrayTooltipItemKind::SmoothScrollStatus => {
            let flag = if smooth_on {
                tr!("tray.state_on")
            } else {
                tr!("tray.state_off")
            };
            lines.push(format!("{}: {flag}", tr!("tray.item_toggle_smooth_scroll")));
        }
        TrayTooltipItemKind::MomentumStatus => {
            let flag = if momentum_on {
                tr!("tray.state_on")
            } else {
                tr!("tray.state_off")
            };
            lines.push(format!("{}: {flag}", tr!("tray.item_toggle_momentum")));
        }
        TrayTooltipItemKind::ActiveAppProfile => {
            let app = state
                .and_then(AppState::tooltip_preview_active_app)
                .unwrap_or_else(|| tr!("common.default").to_string());
            lines.push(format!("{}: {app}", tr!("tray.item_active_profile")));
        }
        TrayTooltipItemKind::MicMuteStatus => {
            lines.push(format!(
                "{}: {}",
                tr!("tray.mic_mute"),
                tr!("presets.mic_active")
            ));
        }
        TrayTooltipItemKind::FlowStatus => {
            let flow = if state.is_some_and(AppState::tooltip_preview_flow_enabled) {
                tr!("tray.state_on")
            } else {
                tr!("tray.state_off")
            };
            lines.push(format!("{}: {flow}", tr!("tray.item_flow_status")));
        }
        TrayTooltipItemKind::CustomText { text } => {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed.to_owned());
            }
        }
    }
}

fn format_preview_device_line(
    dev: &DeviceRecord,
    tooltip: &TrayTooltipConfig,
    state: Option<&AppState>,
) -> String {
    let mut details = Vec::new();
    if tooltip.show_battery
        && let Some(battery) = dev.battery.as_ref()
    {
        details.push(format_preview_battery(battery));
    }
    if tooltip.show_connection {
        let kind = ConnectionKind::of(
            dev.route.as_ref(),
            dev.receiver_brand,
            dev.model_info.as_ref(),
        );
        details.push(format_preview_connection(kind, tooltip.compact));
    }
    if tooltip.show_dpi
        && let Some(dpi) = state.and_then(|st| st.tooltip_preview_dpi(dev))
    {
        details.push(tr!("tray.dpi_value", dpi => dpi).to_string());
    }
    if tooltip.show_wheel_mode
        && let Some(wheel) = state.and_then(|st| st.tooltip_preview_wheel(dev))
    {
        details.push(format_preview_wheel(wheel));
    }
    if details.is_empty() {
        dev.display_name.clone()
    } else {
        format!("{}: {}", dev.display_name, details.join(", "))
    }
}

fn format_preview_battery(battery: &BatteryInfo) -> String {
    let charging = matches!(
        battery.status,
        BatteryStatus::Charging | BatteryStatus::ChargingSlow
    );
    let level = match (battery.percentage, battery.level) {
        (Some(pct), _) => tr!("tray.percent", percent => pct).to_string(),
        (None, BatteryLevel::Full) => tr!("device.full").to_string(),
        (None, BatteryLevel::Good) => tr!("device.battery_good").to_string(),
        (None, BatteryLevel::Low | BatteryLevel::Critical) => tr!("device.low_battery").to_string(),
        (None, BatteryLevel::Unknown) if charging => tr!("device.charging").to_string(),
        (None, BatteryLevel::Unknown) => "-".to_owned(),
    };
    if charging && battery.percentage.is_some() {
        format!("{level} ({})", tr!("device.charging"))
    } else {
        level
    }
}

fn format_preview_connection(kind: ConnectionKind, compact: bool) -> String {
    if compact {
        return match kind {
            ConnectionKind::BoltReceiver => "Bolt".to_owned(),
            ConnectionKind::UnifyingReceiver => "Unifying".to_owned(),
            ConnectionKind::NanoReceiver => "Nano".to_owned(),
            ConnectionKind::LightspeedReceiver => "Lightspeed".to_owned(),
            ConnectionKind::BluetoothDirect => "BT".to_owned(),
            ConnectionKind::Wired => "USB".to_owned(),
            ConnectionKind::Unknown => tr!("device.direct_connection").to_string(),
        };
    }
    match kind {
        ConnectionKind::BoltReceiver => tr!("device.bolt_receiver"),
        ConnectionKind::UnifyingReceiver => tr!("device.unifying_receiver"),
        ConnectionKind::NanoReceiver => tr!("device.nano_receiver"),
        ConnectionKind::LightspeedReceiver => tr!("device.lightspeed_receiver"),
        ConnectionKind::BluetoothDirect => tr!("device.bluetooth"),
        ConnectionKind::Wired => tr!("device.usb"),
        ConnectionKind::Unknown => tr!("device.direct_connection"),
    }
    .to_string()
}

fn format_preview_wheel(status: SmartShiftStatus) -> String {
    match (status.mode, status.auto_disengage) {
        (SmartShiftMode::Free, _) => tr!("pointer.free_spin"),
        (SmartShiftMode::Ratchet, SmartShiftAutoDisengage::Permanent) => tr!("pointer.ratchet"),
        (SmartShiftMode::Ratchet, SmartShiftAutoDisengage::Threshold(_)) => {
            tr!("pointer.smartshift")
        }
    }
    .to_string()
}

pub(super) fn truncate_tooltip_preview(text: &str) -> String {
    let max_units = TrayTooltipConfig::MAX_UTF16_UNITS;
    if text.encode_utf16().count() <= max_units {
        return text.to_owned();
    }
    let ellipsis = "...";
    let budget = max_units.saturating_sub(ellipsis.len());
    let mut prefix = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > budget {
            break;
        }
        prefix.push(ch);
        used += len;
    }
    format!(
        "{}{ellipsis}",
        prefix.trim_end_matches([' ', '\t', '\n', '\r', ','])
    )
}

fn tooltip_entry_title(kind: &TrayTooltipItemKind) -> SharedString {
    match kind {
        TrayTooltipItemKind::CustomText { text } => SharedString::from(text.clone()),
        other => tooltip_catalog_label(other),
    }
}

fn tooltip_entry_subtitle(kind: &TrayTooltipItemKind) -> Option<SharedString> {
    match kind {
        TrayTooltipItemKind::CustomText { .. } => Some(tr!("tray.tooltip_item_custom_text")),
        _ => None,
    }
}

pub(super) fn tooltip_catalog_label(kind: &TrayTooltipItemKind) -> SharedString {
    match kind {
        TrayTooltipItemKind::AppHeader => tr!("tray.tooltip_item_header"),
        TrayTooltipItemKind::ConnectedDevices => tr!("tray.tooltip_item_connected_devices"),
        TrayTooltipItemKind::BatterySummary => tr!("tray.tooltip_item_battery_summary"),
        TrayTooltipItemKind::OfflineDevices => tr!("tray.tooltip_item_offline_devices"),
        TrayTooltipItemKind::SmoothScrollStatus => tr!("tray.tooltip_item_smooth_scroll"),
        TrayTooltipItemKind::MomentumStatus => tr!("tray.tooltip_item_momentum"),
        TrayTooltipItemKind::ActiveAppProfile => tr!("tray.tooltip_item_active_profile"),
        TrayTooltipItemKind::MicMuteStatus => tr!("tray.tooltip_item_mic_mute"),
        TrayTooltipItemKind::FlowStatus => tr!("tray.tooltip_item_flow"),
        TrayTooltipItemKind::CustomText { text } => SharedString::from(text.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_preview_renders_default_lines_and_truncates_at_127_utf16_units() {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");

        let mut cfg = TrayTooltipConfig::default();
        let preview = build_tooltip_preview_text(&cfg, None);
        assert_eq!(
            preview,
            "FluentLogi\nNo devices connected\nSmooth scrolling: Off"
        );

        cfg.items
            .push(TrayTooltipEntry::new(TrayTooltipItemKind::CustomText {
                text: "X".repeat(140),
            }));
        let long_preview = build_tooltip_preview_text(&cfg, None);
        assert!(long_preview.encode_utf16().count() > TrayTooltipConfig::MAX_UTF16_UNITS);
        let truncated = truncate_tooltip_preview(&long_preview);
        assert!(truncated.encode_utf16().count() <= TrayTooltipConfig::MAX_UTF16_UNITS);
        assert!(truncated.ends_with("..."));
    }
}
