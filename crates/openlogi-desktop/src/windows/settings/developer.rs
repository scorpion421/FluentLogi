//! Developer settings page: opt-in Hardware Layout Studio toggle, Portable vs
//! Installed custom hardware and diagnostic log storage, runtime log level
//! selector, `.zip` pack import/export, per-device and global reset controls,
//! and live HID++ hardware diagnostics.

use gpui::{App, PathPromptOptions, prelude::FluentBuilder as _};
use openlogi_core::config::LogLevel;

use super::assets::{action_button, send_asset_command};
use super::{
    AppState, AssetCommand, Disableable as _, Entity, IconName, IndexPath, IntoElement,
    ParentElement, SelectItem, SelectState, SettingField, SettingGroup, SettingItem, SettingPage,
    SettingsView, SharedString, Styled, div, h_flex, px, v_flex,
};
use crate::services::custom_hardware::{self, CustomHardwareSummary};
use crate::ui::components::{control_select, info_bar};
use crate::ui::theme::{self, Typography as _};

/// Selectable diagnostic log level option in `Settings -> Developer`.
#[derive(Clone)]
pub(super) struct LogLevelOption {
    pub(super) level: LogLevel,
}

impl SelectItem for LogLevelOption {
    type Value = LogLevel;

    fn title(&self) -> SharedString {
        match self.level {
            LogLevel::Off => tr!("developer.log_level_off"),
            LogLevel::Error => tr!("developer.log_level_error"),
            LogLevel::Warn => tr!("developer.log_level_warn"),
            LogLevel::Info => tr!("developer.log_level_info"),
            LogLevel::Debug => tr!("developer.log_level_debug"),
            LogLevel::Trace => tr!("developer.log_level_trace"),
        }
    }

    fn value(&self) -> &Self::Value {
        &self.level
    }
}

#[must_use]
pub(super) fn log_level_options() -> Vec<LogLevelOption> {
    LogLevel::ALL
        .into_iter()
        .map(|level| LogLevelOption { level })
        .collect()
}

#[must_use]
pub(super) fn selected_log_level_index(current: LogLevel, options: &[LogLevelOption]) -> IndexPath {
    let row = options
        .iter()
        .position(|option| option.level == current)
        .unwrap_or(2);
    IndexPath::default().row(row)
}

/// Reveal the active portable (`<portable_root>\logs`) or installed
/// (`%APPDATA%\FluentLogi\logs`) diagnostic log directory in the OS file manager.
pub(super) fn reveal_logs_in_file_manager() {
    let Ok(dir) = openlogi_core::paths::logs_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Err(error) = opener::open(&dir) {
        tracing::warn!(%error, dir = %dir.display(), "could not open log directory");
    }
}

/// Inline Fluent 2 status notice shown after importing, exporting, or resetting
/// custom hardware packs on the Developer settings page.
#[derive(Clone)]
pub(super) struct DeveloperBanner {
    pub(super) title: SharedString,
    pub(super) message: SharedString,
}

/// Snapshot of customized targets currently stored in `custom_hardware_dir()`.
#[must_use]
pub(super) fn load_entries() -> Vec<CustomHardwareSummary> {
    custom_hardware::custom_hardware_root()
        .map(|root| custom_hardware::list_entries(&root))
        .unwrap_or_default()
}

