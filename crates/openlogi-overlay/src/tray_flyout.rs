//! Windows 11 Fluent 2 system tray flyout popup menu.
//!
//! Renders the personalized [`TrayFlyoutNode`] tree pushed by the agent over
//! IPC, supports in-card drill-down submenus with live height resizing, full
//! keyboard navigation (`ArrowUp`/`ArrowDown`, `Enter`, `ArrowLeft`/`Backspace`,
//! `Escape`), and automatic dismissal on blur or outside click.

use std::time::Duration;

use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, FocusHandle, Focusable,
    Hsla, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Point, Render,
    ScrollHandle, Size, StatefulInteractiveElement as _, Styled, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    prelude::FluentBuilder as _, px, svg,
};
use openlogi_ipc::{TrayFlyoutIcon, TrayFlyoutInvocation, TrayFlyoutNode};
use openlogi_ui::color::neutral;
use tokio::sync::mpsc;
use tracing::warn;

use crate::fluent;
use crate::ipc::OverlayCommand;
use crate::platform::TrayPlacement;

/// Window identity for the Fluent 2 tray flyout.
pub(crate) const TRAY_APP_ID: &str = "openlogi-tray-flyout";

/// Logical width of the Fluent 2 tray flyout card.
pub(crate) const WIDTH: f32 = 336.0;
const MAX_HEIGHT: f32 = 520.0;
const MIN_HEIGHT: f32 = 48.0;
const CARD_PADDING_Y: f32 = 4.0;
const CARD_PADDING_X: f32 = 4.0;
const ROW_HEIGHT: f32 = 32.0;
const ROW_SUBTITLE_HEIGHT: f32 = 44.0;
const HEADER_HEIGHT: f32 = 24.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const BACK_ROW_HEIGHT: f32 = 34.0;
const ROW_RADIUS: f32 = fluent::CONTROL_RADIUS;

const CHEVRON_RIGHT_ICON: &str = "action-icons/chevron-right.svg";
const CHEVRON_LEFT_ICON: &str = "action-icons/chevron-left.svg";

/// Resolve the embedded `action-icons/*.svg` path for a tray row icon.
#[must_use]
pub(crate) const fn flyout_icon_path(icon: TrayFlyoutIcon) -> &'static str {
    match icon {
        TrayFlyoutIcon::DeviceMouse | TrayFlyoutIcon::SmoothScroll => "action-icons/mouse.svg",
        TrayFlyoutIcon::DeviceKeyboard | TrayFlyoutIcon::Shortcut => "action-icons/keyboard.svg",
        TrayFlyoutIcon::DeviceGeneric => "action-icons/bolt.svg",
        TrayFlyoutIcon::Momentum => "action-icons/chevrons-down.svg",
        TrayFlyoutIcon::Dpi => "action-icons/gauge.svg",
        TrayFlyoutIcon::WheelMode
        | TrayFlyoutIcon::Refresh
        | TrayFlyoutIcon::UpdateAvailable => "action-icons/refresh-cw.svg",
        TrayFlyoutIcon::Profile => "action-icons/layers.svg",
        TrayFlyoutIcon::Flow => "action-icons/arrow-left-right.svg",
        TrayFlyoutIcon::AddDevice => "action-icons/square-plus.svg",
        TrayFlyoutIcon::AppWindow => "action-icons/monitor.svg",
        TrayFlyoutIcon::Settings => "action-icons/settings.svg",
        TrayFlyoutIcon::Popups => "action-icons/bell.svg",
        TrayFlyoutIcon::TrayMenu => "action-icons/layout-grid.svg",
        TrayFlyoutIcon::Terminal => "action-icons/terminal.svg",
        TrayFlyoutIcon::Quit => "action-icons/x.svg",
        TrayFlyoutIcon::Microphone => "action-icons/volume-2.svg",
        TrayFlyoutIcon::MicrophoneOff => "action-icons/volume-x.svg",
    }
}

/// Whether an item represents the highlighted call-to-action row (such as
/// `InstallUpdate`).
#[must_use]
pub(crate) const fn is_highlighted_item(
    icon: Option<TrayFlyoutIcon>,
    enabled: bool,
    destructive: bool,
) -> bool {
    enabled && !destructive && matches!(icon, Some(TrayFlyoutIcon::UpdateAvailable))
}

