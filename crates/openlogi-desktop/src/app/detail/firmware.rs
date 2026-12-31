//! Windows 11 Fluent 2 strictly read-only firmware inspector, security
//! advisory diagnostics, on-demand LVFS release info check, and official
//! Logitech updater links.
//!
//! FluentLogi never writes to device flash memory or enters bootloader mode.
//! Rendered on the Device tab ([`firmware_card`]) and embedded inside each
//! connected receiver group on `Settings -> Receivers`
//! ([`receiver_firmware_section`]).

use gpui::{
    AnyElement, App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, div, px,
};
use gpui_kit::component::{Disableable as _, Icon, IconName, h_flex, v_flex};
use openlogi_core::device::DeviceKind;
use openlogi_core::firmware::{
    FirmwareEntityKind, FirmwareEntityRecord, FirmwareInventoryReport, FirmwareSecurityAdvisory,
    LOGI_FIRMWARE_UPDATE_TOOL_URL, LOGI_OPTIONS_PLUS_URL, LOGI_WEB_CONNECT_URL,
    LvfsUpdateCandidate,
};

use crate::state::{AppState, ReceiverSlots};
use crate::ui::components::{PanelCard, control_button};
use crate::ui::section::section_label;
use crate::ui::theme::{Palette, Typography as _};

/// Render the Fluent 2 read-only `Firmware` card for the currently selected
/// HID++ device on `DetailTab::Device`, or `None` for UVC cameras.
pub(super) fn firmware_card(pal: Palette, cx: &App) -> Option<AnyElement> {
    let state = AppState::try_read(cx)?;
    let record = state.current_record()?;
    if record.kind == DeviceKind::Camera {
        return None;
    }
    let report = state.firmware_report_for_record(record);
    let target_key = report.map_or_else(|| record.config_key.clone(), |r| r.device_key.clone());
    let inspect_target = Some(target_key.clone());
    let reachable = record.is_online() || report.is_some();

    let body = firmware_section_body(
        "device-firmware",
        &target_key,
        inspect_target,
        report,
        reachable,
        false,
        pal,
        cx,
    );
    Some(
        PanelCard::new(tr!("firmware.card_title"), Icon::new(IconName::Cpu), body)
            .into_any_element(),
    )
}

/// Render a compact, reusable Fluent 2 read-only firmware section inside one
/// receiver's `SettingGroup` on `Settings -> Receivers`.
pub(crate) fn receiver_firmware_section(
    receiver_index: usize,
    receiver: &ReceiverSlots,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let state = AppState::try_read(cx);
    let report = state.and_then(|s| s.firmware_report_for_receiver(receiver));
    let target_key = report.map_or_else(
        || receiver.receiver_key.clone(),
        |r| r.device_key.clone(),
    );
    let inspect_target = report.map(|r| r.device_key.clone());
    let id_prefix = format!("receiver-{receiver_index}-firmware");

    v_flex()
        .debug_selector({
            let id_prefix = id_prefix.clone();
            move || id_prefix.clone()
        })
        .w_full()
        .min_w_0()
        .gap_2()
        .border_t_1()
        .border_color(pal.border)
        .pt_3()
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::Cpu).size_4().text_color(pal.text_muted))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_body()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_primary)
                                .child(tr!("firmware.card_title")),
                        ),
                )
                .child(status_chip(tr!("firmware.readonly_badge"), pal.text_muted, pal)),
        )
        .child(firmware_section_body(
            &id_prefix,
            &target_key,
            inspect_target,
            report,
            true,
            true,
            pal,
            cx,
        ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared read-only body builder for Device tab and Settings Receivers cards"
)]
fn firmware_section_body(
    id_prefix: &str,
    target_key: &str,
    inspect_target: Option<String>,
    report: Option<&FirmwareInventoryReport>,
    reachable: bool,
    compact_when_empty: bool,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let state = AppState::try_read(cx);
    let busy = state.is_some_and(AppState::firmware_busy);
    let error = state.and_then(AppState::firmware_error).map(str::to_owned);
    let lvfs = state.and_then(|s| s.lvfs_candidates(target_key));

    let mut body = v_flex()
        .debug_selector({
            let selector = format!("{id_prefix}-body");
            move || selector.clone()
        })
        .w_full()
        .min_w_0()
        .gap_3();

    if !compact_when_empty || report.is_some() {
        body = body.child(
            div()
                .w_full()
                .min_w_0()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.card_description")),
        );
    }

    if let Some(report) = report {
        for (idx, advisory) in report.advisories.iter().enumerate() {
            body = body.child(security_advisory_banner(id_prefix, idx, advisory, pal));
        }
        body = body.child(entity_table(id_prefix, report, pal));
    } else if !compact_when_empty {
        body = body.child(
            div()
                .w_full()
                .min_w_0()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.not_inspected_hint")),
        );
    }

    body = body.child(manual_actions_row(
        id_prefix,
        target_key,
        inspect_target,
        reachable,
        busy,
    ));

    if let Some(err_msg) = error {
        body = body.child(firmware_error_banner(id_prefix, err_msg, pal));
    }

    if let Some(candidates) = lvfs {
        body = body.child(lvfs_candidates_section(id_prefix, candidates, pal));
    }

    if report.is_some() || lvfs.is_some() {
        body = body.child(official_updaters_panel(id_prefix, pal));
    }

    body
}

