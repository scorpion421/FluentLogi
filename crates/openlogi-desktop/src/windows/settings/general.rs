//! General settings page.

use std::collections::BTreeSet;

#[cfg(target_os = "windows")]
use super::ElevatedAutostartState;
use super::{
    App, AppState, Entity, FluentBuilder, Icon, IconName, InputState, InteractiveElement,
    ParentElement, ProfileBanner, ProfileBannerTarget, SettingField, SettingGroup, SettingItem,
    SettingPage, SettingsView, SharedString, Slider, SliderState, StatefulInteractiveElement,
    Styled, ThumbwheelSensitivity, VerticalScrollSensitivity, div, h_flex, px, theme, v_flex,
};
use crate::ui::commit_slider::SliderUnit;
use crate::ui::components::{Pill, Toggle, control_button, control_input, info_bar};
use crate::ui::slider_row::SliderRow;
use crate::ui::theme::{FocusRingStyle as _, PressableStyle as _, Typography as _};
use gpui::{FontWeight, Role, white};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use openlogi_core::app_discovery::DetectedInstalledApp;
use openlogi_core::config::{MouseProfileTarget, starter_templates};

use crate::features::pointer::momentum::MomentumPanel;
use crate::features::pointer::smooth_policy::SmoothPolicyEditor;
use crate::platform::registration::ServiceStatus;

/// The page's two sensitivity sliders, named so a call site cannot swap two
/// same-typed `Entity<SliderState>`s without the compiler noticing.
pub(super) struct SensitivitySliders {
    pub(super) vertical_scroll: Entity<SliderState>,
    pub(super) thumbwheel: Entity<SliderState>,
}

/// State for the starter templates and profile bundle export/import groups.
pub(super) struct ProfileManagementProps {
    pub(super) path_input: Entity<InputState>,
    pub(super) json_format: bool,
    pub(super) overwrite: bool,
    pub(super) banner: Option<ProfileBanner>,
    pub(super) scanned_starter_apps: Option<Vec<DetectedInstalledApp>>,
    pub(super) selected_starter_apps: BTreeSet<String>,
    pub(super) backup_migration: Entity<super::backup_migration::SystemBackupMigrationEditor>,
}

pub(super) fn general_page(
    view: &Entity<SettingsView>,
    sliders: SensitivitySliders,
    smooth_policy: Entity<SmoothPolicyEditor>,
    momentum: Entity<MomentumPanel>,
    profiles: ProfileManagementProps,
    registration_status: ServiceStatus,
    #[cfg(target_os = "windows")] elevated_autostart: ElevatedAutostartState,
) -> SettingPage {
    let SensitivitySliders {
        vertical_scroll,
        thumbwheel,
    } = sliders;
    let group = SettingGroup::new()
        .item(mouse_profile_target_item())
        .item(smooth_scrolling_item(smooth_policy))
        .item(sensitivity_item(
            tr!("pointer.vertical_scroll_sensitivity"),
            tr!("pointer.vertical_scroll_sensitivity_description"),
            vertical_scroll,
            VerticalScrollSensitivity::MAX,
            VerticalScrollSensitivity::DEFAULT,
        ))
        .item(sensitivity_item(
            tr!("pointer.thumb_wheel_sensitivity"),
            tr!("pointer.thumbwheel_sensitivity_description"),
            thumbwheel,
            ThumbwheelSensitivity::MAX,
            ThumbwheelSensitivity::DEFAULT,
        ))
        .item(media_hold_to_seek_item());
    // Only macOS animates a desktop switch, so only macOS shows the switch.
    // `cfg!` keeps the item and its setter compiled, and used, everywhere.
    let group = if cfg!(target_os = "macos") {
        group.item(animate_desktop_switch_item())
    } else {
        group
    };
    let group = group.item(launch_at_login_item());

    // Switched off under System Settings > Login Items: nothing can start
    // the service until the user flips it back on there - surface it instead
    // of letting the switch above claim a state macOS is overriding.
    let group = if registration_status == ServiceStatus::RequiresApproval {
        group.item(login_item_approval_notice())
    } else {
        group
    };

    // One `show_in_menu_bar` setting drives the macOS status item and the
    // Windows notification-area icon live; Linux has no tray, so no switch.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let group = group.item(
        SettingItem::new(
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
        }),
    );

    #[cfg(target_os = "windows")]
    let group = group.item(tray_menu_shortcut_item(view.clone()));

    let page = SettingPage::new(tr!("app.general"))
        .icon(IconName::Settings)
        .resettable(false)
        .group(group);
    #[cfg(target_os = "windows")]
    let page = page.group(windows_privileges_group(view.clone(), elevated_autostart));
    let templates_banner = profiles
        .banner
        .clone()
        .filter(|banner| banner.target == ProfileBannerTarget::Templates);
    let io_banner = profiles
        .banner
        .filter(|banner| banner.target == ProfileBannerTarget::Io);
    page.group(momentum_group(momentum))
        .group(starter_templates_group(
            view,
            profiles.scanned_starter_apps,
            profiles.selected_starter_apps,
            templates_banner,
        ))
        .group(profile_io_group(
            view,
            profiles.path_input,
            profiles.json_format,
            profiles.overwrite,
            io_banner,
        ))
        .group(backup_and_migration_group(profiles.backup_migration))
}

