//! Update status, preferences, and installation-source components surfaced on
//! the unified About settings page.

use super::{
    App, AppState, Button, ButtonGroup, Disableable, Entity, IconName, InteractiveElement as _,
    ParentElement, RELEASES_URL, Selectable, SettingField, SettingGroup, SettingItem, Sizable,
    StatefulInteractiveElement as _, Styled, Tag, UpdateStatus, Updater, div, h_flex, v_flex,
};
use crate::platform::installation::{HomebrewCask, Installation, InstallationSource, LinuxPackage};
use crate::ui::theme::FocusRingStyle as _;
use crate::ui::theme::PressableStyle as _;
use crate::ui::theme::SelectableStyle as _;
use crate::ui::theme::Typography as _;
use gpui_kit::base::Link;
use gpui_kit::component::ActiveTheme as _;
use openlogi_core::config::UpdateCheckInterval;
use openlogi_core::update_feed::UpdateChannel;

/// Update preferences group (opt-in check, background check cadence,
/// automatic install, live `Stable` / `Beta` channel switcher, and optional
/// header and system-tray update indicators). Untitled so About carries no
/// sidebar sub-entries.
pub(super) fn update_preferences_group() -> SettingGroup {
    SettingGroup::new()
        .item(
            SettingItem::new(
                tr!("app.check_for_updates_setting"),
                SettingField::switch(
                    |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().check_for_updates),
                    crate::platform::updater::set_check_for_updates,
                ),
            )
            .description(tr!("app.update_check_frequency_description")),
        )
        .item(
            SettingItem::new(
                tr!("updates.check_interval"),
                SettingField::render(|_, _, cx| check_interval_segment(cx)),
            )
            .layout(gpui::Axis::Vertical)
            .description(tr!("updates.check_interval_description")),
        )
        .item(
            SettingItem::new(
                tr!("updates.automatically_download_and_install"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_some_and(|s| s.app_settings().auto_install_updates)
                    },
                    crate::platform::updater::set_auto_install_updates,
                ),
            )
            .description(tr!("updates.automatic_update_description")),
        )
        .item(
            SettingItem::new(
                tr!("updates.update_channel"),
                SettingField::render(|_, _, cx| channel_segment(cx)),
            )
            .description(tr!("updates.update_channel_description")),
        )
        .item(
            SettingItem::new(
                tr!("updates.show_header_button"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_none_or(|s| s.app_settings().show_header_update_button)
                    },
                    |enabled, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_show_header_update_button(enabled)
                        });
                    },
                ),
            )
            .description(tr!("updates.show_header_button_description")),
        )
        .item(
            SettingItem::new(
                tr!("updates.show_tray_badge"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_none_or(|s| s.app_settings().show_tray_update_badge)
                    },
                    |enabled, cx| {
                        AppState::apply(cx, |state| state.commit_show_tray_update_badge(enabled));
                    },
                ),
            )
            .description(tr!("updates.show_tray_badge_description")),
        )
        .item(
            SettingItem::new(
                tr!("updates.show_tray_menu_item"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_none_or(|s| s.app_settings().show_tray_update_menu_item)
                    },
                    |enabled, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_show_tray_update_menu_item(enabled)
                        });
                    },
                ),
            )
            .description(tr!("updates.show_tray_menu_item_description")),
        )
}

/// Installation ownership, update-feed release notes link, and network privacy
/// footer. Untitled so About carries no sidebar sub-entries.
pub(super) fn update_source_group() -> SettingGroup {
    SettingGroup::new()
        .item(SettingItem::new(
            tr!("updates.installation_source"),
            SettingField::render(|_, _, cx| installation_value(cx)),
        ))
        .item(SettingItem::new(
            tr!("updates.update_source"),
            SettingField::render(|_, _, cx| release_link(cx)),
        ))
        .gap_2()
        .footer(|_, cx| {
            // Kit aligns footers with the surface edge; this note follows the
            // filled group's setting labels and their standard content inset.
            div().w_full().px_4().child(
                div()
                    .w_full()
                    .text_caption()
                    .text_color(crate::ui::theme::palette(cx).text_muted)
                    .debug_selector(|| "update-connection-policy".into())
                    .child(tr!("updates.update_connection_policy")),
            )
        })
}