/// Compute the unclamped logical card height for `nodes`.
#[must_use]
pub(crate) fn raw_content_height(nodes: &[TrayFlyoutNode], has_back_header: bool) -> f32 {
    let mut height = CARD_PADDING_Y * 2.0 + 2.0;
    if has_back_header {
        height += BACK_ROW_HEIGHT + SEPARATOR_HEIGHT;
    }
    for node in nodes {
        height += match node {
            TrayFlyoutNode::Separator => SEPARATOR_HEIGHT,
            TrayFlyoutNode::SectionHeader { .. } => HEADER_HEIGHT,
            TrayFlyoutNode::Item { subtitle, .. } | TrayFlyoutNode::Submenu { subtitle, .. } => {
                if subtitle.is_some() {
                    ROW_SUBTITLE_HEIGHT
                } else {
                    ROW_HEIGHT
                }
            }
        };
    }
    height
}

/// Compute the logical card height for `nodes`, clamped to `[MIN_HEIGHT, MAX_HEIGHT]`.
#[must_use]
pub(crate) fn compute_height(nodes: &[TrayFlyoutNode], has_back_header: bool) -> f32 {
    raw_content_height(nodes, has_back_header).clamp(MIN_HEIGHT, MAX_HEIGHT)
}

fn flyout_window_size(card_height: f32) -> Size<Pixels> {
    fluent::with_shadow_inset(Size::new(px(WIDTH), px(card_height)))
}

fn destructive_color(dark: bool) -> Hsla {
    if let Some(hc) = fluent::high_contrast() {
        return Hsla {
            a: 1.0,
            ..hc.window_text
        };
    }
    Hsla {
        h: 4.0 / 360.0,
        s: 0.78,
        l: if dark { 0.68 } else { 0.45 },
        a: 1.0,
    }
}

fn accent_indicator_color(dark: bool) -> Hsla {
    fluent::accent_for(dark, 100)
}

struct SubmenuFrame {
    title: String,
    items: Vec<TrayFlyoutNode>,
    parent_focus: Option<usize>,
    parent_scroll: Point<Pixels>,
}

/// Fluent 2 tray flyout view with in-card submenu drill-down.
pub(crate) struct TrayFlyoutView {
    session_id: u64,
    dark_mode: bool,
    root_nodes: Vec<TrayFlyoutNode>,
    nav_stack: Vec<SubmenuFrame>,
    focus_index: Option<usize>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    commands: mpsc::UnboundedSender<OverlayCommand>,
    placement: Option<TrayPlacement>,
    was_active: bool,
    settled: bool,
    _activation: Subscription,
}

impl Drop for TrayFlyoutView {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.commands.send(OverlayCommand::TrayDismiss {
                session_id: self.session_id,
            });
        }
    }
}

