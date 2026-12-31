//! Windows 11 Fluent 2 firmware inspection, on-demand LVFS update lookup,
//! offline `.cab`/`.dfu` two-step verification assistant, bootloader recovery,
//! and live DFU session progress card.
//!
//! Rendered on the Device tab ([`firmware_card`]) and embedded inside each
//! connected receiver group on `Settings -> Receivers`
//! ([`receiver_firmware_section`]).

use gpui::{
    AnyElement, App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, button::ButtonVariants as _,
    h_flex, v_flex,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::firmware::{
    BootloaderRecoveryAction, DfuPreflightCheck, DfuProgressPhase, DfuProtocolClass,
    DfuSessionStatus, FirmwareBundleFormat, FirmwareEntityKind, FirmwareEntityRecord,
    FirmwareInventoryReport, FirmwareSecurityAdvisory, LvfsUpdateCandidate,
};
use openlogi_ipc::FirmwareVerificationResult;

use crate::platform::file_dialog::{has_allowed_extension, pick_open_file_filtered};
use crate::state::{AppState, ReceiverSlots};
use crate::ui::components::{PanelCard, Toggle, control_button, toggle_row};
use crate::ui::section::section_label;
use crate::ui::theme::{Palette, Typography as _};

/// Render the Fluent 2 `Firmware and updates` card for the currently selected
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

/// Render a compact, reusable Fluent 2 firmware section inside one receiver's
/// `SettingGroup` on `Settings -> Receivers`.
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
    // When no report has been fetched yet, inspect all connected targets (`None`)
    // so the agent's canonical receiver key is discovered automatically.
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
    reason = "shared body builder for Device tab and Settings Receivers cards"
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
    let pending = state
        .and_then(AppState::pending_firmware_verification)
        .filter(|(key, _)| *key == target_key)
        .map(|(_, verification)| verification);
    let disconnect_confirmed = state.is_some_and(AppState::receiver_disconnect_confirmed);
    let active_session = state
        .and_then(AppState::active_dfu_session)
        .filter(|session| session.device_key == target_key);
    let any_active_dfu = state.is_some_and(AppState::has_active_dfu_session);

    let can_install_offline = !busy
        && !any_active_dfu
        && report.is_some_and(|r| r.protocol_class.is_flash_permitted() || r.in_bootloader_recovery);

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
        if report.in_bootloader_recovery {
            body = body.child(bootloader_recovery_banner(
                id_prefix,
                &report.device_key,
                busy || any_active_dfu,
                pal,
            ));
        }

        for (idx, advisory) in report.advisories.iter().enumerate() {
            if let Some(banner) = security_advisory_banner(id_prefix, idx, advisory, pal) {
                body = body.child(banner);
            }
        }

        body = body.child(entity_table(id_prefix, report, pal, cx));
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
        can_install_offline,
    ));

    if let Some(err_msg) = error {
        body = body.child(firmware_error_banner(id_prefix, err_msg, pal));
    }

    if let Some(candidates) = lvfs {
        body = body.child(lvfs_candidates_section(id_prefix, candidates, pal, cx));
    }

    if let Some(verification) = pending {
        body = body.child(verification_assistant(
            id_prefix,
            target_key,
            verification,
            disconnect_confirmed,
            busy || any_active_dfu,
            pal,
            cx,
        ));
    }

    if let Some(session) = active_session {
        body = body.child(live_session_panel(id_prefix, session, busy, pal, cx));
    }

    body
}