pub(super) fn update_hero_action(status: &UpdateStatus, updater: &Entity<Updater>) -> Button {
    let u = updater.clone();
    match status {
        UpdateStatus::Available(_) => Button::new("update-install")
            .outline()
            .label(tr!("updates.download_install"))
            .on_click(move |_, _, cx| {
                let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                    openlogi_core::system_backup::AutoSnapshotReason::PreSelfUpdate,
                );
                u.update(cx, Updater::download_and_install);
            }),
        UpdateStatus::Staged(_) => Button::new("update-restart")
            .outline()
            .label(tr!("updates.restart_to_update"))
            .on_click(move |_, _, cx| {
                let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                    openlogi_core::system_backup::AutoSnapshotReason::PreSelfUpdate,
                );
                u.update(cx, Updater::restart);
            }),
        _ => Button::new("update-check")
            .outline()
            .label(tr!("updates.check_for_updates_action"))
            .on_click(move |_, _, cx| {
                u.update(cx, Updater::check);
            }),
    }
}

pub(super) fn update_status_pill(status: &UpdateStatus) -> Option<Tag> {
    match status {
        UpdateStatus::UpToDate => Some(Tag::success().child(tr!("updates.up_to_date"))),
        UpdateStatus::Available(_) => Some(Tag::info().child(tr!("updates.update_available"))),
        UpdateStatus::Staged(_) => Some(Tag::success().child(tr!("updates.update_ready"))),
        UpdateStatus::Errored(_) => Some(Tag::danger().child(tr!("updates.update_failed"))),
        _ => None,
    }
}

pub(super) fn update_status_message(
    status: &UpdateStatus,
    channel: UpdateChannel,
) -> gpui::SharedString {
    match status {
        UpdateStatus::Idle | UpdateStatus::UpToDate => channel_label(channel),
        UpdateStatus::Checking => tr!("updates.checking_for_updates"),
        UpdateStatus::Available(v) => tr!("updates.update_version_available", version => v),
        UpdateStatus::Downloading { downloaded, total } => match total {
            Some(t) if *t > 0 => {
                tr!("updates.update_downloading_percent", percent => (*downloaded * 100 / *t).to_string())
            }
            // Sparkle reports no byte counts; its own window shows the progress.
            _ if *downloaded == 0 => tr!("updates.update_downloading"),
            _ => {
                tr!("updates.update_downloading_size", size => (*downloaded / 1_048_576).to_string())
            }
        },
        UpdateStatus::Installing => tr!("updates.installing"),
        UpdateStatus::Staged(v) => tr!("updates.update_version_ready", version => v),
        UpdateStatus::Errored(e) => tr!("updates.update_failed_message", error => e.clone()),
    }
}

pub(super) const fn update_is_busy(status: &UpdateStatus) -> bool {
    matches!(
        status,
        UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installing
    )
}

