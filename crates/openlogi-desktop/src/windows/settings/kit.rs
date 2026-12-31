//! Localized Fluent 2 Settings shell replacing `gpui_kit::component::setting`.
//!
//! Owns the Settings sidebar search input so its placeholder resolves from
//! FluentLogi's editable `locales/*.toml` catalogs (`common.search_placeholder`)
//! and updates live across language switches and `Reload` clicks. Renders page
//! groups inside a standard scrollable flex container (`ScrollHandle`) instead
//! of `gpui::list(ListState)`, preventing unmeasured/blank frames after live
//! locale changes.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Axis, Div, ElementId, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, RenderOnce, ScrollHandle, SharedString, Size,
    Stateful, StatefulInteractiveElement as _, StyleRefinement, Styled, Window, container_query,
    div, prelude::FluentBuilder as _, px, relative,
};
use gpui_kit::component::{
    ActiveTheme as _, AxisExt as _, Collapsible, Disableable as _, Icon, Sizable,
    Size as ComponentSize, StyledExt as _,
    group_box::{GroupBox, GroupBoxVariant, GroupBoxVariants as _},
    h_flex, h_resizable,
    input::{Input, InputEvent, InputState},
    label::Label,
    resizable_panel,
    scroll::ScrollableElement as _,
    sidebar::{Sidebar, SidebarItem, SidebarMenuItem},
    switch::Switch,
    v_flex,
};

use crate::ui::components::localize_placeholder;
use crate::ui::theme::{self, Typography as _};

const STACKED_LAYOUT_MAX_WIDTH: Pixels = px(480.);

/// Active sidebar selection (page index and optional group index).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectIndex {
    pub page_ix: usize,
    pub group_ix: Option<usize>,
}

/// Layout options passed down to [`SettingItem`] and [`SettingField`] renderers.
#[derive(Clone, Copy)]
pub struct RenderOptions {
    page_ix: usize,
    group_ix: usize,
    item_ix: usize,
    size: ComponentSize,
    group_variant: GroupBoxVariant,
    layout: Axis,
    disabled: bool,
}

impl RenderOptions {
    #[must_use]
    pub fn new() -> Self {
        Self {
            page_ix: 0,
            group_ix: 0,
            item_ix: 0,
            size: ComponentSize::default(),
            group_variant: GroupBoxVariant::default(),
            layout: Axis::Horizontal,
            disabled: false,
        }
    }

    #[must_use]
    pub const fn with_page_ix(mut self, page_ix: usize) -> Self {
        self.page_ix = page_ix;
        self
    }

    #[must_use]
    pub const fn with_group_ix(mut self, group_ix: usize) -> Self {
        self.group_ix = group_ix;
        self
    }

    #[must_use]
    pub const fn with_item_ix(mut self, item_ix: usize) -> Self {
        self.item_ix = item_ix;
        self
    }

    #[must_use]
    pub const fn with_size(mut self, size: ComponentSize) -> Self {
        self.size = size;
        self
    }

    #[must_use]
    pub const fn with_group_variant(mut self, group_variant: GroupBoxVariant) -> Self {
        self.group_variant = group_variant;
        self
    }

    #[must_use]
    pub const fn with_layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    #[must_use]
    pub const fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub const fn page_ix(&self) -> usize {
        self.page_ix
    }

    #[must_use]
    pub const fn group_ix(&self) -> usize {
        self.group_ix
    }

    #[must_use]
    pub const fn item_ix(&self) -> usize {
        self.item_ix
    }

    #[must_use]
    pub const fn group_variant(&self) -> GroupBoxVariant {
        self.group_variant
    }

    #[must_use]
    pub const fn layout(&self) -> Axis {
        self.layout
    }

    #[must_use]
    pub const fn is_disabled(&self) -> bool {
        self.disabled
    }
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self::new()
    }
}

type FieldRenderFn = Rc<dyn Fn(&RenderOptions, &mut Window, &mut App) -> AnyElement + 'static>;
type BoolGetter = Rc<dyn Fn(&App) -> bool + 'static>;
type BoolSetter = Rc<dyn Fn(bool, &mut App) + 'static>;

