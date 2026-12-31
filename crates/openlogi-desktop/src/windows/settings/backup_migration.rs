//! Self-contained Fluent 2 `System backup and Logi Options+ migration` panel
//! surfaced on `Settings -> General`:
//! 1. Offline `.fluentlogi-backup.zip` creation, selective restoration (with
//!    Flow private-key opt-out for second-PC migration), and 1-click rollback
//!    from automatic snapshots (`PreRestore`, `PreOptionsPlusImport`, `PreSelfUpdate`).
//! 2. Strictly read-only local `Logi Options+` SQLite3 + WAL v2 profile and
//!    Smart Actions importer with dry-run summary preview and Merge / Overwrite
//!    mode selection.

use std::path::PathBuf;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_kit::component::{
    Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::InputState,
    v_flex,
};
use openlogi_core::legacy_options_import::{
    LegacyOptionsImportError, LegacyOptionsImportPlan, default_legacy_options_dir,
    scan_legacy_options_from_path,
};
use openlogi_core::options_plus_import::{
    OptionsPlusImportPlan, default_options_plus_dir, scan_options_plus_from_path,
};
use openlogi_core::system_backup::{
    AutoSnapshotInfo, AutoSnapshotReason, BackupRestoreSelection, create_system_backup,
    list_auto_rollback_snapshots, restore_system_backup,
};

use super::{AppState, StateEvent, theme};
use crate::services::assets::sync::AssetCommand;
use crate::ui::components::{
    Pill, Toggle, control_button, control_input, info_bar, localize_placeholder,
};
use crate::ui::theme::{Palette, Typography as _};

#[derive(Clone)]
struct MigrationBanner {
    title: SharedString,
    message: SharedString,
}

