//! Curated Windows 11 application starter templates for one-click per-app
//! button bindings, thumbwheel controls, DPI overrides, SmartShift wheel
//! modes, Actions Ring layouts, and `0x4600 Crown` rotary tool cycles.

use std::collections::BTreeMap;

use super::{Config, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmartShift, WheelMode};
use crate::binding::{
    Action, ActionRingConfig, ActionRingEntry, ActionRingLayout, ActionRingSlot, Binding, ButtonId,
    RingAction, RingAdjustSpec,
};
use crate::device::{Capabilities, DeviceKind};
use crate::hid::{CrownConfig, Dpi, SmartShiftAutoDisengage};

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
    /// Optional multi-tool `0x4600 Crown` rotary cycle seeded on Crown-capable keyboards.
    pub crown_tools: &'static [RingAdjustSpec],
}

const FREE_SPIN_SMARTSHIFT: SmartShift = SmartShift {
    mode: WheelMode::Free,
    auto_disengage: SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT),
    tunable_torque: None,
};

const CREATIVE_CROWN_TOOLS: &[RingAdjustSpec] = &[
    RingAdjustSpec::BrushSize,
    RingAdjustSpec::Zoom,
    RingAdjustSpec::HorizontalScroll,
];

const TIMELINE_CROWN_TOOLS: &[RingAdjustSpec] = &[
    RingAdjustSpec::HorizontalScroll,
    RingAdjustSpec::Zoom,
    RingAdjustSpec::SystemVolume,
];

const WEB_BROWSER_APPS: &[&str] = &["exe:msedge.exe", "exe:chrome.exe", "exe:firefox.exe"];
const WEB_BROWSER_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::BrowserBack),
    (ButtonId::Forward, Action::BrowserForward),
    (ButtonId::MiddleClick, Action::MiddleClick),
    (ButtonId::GestureButton, Action::ReopenTab),
    (ButtonId::ThumbwheelScrollUp, Action::PrevTab),
    (ButtonId::ThumbwheelScrollDown, Action::NextTab),
];

const BRAVE_BROWSER_APPS: &[&str] = &["exe:brave.exe"];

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

const WORD_PROCESSING_APPS: &[&str] = &["exe:winword.exe"];
const WORD_PROCESSING_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Copy),
    (ButtonId::Forward, Action::Paste),
    (ButtonId::GestureButton, Action::Find),
    (ButtonId::ThumbwheelScrollUp, Action::ZoomIn),
    (ButtonId::ThumbwheelScrollDown, Action::ZoomOut),
];

const PRESENTATIONS_APPS: &[&str] = &["exe:powerpnt.exe"];
const PRESENTATIONS_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::GestureButton, Action::ZoomReset),
    (ButtonId::ThumbwheelScrollUp, Action::ZoomIn),
    (ButtonId::ThumbwheelScrollDown, Action::ZoomOut),
];

const CREATIVE_DESIGN_APPS: &[&str] = &["exe:Photoshop.exe"];
const CREATIVE_DESIGN_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::GestureButton, Action::ZoomReset),
    (ButtonId::ThumbwheelScrollUp, Action::BrushSizeUp),
    (ButtonId::ThumbwheelScrollDown, Action::BrushSizeDown),
];

const GIMP_IMAGE_APPS: &[&str] = &["exe:gimp-2.10.exe", "exe:gimp-3.0.exe", "exe:gimp.exe"];

const VIDEO_EDITING_APPS: &[&str] = &["exe:Resolve.exe"];
const VIDEO_EDITING_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::MiddleClick, Action::PlayPause),
    (ButtonId::ThumbwheelScrollUp, Action::ZoomIn),
    (ButtonId::ThumbwheelScrollDown, Action::ZoomOut),
];

const PREMIERE_PRO_APPS: &[&str] = &["exe:Adobe Premiere Pro.exe"];
const PREMIERE_PRO_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::MiddleClick, Action::PlayPause),
    (ButtonId::ThumbwheelScrollUp, Action::HorizontalScrollLeft),
    (
        ButtonId::ThumbwheelScrollDown,
        Action::HorizontalScrollRight,
    ),
];

