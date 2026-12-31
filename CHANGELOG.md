# Changelog

All notable changes to FluentLogi are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-31

Promotes the complete `v0.12.0` through `v0.17.0-beta.5` development cycle to **FluentLogi 1.0.0 Stable**, delivering a dedicated, 100% local-first Windows 11 companion covering both modern `Logi Options+` and discontinued classic `Logitech Options` (`10.26.14`) peripherals with automatic lossless migration from `v0.11.0` (`config.toml` `schema v18`, automatic pre-migration rollback snapshot, `IPC v68`).

### Added

- **Full `Logi Options+` and classic `Logitech Options` hardware coverage (130+ models)**: Supports modern `Bolt`, `BLE`, `Lightspeed`, and `USB` peripherals alongside legacy `HID++ 1.0` (`Performance MX`, `Anywhere MX`, `M705`, `M570`, `K800`, `K350`, `K520`), `K750` solar light metering (`0x4301`), `Craft` `Crown` (`0x4600` capacitive touch HUD, `Shift + Tap` reverse cycling, per-tool electromagnet modes, and opt-in local `127.0.0.1:10134` plugin server), `Touchpad` and touch-mouse surfaces (`T650`/`T620`/`T630`/`T400`), `Spotlight` `0x1a01` 3D gyro air-mouse control, and corded USB mice/keyboards.
- **Unlocked hidden sensors, `DuoLink`, and creative 2D controls**: Unlocks capacitive **Thumb Wheel Tap** and **Double Tap** on `MX Master 3` / `3S`, 13 extra remappable keys on `MX Mechanical` / `MX Keys`, independent `Hands-In` / `Hands-Out` backlight timers, on-chip click/wheel odometers (`0x2250` / `0x2251`), `DuoLink` (`Fn` + mouse gestures, buttonless free-hand motion, and shifted main vertical scroll wheel), true 2D free-angle `Pan`, `InjectTouchInput` touch pan, `Space + Drag` hand-tool pan, dual-axis `Zoom & rotate`, 4-way `Wheel Tilt` gestures, interactive hold-and-move `DPI` and `0x2205` trackball speed scrubbing, and hold-to-seek media keys.
- **Actions Ring Studio 2.0, Smart Actions 2.0, and Flow 2.0**: Ships top-level Fluent 2 **Actions Ring 2.0** (cross-device shared ring, global hotkey, two-way wheel/drag scrubbing, three-level sub-rings, and portable custom icons), **Smart Actions 2.0** (reusable multi-step workflows, live keystroke recording with panic-safe LIFO release, app-lifecycle triggers, and `Logi Options+` macro import/export), separated **`File` / `Folder` / `URL`** target pickers with native `[...]` browse dialogs and **Installed apps**, and mTLS QUIC **Flow 2.0** with 2D multi-monitor topology sync, `32 px` corner guards, `3 px` edge flash, `4 GiB` file clipboard streaming, Wake-on-LAN, and encrypted Software KVM.
- **Strictly read-only Firmware Inspector, offline backups, and profile migration**: Inspects `HID++ 2.0` (`0x0003`) device firmware and `HID++ 1.0` receiver versions (`0xF1` Unifying / `0xF4` Bolt) with live `Bastille` / `MouseJack` security advisories, manual LVFS release lookup, direct links to official Logitech updaters (`Logi Web Connect`, `Logi Options+`, `Logitech Firmware Update Tool`), complete offline `.fluentlogi-backup.zip` backups with `SHA-256` verification and automatic rollback snapshots, and strictly read-only importers for both `Logi Options+` and discontinued classic `Logitech Options`.
- **Passive live update awareness and WCAG-audited Windows 11 Fluent 2 polish**: Includes a dedicated Windows-native build with lazy 24-language loading, audited Light/Dark/High-Contrast/DWM-accent contrast across desktop views and click-through HUD overlays, a configurable `Settings -> Developer` log level, an optional green tray update badge with one-click tray installation, and Ed25519 minisign-verified in-place portable `.zip` and `.msi` upgrades.

### Security

- **Guaranteed zero flash writes and multi-layer anti-brick safety**: Permanently blocks all DFU flash registers (`0x00c0..=0x00d3`) inside `WriteFirewall` with zero flash-write paths in the binary, paired with `Last-Left-Click-Standing`, 15-second auto-revert confirmation on critical controls, and the global `Left Shift + Right Shift + Esc` (2 s) panic reset chord.

## [0.17.0-beta.5] - 2026-12-31

Returned FluentLogi's firmware support to a strictly read-only Firmware Inspector with security advisories, manual LVFS release lookup, and direct links to official Logitech updaters, completely removing all device flash-write and bootloader-flashing code to eliminate bricking and proprietary-firmware legal risks (`IPC v68`).

### Changed

- **Strictly read-only Firmware Inspector and official Logitech updater links**: Kept read-only `HID++ 2.0` (`0x0003`) device firmware entity inspection, read-only `HID++ 1.0` receiver inspection (`0xF1` Unifying `RQR12`/`RQR24` and `0xF4` Logi Bolt), live `Bastille` / `MouseJack` security advisories, a read-only `Bootloader mode` notice, and opt-in manual LVFS catalog checks (`fluentlogi firmware list|check` and the **Device** / **Settings -> Receivers** cards), paired with direct buttons opening **Logi Web Connect**, **Logi Options+**, and the **Logitech Firmware Update Tool** for installing official firmware updates.
- **Unconditional `WriteFirewall` flash-write block (`IPC v68`)**: Bumped the local IPC protocol to `v68` with only `inspect_firmware` and `check_lvfs_updates`, updated all 24 `locales/*.toml` catalogs to the read-only firmware copy, and restored the unconditional hard-block on all DFU registers (`0x00c0..=0x00d3`) with zero execution permits anywhere in the codebase.

### Removed

- **All firmware flashing, bootloader-write, and offline `.cab` / `.dfu` installer code**: Removed the `0x00c2`, `0x00c3`, `0x00d0`, and `0x00d1` DFU write protocol layers, `.cab`/`.dfu` package verifier, 10-gate DFU engine, bootloader recovery actions, DFU audit journal, offline file-picker dialog, and flash/recovery CLI subcommands (`verify`, `apply`, `confirm-switch`, `cancel`, `recover`, `status`) so FluentLogi guarantees zero writes to device flash memory.

## [0.17.0-beta.4] - 2026-12-31

Restricted the Windows offline firmware file dialog strictly to `.cab` and `.dfu` packages (preserving the native OS Open button and window title) and enforced immediate multi-stage file integrity and 10-gate hardware compatibility verification right after selecting a file across both normal offline installs and bootloader recovery reflashes.

### Fixed

- **Strict `*.cab; *.dfu` Windows 11 file-open filter and native Open button**: Replaced GPUI's unfiltered `prompt_for_paths` dialog (which showed every file in Explorer and overwrote the Open button label with the prompt text) with a native Win32 `GetOpenFileNameW` Explorer dialog filtered strictly to `*.cab;*.dfu` with no `*.*` wildcard fallback, keeping the localized prompt in the window title bar and the native OS `Open` / `Öffnen` button intact across all 24 languages.
- **Immediate post-selection validity verification and mandatory two-step preflight on Bootloader Reflash**: Validated every selected offline firmware file immediately upon selection (extension guard, Microsoft Cabinet `MSCF` magic check on `.cab` files, `JCat` / `metainfo.xml` `SHA-256` verification, strict `0x00d0` 16-byte header range bounds rejecting renamed non-firmware files, and Class 3 hard-blocks) before automatically running the live 10-gate hardware compatibility preflight, and routed **Reflash firmware...** in Bootloader Recovery through the same two-step preflight summary before any flash command can start.

## [0.17.0-beta.3] - 2026-12-31

Completed a second independent hardware-protocol and recovery audit across the firmware inspection, LVFS matching, and `0x00d0` / `0x00d1` DFU engine, eliminating bootloader recovery deadlocks, Direct USB and BLE reboot handle drops, `0x00d1` hardware quirk timeouts, and receiver version inspection gaps without changing `config.toml` (`schema v18`) or IPC (`v67`) compatibility.

### Fixed

- **Bootloader recovery deadlocks and 20-byte `0x00d0` restart framing**: Allowed `ReflashBundle` preflight checks to proceed when a wireless peripheral is already in minimal `0x00d0` recovery bootloader mode (where `0x1004` battery telemetry is absent and only the `BOT` bootloader entity is active, avoiding false `BOT64` vs. `MPM22` anti-downgrade blocks), sent `0x00d0::restart` as a 20-byte long report (`0x11`) so minimal bootloaders never drop the exit command, and confirmed post-restart `0x0003` application versions after `ExitBootloader`.
- **`0x00d1` `getCapabilities` `0x7` firmware quirk, true shadow-bank resume, BCD/hex builds, and `modelId` guard**: Tolerated the Logitech `0x00d1` firmware bug where `getCapabilities` replies with `function_id = 0x7` instead of `0x0`, queried `getDfuStatus` before `startDfu` so active interrupted dual-bank transfers resume from their saved block instead of resetting to block `0`, decoded RDFU JSON `"revision"` and `"build"` fields with `0x0003`-matching packed-BCD/hex rules (`"00a9"` -> `169`), and cross-checked RDFU `"modelId"` against live `0x0003` hardware `model_id` values.
- **Direct USB and BLE channel re-enumeration across DFU reboots and `0x00c2` status layout**: Evicted disconnected OS HID handles from the shared channel pool and added automatic channel reopening across Direct USB bootloader PID transitions (including dormant `0x0003` bootloader `trPid` discovery) and Direct BLE reboots, and fixed `0x00c2` (`DfuControlSigned`) `getDfuStatus` decoding so `param` is never misread as a 1-second power-cycle timeout while honoring bit `notAvail`.
- **Read-only Unifying (`0xF1`) and Logi Bolt (`0xF4`) receiver firmware inspection and full LVFS GUID coverage**: Read Unifying receiver `RQR12`/`RQR24` and `BOT` versions via read-only `HID++ 1.0` register `0xF1` (so `Bastille` / `MouseJack` `CVE-2016-10761` security advisories trigger reliably on live receivers while keeping Class 3 flashing permanently blocked and rejecting `.shex`/`.hex` Unifying `.cab` payloads explicitly), read runtime Logi Bolt receiver (`0xC548`) `MPR`/`BOT` entities via register `0xF4`, and expanded LVFS lookup GUIDs with `HIDRAW\VEN_046D&MOD_<12hex>` and `UFY\VID_046D&PID_<4hex>`.

## [0.17.0-beta.2] - 2026-12-31

Hardened the entire HID++ 2.0 DFU wire stack (`0x00c2`, `0x00c3`, `0x00d0`, and `0x00d1` RDFU), `.cab` / `.zip` / `.dfu` / RDFU JSON verification, and live LVFS catalog resolution against real Logitech hardware protocol behavior without changing `config.toml` (`schema v18`) or IPC (`v67`) compatibility.

### Fixed

- **Exact `0x00c2` / `0x00c3` bootloader arming and immediate-reboot handling**: Moved the `"DFU"` unlock magic key to wire bytes `4..7`, separated `0x00c2` (`byte[2] & 1`) from `0x00c3` (`action_type` and `action_data`) status decoding, and switched `0x00c3` targets reporting `action_type == 0` to fire-and-forget arming so devices that reboot into bootloader immediately no longer fail waiting for a reply.
- **Exact `0x00d0` packet numbering, status decoding, and system restart (`0xFF`)**: Fixed `dfuCmdData0..3` framing to 1-based modulo-4 sequence numbering (`1, 2, 3, 0`), masked bit `0x80` (`With_Device_Params`) on status packets, aligned the full `0x00..=0x28` status table (adding `UnsupportedFwEntity` at `0x12` and treating `CommandInProgress` at `0x19` as a wait state), and updated system-wide restarts and `ExitBootloader` recovery to send entity `0xFF`.
- **Real `0x00d1` RDFU dual-bank protocol and JSON container support**: Rewrote the `0x00d1` wire layer and state machine to match Logitech's real 5-function pull-driven RDFU protocol (`getCapabilities`, `startDfu(entity, 10-byte magic)`, `getDfuStatus(entity)`, `applyDfu(entity, defer, force)`, and raw 16-byte `transferDfuData` packets with `DataTransferReady`, `DfuTransferPktAck`, `DataTransferWait`, and unsolicited status events), plus full parsing of Logitech RDFU JSON firmware containers while keeping explicit user confirmation before bank switch mandatory.
- **Live LVFS catalog (`firmware.xml.zst`), relative URLs, `.dfu` headers, and `.zip`-in-`.cab` unwrapping**: Switched on-demand LVFS update checks from the empty legacy `firmware.xml.gz` stub to the active Zstandard-compressed `firmware.xml.zst` catalog with an explicit `FluentLogi` `User-Agent`, resolved relative `<location>` filenames against `https://cdn.fwupd.org/downloads/`, aligned 16-byte `.dfu` header parsing to Logitech's canonical byte offsets (`magicStr` at `1..11`, `encrypt` at `11`, `securLvl` at `13`), and added pure-Rust `.zip`-inside-`.cab` payload extraction while preserving permanent Class 3 (`RQR*`/`U00*`) hard-blocks.

## [0.17.0-beta.1] - 2026-12-31

Added hardware-protected Logitech firmware inspection, on-demand LVFS update lookup, verified offline `.cab` and `.dfu` package flashing for chip-signed devices (`0x00d1` dual-bank and `0x00c2`/`0x00c3` + `0x00d0` bootloaders), and keyboard-accessible bootloader recovery across the background agent, desktop Fluent 2 UI, and `fluentlogi firmware` CLI (IPC `v67`).

### Added

- **Read-only firmware inventory, protocol classification, and security advisories**: Inspects every connected Logitech device and USB receiver via `HID++ 2.0 0x0003` (`IFirmwareInfo`) to list active and inactive firmware entities (`MM.mm.BBBB`), classify DFU safety tiers (`Dual-bank resumable 0x00d1`, `Chip-signed bootloader 0x00c2/0x00c3 + 0x00d0`, `Read-only`, `Blocked legacy unsigned`, and `Hard-blocked Class 3`), and flag vulnerable legacy Unifying receivers (`RQR12 < 12.08`, `RQR24 < 24.06`) with `Bastille` / `MouseJack` security advisories.
- **Manual-only LVFS update lookup and pure-Rust `.cab` / `.dfu` verification**: Queries the Linux Vendor Firmware Service (`LVFS`) metadata catalog strictly on manual user click using model GUIDs only (zero background network calls, zero serial numbers or unit IDs transmitted), extracts Microsoft Cabinet (`.cab`, `TYPE_NONE` and `MSZIP`) archives in pure Rust with a 64 MiB safety cap, verifies `firmware.jcat` `SHA-256` digests and 16-byte `.dfu` headers, enforces exact prefix and entity matching plus anti-downgrade protection, and never downloads or flashes firmware automatically.
- **Isolated 10-gate DFU engine with Bootloader Recovery and black-box flight recorder**: Protects chip-signed `0x00d1` dual-bank updates (requiring explicit user confirmation before bank switch) and `0x00c2`/`0x00c3` + `0x00d0` bootloader updates behind a sealed execution permit and 10 mandatory preflight gates (device battery `>= 30%`, host AC power or `>= 25%` laptop battery, conflicting Logitech process check, Windows sleep inhibition, agent quiescing with exclusive receiver access, direct Bluetooth blocking on `0x00d0`, and explicit receiver-disconnect consent). Persists every state transition via `fsync` to `logs/dfu-journal.jsonl` (separated between Portable and Installed copies), blocks accidental window closes during critical write phases, and supports `ExitBootloader` and `ReflashBundle` recovery whenever a device enters bootloader mode.
- **Fluent 2 Firmware UI card, Receivers integration, 24-language support, and `fluentlogi firmware` rescue CLI**: Added a dedicated Firmware card on each device's **Device** tab and inside **Settings -> Receivers** with a Bootloader Recovery banner, two-step verification assistant, live progress bar, and full 24-locale translations, alongside the keyboard-only `fluentlogi firmware list|check|verify|apply|confirm-switch|cancel|recover|status` CLI suite for headless recovery even when a mouse is in bootloader mode.