fn backup_and_migration_group(
    editor: Entity<super::backup_migration::SystemBackupMigrationEditor>,
) -> SettingGroup {
    SettingGroup::new()
        .title(tr!("backup.group_title"))
        .description(tr!("backup.group_description"))
        .item(
            SettingItem::render(move |_, _, _| editor.clone()).keywords([
                tr!("backup.group_title"),
                tr!("backup.create_backup"),
                tr!("backup.restore_backup"),
                tr!("backup.options_plus_heading"),
                tr!("backup.scan_options_plus"),
            ]),
        )
}

fn localized_starter_template(
    id: &str,
    fallback_name: &'static str,
    fallback_desc: &'static str,
) -> (SharedString, SharedString) {
    match id {
        "web-browsers" => (
            tr!("presets.template_web_browsers_name"),
            tr!("presets.template_web_browsers_desc"),
        ),
        "code-editors" => (
            tr!("presets.template_code_editors_name"),
            tr!("presets.template_code_editors_desc"),
        ),
        "spreadsheets" => (
            tr!("presets.template_spreadsheets_name"),
            tr!("presets.template_spreadsheets_desc"),
        ),
        "creative-design" => (
            tr!("presets.template_creative_design_name"),
            tr!("presets.template_creative_design_desc"),
        ),
        "video-editing" => (
            tr!("presets.template_video_editing_name"),
            tr!("presets.template_video_editing_desc"),
        ),
        "meetings" => (
            tr!("presets.template_meetings_name"),
            tr!("presets.template_meetings_desc"),
        ),
        _ => (
            SharedString::from(fallback_name),
            SharedString::from(fallback_desc),
        ),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "starter templates group combines 1-click installed app scanner onboarding, category template rows, and inline status InfoBar"
)]
fn starter_templates_group(
    view: &Entity<SettingsView>,
    scanned_starter_apps: Option<Vec<DetectedInstalledApp>>,
    selected_starter_apps: BTreeSet<String>,
    banner: Option<ProfileBanner>,
) -> SettingGroup {
    let scan_view = view.clone();
    let mut group = SettingGroup::new()
        .title(tr!("profiles.starter_templates"))
        .description(tr!("presets.starter_templates_description"))
        .item(
            SettingItem::render(move |_, _, cx| {
                let pal = theme::palette(cx);
                let has_device = AppState::try_read(cx)
                    .is_some_and(|state| state.target_profile_device().is_some());
                let trigger_view = scan_view.clone();
                let apply_view = scan_view.clone();
                let row_view = scan_view.clone();
                let scanned = scanned_starter_apps.clone();
                let selected = selected_starter_apps.clone();

                v_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_body()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(tr!("classic_gems.scan_installed_apps_title")),
                            )
                            .child(
                                control_button("settings-scan-installed-apps")
                                    .debug_selector(|| "settings-scan-installed-apps".into())
                                    .outline()
                                    .icon(IconName::Search)
                                    .label(tr!("classic_gems.scan_installed_apps"))
                                    .on_click(move |_, _, cx| {
                                        trigger_view
                                            .update(cx, SettingsView::scan_installed_starter_apps);
                                    }),
                            ),
                    )
                    .when_some(scanned, move |col, detected| {
                        if detected.is_empty() {
                            return col.child(
                                div()
                                    .w_full()
                                    .p_3()
                                    .rounded(pal.control_radius)
                                    .border_1()
                                    .border_color(pal.border)
                                    .bg(pal.control)
                                    .text_caption()
                                    .text_color(pal.text_muted)
                                    .child(tr!("classic_gems.scan_installed_apps_empty")),
                            );
                        }

                        let rows = detected
                            .iter()
                            .map(|app| {
                                let checked = selected.contains(&app.app_key);
                                let configured = AppState::try_read(cx).is_some_and(|state| {
                                    state.is_starter_app_configured(&app.app_key)
                                });
                                let badge_label = if configured {
                                    tr!("classic_gems.app_already_configured")
                                } else {
                                    tr!("classic_gems.app_new_profile")
                                };
                                let category_label =
                                    localized_starter_template(app.template_id, app.template_id, "")
                                        .0;
                                let subtitle =
                                    format!("{} | {} ({})", app.app_key, category_label, app.install_hint);
                                let app_key = app.app_key.clone();
                                let toggle_key = app.app_key.clone();
                                let display_name = app.display_name.clone();
                                let row_view = row_view.clone();

                                BaseButton::new(SharedString::from(format!(
                                    "settings-detected-starter-app-{app_key}"
                                )))
                                .debug_selector({
                                    let app_key = app_key.clone();
                                    move || format!("settings-detected-starter-app-{app_key}")
                                })
                                .role(Role::CheckBox)
                                .aria_selected(checked)
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(pal.border)
                                .bg(pal.control)
                                .pressable_fill(false, pal)
                                .focus_visible(move |style| style.focus_ring(pal))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap_2p5()
                                        .child(
                                            h_flex()
                                                .flex_none()
                                                .size(px(16.))
                                                .items_center()
                                                .justify_center()
                                                .rounded(pal.control_radius)
                                                .border_1()
                                                .border_color(if checked {
                                                    theme::accent()
                                                } else {
                                                    pal.border
                                                })
                                                .bg(if checked {
                                                    theme::accent()
                                                } else {
                                                    pal.panel
                                                })
                                                .when(checked, |box_el| {
                                                    box_el.child(
                                                        Icon::new(IconName::Check)
                                                            .size_3()
                                                            .text_color(white()),
                                                    )
                                                }),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_body()
                                                        .text_color(pal.text_primary)
                                                        .child(display_name),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_caption()
                                                        .text_color(pal.text_muted)
                                                        .child(subtitle),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(pal.control_radius)
                                        .border_1()
                                        .border_color(pal.border)
                                        .bg(pal.panel)
                                        .text_caption()
                                        .text_color(if configured {
                                            pal.text_muted
                                        } else {
                                            theme::accent()
                                        })
                                        .child(badge_label),
                                )
                                .on_click(move |_, _, cx| {
                                    let toggle_key = toggle_key.clone();
                                    row_view.update(cx, |this, cx| {
                                        this.toggle_detected_starter_app(&toggle_key, cx);
                                    });
                                })
                            })
                            .collect::<Vec<_>>();

                        col.child(v_flex().w_full().gap_1p5().children(rows)).child(
                            h_flex().w_full().justify_end().child(
                                control_button("settings-apply-selected-starter-apps")
                                    .debug_selector(|| {
                                        "settings-apply-selected-starter-apps".into()
                                    })
                                    .primary()
                                    .disabled(!has_device || selected.is_empty())
                                    .label(tr!("classic_gems.apply_selected_apps"))
                                    .on_click(move |_, _, cx| {
                                        apply_view
                                            .update(cx, SettingsView::apply_selected_starter_apps);
                                    }),
                            ),
                        )
                    })
            })
            .keywords([
                tr!("classic_gems.scan_installed_apps"),
                tr!("classic_gems.scan_installed_apps_title"),
                tr!("classic_gems.apply_selected_apps"),
            ]),
        );
    for template in starter_templates() {
        let view = view.clone();
        let template_id = template.id;
        let (template_name, template_desc) =
            localized_starter_template(template.id, template.name, template.description);
        let apply_label_name = template_name.clone();
        let keyword_name = template_name.clone();
        group = group.item(
            SettingItem::new(
                template_name,
                SettingField::render(move |_, _, cx| {
                    let view = view.clone();
                    let apply_name = apply_label_name.clone();
                    let has_device = AppState::try_read(cx)
                        .is_some_and(|state| state.target_profile_device().is_some());
                    control_button(SharedString::from(format!(
                        "apply-starter-template-{template_id}"
                    )))
                    .debug_selector(move || format!("apply-starter-template-{template_id}"))
                    .outline()
                    .disabled(!has_device)
                    .label(tr!("profiles.apply_template"))
                    .on_click(move |_, _, cx| {
                        let apply_name = apply_name.clone();
                        view.update(cx, |this, cx| {
                            this.apply_starter_template(template_id, &apply_name, cx);
                        });
                    })
                }),
            )
            .description(template_desc)
            .keywords([
                tr!("profiles.starter_templates"),
                tr!("profiles.apply_template"),
                keyword_name,
            ]),
        );
    }
    if let Some(banner) = banner {
        let view = view.clone();
        group = group.item(SettingItem::render(move |_, _, cx| {
            let pal = theme::palette(cx);
            let dismiss_confirm = view.clone();
            let dismiss_close = view.clone();
            info_bar(
                "starter-template-info-bar",
                pal,
                banner.title.clone(),
                banner.message.clone(),
                tr!("common.done"),
                move |_, _, cx| {
                    dismiss_confirm.update(cx, SettingsView::dismiss_profile_banner);
                },
                move |_, _, cx| {
                    dismiss_close.update(cx, SettingsView::dismiss_profile_banner);
                },
            )
        }));
    }
    group
}

