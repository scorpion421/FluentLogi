//! Lightweight GPUI host for the cursor-centred Actions Ring, the notices the
//! agent posts, and its transient keyboard indicators.
//!
//! This process is a pure IPC client. The agent owns HID++, session validation,
//! haptic output, and action execution; the overlay only renders the
//! agent-snapshotted actions and reports hover/activate/cancel interactions,
//! and draws whichever notices and indicators the agent says are current.

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

// `t!` resolves against a backend the invoking crate must generate itself, so
// both binaries expand `i18n!` over the one catalog in `openlogi-ui` - the same
// crate this one already depends on for locale negotiation.
rust_i18n::i18n!("../openlogi-ui/locales", fallback = "en");

mod backlight;
mod crown_hud;
mod dpi_scrub;
mod flow_edge_flash;
mod fluent;
mod hud_config;
mod ipc;
mod lock_key;
mod notice;
mod platform;
mod ring;
mod ring_keys;
mod session;
mod smooth_scroll;
mod status_toast;
mod tray_flyout;
#[cfg(target_os = "macos")]
mod warm_up;
mod windowing;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use tracing::{debug, warn};

use crate::ipc::OverlayCommand;
use crate::notice::NoticeShelf;
use crate::platform::RingPlacement;
use crate::ring::Geometry;
use crate::session::{
    ClickAwaySession, claim_the_role, close_all_ring_windows, close_ring_windows,
    spawn_click_away_dismissal,
};

