//! Persistent Fluent 2 `NavigationView` left rail for [`super::AppView`].

use gpui::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, WindowControlArea, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon, IconName, h_flex, menu::ContextMenuExt as _, scroll::ScrollableElement as _,
    tooltip::Tooltip, v_flex,
};
use openlogi_core::device::DeviceKind;

use super::home::{device_menu, ordered_device_indices};
use super::widgets::{Connectivity, agent_live, connectivity_dot};
use super::{AppView, Route};
use crate::state::{AppState, DeviceRecord};
use crate::ui::theme::{
    self, CONTROL_H, FocusRingStyle as _, HEADER_H, NAV_RAIL_W, Palette, PressableStyle as _,
    SelectableStyle as _, Typography as _,
};
use crate::windows::CAPTION_IN_HEADER;
use crate::windows::settings::SettingsPage;

/// Render the persistent Fluent 2 `NavigationView` left rail (`220px` wide).
#[expect(
    clippy::too_many_lines,
    reason = "single top-level NavigationView rail assembling fixed sections and scrollable device rows"
)]
pub(super) fn navigation_rail(
    route: &Route,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    let pal = theme::palette(cx);
    let devices_active = matches!(route, Route::Home);
    let actions_ring_active = matches!(route, Route::ActionsRing);
    let smart_actions_active = matches!(route, Route::SmartActions);
    let receivers_active = matches!(
        route,
        Route::Settings {
            page: SettingsPage::Receivers
        }
    );
    let settings_active = matches!(
        route,
        Route::Settings { page } if *page != SettingsPage::Receivers
    );

    let device_rows: Vec<_> = collect_device_entries(route, cx)
        .into_iter()
        .map(|entry| device_nav_item(entry, pal, cx))
        .collect();
    let flow_dot = AppState::try_read(cx)
        .map(AppState::flow_readiness)
        .and_then(|readiness| crate::windows::flow::health_color(readiness.health));

    v_flex()
        .debug_selector(|| "navigation-rail".into())
        .w(px(NAV_RAIL_W))
        .h_full()
        .flex_shrink_0()
        .child(rail_brand_header(pal))
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .min_h_0()
                .px_2()
                .pb_2()
                .gap_1()
                .child(nav_item(
                    "nav-devices",
                    Icon::new(IconName::LayoutDashboard),
                    tr!("device.devices"),
                    devices_active,
                    None,
                    pal,
                    cx.listener(|this, _, _, cx| this.go_home(cx)),
                ))
                .when(!device_rows.is_empty(), |rail| {
                    rail.child(
                        v_flex()
                            .w_full()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .pl_2()
                            .gap_1()
                            .children(device_rows),
                    )
                })
                .child(
                    div()
                        .my_1()
                        .mx_2()
                        .h(px(1.))
                        .flex_shrink_0()
                        .bg(pal.border),
                )
                .child(nav_item(
                    "nav-actions-ring",
                    Icon::empty().path(openlogi_ui::action_icons::ACTIONS_RING_ICON),
                    tr!("action_ring.actions_ring"),
                    actions_ring_active,
                    None,
                    pal,
                    cx.listener(|this, _, _, cx| this.open_actions_ring(cx)),
                ))
                .child(nav_item(
                    "nav-smart-actions",
                    Icon::empty().path(openlogi_ui::action_icons::SMART_ACTIONS_ICON),
                    tr!("smart_actions.title"),
                    smart_actions_active,
                    None,
                    pal,
                    cx.listener(|this, _, _, cx| this.open_smart_actions(cx)),
                ))
                .child(nav_item(
                    "nav-flow",
                    Icon::empty().path("action-icons/arrow-left-right.svg"),
                    tr!("flow.title"),
                    false,
                    flow_dot.map(|color| div().size(px(8.)).rounded_full().bg(color)),
                    pal,
                    |_, _, cx| crate::windows::flow::open(cx),
                ))
                .child(nav_item(
                    "nav-receivers",
                    Icon::empty().path("action-icons/usb.svg"),
                    tr!("receivers.receivers"),
                    receivers_active,
                    None,
                    pal,
                    cx.listener(|this, _, _, cx| {
                        this.open_settings(SettingsPage::Receivers, cx);
                    }),
                ))
                .child(rail_settings_footer(settings_active, pal, cx)),
        )
}

fn rail_settings_footer(
    settings_active: bool,
    pal: Palette,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    let show_dot = AppState::try_read(cx)
        .is_none_or(|state| state.app_settings().show_header_update_button)
        && crate::platform::updater::active_update_notice(cx).is_some();
    let update_dot = show_dot.then(|| {
        div()
            .debug_selector(|| "nav-settings-update-dot".into())
            .size(px(7.))
            .rounded_full()
            .bg(pal.status_success)
    });
    v_flex()
        .mt_auto()
        .w_full()
        .flex_shrink_0()
        .pt_1()
        .gap_1()
        .child(
            div()
                .mx_2()
                .mb_1()
                .h(px(1.))
                .flex_shrink_0()
                .bg(pal.border),
        )
        .child(nav_item(
            "nav-settings",
            Icon::new(IconName::Settings),
            tr!("app.settings"),
            settings_active,
            update_dot,
            pal,
            cx.listener(|this, _, _, cx| {
                this.open_settings(SettingsPage::General, cx);
            }),
        ))
}

