//! The Fluent 2 inspector beside the arrangement:
//! - For **This Computer**: Easy-Switch self-channels, edge transition guards
//!   (corner dead-zones, drag guard, fullscreen suppression, excluded apps),
//!   Bluetooth transition key buffer & software KVM, rich clipboard / deferred
//!   file streaming / cross-border drag and drop / receive folder, Wake-on-LAN,
//!   and inline two-step Flow reset.
//! - For a **Peer Computer**: live status, direct `Switch now` / `Wake PC (WoL)`
//!   actions, edge placement, following devices, Wake-on-LAN MAC address, and
//!   peer removal.

use gpui::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonGroup, ButtonVariant, ButtonVariants as _},
    dialog::DialogButtonProps,
    h_flex,
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::config::{FlowPeerName, FlowTransferMode};
use openlogi_core::device::DeviceKind;
use openlogi_ipc::{FlowLinkState, FlowPlatform};

use super::{FlowModel, FlowView, PeerModel, channel_segment, edge_label, link_dot, link_label};
use crate::state::{AppState, FlowDeviceRow, FlowHost};
use crate::ui::components::{Toggle, control_input};
use crate::ui::theme::{self, Palette, SelectableStyle as _, Typography as _};

const EDGES: [openlogi_core::config::FlowEdge; 4] = [
    openlogi_core::config::FlowEdge::Left,
    openlogi_core::config::FlowEdge::Right,
    openlogi_core::config::FlowEdge::Top,
    openlogi_core::config::FlowEdge::Bottom,
];

const DEADZONE_STEPS_PX: [u16; 4] = [16, 32, 48, 64];
const BUFFER_STEPS_MS: [u16; 4] = [750, 1_500, 2_500, 4_000];
const MAX_SIZE_STEPS_MIB: [u32; 5] = [100, 512, 1_024, 4_096, 0];

pub(super) fn panel(
    view: &FlowView,
    model: &FlowModel,
    selected: &FlowHost,
    pal: Palette,
    _window: &mut Window,
    cx: &mut Context<FlowView>,
) -> gpui::AnyElement {
    let body = match selected {
        FlowHost::Peer(name) => model
            .peer(name)
            .map(|peer| peer_section(view, model, peer, pal, cx)),
        FlowHost::This => None,
    }
    .unwrap_or_else(|| this_section(view, model, pal, cx));
    v_flex()
        .debug_selector(|| "flow-inspector".into())
        .flex_none()
        .w(px(364.))
        .h_full()
        .overflow_y_scrollbar()
        .id("flow-inspector")
        .border_l_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .p(theme::SCREEN_PAD.rems())
        .gap_4()
        .child(body)
        .into_any_element()
}

fn this_section(
    view: &FlowView,
    model: &FlowModel,
    pal: Palette,
    cx: &Context<FlowView>,
) -> gpui::AnyElement {
    v_flex()
        .gap_4()
        .child(div().text_heading().child(tr!("flow.this_computer")))
        .child(
            section(tr!("flow.self_channels"))
                .child(device_rows(model, &FlowHost::This, pal, cx))
                .child(caption(tr!("flow.self_channels_hint"), pal)),
        )
        .child(edge_guards_card(view, model, pal, cx))
        .child(keyboard_kvm_card(model, pal, cx))
        .child(clipboard_files_card(view, model, pal, cx))
        .child(network_reset_card(view, model, pal, cx))
        .into_any_element()
}

fn fluent_card(title: SharedString, pal: Palette) -> gpui::Div {
    v_flex()
        .p_3()
        .gap_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.muted.opacity(0.3))
        .child(div().text_subheading().child(title))
}

fn setting_toggle_row(
    selector: &'static str,
    title: SharedString,
    hint: Option<SharedString>,
    checked: bool,
    disabled: bool,
    pal: Palette,
    on_toggle: impl Fn(bool, &mut App) + 'static,
) -> gpui::Div {
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .justify_between()
                .child(div().flex_1().min_w_0().text_body().child(title.clone()))
                .child(
                    div().debug_selector(move || selector.into()).child(
                        Toggle::new(selector)
                            .selected(checked)
                            .disabled(disabled)
                            .accessibility_label(title)
                            .on_change(move |enabled, _, cx| on_toggle(*enabled, cx)),
                    ),
                ),
        )
        .when_some(hint, |col, text| col.child(caption(text, pal)))
}