#[expect(
    clippy::too_many_lines,
    reason = "the overlay bootstraps its independent IPC observation tasks"
)]
fn main() -> Result<()> {
    let (initial_log_level, initial_language) =
        openlogi_core::config::Config::load_or_default().map_or_else(
            |_| (openlogi_core::config::LogLevel::default(), None),
            |cfg| (cfg.app_settings.log_level, cfg.app_settings.language),
        );
    openlogi_core::logging::init_process("overlay", initial_log_level);

    openlogi_core::locale::activate(initial_language.as_deref());
    // Held for the whole run: dropping it hands the role to the replacement.
    let _tenancy = claim_the_role()?;
    let ipc::Handle {
        mut invocations,
        mut backlights,
        mut notices,
        mut lock_keys,
        mut smooth_scrolls,
        mut status_toasts,
        mut dpi_scrubs,
        mut crown_huds,
        mut flow_edge_flashes,
        mut tray_flyouts,
        commands,
    } = ipc::spawn();

    // GPUI 0.3.4 never releases a window's AccessKit adapter, and the adapter
    // keeps the window's view, renderer and Metal surfaces alive, so every
    // ring the overlay opened stayed in memory (#1741). The ring exposes no
    // accessibility roles, so the overlay runs without AccessKit.
    let mut app = gpui::Application::new_inaccessible(gpui_platform::current_platform(false))
        .with_assets(openlogi_ui::action_icons::ActionIcons);
    // Application construction establishes GPUI's NSApplication subclass.
    // Asking AppKit for its singleton sooner creates a plain NSApplication,
    // which lacks the `platform` ivar GPUI needs. Set Accessory policy now:
    // GPUI owns the singleton, but `app.run` has not finished launching yet.
    platform::configure_application();
    app = app.with_quit_mode(gpui::QuitMode::Explicit);
    if let Some(mode) = windowing::initial() {
        app = app.with_windowing(mode);
    }
    app.run(move |cx| {
        // GPUI's didFinishLaunching callback resets the policy to Regular.
        // Reapply the helper policy after that reset, without constructing
        // NSApplication before GPUI has installed its subclass.
        platform::configure_application();
        windowing::install(cx);
        #[cfg(target_os = "macos")]
        warm_up::warm_up(cx);
        let live_session = Arc::new(ClickAwaySession::new());
        spawn_click_away_dismissal(cx, Arc::clone(&live_session));
        let shelf = Rc::new(RefCell::new(NoticeShelf::default()));
        cx.spawn(async move |cx| {
            while let Some(observed) = notices.recv().await {
                openlogi_core::locale::activate(observed.language.as_deref());
                // Connect before the shelf records the list as shown, so a
                // list that could not be shown is still new the next time.
                if !observed.notices.is_empty()
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for a notice");
                    continue;
                }
                let Some(cards) = shelf.borrow_mut().observe(observed.notices) else {
                    continue;
                };
                cx.update(|cx| notice::present(cx, &shelf, &cards));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            // The agent's timer is the indicator's only clock: it reports
            // nothing showing when the time is up, or when it is gone.
            while let Some(observed) = lock_keys.recv().await {
                openlogi_core::locale::activate(observed.language.as_deref());
                if observed.shown.is_some()
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for a lock-key indicator");
                    continue;
                }
                cx.update(|cx| lock_key::present(cx, observed.shown));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(observed) = smooth_scrolls.recv().await {
                openlogi_core::locale::activate(observed.language.as_deref());
                if observed.shown.is_some()
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for a smooth-scrolling indicator");
                    continue;
                }
                cx.update(|cx| smooth_scroll::present(cx, observed.shown));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(observed) = status_toasts.recv().await {
                openlogi_core::locale::activate(observed.language.as_deref());
                if observed.shown.is_some()
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for a status toast");
                    continue;
                }
                cx.update(|cx| status_toast::present(cx, observed.shown));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(observed) = dpi_scrubs.recv().await {
                openlogi_core::locale::activate(observed.language.as_deref());
                if observed.shown.is_some()
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for the DPI scrub HUD");
                    continue;
                }
                let unit = observed.unit;
                cx.update(|cx| dpi_scrub::present(cx, observed.shown, unit));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            let mut last_sequence: Option<u64> = None;
            while let Some(observed) = flow_edge_flashes.recv().await {
                if let Some(flash) = &observed.flash {
                    if last_sequence == Some(flash.sequence) {
                        continue;
                    }
                    if let Err(error) = cx.update(windowing::connect).await {
                        warn!(%error, "could not connect to the display for a Flow edge highlight");
                        continue;
                    }
                    last_sequence = Some(flash.sequence);
                }
                cx.update(|cx| flow_edge_flash::present(cx, observed.flash));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(observed) = crown_huds.recv().await {
                openlogi_core::locale::activate(observed.language.as_deref());
                if observed.shown.is_some()
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for the Crown HUD");
                    continue;
                }
                cx.update(|cx| crown_hud::present(cx, observed.shown));
            }
        })
        .detach();
        let tray_commands = commands.clone();
        cx.spawn(async move |cx| {
            while let Some(observed) = tray_flyouts.recv().await {
                if let Some(invocation) = &observed {
                    openlogi_core::locale::activate(invocation.language.as_deref());
                    if let Err(error) = cx.update(windowing::connect).await {
                        warn!(%error, "could not connect to the display for the tray flyout");
                        let _ = tray_commands.send(OverlayCommand::TrayDismiss {
                            session_id: invocation.session_id,
                        });
                        continue;
                    }
                }
                let commands = tray_commands.clone();
                cx.update(|cx| tray_flyout::present(cx, observed, commands));
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(observed) = invocations.recv().await {
                // No ring is what a dismissal looks like: close whatever is
                // showing and open nothing. The agent has already forgotten the
                // session, so there is nothing to acknowledge either.
                let Some(invocation) = observed else {
                    cx.update(close_all_ring_windows);
                    continue;
                };
                openlogi_core::locale::activate(invocation.language.as_deref());
                if let Err(error) = cx.update(windowing::connect).await {
                    warn!(%error, "could not connect to the display for the Actions Ring");
                    let _ = commands.send(OverlayCommand::Cancel {
                        session_id: invocation.session_id,
                    });
                    continue;
                }
                cx.update(|cx| {
                    // Sub-ring transitions, back-navigation, keep-open clicks,
                    // and 2-way adjustment status readouts keep the same
                    // `session_id` and update the open HWND in-place without
                    // shifting the ring's screen anchor.
                    if ring::update_existing_session(cx, &invocation) {
                        return;
                    }
                    close_all_ring_windows(cx);
                    let edge = gpui::px(Geometry::of(invocation.size).window);
                    #[cfg_attr(
                        windows,
                        expect(
                            unused_mut,
                            reason = "only the Wayland placement drains its openings"
                        )
                    )]
                    let mut placement = match RingPlacement::capture(cx, edge) {
                        Ok(placement) => placement,
                        Err(error) => {
                            warn!(%error, "could not locate Actions Ring display");
                            let _ = commands.send(OverlayCommand::Cancel {
                                session_id: invocation.session_id,
                            });
                            return;
                        }
                    };
                    let commands = commands.clone();
                    let timeout_commands = commands.clone();
                    let session_id = invocation.session_id;
                    let Some(primary) = ring::open_windows(
                        cx,
                        placement.openings(),
                        &invocation,
                        &commands,
                        &live_session,
                    ) else {
                        return;
                    };
                    if let Err(error) = primary
                        .update(cx, |_, window, cx| {
                            // Native placement resizes the window inside this
                            // update, where GPUI's own resize/move callbacks
                            // cannot borrow the app. Resync its viewport and
                            // scale, or it keeps rendering at the bootstrap size.
                            placement.show(window).map(|()| window.bounds_changed(cx))
                        })
                        .and_then(std::convert::identity)
                    {
                        warn!(%error, "could not position Actions Ring window");
                        close_ring_windows(cx, session_id);
                        let _ = timeout_commands.send(OverlayCommand::Cancel { session_id });
                        return;
                    }
                    ring::spawn_session_monitors(cx, primary, session_id, timeout_commands);
                });
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(observation) = backlights.recv().await {
                openlogi_core::locale::activate(observation.language.as_deref());
                debug!(
                    level = observation.current_level,
                    visible = observation.visible,
                    "backlight observation received"
                );
                if observation.visible
                    && let Err(error) = cx.update(windowing::connect).await
                {
                    warn!(%error, "could not connect to the display for the backlight indicator");
                    continue;
                }
                cx.update(|cx| backlight::present(cx, &observation));
            }
        })
        .detach();
    });
    Ok(())
}

#[cfg(test)]
mod tests;
