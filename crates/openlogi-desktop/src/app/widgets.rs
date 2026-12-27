//! Small leaf UI pieces shared between the Home and device-detail screens:
//! panel chrome, status pills, and the header buttons that appear on both
//! screens.

use gpui::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, Window, WindowControlArea, div, prelude::FluentBuilder as _, px, rgb,
};
use gpui_kit::component::{
    Disableable as _, IconName,
    button::{Button, ButtonVariants as _},
    h_flex,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::hid::{DeviceRoute, ReceiverBrand};

use super::AppView;
use crate::state::{AppState, DeviceRecord};
use crate::ui::caption;
use crate::ui::components::control_button;
use crate::ui::theme::{self, HEADER_H, Palette, Typography as _};
use crate::windows::CAPTION_IN_HEADER;

/// The row every screen hangs its title and actions on. Where the window has
/// no native caption this row is the drag region, and it keeps clear of the
/// window controls pinned over its corner. A transparent 1px left border
/// mirrors `navigation-content-pane`'s 1px left border so the leading title
/// aligns flush with page content below at every interface scale.
pub(super) fn top_bar(_pal: Palette) -> gpui::Div {
    h_flex()
        .h(px(HEADER_H))
        .flex_shrink_0()
        .w_full()
        .border_l_1()
        .border_color(gpui::transparent_black())
        .px(theme::SCREEN_PAD.rems())
        .gap_3()
        .items_center()
        .when(CAPTION_IN_HEADER, |this| {
            this.window_control_area(WindowControlArea::Drag)
                .pr(caption::CONTROLS_W + px(12.))
        })
}

/// Keeps a control clickable inside the drag region of a [`top_bar`].
pub(super) fn bar_action() -> gpui::Div {
    div().flex_shrink_0().occlude()
}

/// "<- Devices" affordance on the detail and settings screens; returns to the
/// gallery without changing the active-device selection.
pub(super) fn back_button(cx: &mut Context<AppView>) -> impl IntoElement {
    let view = cx.entity();
    Button::new("detail-back")
        .ghost()
        .compact()
        .icon(IconName::ChevronLeft)
        .label(tr!("device.devices"))
        .on_click(move |_, _, cx| view.update(cx, AppView::go_home))
}

/// Subtle Fluent 2 update-available action rendered in the `Devices` header bar
/// only when an update is available, downloading, or staged and the user has
/// enabled [`openlogi_core::config::AppSettings::show_header_update_button`].
pub(super) fn header_update_button() -> impl IntoElement {
    HeaderUpdateButton
}

#[derive(IntoElement)]
struct HeaderUpdateButton;

impl RenderOnce for HeaderUpdateButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        use crate::platform::updater::{HeaderUpdateNotice, active_update_notice};
        use crate::windows::settings::SettingsPage;

        let enabled = AppState::try_read(cx)
            .is_none_or(|state| state.app_settings().show_header_update_button);
        if !enabled {
            return div().into_any_element();
        }
        let Some(notice) = active_update_notice(cx) else {
            return div().into_any_element();
        };
        let label = match &notice {
            HeaderUpdateNotice::Available(version) => {
                tr!("updates.header_update_available", version => version.clone())
            }
            HeaderUpdateNotice::Updating => tr!("updates.installing"),
            HeaderUpdateNotice::Staged(version) => {
                tr!("updates.header_restart_to_update", version => version.clone())
            }
        };
        control_button("header-update-available")
            .outline()
            .child(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(rgb(theme::STATUS_CONNECTED)),
            )
            .label(label.clone())
            .tooltip(label)
            .debug_selector(|| "header-update-available".into())
            .on_click(|_, _, cx| {
                crate::windows::settings::open_at(SettingsPage::About, cx);
            })
            .into_any_element()
    }
}

/// Whether the agent answers right now. Pairing runs in the agent, and only a
/// live link confirms what the window last heard about a device, so every Add
/// Device entry and connectivity readout asks here.
pub(super) fn agent_live(state: &AppState) -> bool {
    state.agent_status().is_some()
}

/// Primary action that opens the pairing window, in the Home header and as
/// the empty state's call to action; `id` tells the two apart.
pub(super) fn add_device_button(id: &'static str) -> impl IntoElement {
    AddDeviceButton { id }
}

/// [`add_device_button`]: pairing runs in the agent, so without a live
/// connection the button is disabled and its tooltip says why.
#[derive(IntoElement)]
struct AddDeviceButton {
    id: &'static str,
}

impl RenderOnce for AddDeviceButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let live = AppState::try_read(cx).is_some_and(agent_live);
        let id = self.id;
        Button::new(id)
            .primary()
            .icon(IconName::Plus)
            .label(tr!("pairing.add_device"))
            .disabled(!live)
            .tooltip(if live {
                tr!("pairing.add_device")
            } else {
                tr!("pairing.pairing_agent_not_ready")
            })
            .debug_selector(move || id.into())
            .on_click(|_, _, cx| crate::windows::add_device::open(cx))
    }
}

