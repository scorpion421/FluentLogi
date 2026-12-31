//! Interactive Visual Hardware Layout Studio for the Keyboard (`Keys`) tab.
//!
//! Lets power users import custom PNG/WebP keyboard photos, toggle the stock
//! backlight glow mask, drag keycap anchor dots with magnetic Smart Guides and
//! optional grid snapping (keeping rows like F1..F12 laser-straight), draw
//! leader lines from callout badges directly onto keys (including previously
//! unplaced `InspectorOnly` `0x1b04` keys), drag callout badges across all four
//! perimeter bands (`Top`, `Left`, `Bottom`, `Right`) with equal-spacing snap,
//! adjust leader elbows, undo/redo, save atomically, and reset cleanly.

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

use super::callout_layout::{CalloutLayout, CalloutMarkerOverride};
use super::{CALLOUT_BAND_H, FunctionRowView, KeySlot};
use crate::services::assets::sync::{AssetCommand, AssetControl};
use crate::services::custom_hardware::{
    self, CustomHardwareLayout, CustomImageSlot, CustomKeyBand, HardwareScope, encode_key_target,
    model_scope_slug, unit_scope_slug,
};
use crate::ui::components::{Pill, Toggle, control_button};
use crate::ui::layout_studio::{
    StudioHistory, StudioOverlayState, StudioSnapConfig, snap_anchor_point, snap_rail_offset,
};
use crate::ui::theme::{self, Palette, Typography as _};

/// Cached keyboard pane geometry from the most recent frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct KeyStudioGeometry {
    pub(super) pane_bounds: Bounds<Pixels>,
    pub(super) image_left: f32,
    pub(super) img_w: f32,
    pub(super) img_h: f32,
}

impl KeyStudioGeometry {
    /// Convert window coordinates into normalized `(x_frac, y_frac)` over the keyboard photo.
    pub(super) fn window_to_image_frac(self, pos: Point<Pixels>) -> (f32, f32) {
        let img_origin_x = f32::from(self.pane_bounds.origin.x) + self.image_left;
        let img_origin_y = f32::from(self.pane_bounds.origin.y) + CALLOUT_BAND_H;
        let xf = (f32::from(pos.x) - img_origin_x) / self.img_w.max(1.0);
        let yf = (f32::from(pos.y) - img_origin_y) / self.img_h.max(1.0);
        (xf, yf)
    }

    /// Convert window coordinates into pane-local pixels.
    pub(super) fn window_to_pane_px(self, pos: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(pos.x) - f32::from(self.pane_bounds.origin.x),
            f32::from(pos.y) - f32::from(self.pane_bounds.origin.y),
        )
    }
}

/// Active pointer drag gesture inside the Keyboard Layout Studio.
#[derive(Clone, Debug)]
pub(super) enum KeyStudioDrag {
    Anchor {
        key_id: String,
    },
    DrawLine {
        key_id: String,
        card_anchor_pane: (f32, f32),
        cursor_pane: (f32, f32),
    },
    Card {
        key_id: String,
    },
    Elbow {
        key_id: String,
        band: CustomKeyBand,
        start_pane: (f32, f32),
        end_pane: (f32, f32),
    },
}

/// Mutable state of an open Keyboard Layout Studio session.
pub(super) struct KeyStudioState {
    pub(super) scope: HardwareScope,
    pub(super) model_slug: String,
    pub(super) unit_slug: Option<String>,
    pub(super) display_name: String,
    pub(super) draft: CustomHardwareLayout,
    pub(super) history: StudioHistory<CustomHardwareLayout>,
    pub(super) snap: StudioSnapConfig,
    pub(super) selected_key_id: Option<String>,
    pub(super) drag: Option<KeyStudioDrag>,
    /// Armed key ID when user clicked "Place on image" in the inspector.
    pub(super) place_armed_key_id: Option<String>,
    pub(super) guide_x: Option<f32>,
    pub(super) guide_y: Option<f32>,
    pub(super) geometry: Option<KeyStudioGeometry>,
    /// Snapshot of `(key_id, x_frac, y_frac)` for all placed callout slots on the board.
    pub(super) last_points: Vec<(String, f32, f32)>,
    /// Snapshot of `(key_id, card_center_x, card_center_y, band)` in pane coords.
    pub(super) last_cards: Vec<(String, f32, f32, CustomKeyBand)>,
    pub(super) status_notice: Option<SharedString>,
    pub(super) dirty: bool,
    pub(super) root_override: Option<PathBuf>,
}