/// Control rendered on the trailing edge (or below in vertical layout) of a [`SettingItem`].
#[derive(Clone)]
pub enum SettingField {
    Switch { get: BoolGetter, set: BoolSetter },
    Render(FieldRenderFn),
}

impl SettingField {
    /// A boolean toggle switch wired to `get` and `set`.
    pub fn switch(
        get: impl Fn(&App) -> bool + 'static,
        set: impl Fn(bool, &mut App) + 'static,
    ) -> Self {
        Self::Switch {
            get: Rc::new(get),
            set: Rc::new(set),
        }
    }

    /// Any custom GPUI element rendered in the item's control slot.
    pub fn render<E: IntoElement>(
        render: impl Fn(&RenderOptions, &mut Window, &mut App) -> E + 'static,
    ) -> Self {
        Self::Render(Rc::new(move |options, window, cx| {
            render(options, window, cx).into_any_element()
        }))
    }

    fn render_control(
        self,
        title: SharedString,
        options: &RenderOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        match self {
            Self::Switch { get, set } => {
                let checked = get(cx);
                let id = SharedString::from(format!(
                    "setting-switch-{}-{}-{}",
                    options.page_ix(),
                    options.group_ix(),
                    options.item_ix()
                ));
                Switch::new(id)
                    .checked(checked)
                    .disabled(options.is_disabled())
                    .accessibility_label(title)
                    .on_click(move |checked, _, cx| set(*checked, cx))
                    .into_any_element()
            }
            Self::Render(render) => render(options, window, cx),
        }
    }
}

/// One row inside a [`SettingGroup`].
#[derive(Clone)]
pub enum SettingItem {
    Item {
        title: SharedString,
        description: Option<SharedString>,
        keywords: Vec<SharedString>,
        layout: Axis,
        disabled: bool,
        field: SettingField,
    },
    Element {
        disabled: bool,
        keywords: Vec<SharedString>,
        render: FieldRenderFn,
    },
}

impl SettingItem {
    /// Create a labeled setting row with a [`SettingField`] control.
    pub fn new(title: impl Into<SharedString>, field: SettingField) -> Self {
        Self::Item {
            title: title.into(),
            description: None,
            keywords: Vec::new(),
            layout: Axis::Horizontal,
            disabled: false,
            field,
        }
    }

    /// Create a custom full-width setting row.
    pub fn render<E: IntoElement>(
        render: impl Fn(&RenderOptions, &mut Window, &mut App) -> E + 'static,
    ) -> Self {
        Self::Element {
            disabled: false,
            keywords: Vec::new(),
            render: Rc::new(move |options, window, cx| {
                render(options, window, cx).into_any_element()
            }),
        }
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        if let Self::Item { description: d, .. } = &mut self {
            *d = Some(description.into());
        }
        self
    }

    #[must_use]
    pub fn layout(mut self, layout: Axis) -> Self {
        if let Self::Item { layout: l, .. } = &mut self {
            *l = layout;
        }
        self
    }

    #[must_use]
    pub const fn disabled(mut self, disabled: bool) -> Self {
        match &mut self {
            Self::Item { disabled: d, .. } | Self::Element { disabled: d, .. } => *d = disabled,
        }
        self
    }

