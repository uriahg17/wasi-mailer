/* mail-gol Progressive Client Runtime (CSP-safe, zero dependencies) */
(function () {
  "use strict";

  const root = document.documentElement;
  const body = document.body;
  const activeMailboxId = body.dataset.mailboxId || "";
  const activeMailboxAddr = body.dataset.mailboxAddress || "All Mailboxes";

  /* 1. Theme & Density Persistence */
  function applyTheme(mode) {
    if (mode === "light" || mode === "dark") {
      root.setAttribute("data-theme", mode);
    } else {
      root.removeAttribute("data-theme");
    }
    localStorage.setItem("mail_gol_theme", mode);
    document.querySelectorAll("[data-set-theme]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.setTheme === mode);
    });
  }
  function applyDensity(d) {
    if (d === "compact") root.setAttribute("data-density", "compact");
    else root.removeAttribute("data-density");
    localStorage.setItem("mail_gol_density", d);
    document.querySelectorAll("[data-set-density]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.setDensity === d);
    });
  }
  applyTheme(localStorage.getItem("mail_gol_theme") || "system");
  applyDensity(localStorage.getItem("mail_gol_density") || "comfortable");
  document.addEventListener("click", (e) => {
    const tBtn = e.target.closest("[data-set-theme]");
    if (tBtn) applyTheme(tBtn.dataset.setTheme);
    const dBtn = e.target.closest("[data-set-density]");
    if (dBtn) applyDensity(dBtn.dataset.setDensity);
  });

  /* 2. Human-Readable Timestamps & File Sizes */
  function formatTime(unix) {
    const d = new Date(Number(unix) * 1000);
    if (Number.isNaN(d.getTime())) return "";
    const now = new Date();
    const sameDay = d.toDateString() === now.toDateString();
    if (sameDay) return d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    return d.toLocaleDateString([], { month: "short", day: "numeric" });
  }
  function formatFullTime(unix) {
    const d = new Date(Number(unix) * 1000);
    return Number.isNaN(d.getTime()) ? "" : d.toLocaleString();
  }
  function formatBytes(n) {
    const num = Number(n) || 0;
    if (num < 1024) return num + " B";
    if (num < 1024 * 1024) return (num / 1024).toFixed(1) + " KB";
    return (num / (1024 * 1024)).toFixed(1) + " MB";
  }
  document.querySelectorAll("[data-unix-time]").forEach((el) => {
    const ts = el.dataset.unixTime;
    el.textContent = el.dataset.timeStyle === "full" ? formatFullTime(ts) : formatTime(ts);
    el.title = formatFullTime(ts);
  });

  /* 3. Mobile Drawer */
  const sidebar = document.querySelector(".sidebar");
  const drawerBackdrop = document.querySelector(".drawer-backdrop");
  function setDrawer(open) {
    if (!sidebar) return;
    sidebar.classList.toggle("open", open);
    if (drawerBackdrop) drawerBackdrop.classList.toggle("open", open);
  }
  document.addEventListener("click", (e) => {
    if (e.target.closest("[data-drawer-toggle]")) setDrawer(!sidebar.classList.contains("open"));
    if (e.target === drawerBackdrop) setDrawer(false);
  });

  /* 4. Trusted Senders (Privacy Opt-In Images) */
  function getTrustedSenders() {
    try {
      return JSON.parse(localStorage.getItem("mail_gol_trusted_senders") || "[]");
    } catch (_) {
      return [];
    }
  }
  function trustSender(addr) {
    const list = Array.from(new Set([...getTrustedSenders(), addr.toLowerCase()]));
    localStorage.setItem("mail_gol_trusted_senders", JSON.stringify(list));
  }
  function untrustSender(addr) {
    const list = getTrustedSenders().filter((x) => x !== addr.toLowerCase());
    localStorage.setItem("mail_gol_trusted_senders", JSON.stringify(list));
  }
  const msgSenderMeta = document.querySelector("[data-message-sender]");
  if (msgSenderMeta && !window.location.search.includes("images=1")) {
    const sender = (msgSenderMeta.dataset.messageSender || "").toLowerCase();
    const blocked = Number(msgSenderMeta.dataset.blockedImages || "0");
    if (blocked > 0 && getTrustedSenders().includes(sender)) {
      const u = new URL(window.location.href);
      u.searchParams.set("images", "1");
      window.location.replace(u.toString());
    }
  }
  document.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-trust-sender]");
    if (btn) {
      trustSender(btn.dataset.trustSender);
      const u = new URL(window.location.href);
      u.searchParams.set("images", "1");
      window.location.href = u.toString();
    }
  });

  /* 5. Command Palette (Cmd+K / Ctrl+K) */
  const paletteModal = document.getElementById("palette-modal");
  const paletteInput = document.getElementById("palette-input");
  const paletteResults = document.getElementById("palette-results");
  let cachedMailboxes = null;
  let paletteIdx = 0;

  async function loadMailboxes() {
    if (cachedMailboxes) return cachedMailboxes;
    try {
      const res = await fetch("/api/mailboxes");
      if (!res.ok) return [];
      const data = await res.json();
      cachedMailboxes = data.mailboxes || [];
      return cachedMailboxes;
    } catch (_) {
      return [];
    }
  }

  function buildPaletteItems(mailboxes, rawQ) {
    const q = (rawQ || "").trim().toLowerCase();
    const onlyMailboxes = q.startsWith("@");
    const onlyActions = q.startsWith(">");
    const needle = onlyMailboxes || onlyActions ? q.slice(1).trim() : q;
    const items = [];

    if (!onlyActions) {
      items.push({
        label: "All Mailboxes (Unified Inbox)",
        sub: "Switch account",
        href: "/inbox?folder=inbox",
      });
      mailboxes.forEach((m) => {
        items.push({
          label: m.address + (m.is_shared ? " (Shared)" : ""),
          sub: m.unread_count > 0 ? m.unread_count + " unread" : m.display_name,
          href: "/inbox?folder=inbox&mailbox_id=" + encodeURIComponent(m.id),
        });
      });
    }
    if (!onlyMailboxes) {
      const actions = [
        { label: "Compose new email", sub: "Action", href: "/compose" + (activeMailboxId ? "?mailbox_id=" + encodeURIComponent(activeMailboxId) : "") },
        { label: "Go to Sent", sub: "Folder", href: "/inbox?folder=sent" + (activeMailboxId ? "&mailbox_id=" + encodeURIComponent(activeMailboxId) : "") },
        { label: "Go to Drafts", sub: "Folder", href: "/inbox?folder=drafts" + (activeMailboxId ? "&mailbox_id=" + encodeURIComponent(activeMailboxId) : "") },
        { label: "Go to Archive", sub: "Folder", href: "/inbox?folder=archive" + (activeMailboxId ? "&mailbox_id=" + encodeURIComponent(activeMailboxId) : "") },
        { label: "Go to Trash", sub: "Folder", href: "/inbox?folder=trash" + (activeMailboxId ? "&mailbox_id=" + encodeURIComponent(activeMailboxId) : "") },
        { label: "Open Contacts", sub: "Workspace", href: "/contacts" },
        { label: "Open Calendar", sub: "Workspace", href: "/calendar" },
        { label: "Open Drive", sub: "Workspace", href: "/drive" },
        { label: "Open Settings & Security", sub: "Workspace", href: "/settings" },
        { label: "Open Admin Console", sub: "Workspace", href: "/admin" },
        { label: "Switch Theme: Light", sub: "Appearance", action: () => applyTheme("light") },
        { label: "Switch Theme: Dark", sub: "Appearance", action: () => applyTheme("dark") },
        { label: "Switch Theme: System", sub: "Appearance", action: () => applyTheme("system") },
      ];
      items.push(...actions);
    }
    return needle
      ? items.filter((it) => (it.label + " " + it.sub).toLowerCase().includes(needle))
      : items;
  }

  let currentPaletteItems = [];
  function runPaletteItem(it) {
    closeModals();
    if (it.action) it.action();
    else if (it.href) navigateSmooth(it.href, true);
  }

  function renderPalette() {
    if (!paletteResults) return;
    paletteResults.innerHTML = "";
    if (!currentPaletteItems.length) {
      paletteResults.innerHTML = "<div class='muted' style='padding:12px'>No matching accounts or commands.</div>";
      return;
    }
    let activeEl = null;
    currentPaletteItems.forEach((it, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "palette-item" + (idx === paletteIdx ? " active" : "");
      btn.setAttribute("role", "option");
      btn.setAttribute("aria-selected", idx === paletteIdx ? "true" : "false");
      btn.innerHTML = "<span></span><span class='muted'></span>";
      btn.children[0].textContent = it.label;
      btn.children[1].textContent = it.sub;
      btn.addEventListener("mouseenter", () => {
        if (paletteIdx !== idx) {
          paletteIdx = idx;
          paletteResults.querySelectorAll(".palette-item").forEach((el, i) => {
            el.classList.toggle("active", i === paletteIdx);
            el.setAttribute("aria-selected", i === paletteIdx ? "true" : "false");
          });
        }
      });
      btn.addEventListener("click", () => runPaletteItem(it));
      if (idx === paletteIdx) activeEl = btn;
      paletteResults.appendChild(btn);
    });
    if (activeEl) activeEl.scrollIntoView({ block: "nearest" });
  }

  async function openPalette() {
    if (!paletteModal) return;
    closeModals();
    paletteModal.classList.add("open");
    const mbs = await loadMailboxes();
    paletteIdx = 0;
    currentPaletteItems = buildPaletteItems(mbs, "");
    renderPalette();
    paletteInput.value = "";
    paletteInput.focus();
  }

  if (paletteInput && paletteModal) {
    paletteInput.addEventListener("input", async () => {
      const mbs = await loadMailboxes();
      paletteIdx = 0;
      currentPaletteItems = buildPaletteItems(mbs, paletteInput.value);
      renderPalette();
    });
    paletteModal.addEventListener("keydown", (e) => {
      if (!paletteModal.classList.contains("open")) return;
      const len = currentPaletteItems.length;
      if (e.key === "ArrowDown" && len > 0) {
        e.preventDefault();
        paletteIdx = (paletteIdx + 1) % len;
        renderPalette();
      } else if (e.key === "ArrowUp" && len > 0) {
        e.preventDefault();
        paletteIdx = (paletteIdx - 1 + len) % len;
        renderPalette();
      } else if (e.key === "Enter" && currentPaletteItems[paletteIdx]) {
        e.preventDefault();
        runPaletteItem(currentPaletteItems[paletteIdx]);
      }
    });
  }

  /* 6. Dual-Scope Search Overlay (Cmd+F Current Account vs Cmd+Shift+F Global) */
  const searchModal = document.getElementById("search-modal");
  const searchInput = document.getElementById("search-overlay-input");
  const searchScopeLabel = document.getElementById("search-scope-pill");
  const searchResultsEl = document.getElementById("search-overlay-results");
  let searchScopeMailbox = "";
  let searchTimer = null;
  let searchIdx = -1;

  function openSearchOverlay(globalMode) {
    if (!searchModal) return;
    closeModals();
    searchScopeMailbox = globalMode ? "" : (document.body.dataset.mailboxId || activeMailboxId);
    const addr = document.body.dataset.mailboxAddress || activeMailboxAddr;
    if (searchScopeLabel) {
      searchScopeLabel.textContent = searchScopeMailbox ? "In: " + addr : "All Accounts";
    }
    searchIdx = -1;
    searchModal.classList.add("open");
    searchInput.focus();
    searchInput.select();
  }

  function highlightSearchRow() {
    if (!searchResultsEl) return;
    const rows = searchResultsEl.querySelectorAll(".palette-item");
    rows.forEach((el, i) => {
      const on = i === searchIdx;
      el.classList.toggle("active", on);
      if (on) el.scrollIntoView({ block: "nearest" });
    });
  }

  async function runOverlaySearch() {
    if (!searchResultsEl) return;
    const q = (searchInput.value || "").trim();
    searchIdx = -1;
    if (!q) {
      searchResultsEl.innerHTML = "<div class='muted' style='padding:12px'>Type to search messages. Press Enter for full results page.</div>";
      return;
    }
    const url = "/api/search?q=" + encodeURIComponent(q) + (searchScopeMailbox ? "&mailbox_id=" + encodeURIComponent(searchScopeMailbox) : "");
    const res = await fetch(url);
    if (!res.ok) return;
    const data = await res.json();
    const items = data.items || [];
    searchResultsEl.innerHTML = "";
    if (!items.length) {
      searchResultsEl.innerHTML = "<div class='muted' style='padding:12px'>No matching messages found.</div>";
      return;
    }
    items.slice(0, 12).forEach((m) => {
      const a = document.createElement("a");
      a.className = "palette-item";
      a.href = "/messages/" + encodeURIComponent(m.id);
      a.innerHTML = "<span><strong></strong> — <span class='muted'></span></span><span class='muted tabular'></span>";
      a.querySelector("strong").textContent = m.subject;
      a.querySelector("span.muted").textContent = m.sender_name;
      a.children[1].textContent = formatTime(m.received_at);
      searchResultsEl.appendChild(a);
    });
  }

  if (searchInput && searchModal) {
    searchInput.addEventListener("input", () => {
      clearTimeout(searchTimer);
      searchTimer = setTimeout(runOverlaySearch, 160);
    });
    searchModal.addEventListener("keydown", (e) => {
      if (!searchModal.classList.contains("open")) return;
      const rows = searchResultsEl ? searchResultsEl.querySelectorAll(".palette-item") : [];
      if (e.key === "ArrowDown" && rows.length > 0) {
        e.preventDefault();
        searchIdx = (searchIdx + 1) % rows.length;
        highlightSearchRow();
      } else if (e.key === "ArrowUp" && rows.length > 0) {
        e.preventDefault();
        searchIdx = searchIdx <= 0 ? rows.length - 1 : searchIdx - 1;
        highlightSearchRow();
      } else if (e.key === "Enter") {
        e.preventDefault();
        if (searchIdx >= 0 && rows[searchIdx]) {
          const href = rows[searchIdx].getAttribute("href");
          closeModals();
          if (href) navigateSmooth(href, true);
        } else {
          const q = encodeURIComponent(searchInput.value.trim());
          const mb = searchScopeMailbox ? "&mailbox_id=" + encodeURIComponent(searchScopeMailbox) : "";
          closeModals();
          navigateSmooth("/search?q=" + q + mb, true);
        }
      }
    });
  }

  /* 7. Full-Screen Lightbox Attachment Carousel */
  const lightbox = document.getElementById("lightbox-modal");
  const lightboxTitle = document.getElementById("lightbox-title");
  const lightboxBody = document.getElementById("lightbox-body");
  const lightboxDownload = document.getElementById("lightbox-download");
  let lightboxItems = [];
  let lightboxIdx = 0;

  async function showLightboxItem(idx) {
    if (!lightboxItems.length) return;
    lightboxIdx = (idx + lightboxItems.length) % lightboxItems.length;
    const item = lightboxItems[lightboxIdx];
    lightboxTitle.textContent = item.name + " (" + formatBytes(item.size) + ")";
    lightboxDownload.href = item.downloadUrl;
    lightboxBody.innerHTML = "<div class='muted'>Loading preview...</div>";
    const ct = (item.type || "").toLowerCase();
    if (ct.startsWith("image/") && !ct.includes("svg")) {
      const img = document.createElement("img");
      img.src = item.inlineUrl;
      img.alt = item.name;
      lightboxBody.innerHTML = "";
      lightboxBody.appendChild(img);
    } else if (ct === "application/pdf") {
      const frame = document.createElement("iframe");
      frame.src = item.inlineUrl;
      frame.title = item.name;
      lightboxBody.innerHTML = "";
      lightboxBody.appendChild(frame);
    } else if (ct.startsWith("text/") || ct === "application/json") {
      const res = await fetch(item.inlineUrl);
      const txt = res.ok ? await res.text() : "Preview unavailable.";
      const pre = document.createElement("pre");
      pre.textContent = txt.slice(0, 200000);
      lightboxBody.innerHTML = "";
      lightboxBody.appendChild(pre);
    } else if (ct.startsWith("audio/")) {
      const aud = document.createElement("audio");
      aud.controls = true;
      aud.src = item.inlineUrl;
      lightboxBody.innerHTML = "";
      lightboxBody.appendChild(aud);
    } else if (ct.startsWith("video/")) {
      const vid = document.createElement("video");
      vid.controls = true;
      vid.src = item.inlineUrl;
      vid.style.maxWidth = "100%";
      lightboxBody.innerHTML = "";
      lightboxBody.appendChild(vid);
    } else {
      lightboxBody.innerHTML = "<div class='muted'>Inline preview is not available for this file type. Use Download above.</div>";
    }
  }

  document.addEventListener("click", (e) => {
    const prevBtn = e.target.closest("[data-preview-url]");
    if (prevBtn && lightbox) {
      e.preventDefault();
      const all = Array.from(document.querySelectorAll("[data-preview-url]"));
      lightboxItems = all.map((el) => ({
        name: el.dataset.previewName || "file",
        type: el.dataset.previewType || "application/octet-stream",
        size: el.dataset.previewSize || "0",
        inlineUrl: el.dataset.previewUrl,
        downloadUrl: el.dataset.downloadUrl || el.dataset.previewUrl,
      }));
      const idx = all.indexOf(prevBtn);
      closeModals();
      lightbox.classList.add("open");
      showLightboxItem(idx >= 0 ? idx : 0);
    }
    if (e.target.closest("#lightbox-prev")) showLightboxItem(lightboxIdx - 1);
    if (e.target.closest("#lightbox-next")) showLightboxItem(lightboxIdx + 1);
    if (e.target.closest("[data-close-modal]")) closeModals();
    if (e.target.classList.contains("modal-backdrop")) closeModals();
    if (e.target.closest("[data-open-palette]")) openPalette();
    if (e.target.closest("[data-open-search-local]")) openSearchOverlay(false);
    if (e.target.closest("[data-open-search-global]")) openSearchOverlay(true);
  });

  function closeModals() {
    document.querySelectorAll(".modal-backdrop.open").forEach((m) => m.classList.remove("open"));
  }

  /* 8. Global Keyboard Shortcuts */
  document.addEventListener("keydown", (e) => {
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === "k") {
      e.preventDefault();
      openPalette();
      return;
    }
    if (mod && e.shiftKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      openSearchOverlay(true);
      return;
    }
    if (mod && !e.shiftKey && e.key.toLowerCase() === "f") {
      if (searchModal && searchModal.classList.contains("open") && document.activeElement === searchInput) {
        closeModals();
        return; // Second Cmd+F passes through to browser native find
      }
      e.preventDefault();
      openSearchOverlay(false);
      return;
    }
    if (e.key === "Escape") {
      closeModals();
      setDrawer(false);
      return;
    }
    if (lightbox && lightbox.classList.contains("open")) {
      if (e.key === "ArrowLeft") showLightboxItem(lightboxIdx - 1);
      if (e.key === "ArrowRight") showLightboxItem(lightboxIdx + 1);
    }
    const tag = (document.activeElement && document.activeElement.tagName) || "";
    if (!mod && !["INPUT", "TEXTAREA", "SELECT"].includes(tag) && e.key === "c") {
      window.location.href = "/compose" + (activeMailboxId ? "?mailbox_id=" + encodeURIComponent(activeMailboxId) : "");
    }
  });

  /* 9. 3-Pane Live Reader on Wide Desktop (/inbox) */
  const readerPane = document.getElementById("live-reader");
  async function loadMessageIntoReader(msgId, allowImages) {
    const readerPane = document.getElementById("live-reader");
    if (!readerPane) return;
    readerPane.innerHTML = "<div class='muted'>Loading message...</div>";
    const res = await fetch("/api/messages/" + encodeURIComponent(msgId) + (allowImages ? "?images=1" : ""));
    if (!res.ok) {
      readerPane.innerHTML = "<div class='muted'>Unable to load message.</div>";
      return;
    }
    const d = await res.json();
    const s = d.summary;
    const trusted = getTrustedSenders().includes((s.sender_address || "").toLowerCase());
    if (!allowImages && d.blocked_remote_images > 0 && trusted) {
      return loadMessageIntoReader(msgId, true);
    }
    let html = "<div class='card card-pad'>";
    html += "<div class='action-toolbar'>";
    html += "<a class='btn btn-primary' href='/compose?reply_to=" + encodeURIComponent(s.id) + "'>Reply</a>";
    html += "<button type='button' class='icon-btn' data-msg-action='archive' data-msg-id='" + s.id + "'>Archive</button>";
    html += "<button type='button' class='icon-btn danger' data-msg-action='trash' data-msg-id='" + s.id + "'>Trash</button>";
    html += "<button type='button' class='icon-btn' data-msg-action='toggle-read' data-msg-id='" + s.id + "' data-is-read='" + (s.is_read ? "1" : "0") + "'>" + (s.is_read ? "Mark unread" : "Mark read") + "</button>";
    html += "<a class='icon-btn' href='/messages/" + encodeURIComponent(s.id) + "' style='margin-left:auto'>Open full</a>";
    html += "</div>";
    html += "<h2 style='margin:0 0 8px'>" + escapeHtml(s.subject) + "</h2>";
    html += "<div class='muted' style='margin-bottom:14px'>From " + escapeHtml(s.sender_name) + " &lt;" + escapeHtml(s.sender_address) + "&gt; &middot; " + formatFullTime(s.received_at) + "</div>";
    if (!allowImages && d.blocked_remote_images > 0) {
      html += "<div class='privacy-banner'><span>" + d.blocked_remote_images + " remote image(s) blocked for privacy.</span><span style='display:flex;gap:6px'><button type='button' class='icon-btn' id='reader-load-img'>Show once</button><button type='button' class='icon-btn' id='reader-trust-sender'>Always trust</button></span></div>";
    }
    if (d.body_html_sanitized) {
      html += "<div class='email-html-box email-prose'>" + d.body_html_sanitized + "</div>";
    } else {
      html += "<pre class='email-prose' style='white-space:pre-wrap;font-family:inherit'>" + escapeHtml(d.body_text) + "</pre>";
    }
    if (d.attachments && d.attachments.length) {
      html += "<div class='att-grid'>";
      d.attachments.forEach((a) => {
        const inlineUrl = "/api/attachments/" + encodeURIComponent(a.id) + "?disposition=inline";
        const dlUrl = "/api/attachments/" + encodeURIComponent(a.id);
        html += "<div class='att-card'><div class='att-card-meta'><div class='att-card-name'>" + escapeHtml(a.filename) + "</div><div class='muted tabular'>" + formatBytes(a.size_bytes) + "</div></div><button type='button' class='icon-btn' data-preview-url='" + inlineUrl + "' data-download-url='" + dlUrl + "' data-preview-name='" + escapeHtml(a.filename) + "' data-preview-type='" + escapeHtml(a.content_type) + "' data-preview-size='" + a.size_bytes + "'>Preview</button><a class='icon-btn' href='" + dlUrl + "'>Download</a></div>";
      });
      html += "</div>";
    }
    html += "</div>";
    readerPane.innerHTML = html;
    const loadImgBtn = document.getElementById("reader-load-img");
    if (loadImgBtn) loadImgBtn.addEventListener("click", () => loadMessageIntoReader(msgId, true));
    const trustBtn = document.getElementById("reader-trust-sender");
    if (trustBtn) trustBtn.addEventListener("click", () => { trustSender(s.sender_address); loadMessageIntoReader(msgId, true); });
  }

  function escapeHtml(s) {
    return String(s || "").replace(/[&<>\"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }

  function syncBulkToolbar() {
    const checks = Array.from(document.querySelectorAll(".row-check"));
    const selected = checks.filter((c) => c.checked);
    const bulkBar = document.getElementById("toolbar-bulk");
    const defBar = document.getElementById("toolbar-default");
    const countEl = document.getElementById("bulk-count");
    const selectAll = document.getElementById("select-all-cb");
    checks.forEach((c) => {
      const r = c.closest(".msg-row");
      if (r) r.classList.toggle("checked", c.checked);
    });
    if (bulkBar && defBar) {
      const hasSel = selected.length > 0;
      bulkBar.style.display = hasSel ? "flex" : "none";
      defBar.style.display = hasSel ? "none" : "flex";
    }
    if (countEl) countEl.textContent = selected.length + " selected";
    if (selectAll) {
      selectAll.checked = checks.length > 0 && selected.length === checks.length;
      selectAll.indeterminate = selected.length > 0 && selected.length < checks.length;
    }
  }

  let lastCheckedIdx = -1;
  document.addEventListener("change", (e) => {
    if (e.target && e.target.id === "select-all-cb") {
      const on = e.target.checked;
      document.querySelectorAll(".row-check").forEach((c) => { c.checked = on; });
      syncBulkToolbar();
      return;
    }
    if (e.target && e.target.classList.contains("row-check")) {
      syncBulkToolbar();
    }
  });

  document.addEventListener("click", async (e) => {
    if (e.target && e.target.classList.contains("row-check")) {
      const checks = Array.from(document.querySelectorAll(".row-check"));
      const idx = checks.indexOf(e.target);
      if (e.shiftKey && lastCheckedIdx >= 0 && idx >= 0) {
        const [a, b] = idx > lastCheckedIdx ? [lastCheckedIdx, idx] : [idx, lastCheckedIdx];
        for (let i = a; i <= b; i++) checks[i].checked = e.target.checked;
        syncBulkToolbar();
      }
      lastCheckedIdx = idx;
      return;
    }

    const bulkBtn = e.target.closest("[data-bulk-action]");
    if (bulkBtn) {
      e.preventDefault();
      const act = bulkBtn.dataset.bulkAction;
      const ids = Array.from(document.querySelectorAll(".row-check:checked")).map((c) => c.dataset.msgCheck);
      if (!ids.length) return;
      await Promise.all(ids.map((id) => {
        if (act === "archive" || act === "trash") {
          return fetch("/api/messages/" + encodeURIComponent(id) + "/move", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ folder: act }),
          });
        }
        if (act === "read" || act === "unread") {
          return fetch("/api/messages/" + encodeURIComponent(id) + "/read", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ is_read: act === "read" }),
          });
        }
        if (act === "star") {
          return fetch("/api/messages/" + encodeURIComponent(id) + "/star", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ is_starred: true }),
          });
        }
        return Promise.resolve();
      }));
      navigateSmooth(window.location.href, false);
      return;
    }

    const actionBtn = e.target.closest("[data-msg-action]");
    if (actionBtn) {
      e.preventDefault();
      e.stopPropagation();
      const id = actionBtn.dataset.msgId;
      const act = actionBtn.dataset.msgAction;
      if (act === "archive" || act === "trash") {
        await fetch("/api/messages/" + encodeURIComponent(id) + "/move", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ folder: act }),
        });
        navigateSmooth(window.location.href, false);
      } else if (act === "read" || act === "unread" || act === "toggle-read") {
        const nextRead = act === "read" ? true : act === "unread" ? false : actionBtn.dataset.isRead !== "1";
        await fetch("/api/messages/" + encodeURIComponent(id) + "/read", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ is_read: nextRead }),
        });
        navigateSmooth(window.location.href, false);
      } else if (act === "star") {
        const nextStar = actionBtn.dataset.starred !== "1";
        await fetch("/api/messages/" + encodeURIComponent(id) + "/star", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ is_starred: nextStar }),
        });
        navigateSmooth(window.location.href, false);
      }
      return;
    }

    const msgLink = e.target.closest(".msg-link");
    const readerPane = document.getElementById("live-reader");
    if (msgLink && readerPane && window.innerWidth >= 1200 && !e.metaKey && !e.ctrlKey) {
      e.preventDefault();
      const row = msgLink.closest(".msg-row[data-message-id]");
      if (!row) return;
      document.querySelectorAll(".msg-row.selected").forEach((r) => r.classList.remove("selected"));
      row.classList.add("selected");
      loadMessageIntoReader(row.dataset.messageId, false);
    }
  });

  /* 10. Tabs & Interactive Workspace Actions (Contacts, Calendar, Drive, Admin, Settings) */
  document.addEventListener("click", async (e) => {
    const tab = e.target.closest("[data-tab-target]");
    if (tab) {
      const group = tab.closest("[data-tabs]");
      if (group) {
        group.querySelectorAll("[data-tab-target]").forEach((t) => t.classList.remove("active"));
        group.querySelectorAll(".tab-panel").forEach((p) => p.classList.remove("active"));
        tab.classList.add("active");
        const panel = group.querySelector("#" + tab.dataset.tabTarget);
        if (panel) panel.classList.add("active");
      }
    }
    const delBtn = e.target.closest("[data-delete-url]");
    if (delBtn) {
      e.preventDefault();
      if (!confirm("Delete this item?")) return;
      const res = await fetch(delBtn.dataset.deleteUrl, { method: "DELETE" });
      if (res.ok) window.location.reload();
    }
    const openModalBtn = e.target.closest("[data-open-modal]");
    if (openModalBtn) {
      const m = document.getElementById(openModalBtn.dataset.openModal);
      if (m) m.classList.add("open");
    }
  });

  /* 11. Page Hydration (runs on initial load AND after smooth client-side navigation) */
  function hydratePage() {
    applyTheme(localStorage.getItem("mail_gol_theme") || "system");
    applyDensity(localStorage.getItem("mail_gol_density") || "comfortable");

    document.querySelectorAll("[data-unix-time]").forEach((el) => {
      const ts = el.dataset.unixTime;
      el.textContent = el.dataset.timeStyle === "full" ? formatFullTime(ts) : formatTime(ts);
      el.title = formatFullTime(ts);
    });

    /* Calendar Create Form */
    const calForm = document.getElementById("calendar-create-form");
    if (calForm && !calForm.dataset.bound) {
      calForm.dataset.bound = "1";
      calForm.addEventListener("submit", async (e) => {
        e.preventDefault();
        const fd = new FormData(calForm);
        const starts = Math.floor(new Date(fd.get("starts_at")).getTime() / 1000);
        const ends = Math.floor(new Date(fd.get("ends_at")).getTime() / 1000);
        const res = await fetch("/api/calendar/events", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            title: fd.get("title"),
            location: fd.get("location") || null,
            description: fd.get("description") || null,
            starts_at: starts,
            ends_at: ends,
          }),
        });
        if (res.ok) navigateSmooth(window.location.href, false);
        else alert("Check that End time is after Start time.");
      });
    }

    /* Interactive Monthly Calendar Grid */
    const calGrid = document.getElementById("cal-month-grid");
    const calDataEl = document.getElementById("cal-events-data");
    if (calGrid && calDataEl && !calGrid.dataset.bound) {
      calGrid.dataset.bound = "1";
      let events = [];
      try { events = JSON.parse(calDataEl.textContent || "[]"); } catch (_) {}
      const firstDate = events.length ? new Date(events[0].starts_at * 1000) : new Date();
      let viewYear = firstDate.getFullYear();
      let viewMonth = firstDate.getMonth();
      let selectedDayKey = "";

      function dayKey(d) {
        return d.getFullYear() + "-" + String(d.getMonth() + 1).padStart(2, "0") + "-" + String(d.getDate()).padStart(2, "0");
      }

      function drawMonth() {
        const label = document.getElementById("cal-month-label");
        const dt = new Date(viewYear, viewMonth, 1);
        if (label) label.textContent = dt.toLocaleDateString(undefined, { month: "long", year: "numeric" });
        const startOffset = dt.getDay();
        const gridStart = new Date(viewYear, viewMonth, 1 - startOffset);
        const todayKey = dayKey(new Date());
        const byDay = {};
        events.forEach((ev) => {
          const k = dayKey(new Date(ev.starts_at * 1000));
          (byDay[k] = byDay[k] || []).push(ev);
        });
        calGrid.innerHTML = "";
        for (let i = 0; i < 42; i++) {
          const cellDate = new Date(gridStart.getFullYear(), gridStart.getMonth(), gridStart.getDate() + i);
          const k = dayKey(cellDate);
          const cell = document.createElement("div");
          cell.className = "cal-day"
            + (cellDate.getMonth() !== viewMonth ? " other-month" : "")
            + (k === todayKey ? " today" : "")
            + (k === selectedDayKey ? " selected" : "");
          const num = document.createElement("span");
          num.className = "cal-day-num";
          num.textContent = String(cellDate.getDate());
          cell.appendChild(num);
          (byDay[k] || []).slice(0, 3).forEach((ev) => {
            const pill = document.createElement("div");
            pill.className = "cal-ev-pill";
            pill.textContent = ev.title;
            pill.title = ev.title;
            cell.appendChild(pill);
          });
          cell.addEventListener("click", () => {
            selectedDayKey = selectedDayKey === k ? "" : k;
            drawMonth();
            const agendaTitle = document.getElementById("cal-agenda-title");
            const cards = document.querySelectorAll("#cal-agenda-list .agenda-card");
            if (!selectedDayKey) {
              if (agendaTitle) agendaTitle.textContent = "Upcoming Events";
              cards.forEach((c) => { c.style.display = "flex"; });
            } else {
              if (agendaTitle) agendaTitle.textContent = cellDate.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
              cards.forEach((c) => {
                const ck = dayKey(new Date(Number(c.dataset.evStart) * 1000));
                c.style.display = ck === selectedDayKey ? "flex" : "none";
              });
            }
          });
          calGrid.appendChild(cell);
        }
      }

      const prevBtn = document.getElementById("cal-prev");
      const nextBtn = document.getElementById("cal-next");
      const todayBtn = document.getElementById("cal-today");
      if (prevBtn) prevBtn.addEventListener("click", () => { viewMonth -= 1; if (viewMonth < 0) { viewMonth = 11; viewYear -= 1; } drawMonth(); });
      if (nextBtn) nextBtn.addEventListener("click", () => { viewMonth += 1; if (viewMonth > 11) { viewMonth = 0; viewYear += 1; } drawMonth(); });
      if (todayBtn) todayBtn.addEventListener("click", () => { const n = new Date(); viewYear = n.getFullYear(); viewMonth = n.getMonth(); selectedDayKey = ""; drawMonth(); });
      drawMonth();
    }

    /* Drive Upload Button + Drag-and-Drop */
    const driveUpBtn = document.getElementById("drive-upload-btn");
    const dropzone = document.getElementById("drive-dropzone");
    const fileInput = document.getElementById("drive-file-input");
    if (driveUpBtn && fileInput && !driveUpBtn.dataset.bound) {
      driveUpBtn.dataset.bound = "1";
      driveUpBtn.addEventListener("click", () => fileInput.click());
    }
    if (dropzone && fileInput && !dropzone.dataset.bound) {
      dropzone.dataset.bound = "1";
      async function uploadDriveFiles(files) {
        for (const f of files) {
          await fetch("/api/drive/files", {
            method: "POST",
            headers: {
              "X-Filename": f.name,
              "Content-Type": f.type || "application/octet-stream",
            },
            body: f,
          });
        }
        navigateSmooth(window.location.href, false);
      }
      dropzone.addEventListener("click", () => fileInput.click());
      fileInput.addEventListener("change", () => { if (fileInput.files.length) uploadDriveFiles(fileInput.files); });
      dropzone.addEventListener("dragover", (e) => { e.preventDefault(); dropzone.classList.add("dragover"); });
      dropzone.addEventListener("dragleave", () => dropzone.classList.remove("dragover"));
      dropzone.addEventListener("drop", (e) => {
        e.preventDefault();
        dropzone.classList.remove("dragover");
        if (e.dataTransfer && e.dataTransfer.files.length) uploadDriveFiles(e.dataTransfer.files);
      });
    }

    /* Admin Logo Upload */
    const logoBtn = document.getElementById("admin-logo-btn");
    const logoInput = document.getElementById("admin-logo-input");
    const logoStatus = document.getElementById("admin-logo-status");
    const logoPreview = document.getElementById("admin-logo-preview");
    if (logoBtn && logoInput && !logoBtn.dataset.bound) {
      logoBtn.dataset.bound = "1";
      logoBtn.addEventListener("click", () => logoInput.click());
      logoInput.addEventListener("change", async () => {
        const f = logoInput.files && logoInput.files[0];
        if (!f) return;
        if (logoStatus) logoStatus.textContent = "Uploading...";
        const res = await fetch("/api/admin/domains/dom_demo/logo", {
          method: "POST",
          headers: { "Content-Type": f.type || "image/png" },
          body: f,
        });
        if (res.ok) {
          const data = await res.json();
          if (logoPreview && data.logo_url) {
            logoPreview.innerHTML = "<img src='" + escapeHtml(data.logo_url) + "' alt='Logo'>";
          }
          if (logoStatus) logoStatus.textContent = "Logo updated";
          navigateSmooth(window.location.href, false);
        } else if (logoStatus) {
          logoStatus.textContent = "Upload failed (PNG/JPG/WebP/GIF, max 2 MB)";
        }
      });
    }

    /* Admin Forms */
    const brandingForm = document.getElementById("admin-branding-form");
    if (brandingForm && !brandingForm.dataset.bound) {
      brandingForm.dataset.bound = "1";
      brandingForm.addEventListener("submit", async (e) => {
        e.preventDefault();
        const fd = new FormData(brandingForm);
        const res = await fetch("/api/admin/domains/dom_demo/branding", {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            app_name: fd.get("app_name"),
            accent_color: fd.get("accent_color"),
            logo_url: fd.get("logo_url") || null,
          }),
        });
        if (res.ok) window.location.reload();
      });
    }
    const createUserForm = document.getElementById("admin-create-user-form");
    if (createUserForm && !createUserForm.dataset.bound) {
      createUserForm.dataset.bound = "1";
      createUserForm.addEventListener("submit", async (e) => {
        e.preventDefault();
        const fd = new FormData(createUserForm);
        const res = await fetch("/api/admin/users", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            email: fd.get("email"),
            display_name: fd.get("display_name"),
            password: fd.get("password") || null,
            role: fd.get("role") || "member",
          }),
        });
        if (res.ok) navigateSmooth(window.location.href, false);
        else alert("Could not create user.");
      });
    }

    /* Settings Trusted Senders List */
    const trustedListEl = document.getElementById("trusted-senders-list");
    if (trustedListEl) {
      const senders = getTrustedSenders();
      if (!senders.length) {
        trustedListEl.innerHTML = "<div class='muted'>No trusted senders yet. Remote images are blocked by default.</div>";
      } else {
        trustedListEl.innerHTML = "";
        senders.forEach((s) => {
          const row = document.createElement("div");
          row.className = "user-row";
          row.innerHTML = "<span></span><button type='button' class='icon-btn danger'>Remove</button>";
          row.children[0].textContent = s;
          row.children[1].addEventListener("click", () => { untrustSender(s); hydratePage(); });
          trustedListEl.appendChild(row);
        });
      }
    }
  }

  /* 12. Smooth Zero-Flash Client-Side Navigation (PJAX + View Transitions) */
  async function navigateSmooth(url, pushHistory) {
    const curShell = document.querySelector(".shell");
    if (!curShell) {
      window.location.href = url;
      return;
    }
    const bar = document.getElementById("nav-progress");
    if (bar) { bar.classList.remove("done"); bar.classList.add("loading"); }
    try {
      const res = await fetch(url, { headers: { "X-Requested-With": "mail-gol-nav" } });
      if (!res.ok || !res.headers.get("content-type")?.includes("text/html")) {
        window.location.href = url;
        return;
      }
      const html = await res.text();
      const doc = new DOMParser().parseFromString(html, "text/html");
      const nextShell = doc.querySelector(".shell");
      if (!nextShell) {
        window.location.href = res.url || url;
        return;
      }
      const swap = () => {
        document.title = doc.title;
        document.body.dataset.mailboxId = doc.body.dataset.mailboxId || "";
        document.body.dataset.mailboxAddress = doc.body.dataset.mailboxAddress || "All Mailboxes";
        curShell.className = nextShell.className;
        curShell.innerHTML = nextShell.innerHTML;
        const curBottom = document.querySelector(".bottom-nav");
        const nextBottom = doc.querySelector(".bottom-nav");
        if (curBottom && nextBottom) curBottom.innerHTML = nextBottom.innerHTML;
        const mainContent = curShell.querySelector(".main, .pane-list");
        if (mainContent) mainContent.classList.add("page-enter");
        closeModals();
        setDrawer(false);
        hydratePage();
      };
      if (document.startViewTransition) {
        document.startViewTransition(swap);
      } else {
        swap();
      }
      if (pushHistory) history.pushState({}, "", res.url || url);
    } catch (_) {
      window.location.href = url;
    } finally {
      if (bar) {
        bar.classList.remove("loading");
        bar.classList.add("done");
        setTimeout(() => bar.classList.remove("done"), 220);
      }
    }
  }

  document.addEventListener("click", (e) => {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
    const link = e.target.closest("a[href]");
    if (!link) return;
    const href = link.getAttribute("href") || "";
    if (!href.startsWith("/") || href.startsWith("/api/") || href.startsWith("/logout") || link.hasAttribute("download") || link.target === "_blank") return;
    if (link.closest(".msg-row[data-message-id]") && document.getElementById("live-reader") && window.innerWidth >= 1200) return;
    e.preventDefault();
    navigateSmooth(href, true);
  });

  window.addEventListener("popstate", () => {
    navigateSmooth(window.location.href, false);
  });

  hydratePage();
})();