const BLENDER_3D_APPS: &[&str] = &["exe:blender.exe"];
const BLENDER_3D_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::MiddleClick, Action::MiddleClick),
    (ButtonId::ThumbwheelScrollUp, Action::ZoomIn),
    (ButtonId::ThumbwheelScrollDown, Action::ZoomOut),
];

const AUDACITY_AUDIO_APPS: &[&str] = &["exe:Audacity.exe"];
const AUDACITY_AUDIO_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::Undo),
    (ButtonId::Forward, Action::Redo),
    (ButtonId::MiddleClick, Action::PlayPause),
    (ButtonId::ThumbwheelScrollUp, Action::ZoomIn),
    (ButtonId::ThumbwheelScrollDown, Action::ZoomOut),
];

const MEETINGS_APPS: &[&str] = &["exe:ms-teams.exe", "exe:Teams.exe"];
const MEETINGS_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::ToggleMicMute),
    (ButtonId::Forward, Action::EmojiPicker),
    (ButtonId::ThumbwheelScrollUp, Action::VolumeUp),
    (ButtonId::ThumbwheelScrollDown, Action::VolumeDown),
];

const ZOOM_MEETINGS_APPS: &[&str] = &["exe:Zoom.exe"];
const DISCORD_APPS: &[&str] = &["exe:Discord.exe"];

const SPOTIFY_APPS: &[&str] = &["exe:Spotify.exe"];
const MEDIA_PLAYER_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::PrevTrack),
    (ButtonId::Forward, Action::NextTrack),
    (ButtonId::MiddleClick, Action::PlayPause),
    (ButtonId::ThumbwheelScrollUp, Action::VolumeUp),
    (ButtonId::ThumbwheelScrollDown, Action::VolumeDown),
];

const VLC_MEDIA_APPS: &[&str] = &["exe:vlc.exe"];

const OBSIDIAN_NOTES_APPS: &[&str] = &["exe:Obsidian.exe"];
const OBSIDIAN_NOTES_BINDINGS: &[(ButtonId, Action)] = &[
    (ButtonId::Back, Action::BrowserBack),
    (ButtonId::Forward, Action::BrowserForward),
    (ButtonId::GestureButton, Action::Find),
    (ButtonId::ThumbwheelScrollUp, Action::PrevTab),
    (ButtonId::ThumbwheelScrollDown, Action::NextTab),
];