    #[must_use]
    pub fn keywords<I, S>(mut self, keywords: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<SharedString>,
    {
        let collected: Vec<SharedString> = keywords.into_iter().map(Into::into).collect();
        match &mut self {
            Self::Item { keywords: k, .. } | Self::Element { keywords: k, .. } => *k = collected,
        }
        self
    }

    fn is_match(&self, query: &str, _cx: &App) -> bool {
        if query.is_empty() {
            return true;
        }
        let needle = query.to_lowercase();
        match self {
            Self::Item {
                title,
                description,
                keywords,
                ..
            } => {
                title.to_lowercase().contains(&needle)
                    || description
                        .as_ref()
                        .is_some_and(|d| d.to_lowercase().contains(&needle))
                    || keywords.iter().any(|s| s.to_lowercase().contains(&needle))
            }
            Self::Element { keywords, .. } => {
                keywords.iter().any(|s| s.to_lowercase().contains(&needle))
            }
        }
    }

    fn render_item(
        self,
        options: &RenderOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        div()
            .id(SharedString::from(format!("item-{}", options.item_ix())))
            .w_full()
            .child(match self {
                Self::Item {
                    title,
                    description,
                    layout,
                    disabled,
                    field,
                    ..
                } => {
                    let effective_layout = if options.layout().is_vertical() {
                        Axis::Vertical
                    } else {
                        layout
                    };
                    div()
                        .w_full()
                        .when(disabled, |this| this.opacity(0.5))
                        .map(|this| {
                            if effective_layout.is_horizontal() {
                                this.h_flex().justify_between().items_center()
                            } else {
                                this.v_flex()
                            }
                        })
                        .gap_3()
                        .child(
                            v_flex()
                                .map(|this| {
                                    if effective_layout.is_horizontal() {
                                        this.flex_1().min_w_0().max_w_3_5()
                                    } else {
                                        this.w_full()
                                    }
                                })
                                .child(Label::new(title.clone()).text_body())
                                .when_some(description, |this, desc| {
                                    this.child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .text_caption()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(desc),
                                    )
                                }),
                        )
                        .child(
                            div().id("field").min_w_0().child(
                                field.render_control(
                                    title,
                                    &options
                                        .with_layout(effective_layout)
                                        .with_disabled(disabled),
                                    window,
                                    cx,
                                ),
                            ),
                        )
                        .into_any_element()
                }
                Self::Element {
                    disabled, render, ..
                } => div()
                    .w_full()
                    .when(disabled, |this| this.opacity(0.5))
                    .child(render(&options.with_disabled(disabled), window, cx))
                    .into_any_element(),
            })
    }
}

type FooterRenderer = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// A titled or untitled card grouping related [`SettingItem`]s.
#[derive(Clone)]
pub struct SettingGroup {
    style: StyleRefinement,
    footer: Option<FooterRenderer>,
    variant: Option<GroupBoxVariant>,
    title: Option<SharedString>,
    description: Option<SharedString>,
    items: Vec<SettingItem>,
}

impl Styled for SettingGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl SettingGroup {
    #[must_use]
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            footer: None,
            variant: None,
            title: None,
            description: None,
            items: Vec::new(),
        }
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub fn footer<F, E>(mut self, footer: F) -> Self
    where
        E: IntoElement,
        F: Fn(&mut Window, &mut App) -> E + 'static,
    {
        self.footer = Some(Rc::new(move |window, cx| {
            footer(window, cx).into_any_element()
        }));
        self
    }

    #[must_use]
    pub fn item(mut self, item: SettingItem) -> Self {
        self.items.push(item);
        self
    }

    #[must_use]
    pub fn items<I>(mut self, items: I) -> Self
    where
        I: IntoIterator<Item = SettingItem>,
    {
        self.items.extend(items);
        self
    }

    fn is_match(&self, query: &str, cx: &App) -> bool {
        if query.is_empty() {
            return true;
        }
        let needle = query.to_lowercase();
        let header_match = self
            .title
            .as_ref()
            .is_some_and(|t| t.to_lowercase().contains(&needle))
            || self
                .description
                .as_ref()
                .is_some_and(|d| d.to_lowercase().contains(&needle));
        header_match || self.items.iter().any(|item| item.is_match(query, cx))
    }

    fn render(
        self,
        query: &str,
        options: &RenderOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let needle = query.to_lowercase();
        let header_matches = !query.is_empty()
            && (self
                .title
                .as_ref()
                .is_some_and(|t| t.to_lowercase().contains(&needle))
                || self
                    .description
                    .as_ref()
                    .is_some_and(|d| d.to_lowercase().contains(&needle)));
        let item_query = if header_matches { "" } else { query };
        GroupBox::new()
            .id(SharedString::from(format!("group-{}", options.group_ix())))
            .with_variant(self.variant.unwrap_or_else(|| options.group_variant()))
            .when_some(self.title.clone(), |this, title| {
                this.title(v_flex().gap_1().child(title).when_some(
                    self.description.clone(),
                    |this, description| {
                        this.child(
                            Label::new(description)
                                .text_body()
                                .text_color(cx.theme().muted_foreground),
                        )
                    },
                ))
            })
            .gap_4()
            .children(
                self.items
                    .into_iter()
                    .enumerate()
                    .filter_map(|(item_ix, item)| {
                        item.is_match(item_query, cx)
                            .then(|| item.render_item(&options.with_item_ix(item_ix), window, cx))
                    }),
            )
            .when_some(self.footer, |this, footer| this.footer(footer(window, cx)))
            .refine_style(&self.style)
    }
}