impl Focusable for TrayFlyoutView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TrayFlyoutView {
    fn new(
        invocation: TrayFlyoutInvocation,
        commands: mpsc::UnboundedSender<OverlayCommand>,
        placement: Option<TrayPlacement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let was_active = window.is_window_active();
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.was_active = true;
            } else if this.was_active {
                this.dismiss(window, cx);
            }
        });
        Self {
            session_id: invocation.session_id,
            dark_mode: invocation.dark_mode,
            root_nodes: invocation.nodes,
            nav_stack: Vec::new(),
            focus_index: None,
            focus_handle,
            scroll_handle: ScrollHandle::new(),
            commands,
            placement,
            was_active,
            settled: false,
            _activation: activation,
        }
    }

    fn current_nodes(&self) -> &[TrayFlyoutNode] {
        self.nav_stack
            .last()
            .map_or(&self.root_nodes, |frame| &frame.items)
    }

    fn current_back_title(&self) -> Option<&str> {
        self.nav_stack.last().map(|frame| frame.title.as_str())
    }

    fn selectable_indices(&self) -> Vec<usize> {
        self.current_nodes()
            .iter()
            .enumerate()
            .filter_map(|(idx, node)| match node {
                TrayFlyoutNode::Item {
                    enabled: true,
                    action_id: Some(_),
                    ..
                }
                | TrayFlyoutNode::Submenu { .. } => Some(idx),
                TrayFlyoutNode::Item { .. }
                | TrayFlyoutNode::Separator
                | TrayFlyoutNode::SectionHeader { .. } => None,
            })
            .collect()
    }

    fn activate(&mut self, action_id: u32, window: &mut Window, _cx: &mut Context<Self>) {
        if self.settled {
            return;
        }
        self.settled = true;
        window.remove_window();
        #[cfg(target_os = "windows")]
        if let Some(p) = &self.placement {
            p.restore_prior_foreground();
        }
        let _ = self.commands.send(OverlayCommand::TrayActivate {
            session_id: self.session_id,
            action_id,
        });
    }

    fn dismiss(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        if self.settled {
            return;
        }
        self.settled = true;
        let _ = self.commands.send(OverlayCommand::TrayDismiss {
            session_id: self.session_id,
        });
        window.remove_window();
    }

    fn push_submenu(
        &mut self,
        title: String,
        items: Vec<TrayFlyoutNode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.nav_stack.push(SubmenuFrame {
            title,
            items,
            parent_focus: self.focus_index,
            parent_scroll: self.scroll_handle.offset(),
        });
        self.focus_index = None;
        self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        self.resize_to_current(window, cx);
        cx.notify();
    }

    fn pop_submenu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(frame) = self.nav_stack.pop() {
            self.focus_index = frame.parent_focus;
            self.resize_to_current(window, cx);
            self.scroll_handle.set_offset(frame.parent_scroll);
            cx.notify();
        }
    }

    fn resize_to_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let card_height = compute_height(self.current_nodes(), !self.nav_stack.is_empty());
        let window_height = card_height + 2.0 * fluent::STACK_INSET;
        if let Some(placement) = self.placement.as_mut()
            && placement.reposition_height(window, window_height).is_ok()
        {
            window.bounds_changed(cx);
        }
    }

    fn move_selection(&mut self, forward: bool) {
        let selectable = self.selectable_indices();
        if selectable.is_empty() {
            self.focus_index = None;
            return;
        }
        let next_pos = match self
            .focus_index
            .and_then(|cur| selectable.iter().position(|&idx| idx == cur))
        {
            Some(pos) if forward => (pos + 1) % selectable.len(),
            Some(pos) => (pos + selectable.len() - 1) % selectable.len(),
            None if forward => 0,
            None => selectable.len() - 1,
        };
        let target = selectable[next_pos];
        self.focus_index = Some(target);
        self.scroll_handle.scroll_to_item(target);
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss(window, cx),
            "down" => {
                self.move_selection(true);
                cx.notify();
            }
            "up" => {
                self.move_selection(false);
                cx.notify();
            }
            "left" | "backspace" => self.pop_submenu(window, cx),
            "right" => self.activate_focused(true, window, cx),
            "enter" | "space" => self.activate_focused(false, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn activate_focused(
        &mut self,
        submenu_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.focus_index else {
            return;
        };
        let Some(node) = self.current_nodes().get(index).cloned() else {
            return;
        };
        match node {
            TrayFlyoutNode::Submenu { title, items, .. } => {
                self.push_submenu(title, items, window, cx);
            }
            TrayFlyoutNode::Item {
                enabled: true,
                action_id: Some(action_id),
                ..
            } if !submenu_only => {
                self.activate(action_id, window, cx);
            }
            _ => {}
        }
    }

    fn render_back_header(&self, title: &str, cx: &mut Context<Self>) -> AnyElement {
        let dark = self.dark_mode;
        let hover_bg = fluent::row_hover_for(dark);
        let text_primary = fluent::text_primary_for(dark, 100);
        let divider = fluent::separator_for(dark);

        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .id("tray-flyout-back")
                    .h(px(BACK_ROW_HEIGHT))
                    .px(px(10.0))
                    .rounded(px(ROW_RADIUS))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover_bg))
                    .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                        if *hovered && this.focus_index.is_some() {
                            this.focus_index = None;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(|this, _, window, cx| this.pop_submenu(window, cx)))
                    .child(
                        svg()
                            .path(CHEVRON_LEFT_ICON)
                            .size(px(16.0))
                            .flex_none()
                            .text_color(text_primary),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(fluent::TITLE_WEIGHT)
                            .text_color(text_primary)
                            .child(title.to_owned()),
                    ),
            )
            .child(div().h(px(1.0)).my(px(4.0)).mx(px(8.0)).bg(divider))
            .into_any_element()
    }

    fn render_node(
        &self,
        index: usize,
        node: &TrayFlyoutNode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.dark_mode;
        match node {
            TrayFlyoutNode::Separator => div()
                .h(px(1.0))
                .my(px(4.0))
                .mx(px(8.0))
                .flex_none()
                .bg(fluent::separator_for(dark))
                .into_any_element(),
            TrayFlyoutNode::SectionHeader { title } => div()
                .h(px(HEADER_HEIGHT))
                .w_full()
                .min_w_0()
                .px(px(12.0))
                .flex()
                .items_center()
                .flex_none()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_weight(fluent::TITLE_WEIGHT)
                        .text_color(fluent::text_secondary_for(dark, 100))
                        .child(title.clone()),
                )
                .into_any_element(),
            TrayFlyoutNode::Item {
                title,
                subtitle,
                badge,
                icon,
                checked,
                enabled,
                destructive,
                action_id,
            } => self.render_item_row(
                index,
                ItemRowData {
                    title,
                    subtitle: subtitle.as_deref(),
                    badge: badge.as_deref(),
                    icon: *icon,
                    checked: *checked,
                    enabled: *enabled,
                    destructive: *destructive,
                    action_id: *action_id,
                },
                cx,
            ),
            TrayFlyoutNode::Submenu {
                title,
                subtitle,
                badge,
                icon,
                items,
            } => self.render_submenu_row(
                index,
                title,
                subtitle.as_deref(),
                badge.as_deref(),
                *icon,
                items,
                cx,
            ),
        }
    }

    fn render_item_row(
        &self,
        index: usize,
        row: ItemRowData<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.dark_mode;
        let hc = fluent::high_contrast();
        let hover_bg = fluent::row_hover_for(dark);
        let interactive = row.enabled && row.action_id.is_some();
        let focused = self.focus_index == Some(index) && interactive;
        let highlighted = is_highlighted_item(row.icon, row.enabled, row.destructive);
        let accent = accent_indicator_color(dark);
        let hc_selected_text = focused.then_some(hc).flatten().map(|palette| Hsla {
            a: 1.0,
            ..palette.highlight_text
        });
        let text_color = if let Some(hc_text) = hc_selected_text {
            hc_text
        } else if row.destructive {
            destructive_color(dark)
        } else if row.enabled {
            fluent::text_primary_for(dark, 100)
        } else {
            fluent::text_disabled_for(dark)
        };
        let secondary = if let Some(hc_text) = hc_selected_text {
            hc_text
        } else if !row.enabled {
            fluent::text_disabled_for(dark)
        } else {
            fluent::text_secondary_for(dark, 100)
        };
        let glyph_accent = hc_selected_text.unwrap_or(accent);
        let row_height = if row.subtitle.is_some() {
            ROW_SUBTITLE_HEIGHT
        } else {
            ROW_HEIGHT
        };
        let highlight_bg = if hc.is_some() {
            fluent::surface_for(dark, 100)
        } else {
            accent.alpha(if dark { 0.14 } else { 0.10 })
        };
        let highlight_border = if hc.is_some() {
            accent
        } else {
            accent.alpha(0.32)
        };
        let badge_border = if hc_selected_text.is_some() {
            glyph_accent
        } else {
            highlight_border
        };
        let action_id = row.action_id;

        div()
            .id(("tray-item", index))
            .h(px(row_height))
            .px(px(10.0))
            .rounded(px(ROW_RADIUS))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .flex_none()
            .when(highlighted && !focused, |el| {
                el.bg(highlight_bg).border_1().border_color(highlight_border)
            })
            .when(focused, |el| el.bg(hover_bg))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        if *hovered && this.focus_index != Some(index) {
                            this.focus_index = Some(index);
                            cx.notify();
                        }
                    }))
                    .when_some(action_id, |el, id| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.activate(id, window, cx);
                        }))
                    })
            })
            .child(leading_slot(
                row.icon,
                row.checked || highlighted,
                text_color,
                glyph_accent,
            ))
            .child(row_labels(row.title, row.subtitle, text_color, secondary))
            .when_some(row.badge, |el, badge| {
                el.child(render_item_badge(
                    badge,
                    highlighted,
                    row.checked,
                    glyph_accent,
                    secondary,
                    badge_border,
                ))
            })
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "submenu row presentation carries title, subtitle, badge, icon, and child nodes"
    )]
    fn render_submenu_row(
        &self,
        index: usize,
        title: &str,
        subtitle: Option<&str>,
        badge: Option<&str>,
        icon: Option<TrayFlyoutIcon>,
        items: &[TrayFlyoutNode],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.dark_mode;
        let hc = fluent::high_contrast();
        let hover_bg = fluent::row_hover_for(dark);
        let focused = self.focus_index == Some(index);
        let hc_selected_text = focused.then_some(hc).flatten().map(|palette| Hsla {
            a: 1.0,
            ..palette.highlight_text
        });
        let text_primary = hc_selected_text.unwrap_or_else(|| fluent::text_primary_for(dark, 100));
        let secondary = hc_selected_text.unwrap_or_else(|| fluent::text_secondary_for(dark, 100));
        let row_height = if subtitle.is_some() {
            ROW_SUBTITLE_HEIGHT
        } else {
            ROW_HEIGHT
        };
        let next_title = title.to_owned();
        let next_items = items.to_vec();

        div()
            .id(("tray-submenu", index))
            .h(px(row_height))
            .px(px(10.0))
            .rounded(px(ROW_RADIUS))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .flex_none()
            .cursor_pointer()
            .when(focused, |el| el.bg(hover_bg))
            .hover(move |style| style.bg(hover_bg))
            .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                if *hovered && this.focus_index != Some(index) {
                    this.focus_index = Some(index);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.push_submenu(next_title.clone(), next_items.clone(), window, cx);
            }))
            .child(leading_slot(
                icon,
                false,
                text_primary,
                hc_selected_text.unwrap_or_else(|| accent_indicator_color(dark)),
            ))
            .child(row_labels(title, subtitle, text_primary, secondary))
            .when_some(badge, |el, badge| {
                el.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_weight(fluent::BODY_WEIGHT)
                        .text_color(secondary)
                        .child(badge.to_owned()),
                )
            })
            .child(
                svg()
                    .path(CHEVRON_RIGHT_ICON)
                    .size(px(14.0))
                    .flex_none()
                    .text_color(secondary),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
struct ItemRowData<'a> {
    title: &'a str,
    subtitle: Option<&'a str>,
    badge: Option<&'a str>,
    icon: Option<TrayFlyoutIcon>,
    checked: bool,
    enabled: bool,
    destructive: bool,
    action_id: Option<u32>,
}

