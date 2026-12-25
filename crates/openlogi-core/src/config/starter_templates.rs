//! Curated Windows 11 application starter templates for one-click per-app
//! button bindings, thumbwheel controls, DPI overrides, and SmartShift wheel
//! modes.

use std::collections::BTreeMap;

use super::{Config, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmartShift, WheelMode};
use crate::binding::{
    Action, ActionRingEntry, ActionRingLayout, ActionRingSlot, ButtonId, RingAction, RingAdjustSpec,
};
use crate::hid::{Dpi, SmartShiftAutoDisengage};

/// A curated per-application profile preset for common Windows 11 workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StarterAppTemplate {
    /// Stable slug identifier (for example, `"creative-design"`).
    pub id: &'static str,
    /// Human-readable English template title.
    pub name: &'static str,
    /// Concise summary of the bindings and pointer overrides applied.
    pub description: &'static str,
    /// Target application profile selectors (`exe:...`) populated by this template.
    pub app_keys: &'static [&'static str],
    /// Button and thumbwheel action overrides applied to every selector in `app_keys`.
    pub bindings: &'static [(ButtonId, Action)],
    /// Optional per-application sensor DPI override.
    pub dpi_override: Option<Dpi>,
    /// Optional per-application SmartShift wheel mode override.
    pub smartshift_override: Option<SmartShift>,
}

const FREE_SPIN_SMARTSHIFT: SmartShift = SmartShift {
    mode: WheelMode::Free,
    auto_disengage: SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT),
    tunable_torque: None,
};

const WEB_BROWSER_APPS: &[&str] = &["exe:msedge.exe", "exe:chrome.exe", "exe:firefox.exe"];
const WEB_BROWSER_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::BrowserBack),
    (ButtonId::Forward, Action::BrowserForward),
    (ButtonId::MiddleClick, Action::MiddleClick),
    (ButtonId::GestureButton, Action::ReopenTab),
    (ButtonId::ThumbwheelScrollUp, Action::PrevTab),
    (ButtonId::ThumbwheelScrollDown, Action::NextTab),
];

const CODE_EDITOR_APPS: &[&str] = &["exe:code.exe"];
const CODE_EDITOR_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::BrowserBack),
    (ButtonId::Forward, Action::BrowserForward),
    (ButtonId::GestureButton, Action::Find),
    (ButtonId::ThumbwheelScrollUp, Action::PrevTab),
    (ButtonId::ThumbwheelScrollDown, Action::NextTab),
];

const SPREADSHEET_APPS: &[&str] = &["exe:excel.exe"];
const SPREADSHEET_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::ThumbwheelScrollUp, Action::HorizontalScrollLeft),
    (
        ButtonId::ThumbwheelScrollDown,
        Action::HorizontalScrollRight,
    ),
];

const CREATIVE_DESIGN_APPS: &[&str] = &["exe:Photoshop.exe"];
const CREATIVE_DESIGN_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::GestureButton, Action::ZoomReset),
    (ButtonId::ThumbwheelScrollUp, Action::BrushSizeUp),
    (ButtonId::ThumbwheelScrollDown, Action::BrushSizeDown),
];

const VIDEO_EDITING_APPS: &[&str] = &["exe:Resolve.exe"];
const VIDEO_EDITING_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::MiddleClick, Action::PlayPause),
    (ButtonId::ThumbwheelScrollUp, Action::ZoomIn),
    (ButtonId::ThumbwheelScrollDown, Action::ZoomOut),
];

const MEETINGS_APPS: &[&str] = &["exe:ms-teams.exe"];
const MEETINGS_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::ToggleMicMute),
    (ButtonId::Forward, Action::EmojiPicker),
    (ButtonId::ThumbwheelScrollUp, Action::VolumeUp),
    (ButtonId::ThumbwheelScrollDown, Action::VolumeDown),
];