impl KeyStudioState {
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
            selected_key_id: None,
            drag: None,
            place_armed_key_id: None,
            guide_x: None,
            guide_y: None,
            geometry: None,
            last_points: Vec::new(),
            last_cards: Vec::new(),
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
        let rubber_band = match &self.drag {
            Some(KeyStudioDrag::DrawLine {
                card_anchor_pane: (sx, sy),
                cursor_pane: (cx, cy),
                ..
            }) => {
                let mid_y = f32::midpoint(*sy, *cy);
                Some(vec![(*sx, *sy), (*sx, mid_y), (*cx, *cy)])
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

    pub(super) fn peer_fractions(&self, exclude_key_id: &str) -> Vec<(f32, f32)> {
        self.last_points
            .iter()
            .filter(|(id, _, _)| id != exclude_key_id)
            .map(|(_, x, y)| (*x, *y))
            .collect()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "handles all four interactive keyboard Studio drag modes in one transition"
    )]
    pub(super) fn update_drag(&mut self, pos: Point<Pixels>, modifiers: Modifiers) -> bool {
        let Some(geom) = self.geometry else {
            return false;
        };
        let Some(drag) = self.drag.clone() else {
            return false;
        };
        match drag {
            KeyStudioDrag::Anchor { key_id } => {
                let (raw_x, raw_y) = geom.window_to_image_frac(pos);
                let peers = self.peer_fractions(&key_id);
                let snapped = snap_anchor_point(
                    raw_x,
                    raw_y,
                    &peers,
                    geom.img_w,
                    geom.img_h,
                    self.snap,
                    modifiers.shift,
                );
                self.guide_x = snapped.guide_x;
                self.guide_y = snapped.guide_y;
                let entry = self.draft.keyboard_controls.entry(key_id).or_default();
                entry.x_frac = Some(snapped.x_frac);
                entry.y_frac = Some(snapped.y_frac);
                entry.placed = Some(true);
                self.dirty = true;
                true
            }
            KeyStudioDrag::DrawLine {
                key_id,
                card_anchor_pane,
                ..
            } => {
                let (raw_x, raw_y) = geom.window_to_image_frac(pos);
                let peers = self.peer_fractions(&key_id);
                let snapped = snap_anchor_point(
                    raw_x,
                    raw_y,
                    &peers,
                    geom.img_w,
                    geom.img_h,
                    self.snap,
                    modifiers.shift,
                );
                self.guide_x = snapped.guide_x;
                self.guide_y = snapped.guide_y;
                let cursor_pane = (
                    geom.image_left + snapped.x_frac * geom.img_w,
                    CALLOUT_BAND_H + snapped.y_frac * geom.img_h,
                );
                self.drag = Some(KeyStudioDrag::DrawLine {
                    key_id,
                    card_anchor_pane,
                    cursor_pane,
                });
                true
            }
            KeyStudioDrag::Card { key_id } => {
                let (px_x, px_y) = geom.window_to_pane_px(pos);
                let img_left = geom.image_left;
                let img_right = geom.image_left + geom.img_w;
                let img_top = CALLOUT_BAND_H;
                let img_bottom = CALLOUT_BAND_H + geom.img_h;
                let next_band = if px_y < img_top + geom.img_h * 0.15 {
                    CustomKeyBand::Top
                } else if px_y > img_bottom - geom.img_h * 0.15 {
                    CustomKeyBand::Bottom
                } else if px_x < f32::midpoint(img_left, img_right) {
                    CustomKeyBand::Left
                } else {
                    CustomKeyBand::Right
                };
                let offset_frac = match next_band {
                    CustomKeyBand::Top | CustomKeyBand::Bottom => {
                        let peers: Vec<f32> = self
                            .last_cards
                            .iter()
                            .filter(|(id, _, _, b)| id != &key_id && *b == next_band)
                            .map(|(_, cx, _, _)| *cx)
                            .collect();
                        let (snapped_x, _) =
                            snap_rail_offset(px_x, &peers, self.snap, modifiers.shift);
                        ((snapped_x - img_left) / geom.img_w.max(1.0)).clamp(0.0, 1.0)
                    }
                    CustomKeyBand::Left | CustomKeyBand::Right => {
                        let peers: Vec<f32> = self
                            .last_cards
                            .iter()
                            .filter(|(id, _, _, b)| id != &key_id && *b == next_band)
                            .map(|(_, _, cy, _)| *cy)
                            .collect();
                        let (snapped_y, _) =
                            snap_rail_offset(px_y, &peers, self.snap, modifiers.shift);
                        ((snapped_y - img_top) / geom.img_h.max(1.0)).clamp(0.0, 1.0)
                    }
                };
                let entry = self.draft.keyboard_controls.entry(key_id).or_default();
                entry.band = Some(next_band);
                entry.card_offset_frac = Some(offset_frac);
                self.dirty = true;
                true
            }
            KeyStudioDrag::Elbow {
                key_id,
                band,
                start_pane,
                end_pane,
            } => {
                let (px_x, px_y) = geom.window_to_pane_px(pos);
                let raw_frac = match band {
                    CustomKeyBand::Top | CustomKeyBand::Bottom => {
                        let denom = end_pane.1 - start_pane.1;
                        if denom.abs() > 1.0 {
                            (px_y - start_pane.1) / denom
                        } else {
                            0.5
                        }
                    }
                    CustomKeyBand::Left | CustomKeyBand::Right => {
                        let denom = end_pane.0 - start_pane.0;
                        if denom.abs() > 1.0 {
                            (px_x - start_pane.0) / denom
                        } else {
                            0.5
                        }
                    }
                };
                let entry = self.draft.keyboard_controls.entry(key_id).or_default();
                entry.elbow_frac = Some(raw_frac.clamp(0.08, 0.92));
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
        if let KeyStudioDrag::DrawLine {
            key_id,
            cursor_pane: (cx, cy),
            ..
        } = drag
            && let Some(geom) = self.geometry
        {
            self.push_undo();
            let xf = ((cx - geom.image_left) / geom.img_w.max(1.0)).clamp(0.01, 0.99);
            let yf = ((cy - CALLOUT_BAND_H) / geom.img_h.max(1.0)).clamp(0.01, 0.99);
            let entry = self
                .draft
                .keyboard_controls
                .entry(key_id.clone())
                .or_default();
            entry.x_frac = Some(xf);
            entry.y_frac = Some(yf);
            entry.placed = Some(true);
            self.selected_key_id = Some(key_id);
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
            let had = self.drag.is_some() || self.place_armed_key_id.is_some();
            self.drag = None;
            self.place_armed_key_id = None;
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
        let Some(key_id) = self.selected_key_id.clone() else {
            return false;
        };
        let (base_x, base_y) = self
            .last_points
            .iter()
            .find(|(id, _, _)| id == &key_id)
            .map_or((0.5, 0.5), |(_, x, y)| (*x, *y));
        self.push_undo();
        let entry = self.draft.keyboard_controls.entry(key_id).or_default();
        entry.x_frac = Some((base_x + dx).clamp(0.01, 0.99));
        entry.y_frac = Some((base_y + dy).clamp(0.01, 0.99));
        entry.placed = Some(true);
        self.dirty = true;
        true
    }
}

/// Build per-callout override slice aligned with `callout_slots`.
pub(super) fn callout_overrides_for_slots(
    callout_slots: &[KeySlot],
    custom: Option<&CustomHardwareLayout>,
) -> Vec<CalloutMarkerOverride> {
    let Some(custom) = custom else {
        return Vec::new();
    };
    if custom.keyboard_controls.is_empty() {
        return Vec::new();
    }
    callout_slots
        .iter()
        .map(|slot| {
            let key_id = encode_key_target(&slot.target);
            custom.keyboard_controls.get(&key_id).map_or_else(
                CalloutMarkerOverride::default,
                |ov| CalloutMarkerOverride {
                    band: ov.band,
                    card_offset_frac: ov.card_offset_frac,
                    elbow_frac: ov.elbow_frac,
                },
            )
        })
        .collect()
}

/// Top Fluent 2 toolbar for entering or operating the Keyboard Layout Studio.
#[expect(
    clippy::too_many_lines,
    reason = "declarative GPUI toolbar composing scope, snapping, undo/redo, and save actions"
)]
pub(super) fn keys_studio_toolbar(
    studio_allowed: bool,
    studio: Option<&KeyStudioState>,
    view: &Entity<FunctionRowView>,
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
            div().debug_selector(|| "keys-enter-studio".into()).child(
                Toggle::new("keys-studio-switch")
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
            .debug_selector(|| "keys-studio-toolbar".into())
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
                                Pill::new("keys-studio-scope-model", tr!("developer.scope_model"))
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
                                        "keys-studio-scope-unit",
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
                                control_button("keys-studio-import-stage")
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
                                Pill::new("keys-studio-guides", tr!("developer.smart_guides"))
                                    .selected(smart_guides)
                                    .on_click(move |_, _, cx| {
                                        v_guides.update(cx, FunctionRowView::toggle_studio_guides);
                                    }),
                            )
                            .child(
                                Pill::new("keys-studio-grid", tr!("developer.snap_grid"))
                                    .selected(show_grid)
                                    .on_click(move |_, _, cx| {
                                        v_grid.update(cx, FunctionRowView::toggle_studio_grid);
                                    }),
                            )
                            .child(
                                control_button("keys-studio-auto-align")
                                    .outline()
                                    .label(tr!("developer.auto_align_spacing"))
                                    .on_click(move |_, _, cx| {
                                        v_align
                                            .update(cx, FunctionRowView::auto_align_studio_cards);
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new("keys-studio-undo")
                                    .outline()
                                    .compact()
                                    .disabled(!can_undo)
                                    .icon(IconName::Undo)
                                    .tooltip(tr!("developer.undo"))
                                    .on_click(move |_, _, cx| {
                                        v_undo.update(cx, FunctionRowView::studio_undo);
                                    }),
                            )
                            .child(
                                Button::new("keys-studio-redo")
                                    .outline()
                                    .compact()
                                    .disabled(!can_redo)
                                    .icon(IconName::RotateCw)
                                    .tooltip(tr!("developer.redo"))
                                    .on_click(move |_, _, cx| {
                                        v_redo.update(cx, FunctionRowView::studio_redo);
                                    }),
                            )
                            .child(
                                control_button("keys-studio-cancel")
                                    .outline()
                                    .label(tr!("common.cancel"))
                                    .on_click(move |_, _, cx| {
                                        v_cancel.update(cx, FunctionRowView::exit_studio);
                                    }),
                            )
                            .child(
                                control_button("keys-studio-save")
                                    .debug_selector(|| "keys-studio-save".into())
                                    .primary()
                                    .icon(IconName::Check)
                                    .label(tr!("developer.save_layout"))
                                    .on_click(move |_, _, cx| {
                                        v_save.update(cx, FunctionRowView::save_studio_layout);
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

/// Docked right-hand Studio Inspector panel for keyboards while editing.
#[expect(
    clippy::too_many_lines,
    reason = "declarative Fluent 2 Studio inspector for keyboard images, glow mask toggle, key markers, and resets"
)]
pub(super) fn keys_studio_inspector(
    studio: &KeyStudioState,
    slots: &[KeySlot],
    view: &Entity<FunctionRowView>,
    pal: &Palette,
) -> gpui::Div {
    let mut rows = Vec::new();
    for slot in slots {
        let key_id = encode_key_target(&slot.target);
        let ov = studio.draft.keyboard_controls.get(&key_id);
        let has_override = ov.is_some_and(|o| !o.is_empty());
        let selected = studio.selected_key_id.as_deref() == Some(key_id.as_str());
        let armed = studio.place_armed_key_id.as_deref() == Some(key_id.as_str());
        let on_canvas = slot.placement.uses_callout();
        let coords = if on_canvas {
            format!("{:.1}%, {:.1}%", slot.x_frac * 100.0, slot.y_frac * 100.0)
        } else {
            tr!("developer.not_placed").to_string()
        };

        let active_band = ov.and_then(|o| o.band);
        let k_sel = key_id.clone();
        let k_place = key_id.clone();
        let k_hide = key_id.clone();
        let k_reset = key_id.clone();
        let k_b_auto = key_id.clone();
        let k_b_top = key_id.clone();
        let k_b_left = key_id.clone();
        let k_b_bottom = key_id.clone();
        let k_b_right = key_id.clone();
        let v_sel = view.clone();
        let v_place = view.clone();
        let v_hide = view.clone();
        let v_reset = view.clone();
        let v_b_auto = view.clone();
        let v_b_top = view.clone();
        let v_b_left = view.clone();
        let v_b_bottom = view.clone();
        let v_b_right = view.clone();

        rows.push(
            v_flex()
                .id(("keys-studio-row", slot.idx))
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
                    v_sel.update(cx, |v, cx| v.select_studio_key(k_sel.clone(), cx));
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
                                        .child(slot.label.clone()),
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
                                    Button::new(("keys-studio-place", slot.idx))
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
                                                v.arm_studio_place(k_place.clone(), cx);
                                            });
                                        }),
                                )
                                .when(on_canvas, |actions| {
                                    actions.child(
                                        Button::new(("keys-studio-hide", slot.idx))
                                            .ghost()
                                            .compact()
                                            .icon(IconName::Close)
                                            .tooltip(tr!("developer.hide_from_canvas"))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                v_hide.update(cx, |v, cx| {
                                                    v.set_studio_key_placed(
                                                        k_hide.clone(),
                                                        false,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                })
                                .when(has_override, |actions| {
                                    actions.child(
                                        Button::new(("keys-studio-reset", slot.idx))
                                            .ghost()
                                            .compact()
                                            .icon(IconName::Undo)
                                            .tooltip(tr!("developer.reset_marker"))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                v_reset.update(cx, |v, cx| {
                                                    v.reset_studio_key(k_reset.clone(), cx);
                                                });
                                            }),
                                    )
                                }),
                        ),
                )
                .when(selected && on_canvas, |row| {
                    row.child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(
                                Pill::new(("key-band-auto", slot.idx), tr!("developer.side_auto"))
                                    .selected(active_band.is_none())
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        v_b_auto.update(cx, |v, cx| {
                                            v.set_studio_key_band(k_b_auto.clone(), None, cx);
                                        });
                                    }),
                            )
                            .child(
                                Pill::new(("key-band-top", slot.idx), tr!("developer.band_top"))
                                    .selected(active_band == Some(CustomKeyBand::Top))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        v_b_top.update(cx, |v, cx| {
                                            v.set_studio_key_band(
                                                k_b_top.clone(),
                                                Some(CustomKeyBand::Top),
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Pill::new(("key-band-left", slot.idx), tr!("developer.side_left"))
                                    .selected(active_band == Some(CustomKeyBand::Left))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        v_b_left.update(cx, |v, cx| {
                                            v.set_studio_key_band(
                                                k_b_left.clone(),
                                                Some(CustomKeyBand::Left),
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Pill::new(
                                    ("key-band-bottom", slot.idx),
                                    tr!("developer.band_bottom"),
                                )
                                .selected(active_band == Some(CustomKeyBand::Bottom))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    v_b_bottom.update(cx, |v, cx| {
                                        v.set_studio_key_band(
                                            k_b_bottom.clone(),
                                            Some(CustomKeyBand::Bottom),
                                            cx,
                                        );
                                    });
                                }),
                            )
                            .child(
                                Pill::new(
                                    ("key-band-right", slot.idx),
                                    tr!("developer.side_right"),
                                )
                                .selected(active_band == Some(CustomKeyBand::Right))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    v_b_right.update(cx, |v, cx| {
                                        v.set_studio_key_band(
                                            k_b_right.clone(),
                                            Some(CustomKeyBand::Right),
                                            cx,
                                        );
                                    });
                                }),
                            ),
                    )
                }),
        );
    }