fn render_item_badge(
    badge: &str,
    highlighted: bool,
    checked: bool,
    accent: Hsla,
    secondary: Hsla,
    border_color: Hsla,
) -> AnyElement {
    div()
        .flex_none()
        .when(highlighted, |b| {
            b.px(px(6.0))
                .py(px(1.0))
                .rounded(px(ROW_RADIUS))
                .border_1()
                .border_color(border_color)
                .font_weight(fluent::TITLE_WEIGHT)
        })
        .when(!highlighted, |b| b.font_weight(fluent::BODY_WEIGHT))
        .text_xs()
        .text_color(if highlighted || checked {
            accent
        } else {
            secondary
        })
        .child(badge.to_owned())
        .into_any_element()
}

fn leading_slot(
    icon: Option<TrayFlyoutIcon>,
    checked: bool,
    glyph_color: Hsla,
    accent: Hsla,
) -> AnyElement {
    let slot = div()
        .w(px(16.0))
        .h(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_none();
    if let Some(icon) = icon {
        let color = if checked { accent } else { glyph_color };
        slot.child(
            svg()
                .path(flyout_icon_path(icon))
                .size(px(16.0))
                .text_color(color),
        )
        .into_any_element()
    } else if checked {
        slot.child(div().size(px(6.0)).rounded_full().bg(accent))
            .into_any_element()
    } else {
        slot.into_any_element()
    }
}

fn row_labels(title: &str, subtitle: Option<&str>, primary: Hsla, secondary: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(fluent::BODY_WEIGHT)
                .text_color(primary)
                .child(title.to_owned()),
        )
        .when_some(subtitle, |col, subtitle| {
            col.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_weight(fluent::BODY_WEIGHT)
                    .text_color(secondary)
                    .child(subtitle.to_owned()),
            )
        })
        .into_any_element()
}