fn bootloader_recovery_banner(
    id_prefix: &str,
    device_key: &str,
    disabled: bool,
    pal: Palette,
) -> gpui::Div {
    let exit_key = device_key.to_owned();
    let reflash_key = device_key.to_owned();
    let exit_id = SharedString::from(format!("{id_prefix}-exit-bootloader"));
    let reflash_id = SharedString::from(format!("{id_prefix}-reflash-firmware"));
    let selector = format!("{id_prefix}-bootloader-banner");

    v_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .gap_2p5()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.status_warning)
        .bg(pal.panel)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_start()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size_4()
                        .flex_none()
                        .text_color(pal.status_warning),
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
                                .child(tr!("firmware.bootloader_recovery_title")),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("firmware.bootloader_recovery_description")),
                        ),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap_2()
                .child(
                    control_button(exit_id)
                        .debug_selector({
                            let s = format!("{id_prefix}-exit-bootloader");
                            move || s.clone()
                        })
                        .outline()
                        .cursor_pointer()
                        .disabled(disabled)
                        .icon(IconName::Undo)
                        .label(tr!("firmware.exit_bootloader"))
                        .on_click(move |_, _, cx| {
                            let key = exit_key.clone();
                            AppState::apply(cx, |state| {
                                state.recover_bootloader_device(
                                    key,
                                    BootloaderRecoveryAction::ExitBootloader,
                                )
                            });
                        }),
                )
                .child(
                    control_button(reflash_id)
                        .debug_selector({
                            let s = format!("{id_prefix}-reflash-firmware");
                            move || s.clone()
                        })
                        .primary()
                        .cursor_pointer()
                        .disabled(disabled)
                        .icon(IconName::FolderOpen)
                        .label(tr!("firmware.reflash_firmware"))
                        .on_click(move |_, _, cx| {
                            pick_and_verify_firmware_package(reflash_key.clone(), cx);
                        }),
                ),
        )
}

fn security_advisory_banner(
    id_prefix: &str,
    index: usize,
    advisory: &FirmwareSecurityAdvisory,
    pal: Palette,
) -> Option<gpui::Div> {
    let (selector, border_color, icon_name, title, description) = match advisory {
        FirmwareSecurityAdvisory::BastilleMouseJack {
            current_version,
            safe_min_version,
        } => (
            format!("{id_prefix}-advisory-mousejack-{index}"),
            pal.status_warning,
            IconName::TriangleAlert,
            tr!("firmware.advisory_mousejack_title"),
            tr!(
                "firmware.advisory_mousejack_description",
                current => current_version.clone(),
                safe_min => safe_min_version.clone()
            ),
        ),
        FirmwareSecurityAdvisory::HardBlockedClass3 { prefix } => (
            format!("{id_prefix}-advisory-class3-{index}"),
            pal.status_warning,
            IconName::Info,
            tr!("firmware.advisory_class3_title"),
            tr!("firmware.advisory_class3_description", prefix => prefix.clone()),
        ),
        FirmwareSecurityAdvisory::BootloaderRecoveryActive { .. } => return None,
    };

    Some(
        h_flex()
            .debug_selector(move || selector.clone())
            .w_full()
            .min_w_0()
            .items_start()
            .gap_2()
            .p_3()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(border_color)
            .bg(pal.control)
            .child(
                Icon::new(icon_name)
                    .size_4()
                    .flex_none()
                    .text_color(border_color),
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
            ),
    )
}

fn entity_table(
    id_prefix: &str,
    report: &FirmwareInventoryReport,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let (class_label, class_color) = protocol_class_badge(report.protocol_class, pal);
    let mono_font = cx.theme().mono_font_family.clone();
    let selector = format!("{id_prefix}-entity-table");

    v_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(report.device_name.clone()),
                )
                .child(status_pill(class_label, class_color, pal)),
        )
        .children(
            report
                .entities
                .iter()
                .map(|entity| entity_row(entity, &mono_font, pal)),
        )
}

fn entity_row(
    entity: &FirmwareEntityRecord,
    mono_font: &SharedString,
    pal: Palette,
) -> impl IntoElement {
    let version = if entity.prefix.trim().is_empty() {
        entity.version_string()
    } else {
        format!("{} {}", entity.prefix.trim(), entity.version_string())
    };
    h_flex()
        .w_full()
        .min_w_0()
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
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_body()
                        .text_color(pal.text_primary)
                        .child(entity_kind_label(entity.kind)),
                )
                .when(entity.active, |row| {
                    row.child(status_pill(
                        tr!("firmware.entity_active"),
                        pal.status_success,
                        pal,
                    ))
                }),
        )
        .child(
            div()
                .flex_none()
                .font_family(mono_font.clone())
                .text_caption()
                .text_color(pal.text_muted)
                .child(version),
        )
}

