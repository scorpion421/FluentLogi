// FluentLogi structured release history for the Antigravity-inspired interactive changelog.
// Written in clear, everyday prose first; expandable sections and GitHub links serve power users.
window.FLUENTLOGI_RELEASES = [
  {
    version: "1.0.0",
    channel: "stable",
    badge: "Latest Stable",
    date: "December 31, 2026",
    headline: "FluentLogi 1.0 Stable: 130+ Options+ and classic Logitech Options devices, Actions Ring 2.0, Smart Actions 2.0, Flow 2.0, and read-only Firmware Inspector",
    summary: "Promotes the entire v0.12.0 through v0.17.0-beta.5 cycle to FluentLogi 1.0.0 Stable with automatic lossless migration from v0.11.0 (including an automatic rollback snapshot). Everything ships in a dedicated, WCAG-audited Windows 11 Fluent 2 build with 5,088 automated tests and guaranteed zero flash writes.",
    features: [
      "Unified support for 130+ Logitech peripherals across modern Bolt/BLE/USB hardware and discontinued classic Logitech Options (10.26.14) models, including HID++ 1.0 registers, K750 solar light meter, Craft Crown with Shift + Tap reverse cycling and opt-in local plugin server, Touchpad and T620/T630/T400 touch mice, and Spotlight 3D gyro air-mouse control.",
      "Unlocked hidden hardware and creative 2D controls: MX Master 3/3S capacitive Thumb Wheel Tap and Double Tap, 13 extra MX keyboard keys, independent Hands-In/Hands-Out backlight timers, on-chip click and wheel odometers, DuoLink Fn + mouse gestures and shifted main wheel, true 2D free-angle Pan, Space + Drag, Zoom & rotate, 4-way Wheel Tilt gestures, live DPI/trackball speed scrubbing, and hold-to-seek media keys.",
      "Actions Ring Studio 2.0 (cross-device shared ring, global shortcut, two-way wheel/drag scrubbing, three-level sub-rings), Smart Actions 2.0 (reusable multi-step workflows, live keystroke recording, app-lifecycle triggers, and Options+ macro import/export), separated File/Folder/URL pickers with Installed apps, and mTLS QUIC Flow 2.0 with Software KVM and 4 GiB file streaming.",
      "Strictly read-only Firmware Inspector for devices (0x0003) and Unifying/Bolt receivers (0xF1/0xF4) with Bastille/MouseJack security advisories, manual LVFS checks, and direct links to Logi Web Connect, Logi Options+, and Logitech Firmware Update Tool, alongside full .fluentlogi-backup.zip offline backups and read-only profile importers for both Options+ and classic Options."
    ],
    improvements: [
      "Dedicated Windows-native build with lazy 24-language loading, WCAG-audited Light/Dark/High-Contrast/DWM-accent contrast across desktop views and click-through HUD overlays, configurable Developer log level, passive green tray update badge, and Ed25519 minisign-verified .msi and in-place portable .zip updates."
    ],
    fixes: [
      "Unconditional WriteFirewall hard-block on all DFU flash registers (0x00c0..=0x00d3) with zero flash-write paths anywhere in the binary, paired with Last-Left-Click-Standing, 15-second auto-revert confirmation, and Left Shift + Right Shift + Esc panic recovery."
    ]
  },
  {
    version: "0.17.0-beta.5",
    channel: "beta",
    date: "December 31, 2026",
    headline: "Strictly read-only Firmware Inspector, security advisories, official Logitech updater links, and zero flash writes",
    summary: "Returned FluentLogi firmware support to a strictly read-only Firmware Inspector with Bastille/MouseJack security advisories, manual LVFS release checks, and direct links to official Logitech updaters, completely removing all device flash-write and bootloader-flashing code to eliminate bricking and proprietary-firmware legal risks. Includes 2 improvements and complete DFU flash-write removal.",
    features: [],
    improvements: [
      "Kept read-only HID++ 2.0 (0x0003) firmware entity inspection, read-only HID++ 1.0 receiver inspection (Unifying 0xF1 RQR12/RQR24 and Logi Bolt 0xF4), live Bastille/MouseJack advisories, a read-only Bootloader mode notice, and manual LVFS catalog checks across the Device tab, Settings > Receivers, and fluentlogi firmware list|check.",
      "Added direct buttons to open Logi Web Connect, Logi Options+, and the Logitech Firmware Update Tool, updated all 24 locale catalogs, bumped IPC to v68, and restored the unconditional WriteFirewall hard-block on all DFU registers (0x00c0..=0x00d3) with zero execution permits anywhere in the codebase."
    ],
    fixes: [
      "Removed all 0x00c2, 0x00c3, 0x00d0, and 0x00d1 DFU write protocol layers, offline .cab/.dfu verification and flashing code, bootloader recovery writes, and flash CLI subcommands so FluentLogi guarantees zero writes to device flash memory."
    ]
  },
  {
    version: "0.17.0-beta.4",
    channel: "beta",
    supersededBy: "0.17.0-beta.5",
    date: "December 31, 2026",
    headline: "Strict .cab and .dfu Windows file filter and immediate post-selection firmware validity check",
    summary: "Restricted the Windows 11 offline firmware picker strictly to .cab and .dfu packages (preserving the native Open button and window title) and enforced immediate local cryptographic/header validation plus the 10-gate preflight assistant right after file selection across both normal updates and bootloader recovery reflashes. Includes 2 safety and UX fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Replaced the unfiltered file picker with a native Windows 11 Explorer dialog filtered strictly to *.cab; *.dfu (no *.* wildcard fallback), keeping the localized prompt in the window title bar and the native Open button intact across all 24 languages.",
      "Added immediate local file validation right after choosing an offline package (extension check, MSCF cabinet header check, JCat/metainfo SHA-256 verification, and strict 16-byte DFU header bounds rejecting renamed files) and routed Bootloader Recovery Reflash through the same two-step 10-gate preflight screen before flashing."
    ]
  },
  {
    version: "0.17.0-beta.3",
    channel: "beta",
    supersededBy: "0.17.0-beta.5",
    date: "December 31, 2026",
    headline: "Real-hardware DFU recovery, Direct USB/BLE reboot re-enumeration, 0x00d1 hardware quirk handling, and Unifying/Bolt receiver readouts",
    summary: "Completed a second deep hardware audit across all Logitech firmware protocols, fixing wireless bootloader recovery edge cases, re-acquiring Direct USB and Bluetooth handles across DFU reboots, handling the 0x00d1 getCapabilities firmware quirk and true shadow-bank resume, and displaying live Unifying (0xF1) and Logi Bolt (0xF4) receiver firmware versions. Includes 4 critical hardware fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Eliminated wireless bootloader recovery deadlocks when a device in minimal 0x00d0 recovery mode reports no battery telemetry or only its BOT bootloader entity, switched 0x00d0 restart to a 20-byte long report (0x11) so minimal bootloaders never drop exit commands, and confirmed restored versions after ExitBootloader.",
      "Handled the Logitech 0x00d1 firmware quirk where getCapabilities replies with function_id = 0x7, checked getDfuStatus before startDfu so interrupted dual-bank transfers resume from their saved block instead of resetting to block 0, aligned RDFU JSON BCD/hex build parsing with 0x0003, and validated RDFU modelId against live hardware.",
      "Evicted disconnected Windows HID handles from the channel pool, automatically reopened Direct USB and BLE channels across bootloader PID transitions, and fixed 0x00c2 getDfuStatus decoding so control parameters are never misread as short power-cycle timeouts.",
      "Added strictly read-only HID++ 1.0 receiver firmware inspection for Unifying (0xF1, enabling live Bastille/MouseJack security advisories while keeping Class 3 flashing permanently blocked) and Logi Bolt (0xF4) receivers, plus HIDRAW MOD_<12hex> and UFY PID_<4hex> LVFS GUID matching."
    ]
  },
  {
    version: "0.17.0-beta.2",
    channel: "beta",
    supersededBy: "0.17.0-beta.5",
    date: "December 31, 2026",
    headline: "Hardware-verified HID++ DFU wire protocol, 0x00d1 RDFU JSON support, and live Zstandard LVFS catalog",
    summary: "Cross-checked every HID++ DFU command, status byte, firmware container format, and LVFS catalog endpoint so real Logitech devices enter bootloader mode cleanly, stream packets accurately, unpack ZIP-wrapped .cab and RDFU JSON bundles, and discover real Logitech updates on LVFS. (Downloads removed in favor of v0.17.0-beta.5.)",
    features: [],
    improvements: [],
    fixes: [
      "Fixed 0x00c2 and 0x00c3 bootloader arming magic offsets, separated Signed vs. Bolt status parsing, and handled immediate-reboot Bolt targets (action_type = 0) without waiting for a reply.",
      "Fixed 0x00d0 1-based modulo-4 packet numbering (1, 2, 3, 0), masked bit 0x80 on status packets, aligned the full 0x00..0x28 status table including CommandInProgress wait handling, and updated system restarts and ExitBootloader recovery to send entity 0xFF.",
      "Rebuilt 0x00d1 RDFU dual-bank transfer framing, 10-byte magic handshakes, unsolicited wait events, and Logitech RDFU JSON block parsing while keeping explicit user confirmation before bank switch mandatory.",
      "Switched manual LVFS update checks from the empty firmware.xml.gz stub to the active Zstandard firmware.xml.zst catalog with relative URL resolution, aligned 16-byte .dfu header offsets, and added pure-Rust .zip-inside-.cab extraction."
    ]
  },
  {
    version: "0.17.0-beta.1",
    channel: "beta",
    supersededBy: "0.17.0-beta.5",
    date: "December 31, 2026",
    headline: "Hardware-protected Firmware Inspector, on-demand LVFS checks, 10-gate signed DFU, and Bootloader Recovery",
    summary: "Inspect installed Logitech firmware versions, check LVFS manually for official updates, verify offline .cab or .dfu packages, run chip-signed updates behind 10 mandatory safety gates, and recover devices stuck in bootloader mode from either the Fluent 2 UI or the keyboard-only CLI. Risky legacy Class 3 Unifying ICP flashes remain permanently hard-blocked. (Downloads removed in favor of v0.17.0-beta.5.)",
    features: [
      "Read-only firmware inventory on every Device tab and Settings > Receivers showing all active and inactive firmware components (MM.mm.BBBB), protocol safety class, and Bastille/MouseJack security advisories for outdated Unifying receivers.",
      "On-demand LVFS update check (strictly manual click, zero background network traffic, zero serial numbers or unit IDs sent) plus pure-Rust .cab and .dfu verification checking JCat SHA-256 digests, model prefixes, and anti-downgrade rules.",
      "10-gate hardware-protected DFU engine for chip-signed dual-bank (0x00d1 with explicit bank-switch confirmation) and signed bootloader (0x00c2/0x00c3 + 0x00d0) devices, with battery/power checks, conflicting Logitech process detection, Windows sleep inhibition, window close guard, and fsync flight-recorder journaling in logs/dfu-journal.jsonl.",
      "Built-in Bootloader Recovery banner and keyboard-only fluentlogi firmware CLI (list, check, verify, apply, confirm-switch, cancel, recover, status) so a mouse in bootloader mode can always be rescued cleanly, fully translated across all 24 languages."
    ],
    improvements: [
      "Permanently hard-blocked legacy Class 3 Unifying receiver raw ICP flashes (RQR12/RQR24) and unsigned legacy DFU paths inside the protocol write firewall so FluentLogi never writes unverified raw flash."
    ],
    fixes: []
  },
  {
    version: "0.16.0-beta.6",
    channel: "beta",
    date: "December 31, 2026",
    headline: "Full Windows 11 Fluent 2 UI audit: Light/Dark/High-Contrast contrast fixes, click-through HUDs, and sharper interactions",
    summary: "Audited every desktop screen, overlay HUD, and tray menu item for WCAG contrast, hover and click traps, keyboard support, and German text fit, fixing 30+ visual and interaction edge cases in one clean pass. Includes 4 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Eliminated hardcoded Light-mode accent blues, low-contrast yellow warnings, white-on-cyan badges, and invisible grid/leader lines across Flow 2.0, Smart Actions 2.0, Actions Ring Studio, Mouse/Keyboard bindings, Layout Studio, and 6 overlay HUDs so Light, Dark, High-Contrast, and custom Windows accent themes stay crisp.",
      "Fixed overlay Light Mode under Appearance: System (live AppsUseLightTheme detection), added Light/Dark/High-Contrast palettes and drop shadows to Lock Key, Smooth Scroll, Backlight, and Notice HUDs, enabled WS_EX_TRANSPARENT click-through on non-interactive toasts so they never swallow clicks underneath, and sharpened the green tray update dot on light taskbars.",
      "Fixed Actions Ring Overlay sub-ring Back button click-away dismissal and hover-bubble overlap, aligned the center cancel hit area, cleared drag-scrubbing on outside release, highlighted the Tray Flyout Install update row, and synced keyboard focus with mouse hover.",
      "Restored Enter/Space keyboard activation on 8 segmented controls, fixed disabled button visuals, stopped Layout Studio Hide/Reset clicks from bubbling to row selection, hardened Smart Actions recording and delete confirmation, fixed narrow-window breakpoints and German overlay widths, and replaced macOS traffic-light dots in the Appearance preview with Windows 11 window controls."
    ]
  },
  {
    version: "0.16.0-beta.5",
    channel: "beta",
    date: "December 30, 2026",
    headline: "100% Windows-native build cleanup, lazy locale loader, and faster ThinLTO releases",
    summary: "Removed all legacy macOS and Linux platform backends, unused dependencies, and non-Windows packaging inherited from upstream OpenLogi, replaced heavy compile-time translation macro expansion with a lazy on-demand loader, and switched Windows release builds to parallel ThinLTO for dramatically faster turnaround. Includes 3 improvements.",
    features: [],
    improvements: [
      "Removed unused macOS and Linux backends, Sparkle/AppKit/Wayland/X11/udev dependencies, and non-Windows packaging so FluentLogi ships as a lean, dedicated Windows 11 codebase while keeping full config.toml and Logitech keyboard OS-mode compatibility.",
      "Replaced compile-time expansion of all 24 translation catalogs across all three binaries with a lazy embedded loader that only parses your active language at runtime, eliminating a 44 GB compiler RAM spike and trimming startup memory.",
      "Switched Windows release builds from single-core fat LTO to parallel ThinLTO and streamlined the xtask release signer by dropping bundled C compression libraries."
    ],
    fixes: []
  },
  {
    version: "0.16.0-beta.4",
    channel: "beta",
    date: "December 30, 2026",
    headline: "Clean Windows app paths without \\\\?\\ prefixes, real Start Menu names, and Squirrel shortcut fixes",
    summary: "Polished the Windows Installed apps picker and Open application editor so every entry shows a standard Windows path, displays real Start Menu titles instead of shortcut tooltip descriptions, and launches Squirrel-packaged apps reliably. Includes 2 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Removed Windows \\\\?\\ extended-length path prefixes (such as \\\\?\\C:\\Program Files\\Shotcut\\shotcut.exe) across the Installed apps list, Open application editor, saved config.toml bindings, and the Windows launcher so ShellExecute launches apps reliably.",
      "Fixed Start Menu apps displaying tooltip descriptions instead of their real names (such as GitHub Desktop, FTPie, and Snapclear), resolved Squirrel Update.exe shortcuts to real app launchers, upgraded recent WindowsApps entries to stable aliases, and fixed scroll clipping under All applications."
    ]
  },
  {
    version: "0.16.0-beta.3",
    channel: "beta",
    date: "December 30, 2026",
    headline: "Separated File, Folder, and URL picker with native browse dialogs and Installed apps",
    summary: "Binding a key, mouse button, Actions Ring slot, or Smart Action to open an app, folder, or web link no longer relies on a single generic text field. Pick File, Folder, or URL from a dropdown, browse with native Windows dialogs, or choose directly from your installed apps. Includes 2 improvements.",
    features: [],
    improvements: [
      "Split Open application or folder into explicit File, Folder, and URL modes with an editable path field, a native Windows [...] file/folder picker button, automatic quote stripping from Copy as path, and URL validation.",
      "Added a one-click Installed apps picker button right inside File mode across keyboard Keys, mouse Buttons, Actions Ring Studio, Workflows, and Smart Actions 2.0, translated across all 24 languages."
    ],
    fixes: []
  },
  {
    version: "0.16.0-beta.2",
    channel: "beta",
    date: "December 27, 2026",
    headline: "Background update checks, green tray badge, and a cleaner Devices header",
    summary: "FluentLogi can now check for new versions quietly in the background without waiting for an app restart, and shows a subtle green dot on the system tray icon instead of interrupting you with popups. This release also removes duplicate toolbar buttons from the Devices header and includes 3 new features and 2 improvements.",
    features: [
      "Added periodic background update checks with a configurable schedule (On startup, Every 6 hours, Every 12 hours, or Daily) under Settings > About. When update checks are off, FluentLogi makes zero network requests.",
      "Added an optional green indicator dot in the top-right corner of the Windows system tray icon and a one-click Install update entry in the tray context menu whenever a new version is ready.",
      "Added a subtle Update available button in the Devices top bar and a small indicator dot on Settings in the left navigation rail."
    ],
    improvements: [
      "Removed the duplicate Flow and Settings buttons from the Devices top bar since both are always available in the left navigation sidebar.",
      "Mirrored the new tray badge and tray menu switches in both Settings > About and Settings > Tray menu across all 24 languages."
    ],
    fixes: []
  },
  {
    version: "0.16.0-beta.1",
    channel: "beta",
    date: "December 27, 2026",
    headline: "Free-angle 2D panning, shifted scroll-wheel actions, and full classic Logitech Options support",
    summary: "Brings over the remaining hidden gems from classic Logitech Options while adding new FluentLogi exclusives: smooth diagonal 2D panning for creative apps and browsers, secondary actions on your main vertical scroll wheel while holding MX-Shift or Fn, and Spotlight presenter air-mouse support. Includes 6 new features.",
    features: [
      "Added true diagonal 2D panning (standard 2D wheel pan, native Windows touch-inertia pan, and Space + Drag Hand-tool pan for Photoshop, Illustrator, Figma, and Affinity) plus dual-axis Zoom and rotate.",
      "Unlocked secondary MX-Shift and keyboard Fn actions on the main vertical scroll wheel so holding a shift key turns wheel up/down into zoom, volume, brush size, or tab switching.",
      "Added hold-and-move interactive pointer speed adjustment and per-app speed profiles for trackballs like MX Ergo and M575, plus full 4-way gestures on left/right wheel tilt.",
      "Added Shift + Tap reverse tool cycling, per-tool ratchet/free-spin switching, and an optional local plugin bridge for the Craft keyboard Crown dial.",
      "Added hold-to-seek fast-forward and rewind on media keys, a subtle accent highlight along the screen border during Flow computer switches, and Touchpad settings for T620, T630, and T400 touch mice.",
      "Added hold-to-move 3D gyro air-mouse pointer control for Logitech Spotlight presenters."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.15.0-beta.3",
    channel: "beta",
    date: "December 27, 2026",
    headline: "Lower wireless battery drain, quieter background activity, and automatic log rotation",
    summary: "Focused on under-the-hood efficiency discovered during deep diagnostic auditing: wireless mice and keyboards now exchange dramatically fewer background radio packets while idle, and diagnostic log files rotate automatically at 25 MB. Includes 3 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Eliminated repetitive 58-second wireless feature re-scans on Bolt and Unifying receivers whenever a device already answered its battery check, saving wireless radio traffic and battery life.",
      "Filtered noisy third-party background transport messages out of Debug and Trace logs and capped each log segment at 25 MB within a 7-file retention limit.",
      "Removed redundant background checks when moving the mouse cursor between windows and smoothed out single-click window focus from the system tray during startup."
    ]
  },
  {
    version: "0.15.0-beta.2",
    channel: "beta",
    date: "December 27, 2026",
    headline: "Quality and reliability pass across gestures, per-app profiles, and Microsoft Store app scanning",
    summary: "Hardened everyday reliability across keyboard-plus-mouse gestures, live DPI scrubbing, pointer-hover app profiles, and one-click scanning for apps installed from the Microsoft Store. Includes 6 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Fixed DuoLink Fn free-hand mouse gestures staying active after tiny cursor movements and ensured per-app Off overrides are respected.",
      "Made Interactive Pointer Speed toggle cleanly between Speed 1 and Speed 2 from single-click triggers (like keys or the Actions Ring) and save directly to the active app profile.",
      "Matched per-app DPI, SmartShift, and scroll-direction switching to the window directly under your mouse cursor, not just the focused window.",
      "Added per-application Tap and long press and Multi-Click modifier support to the keyboard Keys editor.",
      "Improved Scan installed apps to detect Microsoft Store apps (such as Firefox, Blender, Teams, Spotify, and Office) as well as GIMP 3.",
      "Stopped repetitive 'Backlight off' popups from appearing every time your hands approach the keyboard in bright daylight."
    ]
  },
  {
    version: "0.15.0-beta.1",
    channel: "beta",
    date: "December 26, 2026",
    headline: "Buttonless Fn mouse gestures, live on-screen DPI slider, thumbwheel double tap, and app scanner",
    summary: "Restores ten beloved features that Logitech dropped after classic Logitech Options, while making per-app setup effortless with an offline installed-app scanner and full per-app gesture profiles. Includes 10 new features.",
    features: [
      "Added buttonless DuoLink free-hand gestures: hold Fn on your Logitech keyboard and move your mouse without clicking to switch virtual desktops, adjust volume, or pan.",
      "Added Interactive Pointer Speed: tap a bound button to toggle between two favourite DPI speeds, or hold and slide the mouse left/right to scrub DPI live on screen.",
      "Added an independent Thumb Wheel Double Tap action on MX Master 3 and 3S mice alongside instant single-tap support.",
      "Upgraded per-application profiles to support full 4-way gestures, long-press bindings, and per-app scroll/thumbwheel direction, plus a one-click Apply to all applications button.",
      "Added Double Click and Triple Click options to Modified Click (such as Ctrl + Double Click) without needing a macro.",
      "Added clear daylight and low-battery explanations to keyboard backlight popups, plus a one-click repair banner when a multi-OS keyboard is accidentally left in Mac mode on Windows.",
      "Added a touch preview banner and multi-tool tap cycle for the Craft keyboard Crown dial.",
      "Added an offline Scan installed apps button that detects supported Windows browsers, editors, office tools, and creative suites in milliseconds for one-click starter setup.",
      "Added direct launch actions (Email, Media Player, Context Menu, Minimize All) and double-press-protected Sign Out and Shut Down actions."
    ],
    improvements: [
      "Expanded the read-only classic Logitech Options profile importer and all 24 language files."
    ],
    fixes: []
  },
  {
    version: "0.14.0-beta.1",
    channel: "beta",
    date: "December 25, 2026",
    headline: "Support for classic Logitech Options mice and keyboards, K750 solar meter, and XML profile import",
    summary: "Brings older Unifying, Bluetooth, and corded USB Logitech mice and keyboards whose official software was discontinued into FluentLogi, complete with a read-only importer for your existing classic Logitech Options settings. Includes 5 new features.",
    features: [
      "Added support for over 60 classic Logitech Options models including MX Master (Gen 1), MX Anywhere 2, Performance MX, Anywhere MX, M705, M570, M500, TrackMan Marble, K750 Solar, K800, K830, K350, T650, and Spotlight.",
      "Added a live Solar light meter card for K750 solar keyboards showing ambient room light in lux and charging status.",
      "Added hardware DPI, backlight, Fn-Lock, and extra-button support for classic Unifying devices, plus a clean Left/Right primary mouse button selector.",
      "Added DuoLink support so holding Fn on a supported Logitech keyboard shifts your mouse buttons and gestures into their secondary MX-Shift layer.",
      "Added a strictly read-only importer under Settings > General that migrates your local profiles from classic Logitech Options without altering Logitech's files."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.13.0-beta.1",
    channel: "beta",
    date: "December 25, 2026",
    headline: "Smart Actions 2.0 macro studio, full offline backups, Logi Options+ importer, and battery alerts",
    summary: "Introduces a dedicated Smart Actions automation studio with live keystroke recording, one-click full system backups, a read-only importer for Logi Options+ profiles, customizable low-battery warnings, and native Crown and Touchpad tabs. Includes 5 new features.",
    features: [
      "Added Smart Actions 2.0 in the main sidebar: record live keystrokes with timing, automate window snapping or hardware settings, and trigger macros from buttons, global hotkeys, or automatically when an app launches or closes.",
      "Added one-click offline .zip system backups and automatic pre-update rollback snapshots under Settings > General, with clean migration to a second PC.",
      "Added a strictly read-only Logi Options+ importer that reads your local Options+ database copy to bring over bindings, app profiles, Actions Ring slots, and macros safely.",
      "Added two-stage Low and Critical battery alerts plus an optional 100% full-charge notification under Settings > Status popups.",
      "Added dedicated Crown rotary dial and Touchpad configuration tabs for supported Logitech keyboards and wireless touchpads."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.12.2-beta.2",
    channel: "beta",
    date: "December 25, 2026",
    headline: "Reliable Free-spin scroll mode across restarts and configurable diagnostic log levels",
    summary: "Fixes an issue where MagSpeed Free-spin mode could revert to Ratchet after restarting or updating FluentLogi, and adds a simple log-level dropdown under Settings > Developer. Includes 1 new feature and 1 fix.",
    features: [
      "Added a six-level Log level selector (from None/Off up to Trace) under Settings > Developer, keeping portable and installed log folders cleanly separated."
    ],
    improvements: [],
    fixes: [
      "Saved Free-spin and Ratchet wheel mode toggles immediately so your chosen scroll feel sticks reliably across app restarts, updates, and wireless wakeups."
    ]
  },
  {
    version: "0.12.2-beta.1",
    channel: "beta",
    date: "December 21, 2026",
    headline: "Instant Stable and Beta channel switching and a streamlined About page",
    summary: "Makes switching between Stable and Beta updates instant without restarting FluentLogi, and merges all update settings neatly into Settings > About. Includes 1 new feature and 1 improvement.",
    features: [
      "Added instant live switching between Stable and Beta update channels with cache-bypassing checks so newly published releases show up right away."
    ],
    improvements: [
      "Combined all update controls and version details into a clean Settings > About page, placed neatly at the bottom of Settings below Developer."
    ],
    fixes: []
  },
  {
    version: "0.12.1",
    channel: "beta",
    date: "December 21, 2026",
    headline: "Unified Actions Ring editor, sub-ring navigation, and smooth-scroll brightness fix",
    summary: "Brings the Actions Ring editor in line with the mouse and keyboard editors, lets you jump freely back and forth between sub-rings and the main ring, and fixes a crash when scrubbing screen brightness. Includes 3 new features and 2 fixes.",
    features: [
      "Added two-way navigation links between the Main Ring and any sub-ring so multi-ring menus never trap you inside a folder.",
      "Adopted the full-height right-hand action inspector with live shortcut search and one-click shortcut recording inside Actions Ring Studio.",
      "Added a dedicated Actions Ring icon in the navigation sidebar and clearer dual-action badges on ring bubbles."
    ],
    improvements: [],
    fixes: [
      "Fixed a crash when scrolling the mouse wheel rapidly over a Display Brightness ring slot while Smooth Scrolling was active.",
      "Fixed clipped preset buttons on the Main Ring and made the Search actions box filter immediately as you type."
    ]
  },
  {
    version: "0.12.0",
    channel: "beta",
    date: "December 21, 2026",
    headline: "Actions Ring 2.0: open anywhere via shortcut, scrub volume or DPI on hover, and nested folders",
    summary: "Transforms the Actions Ring into a top-level radial command center you can open from any mouse or keyboard shortcut, complete with mouse-wheel scrubbing directly on bubbles and 3-level nested folders. Includes 4 new features.",
    features: [
      "Promoted Actions Ring to the main sidebar with a shared cross-device ring, custom local icon imports (.svg, .png, .webp), and drag-and-drop slot editing.",
      "Added a global Windows keyboard shortcut and system tray launcher so you can open the Actions Ring without giving up a mouse button.",
      "Enabled scrolling your mouse wheel directly over ring bubbles to adjust volume, brightness, zoom, tabs, desktops, brush size, backlight, or mouse DPI live.",
      "Added three-level nested sub-ring folders with hover-to-open support and six ready-made Windows 11 app ring templates."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.11.0",
    channel: "stable",
    date: "December 21, 2026",
    headline: "Flow 2.0 multi-PC control: smart screen-corner guards, software KVM, and large file drag-and-drop",
    summary: "A major upgrade to cross-computer Flow on Windows 11: arrange multi-monitor desks visually, prevent accidental screen crossings in corners or fullscreen games, type across computers even with wired keyboards, and copy or drag multi-gigabyte files securely over your local network. Includes 6 new features.",
    features: [
      "Redesigned Flow Studio with proportional multi-monitor previews, magnetic edge snapping, and automatic layout sync between paired PCs.",
      "Added corner dead-zones (so clicking a window's top-right Close button never jumps PCs), drag protection, and automatic pause during fullscreen games or videos.",
      "Added one-click Easy-Switch channel auto-detection and symmetric Switch Together pairing for mice and keyboards.",
      "Added a Bluetooth radio-switch keystroke buffer so fast typing is never lost mid-switch, plus an encrypted local-network Software KVM mode for single-device or wired keyboards.",
      "Added rich formatted text clipboard sync, streaming multi-gigabyte file copy with a live cancelable progress bar, and cross-screen Explorer drag and drop.",
      "Added Wake-on-LAN support, bindable Flow switch actions, and a quick Flow submenu in the Windows system tray."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.10.0",
    channel: "stable",
    date: "December 20, 2026",
    headline: "Separate Hands-In and Hands-Out keyboard backlight timers and automatic physical layout detection",
    summary: "Gives you granular 5-second-to-2-hour control over how long your keyboard stays lit when your hands leave vs. rest near the keys, and automatically detects your keyboard's factory regional keycap layout (such as German ISO or US ANSI) read-only. Includes 3 new features and 1 fix.",
    features: [
      "Split keyboard backlight timeout into three separate hardware timers (Hands away, Hands near without typing, and Plugged-in via USB) from 5 seconds up to 2 hours with a one-click factory timer restore.",
      "Upgraded hold durations and status popup timers across FluentLogi to exact millisecond custom input alongside quick presets.",
      "Added strictly read-only physical keyboard layout detection across 35 regional layouts so extended key legends match your real keycaps."
    ],
    improvements: [],
    fixes: [
      "Formatted custom backlight durations clearly as '1 min 30 s' instead of raw seconds like '90 s'."
    ]
  },
  {
    version: "0.9.2",
    channel: "stable",
    date: "December 20, 2026",
    headline: "Quick per-device Design Editor switch and cleaner callout lines when resizing windows",
    summary: "Makes the visual hardware Layout Studio easier to toggle right on your mouse or keyboard page once enabled in Developer settings, and keeps callout lines neat at any window size. Includes 1 new feature and 2 fixes.",
    features: [
      "Added a direct Design editor on/off switch on mouse Buttons and keyboard Keys pages whenever allowed under Settings > Developer."
    ],
    improvements: [],
    fixes: [
      "Turning off Developer settings now exits any open Design Editor session immediately.",
      "Kept button callout lines balanced and uncrossed when resizing the FluentLogi window from compact views up to fullscreen."
    ]
  },
  {
    version: "0.9.1",
    channel: "stable",
    date: "December 20, 2026",
    headline: "Fixes fast-scroll jumps and unresponsive bindings right after startup or updates",
    summary: "Resolves a startup timing race that could leave scrolling hyper-fast or custom button actions inactive right after launching or updating FluentLogi until a setting was toggled. Includes 3 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Ensured startup hardware cleanup finishes completely before activating your custom button, key, and scroll settings.",
      "Restored standard 1x Windows scroll speed cleanly whenever handing high-resolution MagSpeed wheels back to Windows on exit or reset.",
      "Gave the background agent extra shutdown time during portable in-place updates so wireless hardware always resets cleanly."
    ]
  },
  {
    version: "0.9.0",
    channel: "stable",
    date: "December 20, 2026",
    headline: "Visual Hardware Layout Studio: import your own device photos and align callout lines",
    summary: "Lets enthusiasts and owners of special-edition hardware import custom PNG or WebP photos of their mouse or keyboard, drag anchor dots with magnetic alignment guides, and share layouts as .zip packs. Includes 3 new features and 1 fix.",
    features: [
      "Added Settings > Developer with strict separation between Portable and Installed storage so clearing image caches never touches your custom photos.",
      "Added custom PNG and WebP hardware photo import for main stage, gallery card, and side views with instant live reload.",
      "Added an interactive Layout Studio with magnetic Smart Guides, snap grid, auto-aligned card spacing, undo/redo, and one-click factory layout restore."
    ],
    improvements: [],
    fixes: [
      "Calibrated default Left Click and Right Click callout lines on angled mouse photos like the MX Master 3S."
    ]
  },
  {
    version: "0.8.1",
    channel: "stable",
    date: "December 20, 2026",
    headline: "Clean perimeter callout cards around the keyboard for all 13 unlocked keys",
    summary: "Moves the 13 newly unlocked keyboard keys off the keycap photo and into clean, symmetrical callout rows around the outer edges of the keyboard so every printed key legend stays easy to read. Includes 1 improvement.",
    features: [],
    improvements: [
      "Arranged unlocked keys (such as Caps Lock, Tab, Delete, Shift, Ctrl, Win, and Alt) neatly around all four sides of MX Mechanical and MX Keys boards with non-crossing leader lines."
    ],
    fixes: []
  },
  {
    version: "0.8.0",
    channel: "stable",
    date: "December 20, 2026",
    headline: "13 extra remappable keyboard keys, MX-Shift, Tap & long press, and anti-lockout safety net",
    summary: "Unlocks hardware capabilities Logitech leaves disabled in Options+ (including 13 extra MX keyboard keys, per-mouse primary click remapping, cross-device MX-Shift, and short-tap vs. long-press actions), protected by a built-in safety net so you can never lock yourself out. Includes 6 new features.",
    features: [
      "Unlocked 13 additional remappable keys on MX Mechanical and MX Keys keyboards, including Caps Lock, Delete, Tab, Grave, and modifier keys.",
      "Added cross-device MX-Shift: hold a designated shift key on your keyboard to temporarily change what your mouse buttons and wheels do (and vice versa).",
      "Added Tap & long press mode so any button or key can trigger one action on a quick tap and a second action when held.",
      "Added per-mouse Left and Right Click customization and one-click Left/Right swap for left-handed setups without affecting your laptop touchpad or secondary mouse.",
      "Added multi-layer lockout protection: prevents removing your last working Left Click, auto-reverts critical changes after 15 seconds unless confirmed, blocks permanent firmware registers, and provides an instant Left Shift + Right Shift + Esc panic reset.",
      "Added onboard persistent remap inspection and keyboard report-rate controls on the Device tab."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.7.4",
    channel: "stable",
    date: "December 18, 2026",
    headline: "Out-of-the-box special keyboard keys and one-click factory reset buttons",
    summary: "Special keys on Logitech keyboards (like Calculator, Screenshot, Emoji, Dictation, and Mic Mute) now work right away without manual setup, paired with one-click factory reset buttons per key or for all bindings at once. Includes 2 new features.",
    features: [
      "Enabled sensible Windows 11 defaults out of the box for all Logitech special function keys, matching what users expect from Logi Options+.",
      "Added one-click Reset to factory default buttons for individual controls as well as a Reset all bindings button."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.7.3",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Redesigned Windows 11 keyboard Keys view that scales cleanly up to 4K monitors",
    summary: "Replaces the cramped legacy keyboard popup list with a spacious Windows 11 Fluent 2 layout featuring clear key icons, a docked side inspector, and crisp scroll clipping. Includes 1 improvement and 1 fix.",
    features: [],
    improvements: [
      "Redesigned the keyboard Keys tab with a docked right-hand action inspector, readable key icons on every callout card, and responsive scaling up to 4K and ultrawide displays."
    ],
    fixes: [
      "Fixed long action lists scrolling outside rounded card borders in compact windows."
    ]
  },
  {
    version: "0.7.2",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Reliable Windows 11 Snipping Tool screenshots, universal Zoom, and Sleep standby",
    summary: "Fixes Windows 11 quirks where synthetic Print Screen presses were ignored by Snipping Tool, makes Zoom In/Out work reliably across Office and browsers on any keyboard layout, and fixes single-click Minimize and PC Sleep. Includes 4 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Updated the Screenshot action to open the Windows 11 Snipping Tool bar reliably via Win + Shift + S when Print Screen snipping is active.",
      "Switched Zoom In and Zoom Out to layout-independent Ctrl + Mouse Wheel steps so zooming works cleanly in Word, Excel, Photos, PDFs, and browsers.",
      "Fixed Minimize Window so maximized apps minimize on the first press, and enabled proper Windows Sleep standby permissions.",
      "Added extended F21-F24 and Windows Copilot shortcut support."
    ]
  },
  {
    version: "0.7.1",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Working Lock Screen, App Switcher, and German QWERTZ / international shortcuts",
    summary: "Makes Lock Screen and Switch Applications trigger native Windows 11 actions immediately, and fixes symbol shortcuts (like Zoom or Brush Size) on German QWERTZ and non-US keyboard layouts. Includes 3 fixes.",
    features: [],
    improvements: [],
    fixes: [
      "Routed Lock Screen and Switch Applications through native Windows 11 system calls so they always trigger immediately.",
      "Resolved symbol shortcuts dynamically against your active keyboard layout, including full support for German QWERTZ umlaut keys and international ISO layouts.",
      "Attached authentic hardware scan codes to media, browser, and calculator actions for compatibility with games."
    ]
  },
  {
    version: "0.7.0",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Local on-chip mouse mileage & click stats plus keyboard ambient-light & greeting-wave controls",
    summary: "Reads the built-in movement, wheel-revolution, and per-button click counters already inside modern Logitech mice locally with zero background CPU hooks, and unlocks power-on light-wave and daylight sensor readouts on backlit keyboards. Includes 2 new features.",
    features: [
      "Added a 100% local Hardware telemetry card showing mouse distance traveled in meters, real MagSpeed wheel revolutions, and clicks per switch (lifetime and current session).",
      "Added a Power-on light wave switch and live ambient-light sensor status (showing when bright daylight turns off LEDs to save battery) on supported keyboards like MX Mechanical."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.6.2",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Portable ZIP version now updates itself cleanly in place without launching the MSI installer",
    summary: "Fixes a critical updater bug for portable users: portable FluentLogi folders now download, verify, and extract the portable .zip update directly in place while keeping your settings and logs untouched. Includes 1 fix.",
    features: [],
    improvements: [],
    fixes: [
      "Separated Portable ZIP updates strictly from MSI installer updates so portable setups never launch msiexec or write outside their own folder."
    ]
  },
  {
    version: "0.6.1",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Automatic detection for the hidden capacitive Thumb Wheel Tap sensor on MX Master 3 and 3S",
    summary: "Unlocks and automatically detects the hidden touch sensor inside the metal thumb wheel on MX Master 3 and MX Master 3S mice that Logitech never exposed in Options+. Includes 1 new feature.",
    features: [
      "Unlocked Thumb Wheel Tap under Buttons > Thumb Wheel exclusively on mice whose hardware reports the capacitive thumbwheel touch sensor."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.6.0",
    channel: "stable",
    date: "December 13, 2026",
    headline: "Smooth thumbwheel scrolling, MX Mechanical lighting effects, Mic Mute, and Flow file sync",
    summary: "Brings display-synced smooth horizontal thumbwheel scrolling, all 6 MX Mechanical backlight effects, global Windows Microphone Mute, customizable tray tooltips, analog hold-and-drag gestures, and encrypted Flow clipboard sync. Includes 6 new features.",
    features: [
      "Added VSync-paced smooth scrolling for the horizontal thumbwheel plus 20+ native Windows 11 actions (Emoji picker, Voice typing, Window Snap, Display brightness).",
      "Added all 6 MX Mechanical lighting effects with instant live hardware preview and system-wide Windows Microphone Mute.",
      "Added a customizable multi-line Windows system tray hover tooltip showing connected devices, battery levels, DPI, and active app profiles.",
      "Added an inline multi-step macro builder and continuous hold-and-drag analog mouse gestures with fast sub-50 ms wireless wake.",
      "Extended per-application profiles to keyboard keys, mouse DPI, and SmartShift wheel modes with easy profile export/import.",
      "Added nested Actions Ring folders and encrypted local-network Flow clipboard sync for text, images, and files."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.5.0",
    channel: "stable",
    date: "December 8, 2026",
    headline: "Restored global Toggle Smooth Scrolling shortcut, Status popups page, and Fluent 2 tray menu",
    summary: "Brings back the classic global hotkey to toggle Smooth Scrolling on or off anytime (great for browser games or remote desktops), adds a dedicated Status popups page, and replaces the old Windows tray menu with a modern Fluent 2 flyout. Includes 4 new features.",
    features: [
      "Added a recordable global keyboard shortcut and bindable button action to toggle Smooth Scrolling on or off instantly from any app.",
      "Added a dedicated Settings > Status popups page with 9 event switches, screen position picker, and custom popup rules.",
      "Replaced the classic Win32 tray menu with a native Windows 11 Light/Dark Fluent 2 flyout featuring in-card DPI and wheel-mode submenus.",
      "Added a full Settings > Tray menu customizer to reorder items, add custom commands or shortcuts, and choose the left-click action."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.3.0",
    channel: "stable",
    date: "December 8, 2026",
    headline: "In-app Windows Bluetooth pairing, one-click device removal, and signed in-app updates",
    summary: "Lets you pair Logitech Bluetooth mice and keyboards right inside FluentLogi without opening Windows Settings, adds clean one-click device removal, and introduces cryptographically signed in-app updates (v0.3.0 - v0.4.1). Includes 3 new features.",
    features: [
      "Added native Windows Bluetooth LE and Classic Bluetooth discovery and passkey pairing directly inside Add Device alongside Bolt and Unifying receivers.",
      "Added one-click Remove device across device cards, context menus, and receiver slots.",
      "Aligned every page onto a crisp Windows 11 Fluent 2 layout grid and enabled Ed25519-signed in-app updates."
    ],
    improvements: [],
    fixes: []
  },
  {
    version: "0.1.0",
    channel: "stable",
    date: "December 7, 2026",
    headline: "Initial Windows 11 release: VSync smooth scrolling, zero telemetry, and portable mode",
    summary: "The initial Windows 11 Fluent 2 launch of FluentLogi (v0.1.0 - v0.2.1): pure-Rust display-synced smooth scrolling for browsers and editors while keeping crisp notched wheel steps in games, automatic Administrator window fallback, 24 editable language files, and zero cloud accounts or telemetry. Includes 4 foundational features.",
    features: [
      "Built a pure-Rust Windows 11 smooth-scrolling engine synchronized to your monitor's refresh rate (60-240 Hz) with selective per-app control and a drag-and-drop crosshair window picker.",
      "Styled the entire desktop app and overlays with native Windows 11 Fluent 2 Mica materials, system accent colors, and Light/Dark/High-Contrast support.",
      "Delivered both a per-user Windows .msi installer (no admin required) and a 100% self-contained Portable .zip edition.",
      "Kept 100% of device communication strictly local offline with zero Logitech account login and zero background telemetry."
    ],
    improvements: [],
    fixes: []
  }
];