    let v_glow = view.clone();
    let v_reset_markers = view.clone();
    let v_reset_factory = view.clone();

    v_flex()
        .debug_selector(|| "keys-studio-inspector".into())
        .w_full()
        .h_full()
        .min_h_0()
        .overflow_hidden()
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
                .child(key_image_slot_row(
                    "keys-slot-stage",
                    tr!("developer.slot_stage"),
                    studio.draft.stage_image.as_deref(),
                    CustomImageSlot::Stage,
                    view,
                    *pal,
                ))
                .child(key_image_slot_row(
                    "keys-slot-hero",
                    tr!("developer.slot_hero"),
                    studio.draft.hero_image.as_deref(),
                    CustomImageSlot::Hero,
                    view,
                    *pal,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_primary)
                                .child(tr!("developer.keep_keyboard_glow")),
                        )
                        .child(
                            Toggle::new("keys-studio-keep-glow")
                                .selected(studio.draft.keep_keyboard_glow)
                                .on_change(move |checked, _, cx| {
                                    let checked = *checked;
                                    v_glow.update(cx, |v, cx| v.set_studio_keep_glow(checked, cx));
                                }),
                        ),
                ),
        )
        .child(
            v_flex()
                .id("keys-studio-controls-scroll")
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
                    control_button("keys-studio-reset-markers")
                        .w_full()
                        .outline()
                        .icon(IconName::Undo)
                        .label(tr!("developer.reset_markers_only"))
                        .on_click(move |_, _, cx| {
                            v_reset_markers.update(cx, FunctionRowView::reset_studio_markers_only);
                        }),
                )
                .child(
                    control_button("keys-studio-reset-factory")
                        .w_full()
                        .outline()
                        .icon(IconName::Delete)
                        .label(tr!("developer.reset_device_factory"))
                        .on_click(move |_, _, cx| {
                            v_reset_factory
                                .update(cx, FunctionRowView::reset_studio_device_factory);
                        }),
                ),
        )
}

