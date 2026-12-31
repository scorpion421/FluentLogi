//! Interactive Visual Hardware Layout Studio for the Mouse (`Buttons`) tab.
//!
//! Lets power users import custom PNG/WebP hardware images, drag button anchor
//! dots onto the render with magnetic Smart Guides and optional grid snapping,
//! draw leader lines from callout cards directly onto buttons, move/re-side or
//! pin callout cards with equal-spacing snapping, adjust leader elbows, undo/redo,
//! save atomically to `data/custom_hardware/`, and reset per-control or per-device.

use std::path::PathBuf;

use gpui::{
    App, Bounds, Context, Entity, FontWeight, InteractiveElement as _, KeyDownEvent, Modifiers,
    MouseButton, ParentElement as _, PathPromptOptions, Pixels, Point, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};

use super::hotspots::{Hotspot, MouseControlId};
use super::leader_lines::{self, Label, Side};
use super::view::MouseModelView;
use crate::services::assets::sync::{AssetCommand, AssetControl};
use crate::services::custom_hardware::{
    self, CustomHardwareLayout, CustomImageSlot, CustomMouseSide, HardwareScope,
    encode_mouse_control, model_scope_slug, unit_scope_slug,
};
use crate::ui::components::{Pill, Toggle, control_button};
use crate::ui::layout_studio::{
    StudioHistory, StudioOverlayState, StudioSnapConfig, snap_anchor_point, snap_rail_offset,
};
use crate::ui::theme::{self, Palette, Typography as _};

/// Cached stage geometry captured from the most recent frame so window-absolute
/// pointer coordinates map accurately into normalized mouse-render fractions.
#[derive(Clone, Copy, Debug)]
pub(super) struct MouseStudioGeometry {
    pub(super) canvas_bounds: Bounds<Pixels>,
    pub(super) mouse_top: f32,
    pub(super) mouse_left: f32,
    pub(super) mouse_w: f32,
    pub(super) mouse_h: f32,
    pub(super) card_edge_inset: f32,
}

impl MouseStudioGeometry {
    /// Convert window coordinates into `(x_frac, y_frac)` relative to the mouse render.
    pub(super) fn window_to_image_frac(self, pos: Point<Pixels>) -> (f32, f32) {
        let img_origin_x = f32::from(self.canvas_bounds.origin.x) + self.mouse_left;
        let img_origin_y = f32::from(self.canvas_bounds.origin.y) + self.mouse_top;
        let xf = (f32::from(pos.x) - img_origin_x) / self.mouse_w.max(1.0);
        let yf = (f32::from(pos.y) - img_origin_y) / self.mouse_h.max(1.0);
        (xf, yf)
    }

    /// Convert window coordinates into mouse-band-local pixels (`(0,0)` at band top-left).
    pub(super) fn window_to_band_px(self, pos: Point<Pixels>) -> (f32, f32) {
        let bx = f32::from(pos.x) - f32::from(self.canvas_bounds.origin.x);
        let by = f32::from(pos.y) - f32::from(self.canvas_bounds.origin.y) - self.mouse_top;
        (bx, by)
    }
}

/// Active pointer drag gesture inside the Mouse Layout Studio.
#[derive(Clone, Debug)]
pub(super) enum MouseStudioDrag {
    Anchor {
        control: MouseControlId,
    },
    DrawLine {
        control: MouseControlId,
        side: Side,
        label_y: f32,
        cursor_mouse_px: (f32, f32),
    },
    Card {
        control: MouseControlId,
    },
    Elbow {
        control: MouseControlId,
    },
}

/// Full mutable state of an open Mouse Layout Studio editing session.
pub(super) struct MouseStudioState {
    pub(super) scope: HardwareScope,
    pub(super) model_slug: String,
    pub(super) unit_slug: Option<String>,
    pub(super) display_name: String,
    pub(super) draft: CustomHardwareLayout,
    pub(super) history: StudioHistory<CustomHardwareLayout>,
    pub(super) snap: StudioSnapConfig,
    pub(super) selected: Option<MouseControlId>,
    pub(super) drag: Option<MouseStudioDrag>,
    /// When armed via the inspector's "Place on image" button, clicking anywhere
    /// on the mouse render drops the control's anchor there immediately.
    pub(super) place_armed: Option<MouseControlId>,
    pub(super) guide_x: Option<f32>,
    pub(super) guide_y: Option<f32>,
    pub(super) geometry: Option<MouseStudioGeometry>,
    pub(super) last_hotspots: Vec<Hotspot>,
    pub(super) last_labels: Vec<Label>,
    pub(super) status_notice: Option<SharedString>,
    pub(super) dirty: bool,
    /// Optional root override used by hermetic unit/GPUI tests.
    pub(super) root_override: Option<PathBuf>,
}