/// Render the live identity + update status header block inside the unified
/// About hero card (shared with the 125%-scale error-wrapping visual test).
pub(super) fn render_update_status_header(
    status: &UpdateStatus,
    channel: UpdateChannel,
    updater: &Entity<Updater>,
    cx: &App,
) -> gpui::Div {
    let pal = crate::ui::theme::palette(cx);
    let pill = update_status_pill(status);
    let message = update_status_message(status, channel);
    let busy = update_is_busy(status);
    let action = update_hero_action(status, updater);

    h_flex()
        .w_full()
        .items_start()
        .justify_between()
        .gap_4()
        .child(
            // The left block yields and wraps multi-line status/error text inside
            // `flex_1().min_w_0()` while the trailing action button never shrinks,
            // so long update errors stay readable even above 100% UI scale.
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().text_heading().child("FluentLogi"))
                        .child(
                            div()
                                .text_body()
                                .text_color(pal.text_muted)
                                .child(env!("CARGO_PKG_VERSION")),
                        )
                        .children(
                            pill.map(|tag| tag.small().text_caption().rounded(pal.control_radius)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .debug_selector(|| "update-hero-message".into())
                        .text_caption()
                        .text_color(pal.text_muted)
                        .whitespace_normal()
                        .child(message),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .debug_selector(|| "update-hero-action".into())
                .child(action.disabled(busy)),
        )
}

/// The hero line's name for the channel this launch follows.
fn channel_label(channel: UpdateChannel) -> gpui::SharedString {
    match channel {
        UpdateChannel::Stable => tr!("updates.stable_channel"),
        UpdateChannel::Beta => tr!("updates.beta_channel"),
    }
}

/// Stable / Beta. The selected one is the channel the settings make the next
/// launch follow, picked or not; clicking one picks it.
///
/// Each button commits its own channel. `ButtonGroup::on_click` runs only on
/// a pointer click on the group, so Enter and Space on a focused button would
/// not reach it.
fn check_interval_segment(cx: &App) -> ButtonGroup {
    let (checks_enabled, current) = AppState::try_read(cx).map_or_else(
        || (false, UpdateCheckInterval::default()),
        |state| {
            let s = state.app_settings();
            (s.check_for_updates, s.update_check_interval)
        },
    );
    ButtonGroup::new("update-check-interval")
        .outline()
        .children(UpdateCheckInterval::ALL.map(|interval| {
            let (id, label) = match interval {
                UpdateCheckInterval::StartupOnly => (
                    "update-interval-startup",
                    tr!("updates.interval_startup_only"),
                ),
                UpdateCheckInterval::Every6Hours => {
                    ("update-interval-6h", tr!("updates.interval_every_6h"))
                }
                UpdateCheckInterval::Every12Hours => {
                    ("update-interval-12h", tr!("updates.interval_every_12h"))
                }
                UpdateCheckInterval::Daily => ("update-interval-daily", tr!("updates.interval_daily")),
            };
            Button::new(id)
                .label(label)
                .disabled(!checks_enabled)
                .selected(current == interval)
                .selected_segment(checks_enabled && current == interval, cx)
                .debug_selector(move || id.into())
                .on_click(move |_, _, cx| {
                    if checks_enabled {
                        AppState::apply(cx, |state| state.commit_update_check_interval(interval));
                    }
                })
        }))
}

fn channel_segment(cx: &App) -> ButtonGroup {
    let current = crate::platform::updater::followed_channel(
        AppState::try_read(cx).map(AppState::app_settings),
    );
    ButtonGroup::new("update-channel")
        .outline()
        .children(UpdateChannel::ALL.map(|channel| {
            let (id, label) = match channel {
                UpdateChannel::Stable => ("update-channel-stable", tr!("updates.channel_stable")),
                UpdateChannel::Beta => ("update-channel-beta", tr!("updates.channel_beta")),
            };
            Button::new(id)
                .label(label)
                .selected(current == channel)
                .selected_segment(current == channel, cx)
                .debug_selector(move || id.into())
                .on_click(move |_, _, cx| {
                    crate::platform::updater::set_update_channel(channel, true, cx);
                })
        }))
}

/// Read the published snapshot only; rendering must never probe the filesystem.
fn installation_value(cx: &App) -> gpui::Stateful<gpui::Div> {
    let installation = cx
        .try_global::<Installation>()
        .copied()
        .unwrap_or(Installation::Detecting);
    let label = installation_label(installation);
    div()
        .id("installation-source")
        .min_w_0()
        .role(gpui::Role::Status)
        .aria_label(label.clone())
        .text_right()
        .text_body()
        .text_color(crate::ui::theme::palette(cx).text_muted)
        .debug_selector(|| "installation-source-value".into())
        .child(label)
}

fn installation_label(installation: Installation) -> gpui::SharedString {
    match installation {
        Installation::Detecting => tr!("updates.installation_detecting"),
        Installation::Detected(source) => match source {
            InstallationSource::Homebrew(HomebrewCask::Official) => "Homebrew (openlogi)".into(),
            InstallationSource::Homebrew(HomebrewCask::Latest) => {
                "Homebrew (openlogi@latest)".into()
            }
            InstallationSource::LinuxPackage(LinuxPackage::Deb) => "DEB (dpkg)".into(),
            InstallationSource::LinuxPackage(LinuxPackage::Rpm) => "RPM".into(),
            InstallationSource::LinuxPackage(LinuxPackage::Arch) => "Arch Linux (pacman)".into(),
            InstallationSource::Nix => "Nix".into(),
            InstallationSource::WindowsMsi => tr!("updates.installation_windows_msi"),
            InstallationSource::WindowsPortable => tr!("updates.installation_windows_portable"),
            InstallationSource::MacAppBundle => tr!("updates.installation_macos_bundle"),
            InstallationSource::Unknown => tr!("updates.installation_unknown"),
        },
    }
}

/// The external release-notes field, using the standard setting-row type size.
fn release_link(cx: &App) -> Link {
    let pal = crate::ui::theme::palette(cx);
    let link_color = cx.theme().link;
    Link::new("update-changelog")
        .href(RELEASES_URL)
        .accessibility_label(tr!("updates.view_changelog"))
        .open_with(|href, _, _, cx| cx.open_url(href))
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap_1()
        .py_1()
        .text_body()
        .text_color(link_color)
        .rounded(pal.control_radius)
        .cursor_pointer()
        .pressable_fill(false, pal)
        .focus_visible(move |style| style.focus_ring(pal))
        .debug_selector(|| "update-source-link".into())
        .child(div().underline().child("GitHub Releases"))
        .child(gpui_kit::component::Icon::new(IconName::ExternalLink).size_3p5())
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{
        AppContext as _, Context, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
        ParentElement as _, Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext,
        VisualTestContext, Window, div, point, px,
    };
    use openlogi_core::config::{Config, UiScale};

    use super::*;
    use crate::services::{assets::AssetResolver, i18n::LOCALE_LOCK};
    use crate::state::Sources;
    use crate::windows::settings::{SettingsPage, SettingsView};

    #[test]
    fn installation_labels_distinguish_sources_and_pending_from_unknown() {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        assert_eq!(installation_label(Installation::Detecting), "Detecting…");
        for (source, expected) in [
            (
                InstallationSource::Homebrew(HomebrewCask::Official),
                "Homebrew (openlogi)",
            ),
            (
                InstallationSource::Homebrew(HomebrewCask::Latest),
                "Homebrew (openlogi@latest)",
            ),
            (
                InstallationSource::LinuxPackage(LinuxPackage::Deb),
                "DEB (dpkg)",
            ),
            (InstallationSource::LinuxPackage(LinuxPackage::Rpm), "RPM"),
            (
                InstallationSource::LinuxPackage(LinuxPackage::Arch),
                "Arch Linux (pacman)",
            ),
            (InstallationSource::Nix, "Nix"),
            (InstallationSource::WindowsMsi, "Windows installer (MSI)"),
            (InstallationSource::WindowsPortable, "Portable ZIP"),
            (InstallationSource::MacAppBundle, "macOS app bundle"),
            (InstallationSource::Unknown, "Not identified"),
        ] {
            assert_eq!(installation_label(Installation::Detected(source)), expected);
        }
        rust_i18n::set_locale("zh-CN");
        assert_eq!(installation_label(Installation::Detecting), "检测中…");
        assert_eq!(
            installation_label(Installation::Detected(InstallationSource::Unknown)),
            "无法识别"
        );
        assert_eq!(
            installation_label(Installation::Detected(InstallationSource::MacAppBundle)),
            "macOS 应用包"
        );
        rust_i18n::set_locale("en");
    }

    #[gpui::test]
    fn installation_completion_refreshes_open_settings(cx: &mut TestAppContext) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
            cx.set_global(Installation::Detecting);
        });
        let mut view = None;
        let handle = cx.open_window(gpui::size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::About, window, cx));
            view = Some(settings.clone());
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        scroll_to_sources(&mut visual);
        assert_source_geometry(&mut visual);
        assert_release_link_activation(&mut visual);
        let notified = Rc::new(Cell::new(false));
        let _observer = visual.update(|_, cx| {
            let notified = notified.clone();
            cx.observe(&view, move |_, _| notified.set(true))
        });
        cx.run_until_parked();

        for source in [
            InstallationSource::Homebrew(HomebrewCask::Latest),
            InstallationSource::Unknown,
        ] {
            notified.set(false);
            cx.update(|cx| cx.set_global(Installation::Detected(source)));
            cx.run_until_parked();
            assert!(
                notified.get(),
                "the open Settings view must observe detection completion"
            );
            visual.update(|window, cx| window.draw(cx).clear(cx));
            scroll_to_sources(&mut visual);
            assert_source_geometry(&mut visual);
        }

        for (locale, scale) in [("zh-CN", UiScale::Normal), ("de", UiScale::ExtraLarge)] {
            cx.update(|cx| cx.set_global(Installation::Detected(InstallationSource::WindowsMsi)));
            cx.run_until_parked();
            notified.set(false);
            cx.update(|cx| {
                AppState::apply(cx, |state| state.commit_ui_scale(scale));
                AppState::apply(cx, |state| state.commit_language(Some(locale.into())));
            });
            cx.run_until_parked();
            assert!(
                notified.get(),
                "a live locale change must refresh installation metadata"
            );
            visual.update(|window, cx| window.draw(cx).clear(cx));
            scroll_to_sources(&mut visual);
            assert_source_geometry(&mut visual);
        }
        rust_i18n::set_locale("en");
    }

    /// Pointer clicks and Enter or Space on a focused button each pick their
    /// channel. Clicking the channel the settings already follow records it.
    #[gpui::test]
    fn channel_buttons_commit_by_pointer_and_keyboard(cx: &mut TestAppContext) {
        struct Harness;
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(channel_segment(cx))
            }
        }
        fn picked(visual: &mut VisualTestContext) -> Option<UpdateChannel> {
            visual.update(|_, cx| {
                AppState::try_read(cx)
                    .unwrap()
                    .app_settings()
                    .update_channel
            })
        }
        fn press(visual: &mut VisualTestContext, key: &'static str) {
            let keystroke = Keystroke::parse(key).unwrap();
            visual.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            visual.simulate_event(KeyUpEvent { keystroke });
        }

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });
        let handle = cx.open_window(gpui::size(px(400.), px(120.)), |window, cx| {
            let harness = cx.new(|_| Harness);
            gpui_kit::component::Root::new(harness, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(picked(&mut visual), None);

        let followed = crate::platform::updater::followed_channel(None);
        let id = match followed {
            UpdateChannel::Stable => "update-channel-stable",
            UpdateChannel::Beta => "update-channel-beta",
        };
        let button = visual.debug_bounds(id).unwrap();
        visual.simulate_click(button.center(), Modifiers::default());
        assert_eq!(picked(&mut visual), Some(followed));

        // The harness has two tab stops, in `UpdateChannel::ALL` order.
        for (key, channel) in [
            ("enter", UpdateChannel::Beta),
            ("space", UpdateChannel::Stable),
            ("space", UpdateChannel::Beta),
            ("enter", UpdateChannel::Stable),
        ] {
            let stops = UpdateChannel::ALL
                .iter()
                .position(|candidate| *candidate == channel)
                .unwrap()
                + 1;
            visual.update(|window, cx| {
                window.blur(cx);
                for _ in 0..stops {
                    window.focus_next(cx);
                }
            });
            press(&mut visual, key);
            assert_eq!(picked(&mut visual), Some(channel), "{key} on {channel:?}");
        }
        rust_i18n::set_locale("en");
    }

    /// Scroll the page to its end, where the source group is, and redraw.
    ///
    /// The second scroll works around a `SettingPage` limitation, not a test
    /// framework one. `SettingPage` keeps the virtualized list state of a page
    /// and resets it only when the page's group count changes, so after a
    /// scale change the first scroll still uses the group heights measured at
    /// the old scale and can stop short of the end. The redraw remeasures the
    /// groups it draws, and the second scroll uses those heights.
    fn scroll_to_sources(visual: &mut VisualTestContext) {
        for _ in 0..2 {
            visual.simulate_event(ScrollEvent {
                position: point(px(700.), px(500.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
                ..Default::default()
            });
            visual.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn assert_source_geometry(visual: &mut VisualTestContext) {
        let value = visual.debug_bounds("installation-source-value").unwrap();
        let link = visual.debug_bounds("update-source-link").unwrap();
        let policy = visual.debug_bounds("update-connection-policy").unwrap();
        assert_eq!(value.right(), policy.right());
        assert_eq!(link.right(), value.right());
        assert!(value.left() > policy.left());
        assert!(link.left() > policy.left());
        assert!(link.top() >= value.bottom());
        assert!(value.top() >= px(0.) && value.bottom() <= px(640.));
        assert!(policy.right() <= px(920.));
        assert!(policy.bottom() <= px(640.));
        visual.update(|window, cx| {
            // Source fields are primary row text, not captions. Native
            // SettingItem owns both labels, including their size and weight.
            let expected_size = Some(gpui::rems(0.875).into());
            assert_eq!(installation_value(cx).style().text.font_size, expected_size);
            assert_eq!(release_link(cx).style().text.font_size, expected_size);
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let card = quads
                .iter()
                .rev()
                .find(|quad| {
                    quad.background == cx.theme().tokens.group_box.into()
                        && quad.bounds.contains(&value.center().scale(scale))
                })
                .expect("the installation row must have a painted card surface");
            assert!(card.bounds.contains(&link.center().scale(scale)));
            assert_eq!(
                policy.left().scale(scale),
                card.bounds.left() + window.rem_size().scale(scale),
                "the footer must align with the standard setting labels' content inset"
            );
            assert!(
                policy.top().scale(scale) > card.bounds.bottom(),
                "the policy must be below the painted card, not a row within its fill"
            );
        });
    }

    fn assert_release_link_activation(visual: &mut VisualTestContext) {
        let link = visual.debug_bounds("update-source-link").unwrap();
        assert_eq!(visual.opened_url(), None);
        visual.simulate_click(link.center(), Modifiers::default());
        assert_eq!(visual.opened_url().as_deref(), Some(RELEASES_URL));
        visual.update(|window, cx| window.draw(cx).clear(cx));

        for key in ["enter", "space"] {
            // Clear the preceding outcome so a missing keyboard handler fails.
            visual.update(|_, cx| cx.open_url("about:blank"));
            let keystroke = Keystroke::parse(key).unwrap();
            visual.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            visual.simulate_event(KeyUpEvent { keystroke });
            assert_eq!(visual.opened_url().as_deref(), Some(RELEASES_URL));
        }
    }

    #[gpui::test]
    fn long_update_error_wraps_without_clipping_action_at_125_percent(cx: &mut TestAppContext) {
        use gpui_kit::component::group_box::GroupBoxVariant;

        struct HeroErrorHarness {
            updater: Entity<Updater>,
        }

        impl Render for HeroErrorHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let updater = self.updater.clone();
                crate::windows::settings::kit::Settings::new("updates-error-scale-test")
                    .with_group_variant(GroupBoxVariant::Fill)
                    .sidebar_width(px(250.))
                    .page(
                        crate::windows::settings::kit::SettingPage::new("About").group(
                            SettingGroup::new().item(SettingItem::render(move |_, _, cx| {
                                h_flex()
                                    .w_full()
                                    .items_start()
                                    .gap_3()
                                    .child(div().w(px(96.)).h(px(96.)).flex_shrink_0())
                                    .child(
                                        v_flex().flex_1().min_w_0().child(
                                            render_update_status_header(
                                                &UpdateStatus::Errored(
                                                    "verification policy not satisfied: policy requires a signature, but no trusted release public key is configured"
                                                        .into(),
                                                ),
                                                UpdateChannel::Stable,
                                                &updater,
                                                cx,
                                            ),
                                        ),
                                    )
                            })),
                        ),
                    )
            }
        }

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let mut config = Config::ephemeral();
            config.app_settings.ui_scale = UiScale::ExtraLarge;
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(config, &AssetResolver::new(), commands))
            });
            AppState::set_global(state, cx);
        });
        let handle = cx.open_window(gpui::size(px(920.), px(640.)), |window, cx| {
            let updater = crate::platform::updater::new_entity(cx);
            let harness = cx.new(|_| HeroErrorHarness { updater });
            gpui_kit::component::Root::new(harness, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| {
            crate::ui::theme::apply_scale(window, UiScale::ExtraLarge);
            window.draw(cx).clear(cx);
        });

        let msg = visual
            .debug_bounds("update-hero-message")
            .expect("update error message must render");
        let action = visual
            .debug_bounds("update-hero-action")
            .expect("update action button must render");
        assert!(
            msg.size.height > px(30.),
            "long update error must wrap across multiple lines at 125% scale, got height {:?}",
            msg.size.height
        );
        assert!(
            action.right() <= px(920.),
            "action button must stay within the 920px window, got right {:?}",
            action.right()
        );
        assert!(
            msg.right() <= action.left(),
            "wrapped error message must not overlap the action button"
        );
        rust_i18n::set_locale("en");
    }
}