/// Built-in Windows 11 starter templates in UI catalog order.
pub const STARTER_TEMPLATES: &[StarterAppTemplate] = &[
    StarterAppTemplate {
        id: "web-browsers",
        name: "Web Browsers",
        description: "Tab cycling on the thumbwheel, history navigation, and reopen tab for Edge, Chrome, and Firefox.",
        app_keys: WEB_BROWSER_APPS,
        bindings: WEB_BROWSER_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
    },
    StarterAppTemplate {
        id: "code-editors",
        name: "Code Editors",
        description: "Navigate back/forward, cycle editor tabs with the thumbwheel, and open search in VS Code.",
        app_keys: CODE_EDITOR_APPS,
        bindings: CODE_EDITOR_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
    },
    StarterAppTemplate {
        id: "spreadsheets",
        name: "Spreadsheets",
        description: "Horizontal worksheet scrolling, Undo/Redo side buttons, and Free-Spin SmartShift for Excel.",
        app_keys: SPREADSHEET_APPS,
        bindings: SPREADSHEET_BINDINGS,
        dpi_override: None,
        smartshift_override: Some(FREE_SPIN_SMARTSHIFT),
    },
    StarterAppTemplate {
        id: "creative-design",
        name: "Creative Design",
        description: "1600 DPI precision override, Brush Size thumbwheel, Undo/Redo, and Zoom Reset for Photoshop.",
        app_keys: CREATIVE_DESIGN_APPS,
        bindings: CREATIVE_DESIGN_BINDINGS,
        dpi_override: Some(Dpi::new(1600)),
        smartshift_override: None,
    },
    StarterAppTemplate {
        id: "video-editing",
        name: "Video Editing",
        description: "Timeline zoom on the thumbwheel, Play/Pause on middle click, and Undo/Redo for DaVinci Resolve.",
        app_keys: VIDEO_EDITING_APPS,
        bindings: VIDEO_EDITING_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
    },
    StarterAppTemplate {
        id: "meetings",
        name: "Meetings",
        description: "Instant microphone mute toggle, reactions picker, and volume control for Microsoft Teams.",
        app_keys: MEETINGS_APPS,
        bindings: MEETINGS_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
    },
];

/// Return the full catalog of curated Windows 11 starter templates.
#[must_use]
pub const fn starter_templates() -> &'static [StarterAppTemplate] {
    STARTER_TEMPLATES
}

/// Look up a [`StarterAppTemplate`] by its `id`.
#[must_use]
pub fn starter_template_by_id(template_id: &str) -> Option<&'static StarterAppTemplate> {
    STARTER_TEMPLATES.iter().find(|tpl| tpl.id == template_id)
}

/// Build the curated per-application [`ActionRingLayout`] for `template_id`,
/// including 2-way analog adjustment bubbles tailored to that workflow.
#[expect(
    clippy::expect_used,
    reason = "starter template actions are statically known to satisfy RingAction's invariant"
)]
fn starter_ring_entry(
    action: Action,
    adjust: Option<RingAdjustSpec>,
    keep_open: bool,
) -> ActionRingEntry {
    let validated = RingAction::new(action).expect("valid starter ring action");
    let mut entry = match adjust {
        Some(spec) => ActionRingEntry::with_adjust(validated, spec),
        None => ActionRingEntry::new(validated),
    };
    if keep_open {
        entry.set_keep_open(true);
    }
    entry
}

fn plain_ring_entry(action: Action) -> ActionRingEntry {
    starter_ring_entry(action, None, false)
}

fn adjustable_ring_entry(action: Action, adjust: RingAdjustSpec) -> ActionRingEntry {
    starter_ring_entry(action, Some(adjust), false)
}

#[must_use]
pub fn starter_template_ring_layout(template_id: &str) -> Option<ActionRingLayout> {
    let entries = match template_id {
        "web-browsers" | "code-editors" | "spreadsheets" => {
            office_starter_ring_entries(template_id)?
        }
        "creative-design" | "video-editing" | "meetings" => {
            media_starter_ring_entries(template_id)?
        }
        _ => return None,
    };
    Some(ActionRingLayout {
        slots: BTreeMap::from(entries),
    })
}