impl MouseStudioState {
    pub(super) fn open(
        depot_or_model: &str,
        config_key: Option<&str>,
        display_name: String,
        active_scope_slug: Option<&str>,
        active_layout: Option<&CustomHardwareLayout>,
    ) -> Self {
        let model_slug = model_scope_slug(depot_or_model);
        let unit_slug = config_key.map(unit_scope_slug);
        let scope = if active_scope_slug.is_some_and(|s| s.starts_with("unit_"))
            && let Some(key) = config_key
        {
            HardwareScope::Unit(key.to_owned())
        } else {
            HardwareScope::Model(depot_or_model.to_owned())
        };
        let mut draft = active_layout.cloned().unwrap_or_default();
        if draft.display_name.is_none() {
            draft.display_name = Some(display_name.clone());
        }
        Self {
            scope,
            model_slug,
            unit_slug,
            display_name,
            draft,
            history: StudioHistory::default(),
            snap: StudioSnapConfig::default(),
            selected: None,
            drag: None,
            place_armed: None,
            guide_x: None,
            guide_y: None,
            geometry: None,
            last_hotspots: Vec::new(),
            last_labels: Vec::new(),
            status_notice: None,
            dirty: false,
            root_override: None,
        }
    }

    pub(super) fn active_slug(&self) -> String {
        self.scope.slug()
    }

    pub(super) fn resolved_root(&self) -> anyhow::Result<PathBuf> {
        if let Some(root) = &self.root_override {
            return Ok(root.clone());
        }
        custom_hardware::custom_hardware_root()
    }

    pub(super) fn push_undo(&mut self) {
        self.history.push(self.draft.clone());
        self.dirty = true;
    }

    pub(super) fn overlay_state(&self) -> StudioOverlayState {
        let rubber_band = match (&self.drag, self.geometry) {
            (
                Some(MouseStudioDrag::DrawLine {
                    side,
                    label_y,
                    cursor_mouse_px,
                    ..
                }),
                Some(geom),
            ) => {
                let pts = leader_lines::route(
                    *cursor_mouse_px,
                    *side,
                    *label_y,
                    geom.mouse_w,
                    geom.card_edge_inset,
                );
                // Convert mouse-local points to canvas-band-local points.
                Some(
                    pts.into_iter()
                        .map(|(x, y)| (geom.mouse_left + x, y))
                        .collect(),
                )
            }
            _ => None,
        };
        StudioOverlayState {
            show_grid: self.snap.show_grid,
            guide_x: self.guide_x,
            guide_y: self.guide_y,
            rubber_band,
        }
    }

