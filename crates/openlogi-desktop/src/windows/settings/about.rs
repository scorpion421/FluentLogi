//! Unified About & Updates settings page.

use super::updates::{render_update_status_header, update_preferences_group, update_source_group};
use super::{
    ActiveTheme, App, Button, ButtonVariants, ClipboardItem, Entity, HELP_URL, Icon, IconName,
    InteractiveElement as _, ParentElement, RELEASES_URL, REPO_URL, SettingGroup, SettingItem,
    SettingPage, SettingsView, SharedString, Styled, Updater, div, h_flex, img, px, v_flex,
};
use crate::app::menu::open_config_folder;
use crate::ui::theme::{FocusRingStyle as _, PressableStyle as _, Typography as _};
use gpui_kit::base::Link;

const UPSTREAM_OPENLOGI_URL: &str = "https://github.com/AprilNEA/OpenLogi";

/// The unified About page: build identity with live update status and check /
/// install / restart action, update preferences and live Stable / Beta channel
/// switcher, installation and update sources, the on-disk `config.toml`
/// location, and attribution notices. All groups remain untitled so About sits
/// as a single clean entry at the bottom of the Settings sidebar without any
/// sub-entries.
pub(super) fn about_page(
    view: Entity<SettingsView>,
    updater: Entity<Updater>,
    copied: bool,
) -> SettingPage {
    let hero = SettingGroup::new().item(
        SettingItem::render(move |_, _, cx| about_hero(&view, &updater, copied, cx)).keywords([
            "update",
            "updates",
            "version",
            "changelog",
            "diagnostics",
            "github",
            "license",
        ]),
    );
    let config = SettingGroup::new().item(
        SettingItem::render(move |_, _, cx| about_config(cx)).keywords(["config", "config.toml"]),
    );
    let footer = SettingGroup::new().item(SettingItem::render(move |_, _, cx| {
        let pal = crate::ui::theme::palette(cx);
        let link_color = cx.theme().link;
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child("Forked from")
                    .child(
                        Link::new("about-upstream-openlogi")
                            .href(UPSTREAM_OPENLOGI_URL)
                            .open_with(|href, _, _, cx| cx.open_url(href))
                            .min_h(px(crate::ui::theme::COMPACT_CONTROL_H))
                            .px_1()
                            .py_1()
                            .flex()
                            .items_center()
                            .text_caption()
                            .text_color(link_color)
                            .underline()
                            .rounded(pal.control_radius)
                            .cursor_pointer()
                            .pressable_fill(false, pal)
                            .focus_visible(move |style| style.focus_ring(pal))
                            .child("AprilNEA/OpenLogi"),
                    )
                    .child("(Copyright (c) 2026 AprilNEA, MIT OR Apache-2.0)."),
            )
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("about.trademark_notice")),
            )
    }));
    SettingPage::new(tr!("about.about"))
        .icon(IconName::Info)
        .separator_before()
        .resettable(false)
        .description(tr!("about.about_tagline"))
        .group(hero)
        .group(update_preferences_group())
        .group(update_source_group())
        .group(config)
        .group(footer)
}