#[expect(
    clippy::too_many_lines,
    reason = "renders corner deadzone presets, drag guard, fullscreen suppression, and excluded-app chip manager in one Fluent 2 card"
)]
fn edge_guards_card(
    view: &FlowView,
    model: &FlowModel,
    pal: Palette,
    cx: &Context<FlowView>,
) -> gpui::Div {
    let cfg = &model.config;
    let deadzone_group = ButtonGroup::new("flow-deadzone-group")
        .outline()
        .small()
        .children(DEADZONE_STEPS_PX.map(|step| {
            let chosen = cfg.corner_deadzone_px == step;
            let selector = format!("flow-deadzone-{step}");
            Button::new(SharedString::from(selector.clone()))
                .label(tr!("flow.deadzone_px", px => step.to_string()))
                .selected(chosen)
                .selected_segment(chosen, cx)
                .disabled(!cfg.block_corners)
                .debug_selector(move || selector.clone())
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_flow_corner_deadzone_px(step));
                })
        }));

    let excluded_chips: Vec<_> = cfg
        .excluded_apps
        .iter()
        .enumerate()
        .map(|(idx, app_name)| {
            let selector = format!("flow-excluded-app-remove-{idx}");
            let label = SharedString::from(app_name.clone());
            h_flex()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .text_caption()
                .child(div().max_w(px(180.)).truncate().child(label))
                .child(
                    Button::new(SharedString::from(selector.clone()))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .debug_selector(move || selector.clone())
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.commit_flow_remove_excluded_app(idx));
                        }),
                )
        })
        .collect();

    fluent_card(tr!("flow.edge_guards_section"), pal)
        .child(setting_toggle_row(
            "flow-block-corners",
            tr!("flow.block_corners"),
            Some(tr!("flow.block_corners_hint")),
            cfg.block_corners,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_block_corners(enabled));
            },
        ))
        .child(
            v_flex()
                .gap_1()
                .child(caption(tr!("flow.corner_deadzone"), pal))
                .child(deadzone_group),
        )
        .child(setting_toggle_row(
            "flow-block-dragging",
            tr!("flow.block_while_dragging"),
            Some(tr!("flow.block_while_dragging_hint")),
            cfg.block_while_dragging,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_block_while_dragging(enabled));
            },
        ))
        .child(setting_toggle_row(
            "flow-fullscreen-suppression",
            tr!("flow.fullscreen_suppression"),
            Some(tr!("flow.fullscreen_suppression_hint")),
            cfg.fullscreen_suppression,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| {
                    state.commit_flow_fullscreen_suppression(enabled)
                });
            },
        ))
        .child(setting_toggle_row(
            "flow-edge-highlight",
            tr!("classic_secrets.flow_edge_highlight_title"),
            Some(tr!("classic_secrets.flow_edge_highlight_description")),
            cfg.edge_highlight,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_edge_highlight(enabled));
            },
        ))
        .child(
            v_flex()
                .gap_1p5()
                .child(caption(tr!("flow.excluded_apps"), pal))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .debug_selector(|| "flow-excluded-app-input".into())
                                .child(control_input(&view.excluded_app_input).cleanable(true)),
                        )
                        .child(
                            Button::new("flow-excluded-app-add")
                                .outline()
                                .compact()
                                .label(tr!("flow.excluded_apps_add"))
                                .debug_selector(|| "flow-excluded-app-add".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_excluded_app(window, cx);
                                })),
                        ),
                )
                .when(!excluded_chips.is_empty(), |col| {
                    col.child(h_flex().flex_wrap().gap_1p5().children(excluded_chips))
                }),
        )
}