impl Render for TrayFlyoutView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.dark_mode;
        let has_back = !self.nav_stack.is_empty();
        let content_h = raw_content_height(self.current_nodes(), has_back);
        let visible_card_h = (window.viewport_size().height.as_f32() - 2.0 * fluent::STACK_INSET)
            .max(MIN_HEIGHT);
        let chrome_overhead = CARD_PADDING_Y * 2.0
            + 2.0
            + if has_back {
                BACK_ROW_HEIGHT + SEPARATOR_HEIGHT
            } else {
                0.0
            };
        let list_content_h = (content_h - chrome_overhead).max(1.0);
        let list_viewport_h = (visible_card_h - chrome_overhead).max(1.0);
        let scroll_range = (list_content_h - list_viewport_h).max(0.0);
        let scrollable = content_h > MAX_HEIGHT || scroll_range > 1.0;
        let scroll_thumb = scrollable.then(|| {
            let thumb_h = ((list_viewport_h / list_content_h) * list_viewport_h)
                .clamp(24.0, list_viewport_h);
            let scrolled = (-self.scroll_handle.offset().y.as_f32()).clamp(0.0, scroll_range);
            let thumb_y = if scroll_range > 0.0 {
                (scrolled / scroll_range) * (list_viewport_h - thumb_h)
            } else {
                0.0
            };
            let thumb_color = fluent::high_contrast().map_or_else(
                || {
                    if dark {
                        neutral(1.0, 0.30)
                    } else {
                        neutral(0.0, 0.26)
                    }
                },
                |hc| Hsla {
                    a: 1.0,
                    ..hc.window_text
                },
            );
            (thumb_y, thumb_h, thumb_color)
        });

        let back_header = self
            .current_back_title()
            .map(|title| self.render_back_header(title, cx));
        let rows: Vec<AnyElement> = self
            .current_nodes()
            .iter()
            .enumerate()
            .map(|(idx, node)| self.render_node(idx, node, cx))
            .collect();

        div().size_full().p(px(fluent::STACK_INSET)).child(
            fluent::apply_overlay_font(div())
                .id("tray-flyout-root")
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::handle_key_down))
                .size_full()
                .flex()
                .flex_col()
                .py(px(CARD_PADDING_Y))
                .px(px(CARD_PADDING_X))
                .rounded(px(fluent::OVERLAY_RADIUS))
                .bg(fluent::surface_for(dark, 96))
                .border_1()
                .border_color(fluent::border_for(dark, 100))
                .shadow(fluent::card_shadow(dark))
                .text_color(fluent::text_primary_for(dark, 100))
                .children(back_header)
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .id("tray-flyout-scroll")
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .when(scrollable, |el| el.pr(px(6.0)))
                                .track_scroll(&self.scroll_handle)
                                .overflow_y_scroll()
                                .children(rows),
                        )
                        .when_some(scroll_thumb, |container, (thumb_y, thumb_h, color)| {
                            container.child(
                                div()
                                    .debug_selector(|| "tray-flyout-scroll-indicator".into())
                                    .absolute()
                                    .right(px(1.0))
                                    .top(px(thumb_y))
                                    .w(px(3.0))
                                    .h(px(thumb_h))
                                    .rounded(px(1.5))
                                    .bg(color),
                            )
                        }),
                ),
        )
    }
}

