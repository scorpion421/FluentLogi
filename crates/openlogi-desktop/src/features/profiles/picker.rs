//! Add-application popover for per-application profiles.

use crate::ui::theme::FocusRingStyle as _;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Anchor, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, StatefulInteractiveElement as _, Styled, UniformListScrollHandle, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName,
    button::ButtonVariants as _,
    h_flex,
    popover::{Popover, PopoverState},
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::app_discovery::DetectedInstalledApp;

use super::catalog::{
    AppCatalogPicker, ApplicationIconState, ProfileIconCache, is_starter_configured_in_scope,
    starter_scope_status,
};
use super::shell::application_mark;
use super::{
    AddAppChoices, CatalogPresentation, ProfileChoice, ProfileScopeActions, StarterScanScope,
};
use crate::features::binding_editor::{compact_panel, divider, title};
use crate::ui::components::{MenuRow, control_button, control_input};
use crate::ui::theme::{Palette, PressableStyle as _, SelectableStyle as _, Typography as _};

const APP_ROW_H: f32 = 44.;
/// Icon tile edge inside picker rows: the height of the two-line text block,
/// so the 64 px source rendition maps 1:1 at 2x scale.
const ROW_ICON_EDGE: f32 = 32.;

pub(super) type LaunchPickFn = Rc<dyn Fn(String, String, &mut Window, &mut App)>;

#[derive(Clone)]
enum RowSelectionAction {
    Profile(ProfileScopeActions),
    Launch(LaunchPickFn),
}

pub(super) fn add_app_popover(
    id_base: &'static str,
    choices: AddAppChoices,
    catalog: Entity<AppCatalogPicker>,
    icons: ProfileIconCache,
    actions: ProfileScopeActions,
    scan_scope: StarterScanScope,
    pal: Palette,
) -> impl IntoElement {
    let catalog_on_open = catalog.clone();
    Popover::new(format!("{id_base}:add-app-popover"))
        .anchor(Anchor::TopRight)
        // `compact_panel` is the surface; the popover chrome would wrap it in
        // a second padded, differently-rounded box.
        .appearance(false)
        .trigger(
            control_button(format!("{id_base}:add-app-profile"))
                .outline()
                .icon(IconName::Plus)
                .label(tr!("profiles.add_app")),
        )
        .on_open_change(move |open, window, cx| {
            if *open {
                catalog_on_open.update(cx, |catalog, cx| catalog.clear_search(window, cx));
            }
        })
        .content(move |_state, window, cx| {
            let search = catalog.read(cx).search();
            crate::ui::components::localize_placeholder(
                &search,
                tr!("profiles.search_applications"),
                window,
                cx,
            );
            add_app_content(
                id_base,
                tr!("profiles.add_app_profile"),
                &choices,
                &catalog,
                &icons,
                &RowSelectionAction::Profile(actions.clone()),
                scan_scope,
                pal,
                cx,
            )
        })
}

pub(super) fn pattern_picker_popover(
    id_base: &'static str,
    choices: AddAppChoices,
    catalog: Entity<AppCatalogPicker>,
    icons: ProfileIconCache,
    actions: ProfileScopeActions,
    pal: Palette,
) -> impl IntoElement {
    let catalog_on_open = catalog.clone();
    Popover::new(format!("{id_base}:pattern-picker-popover"))
        .anchor(Anchor::TopRight)
        .appearance(false)
        .trigger(
            control_button(format!("{id_base}:pick-installed-app"))
                .debug_selector(move || format!("{id_base}:pick-installed-app"))
                .outline()
                .icon(IconName::Plus)
                .label(tr!("pointer.smooth_pick_app")),
        )
        .on_open_change(move |open, window, cx| {
            if *open {
                catalog_on_open.update(cx, |catalog, cx| catalog.clear_search(window, cx));
            }
        })
        .content(move |_state, window, cx| {
            let search = catalog.read(cx).search();
            crate::ui::components::localize_placeholder(
                &search,
                tr!("profiles.search_applications"),
                window,
                cx,
            );
            add_app_content(
                id_base,
                tr!("profiles.add_app_profile"),
                &choices,
                &catalog,
                &icons,
                &RowSelectionAction::Profile(actions.clone()),
                StarterScanScope::None,
                pal,
                cx,
            )
        })
}