fn keyboard_kvm_card(model: &FlowModel, pal: Palette, cx: &Context<FlowView>) -> gpui::Div {
    let cfg = &model.config;
    let buffer_group = ButtonGroup::new("flow-buffer-group")
        .outline()
        .small()
        .children(BUFFER_STEPS_MS.map(|step_ms| {
            let chosen = cfg.transition_buffer_ms == step_ms;
            let selector = format!("flow-buffer-{step_ms}");
            Button::new(SharedString::from(selector.clone()))
                .label(tr!("flow.transition_buffer_ms", ms => step_ms.to_string()))
                .selected(chosen)
                .selected_segment(chosen, cx)
                .disabled(!cfg.transition_key_buffer)
                .debug_selector(move || selector.clone())
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_flow_transition_buffer_ms(step_ms));
                })
        }));

    fluent_card(tr!("flow.keyboard_section"), pal)
        .child(setting_toggle_row(
            "flow-transition-buffer",
            tr!("flow.transition_key_buffer"),
            Some(tr!("flow.transition_key_buffer_hint")),
            cfg.transition_key_buffer,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_transition_key_buffer(enabled));
            },
        ))
        .child(buffer_group)
        .child(setting_toggle_row(
            "flow-virtual-kvm",
            tr!("flow.virtual_keyboard_kvm"),
            Some(tr!("flow.virtual_keyboard_kvm_hint")),
            cfg.virtual_keyboard_kvm,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_virtual_keyboard_kvm(enabled));
            },
        ))
}

#[expect(
    clippy::too_many_lines,
    reason = "renders HTML/file sync toggles, transfer mode, max size presets, cross-border drag-drop, and receive-folder controls in one Fluent 2 card"
)]
fn clipboard_files_card(
    view: &FlowView,
    model: &FlowModel,
    pal: Palette,
    cx: &Context<FlowView>,
) -> gpui::Div {
    let cfg = &model.config;
    let sync_off = !cfg.clipboard_sync;
    let files_off = sync_off || !cfg.clipboard_files;

    let on_handoff = cfg.clipboard_transfer_mode == FlowTransferMode::OnHandoff;
    let transfer_group = ButtonGroup::new("flow-transfer-mode")
        .outline()
        .small()
        .child(
            Button::new("flow-transfer-on-handoff")
                .label(tr!("flow.transfer_on_handoff"))
                .selected(on_handoff)
                .selected_segment(on_handoff, cx)
                .disabled(files_off)
                .debug_selector(|| "flow-transfer-on-handoff".into())
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.commit_flow_transfer_mode(FlowTransferMode::OnHandoff)
                    });
                }),
        )
        .child(
            Button::new("flow-transfer-eager")
                .label(tr!("flow.transfer_eager"))
                .selected(!on_handoff)
                .selected_segment(!on_handoff, cx)
                .disabled(files_off)
                .debug_selector(|| "flow-transfer-eager".into())
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.commit_flow_transfer_mode(FlowTransferMode::Eager)
                    });
                }),
        );

    let size_group = ButtonGroup::new("flow-maxsize-group")
        .outline()
        .small()
        .children(MAX_SIZE_STEPS_MIB.map(|mib| {
            let chosen = cfg.max_file_size_mib == mib;
            let selector = format!("flow-maxsize-{mib}");
            let label = match mib {
                0 => tr!("flow.size_unlimited"),
                1_024.. => tr!("flow.size_gib", gib => (mib / 1_024).to_string()),
                _ => tr!("flow.size_mib", mib => mib.to_string()),
            };
            Button::new(SharedString::from(selector.clone()))
                .label(label)
                .selected(chosen)
                .selected_segment(chosen, cx)
                .disabled(files_off)
                .debug_selector(move || selector.clone())
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_flow_max_file_size_mib(mib));
                })
        }));

    let custom_dir_for_open = cfg.receive_directory.clone();

    fluent_card(tr!("flow.clipboard_section"), pal)
        .child(setting_toggle_row(
            "flow-clipboard-html",
            tr!("flow.clipboard_html"),
            None,
            cfg.clipboard_html,
            sync_off,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_clipboard_html(enabled));
            },
        ))
        .child(setting_toggle_row(
            "flow-clipboard-files",
            tr!("flow.clipboard_files"),
            None,
            cfg.clipboard_files,
            sync_off,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_clipboard_files(enabled));
            },
        ))
        .child(
            v_flex()
                .gap_1()
                .child(caption(tr!("flow.transfer_mode"), pal))
                .child(transfer_group),
        )
        .child(
            v_flex()
                .gap_1()
                .child(caption(tr!("flow.max_file_size"), pal))
                .child(size_group),
        )
        .child(setting_toggle_row(
            "flow-drag-drop",
            tr!("flow.drag_drop_enabled"),
            Some(tr!("flow.drag_drop_hint")),
            cfg.drag_drop_enabled,
            files_off,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_drag_drop_enabled(enabled));
            },
        ))
        .child(
            v_flex()
                .gap_1p5()
                .child(caption(tr!("flow.receive_directory"), pal))
                .child(
                    div()
                        .debug_selector(|| "flow-receive-dir-input".into())
                        .child(control_input(&view.receive_dir_input).cleanable(true)),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("flow-receive-dir-save")
                                .outline()
                                .small()
                                .label(tr!("common.save"))
                                .debug_selector(|| "flow-receive-dir-save".into())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_receive_dir(cx);
                                })),
                        )
                        .child(
                            Button::new("flow-receive-dir-reset")
                                .outline()
                                .small()
                                .label(tr!("flow.receive_directory_reset"))
                                .debug_selector(|| "flow-receive-dir-reset".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reset_receive_dir(window, cx);
                                })),
                        )
                        .child(
                            Button::new("flow-receive-dir-open")
                                .outline()
                                .small()
                                .label(tr!("common.open"))
                                .debug_selector(|| "flow-receive-dir-open".into())
                                .on_click(move |_, _, _| {
                                    if let Ok(dir) = openlogi_core::paths::resolve_flow_receive_dir(
                                        custom_dir_for_open.as_deref(),
                                    ) {
                                        let _ = std::fs::create_dir_all(&dir);
                                        open_folder_in_shell(&dir);
                                    }
                                }),
                        ),
                ),
        )
}