/// Localized OS window title for the tray flyout popup window.
pub(crate) fn window_title() -> String {
    rust_i18n::t!("overlay.tray_flyout_window_title").into_owned()
}

/// Close any open tray flyout windows silently (marking them settled so no
/// redundant `TrayDismiss` is sent back to the agent).
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<TrayFlyoutView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<TrayFlyoutView>)
        .collect();
    for handle in open {
        let _ = handle.update(cx, |view, window, _| {
            view.settled = true;
            window.remove_window();
        });
    }
}

/// Show `invocation` as a Fluent 2 tray flyout, or close any open flyout when
/// `None`.
pub(crate) fn present(
    cx: &mut App,
    invocation: Option<TrayFlyoutInvocation>,
    commands: mpsc::UnboundedSender<OverlayCommand>,
) {
    close_open(cx);
    let Some(invocation) = invocation else {
        return;
    };
    let title = window_title();
    let height = compute_height(&invocation.nodes, false);
    let initial_size = flyout_window_size(height);

    if cfg!(test) {
        let options = test_window_options(cx, initial_size);
        let _ = cx.open_window(options, |window, cx| {
            window.set_window_title(&title);
            cx.new(|cx| TrayFlyoutView::new(invocation, commands, None, window, cx))
        });
        return;
    }

    let placement = match TrayPlacement::capture(
        cx,
        invocation.anchor_x,
        invocation.anchor_y,
        initial_size,
        fluent::STACK_INSET,
    ) {
            Ok(placement) => placement,
            Err(error) => {
                warn!(%error, "could not locate tray flyout display");
                let _ = commands.send(OverlayCommand::TrayDismiss {
                    session_id: invocation.session_id,
                });
                return;
            }
        };
    let session_id = invocation.session_id;
    let options = placement.window_options();
    let handle = match cx.open_window(options, |window, cx| {
        window.set_window_title(&title);
        cx.new(|cx| TrayFlyoutView::new(invocation, commands.clone(), Some(placement), window, cx))
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open tray flyout window");
            let _ = commands.send(OverlayCommand::TrayDismiss { session_id });
            return;
        }
    };
    let placed = handle
        .update(cx, |view, window, cx| {
            view.placement
                .as_mut()
                .map_or(Ok(()), |p| p.show(window))
                .map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position tray flyout window");
        let _ = handle.update(cx, |view, window, _| {
            view.settled = true;
            window.remove_window();
        });
        let _ = commands.send(OverlayCommand::TrayDismiss { session_id });
        return;
    }
    spawn_outside_click_watcher(cx, handle, session_id);
}

fn spawn_outside_click_watcher(
    cx: &mut App,
    handle: WindowHandle<TrayFlyoutView>,
    session_id: u64,
) {
    cx.spawn(async move |cx| {
        // Brief grace period so the tray click that opened the flyout has released.
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;
        #[cfg(target_os = "windows")]
        TrayPlacement::clear_mouse_press_latches();
        let still_open = cx.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    if view.session_id != session_id || view.settled {
                        return false;
                    }
                    // Arm deactivation dismissal even if Windows foreground lock
                    // refused SetForegroundWindow during initial show.
                    view.was_active = true;
                    true
                })
                .unwrap_or(false)
        });
        if !still_open {
            return;
        }
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(60))
                .await;
            let keep_watching = cx.update(|cx| {
                handle
                    .update(cx, |view, window, cx| {
                        if view.session_id != session_id || view.settled {
                            return false;
                        }
                        if TrayPlacement::is_outside_click_pressed(window) {
                            view.dismiss(window, cx);
                            return false;
                        }
                        true
                    })
                    .unwrap_or(false)
            });
            if !keep_watching {
                break;
            }
        }
    })
    .detach();
}