    pub(super) fn peer_fractions(&self, exclude: MouseControlId) -> Vec<(f32, f32)> {
        let Some(geom) = self.geometry else {
            return Vec::new();
        };
        self.last_hotspots
            .iter()
            .filter(|h| h.id != exclude)
            .map(|h| {
                let (cx, cy) = h.center();
                (cx / geom.mouse_w.max(1.0), cy / geom.mouse_h.max(1.0))
            })
            .collect()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "handles all four interactive Studio drag modes in one state transition"
    )]
    pub(super) fn update_drag(&mut self, pos: Point<Pixels>, modifiers: Modifiers) -> bool {
        let Some(geom) = self.geometry else {
            return false;
        };
        let Some(drag) = self.drag.clone() else {
            return false;
        };
        match drag {
            MouseStudioDrag::Anchor { control } => {
                let (raw_x, raw_y) = geom.window_to_image_frac(pos);
                let peers = self.peer_fractions(control);
                let snapped = snap_anchor_point(
                    raw_x,
                    raw_y,
                    &peers,
                    geom.mouse_w,
                    geom.mouse_h,
                    self.snap,
                    modifiers.shift,
                );
                self.guide_x = snapped.guide_x;
                self.guide_y = snapped.guide_y;
                let entry = self
                    .draft
                    .mouse_controls
                    .entry(encode_mouse_control(control))
                    .or_default();
                entry.x_frac = Some(snapped.x_frac);
                entry.y_frac = Some(snapped.y_frac);
                entry.elbow_x_frac = None;
                entry.hidden = false;
                self.dirty = true;
                true
            }
            MouseStudioDrag::DrawLine {
                control,
                side,
                label_y,
                ..
            } => {
                let (raw_x, raw_y) = geom.window_to_image_frac(pos);
                let peers = self.peer_fractions(control);
                let snapped = snap_anchor_point(
                    raw_x,
                    raw_y,
                    &peers,
                    geom.mouse_w,
                    geom.mouse_h,
                    self.snap,
                    modifiers.shift,
                );
                self.guide_x = snapped.guide_x;
                self.guide_y = snapped.guide_y;
                self.drag = Some(MouseStudioDrag::DrawLine {
                    control,
                    side,
                    label_y,
                    cursor_mouse_px: (snapped.x_frac * geom.mouse_w, snapped.y_frac * geom.mouse_h),
                });
                true
            }
            MouseStudioDrag::Card { control } => {
                let (bx, by) = geom.window_to_band_px(pos);
                let center_x = geom.mouse_left + geom.mouse_w * 0.5;
                let next_side = if bx < center_x {
                    Side::Left
                } else {
                    Side::Right
                };
                let neighbor_ys: Vec<f32> = self
                    .last_labels
                    .iter()
                    .filter(|l| l.id != control && l.side == next_side)
                    .map(|l| l.y)
                    .collect();
                let (snapped_y, _guide) =
                    snap_rail_offset(by, &neighbor_ys, self.snap, modifiers.shift);
                let entry = self
                    .draft
                    .mouse_controls
                    .entry(encode_mouse_control(control))
                    .or_default();
                entry.side = Some(match next_side {
                    Side::Left => CustomMouseSide::Left,
                    Side::Right => CustomMouseSide::Right,
                });
                entry.card_y_frac = Some((snapped_y / geom.mouse_h.max(1.0)).clamp(-0.25, 1.25));
                self.drag = Some(MouseStudioDrag::Card { control });
                self.dirty = true;
                true
            }
            MouseStudioDrag::Elbow { control } => {
                let (raw_x, _) = geom.window_to_image_frac(pos);
                let snapped_x = if !modifiers.shift && self.snap.show_grid {
                    (raw_x / 0.01).round() * 0.01
                } else {
                    raw_x
                }
                .clamp(-0.20, 1.20);
                let entry = self
                    .draft
                    .mouse_controls
                    .entry(encode_mouse_control(control))
                    .or_default();
                entry.elbow_x_frac = Some(snapped_x);
                self.dirty = true;
                true
            }
        }
    }

    pub(super) fn finish_drag(&mut self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        self.guide_x = None;
        self.guide_y = None;
        if let MouseStudioDrag::DrawLine {
            control,
            cursor_mouse_px,
            ..
        } = drag
            && let Some(geom) = self.geometry
        {
            self.push_undo();
            let entry = self
                .draft
                .mouse_controls
                .entry(encode_mouse_control(control))
                .or_default();
            entry.x_frac = Some((cursor_mouse_px.0 / geom.mouse_w.max(1.0)).clamp(0.01, 0.99));
            entry.y_frac = Some((cursor_mouse_px.1 / geom.mouse_h.max(1.0)).clamp(0.01, 0.99));
            entry.elbow_x_frac = None;
            entry.hidden = false;
            self.selected = Some(control);
            self.dirty = true;
        }
        true
    }

    pub(super) fn handle_key_down(&mut self, event: &KeyDownEvent) -> bool {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if (mods.control || mods.platform) && key.eq_ignore_ascii_case("z") {
            if mods.shift {
                if let Some(next) = self.history.redo(self.draft.clone()) {
                    self.draft = next;
                    self.dirty = true;
                    return true;
                }
            } else if let Some(prev) = self.history.undo(self.draft.clone()) {
                self.draft = prev;
                self.dirty = true;
                return true;
            }
            return false;
        }
        if (mods.control || mods.platform) && key.eq_ignore_ascii_case("y") {
            if let Some(next) = self.history.redo(self.draft.clone()) {
                self.draft = next;
                self.dirty = true;
                return true;
            }
            return false;
        }
        if key == "escape" {
            let had = self.drag.is_some() || self.place_armed.is_some();
            self.drag = None;
            self.place_armed = None;
            self.guide_x = None;
            self.guide_y = None;
            return had;
        }

        let step = if mods.shift { 0.01_f32 } else { 0.001_f32 };
        let (dx, dy) = match key {
            "left" => (-step, 0.0),
            "right" => (step, 0.0),
            "up" => (0.0, -step),
            "down" => (0.0, step),
            _ => return false,
        };
        let Some(control) = self.selected else {
            return false;
        };
        let (base_x, base_y) = self.current_anchor_frac(control).unwrap_or((0.5, 0.5));
        self.push_undo();
        let entry = self
            .draft
            .mouse_controls
            .entry(encode_mouse_control(control))
            .or_default();
        entry.x_frac = Some((base_x + dx).clamp(0.01, 0.99));
        entry.y_frac = Some((base_y + dy).clamp(0.01, 0.99));
        entry.hidden = false;
        self.dirty = true;
        true
    }

    pub(super) fn current_anchor_frac(&self, control: MouseControlId) -> Option<(f32, f32)> {
        let geom = self.geometry?;
        let hotspot = self.last_hotspots.iter().find(|h| h.id == control)?;
        let (cx, cy) = hotspot.center();
        Some((cx / geom.mouse_w.max(1.0), cy / geom.mouse_h.max(1.0)))
    }
}