/// Interactive Fluent 2 card backing `Settings -> General -> System backup and migration`.
pub(super) struct SystemBackupMigrationEditor {
    selection: BackupRestoreSelection,
    auto_snapshots: Vec<AutoSnapshotInfo>,
    options_plus_path: Entity<InputState>,
    options_plus_overwrite: bool,
    scanned_plan: Option<OptionsPlusImportPlan>,
    legacy_options_path: Entity<InputState>,
    legacy_options_overwrite: bool,
    scanned_legacy_plan: Option<LegacyOptionsImportPlan>,
    banner: Option<MigrationBanner>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl SystemBackupMigrationEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let default_db_hint = default_options_plus_dir()
            .map(|dir| dir.join("settings.db"))
            .filter(|p| p.exists())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let options_plus_path = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder(tr!("backup.options_plus_path_placeholder"));
            if !default_db_hint.is_empty() {
                input.set_value(default_db_hint, window, cx);
            }
            input
        });
        let default_legacy_hint = default_legacy_options_dir()
            .filter(|p| p.exists())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let legacy_options_path = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder(tr!("backup.legacy_options_path_placeholder"));
            if !default_legacy_hint.is_empty() {
                input.set_value(default_legacy_hint, window, cx);
            }
            input
        });
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::SettingsChanged | StateEvent::LanguageChanged
            )
        });
        Self {
            selection: BackupRestoreSelection::default(),
            auto_snapshots: list_auto_rollback_snapshots().unwrap_or_default(),
            options_plus_path,
            options_plus_overwrite: false,
            scanned_plan: None,
            legacy_options_path,
            legacy_options_overwrite: false,
            scanned_legacy_plan: None,
            banner: None,
            state_obs,
        }
    }

    fn refresh_snapshots(&mut self) {
        self.auto_snapshots = list_auto_rollback_snapshots().unwrap_or_default();
    }

    fn open_backups_folder(&mut self, cx: &mut Context<Self>) {
        match openlogi_core::paths::backups_dir() {
            Ok(dir) => {
                let _ = std::fs::create_dir_all(&dir);
                cx.open_with_system(&dir);
            }
            Err(error) => {
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.full_backup_heading"),
                    message: tr!("backup.backup_failed", error => error.to_string()),
                });
                cx.notify();
            }
        }
    }

    fn prompt_create_backup(cx: &mut Context<Self>) {
        let default_dir =
            openlogi_core::paths::backups_dir().unwrap_or_else(|_| PathBuf::from("."));
        let _ = std::fs::create_dir_all(&default_dir);
        let rx = cx.prompt_for_new_path(&default_dir, Some("fluentlogi.fluentlogi-backup.zip"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |editor, cx| {
                match create_system_backup(&dest) {
                    Ok(manifest) => {
                        editor.banner = Some(MigrationBanner {
                            title: tr!("backup.full_backup_heading"),
                            message: tr!(
                                "backup.backup_created",
                                path => dest.display().to_string(),
                                files => manifest.files.len()
                            ),
                        });
                    }
                    Err(error) => {
                        editor.banner = Some(MigrationBanner {
                            title: tr!("backup.full_backup_heading"),
                            message: tr!("backup.backup_failed", error => error.to_string()),
                        });
                    }
                }
                editor.refresh_snapshots();
                cx.notify();
            });
        })
        .detach();
    }

    fn prompt_restore_backup(cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("backup.restore_backup_prompt")),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(archive) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |editor, cx| {
                editor.execute_restore(&archive, cx);
            });
        })
        .detach();
    }

    fn execute_restore(&mut self, archive: &std::path::Path, cx: &mut Context<Self>) {
        match restore_system_backup(archive, self.selection, true) {
            Ok(report) => {
                let mut reload_err = None;
                AppState::apply(cx, |state| match state.reload_after_backup_restore() {
                    Ok(ev) => ev,
                    Err(err) => {
                        reload_err = Some(err);
                        crate::state::StateEvents::none()
                    }
                });
                super::assets::send_asset_command(cx, AssetCommand::ReloadCustomHardware);
                self.refresh_snapshots();
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.full_backup_heading"),
                    message: match reload_err {
                        Some(err) => tr!("backup.backup_failed", error => err),
                        None => tr!(
                            "backup.backup_restored",
                            path => archive.display().to_string(),
                            files => report.restored_files
                        ),
                    },
                });
            }
            Err(error) => {
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.full_backup_heading"),
                    message: tr!("backup.backup_failed", error => error.to_string()),
                });
            }
        }
        cx.notify();
    }

    fn browse_options_plus_db(window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("backup.options_plus_heading")),
        });
        let win_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = win_handle.update(cx, |_, win, cx| {
                let _ = this.update(cx, |editor, cx| {
                    editor.options_plus_path.update(cx, |inp, cx| {
                        inp.set_value(chosen.display().to_string(), win, cx);
                    });
                    editor.scan_options_plus(cx);
                });
            });
        })
        .detach();
    }

    fn scan_options_plus(&mut self, cx: &mut Context<Self>) {
        let raw_path = self.options_plus_path.read(cx).value().trim().to_owned();
        let explicit = (!raw_path.is_empty()).then(|| PathBuf::from(&raw_path));
        let existing_cfg =
            AppState::try_read(cx).map_or_else(openlogi_core::config::Config::default, |state| {
                let mut cfg = openlogi_core::config::Config::default();
                cfg.smart_actions = state.smart_actions().clone();
                cfg
            });
        match scan_options_plus_from_path(explicit.as_deref(), &existing_cfg) {
            Ok(plan) => {
                self.scanned_plan = Some(plan);
                self.banner = None;
            }
            Err(openlogi_core::options_plus_import::OptionsPlusImportError::NotFound) => {
                self.scanned_plan = None;
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.options_plus_heading"),
                    message: tr!("backup.scan_not_found"),
                });
            }
            Err(error) => {
                self.scanned_plan = None;
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.options_plus_heading"),
                    message: tr!("backup.import_failed", error => error.to_string()),
                });
            }
        }
        cx.notify();
    }

    fn apply_scanned_options_plus(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.scanned_plan.clone() else {
            return;
        };
        let overwrite = self.options_plus_overwrite;
        let mut outcome: Option<Result<usize, String>> = None;
        AppState::apply(cx, |state| {
            match state.commit_apply_options_plus_import(&plan, overwrite) {
                Ok((applied, ev)) => {
                    outcome = Some(Ok(applied));
                    ev
                }
                Err(error) => {
                    outcome = Some(Err(error));
                    crate::state::StateEvents::none()
                }
            }
        });
        self.refresh_snapshots();
        self.banner = Some(match outcome {
            Some(Ok(_)) => MigrationBanner {
                title: tr!("backup.options_plus_heading"),
                message: tr!(
                    "backup.import_completed",
                    bindings => plan.report.total_bindings,
                    profiles => plan.report.total_app_profiles,
                    macros => plan.report.total_smart_actions
                ),
            },
            Some(Err(err)) => MigrationBanner {
                title: tr!("backup.options_plus_heading"),
                message: tr!("backup.import_failed", error => err),
            },
            None => MigrationBanner {
                title: tr!("backup.options_plus_heading"),
                message: tr!("presets.state_not_ready"),
            },
        });
        cx.notify();
    }

    fn browse_legacy_options_dir(window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!("backup.legacy_options_heading")),
        });
        let win_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = win_handle.update(cx, |_, win, cx| {
                let _ = this.update(cx, |editor, cx| {
                    editor.legacy_options_path.update(cx, |inp, cx| {
                        inp.set_value(chosen.display().to_string(), win, cx);
                    });
                    editor.scan_legacy_options(cx);
                });
            });
        })
        .detach();
    }

    fn scan_legacy_options(&mut self, cx: &mut Context<Self>) {
        let raw_path = self.legacy_options_path.read(cx).value().trim().to_owned();
        let explicit = (!raw_path.is_empty()).then(|| PathBuf::from(&raw_path));
        let existing_cfg = AppState::try_read(cx).map_or_else(
            openlogi_core::config::Config::default,
            AppState::config_snapshot,
        );
        match scan_legacy_options_from_path(explicit.as_deref(), &existing_cfg) {
            Ok(plan) => {
                self.scanned_legacy_plan = Some(plan);
                self.banner = None;
            }
            Err(LegacyOptionsImportError::NotFound) => {
                self.scanned_legacy_plan = None;
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.legacy_options_heading"),
                    message: tr!("backup.legacy_scan_not_found"),
                });
            }
            Err(error) => {
                self.scanned_legacy_plan = None;
                self.banner = Some(MigrationBanner {
                    title: tr!("backup.legacy_options_heading"),
                    message: tr!("backup.legacy_import_failed", error => error.to_string()),
                });
            }
        }
        cx.notify();
    }

    fn apply_scanned_legacy_options(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.scanned_legacy_plan.clone() else {
            return;
        };
        let overwrite = self.legacy_options_overwrite;
        let mut outcome: Option<Result<usize, String>> = None;
        AppState::apply(cx, |state| {
            match state.commit_apply_legacy_options_import(&plan, overwrite) {
                Ok((applied, ev)) => {
                    outcome = Some(Ok(applied));
                    ev
                }
                Err(error) => {
                    outcome = Some(Err(error));
                    crate::state::StateEvents::none()
                }
            }
        });
        self.refresh_snapshots();
        self.banner = Some(match outcome {
            Some(Ok(_)) => MigrationBanner {
                title: tr!("backup.legacy_options_heading"),
                message: tr!(
                    "backup.legacy_import_completed",
                    bindings => plan.report.total_bindings,
                    duolink => plan.report.total_duolink_bindings,
                    profiles => plan.report.total_app_profiles
                ),
            },
            Some(Err(err)) => MigrationBanner {
                title: tr!("backup.legacy_options_heading"),
                message: tr!("backup.legacy_import_failed", error => err),
            },
            None => MigrationBanner {
                title: tr!("backup.legacy_options_heading"),
                message: tr!("presets.state_not_ready"),
            },
        });
        cx.notify();
    }
}