pub(super) fn launch_app_picker_popover(
    id_base: &'static str,
    choices: AddAppChoices,
    catalog: Entity<AppCatalogPicker>,
    icons: ProfileIconCache,
    on_pick: LaunchPickFn,
    pal: Palette,
) -> impl IntoElement {
    let catalog_on_open = catalog.clone();
    Popover::new(format!("{id_base}:launch-app-popover"))
        .anchor(Anchor::TopRight)
        .appearance(false)
        .trigger(
            control_button(format!("{id_base}:pick-installed-app"))
                .debug_selector(move || format!("{id_base}:pick-installed-app"))
                .outline()
                .icon(IconName::Plus)
                .label(tr!("pointer.smooth_pick_app")),
        )
        .on_open_change(move |open, window, cx| {
            if *open {
                catalog_on_open.update(cx, |catalog, cx| catalog.clear_search(window, cx));
            }
        })
        .content(move |_state, window, cx| {
            let search = catalog.read(cx).search();
            crate::ui::components::localize_placeholder(
                &search,
                tr!("profiles.search_applications"),
                window,
                cx,
            );
            add_app_content(
                id_base,
                tr!("pointer.smooth_pick_app"),
                &choices,
                &catalog,
                &icons,
                &RowSelectionAction::Launch(on_pick.clone()),
                StarterScanScope::None,
                pal,
                cx,
            )
        })
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "popover layout combines starter-app scanner onboarding, recent foreground apps, and virtualized application catalog"
)]
fn add_app_content(
    id_base: &'static str,
    heading: SharedString,
    choices: &AddAppChoices,
    catalog: &Entity<AppCatalogPicker>,
    icons: &ProfileIconCache,
    row_action: &RowSelectionAction,
    scan_scope: StarterScanScope,
    pal: Palette,
    cx: &mut Context<PopoverState>,
) -> gpui::Div {
    let popover = cx.entity().downgrade();
    catalog.update(cx, |picker, cx| {
        picker.sync_starter_scan_scope(scan_scope, cx);
    });
    let (search, show_applications, list_scroll, scanned_starter_apps, selected_starter_count) = {
        let catalog_state = catalog.read(cx);
        let search = catalog_state.search();
        let query_non_empty = !search.read(cx).value().trim().is_empty();
        (
            search,
            catalog_state.expanded() || query_non_empty,
            catalog_state.list_scroll(),
            catalog_state
                .scanned_starter_apps()
                .map(<[DetectedInstalledApp]>::to_vec),
            catalog_state.selected_starter_count(),
        )
    };
    let query = search.read(cx).value().trim().to_lowercase();
    let can_scan_starter_apps = starter_scope_status(scan_scope, cx).0;
    catalog.update(cx, |picker, cx| {
        for choice in &choices.recent {
            picker.ensure_icon(&choice.icon, cx);
        }
    });
    let recent_rows = choices
        .recent
        .iter()
        .filter(|choice| profile_matches_query(choice, &query))
        .cloned()
        .map(|choice| {
            let icon = icons.state(&choice.icon);
            application_row(
                id_base,
                choice,
                icon,
                row_action.clone(),
                pal,
                popover.clone(),
            )
        })
        .collect::<Vec<_>>();
    let application_rows = match &choices.catalog {
        CatalogPresentation::Ready(applications) => applications
            .iter()
            .filter(|choice| profile_matches_query(choice, &query))
            .cloned()
            .collect::<Vec<_>>(),
        CatalogPresentation::Loading | CatalogPresentation::Failed => Vec::new(),
    };
    let no_matches = matches!(&choices.catalog, CatalogPresentation::Ready(_))
        && application_rows.is_empty()
        && (query.is_empty() || recent_rows.is_empty());
    let catalog_for_toggle = catalog.clone();
    let list_catalog = catalog.clone();
    let list_popover = popover.clone();
    let list_len = application_rows.len();
    let application_rows = Arc::new(application_rows);

    let catalog_for_scan = catalog.clone();
    let starter_scan_panel = if can_scan_starter_apps {
        match row_action {
            RowSelectionAction::Profile(actions) => scanned_starter_apps.map(|detected| {
                starter_scan_results_section(
                    id_base,
                    &detected,
                    selected_starter_count,
                    scan_scope,
                    catalog,
                    actions,
                    popover.clone(),
                    pal,
                    cx,
                )
            }),
            RowSelectionAction::Launch(_) => None,
        }
    } else {
        None
    };

    compact_panel(pal)
        .w(px(320.))
        .child(title(heading, pal))
        .child(divider(pal))
        .child(
            control_input(&search)
                .cleanable(true)
                .prefix(IconName::Search),
        )
        .when(can_scan_starter_apps, |card| {
            card.child(
                div().pt_1().w_full().child(
                    control_button(format!("{id_base}:scan-installed-apps"))
                        .debug_selector(move || format!("{id_base}:scan-installed-apps"))
                        .w_full()
                        .outline()
                        .icon(IconName::Search)
                        .label(tr!("classic_gems.scan_installed_apps"))
                        .on_click(move |_, _, cx| {
                            catalog_for_scan.update(cx, |picker, cx| {
                                picker.scan_starter_apps(scan_scope, cx);
                            });
                        }),
                ),
            )
        })
        .when_some(starter_scan_panel, gpui::ParentElement::child)
        .when(!recent_rows.is_empty(), |card| {
            card.child(
                div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("profiles.recent_applications")),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_h(px(APP_ROW_H * 4.))
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id(format!("{id_base}:recent-apps-scroll"))
                            .w_full()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .children(recent_rows),
                    ),
            )
        })
        .child(div().pt_1().w_full().child(divider(pal)))
        .child(applications_toggle(
            id_base,
            show_applications,
            catalog_for_toggle,
            pal,
        ))
        .when(
            show_applications && matches!(&choices.catalog, CatalogPresentation::Loading),
            |card| card.child(catalog_message(tr!("profiles.loading_applications"), pal)),
        )
        .when(
            show_applications && matches!(&choices.catalog, CatalogPresentation::Failed),
            |card| {
                card.child(catalog_message(
                    tr!("profiles.application_catalog_unavailable"),
                    pal,
                ))
            },
        )
        .when(show_applications && list_len > 0, |card| {
            card.child(catalog_list(
                id_base,
                application_rows,
                list_catalog,
                row_action.clone(),
                list_popover,
                &list_scroll,
                pal,
            ))
        })
        .when(show_applications && no_matches, |card| {
            card.child(catalog_message(tr!("profiles.no_applications_found"), pal))
        })
}

