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
    if (typeof window.initFluentLogiDemo === "function") {
      window.initFluentLogiDemo();
    }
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