fn key_image_slot_row(
    id: &'static str,
    label: SharedString,
    current: Option<&str>,
    slot: CustomImageSlot,
    view: &Entity<FunctionRowView>,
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

/// Interactive elbow handles drawn over each multi-segment keyboard leader in
/// Studio mode. Dragging adjusts `elbow_frac`; right-clicking resets to auto.
pub(super) fn keyboard_elbow_handles_layer(
    callout_slots: &[KeySlot],
    layout: &CalloutLayout,
    img_w: f32,
    img_h: f32,
    pal: Palette,
    view: &Entity<FunctionRowView>,
) -> gpui::Div {
    let mut handles = Vec::new();
    for (pos, (slot, leader)) in callout_slots.iter().zip(&layout.leaders).enumerate() {
        if leader.len() < 3 {
            continue;
        }
        let elbow_pt = leader[1];
        let start = leader[0];
        let end = *leader.last().unwrap_or(&elbow_pt);
        let band = infer_band_from_card(layout.cards[pos], layout.image_left, img_w, img_h);
        let key_id = encode_key_target(&slot.target);
        let k_down = key_id.clone();
        let k_reset = key_id;
        let v_down = view.clone();
        let v_reset = view.clone();
        handles.push(
            div()
                .id(("keys-studio-elbow", pos))
                .absolute()
                .left(px(elbow_pt.0 - 8.0))
                .top(px(elbow_pt.1 - 8.0))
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
                    v_down.update(cx, |v, cx| {
                        v.start_studio_elbow_drag(k_down.clone(), band, start, end, cx);
                    });
                })
                .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                    if v_reset.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    v_reset.update(cx, |v, cx| v.reset_studio_elbow(k_reset.clone(), cx));
                }),
        );
    }
    div().absolute().inset_0().children(handles)
}

pub(super) fn infer_band_from_card(
    card: super::callout_layout::CardRect,
    image_left: f32,
    img_w: f32,
    img_h: f32,
) -> CustomKeyBand {
    let cx = card.left + card.width * 0.5;
    let cy = card.top + super::KEY_CALLOUT_H * 0.5;
    if cy < CALLOUT_BAND_H {
        CustomKeyBand::Top
    } else if cy > CALLOUT_BAND_H + img_h {
        CustomKeyBand::Bottom
    } else if cx < image_left {
        CustomKeyBand::Left
    } else if cx > image_left + img_w {
        CustomKeyBand::Right
    } else {
        CustomKeyBand::Top
    }
}

pub(super) fn trigger_custom_hardware_reload(cx: &App) {
    if let Some(ctrl) = cx.try_global::<AssetControl>() {
        let _ = ctrl.0.send(AssetCommand::ReloadCustomHardware);
    }
}

pub(super) fn spawn_image_picker(
    view: Entity<FunctionRowView>,
    slug: String,
    slot: CustomImageSlot,
    root: PathBuf,
    cx: &mut Context<FunctionRowView>,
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