/// Built-in Windows 11 starter templates in UI catalog order (`18` workflows).
pub const STARTER_TEMPLATES: &[StarterAppTemplate] = &[
    StarterAppTemplate {
        id: "web-browsers",
        name: "Web Browsers",
        description: "Tab cycling on the thumbwheel, history navigation, and reopen tab for Edge, Chrome, and Firefox.",
        app_keys: WEB_BROWSER_APPS,
        bindings: WEB_BROWSER_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "brave-browser",
        name: "Brave Browser",
        description: "Tab cycling on the thumbwheel, history navigation, and quick tab recovery for Brave.",
        app_keys: BRAVE_BROWSER_APPS,
        bindings: WEB_BROWSER_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "code-editors",
        name: "Code Editors",
        description: "Navigate back/forward, cycle editor tabs with the thumbwheel, and open search in VS Code.",
        app_keys: CODE_EDITOR_APPS,
        bindings: CODE_EDITOR_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "obsidian-notes",
        name: "Obsidian Notes",
        description: "Note history navigation, quick search, and pane tab cycling for Obsidian.",
        app_keys: OBSIDIAN_NOTES_APPS,
        bindings: OBSIDIAN_NOTES_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "spreadsheets",
        name: "Spreadsheets",
        description: "Horizontal worksheet scrolling, Undo/Redo side buttons, and Free-Spin SmartShift for Excel.",
        app_keys: SPREADSHEET_APPS,
        bindings: SPREADSHEET_BINDINGS,
        dpi_override: None,
        smartshift_override: Some(FREE_SPIN_SMARTSHIFT),
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "word-processing",
        name: "Microsoft Word",
        description: "Copy/Paste side buttons, document zoom on the thumbwheel, and Free-Spin reading for Word.",
        app_keys: WORD_PROCESSING_APPS,
        bindings: WORD_PROCESSING_BINDINGS,
        dpi_override: None,
        smartshift_override: Some(FREE_SPIN_SMARTSHIFT),
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "presentations",
        name: "Microsoft PowerPoint",
        description: "Slide canvas zoom on the thumbwheel, Undo/Redo side buttons, and Zoom Reset for PowerPoint.",
        app_keys: PRESENTATIONS_APPS,
        bindings: PRESENTATIONS_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "creative-design",
        name: "Creative Design",
        description: "1600 DPI precision override, Brush Size thumbwheel, Undo/Redo, and Crown tool cycle for Photoshop.",
        app_keys: CREATIVE_DESIGN_APPS,
        bindings: CREATIVE_DESIGN_BINDINGS,
        dpi_override: Some(Dpi::new(1600)),
        smartshift_override: None,
        crown_tools: CREATIVE_CROWN_TOOLS,
    },
    StarterAppTemplate {
        id: "gimp-image",
        name: "GIMP Image Editor",
        description: "1600 DPI precision override, Brush Size thumbwheel, Undo/Redo, and Zoom Reset for GIMP.",
        app_keys: GIMP_IMAGE_APPS,
        bindings: CREATIVE_DESIGN_BINDINGS,
        dpi_override: Some(Dpi::new(1600)),
        smartshift_override: None,
        crown_tools: CREATIVE_CROWN_TOOLS,
    },
    StarterAppTemplate {
        id: "video-editing",
        name: "Video Editing",
        description: "Timeline zoom on the thumbwheel, Play/Pause on middle click, and Undo/Redo for DaVinci Resolve.",
        app_keys: VIDEO_EDITING_APPS,
        bindings: VIDEO_EDITING_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: TIMELINE_CROWN_TOOLS,
    },
    StarterAppTemplate {
        id: "premiere-pro",
        name: "Adobe Premiere Pro",
        description: "Horizontal timeline scrubbing, Play/Pause middle click, Undo/Redo, and Crown timeline cycle.",
        app_keys: PREMIERE_PRO_APPS,
        bindings: PREMIERE_PRO_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: TIMELINE_CROWN_TOOLS,
    },
    StarterAppTemplate {
        id: "blender-3d",
        name: "Blender 3D",
        description: "Preserves native Middle Click 3D orbit, Undo/Redo side buttons, and viewport zoom on the thumbwheel.",
        app_keys: BLENDER_3D_APPS,
        bindings: BLENDER_3D_BINDINGS,
        dpi_override: Some(Dpi::new(1600)),
        smartshift_override: None,
        crown_tools: CREATIVE_CROWN_TOOLS,
    },
    StarterAppTemplate {
        id: "audacity-audio",
        name: "Audacity Audio",
        description: "Waveform zoom on the thumbwheel, Play/Pause transport on middle click, and Undo/Redo.",
        app_keys: AUDACITY_AUDIO_APPS,
        bindings: AUDACITY_AUDIO_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: TIMELINE_CROWN_TOOLS,
    },
    StarterAppTemplate {
        id: "meetings",
        name: "Meetings",
        description: "Instant microphone mute toggle, reactions picker, and volume control for Microsoft Teams.",
        app_keys: MEETINGS_APPS,
        bindings: MEETINGS_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "zoom-meetings",
        name: "Zoom Workplace",
        description: "One-click microphone mute toggle, emoji reactions, and speaker volume on the thumbwheel.",
        app_keys: ZOOM_MEETINGS_APPS,
        bindings: MEETINGS_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "discord",
        name: "Discord",
        description: "Quick microphone mute toggle, emoji picker, and voice volume control on the thumbwheel.",
        app_keys: DISCORD_APPS,
        bindings: MEETINGS_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "spotify",
        name: "Spotify",
        description: "Previous/Next track side buttons, Play/Pause middle click, and smooth volume thumbwheel.",
        app_keys: SPOTIFY_APPS,
        bindings: MEDIA_PLAYER_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
    },
    StarterAppTemplate {
        id: "vlc-media",
        name: "VLC Media Player",
        description: "Previous/Next chapter or track on side buttons, Play/Pause middle click, and volume thumbwheel.",
        app_keys: VLC_MEDIA_APPS,
        bindings: MEDIA_PLAYER_BINDINGS,
        dpi_override: None,
        smartshift_override: None,
        crown_tools: &[],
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

/// Build the curated per-application [`ActionRingLayout`] for `template_id`,
/// including 2-way analog adjustment bubbles tailored to that workflow.
#[must_use]
pub fn starter_template_ring_layout(template_id: &str) -> Option<ActionRingLayout> {
    let entries = match template_id {
        "web-browsers" | "brave-browser" => browser_ring_entries(),
        "code-editors" | "obsidian-notes" => editor_ring_entries(),
        "spreadsheets" | "word-processing" | "presentations" => document_ring_entries(),
        "creative-design" | "gimp-image" | "blender-3d" => creative_ring_entries(),
        "video-editing" | "premiere-pro" | "audacity-audio" => timeline_ring_entries(),
        "meetings" | "zoom-meetings" | "discord" => meeting_ring_entries(),
        "spotify" | "vlc-media" => media_player_ring_entries(),
        _ => return None,
    };
    Some(ActionRingLayout {
        slots: BTreeMap::from(entries),
    })
}

fn browser_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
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
    ]
}