/// The scrollable catalog body: a `uniform_list` capped at six rows, with a
/// scrollbar signalling position in the full inventory. Rows resolve their
/// icons as they enter the viewport.
fn catalog_list(
    id_base: &'static str,
    rows: Arc<Vec<ProfileChoice>>,
    catalog: Entity<AppCatalogPicker>,
    row_action: RowSelectionAction,
    popover: WeakEntity<PopoverState>,
    scroll: &UniformListScrollHandle,
    pal: Palette,
) -> gpui::Div {
    let count = rows.len();
    div()
        .relative()
        .mt_1()
        .overflow_hidden()
        .h(px(application_list_height(count)))
        .w_full()
        .child(
            uniform_list(format!("{id_base}:application-catalog-list"), count, {
                move |visible_range, _window, cx| {
                    catalog.update(cx, |picker, cx| {
                        visible_range
                            .map(|index| {
                                let choice = rows[index].clone();
                                picker.ensure_icon(&choice.icon, cx);
                                let icon = picker.icon_state(&choice.icon);
                                application_row(
                                    id_base,
                                    choice,
                                    icon,
                                    row_action.clone(),
                                    pal,
                                    popover.clone(),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                }
            })
            .track_scroll(scroll)
            .h_full()
            .w_full(),
        )
        .vertical_scrollbar(scroll)
}

fn applications_toggle(
    id_base: &'static str,
    expanded: bool,
    catalog: Entity<AppCatalogPicker>,
    pal: Palette,
) -> impl IntoElement {
    BaseButton::new(format!("{id_base}:all-applications-toggle"))
        .role(Role::Button)
        .aria_expanded(expanded)
        .w_full()
        .flex()
        .items_center()
        .justify_start()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(pal.control_radius)
        .cursor_pointer()
        .text_body()
        // Muted while collapsed so the section control reads apart from the
        // application rows; primary once open, over the accent fill.
        .text_color(if expanded {
            pal.text_primary
        } else {
            pal.text_muted
        })
        .selected_palette_fill(expanded, pal)
        .pressable_fill(expanded, pal)
        .focus_visible(move |style| style.focus_ring(pal))
        .child(
            // The chevron sits centred in a row-icon-wide slot so the label
            // starts where the application names below do.
            h_flex()
                .w(px(ROW_ICON_EDGE))
                .flex_none()
                .justify_center()
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size_4(),
                ),
        )
        .child(tr!("profiles.all_applications"))
        .on_click(move |_event, _window, cx| {
            catalog.update(cx, AppCatalogPicker::toggle_expanded);
        })
}

fn profile_matches_query(choice: &ProfileChoice, query: &str) -> bool {
    query.is_empty()
        || choice.name.to_lowercase().contains(query)
        || choice.app.to_lowercase().contains(query)
}

fn application_row(
    id_base: &'static str,
    choice: ProfileChoice,
    icon: ApplicationIconState,
    row_action: RowSelectionAction,
    pal: Palette,
    popover: WeakEntity<PopoverState>,
) -> gpui::Div {
    let app = choice.app.clone();
    let name_for_pick = choice.name.clone();
    let aria_label = format!("{}: {}", choice.name, choice.app);
    div().h(px(APP_ROW_H)).child(
        MenuRow::new(format!("{id_base}:catalog-app:{}", choice.app))
            .role(Role::MenuItem)
            .aria_label(aria_label)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(application_mark(icon, &choice.name, ROW_ICON_EDGE, pal))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_body().child(choice.name))
                            .child(
                                div()
                                    .truncate()
                                    .text_caption()
                                    .text_color(pal.text_muted)
                                    .child(choice.app),
                            ),
                    ),
            )
            .on_click(move |_event, window, cx| {
                match &row_action {
                    RowSelectionAction::Profile(actions) => actions.select(Some(app.clone()), cx),
                    RowSelectionAction::Launch(on_pick) => {
                        (on_pick)(app.clone(), name_for_pick.clone(), window, cx);
                    }
                }
                if let Some(popover) = popover.upgrade() {
                    popover.update(cx, |state, cx| state.dismiss(window, cx));
                }
            }),
    )
}

fn catalog_message(message: gpui::SharedString, pal: Palette) -> impl IntoElement {
    div()
        .px_2()
        .py_2()
        .text_caption()
        .text_color(pal.text_muted)
        .child(message)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "starter scan popover section renders localized title, empty fallback, Fluent 2 checkbox list, status badges, and bulk apply CTA"
)]
fn starter_scan_results_section(
    id_base: &'static str,
    detected: &[DetectedInstalledApp],
    selected_count: usize,
    scan_scope: StarterScanScope,
    catalog: &Entity<AppCatalogPicker>,
    actions: &ProfileScopeActions,
    popover: WeakEntity<PopoverState>,
    pal: Palette,
    cx: &Context<PopoverState>,
) -> gpui::Div {
    let section = v_flex()
        .w_full()
        .gap_1p5()
        .pt_1p5()
        .child(divider(pal))
        .child(
            div()
                .px_2()
                .pt_1()
                .text_caption()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text_muted)
                .child(tr!("classic_gems.scan_installed_apps_title")),
        );

    if detected.is_empty() {
        return section.child(catalog_message(
            tr!("classic_gems.scan_installed_apps_empty"),
            pal,
        ));
    }

    let rows = detected
        .iter()
        .map(|app| {
            let checked = catalog.read(cx).is_starter_selected(&app.app_key);
            let configured = is_starter_configured_in_scope(scan_scope, &app.app_key, cx);
            let badge_label = if configured {
                tr!("classic_gems.app_already_configured")
            } else {
                tr!("classic_gems.app_new_profile")
            };
            let app_key = app.app_key.clone();
            let toggle_key = app.app_key.clone();
            let display_name = app.display_name.clone();
            let catalog_for_row = catalog.clone();

            BaseButton::new(format!("{id_base}:starter-app:{app_key}"))
                .debug_selector({
                    let app_key = app_key.clone();
                    move || format!("{id_base}:starter-app:{app_key}")
                })
                .role(Role::CheckBox)
                .aria_selected(checked)
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(pal.control_radius)
                .cursor_pointer()
                .pressable_fill(false, pal)
                .focus_visible(move |style| style.focus_ring(pal))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(fluent_checkbox_box(checked, pal, cx))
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
                                        .child(app_key),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .py_0p5()
                        .rounded(pal.control_radius)
                        .border_1()
                        .border_color(pal.border)
                        .bg(pal.control)
                        .text_caption()
                        .text_color(if configured {
                            pal.text_muted
                        } else {
                            pal.text_accent
                        })
                        .child(badge_label),
                )
                .on_click(move |_, _, cx| {
                    let toggle_key = toggle_key.clone();
                    catalog_for_row.update(cx, |picker, cx| {
                        picker.toggle_starter_app(&toggle_key, cx);
                    });
                })
        })
        .collect::<Vec<_>>();

    let catalog_for_apply = catalog.clone();
    let actions_for_apply = actions.clone();
    section
        .child(
            v_flex()
                .w_full()
                .max_h(px(196.))
                .overflow_hidden()
                .child(
                    v_flex()
                        .id(format!("{id_base}:starter-scan-scroll"))
                        .w_full()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .gap_0p5()
                        .children(rows),
                ),
        )
        .child(
            div().pt_1().w_full().child(
                control_button(format!("{id_base}:apply-selected-starter-apps"))
                    .debug_selector(move || format!("{id_base}:apply-selected-starter-apps"))
                    .w_full()
                    .primary()
                    .disabled(selected_count == 0)
                    .label(tr!("classic_gems.apply_selected_apps"))
                    .on_click(move |_, window, cx| {
                        let chosen = catalog_for_apply
                            .update(cx, AppCatalogPicker::take_selected_starter_apps);
                        if let Some(first_key) = chosen.first().map(|app| app.app_key.clone()) {
                            let mut applied_ok = false;
                            crate::state::AppState::apply(cx, |state| match scan_scope {
                                StarterScanScope::ActionRing => {
                                    match state
                                        .commit_apply_detected_starter_apps_to_action_ring(&chosen)
                                    {
                                        Ok((applied, events)) => {
                                            applied_ok = applied > 0;
                                            events
                                        }
                                        Err(_) => crate::state::StateEvents::none(),
                                    }
                                }
                                StarterScanScope::TargetDevice => {
                                    match state.commit_apply_detected_starter_apps(&chosen) {
                                        Ok((_, applied, events)) => {
                                            applied_ok = applied > 0;
                                            events
                                        }
                                        Err(_) => crate::state::StateEvents::none(),
                                    }
                                }
                                StarterScanScope::None => crate::state::StateEvents::none(),
                            });
                            if applied_ok {
                                actions_for_apply.select(Some(first_key), cx);
                            }
                        }
                        if let Some(popover) = popover.upgrade() {
                            popover.update(cx, |state, cx| state.dismiss(window, cx));
                        }
                    }),
            ),
        )
}