fn open_folder_in_shell(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

fn network_reset_card(
    view: &FlowView,
    model: &FlowModel,
    pal: Palette,
    cx: &Context<FlowView>,
) -> gpui::Div {
    let cfg = &model.config;
    fluent_card(tr!("flow.network_reset_section"), pal)
        .child(setting_toggle_row(
            "flow-wake-on-lan",
            tr!("flow.wake_on_lan"),
            Some(tr!("flow.wake_on_lan_hint")),
            cfg.wake_on_lan_enabled,
            false,
            pal,
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_flow_wake_on_lan_enabled(enabled));
            },
        ))
        .when(!view.reset_armed, |card| {
            card.child(
                h_flex().child(
                    Button::new("flow-reset-arm")
                        .outline()
                        .small()
                        .label(tr!("flow.reset_settings"))
                        .debug_selector(|| "flow-reset-arm".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reset_armed = true;
                            cx.notify();
                        })),
                ),
            )
        })
        .when(view.reset_armed, |card| {
            card.child(
                v_flex()
                    .gap_2()
                    .p_2()
                    .rounded(pal.control_radius)
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.panel)
                    .child(caption(tr!("flow.reset_confirm_hint"), pal))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("flow-reset-keep-peers")
                                    .outline()
                                    .small()
                                    .label(tr!("flow.reset_keep_peers"))
                                    .debug_selector(|| "flow-reset-keep-peers".into())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_armed = false;
                                        AppState::apply(cx, |state| state.commit_flow_reset(false));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("flow-reset-forget-peers")
                                    .danger()
                                    .small()
                                    .label(tr!("flow.reset_forget_peers"))
                                    .debug_selector(|| "flow-reset-forget-peers".into())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_armed = false;
                                        AppState::apply(cx, |state| state.commit_flow_reset(true));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("flow-reset-cancel")
                                    .ghost()
                                    .small()
                                    .label(tr!("common.cancel"))
                                    .debug_selector(|| "flow-reset-cancel".into())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_armed = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
        })
}