fn manual_actions_row(
    id_prefix: &str,
    target_key: &str,
    inspect_target: Option<String>,
    reachable: bool,
    busy: bool,
    can_install_offline: bool,
) -> gpui::Div {
    let lvfs_key = target_key.to_owned();
    let offline_key = target_key.to_owned();
    let refresh_id = SharedString::from(format!("{id_prefix}-refresh"));
    let lvfs_id = SharedString::from(format!("{id_prefix}-check-lvfs"));
    let offline_id = SharedString::from(format!("{id_prefix}-install-offline"));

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
                .cursor_pointer()
                .disabled(!reachable || busy)
                .icon(IconName::RotateCw)
                .label(if busy {
                    tr!("firmware.checking")
                } else {
                    tr!("firmware.refresh_info")
                })
                .on_click(move |_, _, cx| {
                    let target = inspect_target.clone();
                    AppState::apply(cx, |state| state.inspect_firmware(target));
                }),
        )
        .child(
            control_button(lvfs_id)
                .debug_selector({
                    let s = format!("{id_prefix}-check-lvfs");
                    move || s.clone()
                })
                .outline()
                .cursor_pointer()
                .disabled(!reachable || busy)
                .icon(IconName::Globe)
                .label(tr!("firmware.check_lvfs"))
                .on_click(move |_, _, cx| {
                    let key = lvfs_key.clone();
                    AppState::apply(cx, |state| state.check_lvfs_updates(key));
                }),
        )
        .child(
            control_button(offline_id)
                .debug_selector({
                    let s = format!("{id_prefix}-install-offline");
                    move || s.clone()
                })
                .outline()
                .cursor_pointer()
                .disabled(!can_install_offline)
                .icon(IconName::FolderOpen)
                .label(tr!("firmware.install_offline"))
                .on_click(move |_, _, cx| {
                    pick_and_verify_firmware_package(offline_key.clone(), cx);
                }),
        )
}

fn firmware_error_banner(id_prefix: &str, message: String, pal: Palette) -> gpui::Div {
    let dismiss_id = SharedString::from(format!("{id_prefix}-error-dismiss"));
    let selector = format!("{id_prefix}-error-banner");

    h_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .p_3()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.text_danger)
        .bg(pal.control)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_start()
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
                .cursor_pointer()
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
    cx: &App,
) -> gpui::Div {
    let mono_font = cx.theme().mono_font_family.clone();
    let selector = format!("{id_prefix}-lvfs-results");

    v_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .gap_2()
        .border_t_1()
        .border_color(pal.border)
        .pt_3()
        .child(section_label(tr!("firmware.lvfs_results_title"), pal))
        .child(if candidates.is_empty() {
            div()
                .w_full()
                .min_w_0()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.lvfs_up_to_date"))
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .children(candidates.iter().enumerate().map(|(idx, candidate)| {
                    lvfs_candidate_card(id_prefix, idx, candidate, &mono_font, pal)
                }))
                .into_any_element()
        })
}

fn lvfs_candidate_card(
    id_prefix: &str,
    index: usize,
    candidate: &LvfsUpdateCandidate,
    mono_font: &SharedString,
    pal: Palette,
) -> gpui::Div {
    let download_url = candidate.download_url.clone();
    let download_id = SharedString::from(format!("{id_prefix}-lvfs-download-{index}"));
    let sha_display = elide_middle(&candidate.sha256_hex, 16, 12);

    v_flex()
        .w_full()
        .min_w_0()
        .gap_1p5()
        .p_3()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(candidate.name.clone()),
                )
                .child(status_pill(candidate.version.clone(), pal.text_accent, pal)),
        )
        .when(!candidate.summary.trim().is_empty(), |card| {
            card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(candidate.summary.clone()),
            )
        })
        .when(!candidate.release_notes.trim().is_empty(), |card| {
            card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_caption()
                    .text_color(pal.text_primary)
                    .child(candidate.release_notes.clone()),
            )
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .font_family(mono_font.clone())
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("firmware.lvfs_sha256_label", hash => sha_display)),
        )
        .child(
            h_flex().w_full().justify_end().pt_1().child(
                control_button(download_id)
                    .outline()
                    .cursor_pointer()
                    .icon(IconName::Globe)
                    .label(tr!("firmware.lvfs_download_cab"))
                    .on_click(move |_, _, cx| {
                        cx.open_url(&download_url);
                    }),
            ),
        )
}

