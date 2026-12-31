/* FluentLogi Interactive Studio Demo, Live Update-Feed Resolver, Lightbox & Antigravity Changelog */
(function () {
  "use strict";

  const ASSET_PREFIX = window.FLUENTLOGI_ASSET_PREFIX || "assets/";

  // 1. Theme switcher (Dark default matching hardware renders, full Light support)
  const root = document.documentElement;
  const savedTheme = localStorage.getItem("fluentlogi-site-theme");
  if (savedTheme === "light" || savedTheme === "dark") {
    root.setAttribute("data-theme", savedTheme);
  } else {
    root.setAttribute("data-theme", "dark");
  }

  function updateThemeButton() {
    const btn = document.getElementById("theme-toggle-btn");
    if (!btn) return;
    const isDark = root.getAttribute("data-theme") !== "light";
    btn.textContent = isDark ? "Light theme" : "Dark theme";
  }

  document.addEventListener("DOMContentLoaded", () => {
    updateThemeButton();
    const themeBtn = document.getElementById("theme-toggle-btn");
    if (themeBtn) {
      themeBtn.addEventListener("click", () => {
        const next = root.getAttribute("data-theme") === "light" ? "dark" : "light";
        root.setAttribute("data-theme", next);
        localStorage.setItem("fluentlogi-site-theme", next);
        updateThemeButton();
      });
    }

    hydrateLiveUpdateFeeds();
    initInteractiveDemo();
    initScreenshotLightbox();
    initChangelog();
    applyShotQueryMode();
  });

  // 2. Live Update-Feed Hydration (keeps download buttons up-to-date on future pushes without touching gh-pages)
  async function hydrateLiveUpdateFeeds() {
    const feeds = [
      {
        channel: "beta",
        url: "https://raw.githubusercontent.com/scorpion421/FluentLogi/update-feed/channels/beta/latest.json",
        verEl: "live-beta-ver",
        msiEl: "live-beta-msi",
        zipEl: "live-beta-zip"
      },
      {
        channel: "stable",
        url: "https://raw.githubusercontent.com/scorpion421/FluentLogi/update-feed/channels/stable/latest.json",
        verEl: "live-stable-ver",
        msiEl: "live-stable-msi",
        zipEl: "live-stable-zip"
      }
    ];
    function parseSemver(raw) {
      const m = String(raw || "").trim().replace(/^v/i, "").match(/^(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?$/);
      if (!m) return null;
      return [Number(m[1]), Number(m[2]), Number(m[3]), m[4] === undefined ? 1 : 0, m[4] === undefined ? 0 : Number(m[4])];
    }
    function isNewerOrEqual(a, b) {
      const pa = parseSemver(a);
      const pb = parseSemver(b);
      if (!pa || !pb) return true;
      for (let i = 0; i < pa.length; i++) {
        if (pa[i] !== pb[i]) return pa[i] > pb[i];
      }
      return true;
    }
    const bust = Math.floor(Date.now() / 60000);
    for (const f of feeds) {
      try {
        const resp = await fetch(`${f.url}?t=${bust}`, { cache: "no-store" });
        if (!resp.ok) continue;
        const data = await resp.json();
        if (!data || !data.version) continue;
        const ver = String(data.version).startsWith("v") ? String(data.version) : "v" + data.version;
        const verNode = document.getElementById(f.verEl);
        if (verNode && !isNewerOrEqual(ver, verNode.textContent)) continue;
        if (verNode) verNode.textContent = ver;
        if (Array.isArray(data.assets)) {
          const msi = data.assets.find((a) => a.format === "msi" && a.url);
          const zip = data.assets.find((a) => a.format === "zip" && a.url);
          const msiNode = document.getElementById(f.msiEl);
          const zipNode = document.getElementById(f.zipEl);
          if (msi && msiNode) msiNode.href = msi.url;
          if (zip && zipNode) zipNode.href = zip.url;
        }
      } catch (_) {
        // Offline or blocked: static fallback links to GitHub Releases remain valid.
      }
    }
  }

  // 3. Interactive FluentLogi Desktop & Windows 11 Tray Simulator
  function initInteractiveDemo() {
    const host = document.getElementById("fl-demo-mount");
    if (!host) return;

    const ACTION_CATALOG = [
      "Screenshot (Win + Shift + S)",
      "Toggle Smooth Scrolling",
      "Open Actions Ring",
      "Interactive Pointer Speed",
      "Pan (2D free-angle)",
      "Hand-tool pan (Space + Drag)",
      "Toggle SmartShift (Free spin)",
      "Toggle Microphone Mute",
      "Middle Click",
      "Back / Forward",
      "Copy (Ctrl + C)",
      "Paste (Ctrl + V)",
      "Emoji Picker",
      "Switch to Workstation (Flow)"
    ];

    const state = {
      route: "devices", // devices | mouse | keyboard | ring | flow | about
      viewMode: "grid", // grid | list
      mouseTab: "buttons", // buttons | pointer | telemetry
      kbTab: "keys", // keys | backlight
      layer: "normal", // normal | mxshift
      selectedMouseBtn: "thumb_tap",
      mouseBindings: {
        normal: {
          middle: "Middle Click",
          right: "Right Click",
          left: "Left Click",
          dpi_btn: "Interactive Pointer Speed",
          thumb_wheel: "Back / Forward",
          thumb_tap: "Toggle Microphone Mute",
          thumb_double: "Open Actions Ring",
          forward: "Toggle Smooth Scrolling",
          back: "Pan (2D free-angle)",
          gesture: "Screenshot (Win + Shift + S)"
        },
        mxshift: {
          middle: "Emoji Picker",
          right: "Right Click",
          left: "Left Click",
          dpi_btn: "Toggle SmartShift (Free spin)",
          thumb_wheel: "Horizontal Zoom",
          thumb_tap: "Copy (Ctrl + C)",
          thumb_double: "Paste (Ctrl + V)",
          forward: "Next Desktop",
          back: "Previous Desktop",
          gesture: "Hand-tool pan (Space + Drag)"
        }
      },
      dpi: 1600,
      freeSpin: true,
      smoothScroll: true,
      steppedOffset: 0,
      smoothOffset: 0,
      telemetryScope: "lifetime",
      meters: 148.4,
      wheelRevs: 4120,
      leftClicks: 18420,
      thumbTaps: 642,
      extendedKeys: true,
      selectedKey: "Caps Lock",
      keyBindings: {
        "Brightness Down": "Display Brightness Down",
        "Brightness Up": "Display Brightness Up",
        "Dictation": "Windows Voice Typing",
        "Emoji": "Emoji Picker",
        "Screen Capture": "Screenshot (Win + Shift + S)",
        "Mic Mute": "Toggle Microphone Mute",
        "Calculator": "Open Calculator",
        "Lock": "Lock Screen",
        "Caps Lock": "MX-Shift (Cross-device)",
        "Tab": "Native Tab (Tap) / App Switcher (Hold)",
        "Delete": "Delete",
        "Left Shift": "Left Shift",
        "Left Ctrl": "Left Control"
      },
      backlightEffect: "Waves",
      wowWave: true,
      handsOutSec: 30,
      handsInSec: 90,
      usbSec: 300,
      ringFolder: "main", // main | creative
      selectedRingSlot: 0,
      ringVolume: 64,
      ringBrightness: 75,
      ringBrush: 42,
      flowEdgeFlash: true,
      flowCornerGuard: true,
      flowKvm: true,
      flowActiveHost: "Workstation PC",
      updateChannel: "beta",
      updateInterval: "Every 6 hours",
      showHeaderUpdate: true,
      showTrayBadge: true,
      showTrayMenuUpdate: true,
      updateAvailable: true,
      updateStaged: false,
      trayOpen: false
    };

    window.__setDemoState = function (patch) {
      Object.assign(state, patch);
      render();
    };

    const MOUSE_BUTTON_META = [
      { id: "middle", side: "left", label: "Middle Click" },
      { id: "dpi_btn", side: "left", label: "DPI / Wheel Mode" },
      { id: "forward", side: "left", label: "Forward" },
      { id: "back", side: "left", label: "Back" },
      { id: "gesture", side: "left", label: "Gesture Button" },
      { id: "left", side: "right", label: "Left Click" },
      { id: "right", side: "right", label: "Right Click" },
      { id: "thumb_wheel", side: "right", label: "Thumb Wheel" },
      { id: "thumb_tap", side: "right", label: "Thumb Wheel Tap (Unlocked)" },
      { id: "thumb_double", side: "right", label: "Thumb Wheel Double Tap" }
    ];

    function fmtTimer(sec) {
      if (sec < 60) return sec + " s";
      const m = Math.floor(sec / 60);
      const r = sec % 60;
      return r === 0 ? m + " min" : m + " min " + r + " s";
    }

    function escapeHtml(s) {
      return String(s)
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;");
    }

    function renderTopbar() {
      const titles = {
        devices: ["Devices", "2 devices"],
        mouse: ["< Devices   MX Master 3S", "Bolt Slot 3 - 65%"],
        keyboard: ["< Devices   MX Mechanical", "Bolt Slot 1 - 100% - German (ISO)"],
        ring: ["Actions Ring Studio 2.0", "Shared across all devices"],
        flow: ["Flow Studio 2.0", "2 computers paired over mTLS QUIC"],
        about: ["Settings > About", "FluentLogi 0.16.0-beta.1 -> 0.16.0-beta.2 ready"]
      };
      const [title, sub] = titles[state.route] || titles.devices;
      const updateBtnHtml =
        state.route === "devices" && state.showHeaderUpdate && state.updateAvailable
          ? `<button type="button" class="fl-ctrl-btn" data-act="goto-about">
               <span class="fl-dot green"></span>
               <span>${state.updateStaged ? "Restart to update (v0.16.0-beta.2)" : "Update available (v0.16.0-beta.2)"}</span>
             </button>`
          : "";

      const viewSwitchHtml =
        state.route === "devices"
          ? `<div class="fl-seg" role="group" aria-label="Device layout">
               <button type="button" class="${state.viewMode === "grid" ? "active" : ""}" data-act="view-grid">Grid</button>
               <button type="button" class="${state.viewMode === "list" ? "active" : ""}" data-act="view-list">List</button>
             </div>`
          : "";

      return `
        <div class="fl-topbar">
          <div class="fl-topbar-left">
            <span class="fl-topbar-title">${escapeHtml(title)}</span>
            <span class="fl-topbar-sub">${escapeHtml(sub)}</span>
          </div>
          <div class="fl-topbar-right">
            ${viewSwitchHtml}
            ${updateBtnHtml}
            <button type="button" class="fl-ctrl-btn primary" data-act="pair-toast">+ Add Device</button>
            <span class="fl-win-controls" aria-hidden="true" style="gap:16px;margin-left:10px;display:inline-flex;align-items:center;">
              <svg width="10" height="10" viewBox="0 0 10 10" stroke="currentColor" stroke-width="1.2"><line x1="1" y1="5" x2="9" y2="5"/></svg>
              <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.2"><rect x="1.5" y="1.5" width="7" height="7" rx="1"/></svg>
              <svg width="10" height="10" viewBox="0 0 10 10" stroke="currentColor" stroke-width="1.2"><line x1="1.5" y1="1.5" x2="8.5" y2="8.5"/><line x1="8.5" y1="1.5" x2="1.5" y2="8.5"/></svg>
            </span>
          </div>
        </div>`;
    }

    function renderDevicesBody() {
      return `
        <div class="fl-gallery ${state.viewMode === "list" ? "list-mode" : ""}">
          <div class="fl-dev-card" data-route="keyboard">
            <div class="fl-dev-top">
              <span class="fl-slot-pill"><span class="fl-dot green"></span>Slot 1 (Bolt)</span>
              <span>100% Battery</span>
            </div>
            <div class="fl-dev-photo">
              <img src="${ASSET_PREFIX}devices/mx-mechanical.png" alt="Logitech MX Mechanical">
            </div>
            <div class="fl-dev-foot">
              <span class="fl-dev-name">MX Mechanical</span>
              <span class="fl-kind-tag">Keyboard</span>
            </div>
          </div>
          <div class="fl-dev-card" data-route="mouse">
            <div class="fl-dev-top">
              <span class="fl-slot-pill"><span class="fl-dot green"></span>Slot 3 (Bolt)</span>
              <span>65% Battery</span>
            </div>
            <div class="fl-dev-photo">
              <img src="${ASSET_PREFIX}devices/mx-master-3s.png" alt="Logitech MX Master 3S">
            </div>
            <div class="fl-dev-foot">
              <span class="fl-dev-name">MX Master 3S</span>
              <span class="fl-kind-tag">Mouse</span>
            </div>
          </div>
        </div>`;
    }

    function renderMouseBody() {
      const subrail = `
        <div class="fl-subrail">
          <button type="button" class="fl-nav-btn ${state.mouseTab === "buttons" ? "active" : ""}" data-mtab="buttons">Buttons</button>
          <button type="button" class="fl-nav-btn ${state.mouseTab === "pointer" ? "active" : ""}" data-mtab="pointer">Pointer & Scroll</button>
          <button type="button" class="fl-nav-btn ${state.mouseTab === "telemetry" ? "active" : ""}" data-mtab="telemetry">Device & Stats</button>
        </div>`;

      if (state.mouseTab === "pointer") {
        const lines = Array.from({ length: 14 }, (_, i) =>
          `<div class="scroll-line-item">Line ${i + 1}: Document viewport row ${i + 1}</div>`
        ).join("");
        return `
          <div class="fl-workspace">
            ${subrail}
            <div class="fl-stage">
              <div class="fl-stage-toolbar">
                <div><strong>Sensor DPI: ${state.dpi} DPI</strong> <span class="fl-topbar-sub">(200 - 8,000 DPI in 50 DPI steps)</span></div>
                <button type="button" class="fl-ctrl-btn ${state.freeSpin ? "active" : ""}" data-act="toggle-freespin">
                  MagSpeed: ${state.freeSpin ? "Free spin" : "Ratchet"}
                </button>
              </div>
              <input type="range" min="200" max="8000" step="50" value="${state.dpi}" id="demo-dpi-slider" aria-label="Mouse DPI">
              <div style="display:flex;justify-content:space-between;align-items:center;margin-top:4px;">
                <strong>Interactive smooth scrolling sandbox (scroll wheel over cards below)</strong>
                <button type="button" class="fl-ctrl-btn ${state.smoothScroll ? "active" : ""}" data-act="toggle-smooth">
                  Smooth wheel: ${state.smoothScroll ? "Selective (On)" : "Off"}
                </button>
              </div>
              <div class="scroll-arena" id="demo-scroll-arena">
                <div class="scroll-lane">
                  <div class="scroll-lane-head"><span>Standard Windows 120-delta</span><span style="color:#9a9a9a;">Stepped notches</span></div>
                  <div class="scroll-track" id="track-stepped" style="transform:translateY(${state.steppedOffset}px)">${lines}</div>
                </div>
                <div class="scroll-lane" style="border-color:rgba(96,205,255,0.4);">
                  <div class="scroll-lane-head"><span style="color:#60cdff;">FluentLogi DwmFlush VSync</span><span style="color:#2ecc71;">Sub-pixel glide</span></div>
                  <div class="scroll-track" id="track-smooth" style="transform:translateY(${state.smoothOffset}px);transition:transform 0.24s cubic-bezier(0.18,0.88,0.32,1);">${lines}</div>
                </div>
              </div>
            </div>
            <div class="fl-inspector">
              <div class="fl-insp-title">Selective smooth scrolling</div>
              <div class="fl-insp-sub">Four-tier per-app gate: browsers and editors glide at monitor VSync (60-240 Hz), while games keep crisp 120-delta weapon notches.</div>
              <button type="button" class="action-option" data-act="nudge-scroll">Simulate wheel spin</button>
              <div class="fl-divider"></div>
              <div class="fl-insp-sub">Active profile target: <strong>Window under pointer</strong></div>
              <div class="fl-insp-sub">Global hotkey: <code>Ctrl + Alt + S</code></div>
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
                <strong>On-chip hardware odometer (HID++ 0x2250 / 0x2251 - zero OS CPU hook)</strong>
                <div class="fl-seg">
                  <button type="button" class="${state.telemetryScope === "lifetime" ? "active" : ""}" data-tscope="lifetime">Lifetime</button>
                  <button type="button" class="${state.telemetryScope === "session" ? "active" : ""}" data-tscope="session">This session</button>
                </div>
              </div>
              <div class="hero-metrics">
                <div class="metric-box" style="background:#2b2b2b;border-color:rgba(255,255,255,0.1);">
                  <div class="metric-val" style="color:#60cdff;">${(state.meters * mult).toFixed(1)} m</div>
                  <div class="metric-lbl">Optical sensor travel</div>
                </div>
                <div class="metric-box" style="background:#2b2b2b;border-color:rgba(255,255,255,0.1);">
                  <div class="metric-val" style="color:#2ecc71;">${Math.round(state.wheelRevs * mult).toLocaleString()} rev</div>
                  <div class="metric-lbl">MagSpeed revolutions (${(state.wheelRevs * mult * 0.0754).toFixed(1)} m)</div>
                </div>
                <div class="metric-box" style="background:#2b2b2b;border-color:rgba(255,255,255,0.1);">
                  <div class="metric-val" style="color:#ffffff;">${Math.round(state.leftClicks * mult).toLocaleString()}</div>
                  <div class="metric-lbl">Left microswitch clicks</div>
                </div>
              </div>
              <div style="background:#2b2b2b;border:1px solid rgba(255,255,255,0.08);border-radius:6px;padding:12px;">
                <div style="font-weight:600;margin-bottom:6px;">Capacitive Thumb Wheel Tap counter: ${Math.round(state.thumbTaps * mult)} taps</div>
                <div class="fl-insp-sub">Read directly from the mouse microcontroller registers locally on your PC. Zero cloud sync, zero background mouse movement hook.</div>
              </div>
            </div>
            <div class="fl-inspector">
              <div class="fl-insp-title">Hardware safety net</div>
              <div class="fl-insp-sub">Protocol write firewall blocks DFU and permanent EEPROM diversion flags.</div>
              <button type="button" class="fl-ctrl-btn primary" data-act="sim-telemetry">Simulate clicks & movement</button>
            </div>
          </div>`;
      }

      const map = state.mouseBindings[state.layer];
      const leftCards = MOUSE_BUTTON_META.filter((b) => b.side === "left")
        .map(
          (b) => `
          <button type="button" class="callout-card ${state.selectedMouseBtn === b.id ? "selected" : ""}" data-mbtn="${b.id}">
            <div class="callout-lbl"><span>${escapeHtml(b.label)}</span><span>&gt;</span></div>
            <div class="callout-act">${escapeHtml(map[b.id])}</div>
          </button>`
        )
        .join("");
      const rightCards = MOUSE_BUTTON_META.filter((b) => b.side === "right")
        .map(
          (b) => `
          <button type="button" class="callout-card ${state.selectedMouseBtn === b.id ? "selected" : ""}" data-mbtn="${b.id}">
            <div class="callout-lbl"><span>${escapeHtml(b.label)}</span><span>&gt;</span></div>
            <div class="callout-act">${escapeHtml(map[b.id])}</div>
          </button>`
        )
        .join("");

      const selectedMeta = MOUSE_BUTTON_META.find((b) => b.id === state.selectedMouseBtn) || MOUSE_BUTTON_META[0];
      const currentAct = map[selectedMeta.id];
      const optionsHtml = ACTION_CATALOG.map(
        (act) => `
        <button type="button" class="action-option ${currentAct === act ? "active" : ""}" data-assign="${escapeHtml(act)}">
          <span>${escapeHtml(act)}</span>
          ${currentAct === act ? "<span>Active</span>" : ""}
        </button>`
      ).join("");

      return `
        <div class="fl-workspace">
          ${subrail}
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <div style="display:flex;align-items:center;gap:8px;">
                <span class="fl-insp-sub">Secondary layer:</span>
                <div class="fl-seg">
                  <button type="button" class="${state.layer === "normal" ? "active" : ""}" data-layer="normal">Normal</button>
                  <button type="button" class="${state.layer === "mxshift" ? "active" : ""}" data-layer="mxshift">MX-Shift (Fn)</button>
                </div>
              </div>
              <button type="button" class="fl-ctrl-btn" data-act="reset-mouse">Reset factory defaults</button>
            </div>
            <div class="mouse-canvas">
              <div class="callout-stack">${leftCards}</div>
              <div class="mouse-photo-wrap">
                <img src="${ASSET_PREFIX}devices/mx-master-3s.png" alt="MX Master 3S hardware stage">
              </div>
              <div class="callout-stack">${rightCards}</div>
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">${escapeHtml(selectedMeta.label)}</div>
            <div class="fl-insp-sub">Click any action below to rebind live on the ${state.layer === "mxshift" ? "MX-Shift (DuoLink Fn)" : "Normal"} layer:</div>
            ${optionsHtml}
          </div>
        </div>`;
    }

    function renderKeyboardBody() {
      const subrail = `
        <div class="fl-subrail">
          <button type="button" class="fl-nav-btn ${state.kbTab === "keys" ? "active" : ""}" data-ktab="keys">Keys</button>
          <button type="button" class="fl-nav-btn ${state.kbTab === "backlight" ? "active" : ""}" data-ktab="backlight">Backlight & ALS</button>
        </div>`;

      if (state.kbTab === "backlight") {
        const effects = ["Static", "Breathing", "Contrast", "Reaction", "Random", "Waves"];
        const effBtns = effects
          .map(
            (e) =>
              `<button type="button" class="fl-ctrl-btn ${state.backlightEffect === e ? "active" : ""}" data-eff="${e}">${e}</button>`
          )
          .join("");
        return `
          <div class="fl-workspace">
            ${subrail}
            <div class="fl-stage">
              <div class="fl-stage-toolbar">
                <strong>Sensor-gated backlighting and independent proximity timers (HID++ 0x1982 v3)</strong>
                <button type="button" class="fl-ctrl-btn ${state.wowWave ? "active" : ""}" data-act="toggle-wow">
                  Power-on wave (WOW): ${state.wowWave ? "On" : "Off"}
                </button>
              </div>
              <div style="display:flex;flex-wrap:wrap;gap:6px;">${effBtns}</div>
              <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:10px;margin-top:4px;">
                <div class="callout-card">
                  <div class="callout-lbl">Hands away timer</div>
                  <div class="callout-act">${fmtTimer(state.handsOutSec)}</div>
                  <input type="range" min="5" max="300" step="5" value="${state.handsOutSec}" data-timer="handsOutSec" style="width:100%;margin-top:6px;">
                </div>
                <div class="callout-card">
                  <div class="callout-lbl">Hands near (idle) timer</div>
                  <div class="callout-act">${fmtTimer(state.handsInSec)}</div>
                  <input type="range" min="5" max="600" step="5" value="${state.handsInSec}" data-timer="handsInSec" style="width:100%;margin-top:6px;">
                </div>
                <div class="callout-card">
                  <div class="callout-lbl">USB plugged-in timer</div>
                  <div class="callout-act">${fmtTimer(state.usbSec)}</div>
                  <input type="range" min="15" max="1800" step="15" value="${state.usbSec}" data-timer="usbSec" style="width:100%;margin-top:6px;">
                </div>
              </div>
              <div class="kb-photo-box glow-on" style="text-align:center;">
                <img src="${ASSET_PREFIX}devices/mx-mechanical.png" alt="MX Mechanical lighting preview" style="margin:0 auto;">
              </div>
            </div>
            <div class="fl-inspector">
              <div class="fl-insp-title">Ambient light sensor (ALS)</div>
              <div class="fl-insp-sub">Status: <strong style="color:#2ecc71;">Active (Indoor 180 lux)</strong>. In bright daylight, ALS automatically turns off LEDs to save battery without losing your manual level.</div>
              <div class="fl-divider"></div>
              <div class="fl-insp-title">Physical layout (0x4540)</div>
              <div class="fl-insp-sub">Read-only factory layout detected: <strong>German (ISO)</strong></div>
            </div>
          </div>`;
      }

      const topKeys = ["Brightness Down", "Brightness Up", "Dictation", "Emoji", "Screen Capture", "Mic Mute", "Calculator", "Lock"];
      const extKeys = ["Caps Lock", "Tab", "Delete", "Left Shift", "Left Ctrl"];

      const topHtml = topKeys
        .map(
          (k) =>
            `<button type="button" class="kb-chip ${state.selectedKey === k ? "selected" : ""}" data-kbtn="${escapeHtml(k)}">${escapeHtml(k)}</button>`
        )
        .join("");
      const extHtml = state.extendedKeys
        ? `<div class="kb-band">${extKeys
            .map(
              (k) =>
                `<button type="button" class="kb-chip unlocked ${state.selectedKey === k ? "selected" : ""}" data-kbtn="${escapeHtml(k)}">+ ${escapeHtml(k)}</button>`
            )
            .join("")}</div>`
        : "";

      const curKeyAct = state.keyBindings[state.selectedKey] || "Native function";
      const keyOpts = [
        "MX-Shift (Cross-device)",
        "Screenshot (Win + Shift + S)",
        "Toggle Microphone Mute",
        "Emoji Picker",
        "Open Calculator",
        "Native Tab (Tap) / App Switcher (Hold)",
        "Open Actions Ring",
        "Lock Screen"
      ]
        .map(
          (act) => `
          <button type="button" class="action-option ${curKeyAct === act ? "active" : ""}" data-kassign="${escapeHtml(act)}">
            <span>${escapeHtml(act)}</span>
          </button>`
        )
        .join("");

      return `
        <div class="fl-workspace">
          ${subrail}
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <strong>36 programmable HID++ 0x1b04 keys (German ISO)</strong>
              <button type="button" class="fl-ctrl-btn ${state.extendedKeys ? "active" : ""}" data-act="toggle-extkeys">
                Extended keys (+13 unlocked): ${state.extendedKeys ? "On" : "Off"}
              </button>
            </div>
            <div class="kb-stage-wrap">
              <div class="kb-band">${topHtml}</div>
              <div class="kb-photo-box glow-on">
                <img src="${ASSET_PREFIX}devices/mx-mechanical.png" alt="Logitech MX Mechanical">
              </div>
              ${extHtml}
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">${escapeHtml(state.selectedKey)}</div>
            <div class="fl-insp-sub">Assigned: <strong style="color:#60cdff;">${escapeHtml(curKeyAct)}</strong></div>
            ${keyOpts}
          </div>
        </div>`;
    }

    function renderRingBody() {
      const mainSlots = [
        { label: "Volume", val: state.ringVolume + "%", wheel: "vol" },
        { label: "Brightness", val: state.ringBrightness + "%", wheel: "bri" },
        { label: "Mouse DPI", val: state.dpi + "", wheel: "dpi" },
        { label: "Creative Ring >", val: "Folder", folder: "creative" },
        { label: "Screenshot", val: "Win+Shift+S" },
        { label: "Mic Mute", val: "Live" },
        { label: "Smooth Scroll", val: state.smoothScroll ? "On" : "Off" },
        { label: "Flow Switch", val: "2 PCs" }
      ];
      const creativeSlots = [
        { label: "Brush Size", val: state.ringBrush + " px", wheel: "brush" },
        { label: "Pan (Space)", val: "2D Hand" },
        { label: "Undo", val: "Ctrl+Z" },
        { label: "Redo", val: "Ctrl+Y" },
        { label: "Zoom In", val: "Ctrl+Wheel" },
        { label: "Zoom Reset", val: "Ctrl+0" },
        { label: "Export PNG", val: "Macro" },
        { label: "< Main Ring", val: "Back", folder: "main" }
      ];
      const slots = state.ringFolder === "creative" ? creativeSlots : mainSlots;
      const radius = 114;
      const bubbles = slots
        .map((slot, idx) => {
          const angle = (idx / 8) * Math.PI * 2 - Math.PI / 2;
          const x = Math.round(160 + Math.cos(angle) * radius);
          const y = Math.round(160 + Math.sin(angle) * radius);
          return `
            <button type="button"
              class="ring-bubble ${state.selectedRingSlot === idx ? "selected" : ""}"
              style="left:${x}px;top:${y}px;"
              data-rslot="${idx}"
              data-rwheel="${slot.wheel || ""}"
              data-rfolder="${slot.folder || ""}">
              <strong>${escapeHtml(slot.label)}</strong>
              <span class="ring-val">${escapeHtml(slot.val)}</span>
            </button>`;
        })
        .join("");

      const activeSlot = slots[state.selectedRingSlot] || slots[0];
      return `
        <div class="fl-workspace" style="grid-template-columns:1fr 290px;">
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <strong>Active ring: ${state.ringFolder === "creative" ? "Sub-ring: Creative Design" : "Default Shared Main Ring"}</strong>
              <span class="fl-insp-sub">Tip: Scroll mouse wheel over Volume, Brightness, DPI, or Brush Size bubbles!</span>
            </div>
            <div class="ring-stage" id="demo-ring-stage">
              ${bubbles}
              <button type="button" class="ring-center-btn" data-rfolder="main">
                ${state.ringFolder === "creative" ? "Back" : "1 - 8"}
              </button>
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">Slot #${state.selectedRingSlot + 1}: ${escapeHtml(activeSlot.label)}</div>
            <div class="fl-insp-sub">Open anywhere via global Windows shortcut or mouse trigger. Hover and turn your mouse wheel for two-way analog scrubbing without closing the ring.</div>
            <button type="button" class="fl-ctrl-btn" data-rfolder="${state.ringFolder === "creative" ? "main" : "creative"}">
              ${state.ringFolder === "creative" ? "Return to Main Ring" : "Open Creative Sub-ring"}
            </button>
          </div>
        </div>`;
    }

    function renderFlowBody() {
      return `
        <div class="fl-workspace" style="grid-template-columns:1fr 290px;">
          <div class="fl-stage">
            <div class="fl-stage-toolbar">
              <strong>Flow 2.0 Virtual Desk - Active focus: <span style="color:#60cdff;">${escapeHtml(state.flowActiveHost)}</span></strong>
              <button type="button" class="fl-ctrl-btn primary" data-act="flow-hop">Simulate screen-edge crossing</button>
            </div>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;align-items:center;background:#1b1b1b;border:1px solid rgba(255,255,255,0.08);border-radius:8px;padding:22px;min-height:290px;">
              <div style="background:#2c2c2c;border:2px solid ${state.flowActiveHost === "Workstation PC" ? "#60cdff" : "rgba(255,255,255,0.12)"};border-right:${state.flowEdgeFlash && state.flowActiveHost === "Laptop PC" ? "4px solid #60cdff" : ""};border-radius:6px;padding:18px;text-align:center;">
                <strong>Workstation PC (27" 4K)</strong>
                <div class="fl-insp-sub" style="margin-top:6px;">Easy-Switch Slot 1 - QUIC mTLS Ready</div>
                <div class="fl-insp-sub">Corner dead-zones: ${state.flowCornerGuard ? "32 px protected" : "Off"}</div>
              </div>
              <div style="background:#2c2c2c;border:2px solid ${state.flowActiveHost === "Laptop PC" ? "#60cdff" : "rgba(255,255,255,0.12)"};border-left:${state.flowEdgeFlash && state.flowActiveHost === "Laptop PC" ? "4px solid #60cdff" : ""};border-radius:6px;padding:18px;text-align:center;">
                <strong>Laptop PC (16" HiDPI)</strong>
                <div class="fl-insp-sub" style="margin-top:6px;">Easy-Switch Slot 2 - Software KVM ${state.flowKvm ? "On" : "Off"}</div>
                <div class="fl-insp-sub">Streaming file clipboard up to 4 GiB</div>
              </div>
            </div>
          </div>
          <div class="fl-inspector">
            <div class="fl-insp-title">Edge guards and KVM</div>
            <button type="button" class="action-option ${state.flowCornerGuard ? "active" : ""}" data-act="toggle-corner">
              <span>Corner dead-zones (protect X / Start)</span><span>${state.flowCornerGuard ? "On" : "Off"}</span>
            </button>
            <button type="button" class="action-option ${state.flowEdgeFlash ? "active" : ""}" data-act="toggle-edgeflash">
              <span>3 px accent border highlight</span><span>${state.flowEdgeFlash ? "On" : "Off"}</span>
            </button>
            <button type="button" class="action-option ${state.flowKvm ? "active" : ""}" data-act="toggle-kvm">
              <span>Encrypted QUIC Software KVM</span><span>${state.flowKvm ? "On" : "Off"}</span>
            </button>
          </div>
        </div>`;
    }

    function renderAboutBody() {
      return `
        <div class="fl-stage" style="max-width:760px;">
          <div class="callout-card" style="display:flex;align-items:center;justify-content:space-between;padding:14px 16px;cursor:default;">
            <div style="display:flex;align-items:center;gap:12px;">
              <img src="${ASSET_PREFIX}fluentlogi-64.png" alt="FluentLogi" style="width:40px;height:40px;border-radius:8px;" onerror="this.src='${ASSET_PREFIX}fluentlogi-512.png'">
              <div>
                <div style="font-weight:600;font-size:0.95rem;">FluentLogi 0.16.0-beta.1 <span class="dl-ver">${state.updateStaged ? "v0.16.0-beta.2 staged" : "v0.16.0-beta.2 available"}</span></div>
                <div class="fl-insp-sub">Ed25519 minisign verified - Portable ZIP & per-user MSI strictly separated</div>
              </div>
            </div>
            <button type="button" class="fl-ctrl-btn primary" data-act="stage-update">
              ${state.updateStaged ? "Ready on restart" : "Download & stage v0.16.0-beta.2"}
            </button>
          </div>

          <div class="callout-card" style="cursor:default;padding:12px 16px;display:flex;flex-direction:column;gap:10px;">
            <div style="display:flex;justify-content:space-between;align-items:center;">
              <div><strong>Update channel</strong><div class="fl-insp-sub">Switch live with instant CDN cache-busting</div></div>
              <div class="fl-seg">
                <button type="button" class="${state.updateChannel === "stable" ? "active" : ""}" data-uchan="stable">Stable</button>
                <button type="button" class="${state.updateChannel === "beta" ? "active" : ""}" data-uchan="beta">Beta</button>
              </div>
            </div>
            <div style="display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px;">
              <div><strong>Update check interval</strong><div class="fl-insp-sub">Checks quietly in the background while running in the system tray</div></div>
              <div class="fl-seg">
                ${["On startup", "Every 6 hours", "Every 12 hours", "Daily"]
                  .map(
                    (iv) =>
                      `<button type="button" class="${state.updateInterval === iv ? "active" : ""}" data-uiv="${iv}">${iv}</button>`
                  )
                  .join("")}
              </div>
            </div>
            <div class="fl-divider"></div>
            <button type="button" class="action-option ${state.showHeaderUpdate ? "active" : ""}" data-act="toggle-hdr-upd">
              <span>Show update button in Devices header & Settings dot</span><span>${state.showHeaderUpdate ? "On" : "Off"}</span>
            </button>
            <button type="button" class="action-option ${state.showTrayBadge ? "active" : ""}" data-act="toggle-tray-badge">
              <span>Show subtle green dot on Windows system tray icon (see taskbar below!)</span><span>${state.showTrayBadge ? "On" : "Off"}</span>
            </button>
            <button type="button" class="action-option ${state.showTrayMenuUpdate ? "active" : ""}" data-act="toggle-tray-item">
              <span>Show one-click Install update action in tray context menu</span><span>${state.showTrayMenuUpdate ? "On" : "Off"}</span>
            </button>
          </div>
        </div>`;
    }

    function render() {
      const settingsDot =
        state.showHeaderUpdate && state.updateAvailable ? `<span class="fl-dot green"></span>` : "";

      let bodyHtml = "";
      if (state.route === "devices") bodyHtml = renderDevicesBody();
      else if (state.route === "mouse") bodyHtml = renderMouseBody();
      else if (state.route === "keyboard") bodyHtml = renderKeyboardBody();
      else if (state.route === "ring") bodyHtml = renderRingBody();
      else if (state.route === "flow") bodyHtml = renderFlowBody();
      else bodyHtml = renderAboutBody();

      const trayBadgeHtml =
        state.showTrayBadge && state.updateAvailable ? `<span class="tray-green-badge"></span>` : "";
      const trayInstallHtml =
        state.showTrayMenuUpdate && state.updateAvailable
          ? `<button type="button" class="tray-item" data-act="tray-install">
               <span>Install update v0.16.0-beta.2</span>
               <span class="tray-item-badge">Update</span>
             </button>
             <div class="fl-divider"></div>`
          : "";

      host.innerHTML = `
        <div class="fl-window">
          <aside class="fl-rail">
            <div class="fl-rail-brand">
              <img src="${ASSET_PREFIX}fluentlogi-32.png" alt="" onerror="this.src='${ASSET_PREFIX}fluentlogi-512.png'">
              <span>FluentLogi</span>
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
            <button type="button" class="fl-nav-btn ${state.route === "flow" ? "active" : ""}" data-route="flow">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><path d="M3 5h9l-2-2M13 11H4l2 2"/></svg>
                <span>Flow</span>
              </span>
              <span class="fl-dot green"></span>
            </button>
            <div class="fl-rail-spacer"></div>
            <div class="fl-divider"></div>
            <button type="button" class="fl-nav-btn ${state.route === "about" ? "active" : ""}" data-route="about">
              <span class="fl-nav-left">
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><circle cx="8" cy="8" r="2.3"/><path d="M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1"/></svg>
                <span>Settings &amp; About</span>
              </span>
              ${settingsDot}
            </button>
          </aside>
          <div class="fl-main">
            ${renderTopbar()}
            <div class="fl-body">${bodyHtml}</div>
          </div>
        </div>

        <div class="win11-taskbar hide-in-shot">
          <span>Simulated Windows 11 notification area - click the FluentLogi tray icon on the right to inspect the passive update dot and Fluent 2 flyout:</span>
          <div class="tray-cluster">
            <span>ENG</span>
            <button type="button" class="tray-icon-btn" data-act="toggle-tray" title="FluentLogi - MX Mechanical (100%), MX Master 3S (65%)${state.showTrayBadge && state.updateAvailable ? " - Update available: v0.16.0-beta.2" : ""}">
              <img src="${ASSET_PREFIX}tray-white.png" alt="FluentLogi tray icon">
              ${trayBadgeHtml}
            </button>
            <span>12:35</span>
          </div>
          <div class="tray-flyout" ${state.trayOpen ? "" : "hidden"}>
            ${trayInstallHtml}
            <button type="button" class="tray-item" data-route="keyboard"><span>MX Mechanical</span><span style="color:#9a9a9a;">100%</span></button>
            <button type="button" class="tray-item" data-route="mouse"><span>MX Master 3S</span><span style="color:#9a9a9a;">${state.dpi} DPI</span></button>
            <div class="fl-divider"></div>
            <button type="button" class="tray-item" data-act="toggle-smooth"><span>Smooth scrolling</span><span style="color:#60cdff;">${state.smoothScroll ? "On" : "Off"}</span></button>
            <button type="button" class="tray-item" data-route="ring"><span>Show Actions Ring</span></button>
            <button type="button" class="tray-item" data-route="about"><span>Settings</span></button>
          </div>
        </div>`;

      bindDemoEvents();
    }

    function bindDemoEvents() {
      host.querySelectorAll("[data-route]").forEach((el) => {
        el.addEventListener("click", () => {
          state.route = el.getAttribute("data-route");
          state.trayOpen = false;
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
      host.querySelectorAll("[data-layer]").forEach((el) => {
        el.addEventListener("click", () => {
          state.layer = el.getAttribute("data-layer");
          render();
        });
      });
      host.querySelectorAll("[data-mbtn]").forEach((el) => {
        el.addEventListener("click", () => {
          state.selectedMouseBtn = el.getAttribute("data-mbtn");
          render();
        });
      });
      host.querySelectorAll("[data-assign]").forEach((el) => {
        el.addEventListener("click", () => {
          state.mouseBindings[state.layer][state.selectedMouseBtn] = el.getAttribute("data-assign");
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
          state.keyBindings[state.selectedKey] = el.getAttribute("data-kassign");
          render();
        });
      });
      host.querySelectorAll("[data-eff]").forEach((el) => {
        el.addEventListener("click", () => {
          state.backlightEffect = el.getAttribute("data-eff");
          render();
        });
      });
      host.querySelectorAll("[data-tscope]").forEach((el) => {
        el.addEventListener("click", () => {
          state.telemetryScope = el.getAttribute("data-tscope");
          render();
        });
      });
      host.querySelectorAll("[data-uchan]").forEach((el) => {
        el.addEventListener("click", () => {
          state.updateChannel = el.getAttribute("data-uchan");
          render();
        });
      });
      host.querySelectorAll("[data-uiv]").forEach((el) => {
        el.addEventListener("click", () => {
          state.updateInterval = el.getAttribute("data-uiv");
          render();
        });
      });
      host.querySelectorAll("[data-timer]").forEach((el) => {
        el.addEventListener("input", () => {
          state[el.getAttribute("data-timer")] = Number(el.value);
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

      const scrollArena = host.querySelector("#demo-scroll-arena");
      if (scrollArena) {
        scrollArena.addEventListener(
          "wheel",
          (ev) => {
            ev.preventDefault();
            const dir = ev.deltaY > 0 ? -1 : 1;
            state.steppedOffset = Math.max(-180, Math.min(0, state.steppedOffset + dir * 36));
            state.smoothOffset = Math.max(-180, Math.min(0, state.smoothOffset + (state.smoothScroll ? dir * 36 : dir * 36)));
            const st = host.querySelector("#track-stepped");
            const sm = host.querySelector("#track-smooth");
            if (st) st.style.transform = `translateY(${state.steppedOffset}px)`;
            if (sm) {
              sm.style.transition = state.smoothScroll
                ? "transform 0.26s cubic-bezier(0.18,0.88,0.32,1)"
                : "none";
              sm.style.transform = `translateY(${state.smoothOffset}px)`;
            }
          },
          { passive: false }
        );
      }

      host.querySelectorAll("[data-rslot]").forEach((el) => {
        el.addEventListener("click", () => {
          const folder = el.getAttribute("data-rfolder");
          if (folder) {
            state.ringFolder = folder;
            state.selectedRingSlot = 0;
          } else {
            state.selectedRingSlot = Number(el.getAttribute("data-rslot"));
          }
          render();
        });
        el.addEventListener(
          "wheel",
          (ev) => {
            const target = el.getAttribute("data-rwheel");
            if (!target) return;
            ev.preventDefault();
            const step = ev.deltaY < 0 ? 1 : -1;
            state.selectedRingSlot = Number(el.getAttribute("data-rslot"));
            if (target === "vol") state.ringVolume = Math.max(0, Math.min(100, state.ringVolume + step * 4));
            if (target === "bri") state.ringBrightness = Math.max(0, Math.min(100, state.ringBrightness + step * 5));
            if (target === "dpi") state.dpi = Math.max(200, Math.min(8000, state.dpi + step * 100));
            if (target === "brush") state.ringBrush = Math.max(1, Math.min(200, state.ringBrush + step * 4));
            render();
          },
          { passive: false }
        );
      });

      host.querySelectorAll("[data-rfolder]").forEach((el) => {
        if (el.hasAttribute("data-rslot")) return;
        el.addEventListener("click", () => {
          const f = el.getAttribute("data-rfolder");
          if (f) {
            state.ringFolder = f;
            state.selectedRingSlot = 0;
            render();
          }
        });
      });

      host.querySelectorAll("[data-act]").forEach((el) => {
        el.addEventListener("click", () => {
          const act = el.getAttribute("data-act");
          if (act === "view-grid") state.viewMode = "grid";
          else if (act === "view-list") state.viewMode = "list";
          else if (act === "goto-about") state.route = "about";
          else if (act === "toggle-freespin") state.freeSpin = !state.freeSpin;
          else if (act === "toggle-smooth") state.smoothScroll = !state.smoothScroll;
          else if (act === "nudge-scroll") {
            const next = state.steppedOffset <= -140 ? 0 : state.steppedOffset - 48;
            state.steppedOffset = next;
            state.smoothOffset = next;
          } else if (act === "sim-telemetry") {
            state.meters += 3.7;
            state.wheelRevs += 45;
            state.leftClicks += 12;
            state.thumbTaps += 2;
          } else if (act === "reset-mouse") {
            state.mouseBindings.normal.thumb_tap = "Toggle Microphone Mute";
            state.mouseBindings.normal.gesture = "Screenshot (Win + Shift + S)";
          } else if (act === "toggle-extkeys") state.extendedKeys = !state.extendedKeys;
          else if (act === "toggle-wow") state.wowWave = !state.wowWave;
          else if (act === "flow-hop") {
            state.flowActiveHost = state.flowActiveHost === "Workstation PC" ? "Laptop PC" : "Workstation PC";
          } else if (act === "toggle-corner") state.flowCornerGuard = !state.flowCornerGuard;
          else if (act === "toggle-edgeflash") state.flowEdgeFlash = !state.flowEdgeFlash;
          else if (act === "toggle-kvm") state.flowKvm = !state.flowKvm;
          else if (act === "toggle-hdr-upd") state.showHeaderUpdate = !state.showHeaderUpdate;
          else if (act === "toggle-tray-badge") state.showTrayBadge = !state.showTrayBadge;
          else if (act === "toggle-tray-item") state.showTrayMenuUpdate = !state.showTrayMenuUpdate;
          else if (act === "stage-update") state.updateStaged = true;
          else if (act === "toggle-tray") state.trayOpen = !state.trayOpen;
          else if (act === "tray-install") {
            state.trayOpen = false;
            state.route = "about";
            state.updateStaged = true;
          } else if (act === "pair-toast") {
            state.route = "about";
          }
          render();
        });
      });
    }

    render();
  }

  // 4. Screenshot Lightbox
  function initScreenshotLightbox() {
    const cards = Array.from(document.querySelectorAll("[data-shot-src]"));
    const box = document.getElementById("shot-lightbox");
    if (!cards.length || !box) return;
    const img = document.getElementById("lightbox-img");
    const cap = document.getElementById("lightbox-cap");
    let idx = 0;

    function openAt(i) {
      idx = (i + cards.length) % cards.length;
      img.src = cards[idx].getAttribute("data-shot-src");
      cap.textContent = cards[idx].getAttribute("data-shot-title") || "";
      box.hidden = false;
    }

    cards.forEach((c, i) => c.addEventListener("click", () => openAt(i)));
    document.getElementById("lightbox-prev")?.addEventListener("click", () => openAt(idx - 1));
    document.getElementById("lightbox-next")?.addEventListener("click", () => openAt(idx + 1));
    document.getElementById("lightbox-close")?.addEventListener("click", () => (box.hidden = true));
    box.addEventListener("click", (ev) => {
      if (ev.target === box) box.hidden = true;
    });
    document.addEventListener("keydown", (ev) => {
      if (box.hidden) return;
      if (ev.key === "Escape") box.hidden = true;
      if (ev.key === "ArrowLeft") openAt(idx - 1);
      if (ev.key === "ArrowRight") openAt(idx + 1);
    });
  }

  // 5. Antigravity-Inspired Collapsible Changelog
  function initChangelog() {
    const timeline = document.getElementById("rn-timeline");
    if (!timeline || !Array.isArray(window.FLUENTLOGI_RELEASES)) return;

    let activeChannel = "all"; // all | beta | stable
    let activeCat = "all"; // all | features | improvements | fixes
    let query = "";
    let allExpanded = false;

    const searchInput = document.getElementById("rn-search-input");
    const clearBtn = document.getElementById("rn-search-clear");
    const toggleAllBtn = document.getElementById("rn-toggle-all");
    const toggleText = document.getElementById("rn-toggle-text");
    const statusBox = document.getElementById("rn-filter-status");
    const statusText = document.getElementById("rn-filter-status-text");
    const resetBtn = document.getElementById("rn-filter-reset");

    function esc(s) {
      return String(s)
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;");
    }

    function renderCategoryAccordion(title, items, forceOpen) {
      if (!items || !items.length) return "";
      const listItems = items.map((item) => `<li class="rn-item">${esc(item)}</li>`).join("");
      return `
        <details class="rn-accordion" ${forceOpen ? "open" : ""}>
          <summary class="rn-accordion-summary">
            <span class="rn-cat-title">${esc(title)}<span class="rn-count">(${items.length})</span></span>
            <svg class="rn-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
              <polyline points="6 9 12 15 18 9"></polyline>
            </svg>
          </summary>
          <ul class="rn-list">${listItems}</ul>
        </details>`;
    }

    function renderChangelog() {
      const q = query.trim().toLowerCase();
      const filtered = window.FLUENTLOGI_RELEASES.filter((rel) => {
        if (activeChannel !== "all" && rel.channel !== activeChannel) return false;
        if (activeCat === "features" && (!rel.features || !rel.features.length)) return false;
        if (activeCat === "improvements" && (!rel.improvements || !rel.improvements.length)) return false;
        if (activeCat === "fixes" && (!rel.fixes || !rel.fixes.length)) return false;
        if (!q) return true;
        const haystack = [
          rel.version,
          rel.headline,
          rel.summary,
          ...(rel.features || []),
          ...(rel.improvements || []),
          ...(rel.fixes || [])
        ]
          .join(" ")
          .toLowerCase();
        return haystack.includes(q);
      });

      const openAccordions = allExpanded || q.length > 0;
      if (!filtered.length) {
        timeline.innerHTML = `
          <div class="rn-card" style="text-align:center;color:var(--text-muted);">
            No releases matched your current filter. Try clearing the search or switching channels.
          </div>`;
      } else {
        timeline.innerHTML = filtered
          .map((rel) => {
            const targetVer = rel.supersededBy || rel.version;
            const tagUrl = `https://github.com/scorpion421/FluentLogi/releases/tag/v${encodeURIComponent(targetVer)}`;
            const footLabel = rel.supersededBy
              ? `Superseded for hardware safety - download signed v${esc(rel.supersededBy)} on GitHub ->`
              : "Technical release notes &amp; signed downloads on GitHub -&gt;";
            const badgeHtml = rel.badge
              ? `<span class="rn-latest-tag ${rel.channel === "stable" ? "stable" : ""}">${esc(rel.badge)}</span>`
              : `<span class="rn-latest-tag ${rel.channel === "stable" ? "stable" : ""}" style="opacity:0.75;">${rel.channel === "beta" ? "Beta" : "Stable"}</span>`;

            const showFeat = activeCat === "all" || activeCat === "features";
            const showImp = activeCat === "all" || activeCat === "improvements";
            const showFix = activeCat === "all" || activeCat === "fixes";

            return `
              <article class="rn-row" id="rel-${esc(rel.version)}">
                <div class="rn-version-col">
                  <div class="rn-version-row">
                    <a class="rn-version-tag" href="${tagUrl}" target="_blank" rel="noopener">v${esc(rel.version)}</a>
                    ${badgeHtml}
                  </div>
                  <time class="rn-date-text">${esc(rel.date)}</time>
                </div>
                <div class="rn-card">
                  <h3 class="rn-headline">${esc(rel.headline)}</h3>
                  <p class="rn-summary">${esc(rel.summary)}</p>
                  <div class="rn-categories">
                    ${showFeat ? renderCategoryAccordion("New features", rel.features, openAccordions) : ""}
                    ${showImp ? renderCategoryAccordion("Improvements", rel.improvements, openAccordions) : ""}
                    ${showFix ? renderCategoryAccordion("Fixes", rel.fixes, openAccordions) : ""}
                  </div>
                  <div class="rn-card-foot">
                    <a class="rn-tech-link" href="${tagUrl}" target="_blank" rel="noopener">
                      ${footLabel}
                    </a>
                  </div>
                </div>
              </article>`;
          })
          .join("");
      }

      const isFiltered = activeChannel !== "all" || activeCat !== "all" || q.length > 0;
      if (statusBox && statusText) {
        statusBox.hidden = !isFiltered;
        statusText.textContent = `Showing ${filtered.length} of ${window.FLUENTLOGI_RELEASES.length} releases`;
      }
      if (clearBtn) clearBtn.hidden = q.length === 0;
    }

    document.querySelectorAll("[data-rn-channel]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeChannel = btn.getAttribute("data-rn-channel");
        document.querySelectorAll("[data-rn-channel]").forEach((b) => b.classList.toggle("active", b === btn));
        renderChangelog();
      });
    });

    document.querySelectorAll("[data-rn-cat]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeCat = btn.getAttribute("data-rn-cat");
        document.querySelectorAll("[data-rn-cat]").forEach((b) => b.classList.toggle("active", b === btn));
        renderChangelog();
      });
    });

    if (searchInput) {
      searchInput.addEventListener("input", () => {
        query = searchInput.value;
        renderChangelog();
      });
      document.addEventListener("keydown", (ev) => {
        if (ev.key === "/" && document.activeElement !== searchInput && !["INPUT", "TEXTAREA"].includes(document.activeElement?.tagName)) {
          ev.preventDefault();
          searchInput.focus();
        }
      });
    }

    clearBtn?.addEventListener("click", () => {
      query = "";
      if (searchInput) searchInput.value = "";
      renderChangelog();
    });

    resetBtn?.addEventListener("click", () => {
      activeChannel = "all";
      activeCat = "all";
      query = "";
      if (searchInput) searchInput.value = "";
      document.querySelectorAll("[data-rn-channel]").forEach((b) => b.classList.toggle("active", b.getAttribute("data-rn-channel") === "all"));
      document.querySelectorAll("[data-rn-cat]").forEach((b) => b.classList.toggle("active", b.getAttribute("data-rn-cat") === "all"));
      renderChangelog();
    });

    toggleAllBtn?.addEventListener("click", () => {
      allExpanded = !allExpanded;
      if (toggleText) toggleText.textContent = allExpanded ? "Collapse all" : "Expand all";
      timeline.querySelectorAll("details.rn-accordion").forEach((d) => {
        d.open = allExpanded;
      });
    });

    renderChangelog();
  }

  // 6. Headless Studio Screenshot Mode (?shot=devices|mouse|keyboard|ring|flow|about)
  function applyShotQueryMode() {
    const params = new URLSearchParams(window.location.search);
    const shot = params.get("shot");
    if (!shot || !window.__setDemoState) return;
    document.body.classList.add("shot-mode");
    if (shot === "devices") window.__setDemoState({ route: "devices" });
    else if (shot === "mouse") window.__setDemoState({ route: "mouse", mouseTab: "buttons", selectedMouseBtn: "thumb_tap" });
    else if (shot === "keyboard") window.__setDemoState({ route: "keyboard", kbTab: "keys", extendedKeys: true, selectedKey: "Caps Lock" });
    else if (shot === "ring") window.__setDemoState({ route: "ring", ringFolder: "main", selectedRingSlot: 0 });
    else if (shot === "flow") window.__setDemoState({ route: "flow" });
    else if (shot === "about") window.__setDemoState({ route: "about" });
  }
})();