fn editor_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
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
    ]
}

fn document_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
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
    ]
}

fn creative_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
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
    ]
}

fn timeline_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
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
    ]
}

fn meeting_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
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
    ]
}

fn media_player_ring_entries() -> [(ActionRingSlot, ActionRingEntry); 8] {
    use ActionRingSlot as S;
    [
        (
            S::Top,
            starter_ring_entry(Action::PlayPause, None, true),
        ),
        (
            S::TopRight,
            adjustable_ring_entry(Action::PlayPause, RingAdjustSpec::MediaTrack),
        ),
        (S::Right, plain_ring_entry(Action::NextTrack)),
        (
            S::BottomRight,
            adjustable_ring_entry(Action::MuteVolume, RingAdjustSpec::SystemVolume),
        ),
        (S::Bottom, plain_ring_entry(Action::MediaStop)),
        (S::BottomLeft, plain_ring_entry(Action::MuteVolume)),
        (S::Left, plain_ring_entry(Action::PrevTrack)),
        (S::TopLeft, plain_ring_entry(Action::ShowDesktop)),
    ]
}

/// Populate `ring.per_app` non-destructively for every application selector in
/// the starter template named `template_id`. Returns `true` when the template
/// existed and had a curated ring layout.
pub fn apply_starter_template_to_action_ring(
    ring: &mut ActionRingConfig,
    template_id: &str,
) -> bool {
    let Some(template) = starter_template_by_id(template_id) else {
        return false;
    };
    let Some(layout) = starter_template_ring_layout(template_id) else {
        return false;
    };
    for &app_key in template.app_keys {
        ring.per_app
            .entry(app_key.to_owned())
            .or_insert_with(|| layout.clone());
    }
    true
}

/// Apply the starter template named `template_id` onto `device_key` inside
/// `config`, respecting `kind` and `capabilities` so keyboards never receive
/// mouse button/DPI/SmartShift overrides and mice never receive `Crown` rotary
/// tool cycles. Returns `true` when the template existed and was applied.
pub fn apply_starter_template_for_device(
    config: &mut Config,
    device_key: &str,
    template_id: &str,
    kind: Option<DeviceKind>,
    capabilities: Option<Capabilities>,
) -> bool {
    let Some(template) = starter_template_by_id(template_id) else {
        return false;
    };

    apply_starter_template_to_action_ring(
        config.target_action_ring_mut(Some(device_key)),
        template_id,
    );

    if kind.is_some_and(DeviceKind::is_keyboard_family) {
        let has_crown = capabilities.is_some_and(|c| c.crown)
            || config
                .devices
                .get(device_key)
                .is_some_and(|d| d.crown.is_some());
        if has_crown && !template.crown_tools.is_empty() {
            let crown = config
                .devices
                .entry(device_key.to_owned())
                .or_default()
                .crown
                .get_or_insert_with(CrownConfig::default);
            for &app_key in template.app_keys {
                let prof = crown.per_app.entry(app_key.to_owned()).or_default();
                prof.tool_cycle = template.crown_tools.to_vec();
                if prof.turn_adjust.is_none() {
                    prof.turn_adjust = template.crown_tools.first().cloned();
                }
            }
        }
        return true;
    }

    let allow_thumbwheel = capabilities.is_none_or(|c| c.thumbwheel);
    let allow_dpi = capabilities.is_none_or(|c| c.pointer);
    let allow_smartshift = capabilities.is_none_or(|c| c.hires_wheel);

    for &app_key in template.app_keys {
        for (button, action) in template.bindings {
            if !allow_thumbwheel
                && matches!(
                    button,
                    ButtonId::ThumbwheelScrollUp | ButtonId::ThumbwheelScrollDown
                )
            {
                continue;
            }
            config.set_per_app_full_binding(
                device_key,
                app_key,
                *button,
                Some(Binding::Single(action.clone())),
            );
        }
        if allow_dpi && let Some(dpi) = template.dpi_override {
            config.set_per_app_dpi(device_key, app_key, Some(dpi));
        }
        if allow_smartshift && let Some(smartshift) = template.smartshift_override {
            config.set_per_app_smartshift(device_key, app_key, Some(smartshift));
        }
    }
    true
}