#[expect(
    clippy::too_many_lines,
    reason = "assembles verified bundle summary, 10-gate preflight checklist, disconnect consent toggle, and Start/Cancel buttons"
)]
fn verification_assistant(
    id_prefix: &str,
    device_key: &str,
    verification: &FirmwareVerificationResult,
    disconnect_confirmed: bool,
    busy: bool,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let mono_font = cx.theme().mono_font_family.clone();
    let bundle = &verification.bundle;
    let preflight = &verification.preflight;

    let format_label = match bundle.format {
        FirmwareBundleFormat::LvfsCab => tr!("firmware.verification_format_cab"),
        FirmwareBundleFormat::SignedDfu => tr!("firmware.verification_format_dfu"),
    };
    let (jcat_label, jcat_color) = if bundle.jcat_verified {
        (tr!("firmware.verification_jcat_verified"), pal.status_success)
    } else {
        (
            tr!("firmware.verification_jcat_unverified"),
            pal.status_warning,
        )
    };
    let start_key = device_key.to_owned();
    let start_path = bundle.source_path.clone();
    let start_id = SharedString::from(format!("{id_prefix}-start-update"));
    let cancel_id = SharedString::from(format!("{id_prefix}-cancel-verify"));
    let selector = format!("{id_prefix}-verification-assistant");

    v_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .gap_2p5()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(tr!("firmware.verification_title")),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(status_pill(jcat_label, jcat_color, pal))
                        .when(bundle.pkcs7_signature_present, |row| {
                            row.child(status_pill(
                                tr!("firmware.verification_pkcs7_present"),
                                pal.text_accent,
                                pal,
                            ))
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_body()
                .text_color(pal.text_primary)
                .child(tr!(
                    "firmware.verification_bundle_meta",
                    format => format_label,
                    prefix => bundle.magic_prefix.clone(),
                    version => bundle.version_string()
                )),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .font_family(mono_font)
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!(
                    "firmware.lvfs_sha256_label",
                    hash => elide_middle(&bundle.sha256_hex, 16, 12)
                )),
        )
        .when_some(
            bundle
                .release_notes
                .as_deref()
                .filter(|notes| !notes.trim().is_empty()),
            |col, notes| {
                col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(notes.to_owned()),
                )
            },
        )
        .children(bundle.warnings.iter().map(|warning| {
            h_flex()
                .w_full()
                .min_w_0()
                .items_start()
                .gap_1p5()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size_3p5()
                        .flex_none()
                        .text_color(pal.status_warning),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.status_warning)
                        .child(warning.clone()),
                )
        }))
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1p5()
                .border_t_1()
                .border_color(pal.border)
                .pt_2()
                .child(section_label(tr!("firmware.preflight_checklist_title"), pal))
                .children(
                    preflight
                        .checks
                        .iter()
                        .map(|check| preflight_check_row(check, pal)),
                ),
        )
        .when(preflight.requires_receiver_disconnect_confirm, |col| {
            let toggle_id = SharedString::from(format!("{id_prefix}-disconnect-confirm"));
            col.child(
                div()
                    .w_full()
                    .min_w_0()
                    .border_t_1()
                    .border_color(pal.border)
                    .pt_2()
                    .child(toggle_row(
                        "firmware-receiver-disconnect-confirm",
                        pal,
                        tr!("firmware.confirm_receiver_disconnect_title"),
                        tr!("firmware.confirm_receiver_disconnect_description"),
                        Toggle::new(toggle_id)
                            .selected(disconnect_confirmed)
                            .disabled(busy)
                            .on_change(|confirmed, _, cx| {
                                let confirmed = *confirmed;
                                AppState::apply(cx, |state| {
                                    state.set_receiver_disconnect_confirmed(confirmed)
                                });
                            }),
                    )),
            )
        })
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .justify_end()
                .gap_2()
                .pt_1()
                .child(
                    control_button(cancel_id)
                        .debug_selector({
                            let s = format!("{id_prefix}-cancel-verify");
                            move || s.clone()
                        })
                        .outline()
                        .cursor_pointer()
                        .disabled(busy)
                        .label(tr!("common.cancel"))
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::clear_pending_firmware_verification);
                        }),
                )
                .child(
                    control_button(start_id)
                        .debug_selector({
                            let s = format!("{id_prefix}-start-update");
                            move || s.clone()
                        })
                        .primary()
                        .cursor_pointer()
                        .disabled(!preflight.ready || busy)
                        .label(tr!("firmware.start_update"))
                        .on_click(move |_, _, cx| {
                            let key = start_key.clone();
                            let path = start_path.clone();
                            AppState::apply(cx, |state| state.start_firmware_update(key, path));
                        }),
                ),
        )
}