fn security_advisory_banner(
    id_prefix: &str,
    index: usize,
    advisory: &FirmwareSecurityAdvisory,
    pal: Palette,
) -> gpui::Div {
    let (title, description, accent_color) = match advisory {
        FirmwareSecurityAdvisory::BastilleMouseJack {
            current_version,
            safe_min_version,
        } => (
            tr!("firmware.advisory_mousejack_title"),
            tr!(
                "firmware.advisory_mousejack_description",
                current => current_version,
                safe_min => safe_min_version
            ),
            pal.text_danger,
        ),
        FirmwareSecurityAdvisory::BootloaderModeActive { bootloader_prefix } => (
            tr!("firmware.bootloader_mode_title"),
            tr!(
                "firmware.bootloader_mode_description",
                prefix => bootloader_prefix
            ),
            pal.status_warning,
        ),
    };

    let selector = format!("{id_prefix}-advisory-{index}");
    h_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2p5()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(accent_color)
        .bg(pal.panel)
        .child(
            Icon::new(IconName::TriangleAlert)
                .size_4()
                .flex_none()
                .text_color(accent_color),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(description),
                ),
        )
}

fn entity_table(id_prefix: &str, report: &FirmwareInventoryReport, pal: Palette) -> gpui::Div {
    let mut table = v_flex()
        .debug_selector({
            let s = format!("{id_prefix}-entities");
            move || s.clone()
        })
        .w_full()
        .min_w_0()
        .gap_1p5();

    if report.entities.is_empty() {
        return table.child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.no_entities_reported")),
        );
    }

    for entity in &report.entities {
        table = table.child(entity_row(entity, pal));
    }

    table
}

fn entity_row(entity: &FirmwareEntityRecord, pal: Palette) -> gpui::Div {
    let role_label = entity_kind_label(entity.kind);
    let version_text = if entity.prefix.trim().is_empty() {
        entity.version_string()
    } else {
        format!("{} {}", entity.prefix.trim(), entity.version_string())
    };

    let mut row = h_flex()
        .w_full()
        .min_w_0()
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
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_primary)
                        .child(role_label),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(version_text),
                ),
        );

    if entity.active {
        row = row.child(status_chip(tr!("firmware.entity_active"), pal.status_success, pal));
    }

    row
}

fn manual_actions_row(
    id_prefix: &str,
    target_key: &str,
    inspect_target: Option<String>,
    reachable: bool,
    busy: bool,
) -> gpui::Div {
    let refresh_id = SharedString::from(format!("{id_prefix}-refresh"));
    let lvfs_id = SharedString::from(format!("{id_prefix}-check-lvfs"));
    let lvfs_key = target_key.to_owned();

    h_flex()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            control_button(refresh_id)
                .debug_selector({
                    let s = format!("{id_prefix}-refresh");
                    move || s.clone()
                })
                .outline()
                .disabled(busy || !reachable)
                .label(if busy {
                    tr!("firmware.checking")
                } else {
                    tr!("firmware.refresh_info")
                })
                .on_click(move |_, _, cx| {
                    let key = inspect_target.clone();
                    AppState::apply(cx, |state| state.inspect_firmware(key));
                }),
        )
        .child(
            control_button(lvfs_id)
                .debug_selector({
                    let s = format!("{id_prefix}-check-lvfs");
                    move || s.clone()
                })
                .outline()
                .disabled(busy || !reachable)
                .label(tr!("firmware.check_lvfs"))
                .on_click(move |_, _, cx| {
                    let key = lvfs_key.clone();
                    AppState::apply(cx, |state| state.check_lvfs_updates(key));
                }),
        )
}