#[expect(
    clippy::too_many_lines,
    reason = "profile import/export card lays out path input, format selector, overwrite toggle, actions, and status banner inline"
)]
fn profile_io_group(
    view: &Entity<SettingsView>,
    path_input: Entity<InputState>,
    json_format: bool,
    overwrite: bool,
    banner: Option<ProfileBanner>,
) -> SettingGroup {
    let title = SharedString::from(format!(
        "{} / {}",
        tr!("profiles.export_profiles"),
        tr!("profiles.import_profiles")
    ));
    let mut group = SettingGroup::new()
        .title(title)
        .description(tr!("presets.profile_io_description"));

    let path_view = view.clone();
    group = group.item(
        SettingItem::render(move |_, _, cx| {
            let pal = theme::palette(cx);
            let toml_view = path_view.clone();
            let json_view = path_view.clone();
            let overwrite_view = path_view.clone();
            let export_view = path_view.clone();
            let import_view = path_view.clone();

            v_flex()
                .w_full()
                .gap_3()
                .child(control_input(&path_input).w_full())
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
                                .gap_2()
                                .child(
                                    Pill::new("profile-io-toml", "TOML")
                                        .selected(!json_format)
                                        .on_click(move |_, window, cx| {
                                            toml_view.update(cx, |this, cx| {
                                                this.set_profile_io_json(false, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Pill::new("profile-io-json", "JSON")
                                        .selected(json_format)
                                        .on_click(move |_, window, cx| {
                                            json_view.update(cx, |this, cx| {
                                                this.set_profile_io_json(true, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Toggle::new("profile-io-overwrite")
                                        .selected(overwrite)
                                        .label(Some(tr!("presets.overwrite_existing")))
                                        .accessibility_label(tr!("presets.overwrite_existing_a11y"))
                                        .on_change(move |enabled, _, cx| {
                                            let enabled = *enabled;
                                            overwrite_view.update(cx, |this, cx| {
                                                this.set_profile_io_overwrite(enabled, cx);
                                            });
                                        }),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    control_button("profile-io-export")
                                        .debug_selector(|| "profile-io-export".into())
                                        .outline()
                                        .label(tr!("profiles.export_profiles"))
                                        .on_click(move |_, _, cx| {
                                            export_view.update(cx, |this, cx| {
                                                this.export_profiles(cx);
                                            });
                                        }),
                                )
                                .child(
                                    control_button("profile-io-import")
                                        .debug_selector(|| "profile-io-import".into())
                                        .primary()
                                        .label(tr!("profiles.import_profiles"))
                                        .on_click(move |_, _, cx| {
                                            import_view.update(cx, |this, cx| {
                                                this.import_profiles(cx);
                                            });
                                        }),
                                ),
                        ),
                )
                .when_some(banner.clone(), |col, banner| {
                    let dismiss_confirm = path_view.clone();
                    let dismiss_close = path_view.clone();
                    col.child(info_bar(
                        "profile-io-info-bar",
                        pal,
                        banner.title,
                        banner.message,
                        tr!("common.done"),
                        move |_, _, cx| {
                            dismiss_confirm.update(cx, SettingsView::dismiss_profile_banner);
                        },
                        move |_, _, cx| {
                            dismiss_close.update(cx, SettingsView::dismiss_profile_banner);
                        },
                    ))
                })
        })
        .keywords([
            tr!("profiles.export_profiles"),
            tr!("profiles.import_profiles"),
            SharedString::from("TOML"),
            SharedString::from("JSON"),
        ]),
    );
    group
}

#[cfg(target_os = "windows")]
fn tray_menu_shortcut_item(view: Entity<SettingsView>) -> SettingItem {
    SettingItem::new(
        tr!("tray.settings_page_title"),
        SettingField::render(move |_, _, _| {
            let view = view.clone();
            control_button("general-open-tray-settings")
                .debug_selector(|| "general-open-tray-settings".into())
                .accessibility_label(tr!("tray.item_customize_menu"))
                .outline()
                .label(tr!("tray.item_customize_menu"))
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.select_page(super::SettingsPage::TrayMenu, cx);
                    });
                    crate::windows::settings::open_at(super::SettingsPage::TrayMenu, cx);
                })
        }),
    )
    .description(tr!("tray.settings_layout_group_description"))
    .keywords([tr!("tray.item_customize_menu")])
}

/// Momentum scrolling's app-wide default. A mouse can set its own on its
/// Pointer tab; the card counts those.
fn momentum_group(momentum: Entity<MomentumPanel>) -> SettingGroup {
    SettingGroup::new()
        .title(tr!("pointer.momentum_title"))
        .description(tr!("pointer.momentum_general_description"))
        .item(
            SettingItem::render(move |_, _, _| momentum.clone()).keywords([
                tr!("pointer.momentum_title"),
                tr!("pointer.momentum"),
                tr!("pointer.momentum_section_glide"),
                tr!("pointer.momentum_glide_shape"),
                tr!("pointer.momentum_max_glide_speed"),
                tr!("pointer.momentum_glide_length"),
                tr!("pointer.momentum_pixels_per_notch"),
                tr!("pointer.momentum_repeat_boost"),
            ]),
        )
}

#[cfg(target_os = "windows")]
fn windows_privileges_group(
    view: Entity<SettingsView>,
    elevated_autostart: ElevatedAutostartState,
) -> SettingGroup {
    let elevated = crate::platform::windows_fluent::is_process_elevated();
    let status_item = if elevated {
        SettingItem::new(
            tr!("app.admin_status_elevated"),
            SettingField::render(|_, _, cx| {
                let pal = theme::palette(cx);
                super::div()
                    .px_2()
                    .py_0p5()
                    .rounded(pal.control_radius)
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.muted)
                    .text_caption()
                    .text_color(pal.text_primary)
                    .child(tr!("app.admin_badge_active"))
            }),
        )
        .description(tr!("app.admin_status_elevated_description"))
    } else {
        SettingItem::new(
            tr!("app.admin_status_standard"),
            SettingField::render(|_, _, cx| restart_as_admin_button(cx)),
        )
        .description(tr!("app.admin_status_standard_description"))
    };

    let always_admin_item = SettingItem::new(
        tr!("app.always_run_as_admin"),
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().always_run_as_admin),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_always_run_as_admin(enabled));
            },
        ),
    )
    .description(tr!("app.always_run_as_admin_description"));

    let autostart_item = SettingItem::new(
        tr!("app.start_agent_as_admin"),
        SettingField::render(move |_, _, _| {
            let view = view.clone();
            Toggle::new("windows-elevated-autostart")
                .selected(elevated_autostart.is_enabled())
                .disabled(elevated_autostart.is_busy())
                .on_change(move |enabled, _, cx| {
                    let enabled = *enabled;
                    view.update(cx, |this, cx| this.toggle_elevated_autostart(enabled, cx));
                })
        }),
    )
    .description(tr!("app.start_agent_as_admin_description"));

    SettingGroup::new()
        .title(tr!("app.admin_privileges_title"))
        .description(tr!("app.admin_privileges_description"))
        .item(status_item)
        .item(always_admin_item)
        .item(autostart_item)
}