/// One sidebar page of [`SettingGroup`]s.
#[derive(Clone)]
pub struct SettingPage {
    icon: Option<Icon>,
    default_open: bool,
    separator_before: bool,
    title: SharedString,
    description: Option<SharedString>,
    groups: Vec<SettingGroup>,
}

impl SettingPage {
    #[must_use]
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            icon: None,
            default_open: false,
            separator_before: false,
            title: title.into(),
            description: None,
            groups: Vec::new(),
        }
    }

    #[must_use]
    pub const fn separator_before(mut self) -> Self {
        self.separator_before = true;
        self
    }

    #[must_use]
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub const fn resettable(self, _resettable: bool) -> Self {
        self
    }

    #[must_use]
    pub fn group(mut self, group: SettingGroup) -> Self {
        self.groups.push(group);
        self
    }

    #[must_use]
    pub fn groups<I>(mut self, groups: I) -> Self
    where
        I: IntoIterator<Item = SettingGroup>,
    {
        self.groups.extend(groups);
        self
    }

    fn render(
        &self,
        group_indices: &[usize],
        query: &str,
        options: &RenderOptions,
        scroll_handle: &ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let page_ix = options.page_ix;
        let rendered_groups: Vec<AnyElement> = group_indices
            .iter()
            .map(|&group_ix| {
                div()
                    .w_full()
                    .px(theme::SCREEN_PAD.rems())
                    .debug_selector(move || format!("settings-group-{page_ix}-{group_ix}"))
                    .child(self.groups[group_ix].clone().py_4().render(
                        query,
                        &options.with_group_ix(group_ix),
                        window,
                        cx,
                    ))
                    .into_any_element()
            })
            .collect();

        v_flex()
            .id(("settings-page", page_ix))
            .debug_selector(move || format!("settings-page-{page_ix}"))
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .px(theme::SCREEN_PAD.rems())
                    .py_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_heading().child(self.title.clone())),
                    )
                    .when_some(self.description.clone(), |this, description| {
                        this.child(
                            Label::new(description)
                                .text_body()
                                .text_color(cx.theme().muted_foreground),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .child(
                        v_flex()
                            .id(("settings-page-scroll", page_ix))
                            .size_full()
                            .track_scroll(scroll_handle)
                            .overflow_y_scroll()
                            .pb_6()
                            .children(rendered_groups),
                    )
                    .vertical_scrollbar(scroll_handle),
            )
    }
}

/// Top-level Settings shell with searchable sidebar and scrollable content pane.
#[derive(IntoElement)]
pub struct Settings {
    id: ElementId,
    pages: Vec<SettingPage>,
    group_variant: GroupBoxVariant,
    size: ComponentSize,
    sidebar_width: Pixels,
    sidebar_size_range: std::ops::Range<Pixels>,
    default_selected_index: SelectIndex,
}