fn firmware_error_banner(id_prefix: &str, message: String, pal: Palette) -> gpui::Div {
    let dismiss_id = SharedString::from(format!("{id_prefix}-error-dismiss"));
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_2()
        .p_2p5()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.text_danger)
        .bg(pal.panel)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size_4()
                        .flex_none()
                        .text_color(pal.text_danger),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_primary)
                        .child(message),
                ),
        )
        .child(
            control_button(dismiss_id)
                .outline()
                .label(tr!("common.dismiss"))
                .on_click(|_, _, cx| {
                    AppState::apply(cx, AppState::clear_firmware_error);
                }),
        )
}

fn lvfs_candidates_section(
    id_prefix: &str,
    candidates: &[LvfsUpdateCandidate],
    pal: Palette,
) -> gpui::Div {
    let mut section = v_flex()
        .debug_selector({
            let s = format!("{id_prefix}-lvfs");
            move || s.clone()
        })
        .w_full()
        .min_w_0()
        .gap_2()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(section_label(tr!("firmware.lvfs_results_title"), pal));

    if candidates.is_empty() {
        return section.child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.lvfs_no_entries")),
        );
    }

    for (idx, candidate) in candidates.iter().enumerate() {
        let open_id = SharedString::from(format!("{id_prefix}-lvfs-open-{idx}"));
        let url = candidate.download_url.clone();
        let mut card = v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .p_2p5()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.control)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .text_body()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .child(format!("{} {}", candidate.name, candidate.version)),
                    )
                    .child(
                        control_button(open_id)
                            .outline()
                            .label(tr!("firmware.lvfs_open_entry"))
                            .on_click(move |_, _, cx| {
                                cx.open_url(&url);
                            }),
                    ),
            );

        if !candidate.release_notes.trim().is_empty() {
            card = card.child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(candidate.release_notes.clone()),
            );
        }
        section = section.child(card);
    }

    section
}

fn official_updaters_panel(id_prefix: &str, pal: Palette) -> gpui::Div {
    let web_connect_id = SharedString::from(format!("{id_prefix}-open-web-connect"));
    let options_plus_id = SharedString::from(format!("{id_prefix}-open-options-plus"));
    let fw_tool_id = SharedString::from(format!("{id_prefix}-open-fw-tool"));

    v_flex()
        .debug_selector({
            let s = format!("{id_prefix}-official-updaters");
            move || s.clone()
        })
        .w_full()
        .min_w_0()
        .gap_2()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(section_label(tr!("firmware.official_updaters_title"), pal))
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.official_updaters_description")),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap_2()
                .child(
                    control_button(web_connect_id)
                        .outline()
                        .label(tr!("firmware.updater_web_connect"))
                        .on_click(|_, _, cx| {
                            cx.open_url(LOGI_WEB_CONNECT_URL);
                        }),
                )
                .child(
                    control_button(options_plus_id)
                        .outline()
                        .label(tr!("firmware.updater_options_plus"))
                        .on_click(|_, _, cx| {
                            cx.open_url(LOGI_OPTIONS_PLUS_URL);
                        }),
                )
                .child(
                    control_button(fw_tool_id)
                        .outline()
                        .label(tr!("firmware.updater_firmware_tool"))
                        .on_click(|_, _, cx| {
                            cx.open_url(LOGI_FIRMWARE_UPDATE_TOOL_URL);
                        }),
                ),
        )
}

fn status_chip(label: SharedString, tint: Hsla, pal: Palette) -> gpui::Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .text_caption()
        .font_weight(FontWeight::MEDIUM)
        .text_color(tint)
        .child(label)
}

fn entity_kind_label(kind: FirmwareEntityKind) -> SharedString {
    match kind {
        FirmwareEntityKind::MainApplication => tr!("firmware.entity_main_application"),
        FirmwareEntityKind::Bootloader => tr!("firmware.entity_bootloader"),
        FirmwareEntityKind::Hardware => tr!("firmware.entity_hardware"),
        FirmwareEntityKind::Touchpad => tr!("firmware.entity_touchpad"),
        FirmwareEntityKind::OpticalSensor => tr!("firmware.entity_optical_sensor"),
        FirmwareEntityKind::Softdevice => tr!("firmware.entity_softdevice"),
        FirmwareEntityKind::RfCompanionMcu => tr!("firmware.entity_rf_companion"),
        FirmwareEntityKind::FactoryApplication => tr!("firmware.entity_factory_application"),
        FirmwareEntityKind::RgbCustomEffect => tr!("firmware.entity_rgb_custom_effect"),
        FirmwareEntityKind::MotorDrive => tr!("firmware.entity_motor_drive"),
        FirmwareEntityKind::Other(id) => tr!("firmware.entity_other", id => id),
    }
}