fn office_starter_ring_entries(
    template_id: &str,
) -> Option<[(ActionRingSlot, ActionRingEntry); 8]> {
    use ActionRingSlot as S;
    match template_id {
        "web-browsers" => Some([
            (S::Top, plain_ring_entry(Action::NewTab)),
            (
                S::TopRight,
                adjustable_ring_entry(Action::NewTab, RingAdjustSpec::BrowserTabs),
            ),
            (S::Right, plain_ring_entry(Action::BrowserForward)),
            (
                S::BottomRight,
                adjustable_ring_entry(Action::ZoomReset, RingAdjustSpec::Zoom),
            ),
            (S::Bottom, plain_ring_entry(Action::CloseTab)),
            (S::BottomLeft, plain_ring_entry(Action::ReopenTab)),
            (S::Left, plain_ring_entry(Action::BrowserBack)),
            (S::TopLeft, plain_ring_entry(Action::Find)),
        ]),
        "code-editors" => Some([
            (S::Top, plain_ring_entry(Action::Save)),
            (
                S::TopRight,
                adjustable_ring_entry(Action::NewTab, RingAdjustSpec::BrowserTabs),
            ),
            (S::Right, plain_ring_entry(Action::Paste)),
            (
                S::BottomRight,
                adjustable_ring_entry(Action::ZoomReset, RingAdjustSpec::Zoom),
            ),
            (S::Bottom, plain_ring_entry(Action::Find)),
            (S::BottomLeft, plain_ring_entry(Action::Undo)),
            (S::Left, plain_ring_entry(Action::Copy)),
            (S::TopLeft, plain_ring_entry(Action::Redo)),
        ]),
        "spreadsheets" => Some([
            (S::Top, plain_ring_entry(Action::Save)),
            (S::TopRight, plain_ring_entry(Action::Copy)),
            (
                S::Right,
                adjustable_ring_entry(Action::MiddleClick, RingAdjustSpec::HorizontalScroll),
            ),
            (
                S::BottomRight,
                adjustable_ring_entry(Action::ZoomReset, RingAdjustSpec::Zoom),
            ),
            (S::Bottom, plain_ring_entry(Action::Find)),
            (S::BottomLeft, plain_ring_entry(Action::Undo)),
            (S::Left, plain_ring_entry(Action::Paste)),
            (S::TopLeft, plain_ring_entry(Action::Redo)),
        ]),
        _ => None,
    }
}

fn media_starter_ring_entries(
    template_id: &str,
) -> Option<[(ActionRingSlot, ActionRingEntry); 8]> {
    use ActionRingSlot as S;
    match template_id {
        "creative-design" => Some([
            (S::Top, plain_ring_entry(Action::Save)),
            (
                S::TopRight,
                adjustable_ring_entry(Action::Undo, RingAdjustSpec::BrushSize),
            ),
            (
                S::Right,
                adjustable_ring_entry(Action::ZoomReset, RingAdjustSpec::Zoom),
            ),
            (
                S::BottomRight,
                adjustable_ring_entry(Action::CycleDpiPresets, RingAdjustSpec::MouseDpi),
            ),
            (S::Bottom, plain_ring_entry(Action::CaptureRegion)),
            (S::BottomLeft, plain_ring_entry(Action::Undo)),
            (S::Left, plain_ring_entry(Action::Copy)),
            (S::TopLeft, plain_ring_entry(Action::Redo)),
        ]),
        "video-editing" => Some([
            (S::Top, plain_ring_entry(Action::PlayPause)),
            (
                S::TopRight,
                adjustable_ring_entry(Action::ZoomReset, RingAdjustSpec::Zoom),
            ),
            (
                S::Right,
                adjustable_ring_entry(Action::MiddleClick, RingAdjustSpec::HorizontalScroll),
            ),
            (
                S::BottomRight,
                adjustable_ring_entry(Action::MuteVolume, RingAdjustSpec::SystemVolume),
            ),
            (S::Bottom, plain_ring_entry(Action::Save)),
            (S::BottomLeft, plain_ring_entry(Action::Undo)),
            (S::Left, plain_ring_entry(Action::Cut)),
            (S::TopLeft, plain_ring_entry(Action::Redo)),
        ]),
        "meetings" => Some([
            (
                S::Top,
                starter_ring_entry(Action::ToggleMicMute, None, true),
            ),
            (S::TopRight, plain_ring_entry(Action::EmojiPicker)),
            (
                S::Right,
                adjustable_ring_entry(Action::MuteVolume, RingAdjustSpec::SystemVolume),
            ),
            (S::BottomRight, plain_ring_entry(Action::CaptureRegion)),
            (S::Bottom, plain_ring_entry(Action::ShowDesktop)),
            (S::BottomLeft, plain_ring_entry(Action::Paste)),
            (S::Left, plain_ring_entry(Action::Copy)),
            (S::TopLeft, plain_ring_entry(Action::VoiceTyping)),
        ]),
        _ => None,
    }
}