impl Settings {
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            pages: Vec::new(),
            group_variant: GroupBoxVariant::default(),
            size: ComponentSize::default(),
            sidebar_width: px(250.0),
            sidebar_size_range: px(180.0)..px(380.0),
            default_selected_index: SelectIndex::default(),
        }
    }

    #[must_use]
    pub fn sidebar_width(mut self, width: impl Into<Pixels>) -> Self {
        self.sidebar_width = width.into();
        self
    }

    #[must_use]
    pub fn page(mut self, page: SettingPage) -> Self {
        self.pages.push(page);
        self
    }

    #[must_use]
    pub const fn with_group_variant(mut self, variant: GroupBoxVariant) -> Self {
        self.group_variant = variant;
        self
    }

    #[must_use]
    pub const fn default_selected_index(mut self, index: SelectIndex) -> Self {
        self.default_selected_index = index;
        self
    }

    fn render_active_page(
        &self,
        state: &Entity<SettingsState>,
        filter: &SettingsFilter,
        query: &str,
        options: &RenderOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let (page_ix, scroll_handle, deferred_group, switched_page) = {
            let st = state.read(cx);
            (
                st.selected_index.page_ix,
                st.scroll_handle.clone(),
                st.deferred_scroll_group_ix,
                st.deferred_scroll_switched_page,
            )
        };
        if deferred_group.is_some() {
            state.update(cx, |st, _| {
                st.deferred_scroll_group_ix = None;
                st.deferred_scroll_switched_page = false;
            });
        }
        if let Some(page) = self.pages.get(page_ix)
            && !filter.groups[page_ix].is_empty()
        {
            if let Some(group_ix) = deferred_group
                && let Some(visible_ix) =
                    filter.groups[page_ix].iter().position(|&ix| ix == group_ix)
            {
                scroll_handle.scroll_to_top_of_item(visible_ix);
                if switched_page || scroll_handle.bounds().size.height == px(0.) {
                    let handle_for_fixup = scroll_handle.clone();
                    window.on_next_frame(move |window, _cx| {
                        if let (Some(first), Some(target)) = (
                            handle_for_fixup.bounds_for_item(0),
                            handle_for_fixup.bounds_for_item(visible_ix),
                        ) {
                            let desired_y = -(target.top() - first.top())
                                .clamp(px(0.), handle_for_fixup.max_offset().y);
                            if (handle_for_fixup.offset().y - desired_y).abs() > px(0.5) {
                                handle_for_fixup.set_offset(gpui::point(px(0.), desired_y));
                                window.refresh();
                            }
                        }
                    });
                }
            }
            return page
                .render(
                    &filter.groups[page_ix],
                    query,
                    &options.with_page_ix(page_ix),
                    &scroll_handle,
                    window,
                    cx,
                )
                .into_any_element();
        }
        v_flex()
            .debug_selector(|| "settings-empty-search".into())
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                Label::new(tr!("common.no_results"))
                    .text_body()
                    .text_color(cx.theme().muted_foreground),
            )
            .into_any_element()
    }

    fn render_sidebar_group_item(
        page_ix: usize,
        group_ix: usize,
        title: SharedString,
        is_active: bool,
        label_style: StyleRefinement,
        state: &Entity<SettingsState>,
    ) -> SidebarMenuItem {
        let state = state.clone();
        let item = SidebarMenuItem::new(title)
            .label_style(label_style)
            .active(is_active)
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| {
                    let switched_page = state.selected_index.page_ix != page_ix;
                    state.selected_index = SelectIndex {
                        page_ix,
                        group_ix: Some(group_ix),
                    };
                    if switched_page {
                        state.scroll_handle.set_offset(gpui::point(px(0.), px(0.)));
                    }
                    state.deferred_scroll_group_ix = Some(group_ix);
                    state.deferred_scroll_switched_page = switched_page;
                    cx.notify();
                });
            });
        #[cfg(test)]
        let item = item.suffix(move |_, _| {
            div()
                .size(px(1.))
                .debug_selector(move || format!("settings-nav-group-{page_ix}-{group_ix}"))
        });
        item
    }

    fn render_sidebar(
        &self,
        state: &Entity<SettingsState>,
        filter: &SettingsFilter,
        cx: &App,
    ) -> impl IntoElement {
        let selected_index = state.read(cx).selected_index;
        let search_input = state.read(cx).search_input.clone();
        let ellipsis_label = div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .style()
            .clone();

        let pal = theme::palette(cx);
        let mut rows = Vec::new();
        let mut separator_count = 0usize;

        for page_ix in filter.visible_pages() {
            let page = &self.pages[page_ix];
            if page.separator_before && !rows.is_empty() {
                rows.push(SettingsSidebarRow::Separator(separator_count));
                separator_count += 1;
            }
            let groups = &filter.groups[page_ix];
            let is_page_active = selected_index.page_ix == page_ix
                && (selected_index.group_ix.is_none() || groups.len() == 1);
            let page_item = SidebarMenuItem::new(page.title.clone())
                .label_style(ellipsis_label.clone())
                .click_to_open(true)
                .when_some(page.icon.clone(), SidebarMenuItem::icon)
                .default_open(page.default_open)
                .active(is_page_active)
                .on_click({
                    let state = state.clone();
                    move |_, _, cx| {
                        state.update(cx, |state, cx| {
                            state.selected_index = SelectIndex {
                                page_ix,
                                group_ix: None,
                            };
                            state.deferred_scroll_group_ix = None;
                            state.deferred_scroll_switched_page = false;
                            state.scroll_handle.set_offset(gpui::point(px(0.), px(0.)));
                            cx.notify();
                        });
                    }
                })
                .when(groups.len() > 1, |this| {
                    let group_label_style = ellipsis_label.clone();
                    this.children(
                        groups
                            .iter()
                            .copied()
                            .filter(|&ix| page.groups[ix].title.is_some())
                            .map(|group_ix| {
                                let is_active = selected_index.page_ix == page_ix
                                    && selected_index.group_ix == Some(group_ix);
                                let title = page.groups[group_ix].title.clone().unwrap_or_default();
                                Self::render_sidebar_group_item(
                                    page_ix,
                                    group_ix,
                                    title,
                                    is_active,
                                    group_label_style.clone(),
                                    state,
                                )
                            }),
                    )
                });
            #[cfg(test)]
            let page_item = page_item.suffix(move |_, _| {
                div()
                    .size(px(1.))
                    .debug_selector(move || format!("settings-nav-page-{page_ix}"))
            });
            rows.push(SettingsSidebarRow::Item(Box::new(page_item)));
        }

        Sidebar::new("settings-sidebar")
            .w(relative(1.))
            .border_0()
            .collapsible(false)
            .collapsed(false)
            .header(
                div()
                    .w_full()
                    .debug_selector(|| "settings-search-box".into())
                    .child(Input::new(&search_input).prefix(gpui_kit::component::IconName::Search)),
            )
            .child(SettingsSidebarMenu {
                collapsed: false,
                divider_color: pal.border,
                rows,
            })
    }
}