fn preflight_check_row(check: &DfuPreflightCheck, pal: Palette) -> impl IntoElement {
    let (icon_name, color) = if check.passed {
        (IconName::Check, pal.status_success)
    } else {
        (IconName::TriangleAlert, pal.text_danger)
    };
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .child(Icon::new(icon_name).size_3p5().flex_none().text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_caption()
                .text_color(if check.passed {
                    pal.text_primary
                } else {
                    pal.text_danger
                })
                .child(check.detail.clone()),
        )
}

fn live_session_panel(
    id_prefix: &str,
    session: &DfuSessionStatus,
    busy: bool,
    pal: Palette,
    cx: &App,
) -> gpui::Div {
    let mono_font = cx.theme().mono_font_family.clone();
    let phase_label = session_phase_label(&session.phase);
    let ratio = session_progress_ratio(&session.phase);
    let bar_color = match &session.phase {
        DfuProgressPhase::Completed { .. } => pal.status_success,
        DfuProgressPhase::RecoverableBootloader { .. } => pal.status_warning,
        DfuProgressPhase::Failed { .. } => pal.text_danger,
        _ => pal.accent,
    };
    let awaiting_bank_switch = matches!(
        session.phase,
        DfuProgressPhase::AwaitingBankSwitchConfirm { .. }
    );
    let selector = format!("{id_prefix}-session-panel");

    v_flex()
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .gap_2()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(tr!("firmware.session_title")),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(phase_label),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded(px(2.))
                .bg(pal.muted)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(ratio))
                        .rounded(px(2.))
                        .bg(bar_color),
                ),
        )
        .when(!session.journal_path.trim().is_empty(), |panel| {
            panel.child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font)
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!(
                        "firmware.journal_label",
                        path => session.journal_path.clone()
                    )),
            )
        })
        .when(awaiting_bank_switch || session.can_cancel, |panel| {
            panel.child(live_session_actions_row(
                id_prefix,
                &session.session_id,
                session.can_cancel,
                awaiting_bank_switch,
                busy,
            ))
        })
}

fn live_session_actions_row(
    id_prefix: &str,
    session_id: &str,
    can_cancel: bool,
    awaiting_bank_switch: bool,
    busy: bool,
) -> gpui::Div {
    let activate_session_id = session_id.to_owned();
    let cancel_session_id = session_id.to_owned();
    let activate_btn_id = SharedString::from(format!("{id_prefix}-activate-bank"));
    let cancel_btn_id = SharedString::from(format!("{id_prefix}-cancel-session"));

    h_flex()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .justify_end()
        .gap_2()
        .pt_1()
        .when(can_cancel, |row| {
            let sid = cancel_session_id.clone();
            let s = format!("{id_prefix}-cancel-session");
            row.child(
                control_button(cancel_btn_id.clone())
                    .debug_selector(move || s.clone())
                    .outline()
                    .cursor_pointer()
                    .disabled(busy)
                    .label(tr!("common.cancel"))
                    .on_click(move |_, _, cx| {
                        let sid = sid.clone();
                        AppState::apply(cx, |state| state.cancel_firmware_update(sid));
                    }),
            )
        })
        .when(awaiting_bank_switch, |row| {
            let sid = activate_session_id.clone();
            let s = format!("{id_prefix}-activate-bank");
            row.child(
                control_button(activate_btn_id.clone())
                    .debug_selector(move || s.clone())
                    .primary()
                    .cursor_pointer()
                    .disabled(busy)
                    .icon(IconName::RotateCw)
                    .label(tr!("firmware.restart_and_activate"))
                    .on_click(move |_, _, cx| {
                        let sid = sid.clone();
                        AppState::apply(cx, |state| state.confirm_firmware_bank_switch(sid));
                    }),
            )
        })
}