#[expect(
    clippy::too_many_lines,
    reason = "renders peer link metadata, KVM/status badges, direct switch/wake actions, edge picker, device channels, and Wake-on-LAN MAC editor"
)]
fn peer_section(
    view: &FlowView,
    model: &FlowModel,
    peer: &PeerModel,
    pal: Palette,
    cx: &Context<FlowView>,
) -> gpui::AnyElement {
    let name = SharedString::from(peer.name.to_string());
    let host = FlowHost::Peer(peer.name.clone());
    let is_connected = peer.link == Some(FlowLinkState::Connected);
    let can_switch = model.config.enabled && is_connected;
    let can_wake = model.config.wake_on_lan_enabled && !is_connected && peer.mac_address.is_some();

    let mut meta_parts = Vec::new();
    if let Some(ref host_name) = peer.machine_name
        && !host_name.trim().is_empty()
        && host_name != peer.name.as_str()
    {
        meta_parts.push(host_name.clone());
    }
    if let Some(os) = platform_name(peer.platform) {
        meta_parts.push(os.to_owned());
    }
    if peer.displays.len() >= 2 {
        meta_parts
            .push(tr!("flow.displays_count", count => peer.displays.len().to_string()).to_string());
    }
    let meta_line = (!meta_parts.is_empty()).then(|| SharedString::from(meta_parts.join(" · ")));

    let peer_for_switch = peer.name.clone();
    let peer_for_wake = peer.name.clone();

    v_flex()
        .gap_4()
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    div()
                        .text_heading()
                        .truncate()
                        .debug_selector(|| "flow-inspector-name".into())
                        .child(name.clone()),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .items_center()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(link_dot(peer.link))
                        .child(link_label(peer.link))
                        .when_some(meta_line, gpui::ParentElement::child)
                        .when(peer.kvm_active, |row| {
                            row.child(
                                div()
                                    .px_1p5()
                                    .rounded(pal.control_radius)
                                    .border_1()
                                    .border_color(theme::accent())
                                    .bg(theme::accent_tint())
                                    .text_color(theme::accent())
                                    .child(tr!("flow.kvm_badge")),
                            )
                        })
                        .when(peer.flow_enabled_on_peer == Some(false), |row| {
                            row.child(tr!("flow.peer_disabled_badge"))
                        }),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .pt_1()
                        .child(
                            Button::new("flow-peer-switch-now")
                                .outline()
                                .small()
                                .disabled(!can_switch)
                                .label(tr!("flow.switch_now"))
                                .debug_selector(|| "flow-peer-switch-now".into())
                                .on_click(move |_, _, cx| {
                                    let target = peer_for_switch.clone();
                                    AppState::apply(cx, |state| state.switch_flow_to_peer(&target));
                                }),
                        )
                        .child(
                            Button::new("flow-peer-wake")
                                .outline()
                                .small()
                                .disabled(!can_wake)
                                .label(tr!("flow.wake_computer"))
                                .debug_selector(|| "flow-peer-wake".into())
                                .on_click(move |_, _, cx| {
                                    let target = peer_for_wake.clone();
                                    AppState::apply(cx, |state| state.wake_flow_peer(&target));
                                }),
                        ),
                ),
        )
        .child(
            section(tr!("flow.position"))
                .child(edge_segment(peer, cx))
                .when(peer.edges.len() > 1, |section| {
                    section.child(caption(
                        tr!("flow.position_several", name => name.to_string()),
                        pal,
                    ))
                })
                .child(caption(
                    tr!("flow.position_hint", name => name.to_string()),
                    pal,
                )),
        )
        .child(
            section(tr!("flow.devices"))
                .child(device_rows(model, &host, pal, cx))
                .child(caption(tr!("flow.channels_hint"), pal)),
        )
        .child(
            section(tr!("flow.mac_address"))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .debug_selector(|| "flow-peer-mac-input".into())
                                .child(control_input(&view.peer_mac_input).cleanable(true)),
                        )
                        .child(
                            Button::new("flow-peer-mac-save")
                                .outline()
                                .compact()
                                .label(tr!("common.save"))
                                .debug_selector(|| "flow-peer-mac-save".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_peer_mac(window, cx);
                                })),
                        )
                        .when(peer.mac_address.is_some(), |row| {
                            row.child(
                                Button::new("flow-peer-mac-clear")
                                    .ghost()
                                    .compact()
                                    .label(tr!("common.clear"))
                                    .debug_selector(|| "flow-peer-mac-clear".into())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_peer_mac(window, cx);
                                    })),
                            )
                        }),
                )
                .when(view.peer_mac_invalid, |sec| {
                    sec.child(
                        div()
                            .debug_selector(|| "flow-peer-mac-error".into())
                            .text_caption()
                            .text_color(pal.text_danger)
                            .child(tr!("action_ring.custom_action_invalid_input")),
                    )
                })
                .child(caption(tr!("flow.mac_address_hint"), pal)),
        )
        .child(remove_button(&peer.name))
        .into_any_element()
}