fn reason_label(reason: Option<AutoSnapshotReason>) -> SharedString {
    match reason {
        Some(AutoSnapshotReason::PreRestore) => tr!("backup.reason_pre_restore"),
        Some(AutoSnapshotReason::PreOptionsPlusImport) => tr!("backup.reason_pre_import"),
        Some(AutoSnapshotReason::PreLegacyOptionsImport) => tr!("backup.reason_pre_legacy_import"),
        Some(AutoSnapshotReason::PreSelfUpdate) => tr!("backup.reason_pre_update"),
        None => tr!("backup.auto_snapshots_heading"),
    }
}

impl Render for SystemBackupMigrationEditor {
    #[expect(
        clippy::too_many_lines,
        reason = "renders full backup controls, selective restore toggles, rollback snapshots, and read-only Logi Options+ importer"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(
            &self.options_plus_path,
            tr!("backup.options_plus_path_placeholder"),
            window,
            cx,
        );
        localize_placeholder(
            &self.legacy_options_path,
            tr!("backup.legacy_options_path_placeholder"),
            window,
            cx,
        );
        let pal = theme::palette(cx);
        let view = cx.entity();

        let backup_section = sub_card(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_subheading()
                                .text_color(pal.text_primary)
                                .child(tr!("backup.full_backup_heading")),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("backup.full_backup_description")),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            control_button("backup-create-zip")
                                .debug_selector(|| "backup-create-zip".into())
                                .primary()
                                .label(tr!("backup.create_backup"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    Self::prompt_create_backup(cx);
                                })),
                        )
                        .child(
                            control_button("backup-restore-zip")
                                .debug_selector(|| "backup-restore-zip".into())
                                .outline()
                                .label(tr!("backup.restore_backup"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    Self::prompt_restore_backup(cx);
                                })),
                        )
                        .child(
                            control_button("backup-open-folder")
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label(tr!("backup.open_backups_folder"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_backups_folder(cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(
                            Toggle::new("backup-opt-settings")
                                .selected(self.selection.include_config_and_profiles)
                                .label(Some(tr!("backup.opt_settings_profiles")))
                                .on_change({
                                    let v = view.clone();
                                    move |on, _, cx| {
                                        let on = *on;
                                        v.update(cx, |this, cx| {
                                            this.selection.include_config_and_profiles = on;
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                        .child(
                            Toggle::new("backup-opt-smart-actions")
                                .selected(self.selection.include_smart_actions)
                                .label(Some(tr!("backup.opt_smart_actions")))
                                .on_change({
                                    let v = view.clone();
                                    move |on, _, cx| {
                                        let on = *on;
                                        v.update(cx, |this, cx| {
                                            this.selection.include_smart_actions = on;
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                        .child(
                            Toggle::new("backup-opt-assets")
                                .selected(self.selection.include_custom_assets)
                                .label(Some(tr!("backup.opt_custom_assets")))
                                .on_change({
                                    let v = view.clone();
                                    move |on, _, cx| {
                                        let on = *on;
                                        v.update(cx, |this, cx| {
                                            this.selection.include_custom_assets = on;
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                        .child(
                            Toggle::new("backup-opt-telemetry")
                                .selected(self.selection.include_hardware_telemetry)
                                .label(Some(tr!("backup.opt_telemetry")))
                                .on_change({
                                    let v = view.clone();
                                    move |on, _, cx| {
                                        let on = *on;
                                        v.update(cx, |this, cx| {
                                            this.selection.include_hardware_telemetry = on;
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                        .child(
                            Toggle::new("backup-opt-flow")
                                .selected(self.selection.include_flow_identity)
                                .label(Some(tr!("backup.opt_flow_identity")))
                                .on_change({
                                    let v = view.clone();
                                    move |on, _, cx| {
                                        let on = *on;
                                        v.update(cx, |this, cx| {
                                            this.selection.include_flow_identity = on;
                                            cx.notify();
                                        });
                                    }
                                }),
                        ),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("backup.flow_identity_hint")),
                )
                .child(self.render_auto_snapshots_list(pal, cx)),
        );

        let options_plus_section = self.render_options_plus_card(pal, cx);
        let legacy_options_section = self.render_legacy_options_card(pal, cx);

        v_flex()
            .debug_selector(|| "system-backup-migration-editor".into())
            .w_full()
            .gap_3()
            .when_some(self.banner.clone(), |col, banner| {
                col.child(info_bar(
                    "backup-migration-banner",
                    pal,
                    banner.title,
                    banner.message,
                    tr!("common.done"),
                    cx.listener(|this, _, _, cx| {
                        this.banner = None;
                        cx.notify();
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.banner = None;
                        cx.notify();
                    }),
                ))
            })
            .child(backup_section)
            .child(options_plus_section)
            .child(legacy_options_section)
    }
}

impl SystemBackupMigrationEditor {
    fn render_auto_snapshots_list(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let view = cx.entity();
        v_flex()
            .w_full()
            .gap_1p5()
            .pt_1()
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("backup.auto_snapshots_heading")),
            )
            .child(if self.auto_snapshots.is_empty() {
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("backup.auto_snapshots_empty"))
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap_1()
                    .children(self.auto_snapshots.iter().enumerate().map(|(ix, snap)| {
                        let snap_path = snap.path.clone();
                        let fname = snap.path.file_name().map_or_else(
                            || snap.path.display().to_string(),
                            |f| f.to_string_lossy().into_owned(),
                        );
                        let v = view.clone();
                        h_flex()
                            .w_full()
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
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(pal.text_primary)
                                            .truncate()
                                            .child(format!(
                                                "{} · v{}",
                                                reason_label(snap.manifest.auto_reason),
                                                snap.manifest.app_version
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(pal.text_muted)
                                            .truncate()
                                            .child(fname),
                                    ),
                            )
                            .child(
                                Button::new(("backup-restore-auto", ix))
                                    .outline()
                                    .compact()
                                    .label(tr!("backup.restore_snapshot"))
                                    .on_click(move |_, _, cx| {
                                        let p = snap_path.clone();
                                        v.update(cx, |this, cx| this.execute_restore(&p, cx));
                                    }),
                            )
                    }))
                    .into_any_element()
            })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders path selector, scan trigger, merge/overwrite mode pills, and dry-run summary card"
    )]
    fn render_options_plus_card(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let view = cx.entity();
        let overwrite = self.options_plus_overwrite;

        sub_card(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_subheading()
                                .text_color(pal.text_primary)
                                .child(tr!("backup.options_plus_heading")),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("backup.options_plus_description")),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(control_input(&self.options_plus_path).cleanable(true)),
                        )
                        .child(
                            Button::new("options-plus-browse")
                                .outline()
                                .compact()
                                .label(tr!("backup.choose_options_plus_db"))
                                .on_click(cx.listener(|_, _, window, cx| {
                                    Self::browse_options_plus_db(window, cx);
                                })),
                        )
                        .child(
                            control_button("options-plus-scan")
                                .debug_selector(|| "options-plus-scan".into())
                                .outline()
                                .label(tr!("backup.scan_options_plus"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.scan_options_plus(cx);
                                })),
                        ),
                )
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
                                    Pill::new(
                                        "optplus-mode-merge",
                                        tr!("backup.import_mode_merge"),
                                    )
                                    .selected(!overwrite)
                                    .on_click({
                                        let v = view.clone();
                                        move |_, _, cx| {
                                            v.update(cx, |this, cx| {
                                                this.options_plus_overwrite = false;
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    Pill::new(
                                        "optplus-mode-overwrite",
                                        tr!("backup.import_mode_overwrite"),
                                    )
                                    .selected(overwrite)
                                    .on_click({
                                        let v = view;
                                        move |_, _, cx| {
                                            v.update(cx, |this, cx| {
                                                this.options_plus_overwrite = true;
                                                cx.notify();
                                            });
                                        }
                                    }),
                                ),
                        )
                        .child(
                            control_button("options-plus-import-now")
                                .debug_selector(|| "options-plus-import-now".into())
                                .primary()
                                .disabled(self.scanned_plan.is_none())
                                .label(tr!("backup.import_now"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_scanned_options_plus(cx);
                                })),
                        ),
                )
                .when_some(self.scanned_plan.as_ref(), |col, plan| {
                    let rep = &plan.report;
                    col.child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .p_2p5()
                            .gap_1p5()
                            .rounded(pal.control_radius)
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.control)
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(tr!("backup.scan_summary_title")),
                            )
                            .child(div().text_caption().text_color(pal.text_muted).child(tr!(
                                "backup.scan_summary_stats",
                                devices => rep.devices.len(),
                                bindings => rep.total_bindings,
                                profiles => rep.total_app_profiles,
                                ring_slots => rep.total_action_ring_slots,
                                macros => rep.total_smart_actions,
                                settings => rep.total_device_settings
                            )))
                            .children(rep.devices.iter().map(|dev| {
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .truncate()
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(format!(
                                        "{} -> {} ({} bindings, {} settings)",
                                        dev.display_name,
                                        dev.target_config_key,
                                        dev.mapped_bindings,
                                        dev.mapped_settings
                                    ))
                            })),
                    )
                }),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders legacy Logitech Options folder selector, scan trigger, merge/overwrite pills, and DuoLink dry-run summary"
    )]
    fn render_legacy_options_card(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let view = cx.entity();
        let overwrite = self.legacy_options_overwrite;

        sub_card(
            pal,
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_subheading()
                                .text_color(pal.text_primary)
                                .child(tr!("backup.legacy_options_heading")),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .child(tr!("backup.legacy_options_description")),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(control_input(&self.legacy_options_path).cleanable(true)),
                        )
                        .child(
                            Button::new("legacy-options-browse")
                                .outline()
                                .compact()
                                .label(tr!("backup.choose_options_plus_db"))
                                .on_click(cx.listener(|_, _, window, cx| {
                                    Self::browse_legacy_options_dir(window, cx);
                                })),
                        )
                        .child(
                            control_button("legacy-options-scan")
                                .debug_selector(|| "legacy-options-scan".into())
                                .outline()
                                .label(tr!("backup.scan_legacy_options"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.scan_legacy_options(cx);
                                })),
                        ),
                )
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
                                    Pill::new(
                                        "legacy-opt-mode-merge",
                                        tr!("backup.import_mode_merge"),
                                    )
                                    .selected(!overwrite)
                                    .on_click({
                                        let v = view.clone();
                                        move |_, _, cx| {
                                            v.update(cx, |this, cx| {
                                                this.legacy_options_overwrite = false;
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    Pill::new(
                                        "legacy-opt-mode-overwrite",
                                        tr!("backup.import_mode_overwrite"),
                                    )
                                    .selected(overwrite)
                                    .on_click({
                                        let v = view;
                                        move |_, _, cx| {
                                            v.update(cx, |this, cx| {
                                                this.legacy_options_overwrite = true;
                                                cx.notify();
                                            });
                                        }
                                    }),
                                ),
                        )
                        .child(
                            control_button("legacy-options-import-now")
                                .debug_selector(|| "legacy-options-import-now".into())
                                .primary()
                                .disabled(self.scanned_legacy_plan.is_none())
                                .label(tr!("backup.import_now"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_scanned_legacy_options(cx);
                                })),
                        ),
                )
                .when_some(self.scanned_legacy_plan.as_ref(), |col, plan| {
                    let rep = &plan.report;
                    col.child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .p_2p5()
                            .gap_1p5()
                            .rounded(pal.control_radius)
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.control)
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(tr!("backup.legacy_scan_summary_title")),
                            )
                            .child(div().text_caption().text_color(pal.text_muted).child(tr!(
                                "backup.legacy_scan_summary_stats",
                                devices => rep.devices.len(),
                                bindings => rep.total_bindings,
                                duolink => rep.total_duolink_bindings,
                                profiles => rep.total_app_profiles,
                                settings => rep.total_device_settings
                            )))
                            .children(rep.devices.iter().map(|dev| {
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .truncate()
                                    .text_caption()
                                    .text_color(pal.text_primary)
                                    .child(format!(
                                        "{} -> {} ({} bindings, {} DuoLink, {} settings)",
                                        dev.display_name,
                                        dev.target_config_key,
                                        dev.mapped_bindings,
                                        dev.mapped_duolink_bindings,
                                        dev.mapped_settings
                                    ))
                            })),
                    )
                }),
        )
    }
}

fn sub_card(pal: Palette, body: impl IntoElement) -> gpui::Div {
    v_flex()
        .w_full()
        .min_w_0()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(body)
}