fn rail_brand_header(pal: Palette) -> impl IntoElement {
    h_flex()
        .h(px(HEADER_H))
        .w_full()
        .flex_shrink_0()
        .px_4()
        .gap_2p5()
        .items_center()
        .when(CAPTION_IN_HEADER, |header| {
            header.window_control_area(WindowControlArea::Drag)
        })
        .child(
            div()
                .text_subheading()
                .text_color(pal.text_primary)
                .child("FluentLogi"),
        )
}

fn collect_device_entries(route: &Route, cx: &Context<AppView>) -> Vec<DeviceNavEntry> {
    AppState::try_read(cx).map_or_else(Vec::new, |state| {
        let live = agent_live(state);
        ordered_device_indices(state.devices())
            .into_iter()
            .enumerate()
            .map(|(position, idx)| {
                let record = &state.devices()[idx];
                let record_key = record.record_key();
                let active = matches!(
                    route,
                    Route::Device { record_key: current } if *current == record_key
                );
                let connectivity = Connectivity::new(record.is_online(), live);
                DeviceNavEntry {
                    position,
                    record: record.clone(),
                    record_key,
                    connectivity,
                    active,
                }
            })
            .collect()
    })
}

fn nav_item(
    selector: &'static str,
    icon: Icon,
    label: SharedString,
    active: bool,
    trailing: Option<gpui::Div>,
    pal: Palette,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let tip = label.clone();
    BaseButton::new(selector)
        .debug_selector(move || selector.into())
        .accessibility_label(label.clone())
        .aria_selected(active)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .w_full()
        .h(px(CONTROL_H))
        .flex_shrink_0()
        .px_2()
        .gap_2p5()
        .flex()
        .items_center()
        .rounded(pal.control_radius)
        .cursor_pointer()
        .text_body()
        .text_color(if active {
            pal.text_primary
        } else {
            pal.text_muted
        })
        .selected_palette_fill(active, pal)
        .pressable_fill(active, pal)
        .focus_visible(move |style| style.focus_ring(pal))
        .child(accent_pill(selector, active, pal))
        .child(icon.size_4().flex_none())
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when_some(trailing, |row, trailing| {
            row.child(
                div()
                    .w_2()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(trailing),
            )
        })
        .on_click(on_click)
}

struct DeviceNavEntry {
    position: usize,
    record: DeviceRecord,
    record_key: String,
    connectivity: Connectivity,
    active: bool,
}

fn device_nav_item(
    entry: DeviceNavEntry,
    pal: Palette,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    let DeviceNavEntry {
        position,
        record,
        record_key,
        connectivity,
        active,
    } = entry;
    let click_key = record_key.clone();
    let label = SharedString::from(record.display_name.clone());
    let tip = label.clone();
    let kind = record.kind;
    let selector = format!("nav-device-{position}");
    let pill_selector = format!("nav-device-{position}-pill");

    BaseButton::new((ElementId::from("nav-device"), record_key))
        .debug_selector(move || selector.clone())
        .accessibility_label(label.clone())
        .aria_selected(active)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .w_full()
        .h(px(CONTROL_H))
        .flex_shrink_0()
        .px_2()
        .gap_2()
        .flex()
        .items_center()
        .rounded(pal.control_radius)
        .cursor_pointer()
        .text_body()
        .text_color(if active {
            pal.text_primary
        } else {
            pal.text_muted
        })
        .selected_palette_fill(active, pal)
        .pressable_fill(active, pal)
        .focus_visible(move |style| style.focus_ring(pal))
        .child(
            div()
                .debug_selector(move || pill_selector.clone())
                .w(px(3.))
                .h(px(16.))
                .flex_none()
                .rounded(px(1.5))
                .bg(if active {
                    pal.accent
                } else {
                    gpui::transparent_black()
                }),
        )
        .child(device_kind_icon(kind).size_4().flex_none())
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .w_2()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(connectivity_dot(connectivity, pal)),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_device(click_key.clone(), cx);
        }))
        .context_menu(device_menu(&record))
}

fn accent_pill(selector: &'static str, active: bool, pal: Palette) -> gpui::Div {
    div()
        .debug_selector(move || format!("{selector}-pill"))
        .w(px(3.))
        .h(px(16.))
        .flex_none()
        .rounded(px(1.5))
        .bg(if active {
            pal.accent
        } else {
            gpui::transparent_black()
        })
}

fn device_kind_icon(kind: DeviceKind) -> Icon {
    match kind {
        DeviceKind::Mouse | DeviceKind::Trackball => Icon::empty().path("action-icons/mouse.svg"),
        DeviceKind::Touchpad => Icon::empty().path(openlogi_ui::action_icons::TOUCHPAD_ICON),
        DeviceKind::Keyboard | DeviceKind::Numpad => {
            Icon::empty().path("action-icons/keyboard.svg")
        }
        DeviceKind::Headset => Icon::empty().path(crate::features::audio::AUDIO_ICON),
        DeviceKind::Camera => Icon::empty().path("action-icons/camera.svg"),
        DeviceKind::Light => Icon::empty().path("action-icons/palette.svg"),
        DeviceKind::Presenter
        | DeviceKind::Remote
        | DeviceKind::Tablet
        | DeviceKind::Gamepad
        | DeviceKind::Joystick
        | DeviceKind::Unknown => Icon::new(IconName::Cpu),
    }
}