/// Apply the starter template named `template_id` onto `device_key` inside
/// `config`, inferring `kind` and `capabilities` from `device_key`'s persisted
/// [`DeviceIdentity`](crate::config::DeviceIdentity) when present. Returns
/// `true` when the template existed and was applied.
pub fn apply_starter_template(config: &mut Config, device_key: &str, template_id: &str) -> bool {
    let (kind, capabilities) = config
        .devices
        .get(device_key)
        .and_then(|d| d.identity.as_ref())
        .map_or((None, None), |id| (Some(id.kind), Some(id.capabilities)));
    apply_starter_template_for_device(config, device_key, template_id, kind, capabilities)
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
    fn starter_templates_catalog_has_18_workflows_with_complete_ring_layouts() {
        assert_eq!(STARTER_TEMPLATES.len(), 18);
        let mut ids = std::collections::BTreeSet::new();
        for tpl in STARTER_TEMPLATES {
            assert!(ids.insert(tpl.id), "duplicate template id {}", tpl.id);
            assert!(!tpl.app_keys.is_empty(), "{} has no app_keys", tpl.id);
            assert!(!tpl.bindings.is_empty(), "{} has no bindings", tpl.id);
            let ring = starter_template_ring_layout(tpl.id)
                .unwrap_or_else(|| panic!("missing ring layout for {}", tpl.id));
            assert_eq!(ring.slots.len(), 8, "{} ring must fill 8 slots", tpl.id);
        }
    }

    #[test]
    fn starter_templates_apply_bindings_dpi_smartshift_and_crown_tool_cycles() {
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
            Some(&Binding::Single(Action::BrushSizeUp))
        );
        assert_eq!(
            ps_bindings.get(&ButtonId::ThumbwheelScrollDown),
            Some(&Binding::Single(Action::BrushSizeDown))
        );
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
        assert_eq!(
            teams.get(&ButtonId::Back),
            Some(&Binding::Single(Action::ToggleMicMute))
        );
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

    #[test]
    fn starter_templates_respect_keyboard_capabilities() {
        use crate::config::DeviceIdentity;

        let mut cfg = Config::default();

        // (a) Non-Crown keyboard (`MX Mechanical`: `DeviceKind::Keyboard`, `crown: false`):
        //     writes ZERO mouse `per_app_bindings`, ZERO `per_app_dpi`, and ZERO `crown` overrides,
        //     while populating the per-app Actions Ring layout.
        let mx_mech = "serial:mxmech";
        cfg.set_device_identity(
            mx_mech,
            DeviceIdentity {
                display_name: "MX Mechanical".into(),
                model_info: None,
                codename: None,
                kind: DeviceKind::Keyboard,
                capabilities: Capabilities {
                    buttons: true,
                    backlight: true,
                    crown: false,
                    ..Capabilities::default()
                },
                light_capabilities: None,
                driver_id: None,
                registry_model_id: None,
                divertable_cids: Vec::new(),
                physical_layout: None,
            },
        );
        assert!(apply_starter_template(&mut cfg, mx_mech, "creative-design"));
        assert!(cfg.devices[mx_mech].per_app_bindings.is_empty());
        assert!(cfg.devices[mx_mech].per_app_dpi.is_empty());
        assert!(cfg.devices[mx_mech].per_app_smartshift.is_empty());
        assert!(cfg.devices[mx_mech].crown.is_none());
        assert!(cfg.action_ring.per_app.contains_key("exe:Photoshop.exe"));

        // (b) Craft keyboard (`DeviceKind::Keyboard`, `crown: true`) with custom device ring:
        //     writes `crown.per_app` `tool_cycle` + custom ring layout without mouse buttons/DPI.
        let craft = "serial:craft";
        cfg.set_use_custom_action_ring(craft, true);
        for tpl_id in ["creative-design", "premiere-pro"] {
            assert!(apply_starter_template_for_device(
                &mut cfg,
                craft,
                tpl_id,
                Some(DeviceKind::Keyboard),
                Some(Capabilities {
                    buttons: true,
                    crown: true,
                    ..Capabilities::default()
                }),
            ));
        }
        assert!(cfg.devices[craft].per_app_bindings.is_empty());
        assert!(cfg.devices[craft].per_app_dpi.is_empty());
        assert!(
            cfg.devices[craft]
                .action_ring
                .per_app
                .contains_key("exe:Photoshop.exe")
        );
        let craft_crown = cfg.devices[craft].crown.as_ref().expect("crown seeded");
        assert_eq!(
            craft_crown.effective_tools_for_app(&cfg.apps, Some("exe:Photoshop.exe")),
            vec![
                RingAdjustSpec::BrushSize,
                RingAdjustSpec::Zoom,
                RingAdjustSpec::HorizontalScroll,
            ]
        );
        assert_eq!(
            craft_crown
                .effective_tools_for_app(&cfg.apps, Some(r"c:\adobe\Adobe Premiere Pro.exe")),
            vec![
                RingAdjustSpec::HorizontalScroll,
                RingAdjustSpec::Zoom,
                RingAdjustSpec::SystemVolume,
            ]
        );
    }

    #[test]
    fn starter_templates_respect_mouse_capabilities() {
        let mut cfg = Config::default();

        // (c) Mouse with `DeviceKind::Mouse` (`thumbwheel: false`):
        //     writes mouse buttons + DPI without `crown`, and skips thumbwheel bindings
        //     only when `capabilities.thumbwheel == false`.
        let anywhere = "serial:mxanywhere3s";
        assert!(apply_starter_template_for_device(
            &mut cfg,
            anywhere,
            "creative-design",
            Some(DeviceKind::Mouse),
            Some(Capabilities {
                buttons: true,
                pointer: true,
                hires_wheel: true,
                thumbwheel: false,
                ..Capabilities::default()
            }),
        ));
        assert!(cfg.devices[anywhere].crown.is_none());
        assert_eq!(
            cfg.per_app_dpi_override(anywhere, "exe:Photoshop.exe"),
            Some(Dpi::new(1600))
        );
        let anywhere_ps = cfg
            .per_app_overrides(anywhere, "exe:Photoshop.exe")
            .expect("mouse bindings");
        assert_eq!(
            anywhere_ps.get(&ButtonId::Back),
            Some(&Binding::Single(Action::Undo))
        );
        assert!(!anywhere_ps.contains_key(&ButtonId::ThumbwheelScrollUp));

        // Bare unit-test mouse key without `identity`: writes full mouse bindings + DPI + SmartShift,
        // and never seeds `crown`.
        let bare_mouse = "unit:baremouse";
        assert!(apply_starter_template(&mut cfg, bare_mouse, "creative-design"));
        assert!(apply_starter_template(&mut cfg, bare_mouse, "spreadsheets"));
        assert!(cfg.devices[bare_mouse].crown.is_none());
        assert_eq!(
            cfg.per_app_dpi_override(bare_mouse, "exe:Photoshop.exe"),
            Some(Dpi::new(1600))
        );
        assert_eq!(
            cfg.per_app_smartshift_override(bare_mouse, "exe:excel.exe")
                .map(|s| s.mode),
            Some(WheelMode::Free)
        );
        assert!(
            cfg.per_app_overrides(bare_mouse, "exe:Photoshop.exe")
                .expect("bare mouse bindings")
                .contains_key(&ButtonId::ThumbwheelScrollUp)
        );
    }
}