### Security

- **Permanent Class 3 and unsigned-legacy hard-block in `WriteFirewall`**: Kept general `0x00c0..=0x00d3` DFU registers permanently blocked for all non-DFU callers and permanently hard-blocked raw ICP flashing on old `HID++ 1.0` Unifying receivers (`RQR12`/`RQR24`) and UVC webcams as well as unsigned legacy `0x00c0`/`0x00c1` DFU paths so FluentLogi cannot trigger hard-brick flash paths.

## [0.16.0-beta.6] - 2026-12-31

Completed a comprehensive Windows 11 Fluent 2 and WCAG 2.1 visual, contrast, interaction, and responsive layout audit across both `FluentLogi` desktop views and `fluentlogi-overlay` HUDs, eliminating Dark/Light/High-Contrast legibility gaps and mouseover/click interaction traps without changing `config.toml` schema (`v18`) or IPC wire compatibility.

### Fixed

- **WCAG contrast across Dark, Light, High-Contrast, and Windows DWM accent themes**: Replaced hardcoded Light-mode `#005FB8` accent blues, bright yellow `#EAB308` caution tones, raw white-on-cyan `"Running"` badges, and dark-navy Studio handles across Flow 2.0, Smart Actions 2.0, Actions Ring Studio, Mouse/Keyboard bindings, Layout Studio leader lines and grids, Installed apps/Starter templates, and 6 overlay HUDs with contrast-verified `Palette` tokens (`text_accent`, `status_success`, `status_warning`, `text_danger`, `is_high_contrast`) and `fluent::accent_for` helpers that clear `>= 4.5:1` for text and `>= 3.0:1` for icons and tracks.
- **Overlay Light Mode, Windows High Contrast, click-through HUDs, and elevation shadows**: Fixed `hud_config::is_dark_mode()` to query Windows `AppsUseLightTheme` live under `Appearance::System`, switched `LockKeyView`, `SmoothScrollView`, `BacklightView`, and `NoticeView` from hardcoded dark surfaces to theme-aware Fluent 2 palettes with High-Contrast support and subtle drop shadows, enabled `WS_EX_TRANSPARENT` click-through on all 6 non-interactive HUD overlays so toasts never block clicks underneath, replaced the low-battery icon on `"Battery fully charged"` notices with a bolt icon and flicker-free in-place dismissal, and sharpened the green Windows tray update dot (`#107C41` with a wider halo moat) for light taskbars at 100% DPI.
- **Actions Ring Overlay and Tray Flyout interaction polish**: Made the sub-ring `"Back to main ring"` button genuinely clickable without triggering click-away dismissal or colliding with `Top`/`Bottom` hover bubbles, matched `ring-cancel` visual geometry to its circular hit zone, cleared stuck drag-scrubbing on mouse release outside the popup, stopped empty-sector clicks from dismissing the ring, highlighted the Tray Flyout `Install update` row with Fluent accent styling, gave disabled rows true `0.36` alpha distinction, synchronized hover with keyboard focus, and prevented `Shell_TrayWnd` taskbar focus restoration before tray actions.
- **Keyboard accessibility, Layout Studio click handling, disabled states, and responsive truncation**: Moved `ButtonGroup` click handlers onto individual buttons across 8 segmented controls so `Enter`/`Space` works everywhere, fixed disabled visual/focus states on report-rate, update-interval, Crown, and Developer buttons, added `stop_propagation()` to nested Layout Studio row actions and prioritized armed `"Place on image"` clicks over neighbor drags, added hover/focus/recording-escape/blur-flush/two-step-delete guards in Smart Actions Studio, wired `SystemAction`/`DeviceControl` step pickers in inline workflows, adjusted Actions Ring and Pointer responsive breakpoints plus German overlay widths (`DPI scrub`, `Backlight`, `Crown`, `Tray Flyout`), and replaced legacy macOS traffic-light dots in the Appearance theme preview with monochrome Windows 11 window controls.

## [0.16.0-beta.5] - 2026-12-30

Removed legacy macOS and Linux platform backends, dependencies, packaging scripts, and CI workflows inherited from upstream `OpenLogi`, replaced compile-time `rust-i18n` catalog macro expansion with a lazy embedded TOML backend, and switched the Windows release build profile to parallel ThinLTO with a minimal Windows-only `xtask` signer.

### Changed

- **Windows-only workspace and dependency pruning**: Removed the `openlogi-permissions` crate, macOS/Linux platform backend modules (`AppKit`/`IOKit`/`CGEventTap`/`Sparkle`/`appicon`/`disclaim`/`gpui-tcc`/`axwatch`/`evdev`/`Wayland`/`X11`/`V4L2`/`udev`), Linux `.deb`/Flatpak/Nix packaging files, Nix/devenv configurations, legacy macOS/Linux CI jobs, and `gpui_platform` macOS/Linux features (`font-kit`, `x11`, `wayland`), shedding over 500 lines of unused crates from `Cargo.lock` while preserving all Logitech `0x4531` hardware keyboard OS-layout registers and `config.toml` (`schema v18`) / `IPC` (`v66`) compatibility.
- **Lazy `EmbeddedLocalesBackend` for all 24 languages**: Replaced the 3x 39,600-insert compile-time `rust_i18n::i18n!` macro expansion across `fluentlogi-desktop`, `fluentlogi-agent`, and `fluentlogi-overlay` with a shared `include_str!` + `OnceLock` TOML backend in `openlogi-ui`, eliminating a 44 GB peak LLVM optimization RAM spike and reducing runtime memory usage by parsing only the active language on demand.
- **Parallel ThinLTO release profile and lightweight `xtask`**: Switched `[profile.release]` from single-threaded `lto = "fat"` + `codegen-units = 1` to parallel `lto = "thin"` and stripped `xtask` down to pure Windows minisign / update-feed generation (dropping bundled C `liblzma` and `zstd` encoders plus AST/macOS/Linux subcommands), cutting Windows release build times dramatically.

## [0.16.0-beta.4] - 2026-12-30

Fixed Windows `\\?\` verbatim path prefixes in the **Installed apps** catalog and **Open application or folder** editor, restored genuine Start Menu application names, resolved Squirrel `Update.exe` shortcuts to real launchers, and cleaned up recent-app paths and list scroll clipping.

### Fixed

- **Removed Windows `\\?\` verbatim path prefixes across catalog, editor, config, and launcher**: Stripped Win32 extended-length `\\?\C:\...` and `\\?\UNC\...` canonicalization prefixes (`\\?\UNC\server\share` -> `\\server\share`) in the **Installed apps** picker, `[...]` browse dialog, **Open application or folder** input validation, `ApplicationTarget` deserialization (automatically healing previously saved `\\?\` entries in `config.toml`), and the OS action launcher so `ShellExecuteExW` reliably opens chosen applications and folders.
- **Restored genuine Windows Start Menu `.lnk` application names and Squirrel `Update.exe` targets**: Preferred the Start Menu shortcut's filename over its `[MS-SHLLINK]` tooltip description so apps like `GitHub Desktop`, `FTPie`, and `Snapclear` display their real titles instead of marketing taglines, resolved Squirrel/Clowd.Squirrel `Update.exe` targets to their sibling launcher stub (or Start Menu `.lnk` when arguments are required) for launching and to version-resilient `exe:<app>.exe` selectors for per-app profiles, upgraded **Recent applications** paths from the Start Menu catalog or `%LOCALAPPDATA%\Microsoft\WindowsApps` execution aliases (`SnippingTool.exe`, `calc.exe`), and clipped scrolling inside **All applications** cleanly so scrolled rows never overlap the section toggle above.

## [0.16.0-beta.3] - 2026-12-30

Separated the unified **Open application or folder** input across keyboard keys, mouse buttons, the Actions Ring, inline workflows, and Smart Actions 2.0 into dedicated **File**, **Folder**, and **URL** target modes with native Windows browse dialogs and one-click **Installed apps** selection.

### Changed

- **Separated `File`, `Folder`, and `URL` target editor with native `[...]` browse dialogs**: Replaced the single combined `"Application or folder path, or URL"` text box with a native Fluent 2 target-type dropdown (**File**, **Folder**, **URL**), an editable path or URL field with mode-specific placeholders and validation (automatically stripping surrounding quotes from Explorer's *Copy as path* and auto-prefixing `https://` for bare domains in **URL** mode), and a native OS `[...]` file or folder picker button right next to the editable path in **File** and **Folder** modes.
- **One-click `+ Installed apps` picker for launch targets across all five editors**: Added the same searchable **Installed apps** popover used in **Settings -> General -> Smooth scrolling** directly to **File** mode across keyboard **Keys**, mouse **Buttons**, **Actions Ring Studio**, inline **Workflow** steps, and **Smart Actions 2.0** (`File` / `Folder` subset on workflow `Open application` steps since `Open URL` is already separate), preserving the application's friendly display name and translated across all 24 `locales/*.toml` catalogs without changing `config.toml` schema (`v18`) or IPC (`v66`).

## [0.16.0-beta.2] - 2026-12-27

Replaced redundant header toolbar controls on the `Devices` overview with passive, configurable live update awareness across the desktop header bar, background agent, and Windows system tray icon and context menu.

### Added

- **Periodic background update checking and configurable check interval**: Added an opt-in background update-feed monitor inside `fluentlogi-agent` and `FluentLogi` with a configurable **Update check interval** (`On startup`, `Every 6 hours`, `Every 12 hours`, `Daily`) under **Settings -> About**. Long-running background tray sessions now discover newly published releases on the active `Stable` or `Beta` channel without restarting the application while making zero network requests whenever **Check for updates** is turned off.
- **Optional green update badge on the Windows system tray icon and one-click tray install action**: Added a subtle top-right green indicator dot (with a transparent contrast halo for both light and dark Windows 11 taskbars and a matching mouseover tooltip line) on the notification-area tray icon, paired with a contextual **Install update vX.Y.Z** entry in the Fluent 2 tray context menu. Both tray indicators remain completely invisible when up to date, can be toggled independently in **Settings -> About** and **Settings -> Tray menu** (or positioned anywhere in the tray layout customizer), and trigger verified Ed25519-signed `.msi` or in-place portable `.zip` installation on click.
- **Subtle `Devices` header update button and left-rail `Settings` indicator dot**: Added a `32 px` Fluent 2 **Update available (vX.Y.Z)** / **Restart to update (vX.Y.Z)** button in the `Devices` header bar alongside a subtle green dot on **Settings** in the navigation rail when a newer version is available, configurable via **Show update button in header** in **Settings -> About**, with full translation parity across all 24 `locales/*.toml` catalogs.

### Changed