fn test_window_options(cx: &mut App, size: Size<gpui::Pixels>) -> WindowOptions {
    let bounds = Bounds::centered(None, size, cx);
    WindowOptions {
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(TRAY_APP_ID.to_owned()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tray_flyout_icon_resolves_to_an_embedded_svg() {
        const ALL: [TrayFlyoutIcon; 21] = [
            TrayFlyoutIcon::DeviceMouse,
            TrayFlyoutIcon::DeviceKeyboard,
            TrayFlyoutIcon::DeviceGeneric,
            TrayFlyoutIcon::SmoothScroll,
            TrayFlyoutIcon::Momentum,
            TrayFlyoutIcon::Dpi,
            TrayFlyoutIcon::WheelMode,
            TrayFlyoutIcon::Profile,
            TrayFlyoutIcon::Flow,
            TrayFlyoutIcon::AddDevice,
            TrayFlyoutIcon::AppWindow,
            TrayFlyoutIcon::Settings,
            TrayFlyoutIcon::Popups,
            TrayFlyoutIcon::TrayMenu,
            TrayFlyoutIcon::Refresh,
            TrayFlyoutIcon::Terminal,
            TrayFlyoutIcon::Shortcut,
            TrayFlyoutIcon::Quit,
            TrayFlyoutIcon::Microphone,
            TrayFlyoutIcon::MicrophoneOff,
            TrayFlyoutIcon::UpdateAvailable,
        ];
        for icon in ALL {
            let path = flyout_icon_path(icon);
            assert!(
                openlogi_ui::action_icons::embedded_icon(path).is_some(),
                "missing embedded icon for {icon:?} at {path}"
            );
        }
        assert!(openlogi_ui::action_icons::embedded_icon(CHEVRON_RIGHT_ICON).is_some());
        assert!(openlogi_ui::action_icons::embedded_icon(CHEVRON_LEFT_ICON).is_some());
    }

    #[test]
    fn compute_height_clamps_and_accounts_for_back_header() {
        let empty = compute_height(&[], false);
        assert!((empty - MIN_HEIGHT).abs() < f32::EPSILON);

        let nodes = vec![
            TrayFlyoutNode::Item {
                title: "Smooth scrolling".to_owned(),
                subtitle: None,
                badge: Some("On".to_owned()),
                icon: Some(TrayFlyoutIcon::SmoothScroll),
                checked: true,
                enabled: true,
                destructive: false,
                action_id: Some(0),
            },
            TrayFlyoutNode::Separator,
            TrayFlyoutNode::Item {
                title: "Quit".to_owned(),
                subtitle: None,
                badge: None,
                icon: Some(TrayFlyoutIcon::Quit),
                checked: false,
                enabled: true,
                destructive: true,
                action_id: Some(1),
            },
        ];
        let root_h = compute_height(&nodes, false);
        let sub_h = compute_height(&nodes, true);
        assert!(sub_h > root_h);

        let tall = vec![
            TrayFlyoutNode::Item {
                title: "Row".to_owned(),
                subtitle: Some("Detail".to_owned()),
                badge: None,
                icon: None,
                checked: false,
                enabled: true,
                destructive: false,
                action_id: None,
            };
            30
        ];
        assert!((compute_height(&tall, false) - MAX_HEIGHT).abs() < f32::EPSILON);
    }

    #[gpui::test]
    fn tray_flyout_opens_and_closes_without_spurious_dismiss(cx: &mut gpui::TestAppContext) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let invocation = TrayFlyoutInvocation {
            session_id: 42,
            anchor_x: 1800,
            anchor_y: 1050,
            dark_mode: true,
            nodes: vec![TrayFlyoutNode::Item {
                title: "Settings".to_owned(),
                subtitle: None,
                badge: None,
                icon: Some(TrayFlyoutIcon::Settings),
                checked: false,
                enabled: true,
                destructive: false,
                action_id: Some(0),
            }],
            language: None,
        };

        cx.update(|cx| present(cx, Some(invocation), tx.clone()));
        let count = cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<TrayFlyoutView>)
                .count()
        });
        assert_eq!(count, 1);

        cx.update(|cx| present(cx, None, tx));
        cx.run_until_parked();
        let count_after = cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<TrayFlyoutView>)
                .count()
        });
        assert_eq!(count_after, 0);
        assert!(
            rx.try_recv().is_err(),
            "agent-driven close sends no TrayDismiss"
        );
    }

    #[gpui::test]
    fn submenu_navigation_restores_parent_focus_index(cx: &mut gpui::TestAppContext) {
        let (tx, _rx) = mpsc::unbounded_channel();
        let invocation = TrayFlyoutInvocation {
            session_id: 99,
            anchor_x: 900,
            anchor_y: 600,
            dark_mode: true,
            nodes: vec![
                TrayFlyoutNode::SectionHeader {
                    title: "Devices".to_owned(),
                },
                TrayFlyoutNode::Submenu {
                    title: "MX Master 3S".to_owned(),
                    subtitle: None,
                    badge: None,
                    icon: Some(TrayFlyoutIcon::DeviceMouse),
                    items: vec![TrayFlyoutNode::Item {
                        title: "1600 DPI".to_owned(),
                        subtitle: None,
                        badge: None,
                        icon: None,
                        checked: true,
                        enabled: true,
                        destructive: false,
                        action_id: Some(0),
                    }],
                },
            ],
            language: None,
        };

        cx.update(|cx| present(cx, Some(invocation), tx));
        let handle = cx.update(|cx| {
            cx.windows()
                .iter()
                .find_map(AnyWindowHandle::downcast::<TrayFlyoutView>)
        });
        let Some(handle) = handle else {
            panic!("expected open TrayFlyoutView window");
        };

        let _ = cx.update(|cx| {
            handle.update(cx, |view, window, cx| {
                view.move_selection(true);
                assert_eq!(view.focus_index, Some(1));
                view.activate_focused(true, window, cx);
                assert_eq!(view.nav_stack.len(), 1);
                assert_eq!(view.focus_index, None);
                view.move_selection(true);
                assert_eq!(view.focus_index, Some(0));
                view.pop_submenu(window, cx);
                assert!(view.nav_stack.is_empty());
                assert_eq!(view.focus_index, Some(1));
            })
        });
    }

    #[test]
    fn update_available_item_is_highlighted_and_flyout_width_accommodates_german_labels() {
        assert_eq!(WIDTH, 336.0);
        assert!(is_highlighted_item(
            Some(TrayFlyoutIcon::UpdateAvailable),
            true,
            false
        ));
        assert!(!is_highlighted_item(
            Some(TrayFlyoutIcon::Refresh),
            true,
            false
        ));
        assert!(!is_highlighted_item(
            Some(TrayFlyoutIcon::UpdateAvailable),
            false,
            false
        ));
        assert!(!is_highlighted_item(
            Some(TrayFlyoutIcon::UpdateAvailable),
            true,
            true
        ));
    }

    #[gpui::test]
    fn non_interactive_items_without_action_id_are_skipped_by_keyboard_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, _rx) = mpsc::unbounded_channel();
        let invocation = TrayFlyoutInvocation {
            session_id: 101,
            anchor_x: 900,
            anchor_y: 600,
            dark_mode: true,
            nodes: vec![
                TrayFlyoutNode::Item {
                    title: "Read-only info".to_owned(),
                    subtitle: None,
                    badge: None,
                    icon: None,
                    checked: false,
                    enabled: true,
                    destructive: false,
                    action_id: None,
                },
                TrayFlyoutNode::Item {
                    title: "Disabled".to_owned(),
                    subtitle: None,
                    badge: None,
                    icon: None,
                    checked: false,
                    enabled: false,
                    destructive: false,
                    action_id: Some(1),
                },
                TrayFlyoutNode::Item {
                    title: "Settings".to_owned(),
                    subtitle: None,
                    badge: None,
                    icon: Some(TrayFlyoutIcon::Settings),
                    checked: false,
                    enabled: true,
                    destructive: false,
                    action_id: Some(2),
                },
            ],
            language: None,
        };
        cx.update(|cx| present(cx, Some(invocation), tx));
        let handle = cx
            .update(|cx| {
                cx.windows()
                    .iter()
                    .find_map(AnyWindowHandle::downcast::<TrayFlyoutView>)
            })
            .expect("expected open TrayFlyoutView window");
        let _ = cx.update(|cx| {
            handle.update(cx, |view, _, _| {
                assert_eq!(view.selectable_indices(), vec![2]);
            })
        });
    }
}