/// Top Fluent 2 toolbar for entering or operating the Mouse Layout Studio.
#[expect(
    clippy::too_many_lines,
    reason = "declarative GPUI toolbar composing scope, snapping, undo/redo, and save actions"
)]
pub(super) fn mouse_studio_toolbar(
    studio_allowed: bool,
    studio: Option<&MouseStudioState>,
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> Option<gpui::Div> {
    if !studio_allowed {
        return None;
    }

    let studio_active = studio.is_some();
    let toggle_view = view.clone();
    let studio_toggle = h_flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_caption()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if studio_active {
                    pal.text_primary
                } else {
                    pal.text_muted
                })
                .child(tr!("developer.design_editor")),
        )
        .child(
            div().debug_selector(|| "mouse-enter-studio".into()).child(
                Toggle::new("mouse-studio-switch")
                    .selected(studio_active)
                    .accessibility_label(tr!("developer.design_editor"))
                    .on_change(move |checked, _, cx| {
                        let checked = *checked;
                        toggle_view.update(cx, |v, cx| v.set_studio_active(checked, cx));
                    }),
            ),
        );

    let Some(studio) = studio else {
        return Some(
            h_flex()
                .flex_shrink_0()
                .w_full()
                .px_4()
                .pt_2()
                .justify_end()
                .child(studio_toggle),
        );
    };

    let smart_guides = studio.snap.smart_guides;
    let show_grid = studio.snap.show_grid;
    let can_undo = studio.history.can_undo();
    let can_redo = studio.history.can_redo();
    let is_unit = studio.scope.is_unit();
    let has_unit = studio.unit_slug.is_some();

    let v_scope_model = view.clone();
    let v_scope_unit = view.clone();
    let v_import = view.clone();
    let v_guides = view.clone();
    let v_grid = view.clone();
    let v_align = view.clone();
    let v_undo = view.clone();
    let v_redo = view.clone();
    let v_cancel = view.clone();
    let v_save = view.clone();

    Some(
        v_flex()
            .flex_shrink_0()
            .w_full()
            .px_4()
            .py_2()
            .gap_1p5()
            .border_b_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .debug_selector(|| "mouse-studio-toolbar".into())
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
                                Pill::new("mouse-studio-scope-model", tr!("developer.scope_model"))
                                    .selected(!is_unit)
                                    .on_click(move |_, _, cx| {
                                        v_scope_model.update(cx, |v, cx| {
                                            v.set_studio_unit_scope(false, cx);
                                        });
                                    }),
                            )
                            .when(has_unit, |bar| {
                                bar.child(
                                    Pill::new(
                                        "mouse-studio-scope-unit",
                                        tr!("developer.scope_unit"),
                                    )
                                    .selected(is_unit)
                                    .on_click(
                                        move |_, _, cx| {
                                            v_scope_unit.update(cx, |v, cx| {
                                                v.set_studio_unit_scope(true, cx);
                                            });
                                        },
                                    ),
                                )
                            })
                            .child(
                                control_button("mouse-studio-import-stage")
                                    .outline()
                                    .icon(IconName::Folder)
                                    .label(tr!("developer.import_image"))
                                    .on_click(move |_, _, cx| {
                                        v_import.update(cx, |v, cx| {
                                            v.prompt_import_studio_image(
                                                CustomImageSlot::Stage,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Pill::new("mouse-studio-guides", tr!("developer.smart_guides"))
                                    .selected(smart_guides)
                                    .on_click(move |_, _, cx| {
                                        v_guides.update(cx, MouseModelView::toggle_studio_guides);
                                    }),
                            )
                            .child(
                                Pill::new("mouse-studio-grid", tr!("developer.snap_grid"))
                                    .selected(show_grid)
                                    .on_click(move |_, _, cx| {
                                        v_grid.update(cx, MouseModelView::toggle_studio_grid);
                                    }),
                            )
                            .child(
                                control_button("mouse-studio-auto-align")
                                    .outline()
                                    .label(tr!("developer.auto_align_spacing"))
                                    .on_click(move |_, _, cx| {
                                        v_align.update(cx, MouseModelView::auto_align_studio_cards);
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new("mouse-studio-undo")
                                    .outline()
                                    .compact()
                                    .disabled(!can_undo)
                                    .icon(IconName::Undo)
                                    .tooltip(tr!("developer.undo"))
                                    .on_click(move |_, _, cx| {
                                        v_undo.update(cx, MouseModelView::studio_undo);
                                    }),
                            )
                            .child(
                                Button::new("mouse-studio-redo")
                                    .outline()
                                    .compact()
                                    .disabled(!can_redo)
                                    .icon(IconName::RotateCw)
                                    .tooltip(tr!("developer.redo"))
                                    .on_click(move |_, _, cx| {
                                        v_redo.update(cx, MouseModelView::studio_redo);
                                    }),
                            )
                            .child(
                                control_button("mouse-studio-cancel")
                                    .outline()
                                    .label(tr!("common.cancel"))
                                    .on_click(move |_, _, cx| {
                                        v_cancel.update(cx, MouseModelView::exit_studio);
                                    }),
                            )
                            .child(
                                control_button("mouse-studio-save")
                                    .debug_selector(|| "mouse-studio-save".into())
                                    .primary()
                                    .icon(IconName::Check)
                                    .label(tr!("developer.save_layout"))
                                    .on_click(move |_, _, cx| {
                                        v_save.update(cx, MouseModelView::save_studio_layout);
                                    }),
                            )
                            .child(studio_toggle),
                    ),
            )
            .when_some(studio.status_notice.clone(), |bar, notice| {
                bar.child(
                    div()
                        .text_caption()
                        .text_color(pal.text_accent)
                        .child(notice),
                )
            }),
    )
}

/// Right-hand docked Fluent 2 Layout Studio inspector panel replacing the normal
/// button binding catalog while editing the hardware image and markers.
#[expect(
    clippy::too_many_lines,
    reason = "declarative Fluent 2 Studio inspector listing custom image slots, controls, and reset actions"
)]
pub(super) fn mouse_studio_inspector(
    studio: &MouseStudioState,
    hotspots: &[Hotspot],
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> gpui::Div {
    let mut rows = Vec::new();
    for (idx, hotspot) in hotspots.iter().enumerate() {
        let control = hotspot.id;
        let key = encode_mouse_control(control);
        let ov = studio.draft.mouse_controls.get(&key);
        let has_override = ov.is_some_and(|o| !o.is_empty());
        let selected = studio.selected == Some(control);
        let armed = studio.place_armed == Some(control);
        let coords = studio
            .current_anchor_frac(control)
            .map_or_else(String::new, |(x, y)| {
                format!("{:.1}%, {:.1}%", x * 100.0, y * 100.0)
            });

        let v_select = view.clone();
        let v_place = view.clone();
        let v_reset = view.clone();
        let v_left = view.clone();
        let v_auto = view.clone();
        let v_right = view.clone();
        let active_side = ov.and_then(|o| o.side);

        rows.push(
            v_flex()
                .id(("mouse-studio-row", idx))
                .w_full()
                .p_2()
                .gap_1p5()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(if selected || armed {
                    pal.accent
                } else {
                    pal.border
                })
                .bg(if selected || armed {
                    theme::accent_tint_for(pal.accent)
                } else {
                    pal.control
                })
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    v_select.update(cx, |v, cx| v.select_studio_control(control, cx));
                })
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_body()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text_primary)
                                        .child(tr!(control.translation_key())),
                                )
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(pal.text_muted)
                                        .child(coords),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new(("mouse-studio-place", idx))
                                        .outline()
                                        .compact()
                                        .label(if armed {
                                            tr!("developer.click_on_image")
                                        } else {
                                            tr!("developer.place_marker")
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            v_place.update(cx, |v, cx| {
                                                v.arm_studio_place(control, cx);
                                            });
                                        }),
                                )
                                .when(has_override, |actions| {
                                    actions.child(
                                        Button::new(("mouse-studio-reset", idx))
                                            .ghost()
                                            .compact()
                                            .icon(IconName::Undo)
                                            .tooltip(tr!("developer.reset_marker"))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                v_reset.update(cx, |v, cx| {
                                                    v.reset_studio_control(control, cx);
                                                });
                                            }),
                                    )
                                }),
                        ),
                )
                .when(selected, |row| {
                    row.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_1()
                            .child(
                                Pill::new(("mouse-side-auto", idx), tr!("developer.side_auto"))
                                    .selected(active_side.is_none())
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        v_auto.update(cx, |v, cx| {
                                            v.set_studio_control_side(control, None, cx);
                                        });
                                    }),
                            )
                            .child(
                                Pill::new(("mouse-side-left", idx), tr!("developer.side_left"))
                                    .selected(active_side == Some(CustomMouseSide::Left))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        v_left.update(cx, |v, cx| {
                                            v.set_studio_control_side(
                                                control,
                                                Some(CustomMouseSide::Left),
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Pill::new(("mouse-side-right", idx), tr!("developer.side_right"))
                                    .selected(active_side == Some(CustomMouseSide::Right))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        v_right.update(cx, |v, cx| {
                                            v.set_studio_control_side(
                                                control,
                                                Some(CustomMouseSide::Right),
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    )
                }),
        );
    }

    let v_reset_markers = view.clone();
    let v_reset_all = view.clone();

    v_flex()
        .debug_selector(|| "mouse-studio-inspector".into())
        .w(px(super::inspector::INSPECTOR_W))
        .flex_none()
        .h_full()
        .min_h_0()
        .overflow_hidden()
        .border_l_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            v_flex()
                .flex_shrink_0()
                .w_full()
                .px_4()
                .py_3()
                .gap_1()
                .border_b_1()
                .border_color(pal.border)
                .child(
                    div()
                        .text_heading()
                        .child(tr!("developer.layout_studio_title")),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("developer.studio_drag_hint")),
                ),
        )
        .child(
            v_flex()
                .flex_shrink_0()
                .w_full()
                .px_4()
                .py_2p5()
                .gap_1p5()
                .border_b_1()
                .border_color(pal.border)
                .child(
                    div()
                        .text_caption()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_muted)
                        .child(tr!("developer.custom_images_section")),
                )
                .child(image_slot_row(
                    "mouse-slot-stage",
                    tr!("developer.slot_stage"),
                    studio.draft.stage_image.as_deref(),
                    CustomImageSlot::Stage,
                    view,
                    pal,
                ))
                .child(image_slot_row(
                    "mouse-slot-hero",
                    tr!("developer.slot_hero"),
                    studio.draft.hero_image.as_deref(),
                    CustomImageSlot::Hero,
                    view,
                    pal,
                ))
                .child(image_slot_row(
                    "mouse-slot-side",
                    tr!("developer.slot_side"),
                    studio.draft.side_image.as_deref(),
                    CustomImageSlot::Side,
                    view,
                    pal,
                )),
        )
        .child(
            v_flex()
                .id("mouse-studio-controls-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .gap_1p5()
                .children(rows),
        )
        .child(
            v_flex()
                .flex_shrink_0()
                .w_full()
                .px_4()
                .py_2p5()
                .gap_1p5()
                .border_t_1()
                .border_color(pal.border)
                .child(
                    control_button("mouse-studio-reset-markers")
                        .w_full()
                        .outline()
                        .icon(IconName::Undo)
                        .label(tr!("developer.reset_markers_only"))
                        .on_click(move |_, _, cx| {
                            v_reset_markers.update(cx, MouseModelView::reset_studio_markers_only);
                        }),
                )
                .child(
                    control_button("mouse-studio-reset-factory")
                        .w_full()
                        .outline()
                        .icon(IconName::Delete)
                        .label(tr!("developer.reset_device_factory"))
                        .on_click(move |_, _, cx| {
                            v_reset_all.update(cx, MouseModelView::reset_studio_device_factory);
                        }),
                ),
        )
}