#[expect(
    clippy::too_many_lines,
    reason = "declarative Fluent 2 Developer settings page composing switches, storage, pack import, and status banner"
)]
pub(super) fn developer_page(
    view: &Entity<SettingsView>,
    log_level_select: Entity<SelectState<Vec<LogLevelOption>>>,
    entries: &[CustomHardwareSummary],
    banner: Option<DeveloperBanner>,
    cx: &App,
) -> SettingPage {
    let storage_mode = if openlogi_core::paths::is_portable() {
        tr!("developer.storage_mode_portable")
    } else {
        tr!("developer.storage_mode_installed")
    };
    let storage_path = custom_hardware::custom_hardware_root().map_or_else(
        |_| "data/custom_hardware".to_owned(),
        |p| p.display().to_string(),
    );
    let storage_desc: SharedString = format!("{storage_mode}: {storage_path}").into();

    let developer_mode = AppState::try_read(cx).is_some_and(|s| s.app_settings().developer_mode);

    let import_view = view.clone();
    let mut studio_group = SettingGroup::new()
        .title(tr!("developer.studio_group_title"))
        .description(tr!("developer.studio_group_description"))
        .item(
            SettingItem::new(
                tr!("developer.enable_developer_mode"),
                SettingField::switch(
                    |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().developer_mode),
                    |enabled, cx| {
                        AppState::apply(cx, |state| state.commit_developer_mode(enabled));
                    },
                ),
            )
            .description(tr!("developer.enable_developer_mode_description")),
        )
        .item(
            SettingItem::new(
                tr!("developer.allow_device_studio"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_some_and(|s| s.app_settings().allow_device_layout_studio)
                    },
                    |allowed, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_allow_device_layout_studio(allowed)
                        });
                    },
                ),
            )
            .disabled(!developer_mode)
            .description(tr!("developer.allow_device_studio_description")),
        )
        .item(
            SettingItem::new(
                tr!("developer.storage_location"),
                SettingField::render(move |options, _, cx| {
                    let pal = theme::palette(cx);
                    let disabled = options.is_disabled();
                    action_button(
                        "developer-open-custom-dir",
                        tr!("common.open"),
                        pal,
                        move |_| {
                            if !disabled {
                                custom_hardware::reveal_custom_hardware_in_file_manager();
                            }
                        },
                    )
                    .disabled(disabled)
                }),
            )
            .disabled(!developer_mode)
            .description(storage_desc),
        )
        .item(
            SettingItem::new(
                tr!("developer.import_pack"),
                SettingField::render(move |options, _, cx| {
                    let pal = theme::palette(cx);
                    let view = import_view.clone();
                    let disabled = options.is_disabled();
                    action_button(
                        "developer-import-pack",
                        tr!("developer.import_pack_button"),
                        pal,
                        move |cx| {
                            if !disabled {
                                trigger_import_pack(&view, cx);
                            }
                        },
                    )
                    .disabled(disabled)
                }),
            )
            .disabled(!developer_mode)
            .description(tr!("developer.import_pack_description")),
        );

    if let Some(banner) = banner {
        let dismiss_a = view.clone();
        let dismiss_b = view.clone();
        studio_group = studio_group.item(SettingItem::render(move |_, _, cx| {
            let pal = theme::palette(cx);
            let dismiss_a = dismiss_a.clone();
            let dismiss_b = dismiss_b.clone();
            info_bar(
                "developer-info-bar",
                pal,
                banner.title.clone(),
                banner.message.clone(),
                tr!("common.done"),
                move |_, _, cx| {
                    dismiss_a.update(cx, SettingsView::dismiss_developer_banner);
                },
                move |_, _, cx| {
                    dismiss_b.update(cx, SettingsView::dismiss_developer_banner);
                },
            )
        }));
    }

    let logs_path = openlogi_core::paths::logs_dir()
        .map_or_else(|_| "logs".to_owned(), |p| p.display().to_string());
    let logs_desc: SharedString = format!("{storage_mode}: {logs_path}").into();
    let logging_group = SettingGroup::new()
        .title(tr!("developer.logging_group_title"))
        .description(tr!("developer.logging_group_description"))
        .item(
            SettingItem::new(
                tr!("developer.log_level"),
                SettingField::render(move |options, _, _| {
                    log_level_select_field(log_level_select.clone(), options.is_disabled())
                }),
            )
            .disabled(!developer_mode)
            .description(tr!("developer.log_level_description")),
        )
        .item(
            SettingItem::new(
                tr!("developer.log_location"),
                SettingField::render(move |options, _, cx| {
                    let pal = theme::palette(cx);
                    let disabled = options.is_disabled();
                    action_button(
                        "developer-open-logs-dir",
                        tr!("common.open"),
                        pal,
                        move |_| {
                            if !disabled {
                                reveal_logs_in_file_manager();
                            }
                        },
                    )
                    .disabled(disabled)
                }),
            )
            .disabled(!developer_mode)
            .description(logs_desc),
        );

    let mut page = SettingPage::new(tr!("developer.page_title"))
        .icon(IconName::Cpu)
        .separator_before()
        .description(tr!("developer.page_description"))
        .resettable(false)
        .group(studio_group)
        .group(logging_group);
    if developer_mode {
        page = page
            .group(custom_layouts_group(view, entries))
            .group(hardware_inspector_group(cx));
    }
    page
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "built inside an `Fn` render closure where `Entity` is a cheap cloned handle"
)]
fn log_level_select_field(
    log_level_select: Entity<SelectState<Vec<LogLevelOption>>>,
    disabled: bool,
) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .w(px(220.))
        .h(px(crate::ui::theme::CONTROL_H))
        .child(
            control_select(&log_level_select)
                .disabled(disabled)
                .w(px(220.))
                .menu_width(px(220.)),
        )
}