fn status_pill(label: impl Into<SharedString>, color: Hsla, pal: Palette) -> impl IntoElement {
    div()
        .flex_none()
        .px_2()
        .py_0p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(color)
        .bg(pal.panel)
        .text_caption()
        .text_color(color)
        .child(label.into())
}

fn protocol_class_badge(class: DfuProtocolClass, pal: Palette) -> (SharedString, Hsla) {
    match class {
        DfuProtocolClass::DualBankResumableD1 => {
            (tr!("firmware.protocol_dual_bank"), pal.status_success)
        }
        DfuProtocolClass::SignedBootloaderD0 => {
            (tr!("firmware.protocol_signed_bootloader"), pal.text_accent)
        }
        DfuProtocolClass::ReadOnlyOnly => (tr!("firmware.protocol_read_only"), pal.text_muted),
        DfuProtocolClass::LegacyUnsignedD0Blocked => {
            (tr!("firmware.protocol_legacy_unsigned"), pal.status_warning)
        }
        DfuProtocolClass::RawIcpFlashHardBlocked => {
            (tr!("firmware.protocol_hard_blocked"), pal.text_danger)
        }
    }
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
        FirmwareEntityKind::Other(id) => tr!("firmware.entity_other", id => id.to_string()),
    }
}

fn session_phase_label(phase: &DfuProgressPhase) -> SharedString {
    match phase {
        DfuProgressPhase::Idle => tr!("firmware.phase_idle"),
        DfuProgressPhase::Preflight => tr!("firmware.phase_preflight"),
        DfuProgressPhase::QuiescingAgent => tr!("firmware.phase_quiescing"),
        DfuProgressPhase::WaitingForPhysicalPowerCycle { timeout_secs } => {
            tr!("firmware.phase_power_cycle", seconds => timeout_secs.to_string())
        }
        DfuProgressPhase::Transferring {
            packets_sent,
            packets_total,
            ..
        } => tr!(
            "firmware.phase_transferring",
            sent => packets_sent.to_string(),
            total => packets_total.to_string()
        ),
        DfuProgressPhase::VerifyingChipSignature => tr!("firmware.phase_verifying_signature"),
        DfuProgressPhase::AwaitingBankSwitchConfirm { .. } => {
            tr!("firmware.phase_awaiting_bank_switch")
        }
        DfuProgressPhase::RestartingDevice => tr!("firmware.phase_restarting"),
        DfuProgressPhase::VerifyingNewVersion => tr!("firmware.phase_verifying_version"),
        DfuProgressPhase::Completed {
            previous_version,
            new_version,
        } => tr!(
            "firmware.phase_completed",
            previous => previous_version.clone(),
            new => new_version.clone()
        ),
        DfuProgressPhase::RecoverableBootloader { message } => {
            tr!("firmware.phase_recoverable_bootloader", message => message.clone())
        }
        DfuProgressPhase::Failed { message } => {
            tr!("firmware.phase_failed", message => message.clone())
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "progress ratio is clamped into [0.0, 1.0] before casting from f64 to f32"
)]
fn session_progress_ratio(phase: &DfuProgressPhase) -> f32 {
    match phase {
        DfuProgressPhase::Preflight => 0.05,
        DfuProgressPhase::QuiescingAgent => 0.1,
        DfuProgressPhase::Transferring {
            packets_sent,
            packets_total,
            ..
        } => {
            if *packets_total == 0 {
                0.0
            } else {
                (f64::from(*packets_sent) / f64::from(*packets_total)).clamp(0.0, 1.0) as f32
            }
        }
        DfuProgressPhase::VerifyingChipSignature => 0.85,
        DfuProgressPhase::AwaitingBankSwitchConfirm { .. } => 0.9,
        DfuProgressPhase::RestartingDevice => 0.95,
        DfuProgressPhase::VerifyingNewVersion => 0.98,
        DfuProgressPhase::Completed { .. } => 1.0,
        DfuProgressPhase::Idle
        | DfuProgressPhase::WaitingForPhysicalPowerCycle { .. }
        | DfuProgressPhase::RecoverableBootloader { .. }
        | DfuProgressPhase::Failed { .. } => 0.0,
    }
}

fn elide_middle(text: &str, head: usize, tail: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= head + tail + 3 {
        return text.to_owned();
    }
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}...{end}")
}

