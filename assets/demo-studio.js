/* FluentLogi 1.0 Interactive Studio Demo
 * Pure vanilla JS + SVG + requestAnimationFrame physics (zero external libraries).
 * Faithful Windows 11 Fluent 2 simulation of FluentLogi 1.0 Stable.
 */
(function () {
  "use strict";

  const ASSET_PREFIX = window.FLUENTLOGI_ASSET_PREFIX || "assets/";

  function esc(s) {
    return String(s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function fmtTimer(sec) {
    if (sec < 60) return sec + " s";
    const m = Math.floor(sec / 60);
    const r = sec % 60;
    return r === 0 ? m + " min" : m + " min " + r + " s";
  }

  const ACTION_CATALOG = [
    { name: "Toggle Microphone Mute", cat: "System" },
    { name: "Open Actions Ring", cat: "FluentLogi" },
    { name: "Toggle Smooth Scrolling", cat: "Scroll" },
    { name: "Interactive Pointer Speed", cat: "Pointer" },
    { name: "Pan (2D free-angle)", cat: "Creative 2D" },
    { name: "Hand-tool pan (Space + Drag)", cat: "Creative 2D" },
    { name: "Zoom and rotate (2D)", cat: "Creative 2D" },
    { name: "Screenshot (Win + Shift + S)", cat: "Windows" },
    { name: "Toggle SmartShift (Free spin)", cat: "Wheel" },
    { name: "Middle Click", cat: "Mouse" },
    { name: "Back / Forward", cat: "Navigation" },
    { name: "Copy (Ctrl + C)", cat: "Edit" },
    { name: "Paste (Ctrl + V)", cat: "Edit" },
    { name: "Emoji Picker (Win + .)", cat: "Windows" },
    { name: "Next Virtual Desktop", cat: "Windows" },
    { name: "Previous Virtual Desktop", cat: "Windows" },
    { name: "Run Smart Action: Meeting Ready", cat: "Smart Actions" },
    { name: "Switch to Laptop PC (Flow)", cat: "Flow 2.0" }
  ];

  const INSTALLED_APPS = [
    { name: "Visual Studio Code", path: "C:\\Program Files\\Microsoft VS Code\\Code.exe" },
    { name: "Mozilla Firefox", path: "C:\\Program Files\\Mozilla Firefox\\firefox.exe" },
    { name: "Adobe Photoshop 2026", path: "C:\\Program Files\\Adobe\\Photoshop\\Photoshop.exe" },
    { name: "OBS Studio", path: "C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe" },
    { name: "Windows Terminal", path: "C:\\Users\\Demo\\AppData\\Local\\Microsoft\\WindowsApps\\wt.exe" },
    { name: "Spotify", path: "C:\\Users\\Demo\\AppData\\Local\\Microsoft\\WindowsApps\\Spotify.exe" }
  ];

  // Pixel-measured coordinates (% of the MX Master 3S PNG image itself, 691x1024).
  // Grouped strictly by left vs. right/center so SVG leader lines never cross the mouse body.
  const MOUSE_BUTTON_META = [
    { id: "left", side: "left", label: "Left Click (Protected)", hx: 42, hy: 18 },
    { id: "thumb_wheel", side: "left", label: "Thumb Wheel Roll", hx: 27, hy: 43 },
    { id: "thumb_tap", side: "left", label: "Thumb Wheel Tap (Unlocked)", hx: 27, hy: 52, unlocked: true },
    { id: "forward", side: "left", label: "Forward Button", hx: 28, hy: 60 },
    { id: "back", side: "left", label: "Back Button", hx: 29, hy: 68 },
    { id: "gesture", side: "left", label: "Thumb Gesture Pad", hx: 8, hy: 59 },
    { id: "main_wheel_shift", side: "right", label: "Main Wheel (MX-Shift)", hx: 61, hy: 14, unlocked: true },
    { id: "middle", side: "right", label: "Middle Click", hx: 61, hy: 22 },
    { id: "right", side: "right", label: "Right Click", hx: 81, hy: 23 },
    { id: "dpi_btn", side: "right", label: "Mode Shift / DPI", hx: 61, hy: 39 }
  ];

  const KB_HOTSPOTS = {
    "Brightness Down": { x: 16, y: 12 },
    "Brightness Up": { x: 22, y: 12 },
    "Dictation": { x: 31, y: 12 },
    "Emoji": { x: 37, y: 12 },
    "Screen Capture": { x: 43, y: 12 },
    "Mic Mute": { x: 49, y: 12 },
    "Calculator": { x: 84, y: 12 },
    "Lock": { x: 96, y: 12 },
    "Caps Lock": { x: 7, y: 55 },
    "Tab": { x: 7, y: 40 },
    "Delete": { x: 73, y: 40 },
    "Left Shift": { x: 9, y: 72 },
    "Left Ctrl": { x: 6, y: 88 }
  };

  const RING_ACCENTS = [
    { id: "default", label: "Default", hex: "#60cdff" },
    { id: "teal", label: "Teal", hex: "#2dd4bf" },
    { id: "green", label: "Green", hex: "#2ecc71" },
    { id: "amber", label: "Amber", hex: "#f59e0b" },
    { id: "coral", label: "Coral", hex: "#f87171" }
  ];

  window.initFluentLogiDemo = function initFluentLogiDemo() {
    const host = document.getElementById("fl-demo-mount");
    if (!host) return;

    const state = {
      route: "devices", // devices | mouse | keyboard | ring | macros | flow | receivers | about
      flTheme: document.documentElement.getAttribute("data-theme") === "light" ? "light" : "dark",
      viewMode: "grid",
      mouseTab: "buttons", // buttons | pointer | telemetry | firmware
      kbTab: "keys", // keys | backlight | firmware
      appProfile: "Default", // Default | Firefox | VS Code | Photoshop
      layer: "normal", // normal | mxshift
      selectedMouseBtn: "thumb_tap",
      hoveredMouseBtn: null,
      actionSearch: "",
      launchMode: "none", // none | file | folder | url
      launchInput: "",
      installedAppsOpen: false,
      leftClickSwapped: false,
      safetyAlert: null, // { title, body, showSwap }
      mouseBindings: {
        Default: {
          normal: {
            middle: "Middle Click",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Interactive Pointer Speed",
            thumb_wheel: "Back / Forward",
            thumb_tap: "Toggle Microphone Mute",
            main_wheel_shift: "Volume Up / Down (Fn)",
            forward: "Toggle Smooth Scrolling",
            back: "Pan (2D free-angle)",
            gesture: "Screenshot (Win + Shift + S)"
          },
          mxshift: {
            middle: "Emoji Picker (Win + .)",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Toggle SmartShift (Free spin)",
            thumb_wheel: "Horizontal Zoom",
            thumb_tap: "Copy (Ctrl + C)",
            main_wheel_shift: "Browser Tabs (Fn + Roll)",
            forward: "Next Virtual Desktop",
            back: "Previous Virtual Desktop",
            gesture: "Hand-tool pan (Space + Drag)"
          }
        },
        Firefox: {
          normal: {
            middle: "Middle Click",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Interactive Pointer Speed",
            thumb_wheel: "Switch Browser Tabs",
            thumb_tap: "Close Tab (Ctrl + W)",
            main_wheel_shift: "Zoom Page (Fn + Roll)",
            forward: "Forward",
            back: "Back",
            gesture: "Toggle Smooth Scrolling"
          },
          mxshift: {
            middle: "Open Actions Ring",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Toggle SmartShift (Free spin)",
            thumb_wheel: "Zoom Page",
            thumb_tap: "Copy (Ctrl + C)",
            main_wheel_shift: "Switch Browser Tabs",
            forward: "Next Virtual Desktop",
            back: "Previous Virtual Desktop",
            gesture: "Screenshot (Win + Shift + S)"
          }
        },
        "VS Code": {
          normal: {
            middle: "Middle Click",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Command Palette (Ctrl+Shift+P)",
            thumb_wheel: "Horizontal Scroll",
            thumb_tap: "Toggle Terminal (Ctrl + `)",
            main_wheel_shift: "Editor Font Zoom (Fn)",
            forward: "Go Forward (Alt + Right)",
            back: "Go Back (Alt + Left)",
            gesture: "Toggle Smooth Scrolling"
          },
          mxshift: {
            middle: "Format Document",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Toggle SmartShift (Free spin)",
            thumb_wheel: "Editor Zoom",
            thumb_tap: "Copy (Ctrl + C)",
            main_wheel_shift: "Next / Prev Editor Tab",
            forward: "Next Editor Tab",
            back: "Previous Editor Tab",
            gesture: "Screenshot (Win + Shift + S)"
          }
        },
        Photoshop: {
          normal: {
            middle: "Hand-tool pan (Space + Drag)",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Interactive Pointer Speed",
            thumb_wheel: "Brush Size (- / +)",
            thumb_tap: "Undo (Ctrl + Z)",
            main_wheel_shift: "Brush Size (Fn + Roll)",
            forward: "Zoom and rotate (2D)",
            back: "Pan (2D free-angle)",
            gesture: "Hand-tool pan (Space + Drag)"
          },
          mxshift: {
            middle: "Reset Zoom (Ctrl + 0)",
            right: "Right Click",
            left: "Left Click",
            dpi_btn: "Toggle SmartShift (Free spin)",
            thumb_wheel: "Canvas Rotation",
            thumb_tap: "Redo (Ctrl + Shift + Z)",
            main_wheel_shift: "Timeline Scrub (Fn)",
            forward: "Next Layer",
            back: "Previous Layer",
            gesture: "Screenshot (Win + Shift + S)"
          }
        }
      },
      dpi: 1600,
      freeSpin: true,
      smoothScroll: true,
      micMuted: false,
      scrollPolicyApp: "firefox.exe",
      telemetryScope: "lifetime",
      meters: 148.4,
      wheelRevs: 4120,
      leftClicks: 18420,
      thumbTaps: 642,
      // 2D Pan sandbox state
      panX: 0,
      panY: 0,
      // Keyboard
      extendedKeys: true,
      selectedKey: "Caps Lock",
      longPressMs: 320,
      physicalLayout: "German (ISO)",
      keyBindings: {
        "Brightness Down": { tap: "Display Brightness Down", hold: "Min Brightness" },
        "Brightness Up": { tap: "Display Brightness Up", hold: "Max Brightness" },
        "Dictation": { tap: "Windows Voice Typing", hold: "None" },
        "Emoji": { tap: "Emoji Picker (Win + .)", hold: "Clipboard History" },
        "Screen Capture": { tap: "Screenshot (Win + Shift + S)", hold: "Full Screen Capture" },
        "Mic Mute": { tap: "Toggle Microphone Mute", hold: "Push-to-Talk" },
        "Calculator": { tap: "Open Calculator", hold: "Open Windows Terminal" },
        "Lock": { tap: "Lock Screen", hold: "Sign Out (Double-press guarded)" },
        "Caps Lock": { tap: "MX-Shift (Cross-device)", hold: "MX-Shift (Hold)" },
        "Tab": { tap: "Native Tab", hold: "Task View (Win + Tab)" },
        "Delete": { tap: "Delete", hold: "Permanent Delete (Shift+Del)" },
        "Left Shift": { tap: "Left Shift", hold: "Left Shift" },
        "Left Ctrl": { tap: "Left Control", hold: "Left Control" }
      },
      backlightEffect: "Waves",
      wowWave: true,
      ambientLux: 180,
      handsOutSec: 30,
      handsInSec: 90,
      usbSec: 300,
      // Actions Ring
      ringFolder: "main",
      selectedRingSlot: 0,
      ringAccent: "default",
      ringVolume: 64,
      ringBrightness: 75,
      ringBrush: 42,
      ringOverlayOpen: false,
      // Smart Actions 2.0
      selectedMacro: "meeting",
      macroRunningStep: -1,
      recordingMacro: false,
      recordedTiming: "Fixed 20 ms",
      recordedKeys: ["Ctrl + Shift + M", "Wait 150 ms", "Set DPI 1200"],
      // Flow 2.0
      flowEdgeFlash: true,
      flowCornerGuard: true,
      flowKvm: true,
      flowActiveHost: "Workstation PC",
      flowFlashActive: false,
      flowBlockedCorner: false,
      flowClipboardText: "FluentLogi-1.0.0-release-notes.md (synced via mTLS QUIC)",
      // Receivers & Firmware
      lvfsChecked: false,
      lvfsDeviceResult: null,
      boltSlot3Paired: true,
      // About & Tray
      updateChannel: "stable",
      updateInterval: "Every 6 hours",
      hudPosition: "top-right", // top-right | bottom-center | bottom-right
      showHeaderUpdate: true,
      showTrayBadge: false,
      showTrayMenuUpdate: true,
      trayOpen: false,
      traySubmenu: null, // null | mouse
      // Live HUD toast
      hud: null // { title, detail, accent, id }
    };

    // Real requestAnimationFrame smooth scroll physics state (kept outside innerHTML re-render!)
    const scrollPhysics = {
      steppedY: 0,
      smoothY: 0,
      smoothTarget: 0,
      smoothVel: 0,
      rafId: null
    };

    const panPhysics = {
      dragging: false,
      lastX: 0,
      lastY: 0,
      vx: 0,
      vy: 0,
      rafId: null
    };

    let hudTimer = null;
    let flowFlashTimer = null;
    let macroTimers = [];

    function showHud(title, detail, accent) {
      if (hudTimer) clearTimeout(hudTimer);
      state.hud = { title, detail, accent: accent || "accent", id: Date.now() };
      const existing = host.querySelector("#fl-live-hud");
      if (existing) {
        updateHudDom(existing);
      } else {
        render();
      }
      hudTimer = setTimeout(() => {
        state.hud = null;
        const el = host.querySelector("#fl-live-hud");
        if (el) el.classList.remove("visible");
      }, 2400);
    }

    function updateHudDom(el) {
      if (!state.hud) {
        el.classList.remove("visible");
        return;
      }
      el.className = `fl-hud-toast pos-${state.hudPosition} accent-${state.hud.accent} visible`;
      el.innerHTML = `
        <span class="fl-hud-dot"></span>
        <div class="fl-hud-text">
          <strong>${esc(state.hud.title)}</strong>
          ${state.hud.detail ? `<span>${esc(state.hud.detail)}</span>` : ""}
        </div>`;
    }

    function ensureScrollLoop() {
      if (scrollPhysics.rafId) return;
      function step() {
        const diff = scrollPhysics.smoothTarget - scrollPhysics.smoothY;
        scrollPhysics.smoothVel = scrollPhysics.smoothVel * 0.72 + diff * 0.16;
        scrollPhysics.smoothY += scrollPhysics.smoothVel;
        const sm = host.querySelector("#track-smooth");
        const st = host.querySelector("#track-stepped");
        if (sm) sm.style.transform = `translate3d(0, ${scrollPhysics.smoothY.toFixed(2)}px, 0)`;
        if (st) st.style.transform = `translate3d(0, ${scrollPhysics.steppedY.toFixed(0)}px, 0)`;
        if (Math.abs(diff) > 0.25 || Math.abs(scrollPhysics.smoothVel) > 0.2) {
          scrollPhysics.rafId = requestAnimationFrame(step);
        } else {
          scrollPhysics.smoothY = scrollPhysics.smoothTarget;
          scrollPhysics.smoothVel = 0;
          if (sm) sm.style.transform = `translate3d(0, ${scrollPhysics.smoothY.toFixed(2)}px, 0)`;
          scrollPhysics.rafId = null;
        }
      }
      scrollPhysics.rafId = requestAnimationFrame(step);
    }

    function applyScrollImpulse(deltaY) {
      const dir = deltaY > 0 ? -1 : 1;
      state.wheelRevs += 3;
      scrollPhysics.steppedY = Math.max(-340, Math.min(0, scrollPhysics.steppedY + dir * 42));
      if (state.smoothScroll) {
        scrollPhysics.smoothTarget = Math.max(-340, Math.min(0, scrollPhysics.smoothTarget + dir * 42));
        ensureScrollLoop();
      } else {
        scrollPhysics.smoothTarget = scrollPhysics.steppedY;
        scrollPhysics.smoothY = scrollPhysics.steppedY;
        const sm = host.querySelector("#track-smooth");
        const st = host.querySelector("#track-stepped");
        if (sm) sm.style.transform = `translate3d(0, ${scrollPhysics.smoothY}px, 0)`;
        if (st) st.style.transform = `translate3d(0, ${scrollPhysics.steppedY}px, 0)`;
      }
    }

    function ensurePanInertia() {
      if (panPhysics.rafId) return;
      function tick() {
        if (panPhysics.dragging) {
          panPhysics.rafId = null;
          return;
        }
        panPhysics.vx *= 0.91;
        panPhysics.vy *= 0.91;
        state.panX = Math.max(-130, Math.min(130, state.panX + panPhysics.vx));
        state.panY = Math.max(-75, Math.min(75, state.panY + panPhysics.vy));
        const grid = host.querySelector("#pan-canvas-content");
        const coords = host.querySelector("#pan-coords-readout");
        if (grid) grid.style.transform = `translate3d(${state.panX.toFixed(1)}px, ${state.panY.toFixed(1)}px, 0)`;
        if (coords) coords.textContent = `dx: ${Math.round(state.panX)} px, dy: ${Math.round(state.panY)} px`;
        if (Math.abs(panPhysics.vx) > 0.15 || Math.abs(panPhysics.vy) > 0.15) {
          panPhysics.rafId = requestAnimationFrame(tick);
        } else {
          panPhysics.rafId = null;
        }
      }
      panPhysics.rafId = requestAnimationFrame(tick);
    }

    function evalScrollPolicy(appName) {
      const a = appName.toLowerCase();
      if (a.includes("cyberpunk") || a.includes("valorant") || a.includes("game")) {
        return { tier: "Tier 1: Excluded (Game)", verdict: "Standard 120-delta notches", ok: false };
      }
      if (a.includes("firefox") || a.includes("chrome") || a.includes("msedge")) {
        return { tier: "Tier 2: Built-in browser", verdict: "Smooth DwmFlush VSync", ok: true };
      }
      if (a.includes("code") || a.includes("notepad") || a.includes("obsidian")) {
        return { tier: "Tier 3: Enabled app whitelist", verdict: "Smooth DwmFlush VSync", ok: true };
      }
      return { tier: "Tier 4: Unmatched fallback", verdict: "Standard 120-delta notches", ok: false };
    }

    const MACROS = {
      meeting: {
        name: "Meeting Ready",
        trigger: "Mouse: Thumb Wheel Double Tap | Global: Ctrl + Alt + M",
        steps: [
          { icon: "Mic", label: "Mute system microphone (CoreAudio)", hud: ["Microphone muted", "CoreAudio global mic off", "warn"] },
          { icon: "Mouse", label: "Set MX Master 3S DPI -> 1200 DPI", hud: ["DPI preset", "MX Master 3S: 1200 DPI", "accent"] },
          { icon: "Wheel", label: "Switch MagSpeed wheel -> Ratchet", hud: ["SmartShift wheel mode", "Ratchet (precision detents)", "accent"] },
          { icon: "App", label: "Focus Microsoft Teams / Browser", hud: ["Smart Action finished", "Meeting Ready completed (4 steps)", "ok"] }
        ]
      },
      focus: {
        name: "Morning Focus",
        trigger: "App trigger: When Visual Studio Code launches",
        steps: [
          { icon: "Scroll", label: "Enable Selective Smooth Scrolling", hud: ["Smooth scrolling", "Selective VSync On", "ok"] },
          { icon: "Light", label: "MX Mechanical backlight -> Static 40%", hud: ["Keyboard backlight", "Static 40% (ALS active)", "accent"] },
          { icon: "Flow", label: "Lock Flow focus on Workstation PC", hud: ["Smart Action finished", "Morning Focus active (3 steps)", "ok"] }
        ]
      },
      export: {
        name: "Design Export",
        trigger: "Actions Ring: Creative Sub-ring Slot #7",
        steps: [
          { icon: "Key", label: "Send Ctrl + Shift + Alt + W (Export As)", hud: ["Keystroke sequence", "Ctrl + Shift + Alt + W", "accent"] },
          { icon: "Delay", label: "Wait 200 ms (panic-safe LIFO release)", hud: ["Sequence timing", "Delay 200 ms", "accent"] },
          { icon: "Key", label: "Confirm PNG @2x export", hud: ["Smart Action finished", "Design Export completed", "ok"] }
        ]
      }
    };

    function runMacroSequence(macroKey) {
      macroTimers.forEach((t) => clearTimeout(t));
      macroTimers = [];
      const macro = MACROS[macroKey];
      if (!macro) return;
      state.selectedMacro = macroKey;
      state.macroRunningStep = 0;
      render();

      macro.steps.forEach((step, idx) => {
        const timer = setTimeout(() => {
          state.macroRunningStep = idx;
          if (macroKey === "meeting" && idx === 0) state.micMuted = true;
          if (macroKey === "meeting" && idx === 1) state.dpi = 1200;
          if (macroKey === "meeting" && idx === 2) state.freeSpin = false;
          if (macroKey === "focus" && idx === 0) state.smoothScroll = true;
          if (macroKey === "focus" && idx === 1) state.backlightEffect = "Static";
          showHud(step.hud[0], step.hud[1], step.hud[2]);
          render();
          if (idx === macro.steps.length - 1) {
            const doneTimer = setTimeout(() => {
              state.macroRunningStep = -1;
              render();
            }, 900);
            macroTimers.push(doneTimer);
          }
        }, idx * 650);
        macroTimers.push(timer);
      });
    }

    function getRingSlots() {
      const mainSlots = [
        { label: "Volume", val: state.ringVolume + "%", wheel: "vol" },
        { label: "Brightness", val: state.ringBrightness + "%", wheel: "bri" },
        { label: "Mouse DPI", val: String(state.dpi), wheel: "dpi" },
        { label: "Creative Ring", val: "Sub-ring >", folder: "creative" },
        { label: "Screenshot", val: "Win+Shift+S", act: "ring-shot" },
        { label: "Mic Mute", val: state.micMuted ? "Muted" : "Live", act: "toggle-mic" },
        { label: "Smooth Scroll", val: state.smoothScroll ? "On" : "Off", act: "toggle-smooth" },
        { label: "Flow Switch", val: state.flowActiveHost === "Workstation PC" ? "-> Laptop" : "-> Desktop", act: "flow-hop" }
      ];
      const creativeSlots = [
        { label: "Brush Size", val: state.ringBrush + " px", wheel: "brush" },
        { label: "Pan (2D)", val: "Space+Drag", act: "goto-pan" },
        { label: "Undo", val: "Ctrl + Z", act: "ring-undo" },
        { label: "Redo", val: "Ctrl + Y", act: "ring-redo" },
        { label: "Meeting Ready", val: "Smart Action", act: "run-meeting-macro" },
        { label: "Free Spin", val: state.freeSpin ? "On" : "Ratchet", act: "toggle-freespin" },
        { label: "Design Export", val: "Smart Action", act: "run-export-macro" },
        { label: "< Main Ring", val: "Back", folder: "main" }
      ];
      return state.ringFolder === "creative" ? creativeSlots : mainSlots;
    }

    function currentAccentHex() {
      return (RING_ACCENTS.find((a) => a.id === state.ringAccent) || RING_ACCENTS[0]).hex;
    }

    function renderQuickTourBar() {
      return `
        <div class="demo-tour-bar hide-in-shot" role="toolbar" aria-label="Quick interactive scenarios">
          <span class="demo-tour-label">Try it live:</span>
          <button type="button" class="demo-tour-chip" data-tour="thumb-tap">1. Capacitive Thumb Tap</button>
          <button type="button" class="demo-tour-chip" data-tour="smooth-scroll">2. VSync Scroll &amp; 2D Pan</button>
          <button type="button" class="demo-tour-chip" data-tour="safety-guard">3. Anti-Lockout Guard</button>
          <button type="button" class="demo-tour-chip" data-tour="flow-desk">4. Cross Monitors in Flow</button>
          <button type="button" class="demo-tour-chip" data-tour="smart-action">5. Run Smart Action</button>
          <button type="button" class="demo-tour-chip accent" data-tour="launch-ring">6. Open Actions Ring Overlay (R)</button>
        </div>`;
    }

    function renderTopbar() {
      const titles = {
        devices: ["Devices", "2 connected devices - Bolt receiver"],
        mouse: ["< Devices   MX Master 3S", `Bolt Slot 3 - 65% - ${state.dpi} DPI`],
        keyboard: ["< Devices   MX Mechanical", `Bolt Slot 1 - 100% - ${state.physicalLayout}`],
        ring: ["Actions Ring Studio 2.0", "Shared across all devices - Press R for live overlay"],
        macros: ["Smart Actions 2.0 Studio", "3 workflows - panic-safe LIFO key release"],
        flow: ["Flow Studio 2.0", `Active: ${state.flowActiveHost} - mTLS QUIC ready`],
        receivers: ["Receivers", "2 USB receivers (Bolt + Legacy Unifying)"],
        about: ["Settings > About", "FluentLogi 1.0.0 Stable (Up to date)"]
      };
      const [title, sub] = titles[state.route] || titles.devices;

      const viewSwitchHtml =
        state.route === "devices"
          ? `<div class="fl-seg" role="group" aria-label="Device layout">
               <button type="button" class="${state.viewMode === "grid" ? "active" : ""}" data-act="view-grid">Grid</button>
               <button type="button" class="${state.viewMode === "list" ? "active" : ""}" data-act="view-list">List</button>
             </div>`
          : "";

      const backClickable = state.route === "mouse" || state.route === "keyboard";

      return `
        <div class="fl-topbar">
          <div class="fl-topbar-left">
            ${
              backClickable
                ? `<button type="button" class="fl-back-link" data-route="devices">${esc(title)}</button>`
                : `<span class="fl-topbar-title">${esc(title)}</span>`
            }
            <span class="fl-topbar-sub">${esc(sub)}</span>
          </div>
          <div class="fl-topbar-right">
            ${viewSwitchHtml}
            <button type="button" class="fl-ctrl-btn" data-act="toggle-fl-theme" title="Switch FluentLogi window between Windows 11 Dark and Light mode">
              ${state.flTheme === "dark" ? "Light UI" : "Dark UI"}
            </button>
            <button type="button" class="fl-ctrl-btn" data-act="open-ring-overlay" title="Launch floating Actions Ring overlay (hotkey R)">
              Actions Ring (R)
            </button>
            <button type="button" class="fl-ctrl-btn primary" data-act="panic-reset-demo" title="Simulate emergency panic chord (L-Shift + R-Shift + Esc)">
              Panic reset
            </button>
            <span class="fl-win-controls" aria-hidden="true">
              <svg width="10" height="10" viewBox="0 0 10 10" stroke="currentColor" stroke-width="1.2"><line x1="1" y1="5" x2="9" y2="5"/></svg>
              <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.2"><rect x="1.5" y="1.5" width="7" height="7" rx="1"/></svg>
              <svg width="10" height="10" viewBox="0 0 10 10" stroke="currentColor" stroke-width="1.2"><line x1="1.5" y1="1.5" x2="8.5" y2="8.5"/><line x1="8.5" y1="1.5" x2="1.5" y2="8.5"/></svg>
            </span>
          </div>
        </div>`;
    }

    function renderDevicesBody() {
      return `
        <div class="fl-devices-wrap">
          <div class="fl-gallery ${state.viewMode === "list" ? "list-mode" : ""}">
            <div class="fl-dev-card" data-route="keyboard">
              <div class="fl-dev-top">
                <span class="fl-slot-pill"><span class="fl-dot green"></span>Bolt Slot 1</span>
                <span>100% Battery</span>
              </div>
              <div class="fl-dev-photo">
                <img src="${ASSET_PREFIX}devices/mx-mechanical.png" alt="Logitech MX Mechanical">
              </div>
              <div class="fl-dev-foot">
                <span class="fl-dev-name">MX Mechanical</span>
                <span class="fl-kind-tag">Keyboard - ${esc(state.physicalLayout)}</span>
              </div>
            </div>
            <div class="fl-dev-card" data-route="mouse">
              <div class="fl-dev-top">
                <span class="fl-slot-pill"><span class="fl-dot green"></span>Bolt Slot 3</span>
                <span>65% Battery</span>
              </div>
              <div class="fl-dev-photo">
                <img src="${ASSET_PREFIX}devices/mx-master-3s.png" alt="Logitech MX Master 3S">
              </div>
              <div class="fl-dev-foot">
                <span class="fl-dev-name">MX Master 3S</span>
                <span class="fl-kind-tag">Mouse - ${state.dpi} DPI</span>
              </div>
            </div>
          </div>

          <div class="fl-home-status-strip">
            <div class="fl-mini-stat">
              <span class="fl-mini-lbl">Smooth scrolling</span>
              <strong>${state.smoothScroll ? "Selective VSync (On)" : "Off (120-delta)"}</strong>
            </div>
            <div class="fl-mini-stat">
              <span class="fl-mini-lbl">MagSpeed wheel</span>
              <strong>${state.freeSpin ? "Free spin" : "Ratchet"}</strong>
            </div>
            <div class="fl-mini-stat">
              <span class="fl-mini-lbl">Flow 2.0 focus</span>
              <strong>${esc(state.flowActiveHost)}</strong>
            </div>
            <div class="fl-mini-stat">
              <span class="fl-mini-lbl">WriteFirewall</span>
              <strong style="color:var(--fl-ok);">Read-only DFU lock active</strong>
            </div>
          </div>
        </div>`;
    }

    function renderFirmwareCardHtml(deviceName, entities, showMouseJack) {
      const entityRows = entities
        .map(
          (e) => `
          <div class="fw-entity-row">
            <div>
              <strong>${esc(e.kind)}</strong>
              <span class="fl-insp-sub" style="margin-left:8px;font-family:var(--font-mono);">${esc(e.ver)}</span>
            </div>
            ${e.active ? `<span class="fw-chip ok">Active</span>` : `<span class="fw-chip">Inactive</span>`}
          </div>`
        )
        .join("");

      const mouseJackBanner = showMouseJack
        ? `
          <div class="fl-infobar danger">
            <div>
              <strong>Security advisory: MouseJack / Bastille vulnerability</strong>
              <div class="fl-insp-sub">Installed Unifying receiver firmware <code>RQR12.01.0015</code> is vulnerable to RF injection attacks. Safe minimum version is <code>12.08.0000</code>. Update via Logitech's official tool below.</div>
            </div>
          </div>`
        : "";

      const lvfsPanel = state.lvfsChecked
        ? `
          <div class="fw-subpanel">
            <div style="font-weight:600;font-size:0.78rem;margin-bottom:4px;">LVFS catalog results (manual query)</div>
            ${
              showMouseJack
                ? `<div class="fw-entity-row">
                     <div><strong>Logitech Unifying Receiver RQR12</strong> <span class="fl-insp-sub">v12.11.0032 (Patched)</span></div>
                     <a class="fl-ctrl-btn" href="https://fwupd.org/" target="_blank" rel="noopener">View on LVFS</a>
                   </div>`
                : `<div class="fl-insp-sub">No matching firmware releases were found in the public LVFS catalog for ${esc(deviceName)}. Modern MX/Bolt firmware is distributed via Logitech's official tools below.</div>`
            }
          </div>`
        : "";

      return `
        <div class="fw-card">
          <div class="fw-card-head">
            <div style="display:flex;align-items:center;gap:8px;">
              <strong>Firmware</strong>
              <span class="fw-chip">Read-only</span>
            </div>
            <div style="display:flex;gap:6px;">
              <button type="button" class="fl-ctrl-btn" data-act="fw-refresh">Refresh firmware info</button>
              <button type="button" class="fl-ctrl-btn" data-act="fw-check-lvfs">Check LVFS for updates</button>
            </div>
          </div>
          <div class="fl-insp-sub">Read-only inspection of on-device firmware entities, security advisories, and on-demand LVFS release info. FluentLogi never writes to device flash.</div>
          ${mouseJackBanner}
          <div class="fw-entities">${entityRows}</div>
          ${lvfsPanel}
          <div class="fw-subpanel">
            <div style="font-weight:600;font-size:0.78rem;margin-bottom:4px;">Official Logitech firmware updaters</div>
            <div class="fl-insp-sub" style="margin-bottom:8px;">Install official firmware updates safely using Logitech's own tools:</div>
            <div style="display:flex;flex-wrap:wrap;gap:6px;">
              <a class="fl-ctrl-btn" href="https://logiwebconnect.com/" target="_blank" rel="noopener">Logi Web Connect</a>
              <a class="fl-ctrl-btn" href="https://www.logitech.com/software/logi-options-plus.html" target="_blank" rel="noopener">Logi Options+</a>
              <a class="fl-ctrl-btn" href="https://support.logi.com/hc/articles/360035037273" target="_blank" rel="noopener">Logitech Firmware Update Tool</a>
            </div>
          </div>
        </div>`;
    }

    function renderMouseBody() {
      const subrail = `
        <div class="fl-subrail">
          <button type="button" class="fl-nav-btn ${state.mouseTab === "buttons" ? "active" : ""}" data-mtab="buttons">Buttons</button>
          <button type="button" class="fl-nav-btn ${state.mouseTab === "pointer" ? "active" : ""}" data-mtab="pointer">Pointer &amp; Scroll</button>
          <button type="button" class="fl-nav-btn ${state.mouseTab === "telemetry" ? "active" : ""}" data-mtab="telemetry">Device &amp; Stats</button>
          <button type="button" class="fl-nav-btn ${state.mouseTab === "firmware" ? "active" : ""}" data-mtab="firmware">Firmware</button>
        </div>`;

      if (state.mouseTab === "pointer") {
        const lines = Array.from({ length: 18 }, (_, i) =>
          `<div class="scroll-line-item">Row ${String(i + 1).padStart(2, "0")}: FluentLogi VSync frame-paced document line ${i + 1}</div>`
        ).join("");
        const verdict = evalScrollPolicy(state.scrollPolicyApp);
        return `
          <div class="fl-workspace">
            ${subrail}
            <div class="fl-stage fl-stage-scroll">
              <div class="fl-stage-toolbar">
                <div><strong>Sensor DPI: ${state.dpi} DPI</strong> <span class="fl-topbar-sub">(200 - 8,000 DPI)</span></div>
                <div style="display:flex;gap:6px;flex-wrap:wrap;">
                  <button type="button" class="fl-ctrl-btn ${state.freeSpin ? "active" : ""}" data-act="toggle-freespin">
                    MagSpeed: ${state.freeSpin ? "Free spin" : "Ratchet"}
                  </button>
                  <button type="button" class="fl-ctrl-btn ${state.smoothScroll ? "active" : ""}" data-act="toggle-smooth">
                    Smooth wheel: ${state.smoothScroll ? "Selective (On)" : "Off"}
                  </button>
                </div>
              </div>
              <input type="range" min="200" max="8000" step="50" value="${state.dpi}" id="demo-dpi-slider" aria-label="Mouse DPI">

              <div class="scroll-arena" id="demo-scroll-arena" title="Scroll your mouse wheel here to compare stepped vs VSync smooth scrolling">
                <div class="scroll-lane">
                  <div class="scroll-lane-head"><span>Standard Windows 120-delta</span><span class="fl-insp-sub">Hard stepped notches</span></div>
                  <div class="scroll-track" id="track-stepped" style="transform:translate3d(0,${scrollPhysics.steppedY}px,0)">${lines}</div>
                </div>
                <div class="scroll-lane featured-lane">
                  <div class="scroll-lane-head"><span style="color:var(--fl-accent);">FluentLogi DwmFlush VSync</span><span style="color:var(--fl-ok);">rAF spring momentum</span></div>
                  <div class="scroll-track" id="track-smooth" style="transform:translate3d(0,${scrollPhysics.smoothY}px,0)">${lines}</div>
                </div>
              </div>

              <div class="pan-sandbox-card">
                <div class="fl-stage-toolbar" style="padding-bottom:6px;margin-bottom:6px;">
                  <div><strong>2D Free-Angle Pan playground</strong> <span class="fl-insp-sub">(hold &amp; drag diagonally with inertia)</span></div>
                  <div style="display:flex;align-items:center;gap:8px;">
                    <code id="pan-coords-readout" style="font-size:0.72rem;color:var(--fl-accent);">dx: ${Math.round(state.panX)} px, dy: ${Math.round(state.panY)} px</code>
                    <button type="button" class="fl-ctrl-btn" data-act="reset-pan">Center</button>
                  </div>
                </div>
                <div class="pan-viewport" id="demo-pan-viewport">
                  <div class="pan-grid-canvas" id="pan-canvas-content" style="transform:translate3d(${state.panX}px,${state.panY}px,0)">
                    <div class="pan-node" style="left:22%;top:28%;">Figma Frame A</div>
                    <div class="pan-node accent" style="left:50%;top:50%;">2D Free-Angle Blueprint (Drag me!)</div>
                    <div class="pan-node" style="left:76%;top:68%;">CAD Layer B</div>
                  </div>
                </div>
              </div>
            </div>
            <div class="fl-inspector">
              <div class="fl-insp-title">4-tier per-app scroll gate</div>
              <div class="fl-insp-sub">Click an app to test how FluentLogi routes wheel events:</div>
              <div style="display:flex;flex-wrap:wrap;gap:5px;">
                ${["firefox.exe", "code.exe", "cyberpunk2077.exe", "unknown.exe"]
                  .map(
                    (app) =>
                      `<button type="button" class="fl-ctrl-btn ${state.scrollPolicyApp === app ? "active" : ""}" data-scrollapp="${app}">${app}</button>`
                  )
                  .join("")}
              </div>
              <div class="fl-verdict-box ${verdict.ok ? "ok" : "neutral"}">
                <strong>${esc(state.scrollPolicyApp)}</strong>
                <div class="fl-insp-sub">${esc(verdict.tier)}</div>
                <div style="font-weight:600;margin-top:4px;color:${verdict.ok ? "var(--fl-ok)" : "var(--fl-text)"};">${esc(verdict.verdict)}</div>
              </div>
              <button type="button" class="fl-ctrl-btn primary" data-act="nudge-scroll">Simulate wheel spin</button>
              <div class="fl-divider"></div>
              <div class="fl-insp-sub">Global toggle hotkey: <code>Ctrl + Alt + S</code></div>
              <div class="fl-insp-sub">Elevated Admin apps: automatic UIPI hardware fallback</div>
            </div>
          </div>`;
      }

      if (state.mouseTab === "telemetry") {
        const mult = state.telemetryScope === "session" ? 0.14 : 1;
        return `
          <div class="fl-workspace">
            ${subrail}
            <div class="fl-stage">
              <div class="fl-stage-toolbar">
                <strong>On-chip hardware odometer (HID++ 0x2250 / 0x2251 - zero OS hook)</strong>
                <div class="fl-seg">
                  <button type="button" class="${state.telemetryScope === "lifetime" ? "active" : ""}" data-tscope="lifetime">Lifetime</button>
                  <button type="button" class="${state.telemetryScope === "session" ? "active" : ""}" data-tscope="session">This session</button>
                </div>
              </div>
              <div class="hero-metrics">
                <div class="fl-stat-box">
                  <div class="fl-stat-val" style="color:var(--fl-accent);">${(state.meters * mult).toFixed(1)} m</div>
                  <div class="fl-insp-sub">Optical sensor travel</div>
                </div>
                <div class="fl-stat-box">
                  <div class="fl-stat-val" style="color:var(--fl-ok);">${Math.round(state.wheelRevs * mult).toLocaleString()} rev</div>
                  <div class="fl-insp-sub">MagSpeed revolutions (${(state.wheelRevs * mult * 0.0754).toFixed(1)} m)</div>
                </div>
                <div class="fl-stat-box">
                  <div class="fl-stat-val">${Math.round(state.leftClicks * mult).toLocaleString()}</div>
                  <div class="fl-insp-sub">Left microswitch clicks</div>
                </div>
              </div>
              <div class="fw-subpanel">
                <div style="font-weight:600;margin-bottom:4px;">Capacitive Thumb Wheel Tap counter: ${Math.round(state.thumbTaps * mult)} taps</div>
                <div class="fl-insp-sub">Read locally from the mouse microcontroller without running a CPU-heavy Windows mouse-move hook. Scroll or click in this demo to watch live counters climb.</div>
              </div>
            </div>
            <div class="fl-inspector">
              <div class="fl-insp-title">Hardware safety net</div>
              <div class="fl-insp-sub">WriteFirewall unconditionally blocks DFU registers (0x00c0..=0x00d3) and persistent diversion flags.</div>
              <button type="button" class="fl-ctrl-btn primary" data-act="sim-telemetry">Simulate clicks &amp; scroll</button>
              <button type="button" class="fl-ctrl-btn" data-mtab="firmware">Open Firmware Inspector</button>
            </div>
          </div>`;
      }

      if (state.mouseTab === "firmware") {
        return `
          <div class="fl-workspace" style="grid-template-columns:152px 1fr;">
            ${subrail}
            <div class="fl-stage fl-stage-scroll">
              ${renderFirmwareCardHtml(
                "MX Master 3S",
                [
                  { kind: "Main application", ver: "MPM 22.01.0006", active: true },
                  { kind: "Bootloader", ver: "BOT 64.01.0003", active: false },
                  { kind: "Radio stack / SoftDevice", ver: "S140 07.02.0000", active: false }
                ],
                false
              )}
            </div>
          </div>`;
      }

      // Default: Buttons tab with SVG leader lines, hotspots, app profiles, File/Folder/URL picker & Left-Click Safety Guard
      const profileMap = state.mouseBindings[state.appProfile] || state.mouseBindings.Default;
      const map = profileMap[state.layer];
      const activeId = state.hoveredMouseBtn || state.selectedMouseBtn;
      const selectedMeta = MOUSE_BUTTON_META.find((b) => b.id === state.selectedMouseBtn) || MOUSE_BUTTON_META[0];
      const currentAct = map[selectedMeta.id];

      const leftCards = MOUSE_BUTTON_META.filter((b) => b.side === "left")
        .map(
          (b) => `
          <button type="button" class="callout-card ${state.selectedMouseBtn === b.id ? "selected" : ""}" data-mbtn="${b.id}">
            <div class="callout-lbl"><span>${esc(b.label)}</span><span>&gt;</span></div>
            <div class="callout-act">${esc(map[b.id])}</div>
          </button>`
        )
        .join("");

      const rightCards = MOUSE_BUTTON_META.filter((b) => b.side === "right")
        .map(
          (b) => `
          <button type="button" class="callout-card ${state.selectedMouseBtn === b.id ? "selected" : ""} ${b.unlocked ? "unlocked-card" : ""}" data-mbtn="${b.id}">
            <div class="callout-lbl"><span>${esc(b.label)}</span><span>&gt;</span></div>
            <div class="callout-act">${esc(map[b.id])}</div>
          </button>`
        )
        .join("");

      // Hotspot pins directly over the MX Master 3S photo
      const hotspotPins = MOUSE_BUTTON_META.map(
        (b) => `
        <button type="button"
          class="hw-hotspot ${activeId === b.id ? "active" : ""} ${b.unlocked ? "unlocked" : ""}"
          style="left:${b.hx}%;top:${b.hy}%;"
          data-mbtn="${b.id}"
          title="${esc(b.label)}: ${esc(map[b.id])}"
          aria-label="${esc(b.label)}">
        </button>`
      ).join("");

      const q = state.actionSearch.trim().toLowerCase();
      const filteredActions = ACTION_CATALOG.filter(
        (a) => !q || a.name.toLowerCase().includes(q) || a.cat.toLowerCase().includes(q)
      );

      const optionsHtml = filteredActions
        .map(
          (act) => `
          <button type="button" class="action-option ${currentAct === act.name ? "active" : ""}" data-assign="${esc(act.name)}">
            <span>${esc(act.name)}</span>
            <span class="action-cat-tag">${currentAct === act.name ? "Active" : esc(act.cat)}</span>
          </button>`
        )
        .join("");

      const safetyHtml = state.safetyAlert
        ? `
          <div class="fl-infobar warn" style="margin-bottom:4px;">
            <div style="flex:1;">
              <strong>${esc(state.safetyAlert.title)}</strong>
              <div class="fl-insp-sub">${esc(state.safetyAlert.body)}</div>
              <div style="display:flex;gap:6px;margin-top:6px;">
                ${
                  state.safetyAlert.showSwap
                    ? `<button type="button" class="fl-ctrl-btn primary" data-act="swap-primary-clicks">Swap Left / Right Click safely</button>`
                    : ""
                }
                <button type="button" class="fl-ctrl-btn" data-act="dismiss-safety">Dismiss</button>
              </div>
            </div>
          </div>`
        : "";

      const launchEditorHtml =
        state.launchMode !== "none"
          ? `
          <div class="launch-picker-box">
            <div style="display:flex;gap:6px;align-items:center;">
              <select id="demo-launch-mode" class="fl-select" aria-label="Target type">
                <option value="file" ${state.launchMode === "file" ? "selected" : ""}>File</option>
                <option value="folder" ${state.launchMode === "folder" ? "selected" : ""}>Folder</option>
                <option value="url" ${state.launchMode === "url" ? "selected" : ""}>URL</option>
              </select>
              ${
                state.launchMode === "file"
                  ? `<button type="button" class="fl-ctrl-btn" data-act="toggle-installed-apps">+ Installed apps</button>`
                  : ""
              }
            </div>
            <div style="display:flex;gap:6px;margin-top:6px;">
              <input type="text" id="demo-launch-input" class="fl-input" value="${esc(state.launchInput)}" placeholder="${
                state.launchMode === "url"
                  ? "https://example.com"
                  : state.launchMode === "folder"
                    ? "C:\\Users\\Demo\\Projects"
                    : "C:\\Program Files\\...\\app.exe"
              }">
              ${
                state.launchMode !== "url"
                  ? `<button type="button" class="fl-ctrl-btn" data-act="browse-mock" title="Native Windows file/folder browse dialog">...</button>`
                  : ""
              }
            </div>
            ${
              state.installedAppsOpen && state.launchMode === "file"
                ? `<div class="installed-apps-pop">
                     ${INSTALLED_APPS.map(
                       (app) =>
                         `<button type="button" class="action-option" data-pickapp="${esc(app.name)}|${esc(app.path)}">
                            <span><strong>${esc(app.name)}</strong><br><span class="fl-insp-sub" style="font-size:0.68rem;">${esc(app.path)}</span></span>
                          </button>`
                     ).join("")}
                   </div>`
                : ""
            }
            <div style="display:flex;justify-content:flex-end;gap:6px;margin-top:6px;">
              <button type="button" class="fl-ctrl-btn" data-act="close-launch-picker">Cancel</button>
              <button type="button" class="fl-ctrl-btn primary" data-act="save-launch-target">Assign</button>
            </div>
          </div>`
          : `<button type="button" class="fl-ctrl-btn" style="width:100%;justify-content:center;" data-act="open-launch-picker">Open File, Folder, or URL...</button>`;

      return `
        <div class="fl-workspace">
          ${subrail}
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                <div class="fl-seg" role="group" aria-label="Application profile">
                  ${["Default", "Firefox", "VS Code", "Photoshop"]
                    .map(
                      (p) =>
                        `<button type="button" class="${state.appProfile === p ? "active" : ""}" data-profile="${p}">${p}</button>`
                    )
                    .join("")}
                </div>
                <div class="fl-seg" role="group" aria-label="Secondary layer">
                  <button type="button" class="${state.layer === "normal" ? "active" : ""}" data-layer="normal">Normal</button>
                  <button type="button" class="${state.layer === "mxshift" ? "active" : ""}" data-layer="mxshift">MX-Shift (Fn)</button>
                </div>
              </div>
              <button type="button" class="fl-ctrl-btn" data-act="reset-mouse">Reset profile</button>
            </div>
            ${safetyHtml}
            <div class="mouse-canvas" id="demo-mouse-canvas">
              <svg class="leader-svg" id="demo-mouse-leaders" aria-hidden="true"></svg>
              <div class="callout-stack">${leftCards}</div>
              <div class="mouse-photo-wrap" id="demo-mouse-photo-wrap">
                <div class="mouse-img-anchor">
                  <img src="${ASSET_PREFIX}devices/mx-master-3s.png" alt="MX Master 3S hardware stage" id="demo-mouse-img">
                  ${hotspotPins}
                </div>
              </div>
              <div class="callout-stack">${rightCards}</div>
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">${esc(selectedMeta.label)}</div>
            <div class="fl-insp-sub">Profile: <strong>${esc(state.appProfile)}</strong> (${state.layer === "mxshift" ? "MX-Shift" : "Normal"})</div>
            <input type="search" id="demo-action-search" class="fl-input" placeholder="Search actions..." value="${esc(state.actionSearch)}" aria-label="Search actions">
            ${launchEditorHtml}
            <div class="fl-action-list">${optionsHtml}</div>
          </div>
        </div>`;
    }

    function renderKeyboardBody() {
      const subrail = `
        <div class="fl-subrail">
          <button type="button" class="fl-nav-btn ${state.kbTab === "keys" ? "active" : ""}" data-ktab="keys">Keys</button>
          <button type="button" class="fl-nav-btn ${state.kbTab === "backlight" ? "active" : ""}" data-ktab="backlight">Backlight &amp; ALS</button>
          <button type="button" class="fl-nav-btn ${state.kbTab === "firmware" ? "active" : ""}" data-ktab="firmware">Firmware</button>
        </div>`;

      if (state.kbTab === "firmware") {
        return `
          <div class="fl-workspace" style="grid-template-columns:152px 1fr;">
            ${subrail}
            <div class="fl-stage fl-stage-scroll">
              ${renderFirmwareCardHtml(
                "MX Mechanical",
                [
                  { kind: "Main application", ver: "MPK 73.01.0014", active: true },
                  { kind: "Bootloader", ver: "BOT 71.00.0002", active: false }
                ],
                false
              )}
            </div>
          </div>`;
      }

      if (state.kbTab === "backlight") {
        const effects = ["Static", "Breathing", "Contrast", "Reaction", "Random", "Waves"];
        const alsOff = state.ambientLux >= 500;
        const effBtns = effects
          .map(
            (e) =>
              `<button type="button" class="fl-ctrl-btn ${state.backlightEffect === e ? "active" : ""}" data-eff="${e}">${e}</button>`
          )
          .join("");
        return `
          <div class="fl-workspace">
            ${subrail}
            <div class="fl-stage fl-stage-scroll">
              <div class="fl-stage-toolbar">
                <strong>Sensor-gated backlighting &amp; proximity timers (HID++ 0x1982 v3)</strong>
                <button type="button" class="fl-ctrl-btn ${state.wowWave ? "active" : ""}" data-act="toggle-wow">
                  Power-on wave (WOW): ${state.wowWave ? "On" : "Off"}
                </button>
              </div>
              <div style="display:flex;flex-wrap:wrap;gap:6px;">${effBtns}</div>
              <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:10px;">
                <div class="callout-card" style="cursor:default;">
                  <div class="callout-lbl">Hands away timer</div>
                  <div class="callout-act">${fmtTimer(state.handsOutSec)}</div>
                  <input type="range" min="5" max="300" step="5" value="${state.handsOutSec}" data-timer="handsOutSec" style="width:100%;margin-top:6px;">
                </div>
                <div class="callout-card" style="cursor:default;">
                  <div class="callout-lbl">Hands near (idle)</div>
                  <div class="callout-act">${fmtTimer(state.handsInSec)}</div>
                  <input type="range" min="5" max="600" step="5" value="${state.handsInSec}" data-timer="handsInSec" style="width:100%;margin-top:6px;">
                </div>
                <div class="callout-card" style="cursor:default;">
                  <div class="callout-lbl">USB plugged-in</div>
                  <div class="callout-act">${fmtTimer(state.usbSec)}</div>
                  <input type="range" min="15" max="1800" step="15" value="${state.usbSec}" data-timer="usbSec" style="width:100%;margin-top:6px;">
                </div>
              </div>
              <div class="kb-photo-box ${alsOff ? "glow-off" : "glow-on effect-" + state.backlightEffect.toLowerCase()}" style="text-align:center;">
                <img src="${ASSET_PREFIX}devices/mx-mechanical.png" alt="MX Mechanical lighting preview" style="margin:0 auto;">
              </div>
            </div>
            <div class="fl-inspector">
              <div class="fl-insp-title">Ambient Light Sensor (ALS)</div>
              <div class="fl-insp-sub">Drag room brightness past 500 lux to test automatic daylight shutoff:</div>
              <div style="display:flex;justify-content:space-between;font-size:0.78rem;">
                <strong>${state.ambientLux} lux</strong>
                <span style="color:${alsOff ? "var(--fl-warn)" : "var(--fl-ok)"};">${alsOff ? "Off in bright daylight" : "Active (Indoor)"}</span>
              </div>
              <input type="range" min="0" max="900" step="20" value="${state.ambientLux}" id="demo-lux-slider" aria-label="Ambient room brightness in lux">
              <div class="fl-divider"></div>
              <div class="fl-insp-title">Physical layout (0x4540 read-only)</div>
              <div class="fl-insp-sub">Preview factory-stored keyboard layout detection:</div>
              <div style="display:flex;flex-wrap:wrap;gap:5px;">
                ${["German (ISO)", "US (ANSI)", "UK (ISO)", "Japanese (JIS)"]
                  .map(
                    (lay) =>
                      `<button type="button" class="fl-ctrl-btn ${state.physicalLayout === lay ? "active" : ""}" data-kblayout="${lay}">${lay}</button>`
                  )
                  .join("")}
              </div>
            </div>
          </div>`;
      }

      const topKeys = ["Brightness Down", "Brightness Up", "Dictation", "Emoji", "Screen Capture", "Mic Mute", "Calculator", "Lock"];
      const extKeys = ["Caps Lock", "Tab", "Delete", "Left Shift", "Left Ctrl"];

      const topHtml = topKeys
        .map(
          (k) =>
            `<button type="button" class="kb-chip ${state.selectedKey === k ? "selected" : ""}" data-kbtn="${esc(k)}">${esc(k)}</button>`
        )
        .join("");
      const extHtml = state.extendedKeys
        ? `<div class="kb-band">${extKeys
            .map(
              (k) =>
                `<button type="button" class="kb-chip unlocked ${state.selectedKey === k ? "selected" : ""}" data-kbtn="${esc(k)}">+ ${esc(k)}</button>`
            )
            .join("")}</div>`
        : "";

      const kbPins = Object.entries(KB_HOTSPOTS)
        .filter(([name]) => state.extendedKeys || !extKeys.includes(name))
        .map(
          ([name, pos]) =>
            `<button type="button" class="hw-hotspot kb-pin ${state.selectedKey === name ? "active" : ""} ${extKeys.includes(name) ? "unlocked" : ""}" style="left:${pos.x}%;top:${pos.y}%;" data-kbtn="${esc(name)}" title="${esc(name)}"></button>`
        )
        .join("");

      const binding = state.keyBindings[state.selectedKey] || { tap: "Native key", hold: "None" };
      const keyOpts = [
        "MX-Shift (Cross-device)",
        "Screenshot (Win + Shift + S)",
        "Toggle Microphone Mute",
        "Emoji Picker (Win + .)",
        "Open Calculator",
        "Open Actions Ring",
        "Task View (Win + Tab)",
        "Lock Screen"
      ]
        .map(
          (act) => `
          <button type="button" class="action-option ${binding.tap === act ? "active" : ""}" data-kassign="${esc(act)}">
            <span>${esc(act)}</span>
            ${binding.tap === act ? `<span class="action-cat-tag">Tap</span>` : ""}
          </button>`
        )
        .join("");

      return `
        <div class="fl-workspace">
          ${subrail}
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <strong>36 programmable HID++ 0x1b04 keys (${esc(state.physicalLayout)})</strong>
              <button type="button" class="fl-ctrl-btn ${state.extendedKeys ? "active" : ""}" data-act="toggle-extkeys">
                Extended keys (+13 unlocked): ${state.extendedKeys ? "On" : "Off"}
              </button>
            </div>
            <div class="kb-stage-wrap">
              <div class="kb-band">${topHtml}</div>
              <div class="kb-photo-box glow-on">
                <div class="kb-img-anchor">
                  <img src="${ASSET_PREFIX}devices/mx-mechanical.png" alt="Logitech MX Mechanical">
                  ${kbPins}
                </div>
              </div>
              ${extHtml}
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">${esc(state.selectedKey)}</div>
            <div class="fl-insp-sub">Short tap: <strong style="color:var(--fl-accent);">${esc(binding.tap)}</strong></div>
            <div class="fl-insp-sub">Long press (${state.longPressMs} ms): <strong>${esc(binding.hold)}</strong></div>
            <input type="range" min="150" max="1500" step="10" value="${state.longPressMs}" id="demo-longpress-slider" aria-label="Long press threshold in ms">
            <div class="fl-divider"></div>
            <div class="fl-action-list">${keyOpts}</div>
          </div>
        </div>`;
    }

    function renderRingRadialHtml(isOverlay) {
      const slots = getRingSlots();
      const radius = isOverlay ? 120 : 114;
      const center = isOverlay ? 168 : 160;
      const accentHex = currentAccentHex();

      const bubbles = slots
        .map((slot, idx) => {
          const angle = (idx / 8) * Math.PI * 2 - Math.PI / 2;
          const x = Math.round(center + Math.cos(angle) * radius);
          const y = Math.round(center + Math.sin(angle) * radius);
          const selected = state.selectedRingSlot === idx;
          return `
            <button type="button"
              class="ring-bubble ${selected ? "selected" : ""}"
              style="left:${x}px;top:${y}px;border-color:${selected ? accentHex : ""};"
              data-rslot="${idx}"
              data-rwheel="${slot.wheel || ""}"
              data-rfolder="${slot.folder || ""}"
              data-ract="${slot.act || ""}">
              <span class="ring-num-badge">${idx + 1}</span>
              <strong>${esc(slot.label)}</strong>
              <span class="ring-val" style="color:${accentHex};">${esc(slot.val)}</span>
            </button>`;
        })
        .join("");

      return `
        <div class="ring-stage ${isOverlay ? "ring-overlay-stage" : ""}" id="${isOverlay ? "demo-ring-overlay-stage" : "demo-ring-stage"}">
          ${bubbles}
          <button type="button" class="ring-center-btn" data-act="${isOverlay ? (state.ringFolder === "creative" ? "ring-back" : "close-ring-overlay") : "ring-back"}">
            ${state.ringFolder === "creative" ? "Back" : isOverlay ? "Esc" : "1 - 8"}
          </button>
        </div>`;
    }

    function renderRingBody() {
      const slots = getRingSlots();
      const activeSlot = slots[state.selectedRingSlot] || slots[0];
      return `
        <div class="fl-workspace" style="grid-template-columns:1fr 296px;">
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <strong>${state.ringFolder === "creative" ? "Sub-ring: Creative Design" : "Default Shared Main Ring"}</strong>
              <div style="display:flex;gap:6px;">
                <button type="button" class="fl-ctrl-btn" data-rfolder="${state.ringFolder === "creative" ? "main" : "creative"}">
                  ${state.ringFolder === "creative" ? "< Main Ring" : "Creative Sub-ring >"}
                </button>
                <button type="button" class="fl-ctrl-btn primary" data-act="open-ring-overlay">Launch live overlay (R)</button>
              </div>
            </div>
            <div class="fl-insp-sub" style="text-align:center;">Hover over <strong>Volume</strong>, <strong>Brightness</strong>, <strong>Mouse DPI</strong>, or <strong>Brush Size</strong> and turn your scroll wheel to scrub live.</div>
            ${renderRingRadialHtml(false)}
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">Slot #${state.selectedRingSlot + 1}: ${esc(activeSlot.label)}</div>
            <div class="fl-insp-sub">Two-way wheel &amp; drag scrubbing keeps the ring open while you adjust hardware or OS controls. Press keys <code>1-8</code> when the overlay is open for instant selection.</div>
            <div class="fl-divider"></div>
            <div class="fl-insp-sub"><strong>Slot border accent</strong></div>
            <div style="display:flex;flex-wrap:wrap;gap:6px;">
              ${RING_ACCENTS.map(
                (a) =>
                  `<button type="button" class="fl-ctrl-btn ${state.ringAccent === a.id ? "active" : ""}" data-raccent="${a.id}">
                     <span class="fl-dot" style="background:${a.hex};"></span>${a.label}
                   </button>`
              ).join("")}
            </div>
            <div class="fl-divider"></div>
            <div class="fl-insp-sub">Global shortcut: <code>Ctrl + Shift + Space</code></div>
          </div>
        </div>`;
    }

    function renderMacrosBody() {
      const m = MACROS[state.selectedMacro] || MACROS.meeting;
      const listHtml = Object.entries(MACROS)
        .map(
          ([key, item]) => `
          <button type="button" class="callout-card ${state.selectedMacro === key ? "selected" : ""}" data-macro="${key}">
            <div class="callout-lbl"><span>${item.steps.length} steps</span><span>&gt;</span></div>
            <div class="callout-act">${esc(item.name)}</div>
          </button>`
        )
        .join("");

      const stepsHtml = m.steps
        .map(
          (st, idx) => `
          <div class="macro-step-row ${state.macroRunningStep === idx ? "running" : state.macroRunningStep > idx ? "done" : ""}">
            <span class="macro-step-idx">${idx + 1}</span>
            <span class="macro-step-kind">${esc(st.icon)}</span>
            <span style="flex:1;">${esc(st.label)}</span>
            <span class="fl-insp-sub">${state.macroRunningStep === idx ? "Running..." : state.macroRunningStep > idx ? "Done" : "Ready"}</span>
          </div>`
        )
        .join("");

      const recStepsHtml = state.recordedKeys
        .map((k, i) => `<span class="rec-key-pill">${i + 1}. ${esc(k)}</span>`)
        .join("");

      return `
        <div class="fl-workspace" style="grid-template-columns:210px 1fr 270px;">
          <div class="fl-subrail" style="padding:12px;gap:8px;">
            <div class="fl-insp-title">Workflows</div>
            ${listHtml}
          </div>
          <div class="fl-stage fl-stage-scroll">
            <div class="fl-stage-toolbar">
              <div>
                <strong>${esc(m.name)}</strong>
                <div class="fl-insp-sub">${esc(m.trigger)}</div>
              </div>
              <button type="button" class="fl-ctrl-btn primary" data-act="run-selected-macro">
                ${state.macroRunningStep >= 0 ? "Running..." : "Run workflow live"}
              </button>
            </div>
            <div class="macro-steps-list">${stepsHtml}</div>
            <div class="fw-subpanel" style="margin-top:4px;">
              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:8px;">
                <strong>Live keystroke sequence recorder</strong>
                <div style="display:flex;gap:6px;">
                  <button type="button" class="fl-ctrl-btn ${state.recordingMacro ? "primary" : ""}" data-act="toggle-record-macro">
                    ${state.recordingMacro ? "Stop recording (press keys!)" : "Record keys"}
                  </button>
                  <button type="button" class="fl-ctrl-btn" data-act="clear-recorded-keys">Clear</button>
                </div>
              </div>
              <div class="rec-keys-strip">${recStepsHtml || `<span class="fl-insp-sub">Click "Record keys" and press any keys on your keyboard.</span>`}</div>
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">Timing &amp; safety</div>
            <div class="fl-insp-sub">Every recorded key-down is tracked in a LIFO stack so panic reset or interruption releases every modifier cleanly.</div>
            <div class="fl-seg" style="margin-top:4px;">
              ${["Recorded", "Fixed 20 ms", "Instant"]
                .map(
                  (t) =>
                    `<button type="button" class="${state.recordedTiming === t ? "active" : ""}" data-mactime="${t}">${t}</button>`
                )
                .join("")}
            </div>
            <div class="fl-divider"></div>
            <div class="fl-insp-sub">Import &amp; export: compatible with <code>Logi Options+</code> macro JSON and offline <code>.fluentlogi-backup.zip</code> archives.</div>
          </div>
        </div>`;
    }

    function renderFlowBody() {
      const isWorkstation = state.flowActiveHost === "Workstation PC";
      return `
        <div class="fl-workspace" style="grid-template-columns:1fr 290px;">
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <strong>Flow 2.0 Virtual Desk - Move your mouse across the center seam!</strong>
              <button type="button" class="fl-ctrl-btn primary" data-act="flow-hop">Switch host</button>
            </div>
            <div class="flow-arena" id="demo-flow-arena">
              <div class="flow-monitor ${isWorkstation ? "active" : ""}" data-flow-side="Workstation PC">
                <div class="flow-corner-zone top ${state.flowCornerGuard ? "on" : ""}" title="32 px top corner dead-zone protects window Close (X)">32 px corner guard</div>
                <div class="flow-mon-body">
                  <strong>Workstation PC (27&quot; 4K)</strong>
                  <div class="fl-insp-sub">Easy-Switch Slot 1 - mTLS QUIC</div>
                  <span class="fw-chip ${isWorkstation ? "ok" : ""}">${isWorkstation ? "Cursor &amp; Keyboard Active" : "Standby"}</span>
                </div>
                <div class="flow-corner-zone bottom ${state.flowCornerGuard ? "on" : ""}" title="32 px bottom corner dead-zone protects taskbar/Start">32 px corner guard</div>
              </div>
              <div class="flow-seam ${state.flowFlashActive ? "flash" : ""} ${state.flowBlockedCorner ? "blocked" : ""}"></div>
              <div class="flow-monitor ${!isWorkstation ? "active" : ""}" data-flow-side="Laptop PC">
                <div class="flow-corner-zone top ${state.flowCornerGuard ? "on" : ""}">32 px corner guard</div>
                <div class="flow-mon-body">
                  <strong>Laptop PC (16&quot; HiDPI)</strong>
                  <div class="fl-insp-sub">Easy-Switch Slot 2 - Software KVM ${state.flowKvm ? "On" : "Off"}</div>
                  <span class="fw-chip ${!isWorkstation ? "ok" : ""}">${!isWorkstation ? "Cursor &amp; Keyboard Active" : "Standby"}</span>
                </div>
                <div class="flow-corner-zone bottom ${state.flowCornerGuard ? "on" : ""}">32 px corner guard</div>
              </div>
            </div>
            <div class="fw-subpanel" style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
              <div class="fl-insp-sub"><strong>Encrypted clipboard:</strong> ${esc(state.flowClipboardText)}</div>
              <button type="button" class="fl-ctrl-btn" data-act="flow-sync-file">Stream 2.4 GiB file across LAN</button>
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">Edge guards &amp; KVM</div>
            <div class="fl-insp-sub">Try crossing near the top or bottom 32 px corners vs. the middle seam.</div>
            <button type="button" class="action-option ${state.flowCornerGuard ? "active" : ""}" data-act="toggle-corner">
              <span>32 px corner dead-zones</span><span>${state.flowCornerGuard ? "On" : "Off"}</span>
            </button>
            <button type="button" class="action-option ${state.flowEdgeFlash ? "active" : ""}" data-act="toggle-edgeflash">
              <span>3 px accent border flash</span><span>${state.flowEdgeFlash ? "On" : "Off"}</span>
            </button>
            <button type="button" class="action-option ${state.flowKvm ? "active" : ""}" data-act="toggle-kvm">
              <span>Encrypted QUIC Software KVM</span><span>${state.flowKvm ? "On" : "Off"}</span>
            </button>
            <div class="fl-divider"></div>
            <button type="button" class="fl-ctrl-btn" data-act="flow-wol">Send Wake-on-LAN packet</button>
          </div>
        </div>`;
    }

    function renderReceiversBody() {
      return `
        <div class="fl-stage fl-stage-scroll" style="max-width:860px;">
          <div class="fw-card">
            <div class="fw-card-head">
              <div>
                <strong>Logi Bolt Receiver</strong>
                <div class="fl-insp-sub">2 of 6 slots used - USB PID 0xC548 - Read-only 0xF4 firmware MPR 05.02.0011</div>
              </div>
              <span class="fw-chip ok">Healthy</span>
            </div>
            <div class="fw-entities">
              <div class="fw-entity-row">
                <div><strong>Slot 1:</strong> MX Mechanical <span class="fl-insp-sub">(Connected)</span></div>
                <span class="fw-chip ok">Online</span>
              </div>
              <div class="fw-entity-row">
                <div><strong>Slot 3:</strong> MX Master 3S <span class="fl-insp-sub">(${state.boltSlot3Paired ? "Connected" : "Unpaired"})</span></div>
                <button type="button" class="fl-ctrl-btn" data-act="toggle-bolt-slot3">${state.boltSlot3Paired ? "Unpair slot" : "Re-pair demo"}</button>
              </div>
            </div>
          </div>

          ${renderFirmwareCardHtml(
            "Unifying Receiver (Legacy)",
            [
              { kind: "Main application (0xF1)", ver: "RQR 12.01.0015", active: true },
              { kind: "Bootloader", ver: "BOT 01.04.0000", active: false }
            ],
            true
          )}
        </div>`;
    }

    function renderAboutBody() {
      return `
        <div class="fl-stage fl-stage-scroll" style="max-width:800px;">
          <div class="fw-card">
            <div class="fw-card-head">
              <div style="display:flex;align-items:center;gap:12px;">
                <img src="${ASSET_PREFIX}fluentlogi-64.png" alt="FluentLogi" style="width:42px;height:42px;border-radius:8px;" onerror="this.src='${ASSET_PREFIX}fluentlogi-512.png'">
                <div>
                  <div style="font-weight:600;font-size:0.95rem;">FluentLogi 1.0.0 <span class="fw-chip ok">Up to date</span></div>
                  <div class="fl-insp-sub">Ed25519 minisign verified - Portable ZIP &amp; per-user MSI strictly separated</div>
                </div>
              </div>
              <button type="button" class="fl-ctrl-btn primary" data-act="check-updates-now">Check for updates</button>
            </div>
          </div>

          <div class="fw-card">
            <div style="display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px;">
              <div><strong>Update channel</strong><div class="fl-insp-sub">Switch live between Stable and Beta releases</div></div>
              <div class="fl-seg">
                <button type="button" class="${state.updateChannel === "stable" ? "active" : ""}" data-uchan="stable">Stable</button>
                <button type="button" class="${state.updateChannel === "beta" ? "active" : ""}" data-uchan="beta">Beta</button>
              </div>
            </div>
            <div style="display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px;">
              <div><strong>Floating status popup position</strong><div class="fl-insp-sub">Click any option to preview the live Fluent 2 HUD</div></div>
              <div class="fl-seg">
                ${[
                  ["bottom-center", "Bottom center"],
                  ["top-right", "Top right"],
                  ["bottom-right", "Bottom right"]
                ]
                  .map(
                    ([id, lbl]) =>
                      `<button type="button" class="${state.hudPosition === id ? "active" : ""}" data-hudpos="${id}">${lbl}</button>`
                  )
                  .join("")}
              </div>
            </div>
            <div style="display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px;">
              <div><strong>Window appearance</strong><div class="fl-insp-sub">WCAG-audited Windows 11 Dark &amp; Light Fluent 2 palettes</div></div>
              <div class="fl-seg">
                <button type="button" class="${state.flTheme === "dark" ? "active" : ""}" data-fltheme="dark">Dark</button>
                <button type="button" class="${state.flTheme === "light" ? "active" : ""}" data-fltheme="light">Light</button>
              </div>
            </div>
            <div class="fl-divider"></div>
            <button type="button" class="action-option ${state.showTrayBadge ? "active" : ""}" data-act="toggle-tray-badge">
              <span>Simulate available update green dot on Windows tray icon (see taskbar below)</span><span>${state.showTrayBadge ? "On" : "Off"}</span>
            </button>
          </div>
        </div>`;
    }

    function syncMouseHoverDom() {
      const canvas = host.querySelector("#demo-mouse-canvas");
      if (!canvas) return;
      canvas.querySelectorAll("[data-mbtn]").forEach((el) => {
        const id = el.getAttribute("data-mbtn");
        el.classList.toggle("hovered", state.hoveredMouseBtn === id);
      });
      drawMouseLeaderLines();
    }

    function drawMouseLeaderLines() {
      const svg = host.querySelector("#demo-mouse-leaders");
      const canvas = host.querySelector("#demo-mouse-canvas");
      if (!svg || !canvas) return;
      const cRect = canvas.getBoundingClientRect();
      if (cRect.width === 0 || cRect.height === 0) return;

      const selectedId = state.selectedMouseBtn;
      const hoveredId = state.hoveredMouseBtn;
      const accentColor = state.flTheme === "light" ? "#005fb8" : "#60cdff";
      const hoverColor = state.flTheme === "light" ? "#0078d4" : "#99e0ff";
      const mutedColor = state.flTheme === "light" ? "rgba(0,0,0,0.28)" : "rgba(255,255,255,0.22)";

      const ordered = [...MOUSE_BUTTON_META].sort((a, b) => {
        const rank = (id) => (id === hoveredId ? 2 : id === selectedId ? 1 : 0);
        return rank(a.id) - rank(b.id);
      });

      let paths = "";
      ordered.forEach((b) => {
        const card = canvas.querySelector(`.callout-card[data-mbtn="${b.id}"]`);
        const pin = canvas.querySelector(`.hw-hotspot[data-mbtn="${b.id}"]`);
        if (!card || !pin) return;
        const rCard = card.getBoundingClientRect();
        const rPin = pin.getBoundingClientRect();
        const x1 = b.side === "left" ? rCard.right - cRect.left : rCard.left - cRect.left;
        const y1 = rCard.top + rCard.height / 2 - cRect.top;
        const x2 = rPin.left + rPin.width / 2 - cRect.left;
        const y2 = rPin.top + rPin.height / 2 - cRect.top;
        const elbow = b.side === "left" ? x1 + 14 : x1 - 14;
        const isHovered = b.id === hoveredId;
        const isSelected = b.id === selectedId;
        const stroke = isHovered ? hoverColor : isSelected ? accentColor : mutedColor;
        const width = isHovered ? 2.4 : isSelected ? 2 : 1.15;
        paths += `<path d="M ${x1.toFixed(1)} ${y1.toFixed(1)} L ${elbow.toFixed(1)} ${y1.toFixed(1)} L ${x2.toFixed(1)} ${y2.toFixed(1)}" fill="none" stroke="${stroke}" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round" />`;
      });
      svg.setAttribute("viewBox", `0 0 ${cRect.width} ${cRect.height}`);
      svg.innerHTML = paths;
    }

    function render() {
      let bodyHtml = "";
      if (state.route === "devices") bodyHtml = renderDevicesBody();
      else if (state.route === "mouse") bodyHtml = renderMouseBody();
      else if (state.route === "keyboard") bodyHtml = renderKeyboardBody();
      else if (state.route === "ring") bodyHtml = renderRingBody();
      else if (state.route === "macros") bodyHtml = renderMacrosBody();
      else if (state.route === "flow") bodyHtml = renderFlowBody();
      else if (state.route === "receivers") bodyHtml = renderReceiversBody();
      else bodyHtml = renderAboutBody();

      const trayBadgeHtml = state.showTrayBadge ? `<span class="tray-green-badge"></span>` : "";
      const trayInstallHtml =
        state.showTrayBadge && state.showTrayMenuUpdate
          ? `<button type="button" class="tray-item accent-row" data-act="tray-install">
               <span>Install update v1.0.1 (demo)</span>
               <span class="tray-item-badge">Update</span>
             </button>
             <div class="fl-divider"></div>`
          : "";

      const trayContent =
        state.traySubmenu === "mouse"
          ? `
            <button type="button" class="tray-item" data-act="tray-back"><strong>&lt; MX Master 3S (65%)</strong></button>
            <div class="fl-divider"></div>
            ${[800, 1200, 1600, 2400, 4000]
              .map(
                (d) =>
                  `<button type="button" class="tray-item" data-traydpi="${d}">
                     <span>${d} DPI</span>
                     <span style="color:var(--fl-accent);">${state.dpi === d ? "Active" : ""}</span>
                   </button>`
              )
              .join("")}
            <div class="fl-divider"></div>
            <button type="button" class="tray-item" data-act="toggle-freespin">
              <span>Wheel mode</span><span style="color:var(--fl-accent);">${state.freeSpin ? "Free spin" : "Ratchet"}</span>
            </button>`
          : `
            ${trayInstallHtml}
            <button type="button" class="tray-item" data-route="keyboard"><span>MX Mechanical</span><span class="fl-insp-sub">100%</span></button>
            <button type="button" class="tray-item" data-act="tray-mouse-sub"><span>MX Master 3S (${state.dpi} DPI)</span><span class="fl-insp-sub">&gt;</span></button>
            <div class="fl-divider"></div>
            <button type="button" class="tray-item" data-act="toggle-smooth"><span>Smooth scrolling</span><span style="color:var(--fl-accent);">${state.smoothScroll ? "On" : "Off"}</span></button>
            <button type="button" class="tray-item" data-act="toggle-mic"><span>Microphone</span><span style="color:${state.micMuted ? "var(--fl-warn)" : "var(--fl-ok)"};">${state.micMuted ? "Muted" : "Live"}</span></button>
            <button type="button" class="tray-item" data-act="open-ring-overlay"><span>Show Actions Ring</span><span class="fl-insp-sub">R</span></button>
            <button type="button" class="tray-item" data-route="about"><span>Settings</span></button>`;

      const overlayHtml = state.ringOverlayOpen
        ? `
          <div class="fl-ring-backdrop" id="demo-ring-backdrop">
            <div class="fl-ring-overlay-hint">Live Actions Ring Overlay - Scroll wheel on Volume/Brightness/DPI, press 1-8, or click outside / Esc to close</div>
            ${renderRingRadialHtml(true)}
          </div>`
        : "";

      host.innerHTML = `
        ${renderQuickTourBar()}
        <div class="fl-window" data-fl-theme="${state.flTheme}">
          <aside class="fl-rail">
            <div class="fl-rail-brand">
              <img src="${ASSET_PREFIX}fluentlogi-32.png" alt="" onerror="this.src='${ASSET_PREFIX}fluentlogi-512.png'">
              <span>FluentLogi</span>
              <span class="fl-ver-mini">1.0</span>
            </div>
            <button type="button" class="fl-nav-btn ${state.route === "devices" ? "active" : ""}" data-route="devices">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><rect x="2" y="2" width="5" height="5" rx="1"/><rect x="9" y="2" width="5" height="5" rx="1"/><rect x="2" y="9" width="5" height="5" rx="1"/><rect x="9" y="9" width="5" height="5" rx="1"/></svg>
                <span>Devices</span>
              </span>
            </button>
            <button type="button" class="fl-nav-btn indented ${state.route === "keyboard" ? "active" : ""}" data-route="keyboard">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3"><rect x="1.5" y="3.5" width="13" height="9" rx="1.5"/><line x1="4" y1="6.5" x2="5" y2="6.5"/><line x1="7.5" y1="6.5" x2="8.5" y2="6.5"/><line x1="11" y1="6.5" x2="12" y2="6.5"/><line x1="4.5" y1="9.5" x2="11.5" y2="9.5"/></svg>
                <span>MX Mechanical</span>
              </span>
              <span class="fl-dot green"></span>
            </button>
            <button type="button" class="fl-nav-btn indented ${state.route === "mouse" ? "active" : ""}" data-route="mouse">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3"><rect x="4" y="1.5" width="8" height="13" rx="4"/><line x1="8" y1="4" x2="8" y2="7"/></svg>
                <span>MX Master 3S</span>
              </span>
              <span class="fl-dot green"></span>
            </button>
            <div class="fl-divider"></div>
            <button type="button" class="fl-nav-btn ${state.route === "ring" ? "active" : ""}" data-route="ring">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><circle cx="8" cy="8" r="5.5" stroke-dasharray="2 2"/><circle cx="8" cy="8" r="2"/></svg>
                <span>Actions Ring</span>
              </span>
            </button>
            <button type="button" class="fl-nav-btn ${state.route === "macros" ? "active" : ""}" data-route="macros">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><polygon points="6,3 13,8 6,13"/></svg>
                <span>Smart Actions</span>
              </span>
            </button>
            <button type="button" class="fl-nav-btn ${state.route === "flow" ? "active" : ""}" data-route="flow">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><path d="M3 5h9l-2-2M13 11H4l2 2"/></svg>
                <span>Flow</span>
              </span>
              <span class="fl-dot green"></span>
            </button>
            <button type="button" class="fl-nav-btn ${state.route === "receivers" ? "active" : ""}" data-route="receivers">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><rect x="4" y="2" width="8" height="7" rx="1.5"/><path d="M6 9v4h4V9"/></svg>
                <span>Receivers</span>
              </span>
              <span class="fl-dot warn-dot" title="Unifying MouseJack advisory"></span>
            </button>
            <div class="fl-rail-spacer"></div>
            <div class="fl-divider"></div>
            <button type="button" class="fl-nav-btn ${state.route === "about" ? "active" : ""}" data-route="about">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><circle cx="8" cy="8" r="2.3"/><path d="M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1"/></svg>
                <span>Settings</span>
              </span>
            </button>
          </aside>
          <div class="fl-main">
            ${renderTopbar()}
            <div class="fl-body">${bodyHtml}</div>
          </div>
          ${overlayHtml}
          <div class="fl-hud-toast pos-${state.hudPosition}" id="fl-live-hud" aria-live="polite"></div>
        </div>

        <div class="win11-taskbar hide-in-shot" data-fl-theme="${state.flTheme}">
          <span>Simulated Windows 11 notification area - click the tray icon on the right (try the MX Master 3S submenu!):</span>
          <div class="tray-cluster">
            <span>ENG</span>
            <button type="button" class="tray-icon-btn" data-act="toggle-tray" title="FluentLogi 1.0.0 | MX Mechanical (100%) | MX Master 3S (65%, ${state.dpi} DPI) | Smooth Scroll: ${state.smoothScroll ? "On" : "Off"}">
              <img src="${ASSET_PREFIX}${state.flTheme === "light" ? "tray-dark.png" : "tray-white.png"}" alt="FluentLogi tray icon">
              ${trayBadgeHtml}
            </button>
            <span>15:00</span>
          </div>
          <div class="tray-flyout" ${state.trayOpen ? "" : "hidden"}>
            ${trayContent}
          </div>
        </div>`;

      const hudEl = host.querySelector("#fl-live-hud");
      if (hudEl && state.hud) updateHudDom(hudEl);
      bindEvents();
      if (state.route === "mouse" && state.mouseTab === "buttons") {
        const mImg = host.querySelector("#demo-mouse-img");
        if (mImg && !mImg.complete) {
          mImg.addEventListener("load", drawMouseLeaderLines, { once: true });
        }
        requestAnimationFrame(drawMouseLeaderLines);
      }
    }

    function bindEvents() {
      // Quick-tour chips
      host.querySelectorAll("[data-tour]").forEach((el) => {
        el.addEventListener("click", () => {
          const t = el.getAttribute("data-tour");
          state.ringOverlayOpen = false;
          state.safetyAlert = null;
          if (t === "thumb-tap") {
            state.route = "mouse";
            state.mouseTab = "buttons";
            state.appProfile = "Default";
            state.layer = "normal";
            state.selectedMouseBtn = "thumb_tap";
            showHud("Capacitive Thumb Wheel Tap", "Unlocked MX Master 3 / 3S touch sensor", "accent");
          } else if (t === "smooth-scroll") {
            state.route = "mouse";
            state.mouseTab = "pointer";
            showHud("Smooth scroll & 2D Pan", "Scroll wheel or drag the 2D canvas below", "accent");
          } else if (t === "safety-guard") {
            state.route = "mouse";
            state.mouseTab = "buttons";
            state.selectedMouseBtn = "left";
            state.safetyAlert = {
              title: "Last-Left-Click-Standing safety guard",
              body: "FluentLogi blocks removing your last working Left Click so you can never lock yourself out of Windows. Use atomic Left/Right Swap instead.",
              showSwap: true
            };
            showHud("Safety guard active", "Left Click cannot be removed without a replacement", "warn");
          } else if (t === "flow-desk") {
            state.route = "flow";
            showHud("Flow 2.0 Virtual Desk", "Move your mouse across the center seam", "accent");
          } else if (t === "smart-action") {
            state.route = "macros";
            runMacroSequence("meeting");
            return;
          } else if (t === "launch-ring") {
            state.ringOverlayOpen = true;
            showHud("Actions Ring Overlay", "Scroll wheel on bubbles or press 1-8", "accent");
          }
          render();
        });
      });

      host.querySelectorAll("[data-route]").forEach((el) => {
        el.addEventListener("click", () => {
          state.route = el.getAttribute("data-route");
          state.trayOpen = false;
          state.traySubmenu = null;
          state.recordingMacro = false;
          render();
        });
      });

      host.querySelectorAll("[data-mtab]").forEach((el) => {
        el.addEventListener("click", () => {
          state.mouseTab = el.getAttribute("data-mtab");
          render();
        });
      });

      host.querySelectorAll("[data-ktab]").forEach((el) => {
        el.addEventListener("click", () => {
          state.kbTab = el.getAttribute("data-ktab");
          render();
        });
      });

      host.querySelectorAll("[data-profile]").forEach((el) => {
        el.addEventListener("click", () => {
          state.appProfile = el.getAttribute("data-profile");
          showHud("App profile switched", `Active editor: ${state.appProfile}`, "accent");
          render();
        });
      });

      host.querySelectorAll("[data-layer]").forEach((el) => {
        el.addEventListener("click", () => {
          state.layer = el.getAttribute("data-layer");
          render();
        });
      });

      host.querySelectorAll("[data-mbtn]").forEach((el) => {
        el.addEventListener("click", () => {
          state.selectedMouseBtn = el.getAttribute("data-mbtn");
          state.safetyAlert = null;
          state.launchMode = "none";
          state.leftClicks += 1;
          if (state.selectedMouseBtn === "thumb_tap") state.thumbTaps += 1;
          render();
        });
        el.addEventListener("mouseenter", () => {
          state.hoveredMouseBtn = el.getAttribute("data-mbtn");
          syncMouseHoverDom();
        });
        el.addEventListener("mouseleave", () => {
          state.hoveredMouseBtn = null;
          syncMouseHoverDom();
        });
      });

      host.querySelectorAll("[data-assign]").forEach((el) => {
        el.addEventListener("click", () => {
          const act = el.getAttribute("data-assign");
          if (state.selectedMouseBtn === "left" && state.layer === "normal" && !state.leftClickSwapped) {
            state.safetyAlert = {
              title: "Blocked: Last-Left-Click-Standing guard",
              body: `Cannot replace Left Click with "${act}" while no other button holds Left Click. Swap Left and Right Click safely below.`,
              showSwap: true
            };
            showHud("Lockout prevented", "Last working Left Click is protected", "warn");
            render();
            return;
          }
          state.mouseBindings[state.appProfile][state.layer][state.selectedMouseBtn] = act;
          showHud("Binding updated", `${state.selectedMouseBtn} -> ${act}`, "ok");
          render();
        });
      });

      const searchEl = host.querySelector("#demo-action-search");
      if (searchEl) {
        searchEl.addEventListener("input", () => {
          const pos = searchEl.selectionStart;
          state.actionSearch = searchEl.value;
          render();
          const next = host.querySelector("#demo-action-search");
          if (next) {
            next.focus();
            next.setSelectionRange(pos, pos);
          }
        });
      }

      const launchModeEl = host.querySelector("#demo-launch-mode");
      if (launchModeEl) {
        launchModeEl.addEventListener("change", () => {
          state.launchMode = launchModeEl.value;
          state.installedAppsOpen = false;
          render();
        });
      }

      const launchInputEl = host.querySelector("#demo-launch-input");
      if (launchInputEl) {
        launchInputEl.addEventListener("input", () => {
          state.launchInput = launchInputEl.value;
        });
      }

      host.querySelectorAll("[data-pickapp]").forEach((el) => {
        el.addEventListener("click", () => {
          const [name, path] = el.getAttribute("data-pickapp").split("|");
          state.launchInput = path;
          state.installedAppsOpen = false;
          showHud("Installed app picked", name, "accent");
          render();
        });
      });

      host.querySelectorAll("[data-scrollapp]").forEach((el) => {
        el.addEventListener("click", () => {
          state.scrollPolicyApp = el.getAttribute("data-scrollapp");
          render();
        });
      });

      host.querySelectorAll("[data-kbtn]").forEach((el) => {
        el.addEventListener("click", () => {
          state.selectedKey = el.getAttribute("data-kbtn");
          render();
        });
      });

      host.querySelectorAll("[data-kassign]").forEach((el) => {
        el.addEventListener("click", () => {
          const act = el.getAttribute("data-kassign");
          if (!state.keyBindings[state.selectedKey]) {
            state.keyBindings[state.selectedKey] = { tap: act, hold: "None" };
          } else {
            state.keyBindings[state.selectedKey].tap = act;
          }
          showHud("Key binding saved", `${state.selectedKey} -> ${act}`, "ok");
          render();
        });
      });

      host.querySelectorAll("[data-eff]").forEach((el) => {
        el.addEventListener("click", () => {
          state.backlightEffect = el.getAttribute("data-eff");
          showHud("Backlight effect", `MX Mechanical: ${state.backlightEffect}`, "accent");
          render();
        });
      });

      host.querySelectorAll("[data-kblayout]").forEach((el) => {
        el.addEventListener("click", () => {
          state.physicalLayout = el.getAttribute("data-kblayout");
          showHud("Physical layout (0x4540)", state.physicalLayout, "accent");
          render();
        });
      });

      const luxSlider = host.querySelector("#demo-lux-slider");
      if (luxSlider) {
        luxSlider.addEventListener("input", () => {
          const prevOff = state.ambientLux >= 500;
          state.ambientLux = Number(luxSlider.value);
          const nowOff = state.ambientLux >= 500;
          if (!prevOff && nowOff) showHud("Ambient light sensor", "Backlight off in bright daylight", "warn");
          if (prevOff && !nowOff) showHud("Ambient light sensor", "Backlight restored indoors", "ok");
          render();
        });
      }

      const lpSlider = host.querySelector("#demo-longpress-slider");
      if (lpSlider) {
        lpSlider.addEventListener("input", () => {
          state.longPressMs = Number(lpSlider.value);
          render();
        });
      }

      host.querySelectorAll("[data-tscope]").forEach((el) => {
        el.addEventListener("click", () => {
          state.telemetryScope = el.getAttribute("data-tscope");
          render();
        });
      });

      host.querySelectorAll("[data-uchan]").forEach((el) => {
        el.addEventListener("click", () => {
          state.updateChannel = el.getAttribute("data-uchan");
          showHud("Update channel", `Now following ${state.updateChannel === "beta" ? "Beta" : "Stable"} (v1.0.0)`, "accent");
          render();
        });
      });

      host.querySelectorAll("[data-hudpos]").forEach((el) => {
        el.addEventListener("click", () => {
          state.hudPosition = el.getAttribute("data-hudpos");
          render();
          showHud("Floating status popup", `Anchored at ${state.hudPosition.replace("-", " ")}`, "accent");
        });
      });

      host.querySelectorAll("[data-fltheme]").forEach((el) => {
        el.addEventListener("click", () => {
          state.flTheme = el.getAttribute("data-fltheme");
          render();
        });
      });

      host.querySelectorAll("[data-timer]").forEach((el) => {
        el.addEventListener("input", () => {
          state[el.getAttribute("data-timer")] = Number(el.value);
          render();
        });
      });

      host.querySelectorAll("[data-raccent]").forEach((el) => {
        el.addEventListener("click", () => {
          state.ringAccent = el.getAttribute("data-raccent");
          render();
        });
      });

      host.querySelectorAll("[data-macro]").forEach((el) => {
        el.addEventListener("click", () => {
          state.selectedMacro = el.getAttribute("data-macro");
          state.macroRunningStep = -1;
          render();
        });
      });

      host.querySelectorAll("[data-mactime]").forEach((el) => {
        el.addEventListener("click", () => {
          state.recordedTiming = el.getAttribute("data-mactime");
          render();
        });
      });

      host.querySelectorAll("[data-traydpi]").forEach((el) => {
        el.addEventListener("click", () => {
          state.dpi = Number(el.getAttribute("data-traydpi"));
          showHud("DPI preset", `MX Master 3S: ${state.dpi} DPI`, "accent");
          render();
        });
      });

      const dpiSlider = host.querySelector("#demo-dpi-slider");
      if (dpiSlider) {
        dpiSlider.addEventListener("input", () => {
          state.dpi = Number(dpiSlider.value);
          render();
        });
      }

      // Real rAF smooth scroll sandbox
      const scrollArena = host.querySelector("#demo-scroll-arena");
      if (scrollArena) {
        scrollArena.addEventListener(
          "wheel",
          (ev) => {
            ev.preventDefault();
            applyScrollImpulse(ev.deltaY);
          },
          { passive: false }
        );
      }

      // Real 2D Free-Angle Pan canvas
      const panViewport = host.querySelector("#demo-pan-viewport");
      if (panViewport) {
        panViewport.addEventListener("pointerdown", (ev) => {
          panPhysics.dragging = true;
          panPhysics.lastX = ev.clientX;
          panPhysics.lastY = ev.clientY;
          panPhysics.vx = 0;
          panPhysics.vy = 0;
          panViewport.setPointerCapture(ev.pointerId);
        });
        panViewport.addEventListener("pointermove", (ev) => {
          if (!panPhysics.dragging) return;
          const dx = ev.clientX - panPhysics.lastX;
          const dy = ev.clientY - panPhysics.lastY;
          panPhysics.lastX = ev.clientX;
          panPhysics.lastY = ev.clientY;
          panPhysics.vx = dx;
          panPhysics.vy = dy;
          state.panX = Math.max(-130, Math.min(130, state.panX + dx));
          state.panY = Math.max(-75, Math.min(75, state.panY + dy));
          state.meters += Math.hypot(dx, dy) * 0.002;
          const grid = host.querySelector("#pan-canvas-content");
          const coords = host.querySelector("#pan-coords-readout");
          if (grid) grid.style.transform = `translate3d(${state.panX.toFixed(1)}px, ${state.panY.toFixed(1)}px, 0)`;
          if (coords) coords.textContent = `dx: ${Math.round(state.panX)} px, dy: ${Math.round(state.panY)} px`;
        });
        const endPan = () => {
          if (!panPhysics.dragging) return;
          panPhysics.dragging = false;
          ensurePanInertia();
        };
        panViewport.addEventListener("pointerup", endPan);
        panViewport.addEventListener("pointercancel", endPan);
      }

      // Real interactive Flow 2.0 virtual desk mouse crossing!
      const flowArena = host.querySelector("#demo-flow-arena");
      if (flowArena) {
        flowArena.addEventListener("mousemove", (ev) => {
          const rect = flowArena.getBoundingClientRect();
          const relX = ev.clientX - rect.left;
          const relY = ev.clientY - rect.top;
          const targetHost = relX < rect.width / 2 ? "Workstation PC" : "Laptop PC";
          if (targetHost === state.flowActiveHost) return;
          const inCorner = state.flowCornerGuard && (relY < 40 || relY > rect.height - 40);
          if (inCorner) {
            if (!state.flowBlockedCorner) {
              state.flowBlockedCorner = true;
              showHud("Corner guard active", "32 px corner dead-zone blocked accidental switch", "warn");
              render();
              setTimeout(() => {
                state.flowBlockedCorner = false;
                render();
              }, 700);
            }
            return;
          }
          state.flowActiveHost = targetHost;
          state.flowFlashActive = state.flowEdgeFlash;
          showHud("Flow 2.0 switched", `Active focus: ${targetHost}`, "accent");
          render();
          if (flowFlashTimer) clearTimeout(flowFlashTimer);
          flowFlashTimer = setTimeout(() => {
            state.flowFlashActive = false;
            render();
          }, 420);
        });
      }

      // Actions Ring bubbles & wheel scrubbing
      host.querySelectorAll("[data-rslot]").forEach((el) => {
        el.addEventListener("click", (ev) => {
          ev.stopPropagation();
          const folder = el.getAttribute("data-rfolder");
          const act = el.getAttribute("data-ract");
          if (folder) {
            state.ringFolder = folder;
            state.selectedRingSlot = 0;
            render();
            return;
          }
          state.selectedRingSlot = Number(el.getAttribute("data-rslot"));
          if (act === "toggle-mic") {
            state.micMuted = !state.micMuted;
            showHud("Microphone", state.micMuted ? "Muted" : "Unmuted", state.micMuted ? "warn" : "ok");
          } else if (act === "toggle-smooth") {
            state.smoothScroll = !state.smoothScroll;
            showHud("Smooth scrolling", state.smoothScroll ? "On (VSync)" : "Off", "accent");
          } else if (act === "toggle-freespin") {
            state.freeSpin = !state.freeSpin;
            showHud("SmartShift wheel", state.freeSpin ? "Free spin" : "Ratchet", "accent");
          } else if (act === "flow-hop") {
            state.flowActiveHost = state.flowActiveHost === "Workstation PC" ? "Laptop PC" : "Workstation PC";
            showHud("Flow switched", `Focus -> ${state.flowActiveHost}`, "accent");
          } else if (act === "ring-shot") {
            showHud("Screenshot", "Win + Shift + S triggered", "accent");
            state.ringOverlayOpen = false;
          } else if (act === "goto-pan") {
            state.ringOverlayOpen = false;
            state.route = "mouse";
            state.mouseTab = "pointer";
          } else if (act === "run-meeting-macro") {
            state.ringOverlayOpen = false;
            state.route = "macros";
            runMacroSequence("meeting");
            return;
          } else if (act === "run-export-macro") {
            state.ringOverlayOpen = false;
            state.route = "macros";
            runMacroSequence("export");
            return;
          } else if (act === "ring-undo") {
            showHud("Undo", "Ctrl + Z sent", "accent");
          } else if (act === "ring-redo") {
            showHud("Redo", "Ctrl + Y sent", "accent");
          }
          render();
        });
        el.addEventListener(
          "wheel",
          (ev) => {
            const target = el.getAttribute("data-rwheel");
            if (!target) return;
            ev.preventDefault();
            ev.stopPropagation();
            const step = ev.deltaY < 0 ? 1 : -1;
            state.selectedRingSlot = Number(el.getAttribute("data-rslot"));
            if (target === "vol") {
              state.ringVolume = Math.max(0, Math.min(100, state.ringVolume + step * 4));
              showHud("System volume", `${state.ringVolume}%`, "accent");
            } else if (target === "bri") {
              state.ringBrightness = Math.max(0, Math.min(100, state.ringBrightness + step * 5));
              showHud("Display brightness", `${state.ringBrightness}%`, "accent");
            } else if (target === "dpi") {
              state.dpi = Math.max(200, Math.min(8000, state.dpi + step * 100));
              showHud("Mouse DPI", `${state.dpi} DPI`, "accent");
            } else if (target === "brush") {
              state.ringBrush = Math.max(1, Math.min(200, state.ringBrush + step * 4));
              showHud("Brush size", `${state.ringBrush} px`, "accent");
            }
            render();
          },
          { passive: false }
        );
      });

      host.querySelectorAll("[data-rfolder]").forEach((el) => {
        if (el.hasAttribute("data-rslot")) return;
        el.addEventListener("click", () => {
          state.ringFolder = el.getAttribute("data-rfolder");
          state.selectedRingSlot = 0;
          render();
        });
      });

      const backdrop = host.querySelector("#demo-ring-backdrop");
      if (backdrop) {
        backdrop.addEventListener("click", (ev) => {
          if (ev.target === backdrop) {
            state.ringOverlayOpen = false;
            render();
          }
        });
      }

      // Generic actions
      host.querySelectorAll("[data-act]").forEach((el) => {
        el.addEventListener("click", (ev) => {
          const act = el.getAttribute("data-act");
          if (act === "view-grid") state.viewMode = "grid";
          else if (act === "view-list") state.viewMode = "list";
          else if (act === "toggle-fl-theme") {
            state.flTheme = state.flTheme === "dark" ? "light" : "dark";
          } else if (act === "open-ring-overlay") {
            state.ringOverlayOpen = true;
            state.trayOpen = false;
          } else if (act === "close-ring-overlay") {
            state.ringOverlayOpen = false;
          } else if (act === "ring-back") {
            state.ringFolder = "main";
            state.selectedRingSlot = 0;
          } else if (act === "panic-reset-demo") {
            state.ringOverlayOpen = false;
            state.safetyAlert = null;
            state.freeSpin = true;
            state.smoothScroll = true;
            state.micMuted = false;
            showHud("Panic reset triggered", "L-Shift + R-Shift + Esc: all remaps paused & hardware restored", "warn");
          } else if (act === "toggle-freespin") {
            state.freeSpin = !state.freeSpin;
            showHud("SmartShift wheel mode", state.freeSpin ? "Free spin" : "Ratchet", "accent");
          } else if (act === "toggle-smooth") {
            state.smoothScroll = !state.smoothScroll;
            showHud("Smooth scrolling", state.smoothScroll ? "On (Selective VSync)" : "Off (120-delta)", "accent");
          } else if (act === "toggle-mic") {
            state.micMuted = !state.micMuted;
            showHud("Microphone", state.micMuted ? "Muted" : "Unmuted", state.micMuted ? "warn" : "ok");
          } else if (act === "nudge-scroll") {
            const impulse = scrollPhysics.steppedY <= -280 ? -240 : 120;
            applyScrollImpulse(impulse);
            return;
          } else if (act === "reset-pan") {
            state.panX = 0;
            state.panY = 0;
          } else if (act === "sim-telemetry") {
            state.meters += 4.2;
            state.wheelRevs += 48;
            state.leftClicks += 15;
            state.thumbTaps += 3;
            showHud("On-chip stats refreshed", "0x2250 / 0x2251 counters read locally", "accent");
          } else if (act === "reset-mouse") {
            state.safetyAlert = null;
            state.leftClickSwapped = false;
            state.mouseBindings.Default.normal.left = "Left Click";
            state.mouseBindings.Default.normal.right = "Right Click";
            state.mouseBindings.Default.normal.thumb_tap = "Toggle Microphone Mute";
            showHud("Factory defaults restored", `${state.appProfile} profile reset`, "ok");
          } else if (act === "swap-primary-clicks") {
            state.leftClickSwapped = !state.leftClickSwapped;
            const m = state.mouseBindings[state.appProfile].normal;
            m.left = state.leftClickSwapped ? "Right Click" : "Left Click";
            m.right = state.leftClickSwapped ? "Left Click" : "Right Click";
            state.safetyAlert = null;
            showHud("Primary clicks swapped", "Atomic Left/Right swap (per-mouse only)", "ok");
          } else if (act === "dismiss-safety") {
            state.safetyAlert = null;
          } else if (act === "open-launch-picker") {
            state.launchMode = "file";
            state.launchInput = "";
          } else if (act === "close-launch-picker") {
            state.launchMode = "none";
            state.installedAppsOpen = false;
          } else if (act === "toggle-installed-apps") {
            state.installedAppsOpen = !state.installedAppsOpen;
          } else if (act === "browse-mock") {
            state.launchInput =
              state.launchMode === "folder"
                ? "C:\\Users\\Demo\\Documents\\Projects"
                : "C:\\Program Files\\Mozilla Firefox\\firefox.exe";
            showHud("Native Windows dialog", "Clean path selected (zero \\\\?\\ prefix)", "accent");
          } else if (act === "save-launch-target") {
            const val = (state.launchInput || "").trim();
            if (val) {
              const prefix = state.launchMode === "url" ? "Open URL: " : state.launchMode === "folder" ? "Open Folder: " : "Open File: ";
              state.mouseBindings[state.appProfile][state.layer][state.selectedMouseBtn] = prefix + val.split("\\").pop();
              state.launchMode = "none";
              state.installedAppsOpen = false;
              showHud("Launch action assigned", prefix + val, "ok");
            }
          } else if (act === "toggle-extkeys") {
            state.extendedKeys = !state.extendedKeys;
          } else if (act === "toggle-wow") {
            state.wowWave = !state.wowWave;
            showHud("Power-on greeting wave", state.wowWave ? "Enabled" : "Disabled", "accent");
          } else if (act === "fw-refresh") {
            showHud("Firmware inspected (0x0003)", "Read-only query complete - zero flash writes", "ok");
          } else if (act === "fw-check-lvfs") {
            state.lvfsChecked = true;
            showHud("LVFS catalog checked", "Manual privacy-safe model GUID lookup complete", "accent");
          } else if (act === "run-selected-macro") {
            runMacroSequence(state.selectedMacro);
            return;
          } else if (act === "toggle-record-macro") {
            state.recordingMacro = !state.recordingMacro;
            showHud("Keystroke recorder", state.recordingMacro ? "Listening - press keys on your keyboard" : "Recording stopped", "accent");
          } else if (act === "clear-recorded-keys") {
            state.recordedKeys = [];
          } else if (act === "flow-hop") {
            state.flowActiveHost = state.flowActiveHost === "Workstation PC" ? "Laptop PC" : "Workstation PC";
            state.flowFlashActive = state.flowEdgeFlash;
            showHud("Flow 2.0 switched", `Active focus: ${state.flowActiveHost}`, "accent");
            setTimeout(() => {
              state.flowFlashActive = false;
              render();
            }, 420);
          } else if (act === "flow-sync-file") {
            state.flowClipboardText = "project-export-4k.zip (2.4 GiB streamed over local QUIC LAN)";
            showHud("Flow file clipboard", "2.4 GiB stream ready on target PC", "ok");
          } else if (act === "flow-wol") {
            showHud("Wake-on-LAN", "Magic packet broadcast to Laptop PC", "ok");
          } else if (act === "toggle-corner") state.flowCornerGuard = !state.flowCornerGuard;
          else if (act === "toggle-edgeflash") state.flowEdgeFlash = !state.flowEdgeFlash;
          else if (act === "toggle-kvm") state.flowKvm = !state.flowKvm;
          else if (act === "toggle-bolt-slot3") {
            state.boltSlot3Paired = !state.boltSlot3Paired;
            showHud("Bolt Slot 3", state.boltSlot3Paired ? "MX Master 3S paired" : "Slot 3 unpaired", "accent");
          } else if (act === "check-updates-now") {
            showHud("FluentLogi 1.0.0", "You are on the latest signed Stable release", "ok");
          } else if (act === "toggle-tray-badge") {
            state.showTrayBadge = !state.showTrayBadge;
            showHud("Tray update badge", state.showTrayBadge ? "Green dot preview shown in taskbar" : "Hidden (up to date)", "accent");
          } else if (act === "toggle-tray") {
            ev.stopPropagation();
            state.trayOpen = !state.trayOpen;
            state.traySubmenu = null;
          } else if (act === "tray-mouse-sub") {
            ev.stopPropagation();
            state.traySubmenu = "mouse";
          } else if (act === "tray-back") {
            ev.stopPropagation();
            state.traySubmenu = null;
          } else if (act === "tray-install") {
            state.trayOpen = false;
            state.showTrayBadge = false;
            state.route = "about";
            showHud("Ed25519 update verified", "Rollback snapshot saved before in-place portable update", "ok");
          }
          render();
        });
      });
    }

    // Global keyboard support inside demo: R opens/closes Actions Ring overlay, 1-8 triggers slots, Esc closes, plus live macro keystroke recording!
    document.addEventListener("keydown", (ev) => {
      if (["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement?.tagName)) return;

      if (state.recordingMacro && state.route === "macros") {
        ev.preventDefault();
        const parts = [];
        if (ev.ctrlKey) parts.push("Ctrl");
        if (ev.shiftKey) parts.push("Shift");
        if (ev.altKey) parts.push("Alt");
        const k = ev.key.length === 1 ? ev.key.toUpperCase() : ev.key;
        if (!["Control", "Shift", "Alt", "Meta"].includes(ev.key)) {
          parts.push(k);
          state.recordedKeys = [...state.recordedKeys.slice(-7), parts.join(" + ")];
          render();
        }
        return;
      }

      if (state.ringOverlayOpen) {
        if (ev.key === "Escape") {
          state.ringOverlayOpen = false;
          render();
          return;
        }
        if (ev.key >= "1" && ev.key <= "8") {
          const idx = Number(ev.key) - 1;
          const btn = host.querySelector(`#demo-ring-overlay-stage [data-rslot="${idx}"]`);
          if (btn) btn.click();
          return;
        }
      }

      if ((ev.key === "r" || ev.key === "R") && !ev.ctrlKey && !ev.altKey && !ev.metaKey) {
        const rect = host.getBoundingClientRect();
        if (rect.top < window.innerHeight && rect.bottom > 0) {
          state.ringOverlayOpen = !state.ringOverlayOpen;
          render();
        }
      }
    });

    window.addEventListener("resize", () => {
      if (state.route === "mouse" && state.mouseTab === "buttons") {
        drawMouseLeaderLines();
      }
    });

    window.__setDemoState = function (patch) {
      Object.assign(state, patch);
      render();
    };

    render();
  };
})();
