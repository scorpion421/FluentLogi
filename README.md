# FluentLogi

![Beta](https://img.shields.io/badge/beta-0.17.0--beta.5-8764B8?style=flat)
![Stable](https://img.shields.io/badge/stable-0.11.0-0078D4?style=flat)
![Tests](https://img.shields.io/badge/tests-5%2C088%20passing-107C10?style=flat)
![Stack](https://img.shields.io/badge/stack-Rust%201.99%20%2B%20GPUI%20%2B%20Fluent%202-B7410E?style=flat)
![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-5C2D91?style=flat)

FluentLogi is a lightweight, local-first Windows 11 companion for Logitech HID++ mice, keyboards, receivers, Litra lights, and UVC webcams, built in Rust with GPUI and native Fluent 2 styling. Its Windows smooth-scrolling engine is modeled directly on Logitech Options+'s scroll dynamics and rewritten from scratch in pure Rust, combining authentic display-synced (`DwmFlush` VSync) high-resolution wheel smoothing with a selective four-tier per-application gate so browsers and editors scroll smoothly while games and legacy desktop apps keep crisp discrete `120` `WHEEL_DELTA` notches. FluentLogi is forked from and credits upstream [AprilNEA/OpenLogi](https://github.com/AprilNEA/OpenLogi).

> [!NOTE]
> **Active Beta branch preview (`v0.17.0-beta.5`, ahead of Stable `v0.11.0`):** You are viewing the `beta` branch, where upcoming `1.0` capabilities undergo real-hardware testing before promotion to `main` (**Stable**). Compared to Stable `v0.11.0`, the Beta channel now adds a **strictly read-only Firmware Inspector and Security Advisory suite** (read-only `0x0003` entity inspection, `HID++ 1.0` Unifying `0xF1` and Logi Bolt `0xF4` receiver version inspection, `Bastille`/`MouseJack` vulnerability advisories, on-demand Zstandard LVFS release lookup via UI and `fluentlogi firmware list|check`, direct links to official Logitech updaters, and an unconditional `WriteFirewall` block guaranteeing zero writes to device flash memory), **Actions Ring Studio 2.0**, **Smart Actions 2.0**, a separated **`File` / `Folder` / `URL`** target editor with native OS `[...]` pickers and **`+ Installed apps`**, offline `.fluentlogi-backup.zip` system backups, strictly read-only **`Logi Options+`** and discontinued classic **`Logitech Options` (`10.26.14`)** profile importers, full **`HID++ 1.0`** register and **`K750` solar light meter** support, **`DuoLink`** (`Fn` + mouse gestures, free-hand motion, and shifted main vertical wheel), 2D free-angle **`Pan`** and **`Zoom & rotate`**, live **`DPI` and trackball speed OSD scrubbing**, 4-way **`Wheel Tilt`** gestures, **`Thumb Wheel Double Tap`**, native **`Crown`** and **`Touchpad`** tabs, **`0x1a01` 3D gyro air-mouse** control, **hold-to-seek** media keys, **`Flow` screen-edge highlights**, `0x4531` OS-layout mismatch detection, configurable **battery alerts**, and passive **Stable / Beta** update awareness (header update pill, optional green tray badge, and tray menu install action). Pre-release builds automatically save a rollback snapshot before migrating `config.toml` (`schema v18`); pick Stable `v0.11.0` on `main` if you prefer conservative production updates.

## Table of contents

- [Executive summary](#executive-summary)
  - [Beta branch preview (v0.16.0-beta.2)](#beta-branch-preview-v0160-beta1)
  - [Key differences from OpenLogi](#key-differences-from-openlogi)
  - [Why FluentLogi does not flash firmware](#why-fluentlogi-does-not-flash-firmware)
- [Installation and quickstart](#installation-and-quickstart)
- [Usage and commands](#usage-and-commands)
- [Architecture](#architecture)
- [SemVer and license](#semver-and-license)

## Executive summary

> [!TIP]
> **Hidden hardware bonus on MX Master 3 and MX Master 3S (`Thumb Wheel Tap` and `Thumb Wheel Double Tap`):** The metal thumb wheel contains a built-in capacitive touch sensor (`HID++ 0x2150` `single_tap`) that Logitech never exposed in Logi Options+ and later dropped from the MX Master 4 firmware. Open **Buttons -> Thumb Wheel** in FluentLogi to bind both a single light tap (**Thumb Wheel Tap**, zero added latency when double tap is unbound) and a quick double tap (**Thumb Wheel Double Tap**) to distinct actions without lifting your thumb.

| Capability | Summary |
| --- | --- |
| Windows 11 Fluent 2 design | Native `DWM` Mica backdrop, system accent synchronization, WinUI `NavigationView` shell, strict two-size (`14 px` / `12 px`) typography, uniform `32 px` / `24 px` control heights on a unified `20 px` alignment grid, `InfoBar` status banners, and customizable floating status popups. |
| Selective smooth scrolling | From-scratch pure-Rust reimplementation of Logitech Options+'s Windows smooth-scrolling dynamics for both the main wheel (`0x2121`) and horizontal thumbwheel (`0x2150`) with `DwmFlush` VSync pacing, software scroll inversion, and a four-tier per-application gate (`disabled_apps` -> built-in browsers -> `enabled_apps` -> discrete `120` `WHEEL_DELTA` fallback). |
| Hidden `Thumb Wheel Tap` & `Double Tap` (MX Master 3 / 3S) | Unlocks the capacitive touch sensor inside the metal thumb wheel (`HID++ 0x2150` `single_tap`) for both instant single-tap and `260 ms` double-tap bindings (with `0 ms` fast path when double tap is unbound and instant wheel-roll cancellation). |
| Local hardware odometer and sensor-gated backlight | Reads on-chip mouse movement (`0x2250`), physical MagSpeed and thumbwheel revolutions plus linear wheel meters (`0x2251` + `0x2121`), and per-switch click counts (`0x1b04` analytics including Left/Right Click) locally without CPU-heavy OS mouse hooks, and exposes independent `Hands-In` / `Hands-Out` capacitive proximity and `USB` power fade-out timers (`5 s` to `2 h` in `5 s` hardware steps with custom input and factory timer restore) alongside sensor-gated ambient-light (`ALS` daylight LED shutoff), power-on greeting wave (`WOW`), and `< 10%` critical-battery illumination controls (`0x1982 v3`). |
| Smart Actions 2.0, gestures, and hardware unlock | Top-level Fluent 2 **Smart Actions 2.0 Studio** with reusable named workflows, live down/up keystroke sequence recording (`Recorded`, `Fixed 20 ms`, `Instant`) with panic-safe LIFO key release, buttonless global hotkeys and app-lifecycle triggers (`Launched`, `Focused`, `Closed`), `Once` / `WhileHeld` / `ToggleLoop` repeat modes, window management, live Logitech hardware steps, starter templates, and `Logi Options+` macro JSON import/export; plus out-of-the-box special-key defaults on `0x1b04` keyboards, read-only `0x4540` physical keyboard layout detection (35 layouts), **Extended keys** unlocking all 13 hidden keys on MX Mechanical and MX Keys, per-device **Customize primary clicks** with atomic Left/Right swap, cross-device **MX-Shift**, **Tap & long press** dual bindings (`150-3,000 ms`), analog `WM_INPUT` hold-and-drag gestures, MX Mechanical 6-effect backlighting, native **Crown** (`0x4600`) and **Touchpad** (`0x6501` / `0x6100`) device tabs, CoreAudio global mic mute, and sub-50 ms wake recovery. |
| Anti-brick safety and onboard registers | Protocol write firewall blocking `DFU`/hidden/engineering registers and persistent diversions, flash-wear throttling, mandatory `Last-Left-Click-Standing` guard across UI and `config.toml`, cold-start orphaned-diversion cleanup, three-tier Fluent 2 `InfoBar` warnings with a 15-second auto-revert countdown, zero-hook `Left Shift + Right Shift + Esc` (2 s) global panic chord, `0x1c00` EEPROM remap inspection/reset, keyboard `0x8060` report-rate selection, and `fluentlogi panic-reset` / `hardware-reset` CLI rescue commands. |
| Developer mode and Visual Hardware Layout Studio | Two-tier **Settings -> Developer** controls (**Enable developer settings**, **Allow design editor on devices**, and a live six-level **Log level** selector from `None (off)` through `Trace (all)` writing strictly separated `logs\` directories for Portable vs Installed copies) plus a direct per-device **Design editor** on/off switch on mouse **Buttons** and keyboard **Keys**: import custom `PNG`/`WebP` device photos (`Stage`, `Hero`, `Side`), drag button/keycap dots with `4 px` magnetic Smart Guides and a `0.5%` snap grid, draw non-crossing leader lines straight from callout cards onto hardware controls across compact and fullscreen window sizes, rearrange cards across sides or four keyboard perimeter bands with equal-spacing snap and one-click **Auto-align spacing**, adjust leader elbows, undo/redo, export/import `.zip` hardware packs, and reset cleanly to factory layouts. Stored in `data/custom_hardware/` with strict Portable vs Installed separation so cache clears never touch user assets. |
| Profiles, Actions Ring 2.0, and Flow 2.0 | Full per-app `Binding` profiles (single actions, 5-way gestures, tap/long-press, and virtual thumb wheel), per-app `Point & Scroll` overrides (`DPI`, `SmartShift`, vertical scroll inversion, and thumbwheel speed/direction), 1-click **Apply to all applications**, offline **Scan installed apps...** starter onboarding across 18 curated Windows apps, TOML/JSON profile import/export, top-level Fluent 2 **Actions Ring Studio 2.0**, and mTLS QUIC **Flow 2.0** cross-machine orchestration. |
| Windows tray quick controls | Native Windows 11 Fluent 2 system tray flyout with in-card device submenus (battery, DPI presets, SmartShift mode), customizable live multi-line mouseover tooltip (connected devices, battery status, transport, DPI, wheel mode, active profile, scroll and Flow status, and custom text), global smooth-scrolling and microphone-mute toggles, configurable left-click action, and a full **Settings -> Tray menu** customizer. |
| CLI automation | Scriptable `fluentlogi` CLI with JSON envelopes for device diagnostics, DPI, SmartShift, backlight, `macro` Smart Actions 2.0 execution and import/export, `backup` offline `.fluentlogi-backup.zip` archives and rollback snapshots, `import-options-plus` and `import-legacy-options` read-only migration, `ring` radial menu control, `flow` cross-machine control and Wake-on-LAN, `profile export` / `import`, and `api scroll-policy`. |
| Local-first privacy, backup, and migration | Zero cloud accounts, zero telemetry, complete offline `.fluentlogi-backup.zip` backups with `SHA-256` verification, selective restore (including Flow identity opt-out for second-PC migration), automatic rollback snapshots before restores/imports/updates, strictly read-only local `Logi Options+` (SQLite + WAL) and classic `Logitech Options` (XML + DuoLink) profile importers, native `%APPDATA%\FluentLogi` or self-contained portable storage, and open editable `locales\*.toml` catalogs. |
| Full Logitech peripheral coverage (Options+ and classic Options) | Covers both modern `Logi Options+` (`HID++ 2.0`, Bolt, Lightspeed, Bluetooth LE) and discontinued classic `Logitech Options` peripherals (`HID++ 1.0` registers for `Performance MX`, `Anywhere MX`, `M705`, `M570`, `K800`, `K350`, `K520`; legacy `HID++ 2.0` `0x2120` hi-res wheels, `0x1981`/`0x1983` backlights, `0x4301` `K750` solar lux meter, `0x2001`/`0x2005` button swap, `0x6010`/`0x6110`/`0x6120` touchpads and `T620`/`T630`/`T400` touch mice; `DuoLink` `Fn` + mouse gestures, buttonless free-hand `Fn` motion, and `Fn` + main vertical wheel bindings; true 2D free-angle `Pan`, `InjectTouchInput` touch pan, `Space + Drag` creative pan, and dual-axis `Zoom & rotate`; interactive hold-and-move live `DPI` and `0x2205` trackball speed OSD slider; 4-way `Wheel Tilt` gestures; `Single`/`Double`/`Triple` modified clicks; hold-to-seek media keys; `ALS` and low-battery backlight OSD diagnostics; `0x4531` keyboard OS-layout mismatch repair; `Crown` capacitive touch HUD, `Shift + Tap` reverse cycling, per-tool electromagnet modes, and opt-in `127.0.0.1:10134` local plugin server; `0x1a01` 3D gyro air-mouse pointer for `Spotlight`; `Flow` screen-edge accent highlight; double-press guarded power actions; and corded USB `M500` / `TrackMan Marble` / `K740` host-hook support), plus Litra lights and UVC webcams. |

### Beta branch preview (v0.16.0-beta.2)

Major post-`0.11.0` capabilities on the road to `v1.0.0` are already implemented, verified across `5,257` automated tests, and published as signed Windows pre-releases on the `beta` branch:

| Beta milestone | What is ready to test on `beta` |
| --- | --- |
| Restored classic `Logitech Options` workflows & full per-app gestures (`v0.16.0-beta.2`) | Adds buttonless **`DuoLink` free-hand `Fn` mouse motion** (yielding immediately on any button press), interactive hold-and-move **live `DPI` OSD scrubbing** (`Click = Speed 1/2`, `Hold + Move = Analog DPI`), capacitive **`Thumb Wheel Double Tap`** (`MX Master 3` / `3S` with `0 ms` single-tap fast path), full per-app 5-way gestures / long-press / wheel-hold and **`Point & Scroll`** overrides with 1-click **Apply to all applications**, `Single`/`Double`/`Triple` **Modified Click**, smart **`ALS`** & low-battery backlight OSD reasons, **`0x4531` wrong-OS-layout** banner & 1-click Windows repair, **`Crown` capacitive touch HUD** & multi-tool tap cycling, offline **Scan installed apps...** onboarding across 18 starter templates, and double-press guarded power commands (`schema v18`, `IPC v63`). |
| Classic `Logitech Options` (`10.26.14`) full takeover (`v0.14.0-beta.1`) | Recognizes all 62 device modules from discontinued `Logitech Options 10.26.14` alongside `Logi Options+`: non-volatile-safe `HID++ 1.0` register control (`0x63` DPI presets on `Performance MX`, `Anywhere MX`, `M705`, `M570`; `0x17` backlight on `K800`; `0x09` `Fn Lock` on `K800`, `K350`, `K520`; `0x00`/`0x01` extra-button and wheel diversion), legacy `HID++ 2.0` features (`0x2120` wheels, `0x1981`/`0x1983` backlights, `0x4301` `K750` **Solar light meter** with live lux readout, `0x2005`/`0x2001` **Primary mouse button** swap, `0x6010` touchpads), **`DuoLink`** (`Fn` + mouse 4-way movement and click gestures on `MX-Shift`), corded USB classics (`M500`, `TrackMan Marble`, `LS1`, `K740`), and a strictly read-only `%APPDATA%\Logishrd\LogiOptions\` XML profile importer (`Settings -> General` and `fluentlogi import-legacy-options`). |
| Smart Actions 2.0, offline backups, `Logi Options+` importer, battery alerts, and `Crown` / `Touchpad` (`v0.13.0-beta.1`) | Top-level Fluent 2 **Smart Actions 2.0 Studio** with reusable workflows, live keystroke down/up sequence recording, global hotkey and app-lifecycle (`Launched`, `Focused`, `Closed`) triggers, `Once` / `WhileHeld` / `ToggleLoop` repeat modes, window-management and live Logitech hardware steps (`fluentlogi macro`); complete offline `.fluentlogi-backup.zip` system backups (`SHA-256`, second-PC Flow identity opt-out, automatic rollback snapshots via `fluentlogi backup`); strictly read-only `Logi Options+` (`settings.db` + WAL) profile and macro importer (`fluentlogi import-options-plus`); configurable two-stage low/critical battery alerts; and native **`Crown`** (`0x4600`) and **`Touchpad`** (`0x6501` / `0x6100`) device tabs. |
| Live Stable / Beta channel switching, Free-spin persistence, and diagnostic log levels (`v0.12.2-beta.1` - `v0.12.2-beta.2`) | Instant runtime switching between the **Stable** and **Beta** update feeds with automatic CDN cache-busting inside a unified **Settings -> About** page, persistent `SmartShift` Free-spin / Ratchet wheel mode across restarts and updates, and a live six-level **Log level** selector (`None` to `Trace`) in **Settings -> Developer** with strictly separated Portable vs Installed `logs\` directories. |
| Actions Ring Studio 2.0 (`v0.12.0` - `v0.12.1`) | Top-level **Actions Ring** workspace in the main navigation rail, cross-device shared ring with optional per-device overrides, global shortcut and tray launcher, two-way wheel/drag/`-+` scrubbing across 12 system/hardware controls and custom pairs, three-level nested sub-ring folders with hover dwell, live status badges, portable custom SVG/PNG/WebP icons, and `fluentlogi ring` CLI control. |

**How to test the Beta channel safely:** Download `FluentLogi-0.16.0-beta.2-windows-x64.msi` or `FluentLogi-0.16.0-beta.2-windows-x64-portable.zip` from the [v0.16.0-beta.2 pre-release](https://github.com/scorpion421/FluentLogi/releases/tag/v0.16.0-beta.2) (or switch **Settings -> About -> Update channel** to **Beta** inside any `v0.12.2-beta.1` or newer build; inspect full source and `CHANGELOG.md` by selecting the `beta` branch). Beta builds are pre-release previews: FluentLogi saves an automatic rollback snapshot before upgrading `config.toml` (`schema v12 -> v16`) and keeps Portable and Installed storage strictly isolated, though keeping a manual copy of `config.toml` is recommended if you plan to switch back to Stable `v0.11.0`.

### Key differences from OpenLogi

FluentLogi builds on the Rust HID++ and GPUI foundation of [AprilNEA/OpenLogi](https://github.com/AprilNEA/OpenLogi), so core device protocol support, button remapping, Easy-Switch, Actions Ring, Flow, and UVC webcams remain shared. Where OpenLogi focuses on a cross-platform experience centered around macOS conventions, FluentLogi adapts the entire application specifically for everyday Windows 11 use:

| Area | OpenLogi (upstream) | FluentLogi |
| --- | --- | --- |
| Platform focus and UI | Cross-platform desktop interface following macOS conventions (`~/.config/openlogi` paths and multi-step typography). | Native Windows 11 Fluent 2 shell with `DWM` Mica backdrop, automatic Windows accent and Light/Dark/High-Contrast sync, a unified `20 px` alignment grid, two-size (`14 px` / `12 px`) typography, consistent `32 px` / `24 px` control heights, unified full-height docked master-detail binding inspectors across mouse **Buttons** and keyboard **Keys** (with responsive fullscreen hero scaling and semantic key icons), and a live Logi Options+ conflict banner. |
| Smooth scrolling | Global smooth-wheel switch using generic macOS-oriented easing without display VSync pacing or per-app exclusions. | 100% working Windows smooth scrolling modeled directly on Logitech Options+'s scroll behavior and rewritten from scratch in pure Rust (two-stage velocity-adaptive smoothing, fine 1-line slow-turn precision, dominant-axis lock, and `DwmFlush` VSync across 60-240 Hz monitors), paired with selective per-app control (`Off` / `Selective`), a drag-and-drop crosshair window picker, a restored global **Toggle Smooth Scrolling** keybind (plus bindable button/key/Actions Ring action and floating OSD status popup) for web apps and browser games, and crisp discrete `120`-delta notches in games. |
| Administrator apps (Windows UIPI) | Standard-user execution only; synthetic wheel events stop working over elevated Administrator windows due to Windows UIPI. | Automatic UIPI detection falls back seamlessly to native hardware scrolling over elevated windows, plus built-in Settings options to restart as Administrator, always launch FluentLogi elevated, or start the agent elevated at login. |
| Bluetooth pairing and device removal | Pairs devices to Logi Bolt and Unifying USB receivers in-app; Bluetooth pairing relies on OS settings and unpairing is limited to receiver slots. | Native in-app Windows Bluetooth LE and Classic Bluetooth discovery and pairing (including passkey display) directly in **Add Device**, plus one-click **Remove device...** across cards, context menus, and settings to unpair USB receiver slots or Windows Bluetooth and clean up saved settings. |
| Floating status popups (OSD) | Fixed bottom-center indicators with static position, timing, and opacity. | Dedicated **Settings -> Status popups** page with 9 event toggles (Smooth scrolling, Lock keys, Backlight, DPI/Precision, SmartShift wheel mode, Low battery, Device connection, App profile switch, Easy-Switch/Flow), an **Advanced mode** custom trigger rule builder with optional per-rule duration and live **Test** button, 7 taskbar-aware screen positions, cursor or primary monitor targeting, adjustable opacity (`30%-100%`), edge distance, and display duration (`0.5-10.0 s` with `1 ms` precision). |
| System tray and CLI automation | Basic background agent tray presence without quick hardware toggles or scroll-policy CLI commands. | Native Windows 11 Fluent 2 tray flyout (in-card drill-down device submenus, battery readouts, DPI presets, SmartShift mode, and global smooth-scrolling toggle), customizable live tray mouseover tooltip (connected devices, battery, link type, DPI, wheel mode, active app profile, and custom lines), full **Settings -> Tray menu** personalization (custom ordering, separators, labels, custom commands, and left-click action), and scriptable `fluentlogi api scroll-policy` JSON CLI commands. |
| Storage, portable mode, and translations | Stores configuration under `~/.config/openlogi` and compiles translation strings into the binary. | Uses native `%APPDATA%\FluentLogi` for `.msi` installs, provides a 100% self-contained portable `.zip` mode (zero writes outside its folder), isolates user-supplied hardware renders and layout overrides in `data/custom_hardware/` outside the image cache, and ships all 24 `locales\*.toml` files openly on disk with live in-app **Reload**. |
| Hardware unlock and safety guards | Restricts programmable keys to curated metadata slots, excludes primary mouse clicks, limits `G-Shift` to gaming mice, and provides no emergency panic chord. | Unlocks all live `0x1b04` extended keyboard keys, per-device primary mouse clicks with atomic Left/Right swap, cross-device `MX-Shift`, `Tap & long press` dual bindings, and `0x1c00`/`0x8060` onboard register controls - protected by a protocol write firewall, `Last-Left-Click-Standing` guard, 15-second auto-revert countdown, `Left Shift + Right Shift + Esc` panic reset, and CLI hardware factory recovery. |
| Cross-machine Flow 2.0 | 1D left/right peer strip with basic plain-text/image clipboard sync and manual Easy-Switch slot setup. | Fluent 2 Flow Studio 2.0 with 2D multi-monitor topology sync (`LayoutSync`), corner/drag/fullscreen edge guards and elevated UIPI cursor fallback, one-click `0x1815` Easy-Switch channel auto-detection, unified Switch Together on mice and keyboards, Bluetooth transition keystroke buffer and encrypted QUIC software KVM, `CF_HTML` and deferred disk-streamed multi-gigabyte file clipboard with cross-border drag and drop, Wake-on-LAN, bindable Flow actions, interactive tray submenu, and `fluentlogi flow` CLI automation. |
| Actions Ring 2.0 | Per-device eight-slot ring triggered only from a diverted Logitech mouse button, single-click actions only, and single-level sub-rings. | Top-level Fluent 2 **Actions Ring** workspace in the main navigation rail backed by a cross-device shared ring (plus optional per-device overrides), global Windows keyboard shortcut and system tray launcher, two-way wheel/drag/`-+` analog scrubbing across 12 system/hardware controls and custom action pairs, `keep_open` multi-step toggles, live audio/DPI/SmartShift/scroll/Flow status badges, three-level acyclic sub-ring folders with hover dwell and in-place center transitions, `1-8` keyboard quick-pick badges, portable custom icon imports (`data/custom_icons/`), and `fluentlogi ring` CLI automation. |
| Windows packaging and updates | Source-oriented and macOS Sparkle update pipeline. | Per-user Windows `.msi` installer and portable `.zip` packages with Ed25519 minisign-verified in-app updates on **Settings -> About** (instant live **Stable** / **Beta** channel switching with CDN cache-busting, staged `msiexec` upgrades for `.msi` installs, and self-contained in-place `.zip` updates preserving `config.toml`, `data\`, `state\`, and `logs\` for portable copies). |

### Why FluentLogi does not flash firmware

FluentLogi includes a strictly **read-only Firmware Inspector** that displays installed firmware versions on your devices and receivers, alerts you to known security flaws (such as `MouseJack` / `Bastille` on outdated Unifying receivers), and lets you check the public `LVFS` catalog on demand. However, we intentionally decided **not** to include firmware flashing and will not add it in the future, for two straightforward reasons:

1. **No clean public source for current firmware files**: The public Linux Vendor Firmware Service (`LVFS`) only carries a small handful of older Unifying receiver updates; virtually no current Logitech devices (MX Master 3S, MX Mechanical, Logi Bolt receivers, etc.) publish firmware there. Current firmware images live exclusively on Logitech's proprietary update servers under proprietary licenses. Fetching, mirroring, or bundling those files inside an open-source project would be legally unsafe (copyright, terms of service, and DMCA risk) and fragile for users.
2. **Zero risk of bricking your hardware**: Writing to flash memory is the one action that can permanently brick a mouse, keyboard, or USB receiver if an unofficial file or interrupted write goes wrong. By keeping all DFU flash registers (`0x00c0..=0x00d3`) unconditionally blocked in the protocol write firewall, FluentLogi guarantees it can never permanently damage your hardware.

**How to update firmware when needed:** Quit FluentLogi briefly and use Logitech's official tools (also linked directly inside FluentLogi's Firmware card):

- **[Logi Web Connect](https://logiwebconnect.com/)** (runs right in your browser, no software installation required for supported Bolt and MX devices)
- **[Logi Options+](https://www.logitech.com/software/logi-options-plus.html)** (for modern MX and Bolt hardware)
- **[Logitech Firmware Update Tool](https://support.logi.com/hc/articles/360035037273)** (for legacy Unifying receivers and older wireless devices)

## Installation and quickstart

> [!IMPORTANT]
> Quit Logitech Options+ before starting FluentLogi. Only one application can claim a Logitech HID++ receiver at a time.

### Prebuilt Windows packages

Release packages are staged under `dist/` with matching checksums in `dist/SHA256SUMS.txt`:

- **Windows installer (`.msi`)**: Run `dist/FluentLogi-0.17.0-beta.5-windows-x64.msi` for a per-user installation under `%LocalAppData%\Programs\FluentLogi` (no administrator elevation required). Settings, data, backups, and diagnostic logs live in `%APPDATA%\FluentLogi`, editable translation catalogs live in `locales\`, license and attribution notices (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`) are installed beside the binaries, and `bin\fluentlogi.exe` is added to your user `PATH`.
- **Portable archive (`.zip`)**: Extract `dist/FluentLogi-0.17.0-beta.5-windows-x64-portable.zip` to any writable folder and run `FluentLogi.exe`. The included `fluentlogi-installation.json` marker keeps `config.toml`, `locales\`, `data\`, `backups\`, `state\`, and `logs\` completely self-contained inside the executable directory, updates in place from the signed `-portable.zip` feed without invoking `msiexec`, and provides the CLI at `bin/fluentlogi.exe`.

### Building from source

Prerequisites on Windows 11 (x64):

- Rust toolchain `1.99` or newer (matching `rust-toolchain.toml`)
- Visual Studio 2022 Build Tools with the Desktop development with C++ workload (MSVC linker and Windows SDK `rc.exe`)
- Optional for `.msi` packaging: .NET SDK with WiX toolset v6 (`WixToolset.UI.wixext` and `WixToolset.Util.wixext`)

Build and verify the workspace:

```powershell
# Run the full workspace test suite
cargo test --workspace

# Build optimized Windows x64 release binaries
cargo build --release -p openlogi -p openlogi-desktop -p openlogi-agent -p openlogi-overlay

# Package signed portable ZIP, MSI installer, .minisig signatures, and SHA256SUMS.txt into dist/
pwsh -File scripts/package-windows.ps1 -Version 0.17.0-beta.5 -Channel beta
```

## Usage and commands

### Desktop shell and selective smooth scrolling

Launch `FluentLogi.exe` to open the Fluent 2 `NavigationView` window. On first start, the desktop app automatically starts the sibling `fluentlogi-agent.exe` background process over a local named pipe.

1. Enable **Smooth wheel** on your mouse under **Pointer -> Scrolling**, then open **Settings -> General -> Smooth scrolling** (via the inline **Open settings** button).
2. Choose a smooth-scrolling mode (`Off` or `Selective`):
   - **Off**: Standard discrete wheel steps everywhere.
   - **Selective**: High-resolution smooth scrolling for built-in browsers and matched whitelist applications across every connected mouse; all other apps receive crisp `+/-120` `WHEEL_DELTA` detents, and elevated Administrator windows automatically fall back to native hardware scrolling when FluentLogi runs as a standard user.
3. Toggle **Keep default web browsers enabled** (`firefox.exe`, `chrome.exe`, `msedge.exe`, `iexplore.exe`), record a global **Toggle shortcut** (such as `Ctrl+Alt+S`) to switch smooth scrolling on or off anywhere for web apps or browser games with live floating OSD confirmation (or bind **Toggle Smooth Scrolling** to any mouse button, keyboard function key, or Actions Ring slot), drag the **Target window picker** crosshair onto any window to pin its process, and manage custom executable patterns or wildcards (such as `custom*.exe`) in **Enabled applications** and **Excluded applications**. To smooth-scroll inside elevated Administrator apps, use **Settings -> General -> Administrator privileges** to restart elevated or enable **Always start FluentLogi as Administrator**.
4. Open **Settings -> Status popups** to choose which events show a floating popup (Smooth scrolling, Lock keys, Keyboard backlight, DPI/Precision, Wheel mode, Low battery, Device connections, App profile switches, and Easy-Switch/Flow), enable **Advanced mode** to define custom trigger rules with `{state}`, `{device}`, `{value}`, and `{app}` placeholders, and tune the 7-position screen grid, active or primary display targeting, opacity (`30%-100%`), edge distance (`16-120 px`), and display duration (`0.5-10.0 s`).

### Windows tray quick controls

`fluentlogi-agent.exe` places a FluentLogi icon in the Windows notification area backed by a native Windows 11 Fluent 2 flyout popup and a live-updating multi-line mouseover tooltip. Hover over the tray icon to see connected devices, battery percentages, transport types, active DPI, and status lines at a glance, or right-click to drill into device DPI presets and SmartShift wheel modes, toggle smooth scrolling globally, jump directly to settings, or quit cleanly. Open **Settings -> Tray menu** to customize the mouseover tooltip lines and per-device details, pick the left-click action, add/remove/reorder menu entries, insert separators or section labels, add custom commands or URLs, and preview both the hover tooltip and menu live.

### CLI automation

`fluentlogi` emits structured JSON responses (`schema_version`, `ok`, `data` / `error`) suitable for scripts and diagnostics. Use `--device <id>` to scope scroll policies to a specific mouse, or omit it to manage the global policy.

```powershell
# Inspect the current global scroll policy
fluentlogi api scroll-policy get

# Switch to selective mode (seeds default editors and browsers when empty)
fluentlogi api scroll-policy set-mode selective

# Toggle global smooth scrolling on/off or manage the global toggle shortcut
fluentlogi api scroll-policy toggle
fluentlogi api scroll-policy set-hotkey "Ctrl+Alt+S"
fluentlogi api scroll-policy set-hotkey --clear

# Allow or exclude executables (supports wildcards and normalizes full paths)
fluentlogi api scroll-policy allow vivaldi.exe
fluentlogi api scroll-policy exclude firefox.exe
fluentlogi api scroll-policy remove vivaldi.exe

# Evaluate which tier and verdict applies to a target executable
fluentlogi api scroll-policy eval vivaldi.exe
fluentlogi api scroll-policy eval firefox.exe
fluentlogi api scroll-policy eval game.exe

# Export or import portable per-app profiles (TOML or JSON)
fluentlogi profile export --output profiles.toml
fluentlogi profile export --app code.exe --json --output vscode-profile.json
fluentlogi profile import profiles.toml --overwrite

# Cross-machine Flow 2.0 status, channel auto-detection, instant switch, and Wake-on-LAN
fluentlogi flow status --json
fluentlogi flow auto-channels
fluentlogi flow switch "Work PC"
fluentlogi flow wake "Work PC"

# Actions Ring 2.0 status, live cursor invocation, global shortcut, and factory reset
fluentlogi ring status --json
fluentlogi ring open
fluentlogi ring set-hotkey "Ctrl+Shift+Space"
fluentlogi ring dismiss
fluentlogi ring reset --all

# Smart Actions 2.0 workflows, full offline backups, and read-only Logi Options+ migration
fluentlogi macro list --json
fluentlogi macro run meeting-ready
fluentlogi macro stop
fluentlogi macro export macros.toml
fluentlogi macro import logi-macro.json
fluentlogi backup create my-setup.fluentlogi-backup.zip
fluentlogi backup inspect my-setup.fluentlogi-backup.zip
fluentlogi backup restore my-setup.fluentlogi-backup.zip --no-flow-identity
fluentlogi backup list-auto
fluentlogi import-options-plus --dry-run
fluentlogi import-options-plus
fluentlogi import-legacy-options --dry-run
fluentlogi import-legacy-options

# Emergency safety rescue commands
fluentlogi panic-reset
fluentlogi hardware-reset --all
```

Evaluation order follows four deterministic tiers:

1. `disabled_apps` -> `standard120` (always wins, even in `always` mode or against built-in browsers)
2. `builtin_browsers` -> `smooth_hi_dpi` (when `include_builtin_browsers = true` in `selective` mode)
3. `enabled_apps` -> `smooth_hi_dpi` (user-defined executables and glob patterns in `selective` mode)
4. `unmatched_fallback` -> `standard120` (default discrete detents for games, CAD tools, and unlisted apps)

### Configuration (schema v16)

Settings are stored in plain TOML at `%APPDATA%\FluentLogi\config.toml` for installed Windows copies (or next to `FluentLogi.exe` for portable copies). Existing schema v15 and older files migrate automatically on load.

```toml
schema_version = 16
selected_device = "unit:12345678"

[action_ring]
enabled = true
shortcut = "Ctrl+Shift+Space"
activation_mode = "click_and_hold"
hold_threshold_ms = 250
folder_dwell_ms = 240
opacity_percent = 92
timeout_seconds = 15
show_number_badges = true

[app_settings]
launch_at_login = true
show_in_menu_bar = true
appearance = "system"

[app_settings.smooth_scroll_policy]
mode = "selective"
include_builtin_browsers = true
enabled_apps = ["vivaldi.exe", "brave.exe", "opera.exe", "notepad.exe", "code.exe"]
disabled_apps = ["game.exe"]

[devices."unit:12345678"]
dpi = 1600
scroll_resolution = "high"

[devices."unit:12345678".smooth_wheel_policy]
mode = "selective"
include_builtin_browsers = true
enabled_apps = ["code.exe", "vivaldi.exe"]
disabled_apps = []
```

## Architecture

### Scroll pipeline and Windows integration

```text
Logitech Mouse (HID++ 0x2121 HiResWheel diverted reports)
  |-- openlogi-hid / openlogi-device (async HID++ transport)
  |-- openlogi-agent-core (4-tier SmoothWheelPolicy gate via foreground/pointer HWND)
  |     |-- SmoothVerdict::SmoothHiDpi  --> ScrollEngine (sub-notch smoothing + momentum glide)
  |     `-- SmoothVerdict::Standard120  --> Discrete 120 WHEEL_DELTA notch accumulator
  |-- openlogi-inject (Win32 SendInput WM_MOUSEWHEEL / WM_MOUSEHWHEEL)
  `-- openlogi-ipc (tarpc over Windows named pipes)
        |-- fluentlogi-desktop (GPUI + Fluent 2 tokens + Win32 DWM Mica & accent sync)
        |-- fluentlogi-overlay (non-activating Fluent 2 Actions Ring & OSD indicators)
        `-- fluentlogi (CLI JSON automation & HID++ diagnostics)
```

### Workspace layout

```text
FluentLogi/
|-- Cargo.toml                  Workspace manifest and unified SemVer 0.17.0-beta.5
|-- crates/
|   |-- openlogi/               `fluentlogi.exe` CLI binary entrypoint
|   |-- openlogi-cli/           CLI subcommands (`firmware`, `macro`, `backup`, `import-options-plus`, `import-legacy-options`, `ring`, `flow`, `api`)
|   |-- openlogi-core/          Config schema v18, read-only firmware models, Smart Actions 2.0, offline ZIP backup, Options+ & classic Options importers
|   |-- openlogi-flow/          mTLS QUIC Flow 2.0 transport, UDP beacon, WoL, and streaming clipboard
|   |-- openlogi-hidpp/         Logitech HID++ 1.0 / 2.0 protocol implementation
|   |-- openlogi-hid/           Windows HID transport and receiver routing
|   |-- openlogi-device/        High-level peripheral capabilities and diversion management
|   |-- openlogi-hook/          OS input hook (Win32 `WH_MOUSE_LL`) and foreground app detection
|   |-- openlogi-inject/        OS input synthesis (Win32 `SendInput`)
|   |-- openlogi-ipc/           Local `tarpc` IPC contract shared by agent, GUI, overlay, and CLI
|   |-- openlogi-agent-core/    Device orchestrator, capture planner, and scroll worker
|   |-- openlogi-agent/         `fluentlogi-agent.exe` background daemon and Windows system tray
|   |-- openlogi-desktop/       `FluentLogi.exe` GPUI desktop shell and Win32 DWM Mica integration
|   |-- openlogi-overlay/       `fluentlogi-overlay.exe` Fluent 2 Actions Ring and OSD overlays
|   |-- openlogi-ui/            Shared UI primitives and 24-language localization catalogs
|   `-- openlogi-camera/        Logitech UVC webcam preview and hardware controls
|-- design/                     Original FluentLogi Fluent 2 vector and ICO/PNG icon assets
|-- packaging/windows/          WiX v6 `FluentLogi.wxs` MSI authoring and portable marker JSON
|-- scripts/                    Icon generator and Windows release packaging scripts
`-- dist/                       Generated Windows portable ZIP, MSI installer, and SHA256SUMS.txt
```

## SemVer and license

FluentLogi follows [Semantic Versioning 2.0.0](https://semver.org/) and documents releases in [CHANGELOG.md](CHANGELOG.md) following [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/).

- **Source code**: Dual-licensed under either the MIT License ([LICENSE-MIT](LICENSE-MIT)) or the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at your option. See [NOTICE](NOTICE) for full third-party provenance and Apache-2.0 modification notices.
- **Brand and icon assets**: All FluentLogi icons and visual assets under `design/` are original Fluent 2 artwork created for FluentLogi ([design/LICENSE](design/LICENSE)).
- **Upstream attribution**: Built on the Rust HID++ and GPUI foundation of [AprilNEA/OpenLogi](https://github.com/AprilNEA/OpenLogi) (MIT / Apache-2.0). Selective per-application smooth scrolling research was informed by [igvk/LogiOptionsPlus-InMemoryPatching](https://github.com/igvk/LogiOptionsPlus-InMemoryPatching).
- **Trademarks**: FluentLogi is an independent open-source project and is not affiliated with Logitech International S.A. or Microsoft Corporation.