#[derive(Clone)]
enum SettingsSidebarRow {
    Item(Box<SidebarMenuItem>),
    Separator(usize),
}

#[derive(Clone)]
struct SettingsSidebarMenu {
    collapsed: bool,
    divider_color: gpui::Hsla,
    rows: Vec<SettingsSidebarRow>,
}

impl Collapsible for SettingsSidebarMenu {
    fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }
}

impl SidebarItem for SettingsSidebarMenu {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let id = id.into();
        let divider_color = self.divider_color;
        v_flex()
            .w_full()
            .gap_2()
            .children(self.rows.into_iter().enumerate().map(|(ix, row)| {
                match row {
                    SettingsSidebarRow::Item(item) => {
                        let row_id = SharedString::from(format!("{id}-{ix}"));
                        item.collapsed(self.collapsed)
                            .render(row_id, window, cx)
                            .into_any_element()
                    }
                    SettingsSidebarRow::Separator(sep_ix) => div()
                        .w_full()
                        .my_1()
                        .px_2()
                        .debug_selector(move || format!("settings-nav-separator-{sep_ix}"))
                        .child(div().w_full().h(px(1.)).bg(divider_color))
                        .into_any_element(),
                }
            }))
    }
}

impl Sizable for Settings {
    fn with_size(mut self, size: impl Into<ComponentSize>) -> Self {
        self.size = size.into();
        self
    }
}

struct SettingsFilter {
    groups: Vec<Vec<usize>>,
}