fn fluent_checkbox_box(checked: bool, pal: Palette, cx: &App) -> gpui::Div {
    let primary = cx.theme().primary;
    let primary_fg = cx.theme().primary_foreground;
    h_flex()
        .flex_none()
        .size(px(16.))
        .items_center()
        .justify_center()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(if checked { primary } else { pal.border })
        .bg(if checked { primary } else { pal.control })
        .when(checked, |box_el| {
            box_el.child(Icon::new(IconName::Check).size_3().text_color(primary_fg))
        })
}

fn application_list_height(rows: usize) -> f32 {
    match rows.min(6) {
        0 => 0.,
        1 => APP_ROW_H,
        2 => APP_ROW_H * 2.,
        3 => APP_ROW_H * 3.,
        4 => APP_ROW_H * 4.,
        5 => APP_ROW_H * 5.,
        _ => APP_ROW_H * 6.,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        Context, InteractiveElement as _, IntoElement, Modifiers, ParentElement as _, Render,
        ScrollDelta, ScrollEvent, Styled as _, TestAppContext, TouchPhase, Window, div, point, px,
        uniform_list,
    };
    use gpui_kit::component::button::Button;
    use gpui_kit::component::popover::Popover;

    use super::APP_ROW_H;
    use crate::features::binding_editor::compact_panel;
    use crate::ui::components::MenuRow;
    use crate::ui::theme;

    /// The Add-app popover structure - unstyled popover, `compact_panel`
    /// surface, `uniform_list` catalog - with rows that record activation
    /// instead of touching `AppState`.
    struct PickerScrollHarness {
        clicked: Rc<RefCell<Option<usize>>>,
    }

    impl Render for PickerScrollHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let pal = theme::palette(cx);
            let clicked = self.clicked.clone();
            Popover::new("add-app-popover")
                .appearance(false)
                .trigger(Button::new("add-app-profile").label("Add app"))
                .content(move |_state, _window, _cx| {
                    let clicked = clicked.clone();
                    compact_panel(pal).w(px(320.)).child(
                        uniform_list(
                            "application-catalog-list",
                            30,
                            move |range, _window, _cx| {
                                range
                                    .map(|index| {
                                        let clicked = clicked.clone();
                                        div()
                                            .h(px(APP_ROW_H))
                                            .debug_selector(move || format!("app-row-{index}"))
                                            .child(
                                                MenuRow::new(("catalog-app", index))
                                                    .child(format!("App {index}"))
                                                    .on_click(move |_, _, _| {
                                                        clicked.replace(Some(index));
                                                    }),
                                            )
                                    })
                                    .collect::<Vec<_>>()
                            },
                        )
                        .h(px(APP_ROW_H * 6.))
                        .w_full(),
                    )
                })
        }
    }

    #[gpui::test]
    fn catalog_list_scrolls_inside_the_picker_popover(cx: &mut TestAppContext) {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);
        let clicked: Rc<RefCell<Option<usize>>> = Rc::default();
        let (_, cx) = cx.add_window_view({
            let clicked = clicked.clone();
            move |_, _| PickerScrollHarness { clicked }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Open through the trigger, then let the deferred popup capture its
        // anchor and paint the content on the following frame.
        cx.simulate_click(point(px(20.), px(10.)), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let first_row = cx
            .debug_bounds("app-row-0")
            .expect("the catalog list renders in the popover");
        let cursor = first_row.center();
        cx.simulate_click(cursor, Modifiers::default());
        assert_eq!(*clicked.borrow(), Some(0));

        cx.simulate_event(ScrollEvent {
            position: cursor,
            delta: ScrollDelta::Lines(point(0., -5.)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_ne!(
            cx.debug_bounds("app-row-0"),
            Some(first_row),
            "wheel over the catalog list must scroll it"
        );
        cx.simulate_click(cursor, Modifiers::default());
        assert_ne!(
            *clicked.borrow(),
            Some(0),
            "after scrolling a different row sits under the cursor"
        );
    }
}