#[cfg(target_os = "windows")]
fn restart_as_admin_button(_cx: &App) -> Button {
    control_button("restart-as-administrator")
        .debug_selector(|| "restart-as-administrator".into())
        .accessibility_label(tr!("app.restart_as_admin"))
        .outline()
        .label(tr!("app.restart_as_admin"))
        .on_click(|_, window, _cx| {
            let hwnd = crate::platform::windows_fluent::window_hwnd_raw(window);
            crate::platform::windows_fluent::request_relaunch_as_administrator(hwnd);
        })
}

fn mouse_profile_target_item() -> SettingItem {
    SettingItem::new(
        tr!("pointer.mouse_button_profiles"),
        SettingField::render(|_, _, cx| {
            let target = AppState::try_read(cx).map_or(MouseProfileTarget::Pointer, |s| {
                s.app_settings().mouse_profile_target
            });
            RadioGroup::vertical("mouse-profile-target")
                .child(
                    Radio::new("mouse-profile-pointer")
                        .small()
                        .label(tr!("pointer.mouse_profile_pointer"))
                        .debug_selector(|| "mouse-profile-pointer".into()),
                )
                .child(
                    Radio::new("mouse-profile-focused")
                        .small()
                        .label(tr!("pointer.mouse_profile_focused"))
                        .debug_selector(|| "mouse-profile-focused".into()),
                )
                .selected_index(Some(match target {
                    MouseProfileTarget::Pointer => 0,
                    MouseProfileTarget::Focused => 1,
                }))
                .on_change(|index, _, cx| {
                    let target = match index {
                        0 => MouseProfileTarget::Pointer,
                        1 => MouseProfileTarget::Focused,
                        _ => unreachable!("mouse profile target has exactly two choices"),
                    };
                    AppState::apply(cx, |state| state.commit_mouse_profile_target(target));
                })
        }),
    )
    .layout(gpui::Axis::Vertical)
    .description(tr!("pointer.mouse_profile_target_description"))
}