/// Allowed file extensions in the native Windows offline firmware file dialog.
const ALLOWED_FIRMWARE_EXTENSIONS: &[&str] = &["cab", "dfu"];

/// Open a native Windows `.cab` / `.dfu` file dialog (hiding all unrelated file
/// types), immediately validate the selected archive's format, checksums, and
/// DFU header locally, and then run the agent's 10-gate hardware compatibility
/// preflight before allowing any DFU session to start.
fn pick_and_verify_firmware_package(device_key: String, cx: &mut App) {
    let title = tr!("firmware.pick_package_prompt").to_string();
    let filter_label = tr!("firmware.file_filter_label").to_string();
    let invalid_ext_msg = tr!("firmware.invalid_package_extension").to_string();
    let receiver = pick_open_file_filtered(title, filter_label, ALLOWED_FIRMWARE_EXTENSIONS);

    cx.spawn(async move |cx| {
        let Ok(Some(path)) = receiver.await else {
            return;
        };

        if !has_allowed_extension(&path, ALLOWED_FIRMWARE_EXTENSIONS) {
            cx.update(|cx| {
                AppState::apply(cx, |state| {
                    state.fail_local_firmware_check(invalid_ext_msg)
                });
            });
            return;
        }

        cx.update(|cx| {
            AppState::apply(cx, AppState::begin_local_firmware_check);
        });

        // Run immediate local cryptographic (JCat/SHA-256) and 16-byte DFU
        // header validation on a worker thread before contacting the agent.
        let (verify_tx, verify_rx) = tokio::sync::oneshot::channel();
        let path_for_check = path.clone();
        if std::thread::Builder::new()
            .name("fluentlogi-fw-verify".to_owned())
            .spawn(move || {
                let res = openlogi_core::firmware::verify::load_and_verify_bundle(&path_for_check)
                    .map(|_| ())
                    .map_err(|err| err.to_string());
                let _ = verify_tx.send(res);
            })
            .is_err()
        {
            cx.update(|cx| {
                AppState::apply(cx, |state| {
                    state.fail_local_firmware_check(
                        "Failed to start local firmware package verification worker.".to_owned(),
                    )
                });
            });
            return;
        }

        match verify_rx.await {
            Ok(Ok(())) => {
                let bundle_path = path.display().to_string();
                cx.update(|cx| {
                    AppState::apply(cx, |state| {
                        state.verify_firmware_bundle(device_key, bundle_path)
                    });
                });
            }
            Ok(Err(err_msg)) => {
                cx.update(|cx| {
                    AppState::apply(cx, |state| state.fail_local_firmware_check(err_msg));
                });
            }
            Err(_) => {
                cx.update(|cx| {
                    AppState::apply(cx, |state| {
                        state.fail_local_firmware_check(
                            "Local firmware package verification was interrupted.".to_owned(),
                        )
                    });
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, div, px, size,
    };
    use openlogi_core::config::Config;
    use openlogi_core::firmware::{
        DfuPreflightCheck, DfuPreflightReport, DfuProgressPhase, DfuProtocolClass,
        DfuSessionStatus, FirmwareBundleFormat, FirmwareEntityKind, FirmwareEntityRecord,
        FirmwareInventoryReport, FirmwareTransportKind, VerifiedFirmwareBundle,
    };
    use openlogi_ipc::FirmwareVerificationResult;

    use super::firmware_card;
    use crate::services::assets::AssetResolver;
    use crate::services::i18n::LOCALE_LOCK;
    use crate::state::tests::{KNOWN_MOUSE_KEY, direct_inventory};
    use crate::state::{AppState, Sources};
    use crate::ui::theme;

    struct FirmwareCardHost;

    impl Render for FirmwareCardHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(520.))
                .children(firmware_card(theme::palette(cx), cx))
        }
    }

    #[gpui::test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end GPUI test covering bootloader, advisories, preflight, and session states"
    )]
    fn firmware_card_renders_bootloader_advisories_preflight_and_session(
        cx: &mut TestAppContext,
    ) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
        let inventory = direct_inventory([0xa3, 0x93, 0xca, 0xe0]);
        let entities = vec![
            FirmwareEntityRecord {
                entity_index: 0,
                kind: FirmwareEntityKind::MainApplication,
                prefix: "RQR12".to_owned(),
                major: 12,
                minor: 7,
                build: 29,
                active: false,
                transport_pid: None,
            },
            FirmwareEntityRecord {
                entity_index: 1,
                kind: FirmwareEntityKind::Bootloader,
                prefix: "BOT01".to_owned(),
                major: 1,
                minor: 0,
                build: 12,
                active: true,
                transport_pid: None,
            },
        ];
        let advisories = FirmwareInventoryReport::detect_security_advisories(
            &entities,
            DfuProtocolClass::DualBankResumableD1,
            true,
        );
        let report = FirmwareInventoryReport {
            device_key: KNOWN_MOUSE_KEY.to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities,
            protocol_class: DfuProtocolClass::DualBankResumableD1,
            in_bootloader_recovery: true,
            battery_percent: Some(80),
            charging: false,
            advisories,
            lvfs_guid_hint: None,
        };
        let verification = FirmwareVerificationResult {
            bundle: VerifiedFirmwareBundle {
                source_path: "update.cab".to_owned(),
                format: FirmwareBundleFormat::LvfsCab,
                sha256_hex: "b".repeat(64),
                magic_prefix: "MPM".to_owned(),
                target_entity_index: 0,
                major: 22,
                minor: 1,
                build: 6,
                security_level: 1,
                payload_len: 2048,
                jcat_verified: true,
                pkcs7_signature_present: true,
                release_notes: Some("Improves wireless stability.".to_owned()),
                warnings: Vec::new(),
            },
            preflight: DfuPreflightReport {
                ready: false,
                requires_receiver_disconnect_confirm: true,
                checks: vec![
                    DfuPreflightCheck {
                        id: "battery".to_owned(),
                        passed: true,
                        detail: "Battery at 80% (>= 30%)".to_owned(),
                    },
                    DfuPreflightCheck {
                        id: "receiver_disconnect".to_owned(),
                        passed: false,
                        detail: "Receiver disconnect confirmation required".to_owned(),
                    },
                ],
                blocking_reasons: vec!["Receiver disconnect confirmation required".to_owned()],
            },
        };
        let session = DfuSessionStatus {
            session_id: "dfu-42".to_owned(),
            device_key: KNOWN_MOUSE_KEY.to_owned(),
            device_name: "MX Master 3S".to_owned(),
            phase: DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index: 0 },
            protocol_class: DfuProtocolClass::DualBankResumableD1,
            started_at_utc: "2026-12-31T00:00:00Z".to_owned(),
            journal_path: "dfu-journal.jsonl".to_owned(),
            can_cancel: true,
        };

        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::register_builtin_themes(cx);
            let state = cx.new(|_| {
                let mut state = AppState::new(Sources {
                    inventories: std::slice::from_ref(&inventory),
                    ..Sources::in_memory(Config::ephemeral(), &AssetResolver::new(), commands)
                });
                state.set_firmware_report_for_test(report);
                state.set_pending_verification_for_test(Some((
                    KNOWN_MOUSE_KEY.to_owned(),
                    verification,
                )));
                state.set_active_dfu_session_for_test(Some(session));
                state
            });
            AppState::set_global(state, cx);
        });

        let (_view, vcx) = cx.add_window_view(|_, _| FirmwareCardHost);
        vcx.simulate_resize(size(px(800.), px(900.)));
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        for selector in [
            "device-firmware-body",
            "device-firmware-bootloader-banner",
            "device-firmware-exit-bootloader",
            "device-firmware-reflash-firmware",
            "device-firmware-advisory-mousejack-0",
            "device-firmware-advisory-class3-1",
            "device-firmware-entity-table",
            "device-firmware-refresh",
            "device-firmware-check-lvfs",
            "device-firmware-install-offline",
            "device-firmware-verification-assistant",
            "device-firmware-start-update",
            "device-firmware-session-panel",
            "device-firmware-activate-bank",
        ] {
            assert!(
                vcx.debug_bounds(selector).is_some(),
                "{selector} must render inside FirmwareCard"
            );
        }
    }
}