/// The unified About hero row: logo, wordmark + version + live update pill,
/// active channel / update progress message, contextual Check / Install /
/// Restart button, license caption, and outbound links + diagnostics copy.
fn about_hero(
    view: &Entity<SettingsView>,
    updater: &Entity<Updater>,
    copied: bool,
    cx: &mut App,
) -> gpui::Div {
    let pal = crate::ui::theme::palette(cx);
    let status = updater.read(cx).status().clone();
    let channel = crate::platform::updater::channel_in_use(cx);
    let diag_label = if copied {
        tr!("common.copied")
    } else {
        tr!("about.copy_diagnostics")
    };
    h_flex()
        .w_full()
        .items_start()
        .gap_3()
        .child(
            img(crate::app_assets::LOGO)
                .w(px(96.))
                .h(px(96.))
                .flex_shrink_0(),
        )
        .child(
            v_flex()
                // Without `min_w_0` a flex child refuses to shrink below its
                // content width, so the link row below overflows the card
                // instead of wrapping inside it.
                .min_w_0()
                .flex_1()
                .gap_2()
                .child(render_update_status_header(&status, channel, updater, cx))
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("about.licensed_under_mit_or_apache_2_0")),
                )
                .child(
                    h_flex()
                        // These buttons are label-width, so their total varies
                        // with locale, font and DPI. Wrapping keeps the last
                        // one reachable at any width rather than relying on the
                        // window being wide enough to fit them on one line.
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .pt_1()
                        .child(link_button(
                            "about-repo",
                            Icon::new(IconName::Github),
                            tr!("about.github"),
                            REPO_URL,
                        ))
                        .child(link_button(
                            "about-changelog",
                            Icon::empty().path("action-icons/scroll-text.svg"),
                            tr!("about.changelog"),
                            RELEASES_URL,
                        ))
                        .child(link_button(
                            "about-docs",
                            Icon::new(IconName::BookOpen),
                            tr!("about.documentation"),
                            HELP_URL,
                        ))
                        .child(link_button(
                            "about-issue",
                            Icon::empty().path("action-icons/bug.svg"),
                            tr!("about.report_an_issue"),
                            format!("{REPO_URL}/issues"),
                        ))
                        .child(copy_diagnostics_action(view, diag_label, cx)),
                ),
        )
}

/// Keep the divider attached to its action when the About links wrap.
fn copy_diagnostics_action(
    view: &Entity<SettingsView>,
    label: SharedString,
    cx: &App,
) -> gpui::Div {
    let border = crate::ui::theme::palette(cx).border;
    let view = view.clone();

    h_flex()
        .flex_none()
        .child(div().w(px(1.)).h(px(16.)).mx_1().bg(border))
        .child(
            Button::new("about-copy-diagnostics")
                .ghost()
                .flex_none()
                .min_w(gpui::rems(8.5))
                .icon(IconName::Copy)
                .label(label)
                .debug_selector(|| "about-copy-diagnostics".into())
                .on_click(move |_, _, cx| {
                    let report = crate::services::diagnostics::collect(cx).to_markdown();
                    cx.write_to_clipboard(ClipboardItem::new_string(report));
                    view.update(cx, |this, cx| {
                        this.copied = true;
                        this.copied_gen = this.copied_gen.wrapping_add(1);
                        let generation = this.copied_gen;
                        cx.notify();
                        cx.spawn(async move |handle, cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_secs(2))
                                .await;
                            handle
                                .update(cx, |this, cx| {
                                    if this.copied_gen == generation {
                                        this.copied = false;
                                        cx.notify();
                                    }
                                })
                                .ok();
                        })
                        .detach();
                    });
                }),
        )
}

/// The config-file location row with a reveal-in-file-manager button.
fn about_config(cx: &App) -> gpui::Div {
    let pal = crate::ui::theme::palette(cx);
    let path = openlogi_core::paths::config_path()
        .map_or_else(|_| String::new(), |p| p.display().to_string());

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            // The absolute path can be arbitrarily long (deep home dirs,
            // Windows profiles) - ellipsize it rather than letting it shove
            // the reveal button past the window edge.
            v_flex()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_subheading()
                        .child(openlogi_core::paths::CONFIG_FILE),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_caption()
                        .text_color(pal.text_muted)
                        .truncate()
                        .child(path),
                ),
        )
        .child(
            div().flex_shrink_0().child(
                Button::new("about-reveal-config")
                    .outline()
                    .label(tr!("about.show_in_file_manager"))
                    .debug_selector(|| "about-reveal-config".into())
                    .on_click(|_, _, cx| open_config_folder(cx)),
            ),
        )
}

/// A subtle ghost button with a leading icon that opens `href`, used for the
/// About link row.
fn link_button(
    id: &'static str,
    icon: Icon,
    label: SharedString,
    href: impl Into<SharedString>,
) -> Button {
    let href = href.into();
    Button::new(id)
        .ghost()
        .flex_none()
        .icon(icon)
        .label(label)
        .on_click(move |_, _, cx| cx.open_url(&href))
}