/// The selective per-application smooth-scrolling editor for OS-hook wheels.
fn smooth_scrolling_item(smooth_policy: Entity<SmoothPolicyEditor>) -> SettingItem {
    SettingItem::new(
        tr!("pointer.smooth_scrolling"),
        SettingField::render(move |_, _, _| smooth_policy.clone()),
    )
    .layout(gpui::Axis::Vertical)
    .description(tr!("pointer.smooth_scrolling_description"))
    .keywords([
        tr!("pointer.smooth_toggle_hotkey"),
        tr!("pointer.smooth_target_picker"),
        tr!("pointer.smooth_builtin_browsers"),
        tr!("pointer.smooth_enabled_apps"),
        tr!("pointer.smooth_disabled_apps"),
    ])
}

/// The switch for holding Next/Previous Track controls to seek smoothly.
fn media_hold_to_seek_item() -> SettingItem {
    SettingItem::new(
        tr!("classic_secrets.media_hold_to_seek_title"),
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().media_hold_to_seek),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_media_hold_to_seek(enabled));
            },
        ),
    )
    .description(tr!("classic_secrets.media_hold_to_seek_description"))
}

/// The switch for the Previous/Next Desktop slide.
fn animate_desktop_switch_item() -> SettingItem {
    SettingItem::new(
        tr!("app.animate_desktop_switch"),
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().animate_desktop_switch),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_animate_desktop_switch(enabled));
            },
        ),
    )
    .description(tr!("app.animate_desktop_switch_description"))
}