/// Apply the starter template named `template_id` onto `device_key` inside
/// `config`. Returns `true` when the template existed and was applied.
pub fn apply_starter_template(config: &mut Config, device_key: &str, template_id: &str) -> bool {
    let Some(template) = starter_template_by_id(template_id) else {
        return false;
    };
    let ring_layout = starter_template_ring_layout(template_id);
    for &app_key in template.app_keys {
        for (button, action) in template.bindings {
            config.set_per_app_binding(device_key, app_key, *button, Some(action.clone()));
        }
        if let Some(dpi) = template.dpi_override {
            config.set_per_app_dpi(device_key, app_key, Some(dpi));
        }
        if let Some(smartshift) = template.smartshift_override {
            config.set_per_app_smartshift(device_key, app_key, Some(smartshift));
        }
        if let Some(layout) = &ring_layout {
            config
                .target_action_ring_mut(Some(device_key))
                .per_app
                .insert(app_key.to_owned(), layout.clone());
        }
    }
    true
}

impl Config {
    /// Apply a curated [`StarterAppTemplate`] by `template_id` onto `device_key`.
    pub fn apply_starter_template(&mut self, device_key: &str, template_id: &str) -> bool {
        apply_starter_template(self, device_key, template_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_templates_apply_bindings_dpi_and_smartshift_overrides() {
        let mut cfg = Config::default();
        let dev = "unit:mx3s";

        assert!(!apply_starter_template(&mut cfg, dev, "nonexistent"));

        assert!(apply_starter_template(&mut cfg, dev, "web-browsers"));
        for browser in ["exe:msedge.exe", "exe:chrome.exe", "exe:firefox.exe"] {
            assert!(cfg.per_app_overrides(dev, browser).is_some());
        }

        assert!(apply_starter_template(&mut cfg, dev, "spreadsheets"));
        assert_eq!(
            cfg.per_app_smartshift_override(dev, "exe:excel.exe")
                .map(|s| s.mode),
            Some(WheelMode::Free)
        );

        assert!(apply_starter_template(&mut cfg, dev, "creative-design"));
        assert_eq!(
            cfg.per_app_dpi_override(dev, "exe:Photoshop.exe"),
            Some(Dpi::new(1600))
        );
        let ps_bindings = cfg
            .per_app_overrides(dev, "exe:Photoshop.exe")
            .expect("photoshop bindings");
        assert_eq!(
            ps_bindings.get(&ButtonId::ThumbwheelScrollUp),
            Some(&Action::BrushSizeUp)
        );
        assert_eq!(
            ps_bindings.get(&ButtonId::ThumbwheelScrollDown),
            Some(&Action::BrushSizeDown)
        );
        // Verify live lowercase Windows ForegroundApp paths match exe:Photoshop.exe too!
        let dev_cfg = &cfg.devices[dev];
        assert_eq!(
            dev_cfg.effective_dpi_for_app(
                &cfg.apps,
                "receiver:bolt:slot:1",
                Some(r"c:\program files\adobe\adobe photoshop 2025\photoshop.exe")
            ),
            Some(Dpi::new(1600))
        );

        assert!(apply_starter_template(&mut cfg, dev, "code-editors"));
        assert!(cfg.per_app_overrides(dev, "exe:code.exe").is_some());

        assert!(apply_starter_template(&mut cfg, dev, "video-editing"));
        assert!(cfg.per_app_overrides(dev, "exe:Resolve.exe").is_some());

        assert!(apply_starter_template(&mut cfg, dev, "meetings"));
        let teams = cfg
            .per_app_overrides(dev, "exe:ms-teams.exe")
            .expect("teams bindings");
        assert_eq!(teams.get(&ButtonId::Back), Some(&Action::ToggleMicMute));
        let ring = cfg.action_ring(dev);
        for app_key in [
            "exe:msedge.exe",
            "exe:code.exe",
            "exe:excel.exe",
            "exe:Photoshop.exe",
            "exe:Resolve.exe",
            "exe:ms-teams.exe",
        ] {
            assert!(
                ring.per_app.contains_key(app_key),
                "starter template must populate per-app Actions Ring layout for {app_key}"
            );
        }
        assert_eq!(
            ring.per_app["exe:Photoshop.exe"].slots[&ActionRingSlot::TopRight].adjust(),
            Some(&RingAdjustSpec::BrushSize)
        );
        assert!(ring.per_app["exe:ms-teams.exe"].slots[&ActionRingSlot::Top].keep_open());
    }
}
