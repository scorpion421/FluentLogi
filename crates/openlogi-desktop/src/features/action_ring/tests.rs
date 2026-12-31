use std::collections::BTreeMap;

use gpui::{TestAppContext, VisualTestContext, size};
use openlogi_core::binding::{Action, KeyCombo, RingAction, RingAdjustSpec};
use openlogi_core::config::Config;

use super::*;
use crate::services::assets::AssetResolver;
use crate::state::Sources;

/// A ring whose top slot sends `Super+K`, optionally named by the user.
fn shortcut_layout(label: Option<&str>) -> ActionRingLayout {
    let combo: KeyCombo = "Super+K".parse().expect("a valid chord");
    let action = RingAction::new(Action::CustomShortcut(combo)).expect("a valid ring action");
    let mut layout = ActionRingLayout {
        slots: BTreeMap::new(),
    };
    layout.set_action(ActionRingSlot::Top, Some(action));
    layout.set_label(ActionRingSlot::Top, label.map(str::to_owned));
    layout
}

#[test]
fn preview_names_a_slot_by_its_custom_label() {
    let layout = shortcut_layout(Some("Kitty"));

    assert_eq!(
        entry_caption(&layout.slots[&ActionRingSlot::Top]).as_ref(),
        "Kitty"
    );
}

#[test]
fn preview_names_an_unlabelled_slot_by_its_action() {
    let layout = shortcut_layout(None);

    assert_eq!(
        entry_caption(&layout.slots[&ActionRingSlot::Top]).as_ref(),
        "Super+K"
    );
}

#[test]
fn dual_mouse_and_wheel_binding_tooltip_includes_both_actions() {
    let click = RingAction::new(Action::LeftClick).expect("valid click");
    let entry = ActionRingEntry::with_adjust(click, RingAdjustSpec::DisplayBrightness);
    let caption = entry_tooltip_caption(&entry);
    assert!(
        caption.contains("(-/+)"),
        "dual binding tooltip should summarize wheel adjuster: {caption}"
    );
}

struct WorkspaceHost {
    panel: Entity<ActionRingPanel>,
}

impl Render for WorkspaceHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().child(self.panel.clone())
    }
}

fn draw_panel_at(
    width: f32,
    height: f32,
    cx: &mut TestAppContext,
) -> (Entity<ActionRingPanel>, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let (commands, _) = tokio::sync::mpsc::unbounded_channel();
        let resolver = AssetResolver::new();
        let state = cx.new(|_| {
            let mut s = AppState::new(Sources::in_memory(Config::ephemeral(), &resolver, commands));
            let _ = s.commit_create_action_ring_sub_ring("Media");
            let _ = s.set_editing_action_ring_sub_ring(Some("Media".to_owned()));
            let _ = s.commit_action_ring_slot(
                ActionRingSlot::Top,
                Some(RingAction::new(Action::LeftClick).expect("left click")),
            );
            let _ = s.commit_action_ring_adjust(
                ActionRingSlot::Top,
                Some(RingAdjustSpec::DisplayBrightness),
            );
            s
        });
        AppState::set_global(state, cx);
    });
    let panel = cx.new(ActionRingPanel::new);
    let host_panel = panel.clone();
    let (_, vcx) = cx.add_window_view(move |_, _| WorkspaceHost { panel: host_panel });
    vcx.simulate_resize(size(px(width), px(height)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    (panel, vcx)
}

#[gpui::test]
fn docked_fluent_inspector_renders_beside_stage_and_stacks_on_narrow_viewport(
    cx: &mut TestAppContext,
) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (_panel, vcx) = draw_panel_at(1120.0, 820.0, cx);

    let preview = vcx
        .debug_bounds("ring-radial-preview")
        .expect("radial preview renders");
    let inspector = vcx
        .debug_bounds("ring-slot-editor")
        .expect("docked slot inspector renders");
    let record_btn = vcx
        .debug_bounds("ring-custom-shortcut-record")
        .expect("unified shortcut recorder button renders");
    let main_ring_link = vcx
        .debug_bounds("ring-open-main-ring")
        .expect("sub-ring offers switch back to main ring");
    let dual_adjust_badge = vcx
        .debug_bounds("ring-slot-adjust-badge-0")
        .expect("dual mouse + wheel adjuster badge renders on top slot");

    assert!(
        inspector.left() >= preview.right(),
        "docked inspector {inspector:?} sits to the right of radial stage {preview:?}"
    );
    assert!(
        record_btn.left() >= inspector.left() && record_btn.right() <= inspector.right(),
        "shortcut recorder button {record_btn:?} fits inside docked inspector {inspector:?}"
    );
    assert!(main_ring_link.size.height > px(0.0));
    assert!(dual_adjust_badge.size.width > px(0.0));

    // Narrow viewport stacks the inspector cleanly below the stage.
    vcx.simulate_resize(size(px(560.0), px(1200.0)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let stacked_inspector = vcx
        .debug_bounds("ring-slot-editor")
        .expect("stacked slot inspector renders");
    assert!(
        stacked_inspector.right() <= px(560.5),
        "stacked inspector {stacked_inspector:?} stays within 560px viewport"
    );
}

#[gpui::test]
fn live_search_input_filters_actions_and_shows_empty_state(cx: &mut TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (panel, vcx) = draw_panel_at(1120.0, 820.0, cx);

    assert!(
        vcx.debug_bounds("ring-action-Copy").is_some(),
        "Copy row is visible initially"
    );

    // Search by shortcut chord hint (`win+e` -> `OpenFileExplorer`, hiding `Copy`)!
    vcx.update(|window, cx| {
        panel.update(cx, |this, cx| {
            let search = this.search_input.clone().expect("search input initialized");
            search.update(cx, |input, cx| input.set_value("win+e", window, cx));
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        vcx.debug_bounds("ring-action-Copy").is_none(),
        "live search hides non-matching Copy action"
    );
    assert!(
        vcx.debug_bounds("ring-action-OpenFileExplorer").is_some(),
        "live search finds OpenFileExplorer by Win+E shortcut hint"
    );

    // Unmatched query renders the unified empty state.
    vcx.update(|window, cx| {
        panel.update(cx, |this, cx| {
            let search = this.search_input.clone().expect("search input initialized");
            search.update(cx, |input, cx| {
                input.set_value("zzzz_no_such_action", window, cx);
            });
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        vcx.debug_bounds("ring-no-actions-found").is_some(),
        "unmatched query shows empty state"
    );
}

#[gpui::test]
fn the_ring_size_segment_sits_under_its_caption(cx: &mut TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (_panel, vcx) = draw_panel_at(1120.0, 900.0, cx);

    let row = vcx
        .debug_bounds("ring-size-row")
        .expect("the ring size row renders");
    let segment = vcx
        .debug_bounds("ring-size-row-control")
        .expect("the ring size segment renders");
    assert_eq!(
        segment.left(),
        row.left(),
        "the segment {segment:?} starts at the row's leading edge {row:?}"
    );
    assert!(
        segment.top() > row.top() && segment.bottom() <= row.bottom(),
        "the segment {segment:?} is the row's last line {row:?}"
    );
    assert!(
        segment.right() <= row.right(),
        "the segment {segment:?} stays inside the row {row:?}"
    );
}