/// A sensitivity slider laid out as the device pages lay theirs out - label
/// and value on one line, the slider across the row - with "Default" beside
/// the value while it rests there, in the kit items' type step so it matches
/// the switches above and below it. A custom item has no title of its own, so
/// its title and description are its search keywords.
fn sensitivity_item<T: SliderUnit + std::fmt::Display>(
    title: SharedString,
    description: SharedString,
    slider: Entity<SliderState>,
    max: T,
    default: T,
) -> SettingItem {
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let value = T::from_slider(slider.read(cx).value().start());
            SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                .value(value.to_string(), [max.to_string()])
                .when(value == default, |row| row.marker(tr!("common.default")))
                .description(description.clone())
                .compact()
        }
    })
    .keywords([title, description])
}

/// The launch-at-login switch - a persisted config value the agent reads
/// (the sunk switch); the setter never unregisters.
fn launch_at_login_item() -> SettingItem {
    SettingItem::new(
        tr!("app.launch_at_login"),
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().launch_at_login),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_launch_at_login(enabled));
            },
        ),
    )
    .description(if cfg!(target_os = "macos") {
        tr!("app.launch_at_login_macos_description")
    } else {
        tr!("app.launch_at_login_description")
    })
}

/// The `RequiresApproval` notice: with the direct-launch fallback gone, the
/// switched-off login item stops the agent entirely, whatever the preference.
fn login_item_approval_notice() -> SettingItem {
    SettingItem::new(
        tr!("app.login_item_disabled_in_system_settings"),
        SettingField::render(|_, _, cx| open_login_items_button(cx)),
    )
    .description(tr!("app.login_item_disabled_description"))
}