fn custom_layouts_group(
    view: &Entity<SettingsView>,
    entries: &[CustomHardwareSummary],
) -> SettingGroup {
    let mut group = SettingGroup::new()
        .title(tr!("developer.custom_layouts_group_title"))
        .description(tr!("developer.custom_layouts_group_description"));

    if entries.is_empty() {
        return group.item(
            SettingItem::new(
                tr!("developer.no_custom_layouts"),
                SettingField::render(|_, _, _| div()),
            )
            .description(tr!("developer.no_custom_layouts_description")),
        );
    }

    for (idx, entry) in entries.iter().enumerate() {
        let slug = entry.slug.clone();
        let export_slug = slug.clone();
        let reset_slug = slug.clone();
        let display_name = entry.display_name.clone();
        let scope_label = if entry.is_unit_scope {
            tr!("developer.scope_unit")
        } else {
            tr!("developer.scope_model")
        };
        let mut details = vec![scope_label.to_string()];
        if entry.has_stage_image || entry.has_hero_image || entry.has_side_image {
            details.push(tr!("developer.badge_custom_image").to_string());
        }
        if entry.override_count > 0 {
            details.push(
                tr!(
                    "developer.badge_adjusted_controls",
                    count => entry.override_count.to_string()
                )
                .to_string(),
            );
        }
        let kb = entry.total_bytes.div_ceil(1024);
        details.push(format!("{kb} KB"));
        let description: SharedString = details.join(" - ").into();

        let export_view = view.clone();
        let reset_view = view.clone();
        let reset_name = display_name.clone();
        group = group.item(
            SettingItem::new(
                SharedString::from(display_name),
                SettingField::render(move |_, _, cx| {
                    let pal = theme::palette(cx);
                    let export_view = export_view.clone();
                    let reset_view = reset_view.clone();
                    let export_slug = export_slug.clone();
                    let reset_slug = reset_slug.clone();
                    let reset_name = reset_name.clone();
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(action_button(
                            format!("developer-export-{idx}"),
                            tr!("developer.export_pack_button"),
                            pal,
                            move |cx| {
                                trigger_export_pack(&export_view, export_slug.clone(), cx);
                            },
                        ))
                        .child(action_button(
                            format!("developer-reset-{idx}"),
                            tr!("developer.reset_device_button"),
                            pal,
                            move |cx| {
                                reset_single_target(&reset_view, &reset_slug, &reset_name, cx);
                            },
                        ))
                }),
            )
            .description(description),
        );
    }

    let reset_all_view = view.clone();
    group.item(
        SettingItem::new(
            tr!("developer.reset_all_title"),
            SettingField::render(move |_, _, cx| {
                let pal = theme::palette(cx);
                let view = reset_all_view.clone();
                action_button(
                    "developer-reset-all",
                    tr!("developer.reset_all_button"),
                    pal,
                    move |cx| {
                        reset_all_targets(&view, cx);
                    },
                )
            }),
        )
        .description(tr!("developer.reset_all_description")),
    )
}

fn hardware_inspector_group(cx: &App) -> SettingGroup {
    let mut group = SettingGroup::new()
        .title(tr!("developer.inspector_group_title"))
        .description(tr!("developer.inspector_group_description"));

    let devices = AppState::try_read(cx)
        .map(|state| state.devices().to_vec())
        .unwrap_or_default();

    if devices.is_empty() {
        return group.item(
            SettingItem::new(
                tr!("developer.inspector_no_devices"),
                SettingField::render(|_, _, _| div()),
            )
            .description(tr!("developer.inspector_no_devices_description")),
        );
    }

    for record in devices {
        let depot = record
            .asset
            .as_ref()
            .map(|a| a.depot.as_str())
            .filter(|d| !d.is_empty())
            .unwrap_or(record.model_key.as_str())
            .to_owned();
        let dims = record.asset.as_ref().map_or_else(
            || "fallback".to_owned(),
            |a| format!("{}x{} px", a.png_width, a.png_height),
        );
        let cids_summary = if record.divertable_cids.is_empty() {
            "0 CIDs".to_owned()
        } else {
            let preview: Vec<String> = record
                .divertable_cids
                .iter()
                .take(6)
                .map(|cid| format!("0x{cid:04x}"))
                .collect();
            let suffix = if record.divertable_cids.len() > 6 {
                ", ..."
            } else {
                ""
            };
            format!(
                "{} CIDs ({}{suffix})",
                record.divertable_cids.len(),
                preview.join(", ")
            )
        };
        let custom_tag = record
            .asset
            .as_ref()
            .and_then(|a| a.custom_scope_slug.clone());
        let display_key = elide_middle(&record.config_key, 32, 10);
        let subtitle: SharedString = format!(
            "depot: {depot} | key: {display_key} | image: {dims} | {cids_summary}",
        )
        .into();

        group = group.item(
            SettingItem::new(
                SharedString::from(record.display_name),
                SettingField::render(move |_, _, cx| {
                    let pal = theme::palette(cx);
                    v_flex()
                        .min_w_0()
                        .items_end()
                        .when_some(custom_tag.clone(), |col, slug| {
                            col.child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .truncate()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(pal.control_radius)
                                    .border_1()
                                    .border_color(pal.border)
                                    .bg(pal.muted)
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(slug),
                            )
                        })
                }),
            )
            .description(subtitle),
        );
    }

    group
}