/// Top bar shown when `SettingsView` is active inline inside `AppView`.
pub(super) fn settings_header(cx: &mut Context<AppView>) -> impl IntoElement {
    let pal = theme::palette(cx);
    top_bar(pal)
        .child(bar_action().ml(-px(8.)).child(back_button(cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_heading()
                .child(tr!("app.settings")),
        )
}

/// Top bar shown when top-level `Route::ActionsRing` is active inside `AppView`.
pub(super) fn actions_ring_header(cx: &mut Context<AppView>) -> impl IntoElement {
    let pal = theme::palette(cx);
    top_bar(pal)
        .child(bar_action().ml(-px(8.)).child(back_button(cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_heading()
                .child(tr!("action_ring.actions_ring")),
        )
}

/// Top bar shown when top-level `Route::SmartActions` is active inside `AppView`.
pub(super) fn smart_actions_header(cx: &mut Context<AppView>) -> impl IntoElement {
    let pal = theme::palette(cx);
    top_bar(pal)
        .child(bar_action().ml(-px(8.)).child(back_button(cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_heading()
                .child(tr!("smart_actions.title")),
        )
}

pub(super) fn main_window_title(
    show_device: bool,
    show_settings: bool,
    cx: &Context<AppView>,
) -> SharedString {
    if show_settings {
        return SharedString::from(format!("FluentLogi - {}", tr!("app.settings")));
    }
    if !show_device {
        return SharedString::from("FluentLogi");
    }
    AppState::try_global(cx)
        .map(|state| state.read(cx))
        .and_then(AppState::current_record)
        .map_or_else(
            || SharedString::from("FluentLogi"),
            |record| SharedString::from(format!("FluentLogi - {}", record.display_name)),
        )
}

/// What the window may say about a device's connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Connectivity {
    Connected,
    /// Connected when the agent link dropped. The last state stays on
    /// screen, but nothing confirms it until the agent answers again.
    Reconnecting,
    Offline,
}

impl Connectivity {
    /// A device the agent last reported `online`, while the link is
    /// `agent_live` or not.
    pub(super) fn new(online: bool, agent_live: bool) -> Self {
        match (online, agent_live) {
            (false, _) => Self::Offline,
            (true, false) => Self::Reconnecting,
            (true, true) => Self::Connected,
        }
    }

    pub(super) fn label(self) -> SharedString {
        match self {
            Self::Connected => tr!("device.connected"),
            Self::Reconnecting => tr!("agent.reconnecting_to_the_background_service"),
            Self::Offline => tr!("device.offline"),
        }
    }
}

/// The detail screen's connectivity pill. It reads the agent link itself, so
/// a lost agent turns "Connected" into the reconnecting state wherever the
/// pill shows.
pub(super) fn status_badge(online: bool, pal: Palette) -> impl IntoElement {
    StatusBadge { online, pal }
}

#[derive(IntoElement)]
struct StatusBadge {
    online: bool,
    pal: Palette,
}

impl RenderOnce for StatusBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { online, pal } = self;
        let connectivity =
            Connectivity::new(online, AppState::try_read(cx).is_some_and(agent_live));
        h_flex()
            .gap_1p5()
            .items_center()
            .text_caption()
            .text_color(pal.text_muted)
            .child(connectivity_dot(connectivity, pal))
            .child(connectivity.label())
    }
}

/// Connectivity indicator: connected is solid and offline is hollow, so those
/// never depend on hue alone. Reconnecting takes the connecting amber and is
/// always named in words too, beside the dot or in its card's hover tip.
pub(super) fn connectivity_dot(connectivity: Connectivity, pal: Palette) -> impl IntoElement {
    let dot = div().size_1p5().rounded_full().border_1();
    match connectivity {
        Connectivity::Connected => dot.border_color(pal.text_muted).bg(pal.text_primary),
        Connectivity::Reconnecting => dot
            .border_color(rgb(theme::STATUS_CONNECTING))
            .bg(rgb(theme::STATUS_CONNECTING))
            .debug_selector(|| "device-reconnecting".into()),
        Connectivity::Offline => dot.border_color(pal.text_muted),
    }
}

pub(super) fn sidebar_action(
    id: &'static str,
    icon: IconName,
    label: SharedString,
    handler: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    control_button(id)
        .icon(icon)
        .label(label)
        .on_click(handler)
        .flex_1()
}

pub(super) fn route_label(
    route: Option<&DeviceRoute>,
    receiver_brand: Option<ReceiverBrand>,
) -> String {
    match route {
        Some(DeviceRoute::Bolt { .. }) => tr!("device.bolt_receiver").to_string(),
        Some(DeviceRoute::Unifying { .. }) => match receiver_brand {
            Some(ReceiverBrand::Nano) => tr!("device.nano_receiver").to_string(),
            Some(ReceiverBrand::Lightspeed) => tr!("device.lightspeed_receiver").to_string(),
            Some(ReceiverBrand::Bolt | ReceiverBrand::Unifying) | None => {
                tr!("device.unifying_receiver").to_string()
            }
        },
        Some(DeviceRoute::Direct { .. } | DeviceRoute::RawHid { .. }) => {
            tr!("device.direct_connection").to_string()
        }
        None => tr!("common.unavailable").to_string(),
    }
}

/// The receiver pairing slot a device sits in - "Slot 4" - or `None` for a
/// device with no receiver between it and the host.
///
/// Called a slot, not a channel: a receiver slot is unrelated to the
/// device's own Easy-Switch channel, and the two are easy to confuse.
pub(super) fn receiver_slot_label(record: &DeviceRecord) -> Option<SharedString> {
    matches!(
        record.route,
        Some(DeviceRoute::Bolt { .. } | DeviceRoute::Unifying { .. })
    )
    .then(|| tr!("device.receiver_slot_number", number => record.slot.to_string()))
}

/// How a device is reached, in words: the transport, plus the receiver slot
/// when there is one ("Bolt receiver · Slot 4").
pub(super) fn connection_summary(record: &DeviceRecord) -> String {
    let route = route_label(record.route.as_ref(), record.receiver_brand);
    match receiver_slot_label(record) {
        Some(slot) => format!("{route} · {slot}"),
        None => route,
    }
}

pub(super) fn kind_label(kind: DeviceKind) -> String {
    tr!(kind.translation_key()).to_string()
}