/// Deep link to System Settings > Login Items - the only place that can
/// re-enable a service switched off there.
fn open_login_items_button(_cx: &App) -> Button {
    control_button("open-login-items")
        .accessibility_label(tr!("app.open_login_items"))
        .outline()
        .label(tr!("app.open_login_items"))
        .on_click(|_, _, _| crate::platform::registration::open_login_items_settings())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{assets::AssetResolver, i18n::LOCALE_LOCK};
    use crate::state::{ConfigPersistence, Sources};
    use crate::windows::{WindowRegistry, settings};
    use gpui::{
        AppContext as _, Bounds, Modifiers, TestAppContext, VisualTestContext, point, px, size,
    };
    use openlogi_core::config::{Config, UiScale};

    #[gpui::test]
    fn mouse_profile_target_choices_update_state_and_respect_failed_saves(cx: &mut TestAppContext) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::register_builtin_themes(cx);
        });

        for (locale, scale, read_only) in [
            ("en", UiScale::Normal, false),
            ("zh-TW", UiScale::ExtraLarge, false),
            ("en", UiScale::Normal, true),
        ] {
            rust_i18n::set_locale(locale);
            let handle = cx.update(|cx| {
                let mut config = Config::ephemeral();
                config.app_settings.ui_scale = scale;
                let (commands, _) = tokio::sync::mpsc::unbounded_channel();
                let resolver = AssetResolver::new();
                let mut sources = Sources::in_memory(config, &resolver, commands);
                if read_only {
                    sources.persistence = ConfigPersistence::ReadOnly("read-only test".into());
                }
                AppState::set_global(cx.new(|_| AppState::new(sources)), cx);
                settings::open(cx);
                cx.global::<WindowRegistry>().settings.unwrap()
            });
            let mut visual = VisualTestContext::from_window(handle.into(), cx);
            visual.simulate_resize(size(px(920.), px(640.)));
            visual.update(|window, cx| window.draw(cx).clear(cx));
            let viewport = Bounds::new(point(px(0.), px(0.)), size(px(920.), px(640.)));
            let pointer = visual.debug_bounds("mouse-profile-pointer").unwrap();
            let focused = visual.debug_bounds("mouse-profile-focused").unwrap();
            assert!(focused.top() >= pointer.bottom());
            for bounds in [pointer, focused] {
                assert!(
                    viewport.contains(&bounds.origin) && viewport.contains(&bounds.bottom_right())
                );
            }

            visual.simulate_click(focused.center(), Modifiers::default());
            visual.update(|window, cx| {
                window.draw(cx).clear(cx);
                let state = AppState::try_read(cx).unwrap();
                assert_eq!(
                    state.app_settings().mouse_profile_target,
                    if read_only {
                        MouseProfileTarget::Pointer
                    } else {
                        MouseProfileTarget::Focused
                    }
                );
            });
            visual.simulate_click(pointer.center(), Modifiers::default());
            visual.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert_eq!(
                    AppState::try_read(cx)
                        .unwrap()
                        .app_settings()
                        .mouse_profile_target,
                    MouseProfileTarget::Pointer
                );
                window.remove_window();
            });
        }
        rust_i18n::set_locale("en");
    }
}