/// Elide long unbreakable identifiers or USB paths so Settings rows keep their
/// trailing controls inside the viewport.
fn elide_middle(value: &str, head: usize, tail: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= head + tail + 3 {
        return value.to_owned();
    }
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}...{end}")
}

fn trigger_import_pack(view: &Entity<SettingsView>, cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr!("developer.import_pack_prompt")),
    });
    let view = view.downgrade();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = receiver.await else {
            return;
        };
        let Some(src_zip) = paths.into_iter().next() else {
            return;
        };
        let result = custom_hardware::custom_hardware_root()
            .and_then(|root| custom_hardware::import_pack_zip(&root, &src_zip, None));
        cx.update(|cx| match result {
            Ok(slug) => {
                send_asset_command(cx, AssetCommand::ReloadCustomHardware);
                let _ = view.update(cx, |this, cx| {
                    this.refresh_developer_entries(cx);
                    this.set_developer_banner(
                        tr!("developer.import_pack"),
                        tr!("developer.import_pack_success", target => slug),
                        cx,
                    );
                });
            }
            Err(error) => {
                let _ = view.update(cx, |this, cx| {
                    this.set_developer_banner(
                        tr!("developer.import_pack"),
                        tr!("developer.operation_failed", error => error.to_string()),
                        cx,
                    );
                });
            }
        });
    })
    .detach();
}

fn trigger_export_pack(view: &Entity<SettingsView>, slug: String, cx: &mut App) {
    let initial_dir = custom_hardware::custom_hardware_root()
        .ok()
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let suggested = format!("{slug}.fluentlogi-hardware.zip");
    let receiver = cx.prompt_for_new_path(&initial_dir, Some(&suggested));
    let view = view.downgrade();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(dest_zip))) = receiver.await else {
            return;
        };
        let result = custom_hardware::custom_hardware_root()
            .and_then(|root| custom_hardware::export_pack_zip(&root, &slug, &dest_zip));
        cx.update(|cx| match result {
            Ok(()) => {
                let _ = view.update(cx, |this, cx| {
                    this.set_developer_banner(
                        tr!("developer.export_pack_button"),
                        tr!(
                            "developer.export_pack_success",
                            path => dest_zip.display().to_string()
                        ),
                        cx,
                    );
                });
            }
            Err(error) => {
                let _ = view.update(cx, |this, cx| {
                    this.set_developer_banner(
                        tr!("developer.export_pack_button"),
                        tr!("developer.operation_failed", error => error.to_string()),
                        cx,
                    );
                });
            }
        });
    })
    .detach();
}

fn reset_single_target(view: &Entity<SettingsView>, slug: &str, display_name: &str, cx: &mut App) {
    let result = custom_hardware::custom_hardware_root()
        .and_then(|root| custom_hardware::reset_target(&root, slug));
    match result {
        Ok(()) => {
            send_asset_command(cx, AssetCommand::ReloadCustomHardware);
            view.update(cx, |this, cx| {
                this.refresh_developer_entries(cx);
                this.set_developer_banner(
                    tr!("developer.reset_device_button"),
                    tr!("developer.reset_device_success", device => display_name.to_owned()),
                    cx,
                );
            });
        }
        Err(error) => {
            view.update(cx, |this, cx| {
                this.set_developer_banner(
                    tr!("developer.reset_device_button"),
                    tr!("developer.operation_failed", error => error.to_string()),
                    cx,
                );
            });
        }
    }
}

fn reset_all_targets(view: &Entity<SettingsView>, cx: &mut App) {
    let result =
        custom_hardware::custom_hardware_root().and_then(|root| custom_hardware::reset_all(&root));
    match result {
        Ok(()) => {
            send_asset_command(cx, AssetCommand::ReloadCustomHardware);
            view.update(cx, |this, cx| {
                this.refresh_developer_entries(cx);
                this.set_developer_banner(
                    tr!("developer.reset_all_title"),
                    tr!("developer.reset_all_success"),
                    cx,
                );
            });
        }
        Err(error) => {
            view.update(cx, |this, cx| {
                this.set_developer_banner(
                    tr!("developer.reset_all_title"),
                    tr!("developer.operation_failed", error => error.to_string()),
                    cx,
                );
            });
        }
    }
}