- **Cleaner `Devices` header bar and schema / IPC bump**: Removed the duplicate **Flow** and **Settings** buttons from the top-right `Devices` header bar (both remain permanently accessible in the left Fluent 2 navigation rail, including Flow's live readiness dot), bumped the configuration schema to `v18` (with lossless automatic migration from `v17`), and updated the local IPC protocol to version `66`.

## [0.16.0-beta.1] - 2026-12-27

Completed classic `Logitech Options` (`10.26.14`) feature parity and added new `FluentLogi` hardware capabilities (`PLAN-FL-0160-CLASSIC-SECRETS`), including continuous 2D free-angle panning and dual-axis zoom/rotate, `MX-Shift` / `DuoLink` secondary bindings on the main vertical scroll wheel, `Crown` `Shift + Tap` reverse tool cycling with per-tool electromagnet modes and an opt-in local `127.0.0.1:10134` plugin server, interactive pointer speed scrubbing on `0x2205` trackballs, 4-way wheel-tilt gestures, hold-to-seek media controls, a subtle `Flow` screen-edge transition highlight, legacy touch-mouse surface support, and capability-gated `0x1a01` 3D gyro air-mouse control for `Spotlight` presenters.

### Added

- **True 2D free-angle panning (`Pan 2D`, `Pan using touch`, `Space + Drag`) and dual-axis `Zoom & rotate`**: Added four continuous hold-and-move actions (`Pan (2D free-angle)`, `Pan using touch` via native Windows 11 `InjectTouchInput` with inertia and automatic `UIPI` fallback, `Hand-tool pan (Space + Drag)` with panic-safe `LIFO` release for creative apps such as `Photoshop`, `Illustrator`, `Figma`, and `Affinity`, and `Zoom and rotate (2D)` plus `Rotate left` / `Rotate right`) that track diagonal `(dx, dy)` movement simultaneously without single-axis locking while keeping standard 4-way swipe gestures axis-protected.
- **Secondary `MX-Shift` / `DuoLink` bindings on the main vertical scroll wheel**: Added a **Main scroll wheel (MX-Shift / Fn)** card under **Buttons -> MX-Shift** so holding `MX-Shift` or a paired `DuoLink` keyboard `Fn` key temporarily remaps **Wheel scroll up** and **Wheel scroll down** to secondary actions (such as volume, zoom, horizontal scroll, brush size, or tab switching) while leaving unshifted vertical scrolling untouched.
- **Interactive pointer speed scrubbing and per-app profiles on `0x2205` trackballs plus 4-way wheel-tilt gestures**: Extended **Interactive Pointer Speed** (`0x10110`) and the **Pointer** tab's per-application profile bar to `0x2205` motion-scaling trackballs and mice (`MX Ergo`, `Ergo M575`), toggling between two saved percentage speeds on a quick tap or scrubbing `0%` to `100%` live against an on-screen Fluent 2 percentage overlay while held. Unlocked full 4-way + click gesture mode on **Wheel Tilt Left** (`0x005b`) and **Wheel Tilt Right** (`0x005d`) on supported `HID++` mice across both normal and `MX-Shift` layers.
- **`Crown` `Shift + Tap` reverse cycling, per-tool electromagnet modes, and opt-in `127.0.0.1:10134` plugin server**: Holding `Shift` while tapping the `Craft` `Crown` now steps backward through your configured tool cycle, and each entry in **Multi-tool tap cycle** can select its own tactile mode (`Profile default`, `Ratchet`, or `Free spin`) applied automatically to the `0x4600` electromagnet on tool or app switches. Added an opt-in, default-off **Local Crown plugin server (`127.0.0.1:10134`)** toggle on **Crown** that speaks the local JSON WebSocket protocol for desktop plugins (`Lightroom`, `Blender`, `OBS`, `DaVinci Resolve`) while automatically rejecting browser `Origin` requests with `403 Forbidden`.
- **Hold-to-seek media keys, `Flow` screen-edge accent highlight, and touch-mouse surface support**: Added **Fast-forward media** and **Rewind media** actions plus a configurable **Hold Next / Previous Track to seek** switch in **Settings -> General** (tapping `< 380 ms` skips tracks; holding seeks continuously every `150 ms`). Added a toggleable `3 px` click-through Windows accent highlight line (`320 ms`) along the crossed monitor border during **Flow** transitions, and enabled the **Touchpad** configuration tab for `T620`, `T630`, and `T400` touch-surface mice (`0x6110` / `0x6120` / `0x6501`).
- **Capability-gated `0x1a01` 3D gyro air-mouse pointer and expanded `Logitech Options` XML importer**: Added volatile `HID++ 0x1a01` (`Sensor3D`) IMU motion support exposing **Air-mouse pointer (hold)** exclusively on 3D-sensor presenters such as `Logitech Spotlight` (with guaranteed sensor shutoff on button release, disconnect, or the emergency panic chord), extended the read-only `Logitech Options` XML importer for `0x1002a`, `0x10087`, `0x10029`, `0x10110`, and `0x005b`/`0x005d` tilt gestures, and updated all 24 `locales/*.toml` translation catalogs.

### Changed

- **Schema and IPC protocol update**: Bumped the configuration schema to `v17` (with automatic lossless migration and rollback backup from `v16`) and updated the local agent-to-GUI IPC protocol to version `65`.

## [0.15.0-beta.3] - 2026-12-27

Eliminated redundant 58-second wireless `HID++` feature-table re-walks discovered during maximum-verbosity trace auditing, filtered third-party `tarpc` transport noise from diagnostic logs with automatic `25 MiB` per-file size rotation, and cut redundant desktop IPC and asset-reload passes during pointer-hover window transitions.

### Fixed

- **Wireless `HID++` probe-cache freshness across `29 s` recovery scans and sleep/wake transitions**: Extended cached feature-table timestamps whenever an online device answers its single-packet battery refresh live (and across receiver-tracked standby/wake passes for paired `Bolt` and `Unifying` slots) so the background watcher no longer re-walks `IFeatureSet` (`0x0001`) and `0x1b04` control tables over `2.4 GHz` radio every `58` seconds while preserving dead-channel protocol-ping retirement on unresponsive direct connections.
- **Diagnostic log filtering and `25 MiB` size-bounded file rotation**: Scoped noisy third-party RPC, HTTP, TLS, and GPU crates (`tarpc`, `hyper`, `h2`, `rustls`, `mio`, `tokio_util`, `wgpu`, `naga`) out of `LogLevel` directives so `Debug` and `Trace` capture `FluentLogi` and `HID++` diagnostics instead of idle `tarpc` long-poll chatter (while keeping `OPENLOGI_LOG` available for raw transport traces), and added automatic `25 MiB` numbered segment rollover (`<component>.<YYYY-MM-DD>.01.log`) within the 7-file retention window.
- **Pointer-hover desktop IPC elimination, coalesced startup asset reloads, and clean standby/tray logging**: Skipped redundant `DeviceRecord` rebuilds, Bolt-PID asset lookups, and `action_ring_hotkey_conflict` / `smart_action_status` IPC round-trips when an `AgentSnapshot` changes only the hovered or focused foreground application; coalesced parallel startup asset-cache notifications so high-resolution hardware renders decode once instead of three times; suppressed the misleading pre-IPC synthetic-silhouette startup `INFO` message; added a `450 ms` window-creation focus retry when clicking the system tray icon during GUI startup; and downgraded normal wireless standby route withdrawals from `WARN` to `DEBUG`.

## [0.15.0-beta.2] - 2026-12-27

Hardened end-to-end production wiring across the Windows 11 low-level input hook, `DuoLink` free-hand gestures, interactive `DPI` scrubbing, capacitive thumbwheel double-tap timers, `Pointer`-targeted per-application profiles, keyboard per-app editors, and Microsoft Store `WindowsApps` starter-profile discovery.

### Fixed

- **Free-hand `DuoLink` `Fn` hook state, cursor-lock release, and per-application `Off` overrides**: Fixed `WH_MOUSE_LL` gesture-hold state remaining latched after sub-deadzone (`< 18 px`) mouse nudges while holding `Fn`, stabilized initial flick delta anchoring and post-release cursor unlocking, included free-hand gestures in default profile resets, added an inline `DuoLink` keyboard readiness hint, enabled free-hand `Fn` gestures on `G`-series mice paired with `DuoLink` keyboards, and preserved explicit per-application `Off` overrides when the default profile uses free-hand gestures.
- **Interactive pointer speed (`DPI`) one-shot toggles, per-app `DPI` persistence, and slow-wake click detection**: Activating **Interactive Pointer Speed** from one-shot triggers (**Actions Ring**, **Crown**, **Thumb Wheel Tap**, **Touchpad**, or global `F1-F19` keys) now toggles cleanly between `Speed 1` and `Speed 2` with on-screen feedback, releasing a live scrub inside an application with an active per-app `DPI` override updates that app's `DPI` instead of overwriting the global desktop setting, buttons carrying secondary `MX-Shift` raw-XY gestures now still scrub `DPI` smoothly on the primary layer, and wireless wake read latency above `220 ms` no longer misclassifies quick taps as holds.
- **Capacitive thumbwheel double-tap suspend safety and `Pointer`-hover profile switching**: Guarded the `260 ms` thumbwheel double-tap timer during `DeviceIoGate` suspend windows to prevent busy-loop wakeups, and updated `MouseProfileTarget::Pointer` so hovering over an unfocused window switches per-application `DPI`, `SmartShift`, native `0x2121` scroll inversion, and `HID++ 1.0` extra-button profiles in lockstep with button and thumbwheel bindings.
- **Keyboard per-app `Tap & long press`, keyboard `Modified Click` editor, and draft state seeding**: Unlocked per-application **Tap & long press** bindings on the keyboard **Keys** workspace, added the **Modified Click** (`Single`, `Double`, `Triple`) editor to keyboard **Keys**, blocked **Sign Out** and **Shut Down** across both primary mouse clicks, and seeded existing modifier, button, and click-count values whenever re-opening a **Modified Click** binding on mouse **Buttons**, keyboard **Keys**, or the **Actions Ring**.
- **Windows 11 `WindowsApps` execution-alias detection, `GIMP 3` discovery, and device-aware starter templates**: Updated **Scan installed apps...** to resolve `0`-byte `WindowsApps` NTFS execution aliases (`Firefox`, `Blender`, `Teams`, `Spotify`, and Microsoft Store `Office`), added `GIMP 3` (`gimp-3.0.exe` / `gimp.exe`) detection, prevented uninstalled `Discord` updater stubs from false-matching, scoped **Actions Ring Studio** scans directly to the active ring, and filtered starter templates by device kind and hardware capabilities so applying profiles on a keyboard never writes mouse button, `DPI`, or `SmartShift` entries.
- **Daylight proximity-wake backlight popups, dual-keyboard lock-key deduplication, `0x4531` layout refresh, and macro power guard**: Suppressed repetitive `"Backlight off"` popups on `Hands-In` proximity wakes in bright ambient light while keeping explicit brightness-key feedback localized in the active UI language, deduplicated lock-key popups when both `0x4220` and legacy `HID++ 1.0`/USB keyboards are connected simultaneously, refreshed `0x4531` OS-layout detection across `Keep keyboard in OS layout` toggles and reconnects, decoupled thumbwheel sensitivity from `SmartShift` readiness on **Pointer**, and added a minimum human inter-press floor plus single-shot macro enforcement on **Sign Out** and **Shut Down**.

### Changed

- **IPC protocol update**: Bumped the local agent-to-GUI IPC protocol to version `64` to carry active UI locale metadata on keyboard backlight and inhibition overlay notifications.

## [0.15.0-beta.1] - 2026-12-26

Restored ten classic hardware, gesture, profile, and diagnostic workflows from discontinued `Logitech Options` (`10.26.14`) across mice, keyboards, and `Crown` rotary dials, while upgrading per-application profiles to support full multi-way gestures, long-press bindings, wheel-hold actions, and complete pointer and thumbwheel overrides.

### Added

- **Buttonless `DuoLink` free-hand `Fn` motion gestures**: Hold `Fn` on a paired `DuoLink` keyboard and move the mouse without pressing any button to trigger four-way actions or continuous analog adjustments (with quick presets for virtual desktops, media and volume, zoom and pan, or custom directions under **Buttons -> MX-Shift**). Pressing any physical mouse button immediately hands priority back to standard `MX-Shift` clicks and drag gestures so free-hand motion never collides with button chords.
- **Interactive pointer speed (`DPI`) scrubbing and dual-speed toggle**: Bind **Interactive Pointer Speed** to any mouse button, keyboard key, or Actions Ring slot to switch instantly between two saved `DPI` speeds (`Speed 1` and `Speed 2`) on a quick tap, or hold the control and move the mouse left or right to scrub live `DPI` smoothly against an on-screen Fluent 2 slider before saving once on release.
- **Capacitive thumb wheel double-tap support**: Added an independent **Thumb Wheel Double Tap** binding under **Buttons -> Thumb Wheel** for mice with a capacitive thumbwheel touch sensor (such as `MX Master 3` and `MX Master 3S`). Leaving double tap unassigned keeps zero-delay single-tap response, and any physical thumbwheel rotation cancels pending tap detection so rapid horizontal scrolling never triggers false taps.
- **Full per-application gesture, long-press, and wheel-hold overrides with one-click profile sync**: Application profiles on **Buttons** and **Keys** now store complete five-direction gestures, short/long-press pairs, and hold-to-scroll-sideways bindings per application rather than single actions only. Added an **Apply to all applications** action in the inspector to push the selected binding across the default profile and every configured application profile in one step.
- **Complete per-application pointer and thumbwheel profiles**: Added the application profile bar to the **Pointer** tab alongside a new **Invert thumb wheel direction** toggle so vertical scroll direction, thumbwheel sensitivity, and horizontal thumbwheel direction switch automatically per foreground application alongside `DPI` and `SmartShift`.
- **Multi-click support (`Single`, `Double`, and `Triple`) for `Modified Click`**: Expanded **Modified Click** across mouse buttons, keyboard keys, and the Actions Ring with a `Single`, `Double`, and `Triple` click count selector so modifier chords such as `Ctrl + Double Click` or `Shift + Triple Click` work directly without building a macro.
- **Smart keyboard illumination diagnostics, classic `Scroll Lock` popups, and OS layout mismatch detection**: Keyboard backlight popups now display a clear reason caption when illumination stays off in bright ambient light or low-battery power-save mode, and lock-key popups now cover `Caps Lock`, `Num Lock`, and `Scroll Lock` on classic `HID++ 1.0` and corded USB keyboards as well. Multi-platform keyboards left in `macOS` or `iOS` layout mode on Windows now show a non-blocking banner on **Keys** and **Device** with a one-click **Switch to Windows layout** button when `Windows` and `Alt` keys are swapped.
- **Capacitive `Crown` touch preview `HUD` and multi-tool tap cycling**: Resting a finger on the `Crown` dial now displays a subtle Fluent 2 touch preview banner showing the active tool and rotation hints, controlled via **Crown -> Show touch preview HUD**. Added a per-application **Multi-tool tap cycle** list and **Cycle Crown Tool** action so tapping the dial steps sequentially through multiple rotary tools such as brush size, zoom, horizontal scroll, and undo/redo.
- **Offline installed-application scanner for curated starter profiles**: Added **Scan installed apps...** inside the **Add app** dialog to detect installed web browsers, office apps, meeting tools, code editors, creative suites, and media players locally in milliseconds with zero network access, allowing one-click setup across 18 curated Windows starter templates without overwriting existing profiles.
- **Classic direct launch actions and double-press-protected power commands**: Added **Open FluentLogi**, **Context Menu**, **Stop Media**, **Open Default Email**, **Open Media Player**, **Minimize All Windows**, **Hibernate**, **Sign Out**, and **Shut Down** to the action picker. **Sign Out** and **Shut Down** are blocked on primary mouse clicks and require a second press within `2.5` seconds while displaying an on-screen confirmation prompt so accidental presses never close unsaved work.
- **Expanded `Logitech Options` XML importer and 24-language localization parity**: Extended the strictly read-only classic `Logitech Options` XML importer (`Settings -> General` and `fluentlogi import-legacy-options`) to import free-hand `DuoLink` motion gestures, capacitive thumbwheel double-tap bindings, per-application multi-way gestures and pointer/scroll overrides, multi-click modifier bindings, `Crown` tool cycles, and classic system and power actions, and updated all 24 `locales/*.toml` catalogs in lockstep.

### Changed

- **Schema and IPC protocol update**: Bumped the configuration schema to `v16` (with automatic lossless migration from `v15` and full backward compatibility for existing single-action application bindings) and updated the local agent-to-GUI IPC protocol to version `63`.

## [0.14.0-beta.1] - 2026-12-25

Added full support for hardware, protocol registers, `DuoLink` (`Fn` + mouse), and local XML user profiles from discontinued classic `Logitech Options` (`10.26.14`) alongside `Logi Options+`, bringing legacy `HID++ 2.0`, `HID++ 1.0`, and corded USB Logitech mice, keyboards, trackballs, touchpads, and presenters under one local-first Windows 11 app.

### Added

- **Complete classic `Logitech Options` hardware catalog, artwork bridge, and corded USB support**: Added offline device recognition covering all 62 modules from `Logitech Options 10.26.14` plus classic Unifying, Bluetooth, and USB devices (`MX Master` Gen 1, `MX Anywhere 2`, `Performance MX`, `Anywhere MX`, `M705`, `M570`, `M510`, `M500`, `TrackMan Marble`, `LS1`, `K750 Solar`, `K800`, `K830`, `K850`, `K540e`, `K740`, `K350`, `K360`, `K520`, `T650`, `Spotlight`, and `R500`). Classic `HID++ 1.0` and sibling wireless models now resolve high-resolution hardware renders automatically without requiring `HID++ 2.0` model-info queries, while corded USB-only classics (`M500`, `TrackMan Marble`, `LS1`, and `K740`) enroll directly for Windows host-hook button remapping, smooth scrolling, and primary button swap.
- **Legacy `HID++ 2.0` hardware features, `K750` solar light meter, and primary mouse button swap**: Added `HID++ 0x2120` high-resolution wheel and native scroll-inversion support for `MX Master` Gen 1 and `MX Anywhere 2`, `0x1981` and `0x1983` keyboard backlight controls for `K800` and `K830`, legacy touchpad gesture fallbacks (`0x6010` / `0x6011` / `0x6020`), `0x1b02` / `0x1b03` key and button diversion, nominal `0x2200` sensor DPI readouts, and `0x1a00` presenter controls. Added a capability-gated **Solar light meter** card on the **Device** tab for solar keyboards (`K750`, reporting live ambient illumination in lux, charging light quality, and solar battery percentage) and a **Primary mouse button** (`Left` / `Right`) selector on **Pointer** backed by hardware button swap (`0x2005` / `0x2001`) or automatic host-hook fallback.
- **True `HID++ 1.0` register control for classic Unifying peripherals**: Added non-volatile-safe `HID++ 1.0` register support for classic peripherals dropped by `Logi Options+`, including hardware DPI presets (`0x63` on `Performance MX`, `Anywhere MX`, `M705`, and `M570`), keyboard illumination (`0x17` on `K800`), hardware `Fn Lock` (`0x09` on `K800`, `K350`, and `K520`), high-resolution wheel reporting, primary button swap, and live extra-button / function-key capture (`0x00` / `0x01`) with automatic flag restoration on exit, `hardware-reset`, or the emergency panic chord.
- **`DuoLink` (`Fn` + mouse) parity on `MX-Shift` (`schema v15`)**: Extended the secondary **MX-Shift** layer on mouse **Buttons** to support full four-way mouse movement and click gestures in addition to single actions, and added a **Use Fn key as MX-Shift (DuoLink)** toggle on keyboards that report `Fn` over `HID++` so holding `Fn` shifts every connected mouse into its secondary action and gesture layer.
- **Strictly read-only classic `Logitech Options` XML profile importer (`Settings -> General` & CLI)**: Added an offline pure-Rust XML importer under **Settings -> General** and `fluentlogi import-legacy-options` (`--path`, `--dry-run`, `--overwrite`, `--json`) that reads `%APPDATA%\Logishrd\LogiOptions\` (`options.xml`, `apptable.xml`, and `profiles\*.xml`) without modifying any Logitech files, previews discovered devices, button/key bindings, `DuoLink` -> `MX-Shift` assignments, app profiles, and device settings, and saves an automatic rollback snapshot before applying in **Merge** or **Overwrite** mode.
- **24-language localization parity**: Updated all 24 `locales/*.toml` translation catalogs for the solar light meter, primary mouse button selector, `DuoLink` / `MX-Shift` controls, and legacy `Logitech Options` importer.

### Changed

- **Schema and IPC protocol update**: Bumped the configuration schema to `v15` (with automatic lossless `v14 -> v15` migration) and updated the local agent-to-GUI IPC protocol to version `62`.

## [0.13.0-beta.1] - 2026-12-25

Delivered Smart Actions 2.0 with a top-level Fluent 2 automation studio, live keystroke sequence recording, buttonless global-shortcut and application-event triggers, complete offline `.fluentlogi-backup.zip` system backups with automatic rollback snapshots, a strictly read-only local `Logi Options+` profile and macro importer, two-stage low and critical battery alerts, and native `Crown` (`HID++ 0x4600`) and `Touchpad` (`HID++ 0x6501` / `0x6100`) device tabs.

### Added

- **Top-level Fluent 2 Smart Actions 2.0 Studio, live sequence recorder, and buttonless triggers (`schema v14`)**: Added **Smart Actions** to the main navigation rail for building reusable named workflows once and triggering them from any mouse button, keyboard key, Actions Ring slot, Crown press or tap, touchpad gesture, global Windows keyboard shortcut, or application lifecycle event (`Launched`, `Focused`, `Closed` with cooldown and once-per-session guards). Added a live down/up keystroke and delay sequence recorder with `Recorded`, `Fixed (20 ms)`, and `Instant` replay modes, panic-safe LIFO key and modifier release on cancellation, `Run once` / `Repeat while held` / `Toggle loop` execution modes, window-management steps (focus or launch, snap left/right, maximize, minimize, close, move to next display), live Logitech hardware steps (DPI, SmartShift mode, smooth scrolling, backlight level/effect, haptic pulse, Easy-Switch channel, and Flow computer switch), six starter templates, and cross-platform `.toml` / `.json` plus `Logi Options+` macro JSON import and export.
- **Offline `.fluentlogi-backup.zip` system backups and automatic rollback snapshots**: Added pure-Rust offline archive creation, `SHA-256` integrity verification, and selective restoration under **Settings -> General -> System backup and Logi Options+ migration**, bundling `config.toml`, app profiles, Actions Ring layouts, Smart Actions, custom hardware layouts and icons, hardware telemetry counters, and custom locale catalogs with strict Portable (`<portable_root>\backups`) versus Installed (`%APPDATA%\FluentLogi\backups`) separation. Includes a Flow private-key opt-out toggle for migrating backups cleanly onto a second computer without duplicating encryption identities, plus automatic rollback snapshots (retaining the five most recent archives) before restores, `Logi Options+` imports, and in-app updates.
- **Strictly read-only local `Logi Options+` SQLite and WAL importer**: Added an offline migration scanner under **Settings -> General** that copies `Logi Options+`'s local `settings.db` (and active `settings.db-wal` frames) into an isolated temporary workspace without locking or modifying any Logitech files, previews discovered devices, button/key bindings, per-app profiles, Actions Ring slots, Smart Actions macros, and pointer/backlight settings, and imports them in **Merge** or **Overwrite** mode after saving an automatic rollback snapshot.
- **Two-stage configurable battery alerts and full-charge confirmation**: Added a **Battery alerts** section under **Settings -> Floating status** with independent low (`10%-40%`, default `20%`) and critical (`2%-20%`, default `10%`) discharge thresholds, a one-click `Logi Options+ (15% / 5%)` preset, reminder frequency options (`Once per discharge`, `Every 12 hours`, `Every 24 hours`), an optional `100%` full-charge notification, and live **Preview low**, **Preview critical**, and **Preview charged** buttons rendered with distinct amber, crimson, and emerald Fluent 2 overlay accents.
- **Native Fluent 2 `Crown` (`HID++ 0x4600`) and `Touchpad` (`HID++ 0x6501` / `0x6100`) device tabs**: Added capability-gated **Crown** and **Touchpad** tabs that appear automatically on supported hardware (such as `Craft` rotary dial keyboards and `K400 Plus`, `K830`, `T650`, or `Casa` touchpads) while keeping standard mice cleanly excluded. **Crown** supports live Ratchet and Free-spin switching, per-app rotary profiles, 12 two-way **Turn** and **Press + Turn** adjustments, open Actions Ring slot scrubbing, and press/capacitive-tap bindings; **Touchpad** supports tap-to-click, natural scroll, two-finger vertical/horizontal scrolling, pinch-to-zoom, `25%-200%` scroll speed scaling, and custom three-finger swipe/tap bindings, restoring native HID behavior cleanly on exit or reset.
- **CLI automation and 24-language localization parity**: Added `fluentlogi macro` (`list`, `run`, `stop`, `export`, `import`), `fluentlogi backup` (`create`, `inspect`, `restore --no-flow-identity`, `list-auto`), and `fluentlogi import-options-plus` (`--dry-run`, `--overwrite`, `--path`, `--json`), and updated all 24 `locales/*.toml` catalogs in lockstep.

### Changed

- **Schema and IPC protocol update**: Bumped the configuration schema to `v14` (with automatic lossless `v13 -> v14` migration) and updated the local agent-to-GUI IPC protocol to version `61`.

## [0.12.2-beta.2] - 2026-12-25

Fixed Free-spin (`SmartShift`) wheel mode persistence across restarts, updates, and wireless reconnects, and added a runtime **Log level** selector in **Settings -> Developer** with separated log directories for Portable and Installed setups.

### Added

- **Developer diagnostic log level selector and separated log storage**: Added a **Diagnostics and logging** section under **Settings -> Developer** with a six-level **Log level** dropdown (`None (off)`, `Error`, `Warning`, `Info`, `Debug`, and `Trace (all)`) that applies immediately across the desktop UI, background agent, and overlay without restarting. Log files stay strictly separated between portable copies (`<portable_root>\logs`, preserved across in-place `.zip` updates) and `.msi` installations (`%APPDATA%\FluentLogi\logs`), and selecting `None (off)` disables log file creation completely.

### Fixed

- **Persistent Free-spin (`SmartShift`) wheel mode across restarts and confirmation passes**: Toggling Free-spin or Ratchet via a bound mouse button, keyboard shortcut, system tray item, or Actions Ring slot now persists the active wheel mode directly to `config.toml`, cancels pending cold-start confirmation replays, and serializes background volatile reapplies so Free-spin no longer reverts repeatedly after an application restart or update.

## [0.12.2-beta.1] - 2026-12-21

Enabled instant runtime switching between the **Stable** and **Beta** update channels with automatic CDN cache-busting, consolidated all update controls directly into a unified **About** page without nested sidebar sub-entries, reorganized the **Settings** sidebar with clear visual dividers before **Developer** and **About**, and adopted explicit `-beta.N` SemVer pre-release tagging with channel-isolated feed publishing.

### Added

- **Live Stable and Beta update channel switching with CDN cache-busting**: Selecting **Stable** or **Beta** now switches the active update manifest source immediately at runtime and starts a fresh cache-busted check (`?cb=<timestamp>-<seq>`) against GitHub's update feed without requiring an application restart or waiting out `raw.githubusercontent.com`'s 5-minute edge cache.
- **Channel-isolated Windows update feed packaging**: Added an explicit `--channel` option to `xtask release windows-feed`, automatic four-part numeric Windows Installer `ProductVersion` mapping for `-beta.N` releases in `scripts/package-windows.ps1`, and parent-tree preservation in `scripts/publish-update-feed.ps1` so publishing a Beta update never overwrites the Stable channel manifest.

### Changed

- **Unified About & Updates page and separated Settings sidebar footer**: Merged all update status, channel selection, auto-update toggles, and installation-source details directly into **Settings -> About** without nested sidebar sub-items, and reordered the **Settings** sidebar so **Developer** and **About** always sit at the bottom separated by clean horizontal Fluent 2 dividers.

## [0.12.1] - 2026-12-21

Unified the Actions Ring Studio with the docked Fluent 2 master-detail inspector used on mouse **Buttons** and keyboard **Keys**, enabled full bidirectional switching between the Main Ring and all sub-rings, added a dedicated sidebar glyph and unclipped dual-binding slot previews, wired live action/shortcut search and interactive shortcut recording, and fixed a crash when adjusting display brightness over an open ring with Smooth Scrolling enabled.

### Added

- **Bidirectional Main Ring and sub-ring interlinking**: Added a **Back to main ring** action alongside flexible mesh links between any two sub-rings, placed ring navigation targets prominently at the top of the action picker (with one-click **Open sub-ring in editor** / **Back to main ring** jumps), and added automatic breadcrumb cycle unwinding so nested rings never get stuck.
- **Unified Fluent 2 docked slot inspector, live keybind search, and interactive shortcut recorder**: Replaced the constrained floating slot card with the same full-height docked right-hand inspector used across **Buttons** and **Keys**, featuring a collapsible **Current action** card, live **Search actions...** filtering (matching action names, categories, ring links, and keyboard chords such as `Ctrl+C`, `Win+E`, or `Alt+F4`), an interactive **Record** shortcut button with Windows-native `Ctrl+Shift+P` hints, and the unified **Type Text** / **Modified Click** / **Smart Actions** pill bar.
- **Actions Ring navigation icon and unclipped dual-binding slot badges**: Added a matching radial eight-node **Actions Ring** SVG glyph to the left `NavigationView` rail, device tabs, and action menus, distinct left/right mouse click glyphs, and an unclipped bottom two-way wheel badge (`[icon -/+]`) so slots carrying both a mouse/click action and a wheel adjuster display both bindings clearly.

### Fixed

- **Display brightness wheel adjustment crash with Smooth Scrolling active**: Serialized and coalesced monitor `DDC/CI` (`dxva2.dll`) and `WMI` brightness adjustments on a dedicated background worker thread and automatically switched high-resolution wheel events to discrete `120`-delta steps whenever the Actions Ring overlay is open, preventing concurrent `dxva2.dll` handle races and process storms during rapid wheel turns.
- **Cut-off preset pills, sub-ring input truncation, and non-reactive action search**: Eliminated vertical flex squishing and cut-off two-way wheel preset rows on populated Main Ring slots, widened the **New sub-ring name...** field with `Enter`-to-create support, and wired `InputEvent::Change` notifications so typing in **Search actions...** filters the catalog immediately.

### Changed

- **IPC protocol update**: Bumped the local agent-to-GUI IPC protocol to version `60` for `Action::OpenMainRing` and expanded `ActionRingIcon` variants (`ActionsRing`, `MouseLeft`, and `MouseRight`).

## [0.12.0] - 2026-12-21

Delivered Actions Ring 2.0: a dedicated top-level Fluent 2 Actions Ring Studio in the main navigation rail, a global Windows keyboard shortcut and system tray launcher so the radial menu works on any mouse or keyboard, two-way analog wheel and drag scrubbing right on ring bubbles, three-level nested sub-ring folders with hover dwell, click-and-hold or click-only trigger policies, live hardware and system status badges, and full `fluentlogi ring` CLI automation.

### Added

- **Top-level Fluent 2 Actions Ring Studio and cross-device shared ring (`schema v13`)**: Promoted **Actions Ring** to the main left navigation rail alongside per-device **Actions Ring** tabs, backed by a shared cross-device ring configuration that automatically migrates existing setups and supports optional per-device custom overrides. Added a **Test ring now** preview button, a bound hardware controls summary, drag-and-drop and right-click slot editing (copy, paste, swap, clear, and presentation reset), a native file browser that imports custom `.svg`, `.png`, and `.webp` icons into portable `data/custom_icons/` storage, real-time action search, custom slot labels, subtle semantic border accents, and two-step ring resets.
- **Global Windows keyboard shortcut, system tray launcher, and configurable trigger behavior**: Added a kernel-managed Windows global shortcut recorder (with live conflict detection) plus **Show Actions Ring** system tray menu and left-click actions so you can open the radial menu anywhere without sacrificing a physical mouse button. Added **Click & hold**, **Click only**, and **Hold & release** trigger modes with a configurable `150-1,500 ms` hold threshold, optional `40%-100%` surface opacity, `3-60 s` or **Never** auto-close timeout, outside-click dismissal, and full keyboard navigation (`1-8` quick-pick number badges, arrow keys, `Enter`/`Space`, `Backspace`, and `Escape`).
- **Two-way analog wheel and drag scrubbing, `keep_open` toggles, and live status badges**: Enabled scrolling the mouse wheel, scrubbing horizontally, or pressing `-`/`+` directly over an Actions Ring bubble across 12 built-in analog controls (system volume, display brightness, zoom, browser tabs, virtual desktops, window switcher, media track, back/forward history, brush size, keyboard backlight, mouse DPI in `50 DPI` steps, and horizontal scroll) plus custom `-` / `+` action pairs with rate-limited haptic ticks. Added a **Keep ring open after click** option for multi-step adjustments and live status badges showing real-time speaker volume, microphone mute state, active DPI, SmartShift wheel mode, smooth scrolling state, and connected Flow peer count directly on matching slots.
- **Three-level nested sub-ring folders, hover dwell, and curated Windows 11 app templates**: Expanded nested sub-ring folders up to three levels deep with automatic cycle prevention, smooth in-place center transitions that never jump the cursor, multi-level breadcrumb navigation, and configurable `120-800 ms` hover dwell while holding the trigger. Seeded all six Windows 11 starter templates (Web Browsers, Code Editors, Spreadsheets, Creative Design, Video Editing, and Meetings) with tailored eight-slot Actions Ring layouts and matching two-way wheel adjusters, and included shared ring layouts and sub-rings in portable profile exports and imports.
- **`fluentlogi ring` CLI automation**: Added `fluentlogi ring` (`status`, `open`, `dismiss`, `enable`, `disable`, `toggle`, `set-hotkey`, `clear-hotkey`, and `reset`, all supporting `--json` and optional `--device` targeting) for scripting and testing Actions Ring 2.0 from the command line.

### Changed

- **Schema, protocol, and 24-locale updates**: Bumped the configuration schema to `v13` (with automatic lossless `v12 -> v13` migration), updated the local agent-to-GUI IPC protocol to version `59`, and synchronized all 24 `locales/*.toml` translation catalogs.

## [0.11.0] - 2026-12-21

Delivered Flow 2.0 cross-machine desktop orchestration: 2D multi-monitor topology sync, edge transition guards (corner dead-zones, drag protection, fullscreen game/video suppression, and elevated UIPI boundary handoffs), automatic Easy-Switch channel discovery, unified Switch Together across mice and keyboards, Bluetooth transition keystroke buffering and encrypted QUIC software KVM, rich HTML and streaming multi-gigabyte file clipboard sync with cross-border drag and drop, Wake-on-LAN, bindable Flow actions, interactive Windows 11 tray submenu controls, and full `fluentlogi flow` CLI automation.

### Added

- **Fluent 2 Flow Studio 2.0 and 2D multi-monitor topology sync**: Upgraded the standalone **Flow** window with proportional multi-monitor silhouettes inside local and remote computer tiles, corner-deadzone markers, live `KVM` badges, a 2D virtual desk solver with `24 px` magnetic edge snapping and automatic bidirectional `LayoutSync` over mTLS QUIC, and a scrollable Fluent 2 settings rail covering edge guards, keyboard KVM, file transfer rules, Wake-on-LAN, and an inline two-step Flow reset.
- **Accidental-trigger edge guards and Windows UIPI elevated-focus bridge**: Added configurable `16-64 px` corner dead-zones (protecting window close buttons, Start menu, and the taskbar notification area), automatic drag-in-progress suppression during text selection or window resizing, borderless fullscreen game/video and remote-desktop suppression with a custom excluded-app list, and an automatic `GetCursorPos` edge-polling fallback when an elevated Administrator window holds focus while FluentLogi runs as a standard user.
- **One-click Easy-Switch channel auto-detection and unified Switch Together**: Added **Auto-detect channels** in the Flow toolbar and `fluentlogi flow auto-channels` to read `HID++ 0x1815` / `0x1814` host slots across connected mice and keyboards and match paired host names automatically, and enabled **Device -> Switch together** symmetrically on both Easy-Switch keyboards and Easy-Switch mice.
- **Bluetooth transition key buffer and software KVM keyboard forwarding**: Added a configurable post-handoff keystroke buffer (`250-5,000 ms`, default `1,500 ms`) that captures typed keys while a Bluetooth keyboard switches Easy-Switch radio channels and replays them once the target computer links, plus an optional encrypted QUIC software KVM mode for single-host or wired keyboards with automatic modifier release on link loss, UAC/lock-screen safety gating, and a `Ctrl + Alt + Home` local focus recall chord.
- **Rich HTML clipboard, deferred disk-streamed large files, and cross-border drag and drop**: Extended encrypted QUIC clipboard sync with Windows `CF_HTML` rich formatting, disk-backed streaming file transfers up to `4 GiB` or unlimited (streaming directly to temporary files above `4 MiB` with `SHA-256` verification and a live cancellable progress bar), an **On handoff** mode that defers file downloads larger than `2 MiB` until you actually cross onto the target computer, and cross-border Explorer file drag and drop into a configurable receive folder (`Downloads\FluentLogi Flow` by default).
- **Subnet UDP discovery fallback, adapter recovery, and Wake-on-LAN**: Added directed subnet broadcast and unicast UDP beacon discovery (`port 24863`) when mDNS multicast is filtered on Wi-Fi or VLANs, event-driven network-change re-probing across sleep/wake and VPN transitions, passive LAN MAC learning with manual MAC configuration, and Wake-on-LAN magic-packet broadcasting from the Flow inspector, system tray, and CLI.
- **Bindable Flow actions, interactive tray submenu, and `fluentlogi flow` CLI**: Added **Toggle Flow**, **Flow: next computer**, and per-peer **Flow: switch to <Computer>** actions across mouse buttons, gestures, thumbwheels, keyboard keys, and Actions Ring slots; upgraded the Windows 11 system tray Flow entry into an interactive submenu (enable/pause toggle, instant peer switch, offline Wake-on-LAN, receive-folder shortcut, and settings launcher); and added `fluentlogi flow` (`status`, `enable`, `disable`, `toggle`, `peers`, `switch`, `wake`, `auto-channels`, `reset`, all with `--json`).

### Changed

- **Protocol and localization updates**: Bumped the local agent-to-GUI IPC protocol to version `58` for Flow 2.0 display geometry, transfer progress, KVM state, and control RPCs, updated all 24 `locales/*.toml` translation catalogs in lockstep, and switched `scripts/publish-update-feed.ps1` to worktree-free Git index plumbing.

## [0.10.0] - 2026-12-20

Unlocked independent capacitive proximity (`Hands-In` vs. `Hands-Out`) and `USB` power backlight fade-out timers across the full `5 s` to `2 h` hardware range, upgraded all user-facing timing controls across FluentLogi to continuous `1 ms` precision, and added strictly read-only `HID++ 0x4540` factory physical keyboard layout detection with regional keycap legends.

### Added

- **Independent capacitive proximity (`Hands-In` vs. `Hands-Out`) and `USB` power backlight timers (`HID++ 0x1982 v3`)**: Split keyboard illumination fade-out timing under **Device -> Backlight** into three independent hardware timers: **Hands away timer** (`5 s` to `2 h` after hands leave the capacitive proximity zone), **Hands near timer** (`5 s` to `2 h` while hands rest near the keys without typing), and **Plugged-in timer** (`5 s` to `2 h` on external `USB` power). Each timer exposes expanded quick-select presets, flexible custom duration entry (`45`, `45s`, `1m 30s`, `1.5m`, `2h`) snapped cleanly to the hardware's `5-second` steps on `Enter` or **Apply**, `-5 s` / `+5 s` fine-step buttons, one-click **Restore factory timers** from the keyboard's out-of-box registers, and CLI support (`fluentlogi backlight hands-in-duration <SECONDS>` and `fluentlogi backlight reset-timers`).
- **Continuous `1 ms` custom timing across `Tap & long press`, `Status popups`, and `Smart Actions`**: Expanded **Tap & long press** hold thresholds across mouse **Buttons** and keyboard **Keys** to `150-3,000 ms` with seven quick presets (`150 ms` to `1.5 s`) plus direct `1 ms` custom input. Widened **Settings -> Status popups** display duration to `0.5-10.0 s` (`500-10,000 ms`) with seven quick presets, exact millisecond input, and an optional per-rule custom duration override in **Advanced mode**, and expanded **Smart Actions** workflow delay presets from `25 ms` up to `5 s`.
- **Strictly read-only factory physical keyboard layout detection (`HID++ 0x4540`)**: Reads the factory-flashed physical keycap layout code (all 35 Logitech international layouts across `ANSI`, `ISO`, `JIS`, and `ABNT2`, such as `German (ISO)` on `MX Mechanical`) strictly read-only with offline caching so sleeping wireless keyboards retain their layout metadata. Displays the detected layout under **Device -> Device details**, includes it in `fluentlogi list` and diagnostic reports, and adapts extended keycap legends in **Keys** (`^`, `#`, `Alt Gr`, `²`, `*`) to match the physical keyboard.

### Fixed

- **Composite backlight duration formatting**: Fixed intermediate `5-second` hardware durations such as `90 s` or `3,665 s` rendering as raw seconds (`90 s`) instead of human-readable composite units (`1 min 30 s`, `1 hr 1 min 5 s`).

### Changed

- **Protocol and probe-cache refresh**: Bumped the local agent-to-GUI IPC protocol to version `57` and the device capability probe-cache schema to version `24` so existing keyboards automatically populate `0x1982 v3` proximity timers, factory timer defaults, and `0x4540` physical layout metadata, with all 24 `locales/*.toml` catalogs updated in lockstep.

## [0.9.2] - 2026-12-20

Separated Developer settings from per-device Design Editor control, fixed active Design Editor sessions staying open when disabled in Settings, and eliminated crossing or 90-degree vertical callout leader lines during window resizing and layout wraps.

### Added

- **Two-tier Developer settings and per-device Design Editor switch**: Split **Settings -> Developer** into a master **Enable developer settings** switch (controlling custom hardware pack tools and live diagnostics) and a separate **Allow design editor on devices** permission switch, paired with a persistent **Design editor** on/off switch directly on mouse **Buttons** and keyboard **Keys** pages so users can toggle layout editing right on the device.

### Fixed

- **Immediate exit from Design Editor when disabled in Settings**: Turning off either **Enable developer settings** or **Allow design editor on devices** in **Settings -> Developer** now closes any active Design Editor session across open mouse and keyboard views immediately instead of leaving the workspace in editing mode.
- **Responsive resize and layout-wrap callout leader routing**: Kept balanced two-sided mouse callout columns active across medium desktop windows with a docked inspector, pinned primary `Left Click` and `Right Click` cards to their physical sides on angled three-quarter renders such as `MX Master 3S`, prevented custom leader elbows from collapsing into 90-degree vertical walls, and added automatic planar uncrossing plus collision-free card spreading when resizing windows or wrapping to a single column.

## [0.9.1] - 2026-12-20

Fixed a cold-start hardware race condition and Windows `0x2121 HiResWheel` teardown regression that caused hyper-fast 8x-12x native scrolling, unreactive mouse/keyboard bindings, and missing status popups after startup or portable updates.

### Fixed

- **Serialized cold-start hardware sanitizer before capture sessions arm**: Fixed an asynchronous race where the cold-start orphaned-diversion sanitizer (`sanitize_orphaned_diversions_on`) ran concurrently with active mouse (`session::gesture`) and keyboard (`session::keyboard`) capture sessions, completing 1-3 seconds later and silently undiverting freshly armed `0x1b04` buttons, `0x1b04` keyboard special keys, `0x2150` thumbwheels, and `0x2121` smooth wheels until a device setting was manually toggled. First-seen routes now complete cold-start sanitization strictly before `Orchestrator` publishes capture plans, keyboard specs, host-switch links, or volatile wheel writes.
- **Restored `WheelResolution::Low` alongside `WheelEventTarget::Native` during `0x2121 HiResWheel` sanitization and factory reset**: Fixed `restore_wheels_native` leaving `WheelResolution::High` active when switching `0x2121` back to native OS HID reporting, which caused 8x-12x multi-line jumps per ratchet click on Windows over Logi Bolt, Unifying, and Lightspeed receivers (and healed wheels previously stranded in `Native + High` back to `Native + Low`).
- **Extended portable self-updater graceful agent shutdown window**: Increased the portable updater's `WM_CLOSE` drain timeout from `3.0 s` to `8.0 s` so `fluentlogi-agent.exe` finishes clean `0x2121` and `0x1b04` teardown during updates instead of being cut short by `TerminateProcess`.

## [0.9.0] - 2026-12-20

Added an opt-in Developer Mode with a full Visual Hardware Layout Studio for custom hardware images, magnetic hotspot alignment, interactive leader-line drawing, and shareable `.zip` hardware packs, and calibrated out-of-the-box `MX Master 3S` primary-click leader lines.

### Added

- **Opt-in `Settings -> Developer` page with Portable and Installed isolation**: Added a dedicated Developer settings page featuring a master Developer Mode switch, a live storage badge showing whether FluentLogi is running in Portable (`<app_dir>\data\custom_hardware\`) or Installed (`%APPDATA%\FluentLogi\data\custom_hardware\`) mode, a one-click folder opener, `.zip` hardware pack import and export, per-device and global factory layout reset controls, and a connected hardware diagnostics inspector. Custom hardware files are stored outside `data/assets/` with strictly relative filenames so clearing the asset cache never deletes user photos and portable folders stay fully relocatable across drives and updates.
- **Custom hardware image import (`PNG` and `WebP`)**: Users can replace `Stage`, `Hero`, and `Side` hardware renders for any supported or unlisted Logitech mouse or keyboard directly from the Layout Studio, with dimension validation, atomic writes, instant live texture cache reloads without restarting the app, and an optional toggle to preserve or hide the stock keyboard backlight glow mask.
- **Interactive Visual Hardware Layout Studio for Mouse `Buttons` and Keyboard `Keys`**: Added an interactive **Edit layout** workspace across both mouse and keyboard tabs with model-wide (`depot_*`) and unit-specific (`unit_*`) scopes. Users can drag button and keycap anchor dots with `4 px` magnetic Smart Guides and an optional `0.5%` snap grid (`Shift` temporarily bypasses snapping; `Arrow` / `Shift+Arrow` nudges precisely), draw leader lines directly from callout cards onto physical controls (including previously unplaced `HID++ 0x1b04` keys), drag callout cards between sides or four keyboard perimeter bands with equal-spacing snapping and one-click **Auto-align spacing**, drag leader-line elbow handles (right-click resets to auto), undo and redo changes (`Ctrl+Z` / `Ctrl+Y`), and reset individual markers, markers only, or the entire device layout back to factory defaults without touching button or key bindings.

### Fixed

- **Out-of-the-box `MX Master 3S` primary click leader alignment**: Derived `Left Click` and `Right Click` hotspot anchor positions relative to the scroll-wheel axis so angled three-quarter renders such as `MX Master 3S` place both primary click dots cleanly on their physical button plates out of the box, while top-down mouse renders remain symmetric.

## [0.8.1] - 2026-12-20

Unified the visual presentation of extended `HID++ 0x1b04` keyboard keys with standard function-row keys by replacing on-keycap overlay pills with a symmetric four-side perimeter callout layout around the keyboard.

### Changed

- **Four-side perimeter callout badges for extended keyboard keys**: Calibrated extended hardware keys on full-size and compact 75% MX keyboards (`MX Mechanical`, `MX Mechanical Mini`, `MX Keys`, `MX Keys S`, `MX Keys Mini`, and `Craft`) now render with the same outer Fluent 2 callout cards, non-crossing leader lines, and subtle keycap hotspot targets as standard top-row keys, leaving the keyboard photo unobstructed. Left-edge keys (`Grave`, `Tab`, `Caps Lock`, `Left Shift`) align down the left side, lower-row modifiers and `Right Shift` align neatly in a mirrored bottom callout band below the keyboard, `Delete` and `Backslash` join the upper navigation group, and compact 75% right-edge navigation keys remain grouped down the right edge with responsive vertical sizing across compact and fullscreen windows.

## [0.8.0] - 2026-12-20

Unlocked previously hidden `HID++` hardware capabilities across Logitech keyboards and mice (extended programmable keys, per-device primary mouse clicks, cross-device `MX-Shift`, `Tap & long press` dual bindings, hold actions, and onboard register controls) backed by a multi-layer anti-brick safety architecture and emergency recovery tools.

### Added

- **Multi-layer anti-brick safety architecture**: Added a central `HID++` write firewall that blocks firmware-update (`DFU`), hidden, and engineering registers and forbids writing permanent `persistently_diverted` bits, paired with read-before-write flash-wear throttling for non-volatile registers. A mandatory primary-click guard ensures every mouse profile always keeps at least one reachable `Left Click` button (enforced in both the desktop UI and `config.toml`), while cold-start sanitization automatically clears orphaned diversions left behind after crashes or external software.
- **Three-tier Fluent 2 safety warnings, 15-second auto-revert, and emergency recovery**: Remapping critical system keys or primary mouse buttons now shows contextual Fluent 2 `InfoBar` guidance with a non-blocking 15-second **Keep change / Revert now** safety countdown. Holding `Left Shift + Right Shift + Esc` for 2 seconds triggers a zero-hook global panic reset that releases held modifiers, clears active diversions and key locks, and enters a visible safe mode; held modifiers also flush automatically on UAC, Winlogon, and session lock transitions, and both the **Device** tab and the CLI (`fluentlogi panic-reset`, `fluentlogi hardware-reset`) provide one-step hardware factory recovery.
- **Dynamic `HID++ 0x1b04` extended keyboard keys**: Added an **Extended keys** toggle in the keyboard **Keys** workspace that unlocks all 13 previously hidden programmable keys on MX Mechanical, MX Mechanical Mini, MX Keys / MX Keys S, and MX Keys Mini (`Delete`, `Caps Lock`, `Tab`, `Grave`, `Backslash / Hash`, `Left/Right Shift`, `Left/Right Ctrl`, `Left/Right Windows`, `Left Alt`, and `Right Alt / AltGr`) as calibrated on-keycap Fluent 2 hotspots without crossing leader lines. Any additional divertable `0x1b04` controls advertised by other keyboards appear automatically in the inspector rail, bound extended keys stay visible, and conflicts with hardware `0x4521 DisableKeys` locks show a one-click re-enable banner.
- **Per-device primary mouse click customization**: Added an opt-in **Customize primary clicks** toggle in the mouse **Buttons** workspace to remap `Left Click` (`0x0050`) and `Right Click` (`0x0051`) strictly per device over `HID++ 0x1b04` (never via global OS mouse hooks so secondary mice and touchpads stay untouched), complete with an atomic **Swap Left and Right Click** quick action for left-handed setups.
- **Cross-device `MX-Shift` secondary layer**: Unlocked **MX-Shift** across all `0x1b04` mice, trackballs, keypads, and keyboards with real-time cross-device hold synchronization (holding an `MX-Shift` key on a keyboard shifts mouse buttons and thumbwheels, and vice versa) and added the **Normal | MX-Shift** layer switcher to both **Buttons** and **Keys**.
- **`Tap & long press` dual bindings and unified hold actions**: Added a **Tap & long press** binding mode (`Short tap` and `Long press` actions with configurable `250 ms`, `500 ms`, or `750 ms` hold threshold) alongside **Precision DPI Shift**, **Hold Modifier**, **Hold Shortcut**, and **Switcher Hold** across both mouse and keyboard inspectors (cleanly marked as pulse-only on capacitive `Thumb Wheel Tap`), plus transparent `SendInput` anti-tamper guidance in the **Workflow** macro editor.
- **Onboard hardware register visibility on the `Device` tab**: Added inspection and factory reset controls for persistent `0x1c00` EEPROM host-slot remaps, guaranteed `0x4522` key-lock cleanup during factory and panic resets, keyboard `0x8060`/`0x8061` report-rate selection, and explicit host-slot confirmation guards for legacy `0x1814` Easy-Switch devices without `0x1815` pairing metadata.

### Changed

- **IPC protocol refresh**: Bumped the local agent-to-GUI IPC protocol to version `56` to carry live `divertable_cids` discovery, safe-mode panic/resume controls, persistent remap inspection, and full hardware factory reset commands.

## [0.7.4] - 2026-12-18

Aligned out-of-the-box Logitech keyboard special-key behavior with Logitech Options+ and added native factory reset controls for both individual keys/buttons and all bindings across keyboards and mice.

### Added

- **Out-of-the-box Logitech Options+ default actions for keyboard special keys**: Host-executed special keys on `HID++ 0x1b04` keyboards (including Calculator, Microphone Mute, Screen Capture, Dictation, Emoji Picker, Display Brightness, Show Desktop, Search, Lock Screen, Task View, Start Menu, App Switch, Input Language Switch, and Browser Tab controls) now work automatically out of the box without requiring manual key assignments first, while firmware-native controls (Backlight Brightness, Backlight Effect, Media/Volume, Print Screen, Fn Lock, and standard typing or navigation keys) remain natively handled by the keyboard unless explicitly customized. Unbound special keys in the **Keys** workspace now also display their real stock default action instead of a generic label.
- **Native per-key/button and all-bindings factory reset**: Added one-click **Reset to factory default** controls inside the keyboard **Keys** header and mouse **Buttons** inspector (covering standard buttons, wheel-hold buttons, five-direction gesture buttons, thumbwheel rotation presets, and capacitive Thumb Wheel Tap), alongside a confirmation-protected **Reset all bindings** action in the profile bar and device overview panels to restore every customized binding in the active scope cleanly in one step.

## [0.7.3] - 2026-12-13

Redesigned the keyboard `Keys` workspace into a native Windows 11 Fluent 2 master-detail layout matching mouse `Buttons` and fixed scrollable action lists painting rows outside rounded panel borders.

### Changed

- **Windows 11 Fluent 2 keyboard `Keys` workspace**: Replaced the legacy OpenLogi floating card layout on the keyboard **Keys** tab with a full-bleed Fluent 2 master-detail workspace featuring the active profile inheritance bar, a full-height docked right-hand inspector rail (listing all programmable keys with semantic icons at rest and transitioning in place to a searchable action catalog with one-click shortcut recording when a key is selected), responsive keyboard scaling from compact desktop windows up to 4K and ultrawide fullscreen displays (`1,320 px` hero stage), semantic key icons and legends in every callout badge instead of anonymous dots, and a live key readout bar beneath the keyboard render.

### Fixed

- **Strict scroll clipping inside binding panels and compact popovers**: Fixed scrollable action lists inside constrained panels overflowing past their parent card's rounded bottom border when vertical space was tight. Compact panel surfaces and docked inspector scroll regions now shrink cleanly (`min_h_0`) and clip scrolled rows strictly inside their container bounds at every window height.

## [0.7.2] - 2026-12-13

Aligned Windows 11 `Screenshot`, `Zoom In` / `Zoom Out`, `Minimize Window` / `Maximize Window`, `Sleep`, and extended PC/Copilot shortcut handling directly with Logitech Options+ so every action works reliably in pure user mode.

### Fixed

- **Reliable Windows 11 `Screenshot` overlay activation**: Windows 11's shell input layer ignores user-mode synthetic `Print Screen` keystrokes when opening Snipping Tool. Matching Logitech Options+'s Windows snipping preset, **Screenshot** now triggers `Win + Shift + S` whenever Windows 11's Print Screen snipping setting is enabled (opening the interactive Snipping Tool bar for region, window, fullscreen, or video capture even when FluentLogi runs elevated as Administrator) and falls back to hardware-scancode `Print Screen` (`E0 37`) when the user turned off Windows snipping for third-party capture utilities.
- **Universal layout-independent `Zoom In` and `Zoom Out`**: Switched **Zoom In** and **Zoom Out** on Windows to `Ctrl + Mouse Wheel` (`+120` / `-120` wheel steps, matching Logitech Options+) instead of `Ctrl + =` / `Ctrl + -`, so zooming works consistently across Microsoft Word, Excel, PowerPoint, Outlook, PDF viewers, Windows Photos, File Explorer, editors, and all web browsers without keyboard-layout conflicts or triggering Excel's Insert Cells dialog.
- **Single-click `Minimize Window` and `Maximize Window`**: Updated **Minimize Window** and **Maximize Window** on Windows to post native `WM_SYSCOMMAND` (`SC_MINIMIZE` / `SC_MAXIMIZE`) commands directly to the active top-level application window (guarding against desktop and taskbar shell surfaces, with `Win + Down` / `Win + Up` fallback), so maximized windows minimize immediately on the first button press instead of merely un-maximizing.
- **Privileged Windows `Sleep` standby transition**: Enabled `SeShutdownPrivilege` on the agent's process token before requesting standby via `powrprof.dll`, matching Logitech Options+ so **Sleep** succeeds reliably instead of failing silently when the privilege starts disabled.
- **Extended function keys (`F21`-`F24`), Copilot chords, and `ContextMenu` parity**: Added full shortcut parsing, global smooth-scroll hotkey registration, and `E0` extended hardware scan-code synthesis for `F21` through `F24` (including Windows 11 Copilot `Super + Shift + F23`), `ContextMenu` / `Apps` (`E0 5D`), `ScrollLock`, `Pause`, and right Windows (`E0 5C`).

### Changed

- **IPC protocol refresh**: Bumped the local agent-to-GUI IPC protocol to version `55` so running background agents automatically restart onto the expanded `F21`-`F24` and system-key shortcut vocabulary after updating.

## [0.7.1] - 2026-12-13

Fixed Windows 11 `Screenshot`, `Lock Screen`, and `Switch Applications` actions, added layout-aware symbol and German/ISO QWERTZ shortcut support across the injector and recorder, and attached authentic `E0` hardware scan codes to extended media, browser, and calculator keys.

### Fixed

- **Authentic `Print Screen` hardware scan code and native Windows 11 `Screenshot` behavior**: Updated the **Screenshot** action to emit an authentic `E0 37` hardware `Print Screen` press (`VK_SNAPSHOT` with extended scan code `0x37`, without forcing `Win + Print Screen`), triggering Windows 11's configured Snipping Tool or third-party screenshot application reliably while keeping **Capture Region** on `Win + Shift + S`. Custom shortcuts using `PrintScreen` or `Alt + PrintScreen` now carry the same hardware scan code.
- **Working `Lock Screen` and `Switch Applications` actions on Windows 11**: Replaced synthetic `Win + L` keystrokes (blocked by the Windows kernel) with the native `LockWorkStation` session API so buttons bound to **Lock Screen** lock the PC immediately, and routed **Switch Applications** through the native Windows 11 `Window Switcher` shell target instead of `SendInput` `Ctrl + Alt + Tab` (which Windows ignores without `uiAccess` manifest privileges).
- **Layout-aware symbol, brush-size, zoom, and German/ISO shortcut support**: Resolved punctuation and symbol shortcuts dynamically against the active foreground keyboard layout instead of hardcoded US-QWERTY virtual keys so **Increase/Decrease Brush Size** (`]` / `[`), **Zoom In**, and custom symbol chords trigger the intended characters on German QWERTZ and international layouts rather than dead keys or `ß`. Extended the shortcut recorder and parser to accept physical `+` (`Ctrl+Plus` / `Ctrl++`), ISO `#` and `<`, and German umlaut and eszett keys (`ö`, `ä`, `ü`, `ß`).
- **Extended hardware scan codes for media, browser, and calculator actions**: Added `E0` extended Set-1 hardware scan codes to **Play / Pause**, **Next / Previous Track**, **Volume Up / Down / Mute**, **Browser Back / Forward**, and **Open Calculator** so fullscreen DirectInput/RawInput games and low-level hooks recognize synthetic presses identically to physical keyboard keys.

### Changed

- **IPC protocol refresh**: Bumped the local agent-to-GUI IPC protocol to version `54` so running background agents automatically restart onto the widened international shortcut vocabulary after updating.

## [0.7.0] - 2026-12-13

Added local on-device hardware odometer and microswitch telemetry for supported Logitech mice alongside sensor-gated ambient-light, greeting light-wave, and critical-battery illumination controls for supported keyboards.

### Added

- **Local mouse hardware odometer and microswitch telemetry (`HID++ 0x2250`, `0x2251`, `0x2121`, `0x1b04`)**: Added a sensor-gated **Hardware telemetry** card under the **Device** tab displaying DPI-calibrated optical sensor travel in meters and kilometers, true physical scroll-wheel and horizontal thumbwheel revolutions (plus linear scrolled wheel meters on mice reporting wheel diameter geometry such as the 24 mm MagSpeed wheel), SmartShift electromagnetic clutch transitions, and per-switch hardware click counts (including Left Click, Right Click, Middle Click, Back, Forward, Gesture button, SmartShift/DPI, and capacitive Thumb Wheel Tap) strictly from on-chip firmware counters and hardware switch events without CPU-heavy OS mouse-movement hooks. Includes instant **Lifetime** and **This session** scope switching, live two-second counter refresh while viewing the **Device** tab, automatic pre-harvesting before DPI changes so mixed-DPI travel stays physically accurate, 100% local persistence in `hardware_telemetry.json`, and one-click local statistics reset.
- **Sensor-gated keyboard greeting wave (`WOW`), ambient-light sensor (`ALS`) feedback, and `< 10%` battery cutoff (`HID++ 0x1982`)**: Added a dedicated **Power-on light wave** switch in the **Device -> Backlight** card (shown only on keyboards advertising `WOW` support, such as MX Mechanical, and persisted directly to keyboard memory), live ambient-light sensor status captions under **Automatic brightness** (active brightness regulation level, bright-daylight LED shutoff to save battery, and temporary manual keyboard-key override), live critical-battery (`< 10%`) shutoff feedback under **Battery saving**, and CLI support via `fluentlogi backlight wow <on|off>`.

### Changed

- **Protocol, probe-cache, and localization updates**: Bumped the local agent-to-GUI IPC protocol to version `53`, bumped the device capability probe-cache schema to version `22` so connected mice and keyboards automatically probe `0x2250`, `0x2251`, `0x1b04` button analytics, and `0x1982` `WOW` capabilities, and updated all 24 `locales/*.toml` catalogs in lockstep.

## [0.6.2] - 2026-12-13

Separated Windows in-app updates between portable ZIP directories and `.msi` installations so portable copies update themselves cleanly in place without ever running the `.msi` installer.

### Fixed

- **Strict portable vs. `.msi` in-app self-update separation**: Portable Windows copies (identified by `fluentlogi-installation.json` with `"source": "windows-portable"` and not registered to a per-user `.msi` install location) now download, verify (`SHA-256` plus Ed25519 minisign signature), extract, and apply the matching `-portable.zip` package in place instead of selecting or launching the `.msi` installer. User data (`config.toml`, `data\`, `state\`, and custom files) stays untouched while sibling `fluentlogi-agent.exe` and `fluentlogi-overlay.exe` processes are shut down cleanly before replacing binaries and relaunching `FluentLogi.exe`.

## [0.6.1] - 2026-12-13

Gated the capacitive `Thumb Wheel Tap` binding control on live `HID++ 0x2150` hardware capability detection so only mice with a physical thumbwheel tap sensor display the option.

### Fixed

- **Hardware-accurate `Thumb Wheel Tap` detection (`HID++ 0x2150`)**: Queried the `0x2150` thumbwheel capability flags during device discovery so **Buttons -> Thumb Wheel -> Thumb Wheel Tap** appears only on mice whose firmware reports a capacitive single-tap sensor (such as MX Master 3 and MX Master 3S) and stays hidden on mice without one (such as MX Master 2S and MX Master 4), while keeping the row visible whenever an existing non-default tap binding was migrated from another mouse so it can still be reset.

### Changed

- **Protocol and probe-cache refresh**: Bumped the local agent-to-GUI IPC protocol to version `52` and the Bolt device probe-cache schema to version `21` so existing installations automatically re-probe thumbwheel single-tap support on startup.

## [0.6.0] - 2026-12-13

Consolidated the full Windows 11 parity and superiority roadmap into one release: display-synced smooth thumbwheel scrolling, MX Mechanical backlight effects and CoreAudio microphone mute, inline Smart Actions workflow automation with persistent hardware button remapping, continuous analog gestures with sub-50 ms wireless wake recovery, full per-app profiles for keyboards and pointer settings with portable import/export, nested Actions Ring sub-rings with custom local icons, and encrypted Flow clipboard and file synchronization.

### Added

- **Smooth thumbwheel scrolling and expanded Windows 11 actions**: Added display-synced (`DwmFlush` VSync) smoothing for the horizontal thumbwheel (`HID++ 0x2150`), software scroll inversion on Windows mice without a hardware invert flag, repeatable thumbwheel presets (Zoom, Brush size, and Display brightness in normal and reversed directions), and 20+ native Windows 11 actions including Task View, Emoji picker, Voice typing, Notification Center, Windows Search, input language switching, window snap and monitor moves, double/triple/modified clicks, native `SetSuspendState` sleep, and DDC/CI plus WMI display brightness controls.
- **MX Mechanical backlight effects, live hardware preview, plugged-in timer, Fn-Lock OSD, and global Mic Mute**: Added full `HID++ 0x1982` effect selection (Static, Breathing, Contrast, Reaction, Random, and Waves) with instant RAM wake and live hardware preview whenever changing brightness levels (including `0` = off), toggling lighting, or switching effects (plus live brightness drag preview on RGB keyboards), a separate plugged-in backlight fade-out timer, expanded `MX Mechanical` (`2b366`) key mappings, live `0x40A3` `Fn+Esc` status popups, and native Windows CoreAudio global microphone mute (`ToggleMicMute`, `MuteMic`, `UnmuteMic`) across mouse buttons, keyboard keys, Actions Ring slots, status popups, and the Fluent 2 system tray flyout.
- **Customizable system tray mouseover tooltip (`Settings -> Tray menu`)**: Added a live-updating multi-line Windows 11 notification-area hover tooltip with full user customization over ordered status lines (App title, Connected devices, Battery summary, Offline devices, Smooth scrolling, Momentum scrolling, Active app profile, Microphone status, Logitech Flow, and Custom text lines), per-device detail switches (Battery status, Connection type, Active DPI, Wheel mode, and Compact format), a live `127`-character UTF-16 budget counter, and an inline live mouseover preview card.
- **Inline Smart Actions workflow builder, Unicode typing, and persistent hardware remap**: Added a shared Fluent 2 inline multi-step Smart Actions editor (shortcuts, delays, shell commands, Unicode text typing, mouse clicks, and app launches) across mouse buttons, keyboard keys, and Actions Ring slots, native Windows `SendInput` UTF-16 text injection, and an opt-in persistent `0x1b04` CID-to-CID hardware button remap toggle with one-click factory reset and automatic cleanup of stale remaps.
- **Continuous analog gestures, sub-50 ms fast wake, and Modern Standby recovery**: Added proportional hold-and-drag gesture scrubbing powered by unclamped Windows `WM_INPUT` raw mouse deltas, one-click analog gesture presets (Volume and Track, Zoom and Pan, Media Scrub, and Window Snap), rapid `0x1D4B` wireless wake-from-sleep reapplication, and automatic recovery across Windows 11 Modern Standby (`GUID_CONSOLE_DISPLAY_STATE`) and lock-screen unlocks (`WTS_SESSION_UNLOCK`).
- **Per-app keyboard, DPI, and SmartShift profiles, UWP detection, templates, and profile bundles**: Extended per-application profile switching to keyboard function keys and live mouse DPI and SmartShift wheel modes, added UWP `ApplicationFrameHost.exe` child-process unwrapping for Microsoft Store apps, shipped curated Windows 11 starter app templates, and added portable TOML and JSON profile import/export in **Settings -> General** and via `fluentlogi profile export` / `import`.
- **Nested Actions Ring sub-rings, custom local icons, and encrypted Flow clipboard and file sync**: Added named nested sub-rings with in-place navigation and center/right-click back handling, custom local SVG and PNG slot icons in both the editor and live overlay, end-to-end encrypted mTLS QUIC Flow synchronization for UTF-8 text, PNG/BMP images, and staged `CF_HDROP` files (up to 64 MiB with self-write echo suppression), and Per-Monitor V2 physical-pixel edge crossing for mixed-DPI multi-monitor layouts.

### Changed

- **Windows 11 localization and thumbwheel ergonomics**: Updated all 24 locale catalogs in lockstep with new Windows 11 action, backlight, Smart Actions, profile, sub-ring, and Flow clipboard labels, replaced macOS-only terms (`Mission Control`, `Launchpad`) with native Windows 11 names (`Task View`, `Start Menu`), and fixed thumbwheel discrete action cooldowns so continuous spins no longer extend cooldown timers indefinitely.
- **Protocol and schema compatibility**: Bumped the local agent-to-GUI IPC protocol to version `51` while keeping `schema_version = 12` `config.toml` files fully backward-compatible with safe defaults for all new fields.

## [0.5.1] - 2026-12-12

Hardened HiDPI multi-monitor tray placement, nested submenu ergonomics, 125% UI scale wrapping, status popup trigger coverage, OS-hook smooth-scroll glide cancellation, and shortcut-recorder hotkey handling.

### Fixed

- **HiDPI and mixed-DPI tray flyout and cursor alignment**: Enabled `PerMonitorV2` DPI awareness in the Windows background agent (`fluentlogi-agent.exe`) before creating any window or input hook, ensuring tray flyout placement, Actions Ring cursor coordinates, and pointer-hover window detection match physical screen coordinates accurately at `125%`, `150%`, and `200%` display scaling.
- **Tray flyout height clamping, submenu scroll memory, and focus handoff**: Clamped the Fluent 2 tray flyout height to the scaled monitor work area so long menus scroll cleanly above the taskbar on `200%`-scaled `1080p` displays, locked the initial vertical expansion direction across submenu resizes, preserved parent scroll offset and keyboard focus when navigating in and out of device submenus, auto-scrolled keyboard `Up`/`Down` selection into view, restored focus to the previously active application before running custom tray shortcuts, debounced right-click toggle-to-close on the tray icon, stripped orphaned section headers above empty device groups, supported CLI arguments in custom tray commands, and freed transient Win32 `HICON` handles while refreshing taskbar icons live on Windows theme changes.
- **Standard 1x wheel resolution restored on Windows exit (`HID++ 0x2121`)**: Handing a diverted high-resolution mouse wheel (such as the MX Master 3S over Logi Bolt or Unifying) back to native Windows HID reporting on agent exit or UIPI fallback now always resets `0x2121` to standard `1x` ratchet resolution (`Low`), eliminating `8x-12x` (`24-36` line) scroll jumps after quitting FluentLogi even when **High resolution** was selected in Pointer settings.
- **Immediate VSync glide stop for OS-hook smooth scrolling**: Toggling smooth scrolling off now immediately wakes the scroll output worker to cancel in-flight `DwmFlush` VSync momentum frames and clear residual sub-notch scroll quantization even when no further wheel ticks arrive.
- **Complete status popup trigger coverage**: Wired Advanced Mode custom rules for **Battery alerts** (`BatteryStateChanged`), surfaced concrete **Ratchet** and **Free spin** wheel-mode popups after confirmed hardware writes (including DPI and wheel-mode changes selected from the Windows tray menu and initial uncached DPI preset steps), and ensured direct USB or Bluetooth disconnects display **Disconnected** popups with full product names on first connection.
- **Re-recording the active global smooth-scrolling shortcut**: Temporarily suspends Windows `RegisterHotKey` interception (with a 30-second automatic failsafe resume) while the Settings shortcut recorder is listening, so pressing your currently active toggle shortcut records cleanly instead of toggling smooth scrolling mid-capture.
- **Responsive wrapping at 125% UI scale and 1:1 tray preview**: Enabled clean multi-line wrapping on segmented controls in **Settings -> Tray menu** and **Settings -> Status popups** for long localized labels at `125%` scale, eliminated the empty card gap when **Advanced mode** is turned off, expanded real device rows and shortcut badges inside the inline tray preview, expanded Settings search keywords across all sub-controls, added a direct **Customize tray menu** shortcut under **Settings -> General**, and refined English and German localization copy.

## [0.5.0] - 2026-12-08

Restored the classic Logitech "Toggle Smooth Scrolling" keybind, expanded floating status popups into a dedicated Settings page with per-event switches and an Advanced Mode custom rule builder, replaced the legacy Win32 tray context menu with a native Windows 11 Fluent 2 flyout, and added a full Tray menu customizer.

### Added

- **Global "Toggle Smooth Scrolling" keyboard shortcut (`Settings -> General -> Smooth scrolling`)**: Record any system-wide Windows keyboard shortcut (such as `Ctrl+Alt+S` or `Ctrl+Shift+F9`) directly in Settings to switch smooth scrolling on or off from any application without losing your saved allow/exclude application lists. Ideal for browser-based web apps, remote-desktop tabs, and web games running inside an otherwise whitelisted browser.
- **Bindable "Toggle Smooth Scrolling" action across all inputs**: Added **Toggle Smooth Scrolling** under the **Scroll** category for mouse buttons, gestures, long-press bindings, keyboard function keys, and Actions Ring slots.
- **Dedicated Status popups Settings page (`Settings -> Status popups`)**: Moved floating status popups into their own top-level Settings page with nine clear event switches (Smooth scrolling, Lock keys, Keyboard backlight, DPI and precision mode, Wheel mode changes, Low battery alerts, Device connections, App profile switches, and Easy-Switch/Flow) alongside screen placement, opacity, margin, and duration controls.
- **Advanced Mode custom popup trigger rules**: Enable **Advanced mode** inside **Settings -> Status popups** to trigger tailored popups on specific state changes, apps, or devices using `{state}`, `{device}`, `{value}`, and `{app}` placeholders, semantic accent tones, and a one-click live **Test** button.
- **Native Windows 11 Fluent 2 system tray flyout**: Replaced the legacy Win32 `HMENU` popup with a theme-aware Light/Dark Fluent 2 tray flyout featuring `8 px` rounded geometry, `14 px` / `12 px` `Segoe UI Variable` typography, live status badges, in-card drill-down device submenus (battery, transport, DPI presets, SmartShift wheel mode, and device settings), keyboard navigation, and live tray-icon visibility toggling without restarting the agent.
- **Full Tray menu customizer (`Settings -> Tray menu`)**: Configure the tray icon's left-click action (`Open FluentLogi`, `Open tray menu`, `Toggle smooth scrolling`, or `Open settings`) and personalize the menu structure by adding built-in entries, separators, custom section labels, or custom commands/URLs, reordering or toggling individual items, and checking changes in an inline live preview or live tray popup.
- **CLI toggle and shortcut commands**: Added `fluentlogi api scroll-policy toggle` and `fluentlogi api scroll-policy set-hotkey <CHORD> | --clear` for scripted automation.

### Removed

- **Obsolete per-app tray smooth-scroll item**: Removed the legacy `"Allow / Exclude <app> for smooth scroll"` Windows tray menu entry and its locale keys in favor of the global **Smooth scrolling** toggle and selective policy settings.

### Fixed

- **Hi-Res mice staying smoothed when app-wide smooth scrolling is toggled off with empty lists**: Fixed an edge case where switching global smooth scrolling to `Off` after clearing custom application lists could still leave high-resolution Logitech mice in selective mode instead of immediately switching to discrete `120`-delta wheel notches.
- **Windows debug and layout stack headroom**: Configured an 8 MiB virtual stack reserve on Windows MSVC targets (matching macOS and Linux defaults at zero physical RAM cost until touched) so large translation catalogs and deep GPUI settings trees never overflow the default 1 MiB Windows stack.

## [0.4.1] - 2026-12-08

Completed open-source license and upstream attribution compliance across source files, installers, and the in-app About page, enabled cryptographic minisign-verified in-app Windows updates via GitHub, and configured GitHub Actions CI for FluentLogi.

### Added

- **Comprehensive license and upstream attribution (`NOTICE` and `design/LICENSE`)**: Added a top-level `NOTICE` documenting FluentLogi's `MIT OR Apache-2.0` licensing, upstream derivation and changes from `AprilNEA/OpenLogi`, `0BSD` provenance for `openlogi-hidpp`, and trademark disclaimers, alongside `design/LICENSE` confirming that all FluentLogi icons are original geometric Fluent 2 artwork.
- **Minisign-verified Windows update feed**: Added an automated signing and manifest pipeline (`xtask release windows-feed` and `scripts/publish-update-feed.ps1`) that signs Windows `.msi` and portable `.zip` packages with Ed25519 minisign keys and publishes signed `channels/stable/latest.json` and `channels/beta/latest.json` feeds to the `update-feed` branch on GitHub.
- **GitHub Actions Windows CI workflow**: Added a dedicated Windows x64 CI workflow running Clippy, workspace tests, and release compilation automatically on pushes and pull requests to `main`.

### Changed

- **Bundled license and attribution notices in every Windows distribution**: Updated both the WiX `.msi` installer and the portable `.zip` packager to install `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, `README.md`, and `CHANGELOG.md` into the application directory, and surfaced the `MIT OR Apache-2.0` license and clickable `AprilNEA/OpenLogi` attribution link directly in **Settings -> About**.
- **FluentLogi-native update source and HTTP identification**: Pointed the built-in Windows updater to FluentLogi's signed GitHub update feed with an embedded minisign public key, updated the asset client User-Agent to identify `fluentlogi-assets`, and cleaned up `.github` templates and workflows for `scorpion421/FluentLogi`.

### Removed

- **Stale upstream translated READMEs**: Removed leftover translated OpenLogi README copies and language badges under `docs/` that referenced upstream OpenLogi's proprietary logo assets.

## [0.4.0] - 2026-12-08

Unified the entire desktop interface onto a strict Fluent 2 visual grid with flush vertical and horizontal alignment across all screens, a two-size typography system, and two consistent interactive control heights.

### Changed

- **Unified flush alignment across every window and view**: Aligned the top header bar, Home gallery (Grid, List, and Carousel views), Device Detail workspaces, Settings pages, and auxiliary windows (Add Device, Flow, and Update Consent) onto one shared 20 px page margin with exact left-edge alignment between header titles and content cards at every window width and interface scale.
- **Strict two-size typography scale**: Consolidated all interface text across every screen, dialog, and badge onto two crisp font sizes (14 px for headings, controls, and body copy; 12 px for captions and metadata), using Semibold vs Regular weight and text contrast for clean visual hierarchy without size clutter.
- **Consistent 32 px and 24 px button and control heights**: Standardized all standalone buttons, segmented view switchers, inputs, dropdown selectors, navigation tabs, and Settings action buttons to 32 px height with identical label typography and spacing, while keeping nested micro-controls (card overflow menus, chip close buttons, and compact monitor-position cells) strictly at 24 px.

### Fixed

- **Aligned card metadata, list rows, and narrow Settings fields**: Centered top-row transport and battery indicators and bottom-row device names, category tags, and menu buttons inside gallery cards; aligned battery readouts horizontally inside List view rows; fixed undersized 24 px wrapper containers around 32 px Settings dropdowns; and enabled clean wrapping on right-aligned Settings text fields so long localized labels never clip at 125% interface scale.

## [0.3.0] - 2026-12-08

Added native in-app Windows Bluetooth device discovery and pairing directly inside the Add Device window, and introduced full device removal (including hardware unpairing from USB receivers and Windows Bluetooth) across the home gallery, navigation rail, Device tab, and Receivers settings page.

### Added

- **Native in-app Windows Bluetooth pairing (`Add Device`)**: Pair Logitech Bluetooth LE and Classic Bluetooth mice and keyboards directly inside FluentLogi without leaving the app or opening Windows Bluetooth Settings. **Add Device** now presents **Bluetooth** alongside connected Logi Bolt and Unifying receivers (even when no USB receiver is plugged in), checks Bluetooth radio availability upfront, discovers nearby pairable Logitech peripherals in real time, renders keyboard pairing passkeys directly inside FluentLogi, and automatically rescans so newly paired devices appear immediately.
- **Full "Remove device" lifecycle across all device surfaces**: Added **Remove device...** for online and offline wireless devices across the **Devices** gallery card menu and right-click context menu, the left navigation rail context menu, the device **Device** tab (**Configuration** card), and active occupied slots under **Settings -> Receivers**. Removing a receiver-paired device unpairs its active and stale receiver slots and deletes its saved FluentLogi settings; removing a Bluetooth device safely releases open agent HID handles, unpairs it from Windows Bluetooth, and removes its saved settings; clicking **Remove device...** on a plugged-in wired USB device explains clearly to unplug the cable first.

### Changed

- **Unified Add Device connection picker and localized messaging**: Updated the Add Device flow and all 24 `locales\*.toml` catalogs with dedicated Bluetooth pairing copy, transport-specific removal confirmations, and updated connection help text. Bumped the agent IPC wire protocol to `v48`.

## [0.2.1] - 2026-12-08

Fixed Settings sidebar section jump anchors, wrapped long update error messages cleanly above 100% interface scale, and eliminated flaky hover highlighting when moving directly across adjacent rows in the keyboard Keys list.

### Fixed

- **Settings sidebar jump anchors**: Clicking any nested section link under **General** or **Appearance** (such as **Floating status popups**, **Administrator privileges**, **Momentum scrolling**, or **Theme**) now scrolls the target section straight to the top of the Settings pane, both within the current page and when jumping from another page. Scaled the Settings sidebar width cleanly for higher interface scales (`228-250 px`) with ellipsis fallback so section labels stay readable.
- **Truncated update error messages above 100% UI scale**: Removed single-line truncation on the **Settings -> Updates** status banner so detailed update errors wrap cleanly onto multiple lines at `110%` and `125%` interface scale while keeping the **Check for Updates** button aligned inside the card.
- **Inconsistent mouseover highlighting in the keyboard Keys list**: Fixed a hover-transition race where moving the pointer directly between adjacent key rows allowed the leaving row to clear the newly entered row's highlight and keyboard leader line. Hover ownership now tracks the active key reliably when sweeping in either direction across keyboard rows, callouts, and keypad targets.

## [0.2.0] - 2026-12-08

Added full customization for floating status popups (Caps Lock, Num Lock, Scroll Lock, keyboard backlight, and low-battery alerts), added an option to always launch FluentLogi with Administrator privileges on startup, localized the Settings search bar, and fixed the blank Settings view after switching languages.

### Added

- **Configurable floating status popups (`Settings -> General -> Floating status popups`)**: Choose any of seven screen anchor positions (`Top left`, `Top center`, `Top right`, `Center`, `Bottom left`, `Bottom center`, `Bottom right`) via a visual screen picker that automatically stays clear of the Windows taskbar, select either the monitor under the mouse cursor or the primary monitor, tune popup opacity (`30%-100%`), edge distance (`16-120 px`), and indicator display duration (`0.8-5.0 s`), trigger a live on-screen preview with **Show preview**, and reset to defaults in one click.
- **Always start FluentLogi as Administrator (`Settings -> General -> Administrator privileges`)**: Added a startup elevation toggle so FluentLogi automatically requests Windows Administrator privileges (UAC) on launch when enabled. If UAC is declined, FluentLogi falls back safely to standard-user mode so Settings remain accessible.

### Changed

- **Unified Floating status popups section**: Grouped the existing lock-key and low-battery notification switches together with the new popup layout and appearance controls under `Settings -> General`, updating descriptions across all 24 editable `locales\*.toml` catalogs.
- **Localized Settings shell and search box**: Replaced the third-party Settings container with an in-app Fluent 2 Settings shell whose search placeholder (`Search...` / `Suchen...`) and empty-search message load directly from `locales\*.toml` and update live on language switch or **Reload**.

### Fixed

- **Blank Settings page after changing UI language or reloading translations**: Fixed an issue where switching the interface language or clicking **Reload** left the Settings pane blank until Settings were reopened. Active pages now repaint immediately in the new language, and stale search terms from the previous language clear automatically when they no longer match any entries.

## [0.1.5] - 2026-12-08

Completed the German UI translation pass across all Windows settings and navigation pages, replaced leftover technical scroll jargon with clear everyday labels, and fixed the "Restart as Administrator" handoff so elevation completes reliably without hanging.

### Fixed

- **Reliable "Restart as Administrator" handoff**: Moved the UAC elevation request off the main UI thread, attached the UAC prompt to the active FluentLogi window handle so Windows surfaces it in the foreground, released the single-instance lock immediately once UAC is accepted, and fixed background agent replacement when the taskbar notification icon is turned off. After approval, the elevated FluentLogi window now opens directly back on `Settings -> General`.
- **Stale agent filename in troubleshooting notice**: Updated the Windows background-service troubleshooting message across all 24 locale catalogs to reference `fluentlogi-agent.exe` instead of the legacy upstream filename.

### Changed

- **Complete German localization audit**: Professionally translated all remaining English strings in `de.toml` (including **Receivers**, **Target window picker**, **Administrator privileges**, **Language files**, and the **Logi Options+** conflict notice) and cleaned up compound nouns and Windows terminology.
- **Clear smooth-scrolling status labels**: Replaced the confusing developer jargon badges (`Smooth HiDPI` / `Weiches HiDPI` and `Standard 120-delta`) with plain labels (`Smooth scrolling` / `Weiches Scrollen` and `Standard (notched)` / `Standard (Rasterstufen)`) and aligned the Smooth wheel description with the unified global rules in `Settings -> General`.

## [0.1.4] - 2026-12-08

Unified smooth-scrolling rules onto a single global whitelist in `Settings -> General` shared by all mice and simplified the per-mouse Pointer tab to a single Smooth wheel switch with a direct shortcut to General settings.

### Changed

- **Single unified smooth-scrolling whitelist**: Hardware-diverted `HID++ 0x2121` mice (such as the MX Master 3S) and the OS scroll hook now evaluate the exact same global application policy in `Settings -> General`. Editing rules in `Settings -> General` or via the Windows tray immediately governs every connected mouse and automatically collapses legacy per-device whitelist duplicates.
- **Simplified mouse Pointer -> Scrolling card**: Removed the duplicate `Off | Selective` selector and second application list from the device Pointer tab, keeping a single **Smooth wheel** toggle switch (which automatically activates `Selective` mode globally when turning it on from `Off`) alongside a compact hint and **Open settings** button jumping directly to `Settings -> General`.
- **Removed redundant pointer-follow toggle**: Removed the duplicate "Follow window under pointer" switch inside the smooth-scrolling editor because the same preference already sits directly above it under **Mouse button profiles** (`Pointer` / `Focused`).

## [0.1.3] - 2026-12-08

Moved installed Windows configuration and data to native `%APPDATA%\FluentLogi`, made portable distributions fully self-contained with editable `locales\*.toml` files in both packages, replaced the passive active-target readout with a drag-and-drop crosshair window picker, and fixed the untranslated `receivers.title` navigation label.

### Added

- **Drag-and-drop crosshair window picker**: Replaced the passive `Active target` card in the selective smooth-scrolling editor with a native Windows crosshair picker. Hold and drag the crosshair onto any desktop window (including elevated Administrator apps) to inspect its live executable name and pin it for one-click **Allow** or **Exclude** without focus switches overwriting it.
- **Open, runtime-editable language files (`locales\*.toml`)**: Shipped all 24 `.toml` translation catalogs directly in `locales\` for both the Windows MSI installer and the portable `.zip` archive, added live runtime loading for edited and custom `.toml` locale files across the desktop app and Windows tray, and added **Open folder** and **Reload** actions under `Settings -> Appearance -> Language`.
- **Self-contained portable storage**: When running from a portable copy (`fluentlogi-installation.json` with `"source": "windows-portable"`), FluentLogi now stores `config.toml`, `locales\`, `data\`, and `state\` exclusively inside the executable directory with zero writes to the host user's profile.

### Changed

- **Native Windows data directory (`%APPDATA%\FluentLogi`)**: Installed Windows copies now store `config.toml`, `data\`, `state\`, and optional user `locales\` overrides under `%APPDATA%\FluentLogi` with clean native backslashes instead of Linux-style `%USERPROFILE%\.config/fluentlogi`. Existing pre-0.1.3 configurations in `%USERPROFILE%\.config\fluentlogi\config.toml` are automatically imported once without modifying the old file.

### Fixed

- **Untranslated `receivers.title` navigation item**: Fixed the left navigation rail entry displaying the raw key `receivers.title` instead of the localized `receivers.receivers` label (`Receivers` / `Empfaenger`).

## [0.1.2] - 2026-12-08

Removed the global HiDPI smooth-scrolling mode in favor of a cleaner two-state (`Off` / `Selective`) whitelist model, added automatic Windows UIPI elevation protection so elevated Administrator windows never lose scrolling, and introduced optional elevated operation in Settings.

### Added

- **Automatic Windows UIPI elevation protection**: Detects when the hovered window belongs to a higher-integrity process (such as an Administrator IDE or terminal while FluentLogi runs as a standard user) and automatically releases HID++ `0x2121` wheel diversion and OS-hook interception for that window so native hardware kernel scrolling continues working without interruption.
- **Administrator privileges controls in Settings -> General**: Added a Windows privileges card showing whether FluentLogi runs as a standard user or Administrator, a one-click **Restart as Administrator** action that cleanly hands off the GUI lock and replaces any unprivileged background agent, and an optional **Start agent as Administrator at login** toggle managing a Windows Task Scheduler `ONLOGON` `/RL HIGHEST` task (`FluentLogiElevatedAgent`) without racing the standard `HKCU\Run` entry.

### Changed

- **Two-state smooth-scrolling model (`Off` and `Selective`)**: Removed global HiDPI (`Always`) mode across configuration, the desktop policy editor, the Windows tray menu, and the `fluentlogi api scroll-policy` CLI. Existing `config.toml` files containing `mode = "always"` or legacy `smooth_scroll = true` / `smooth_wheel = true` flags automatically migrate to `Selective` mode on load.

### Fixed

- **Zero scrolling in elevated whitelisted apps**: Fixed an issue where manually adding an elevated Administrator application (such as `antigravity.exe`) to the smooth-scrolling whitelist while FluentLogi ran as a standard user caused all wheel input inside that window to stop because Windows UIPI dropped synthetic `SendInput` wheel events.

## [0.1.1] - 2026-12-07

Replaced the inherited macOS-oriented Windows scroll easing with a faithful Windows port of Logitech Options+ smooth scrolling, synced to the display refresh rate, and added live receiver-conflict detection.

### Added

- **Authentic Windows smooth-scrolling engine**: Ported the two-stage velocity-adaptive exponential smooth-scrolling filter, speed-dependent precision ramp (fine 1-line precision on slow turns scaling smoothly to full 1:1 travel on fast spins), fractional residual accumulator, and dominant-axis lock (`100 ms`, `2:3` hysteresis) from Logitech Options+ into the Windows scroll worker.
- **Display VSync pacing (`DwmFlush`)**: Synchronized Windows smooth-scroll frame emission directly to the Windows DWM VBlank with 60 Hz reference normalization, keeping identical glide timing across 60 Hz, 120 Hz, 144 Hz, and 240 Hz monitors while idling at 0% CPU between scrolls.
- **Live Logi Options+ conflict warning**: Added a non-blocking Fluent 2 `InfoBar` in the desktop app that detects when `logioptionsplus_agent.exe` is running alongside FluentLogi and guides the user to quit it so both agents do not compete for the same Logitech receiver.

### Fixed

- **Free-spin multi-line jump on Windows**: Removed the abrupt velocity gain jump that occurred when a free-spinning wheel (such as the MX Master 3S in free-spin mode) crossed the legacy free-spin threshold with momentum enabled, replacing it with continuous velocity-adaptive smoothing and direct integer `WHEEL_DELTA` injection.

## [0.1.0] - 2026-12-07

Initial Windows 11 Fluent 2 release of FluentLogi, forked from the upstream
`AprilNEA/OpenLogi` Rust HID++ and GPUI foundation.

### Added

- **Selective per-application smooth scrolling**: Added a four-tier smooth-wheel policy (`disabled_apps`, built-in browsers, `enabled_apps`, and unmatched fallback) so browsers and editors receive sub-notch high-resolution smooth scrolling while games and unlisted desktop apps receive crisp discrete `+/-120` `WHEEL_DELTA` detents.
- **Discrete notch accumulator**: Added an integer `120` `WHEEL_DELTA` remainder accumulator in the scroll worker that converts diverted `HID++ 0x2121` high-resolution wheel reports into exact whole-notch steps whenever the focused or pointed application evaluates to standard scrolling.
- **Windows 11 Fluent 2 design system**: Added native `DWM` Mica window backdrops, automatic Windows system accent color synchronization, Fluent 2 typography and elevation tokens, and system Light/Dark/High-Contrast theme adherence across the desktop app.
- **Fluent 2 desktop shell and policy editor**: Added a WinUI-style collapsible `NavigationView` shell, `InfoBar` status banners, and an interactive Selective Smooth Scrolling editor for managing mode selection, built-in browser inclusion, allowed apps, and excluded apps.
- **Fluent 2 Windows overlays**: Styled the Actions Ring, keyboard backlight HUD, lock-key indicator, and low-battery notice with native Windows 11 rounded acrylic/card geometry, crisp elevation borders, and system accent highlights.
- **Windows tray quick controls**: Added a native Windows notification-area menu displaying connected device status and battery readouts alongside one-click controls for DPI presets, SmartShift mode, smooth-scroll mode switching, and launching or exiting FluentLogi.
- **CLI scroll-policy automation**: Added `fluentlogi api scroll-policy` subcommands (`get`, `set-mode`, `allow`, `exclude`, `remove`, and `eval`) with structured JSON output and optional `--device` scoping for headless automation and live policy verification.
- **Original FluentLogi icon set**: Created original Fluent 2 vector and multi-resolution icon assets (`.ico`, `.png`, `.icns`, and monochrome tray icons) with a reproducible generator script (`scripts/generate-icons.ps1`).
- **Windows release packaging**: Added per-user WiX v6 `.msi` packaging (`packaging/windows/FluentLogi.wxs`), a portable `.zip` layout with installation marker (`fluentlogi-installation.json`), `SHA256SUMS.txt` verification manifests, and `scripts/package-windows.ps1`.

### Changed

- **Unified SemVer 0.1.0 workspace**: Standardized all workspace crates, Windows PE `VERSIONINFO` resources, CLI binaries, and installer manifests on FluentLogi `0.1.0` with dedicated `FluentLogi.exe`, `fluentlogi-agent.exe`, `fluentlogi-overlay.exe`, and `bin/fluentlogi.exe` binary names.
- **Configuration schema v12**: Extended `config.toml` to schema version 12 with global and per-device `smooth_wheel_policy` tables and automatic migration from legacy boolean smooth-scroll toggles.
- **Isolated local-first profile paths**: Moved configuration, cache, state, lock files, and named-pipe IPC endpoints into dedicated `fluentlogi` paths (`~/.config/fluentlogi/config.toml`) with one-time non-destructive import from legacy OpenLogi configurations.

### Security

- **Local-first execution boundary**: Kept all HID++ device communication, input hooks, and IPC strictly local with zero cloud accounts, zero telemetry, and per-user non-elevated Windows installation under `%LocalAppData%\Programs\FluentLogi`.
- **Safe process lifecycle during upgrades**: Configured the Windows MSI installer to gracefully close running per-user `FluentLogi.exe`, `fluentlogi-agent.exe`, and `fluentlogi-overlay.exe` instances during upgrades without requiring administrator privileges.