impl SettingsFilter {
    fn new(pages: &[SettingPage], query: &str, cx: &App) -> Self {
        Self {
            groups: pages
                .iter()
                .map(|page| {
                    let page_title_matches = !query.is_empty()
                        && page.title.to_lowercase().contains(&query.to_lowercase());
                    let effective = if page_title_matches { "" } else { query };
                    page.groups
                        .iter()
                        .enumerate()
                        .filter_map(|(ix, group)| group.is_match(effective, cx).then_some(ix))
                        .collect()
                })
                .collect(),
        }
    }

    fn visible_pages(&self) -> impl Iterator<Item = usize> + '_ {
        self.groups
            .iter()
            .enumerate()
            .filter_map(|(ix, groups)| (!groups.is_empty()).then_some(ix))
    }

    fn selected_index(&self, selected: SelectIndex) -> SelectIndex {
        let Some(page_ix) = self
            .visible_pages()
            .find(|&ix| ix == selected.page_ix)
            .or_else(|| self.visible_pages().next())
        else {
            return selected;
        };
        SelectIndex {
            page_ix,
            group_ix: selected
                .group_ix
                .filter(|ix| page_ix == selected.page_ix && self.groups[page_ix].contains(ix)),
        }
    }
}

struct SettingsState {
    selected_index: SelectIndex,
    deferred_scroll_group_ix: Option<usize>,
    deferred_scroll_switched_page: bool,
    search_input: Entity<InputState>,
    scroll_handle: ScrollHandle,
    last_locale: String,
    _search_sub: gpui::Subscription,
}

impl RenderOnce for Settings {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let placeholder = tr!("common.search_placeholder");
        let current_locale = rust_i18n::locale().to_string();
        let state = window.use_keyed_state(self.id.clone(), cx, |window, cx| {
            let search_input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder.clone())
                    .default_value("")
            });
            let search_sub = cx.subscribe(&search_input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            SettingsState {
                search_input,
                selected_index: self.default_selected_index,
                deferred_scroll_group_ix: self.default_selected_index.group_ix,
                deferred_scroll_switched_page: false,
                scroll_handle: ScrollHandle::new(),
                last_locale: current_locale.clone(),
                _search_sub: search_sub,
            }
        });

        let search_input = state.read(cx).search_input.clone();
        localize_placeholder(&search_input, placeholder, window, cx);

        let mut query = search_input.read(cx).value();
        let mut filter = SettingsFilter::new(&self.pages, &query, cx);

        // If the active locale changed while a search query from the previous
        // language was entered and no longer matches anything, clear the stale
        // filter instead of leaving the Settings screen blank.
        let locale_changed = state.read(cx).last_locale != current_locale;
        if locale_changed {
            if !query.is_empty() && filter.visible_pages().next().is_none() {
                search_input.update(cx, |input, cx| input.set_value("", window, cx));
                query = SharedString::default();
                filter = SettingsFilter::new(&self.pages, "", cx);
            }
            state.update(cx, |st, _| st.last_locale = current_locale);
        }

        let previous = state.read(cx).selected_index;
        let selected = filter.selected_index(previous);
        if selected != previous {
            state.update(cx, |st, _| {
                if st.selected_index.page_ix != selected.page_ix {
                    st.scroll_handle.set_offset(gpui::point(px(0.), px(0.)));
                }
                st.selected_index = selected;
            });
        }

        let options = RenderOptions::new()
            .with_size(self.size)
            .with_group_variant(self.group_variant);
        let sidebar_size_range = self.sidebar_size_range.clone();
        let sidebar = self.render_sidebar(&state, &filter, cx).into_any_element();

        let resizable_id = SharedString::from(format!(
            "{}-rem-{}",
            self.id,
            f32::from(window.rem_size()).to_bits()
        ));
        h_resizable(resizable_id)
            .child(
                resizable_panel()
                    .size(self.sidebar_width)
                    .size_range(sidebar_size_range)
                    .child(sidebar),
            )
            .child(resizable_panel().child(container_query(
                move |size: Size<Pixels>, window, cx| {
                    let options = options.with_layout(if size.width <= STACKED_LAYOUT_MAX_WIDTH {
                        Axis::Vertical
                    } else {
                        Axis::Horizontal
                    });
                    self.render_active_page(&state, &filter, &query, &options, window, cx)
                },
            )))
    }
}