const fn platform_name(platform: FlowPlatform) -> Option<&'static str> {
    match platform {
        FlowPlatform::Windows => Some("Windows"),
        FlowPlatform::Macos => Some("macOS"),
        FlowPlatform::Linux => Some("Linux"),
        FlowPlatform::Unknown => None,
    }
}

fn section(title: SharedString) -> gpui::Div {
    v_flex().gap_2().child(div().text_subheading().child(title))
}

fn caption(text: SharedString, pal: Palette) -> impl IntoElement {
    div().text_caption().text_color(pal.text_muted).child(text)
}

fn edge_segment(peer: &PeerModel, cx: &App) -> ButtonGroup {
    ButtonGroup::new("flow-edge")
        .outline()
        .children(EDGES.map(|edge| {
            let chosen = peer.edges.contains(&edge);
            let name = peer.name.clone();
            let selector = format!("flow-edge-{edge:?}");
            Button::new(SharedString::from(selector.clone()))
                .label(edge_label(edge))
                .selected(chosen)
                .selected_segment(chosen, cx)
                .debug_selector(move || selector.clone())
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_flow_edge(&name, edge));
                })
        }))
}

fn device_rows(model: &FlowModel, host: &FlowHost, pal: Palette, cx: &App) -> gpui::Div {
    if model.devices.is_empty() {
        return v_flex().child(caption(tr!("flow.no_devices"), pal));
    }
    v_flex().gap_3().children(
        model
            .devices
            .iter()
            .map(|device| device_row(device, host, pal, cx)),
    )
}

fn device_row(device: &FlowDeviceRow, host: &FlowHost, pal: Palette, cx: &App) -> impl IntoElement {
    let icon = if device.kind.is_some_and(DeviceKind::is_keyboard_family) {
        "action-icons/keyboard.svg"
    } else {
        "action-icons/mouse.svg"
    };
    // A peer row says which channel reaches this computer, the one the peer's
    // channel must differ from.
    let note = match (host, device.config.as_ref()) {
        _ if !device.switchable => Some(tr!("flow.device_cannot_switch")),
        (FlowHost::Peer(_), Some(config)) => Some(tr!(
            "flow.self_channel_note",
            channel => (config.self_slot().get() + 1).to_string(),
        )),
        _ => None,
    };
    h_flex()
        .gap_3()
        .items_center()
        .child(
            Icon::empty()
                .path(icon)
                .size_4()
                .flex_none()
                .text_color(pal.text_muted),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_body()
                        .truncate()
                        .child(SharedString::from(device.name.clone())),
                )
                .when_some(note, |col, note| col.child(caption(note, pal))),
        )
        .child(div().flex_none().child(channel_segment(device, host, cx)))
}

fn remove_button(peer: &FlowPeerName) -> impl IntoElement {
    let peer = peer.clone();
    h_flex().child(
        Button::new("flow-remove")
            .ghost()
            .icon(IconName::Delete)
            .label(tr!("flow.remove"))
            .debug_selector(|| "flow-remove".into())
            .on_click(move |_, window, cx| open_remove_confirmation(window, cx, peer.clone())),
    )
}

/// Confirm before forgetting a peer: its key goes, so using it again means
/// pairing again.
fn open_remove_confirmation(window: &mut Window, cx: &mut App, peer: FlowPeerName) {
    let name = peer.to_string();
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title(tr!("flow.remove_title", name => name.clone()))
            .description(tr!("flow.remove_body"))
            .button_props(
                DialogButtonProps::default()
                    .ok_text(tr!("flow.remove_confirm"))
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text(tr!("common.cancel"))
                    .show_cancel(true),
            )
            .on_ok({
                let peer = peer.clone();
                move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_flow_forget(&peer));
                    true
                }
            })
    });
}