fn image_slot_row(
    id: &'static str,
    label: SharedString,
    current: Option<&str>,
    slot: CustomImageSlot,
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> gpui::Div {
    let v_pick = view.clone();
    let v_clear = view.clone();
    let status = current.map_or_else(
        || tr!("developer.image_default"),
        |name| SharedString::from(name.to_owned()),
    );
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_primary)
                        .child(label),
                )
                .child(
                    div()
                        .truncate()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(status),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new(SharedString::from(format!("{id}-pick")))
                        .outline()
                        .compact()
                        .label(tr!("developer.choose_file"))
                        .on_click(move |_, _, cx| {
                            v_pick.update(cx, |v, cx| v.prompt_import_studio_image(slot, cx));
                        }),
                )
                .when(current.is_some(), |row| {
                    row.child(
                        Button::new(SharedString::from(format!("{id}-clear")))
                            .ghost()
                            .compact()
                            .icon(IconName::Undo)
                            .tooltip(tr!("developer.remove_image"))
                            .on_click(move |_, _, cx| {
                                v_clear.update(cx, |v, cx| v.clear_studio_image(slot, cx));
                            }),
                    )
                }),
        )
}

/// Interactive elbow drag handles painted over each routed mouse leader line in
/// Studio mode. Dragging adjusts `elbow_x_frac`; right-clicking resets to auto.
pub(super) fn elbow_handles_layer(
    hotspots: &[Hotspot],
    labels: &[Label],
    mouse_left: f32,
    mouse_w: f32,
    card_edge_inset: f32,
    pal: Palette,
    view: &Entity<MouseModelView>,
) -> gpui::Div {
    let mut handles = Vec::new();
    for (idx, label) in labels.iter().enumerate() {
        let Some(hotspot) = hotspots.iter().find(|h| h.id == label.id) else {
            continue;
        };
        let pts = leader_lines::route_with_elbow(
            hotspot.center(),
            label.side,
            label.y,
            mouse_w,
            card_edge_inset,
            label.elbow_x_frac,
        );
        if pts.len() < 3 {
            continue;
        }
        let (tx, ty) = pts[1];
        let control = label.id;
        let v_down = view.clone();
        let v_reset = view.clone();
        handles.push(
            div()
                .id(("mouse-studio-elbow", idx))
                .absolute()
                .left(px(mouse_left + tx - 8.0))
                .top(px(ty - 8.0))
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .hover(move |style| style.bg(theme::accent_tint_hover_for(pal.accent)))
                .cursor_pointer()
                .child(
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded_full()
                        .border_1()
                        .border_color(pal.accent)
                        .bg(pal.panel),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    if v_down.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    v_down.update(cx, |v, cx| v.start_studio_elbow_drag(control, cx));
                })
                .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                    if v_reset.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    v_reset.update(cx, |v, cx| v.reset_studio_elbow(control, cx));
                }),
        );
    }
    div().absolute().inset_0().children(handles)
}

/// Notify the main runtime event loop to reload `AssetResolver` and flush
/// `ScaledImageCache` after saving or resetting custom hardware files.
pub(super) fn trigger_custom_hardware_reload(cx: &App) {
    if let Some(ctrl) = cx.try_global::<AssetControl>() {
        let _ = ctrl.0.send(AssetCommand::ReloadCustomHardware);
    }
}

/// Prompt the user for a PNG/WebP file and copy it into `data/custom_hardware/<slug>/`.
pub(super) fn spawn_image_picker(
    view: &Entity<MouseModelView>,
    slug: String,
    slot: CustomImageSlot,
    root: PathBuf,
    cx: &mut Context<MouseModelView>,
) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr!("developer.choose_image_prompt")),
    });
    let view = view.downgrade();
    cx.spawn(async move |_, cx| {
        let Ok(Ok(Some(paths))) = receiver.await else {
            return;
        };
        let Some(src) = paths.into_iter().next() else {
            return;
        };
        let imported = custom_hardware::import_image(&root, &slug, slot, &src);
        let _ = view.update(cx, |this, cx| {
            this.finish_import_studio_image(slot, imported, cx);
        });
    })
    .detach();
}
