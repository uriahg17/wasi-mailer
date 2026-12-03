/* WASI Mailer client runtime — Linear Obsidian Dark & Crisp Light (MIT clean-room) */
(() => {
  const ICO_SNOOZE = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="14" r="7"/><path d="M12 10v4l3 2"/><path d="M7 4 4 7"/><path d="M17 4l3 3"/><path d="M9 21l-1 2"/><path d="M15 21l1 2"/></svg>';
  const ICO_UNSNOOZE = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="14" r="7"/><path d="M12 10v4l3 2"/><path d="M7 4 4 7"/><path d="M17 4l3 3"/><path d="M9 21l-1 2"/><path d="M15 21l1 2"/><path d="M4 20L20 4"/></svg>';
  const nativeFetch = window.fetch.bind(window);
  let stepUpPromise = null;
  const requestStepUp = () => {
    if (stepUpPromise) return stepUpPromise;
    const modal = document.getElementById("step-up-modal");
    const form = document.getElementById("step-up-form");
    const error = document.getElementById("step-up-error");
    if (!modal || !form) return Promise.reject(new Error("Step-up confirmation is unavailable"));
    modal.classList.add("open");
    document.getElementById("step-up-password")?.focus();
    stepUpPromise = new Promise((resolve, reject) => {
      form.onsubmit = async (event) => {
        event.preventDefault();
        const values = new FormData(form);
        const response = await nativeFetch("/api/auth/step-up", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ password: values.get("password"), code: values.get("code") || null }),
        });
        const body = await response.json().catch(() => ({}));
        if (!response.ok) {
          error.textContent = body.message || "Unable to confirm identity";
          error.hidden = false;
          return;
        }
        modal.classList.remove("open");
        form.reset();
        error.hidden = true;
        resolve();
      };
    }).finally(() => { stepUpPromise = null; });
    return stepUpPromise;
  };
  window.fetch = async (input, init) => {
    const response = await nativeFetch(input, init);
    if (response.status !== 401) return response;
    const body = await response.clone().json().catch(() => ({}));
    const message = String(body.message || body.error || "");
    if (!message.includes("step_up_required")) return response;
    try {
      await requestStepUp();
      return await nativeFetch(input, init);
    } catch {
      return response;
    }
  };

  const SHORTCUTS = [
    { group: "General", keys: ["⌘K / Ctrl+K"], label: "Command palette", chord: "mod+k", action: "palette" },
    { group: "General", keys: ["⌘Enter / Ctrl+Enter"], label: "Send", chord: "mod+enter", action: "send" },
    { group: "General", keys: ["⌘F / Ctrl+F"], label: "Search all mail", chord: "mod+f", action: "global-search" },
    { group: "General", keys: ["/"], label: "Search", chord: "/", action: "search" },
    { group: "General", keys: ["?"], label: "Show shortcuts", chord: "?", action: "shortcuts" },
    { group: "General", keys: ["Esc"], label: "Close / dismiss", chord: "Escape", action: "dismiss" },
    { group: "General", keys: ["g"], label: "Start navigation", chord: "g", action: "sequence-prefix" },
    ...[
      ["i", "Inbox", "/inbox"], ["s", "Starred", "/starred"],
      ["z", "Snoozed", "/snoozed"], ["t", "Sent", "/sent"],
      ["d", "Drafts", "/drafts"], ["a", "Archived", "/archived"],
      ["!", "Spam", "/spam"], ["x", "Trash", "/trash"],
      ["c", "Contacts", "/contacts"], ["k", "Calendar", "/calendar"],
      ["f", "Drive", "/drive"], [",", "Settings", "/settings"],
    ].map(([key, label, href]) => ({
      group: "Navigation", keys: ["g", key], label, sequence: ["g", key], href,
    })),
    { group: "Navigation", keys: ["u"], label: "Back to list", chord: "u", action: "back" },
    ...[
      ["j", "Next row", "next", "j"], ["k", "Previous row", "previous", "k"],
      ["o / Enter", "Open", "open", "o|Enter"], ["x", "Select", "select", "x"],
      ["s", "Star", "star", "s"], ["e", "Archive", "archive", "e"],
      ["#", "Trash", "trash", "#"], ["!", "Report spam", "spam", "!"],
      ["r", "Reply", "reply", "r"], ["a", "Reply all", "reply-all", "a"],
      ["f", "Forward", "forward", "f"], ["⇧U", "Mark unread", "unread", "shift+u"],
      ["⇧I", "Mark read", "read", "shift+i"], ["b", "Snooze", "snooze", "b"],
    ].map(([key, label, action, chord]) => ({
      group: "Messages", keys: [key], label, chord, action,
    })),
    { group: "Messages", keys: ["⌘L / Ctrl+L"], label: "Add selected email text to chat", chord: "mod+l", action: "quote" },
    { group: "Composing", keys: ["c"], label: "Compose", chord: "c", action: "compose" },
  ];

  const navigationHint = (href) =>
    SHORTCUTS.find((shortcut) => shortcut.href === href)?.keys.join(" ") || "";

  const shortcutMatches = (event, chord) => {
    if (chord === "mod+k") return (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k";
    if (chord === "mod+enter") return (event.metaKey || event.ctrlKey) && event.key === "Enter";
    if (chord === "mod+f") return (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f";
    if (chord === "mod+l") return (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "l";
    if (chord.startsWith("shift+")) return event.shiftKey && event.key.toLowerCase() === chord.slice(6);
    return chord.split("|").includes(event.key);
  };

  const shortcutAction = (event) =>
    SHORTCUTS.find((shortcut) => shortcut.chord && shortcutMatches(event, shortcut.chord))?.action;

  const esc = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const ICO = {
    inbox: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4h16l2 10v5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-5L4 4z"/><path d="M2 14h6l2 3h4l2-3h6"/></svg>',
    star: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1.1 6.2-5.6-3-5.6 3 1.1-6.2L3 9.6l6.2-.9L12 3z"/></svg>',
    starFilled: '<svg width="15" height="15" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1.1 6.2-5.6-3-5.6 3 1.1-6.2L3 9.6l6.2-.9L12 3z"/></svg>',
    inbox: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4h16l2 10v5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-5L4 4z"/><path d="M2 14h6l2 3h4l2-3h6"/></svg>',
    archive: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="5" rx="1"/><path d="M4 9v9a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9"/><path d="M10 13h4"/></svg>',
    trash: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/></svg>',
    mail: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2"/><polyline points="22,6 12,13 2,6"/></svg>',
    mailOpen: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22 13V9a2 2 0 0 0-.9-1.7l-8-5.3a2 2 0 0 0-2.2 0l-8 5.3A2 2 0 0 0 2 9v10a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6z"/><polyline points="22 7 12 13 2 7"/></svg>',
    reply: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 17 4 12 9 7"/><path d="M20 18v-2a4 4 0 0 0-4-4H4"/></svg>',
    ext: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" y1="14" x2="21" y2="3"/></svg>',
    sparkle: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3z"/></svg>',
    shield: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg>',
    clip: '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48"/></svg>',
    eye: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/></svg>',
    download: '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>',
    bell: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9"/><path d="M10 21h4"/></svg>',
    bellFilled: '<svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9z"/><path d="M10 21h4" fill="none"/></svg>',
  };

  function toast(msg) {
    const el = document.getElementById("toast");
    if (!el) return;
    el.textContent = msg;
    el.classList.add("show");
    clearTimeout(el._t);
    el._t = setTimeout(() => el.classList.remove("show"), 2600);
  }

  function appDialog({ title, message, input, confirmLabel = "Confirm", danger = false }) {
    return new Promise((resolve) => {
      const backdrop = document.createElement("div");
      backdrop.className = "modal-backdrop open app-dialog-backdrop";
      const inputMarkup = input
        ? '<input class="input app-dialog-input" type="' + esc(input.type || "text") +
          '" value="' + esc(input.value || "") + '" placeholder="' + esc(input.placeholder || "") + '">'
        : "";
      backdrop.innerHTML =
        '<div class="modal-card app-dialog-card" role="dialog" aria-modal="true" aria-labelledby="app-dialog-title" aria-describedby="app-dialog-message">' +
        '<div class="modal-head"><strong id="app-dialog-title">' + esc(title || "") + '</strong></div>' +
        '<div class="app-dialog-body"><p id="app-dialog-message">' + esc(message || "") + '</p>' + inputMarkup + '</div>' +
        '<div class="app-dialog-actions"><button type="button" class="pill-btn" data-dialog-cancel>Cancel</button>' +
        '<button type="button" class="pill-btn ' + (danger ? "danger" : "primary") +
        '" data-dialog-confirm>' + esc(confirmLabel) + "</button></div></div>";
      document.body.append(backdrop);
      const field = backdrop.querySelector(".app-dialog-input");
      const cancel = backdrop.querySelector("[data-dialog-cancel]");
      const confirm = backdrop.querySelector("[data-dialog-confirm]");
      let settled = false;
      const finish = (value) => {
        if (settled) return;
        settled = true;
        document.removeEventListener("keydown", onKeydown, true);
        backdrop.remove();
        resolve(value);
      };
      const onKeydown = (event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopImmediatePropagation();
          finish(null);
        } else if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          event.stopImmediatePropagation();
          finish(input ? field.value : true);
        } else if (event.key === "Tab") {
          const focusable = [field, cancel, confirm].filter(Boolean);
          const current = focusable.indexOf(document.activeElement);
          const next = (current + (event.shiftKey ? -1 : 1) + focusable.length) % focusable.length;
          event.preventDefault();
          focusable[next].focus();
        }
      };
      document.addEventListener("keydown", onKeydown, true);
      backdrop.addEventListener("click", (event) => {
        if (event.target === backdrop) finish(null);
      });
      cancel.addEventListener("click", () => finish(null));
      confirm.addEventListener("click", () => finish(input ? field.value : true));
      (field || confirm).focus();
    });
  }

  /* 1. Persistent Theme (default dark; never resets on PJAX) */
  function applyTheme(mode) {
    const val = mode || localStorage.getItem("mg_theme") || "dark";
    localStorage.setItem("mg_theme", val);
    if (val === "system") {
      document.documentElement.removeAttribute("data-theme");
    } else {
      document.documentElement.setAttribute("data-theme", val);
    }
    document.querySelectorAll("[data-set-theme]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.setTheme === val);
    });
  }
  applyTheme();
  const setupHostname = document.getElementById("setup-hostname");
  const setupDomainSuffix = document.getElementById("setup-domain-suffix");
  if (setupHostname && setupDomainSuffix) {
    const updateSetupDomainSuffix = () => {
      setupDomainSuffix.textContent = `@${setupHostname.value.trim() || "example.com"}`;
    };
    setupHostname.addEventListener("input", updateSetupDomainSuffix);
    updateSetupDomainSuffix();
  }
  const onboardingForm = document.querySelector('form[action="/onboarding"]');
  if (onboardingForm) {
    onboardingForm.addEventListener("submit", () => {
      const selectedTheme = onboardingForm.elements.theme?.value;
      if (selectedTheme) applyTheme(selectedTheme);
    });
  }

  /* 1b. Responsive Viewport Sync (Desktop full/mini, Tablet auto-mini, Mobile hamburger drawer) */
  let userSidebarPref = localStorage.getItem("mg_sidebar_mini");
  function syncViewportMode() {
    const w = window.innerWidth;
    if (w <= 767) {
      document.body.classList.remove("sidebar-mini", "sidebar-expanded-tablet");
    } else if (w <= 1099) {
      document.body.classList.remove("drawer-open");
      if (userSidebarPref === "expanded-tablet") {
        document.body.classList.remove("sidebar-mini");
        document.body.classList.add("sidebar-expanded-tablet");
      } else {
        document.body.classList.add("sidebar-mini");
        document.body.classList.remove("sidebar-expanded-tablet");
      }
    } else {
      document.body.classList.remove("drawer-open", "reader-open", "sidebar-expanded-tablet");
      document.body.classList.toggle("sidebar-mini", userSidebarPref === "1");
    }
  }
  syncViewportMode();
  window.addEventListener("resize", syncViewportMode);

  /* Format timestamps & time-only labels */
  function formatTimestamps() {
    document.querySelectorAll("[data-ts]").forEach((el) => {
      const ts = Number(el.dataset.ts);
      if (!ts) return;
      const d = new Date(ts * 1000);
      const now = new Date();
      const sameDay = d.toDateString() === now.toDateString();
      el.textContent = sameDay
        ? d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
        : d.toLocaleDateString([], { month: "short", day: "numeric" });
      el.title = d.toLocaleString();
    });
    document.querySelectorAll("[data-time-only]").forEach((el) => {
      const ts = Number(el.dataset.timeOnly);
      if (!ts) return;
      const d = new Date(ts * 1000);
      el.textContent = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    });
  }

  function initials(name) {
    return (
      String(name || "M")
        .trim()
        .split(/\s+/)
        .slice(0, 2)
        .map((p) => (p[0] || "").toUpperCase())
        .join("") || "M"
    );
  }

  function formatBytes(b) {
    if (b < 1024) return b + " B";
    if (b < 1048576) return (b / 1024).toFixed(1) + " KB";
    return (b / 1048576).toFixed(1) + " MB";
  }

  /* 2. AI Assistant Sidebar state */
  let aiContext = { id: null, subject: null };
  let aiConversationId = null;
  let aiJobPollTimer = null;
  let aiPendingAttachments = [];
  let aiAttachmentCounter = 0;
  let aiAttachmentFeedback = "";
  let aiMentionTimer = null;
  let aiMentionRequest = 0;
  let aiMentionState = null;
  let aiMentionActiveIndex = -1;

  function setAiContext(id, subject) {
    aiContext = { id, subject };
    const pill = document.getElementById("ai-ctx-pill");
    const lbl = document.getElementById("ai-ctx-label");
    if (pill && lbl) {
      if (id && subject) {
        lbl.textContent = "Current email: " + subject;
        pill.style.display = "inline-flex";
      } else {
        pill.style.display = "none";
      }
    }
  }

  function aiInlineAttachmentUrl(url) {
    if (!url) return "";
    return `${url}${String(url).includes("?") ? "&" : "?"}disposition=inline`;
  }

  function renderAiMessageAttachments(container, attachments) {
    container.querySelector(".ai-message-attachments")?.remove();
    if (!Array.isArray(attachments) || !attachments.length) return;
    const row = document.createElement("div");
    row.className = "ai-message-attachments";
    for (const attachment of attachments) {
      const name = String(attachment.filename || attachment.label || "Attachment");
      const contentType = String(attachment.content_type || "");
      const mime = contentType.split(";", 1)[0].trim().toLowerCase();
      const chip = document.createElement("div");
      chip.className = "ai-chip ai-message-attachment";
      if (mime.startsWith("image/") && attachment.url) {
        const preview = document.createElement("button");
        preview.type = "button";
        preview.className = "ai-message-image";
        preview.dataset.previewUrl = aiInlineAttachmentUrl(attachment.url);
        preview.dataset.previewName = name;
        preview.dataset.previewMime = mime;
        preview.setAttribute("aria-label", `Preview ${name}`);
        const image = document.createElement("img");
        image.className = "ai-chip-thumb";
        image.src = aiInlineAttachmentUrl(attachment.url);
        image.alt = name;
        image.loading = "lazy";
        preview.appendChild(image);
        chip.appendChild(preview);
      } else {
        const type = document.createElement("span");
        type.className = "ai-chip-type";
        type.textContent = attachment.kind === "quote"
          ? "Quote"
          : mime === "application/pdf" ? "PDF" : "File";
        chip.appendChild(type);
      }
      const title = document.createElement("span");
      title.className = "ai-chip-label ai-message-attachment-name";
      title.textContent = name;
      chip.appendChild(title);
      if (attachment.kind === "quote" && attachment.excerpt) {
        const excerpt = document.createElement("span");
        excerpt.className = "ai-message-attachment-excerpt";
        excerpt.textContent = String(attachment.excerpt);
        chip.appendChild(excerpt);
      }
      row.appendChild(chip);
    }
    container.appendChild(row);
  }

  function renderAiPendingAttachments() {
    const row = document.getElementById("ai-chips");
    if (!row) return;
    row.replaceChildren();
    if (aiAttachmentFeedback) {
      const feedback = document.createElement("div");
      feedback.className = "ai-chip-feedback";
      feedback.setAttribute("role", "status");
      feedback.textContent = aiAttachmentFeedback;
      row.appendChild(feedback);
    }
    for (const attachment of aiPendingAttachments) {
      const chip = document.createElement("div");
      chip.className = "ai-chip";
      if (attachment.status === "uploading") chip.classList.add("uploading");
      if (attachment.status === "error") chip.classList.add("error");
      const imageUrl = attachment.content_type?.startsWith("image/") && attachment.url
        ? aiInlineAttachmentUrl(attachment.url)
        : "";
      if (imageUrl) {
        const image = document.createElement("img");
        image.className = "ai-chip-thumb";
        image.src = imageUrl;
        image.alt = "";
        image.loading = "lazy";
        chip.appendChild(image);
      } else {
        const type = document.createElement("span");
        type.className = "ai-chip-type";
        type.textContent = attachment.kind === "quote"
          ? "Quote"
          : attachment.content_type === "application/pdf" ? "PDF" : "File";
        chip.appendChild(type);
      }
      const label = document.createElement("span");
      label.className = "ai-chip-label";
      label.textContent = attachment.kind === "quote"
        ? (attachment.label || "Quoted text")
        : (attachment.filename || "Attachment");
      chip.appendChild(label);
      if (attachment.status === "uploading") {
        const spinner = document.createElement("span");
        spinner.className = "ai-chip-spinner";
        spinner.setAttribute("aria-label", "Uploading");
        chip.appendChild(spinner);
      } else if (attachment.status === "error") {
        const error = document.createElement("span");
        error.className = "ai-chip-error";
        error.textContent = attachment.error || "Upload failed";
        chip.appendChild(error);
      }
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "ai-chip-remove";
      remove.setAttribute("aria-label", `Remove ${attachment.filename || attachment.label || "attachment"}`);
      remove.textContent = "×";
      remove.addEventListener("click", () => removeAiPendingAttachment(attachment.clientId));
      chip.appendChild(remove);
      row.appendChild(chip);
    }
    row.hidden = !aiAttachmentFeedback && !aiPendingAttachments.length;
    const form = document.getElementById("ai-chat-form");
    const input = document.getElementById("ai-prompt-input");
    const send = form?.querySelector('button[type="submit"]');
    const busy = aiPendingAttachments.some((attachment) => attachment.status === "uploading");
    const hasReady = aiPendingAttachments.some((attachment) => attachment.status === "ready");
    if (send) send.disabled = busy || (!input?.value.trim() && !hasReady);
  }

  function removeAiPendingAttachment(clientId) {
    const attachment = aiPendingAttachments.find((item) => item.clientId === clientId);
    if (!attachment) return;
    aiPendingAttachments = aiPendingAttachments.filter((item) => item.clientId !== clientId);
    renderAiPendingAttachments();
    if (attachment.kind === "upload" && attachment.id) {
      fetch(`/api/ai/uploads/${encodeURIComponent(attachment.id)}`, { method: "DELETE" });
    }
  }

  function clearAiPendingAttachments(deleteUploads) {
    const previous = aiPendingAttachments;
    aiPendingAttachments = [];
    aiAttachmentFeedback = "";
    const fileInput = document.getElementById("ai-file-input");
    if (fileInput) fileInput.value = "";
    renderAiPendingAttachments();
    if (deleteUploads) {
      for (const attachment of previous) {
        if (attachment.kind === "upload" && attachment.id) {
          fetch(`/api/ai/uploads/${encodeURIComponent(attachment.id)}`, { method: "DELETE" });
        }
      }
    }
  }

  function aiFileType(file) {
    const extension = String(file.name || "").toLowerCase().split(".").pop();
    const imageExtensions = {
      png: ["image/png", 5 * 1024 * 1024],
      jpg: ["image/jpeg", 5 * 1024 * 1024],
      jpeg: ["image/jpeg", 5 * 1024 * 1024],
      gif: ["image/gif", 5 * 1024 * 1024],
      webp: ["image/webp", 5 * 1024 * 1024],
    };
    const imageMimes = ["image/png", "image/jpeg", "image/gif", "image/webp"];
    if (imageMimes.includes(file.type) || imageExtensions[extension]) {
      const expected = imageExtensions[extension];
      return {
        contentType: imageMimes.includes(file.type) ? file.type : expected[0],
        maxBytes: 5 * 1024 * 1024,
        text: false,
      };
    }
    if (file.type === "application/pdf" || extension === "pdf") {
      return { contentType: "application/pdf", maxBytes: 10 * 1024 * 1024, text: false };
    }
    const textTypes = {
      txt: "text/plain",
      csv: "text/csv",
      md: "text/markdown",
      json: "application/json",
    };
    if (textTypes[extension]) {
      return { contentType: textTypes[extension], maxBytes: 1024 * 1024, text: true };
    }
    return null;
  }

  async function uploadAiFile(file, clientId, type) {
    try {
      if (type.text) {
        const bytes = await file.arrayBuffer();
        new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      }
      if (!aiPendingAttachments.some((item) => item.clientId === clientId)) return;
      const response = await fetch(`/api/ai/uploads?filename=${encodeURIComponent(file.name)}`, {
        method: "POST",
        headers: { "Content-Type": file.type || type.contentType },
        body: file,
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(data.message || data.error || "Upload failed");
      const index = aiPendingAttachments.findIndex((item) => item.clientId === clientId);
      if (index < 0) {
        fetch(`/api/ai/uploads/${encodeURIComponent(data.id)}`, { method: "DELETE" });
        return;
      }
      aiPendingAttachments[index] = { ...aiPendingAttachments[index], ...data, kind: "upload", status: "ready" };
      aiAttachmentFeedback = "";
      renderAiPendingAttachments();
    } catch (error) {
      const attachment = aiPendingAttachments.find((item) => item.clientId === clientId);
      if (!attachment) return;
      attachment.status = "error";
      attachment.error = error instanceof Error ? error.message : "Upload failed";
      renderAiPendingAttachments();
    }
  }

  function addAiFiles(files) {
    aiAttachmentFeedback = "";
    for (const file of files) {
      if (aiPendingAttachments.length >= 5) {
        aiAttachmentFeedback = "A message can include up to five attachments.";
        break;
      }
      const clientId = `ai-upload-${++aiAttachmentCounter}`;
      const type = aiFileType(file);
      if (!type) {
        aiPendingAttachments.push({
          clientId,
          kind: "error",
          filename: file.name || "Attachment",
          status: "error",
          error: "This file type can't be sent to the assistant.",
        });
        continue;
      }
      if (file.size === 0 || file.size > type.maxBytes) {
        const limit = type.maxBytes / 1024 / 1024;
        aiPendingAttachments.push({
          clientId,
          kind: "error",
          filename: file.name || "Attachment",
          status: "error",
          error: file.size === 0 ? "The file is empty." : `Maximum size is ${limit} MiB.`,
        });
        continue;
      }
      aiPendingAttachments.push({
        clientId,
        kind: "upload",
        filename: file.name || "Attachment",
        content_type: type.contentType,
        status: "uploading",
      });
      void uploadAiFile(file, clientId, type);
    }
    renderAiPendingAttachments();
  }

  function aiAttachmentReferences() {
    return aiPendingAttachments
      .filter((attachment) => attachment.status === "ready")
      .map((attachment) => {
        if (attachment.kind === "upload") return { kind: "upload", id: attachment.id };
        if (attachment.kind === "mail_attachment") {
          return { kind: "mail_attachment", id: attachment.id };
        }
        return {
          kind: "quote",
          text: attachment.text,
          source_message_id: attachment.source_message_id || null,
          label: attachment.label || "Quoted text",
        };
      });
  }

  function closeAiMention() {
    clearTimeout(aiMentionTimer);
    aiMentionTimer = null;
    aiMentionRequest += 1;
    aiMentionState = null;
    aiMentionActiveIndex = -1;
    const popover = document.getElementById("ai-mention-popover");
    const input = document.getElementById("ai-prompt-input");
    if (popover) popover.hidden = true;
    input?.setAttribute("aria-expanded", "false");
  }

  function positionAiMentionPopover() {
    const popover = document.getElementById("ai-mention-popover");
    const form = document.getElementById("ai-chat-form");
    if (!popover || !form || popover.hidden) return;
    const rect = form.getBoundingClientRect();
    const margin = 8;
    const width = Math.min(rect.width, window.innerWidth - margin * 2);
    const left = Math.max(
      margin,
      Math.min(rect.left, window.innerWidth - width - margin),
    );
    const bottom = Math.max(
      margin,
      Math.min(window.innerHeight - rect.top + 6, window.innerHeight - margin),
    );
    popover.style.width = `${width}px`;
    popover.style.left = `${left}px`;
    popover.style.bottom = `${bottom}px`;
    popover.style.top = "auto";
    popover.style.maxHeight = `${Math.max(
      0,
      Math.min(320, window.innerHeight * 0.44, rect.top - margin - 6),
    )}px`;
  }

  function renderAiMentionResults(items, loading = false) {
    const popover = document.getElementById("ai-mention-popover");
    if (!popover) return;
    popover.replaceChildren();
    if (loading) {
      const status = document.createElement("div");
      status.className = "ai-mention-empty";
      status.textContent = "Searching attachments…";
      popover.appendChild(status);
      positionAiMentionPopover();
      return;
    }
    if (!items.length) {
      const empty = document.createElement("div");
      empty.className = "ai-mention-empty";
      empty.textContent = "No matching mail attachments";
      popover.appendChild(empty);
      positionAiMentionPopover();
      return;
    }
    items.forEach((item, index) => {
      const option = document.createElement("button");
      option.type = "button";
      option.className = "ai-mention-item";
      option.setAttribute("role", "option");
      option.setAttribute("aria-selected", String(index === aiMentionActiveIndex));
      option.disabled = item.readable !== true;
      option.dataset.aiMentionIndex = String(index);
      const copy = document.createElement("span");
      copy.className = "ai-mention-copy";
      const filename = document.createElement("strong");
      filename.className = "ai-mention-name";
      filename.textContent = item.filename || "Attachment";
      const context = document.createElement("span");
      context.className = "ai-mention-context";
      context.textContent = [item.subject, item.sender].filter(Boolean).join(" · ");
      copy.append(filename, context);
      const size = document.createElement("span");
      size.className = "ai-mention-size";
      size.textContent = formatBytes(Number(item.size_bytes) || 0);
      option.append(copy, size);
      if (item.reason) {
        const reason = document.createElement("span");
        reason.className = "ai-mention-reason";
        reason.textContent = item.reason;
        option.appendChild(reason);
      }
      popover.appendChild(option);
    });
    positionAiMentionPopover();
  }

  function selectAiMention(item) {
    if (!item || item.readable !== true) return;
    if (aiPendingAttachments.length >= 5) {
      aiAttachmentFeedback = "A message can include up to five attachments.";
      renderAiPendingAttachments();
      closeAiMention();
      return;
    }
    const input = document.getElementById("ai-prompt-input");
    if (input && aiMentionState) {
      input.value =
        input.value.slice(0, aiMentionState.start) +
        input.value.slice(aiMentionState.end);
      input.setSelectionRange(aiMentionState.start, aiMentionState.start);
    }
    aiAttachmentFeedback = "";
    aiPendingAttachments.push({
      clientId: `ai-mention-${++aiAttachmentCounter}`,
      kind: "mail_attachment",
      id: item.id,
      filename: item.filename || "Attachment",
      content_type: item.content_type || "",
      size_bytes: Number(item.size_bytes) || 0,
      url: `/api/attachments/${encodeURIComponent(item.id)}`,
      status: "ready",
    });
    closeAiMention();
    renderAiPendingAttachments();
    input?.focus();
  }

  function updateAiMention() {
    const input = document.getElementById("ai-prompt-input");
    const popover = document.getElementById("ai-mention-popover");
    if (!input || !popover) return;
    const cursor = input.selectionStart ?? input.value.length;
    const prefix = input.value.slice(0, cursor);
    const match = prefix.match(/(?:^|\s)@([^\s]*)$/);
    if (!match) {
      closeAiMention();
      return;
    }
    const start = cursor - match[1].length - 1;
    aiMentionState = { start, end: cursor, query: match[1], items: [] };
    aiMentionActiveIndex = -1;
    popover.hidden = false;
    input.setAttribute("aria-expanded", "true");
    positionAiMentionPopover();
    renderAiMentionResults([], true);
    const requestId = ++aiMentionRequest;
    clearTimeout(aiMentionTimer);
    aiMentionTimer = setTimeout(async () => {
      const params = new URLSearchParams({ q: match[1] });
      if (aiContext.id) params.set("message_id", aiContext.id);
      try {
        const response = await fetch(`/api/ai/attachment-search?${params}`);
        const data = await response.json().catch(() => ({}));
        if (requestId !== aiMentionRequest || !aiMentionState) return;
        if (!response.ok) {
          aiMentionState.items = [];
          renderAiMentionResults([]);
          return;
        }
        aiMentionState.items = Array.isArray(data.attachments) ? data.attachments : [];
        renderAiMentionResults(aiMentionState.items);
      } catch {
        if (requestId === aiMentionRequest && aiMentionState) {
          aiMentionState.items = [];
          renderAiMentionResults([]);
        }
      }
    }, 150);
  }

  function selectedAiQuote() {
    const selection = window.getSelection();
    if (!selection || selection.isCollapsed || !selection.rangeCount) return null;
    const range = selection.getRangeAt(0);
    const ancestor = range.commonAncestorContainer;
    const element = ancestor.nodeType === Node.ELEMENT_NODE
      ? ancestor
      : ancestor.parentElement;
    const body = element?.closest(".email-body");
    if (!body || !body.contains(range.startContainer) || !body.contains(range.endContainer)) return null;
    const text = selection.toString().trim();
    if (!text) return null;
    const action = body.closest("#reader-panel, .page-pane")?.querySelector(
      "#reader-ask-ai, #ai-open-for-msg",
    ) || document.querySelector("#reader-ask-ai, #ai-open-for-msg");
    return {
      text: Array.from(text).slice(0, 20_000).join(""),
      truncated: Array.from(text).length > 20_000,
      id: body.dataset.messageId || action?.dataset.msgId || null,
      subject: body.dataset.messageSubject || action?.dataset.msgSubject || "Quoted text",
      rect: range.getBoundingClientRect(),
    };
  }

  function hideAiQuoteButton() {
    const button = document.getElementById("ai-quote-btn");
    if (button) button.hidden = true;
  }

  function updateAiQuoteButton() {
    const button = document.getElementById("ai-quote-btn");
    const quote = selectedAiQuote();
    if (!button || !quote) {
      hideAiQuoteButton();
      return;
    }
    const width = Math.min(180, window.innerWidth - 24);
    button.style.left = `${Math.max(12, Math.min(quote.rect.left, window.innerWidth - width - 12))}px`;
    button.style.top = `${Math.max(8, Math.min(quote.rect.bottom + 8, window.innerHeight - 48))}px`;
    button.hidden = false;
  }

  function addAiQuote(quote = selectedAiQuote()) {
    if (!quote) return false;
    if (aiPendingAttachments.length >= 5) {
      aiAttachmentFeedback = "A message can include up to five attachments.";
      renderAiPendingAttachments();
      hideAiQuoteButton();
      return true;
    }
    aiAttachmentFeedback = "";
    aiPendingAttachments.push({
      clientId: `ai-quote-${++aiAttachmentCounter}`,
      kind: "quote",
      text: quote.text,
      source_message_id: quote.id,
      label: quote.subject || "Quoted text",
      filename: quote.subject || "Quoted text",
      content_type: "text/plain",
      status: "ready",
    });
    setAiContext(quote.id, quote.subject);
    renderAiPendingAttachments();
    hideAiQuoteButton();
    document.body.classList.add("ai-open");
    document.getElementById("ai-prompt-input")?.focus();
    if (quote.truncated) toast("Quote shortened to 20,000 characters.");
    return true;
  }

  function renderAiApproval(approval, container) {
    if (!approval || !approval.id || !container) return;
    const card = document.createElement("section");
    card.className = "ai-approval-card";
    const heading = document.createElement("strong");
    heading.textContent = "Send approval required";
    const recipient = document.createElement("p");
    recipient.textContent = "To: " + (approval.to || "—");
    const subject = document.createElement("p");
    subject.textContent = "Subject: " + (approval.subject || "(no subject)");
    const body = document.createElement("p");
    body.textContent = approval.body_text || "";
    const actions = document.createElement("div");
    actions.className = "ai-approval-actions";
    if (approval.status === "pending" || !approval.status) {
      for (const [approve, label, icon] of [[true, "Approve send", "✓"], [false, "Reject send", "×"]]) {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "ico-btn sm";
        button.title = label;
        button.setAttribute("aria-label", label);
        button.textContent = icon;
        button.dataset.agentApproval = approval.id;
        button.dataset.agentDecision = String(approve);
        actions.appendChild(button);
      }
    } else {
      const status = document.createElement("span");
      status.className = "muted";
      status.textContent = approval.status === "approved" ? "Approved" : "Rejected";
      actions.appendChild(status);
    }
    card.append(heading, recipient, subject);
    if (approval.body_text) card.appendChild(body);
    card.appendChild(actions);
    container.appendChild(card);
  }

  function renderAiMarkdown(el, text) {
    const lines = String(text ?? "").replace(/\r\n?/g, "\n").split("\n");
    el.replaceChildren();
    let paragraphLines = [];
    let activeList = null;
    let fencedLines = null;

    function appendText(parent, value) {
      if (!value) return;
      const textSpan = document.createElement("span");
      textSpan.textContent = value;
      parent.appendChild(textSpan);
    }

    function renderInline(parent, value) {
      let index = 0;
      let plainText = "";
      const flushText = () => {
        appendText(parent, plainText);
        plainText = "";
      };
      const appendFormatted = (tagName, content) => {
        flushText();
        const formatted = document.createElement(tagName);
        renderInline(formatted, content);
        parent.appendChild(formatted);
      };
      const isWordCharacter = (character) => Boolean(character && /[\p{L}\p{N}]/u.test(character));

      while (index < value.length) {
        const remaining = value.slice(index);
        let match = remaining.match(/^\*\*(.+?)\*\*/);
        if (!match) match = remaining.match(/^__(.+?)__/);
        if (match) {
          appendFormatted("strong", match[1]);
          index += match[0].length;
          continue;
        }

        match = remaining.match(/^`([^`]+)`/);
        if (match) {
          flushText();
          const code = document.createElement("code");
          code.textContent = match[1];
          parent.appendChild(code);
          index += match[0].length;
          continue;
        }

        if (value[index] === "[") {
          const labelEnd = value.indexOf("](", index + 1);
          const linkEnd = labelEnd < 0 ? -1 : value.indexOf(")", labelEnd + 2);
          if (labelEnd > index + 1 && linkEnd > labelEnd + 2) {
            const label = value.slice(index + 1, labelEnd);
            const href = value.slice(labelEnd + 2, linkEnd);
            if (/^(https?:\/\/|\/)/i.test(href)) {
              flushText();
              const link = document.createElement("a");
              link.setAttribute("href", href);
              link.target = "_blank";
              link.rel = "noopener noreferrer";
              renderInline(link, label);
              parent.appendChild(link);
            } else {
              plainText += value.slice(index, linkEnd + 1);
            }
            index = linkEnd + 1;
            continue;
          }
        }

        if (value[index] === "*" && value[index + 1] !== "*") {
          match = remaining.match(/^\*([^*]+?)\*(?!\*)/);
          if (match) {
            appendFormatted("em", match[1]);
            index += match[0].length;
            continue;
          }
        }

        if (value[index] === "_" && value[index + 1] !== "_" && !isWordCharacter(value[index - 1])) {
          match = remaining.match(/^_([^_]+)_/);
          if (match) {
            const afterDelimiter = value[index + match[0].length];
            if (afterDelimiter !== "_" && !isWordCharacter(afterDelimiter)) {
              appendFormatted("em", match[1]);
              index += match[0].length;
              continue;
            }
          }
        }

        plainText += value[index];
        index += 1;
      }
      flushText();
    }

    function appendParagraph() {
      if (!paragraphLines.length) return;
      const paragraph = document.createElement("p");
      paragraphLines.forEach((line, index) => {
        if (index) paragraph.appendChild(document.createElement("br"));
        renderInline(paragraph, line);
      });
      el.appendChild(paragraph);
      paragraphLines = [];
    }

    function appendCodeBlock(codeLines) {
      const pre = document.createElement("pre");
      const code = document.createElement("code");
      code.textContent = codeLines.join("\n");
      pre.appendChild(code);
      el.appendChild(pre);
    }

    for (const line of lines) {
      if (fencedLines !== null) {
        if (/^\s*```\s*$/.test(line)) {
          appendCodeBlock(fencedLines);
          fencedLines = null;
        } else {
          fencedLines.push(line);
        }
        continue;
      }

      if (/^\s*```/.test(line)) {
        appendParagraph();
        activeList = null;
        fencedLines = [];
        continue;
      }

      if (!line.trim()) {
        appendParagraph();
        activeList = null;
        continue;
      }

      const heading = line.match(/^ {0,3}#{1,3}[ \t]+(.*)$/);
      if (heading) {
        appendParagraph();
        activeList = null;
        const paragraph = document.createElement("p");
        paragraph.className = "ai-md-h";
        renderInline(paragraph, heading[1]);
        el.appendChild(paragraph);
        continue;
      }

      const unordered = line.match(/^\s*[-*•]\s+(.*)$/);
      const ordered = line.match(/^\s*(\d+)[.)]\s+(.*)$/);
      if (unordered || ordered) {
        appendParagraph();
        const type = ordered ? "ol" : "ul";
        if (!activeList || activeList.tagName.toLowerCase() !== type) {
          activeList = document.createElement(type);
          if (ordered && Number(ordered[1]) > 1) activeList.start = Number(ordered[1]);
          el.appendChild(activeList);
        }
        const item = document.createElement("li");
        renderInline(item, unordered ? unordered[1] : ordered[2]);
        activeList.appendChild(item);
        continue;
      }

      activeList = null;
      paragraphLines.push(line);
    }

    if (fencedLines !== null) appendCodeBlock(fencedLines);
    appendParagraph();
  }

  function renderAiStoredMessage(message, approvals) {
    const box = document.getElementById("ai-messages");
    if (!box) return;
    const item = document.createElement("div");
    const providerError = message.role === "assistant"
      && typeof message.content === "string"
      && message.content.startsWith("AI provider error:");
    item.className = "ai-msg " + (message.role === "user" ? "user" : "assistant") + (providerError ? " error" : "");
    if (message.role === "assistant" && !providerError) {
      renderAiMarkdown(item, message.content || "");
    } else {
      item.textContent = message.content || "";
    }
    if (message.role === "user") {
      renderAiMessageAttachments(item, message.attachments || []);
    }
    const trace = Array.isArray(message.tool_trace) ? message.tool_trace : [];
    if (trace.length) {
      const details = document.createElement("details");
      details.className = "ai-tool-trace";
      const summary = document.createElement("summary");
      summary.textContent = "Tool-call trace · " + trace.length;
      const pre = document.createElement("pre");
      pre.textContent = JSON.stringify(trace, null, 2);
      details.append(summary, pre);
      item.appendChild(details);
    }
    box.appendChild(item);
    if (message.role === "assistant") {
      for (const approval of approvals || []) {
        renderAiApproval(approval, item);
      }
    }
  }

  async function refreshAiHistory() {
    const popover = document.getElementById("ai-history-popover");
    if (!popover) return;
    const response = await fetch("/api/agent/conversations");
    if (!response.ok) return;
    const data = await response.json();
    popover.replaceChildren();
    const conversations = data.conversations || [];
    if (!conversations.length) {
      const empty = document.createElement("div");
      empty.className = "ai-history-empty";
      empty.textContent = "No conversations yet";
      popover.appendChild(empty);
      return;
    }
    for (const conversation of conversations) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "ai-history-item";
      button.textContent = conversation.title || "New chat";
      button.dataset.agentConversation = conversation.id;
      button.setAttribute("aria-current", String(conversation.id === aiConversationId));
      popover.appendChild(button);
    }
  }

  async function loadAiConversation(id) {
    const response = await fetch("/api/agent/conversations/" + encodeURIComponent(id));
    if (!response.ok) return;
    const data = await response.json();
    aiConversationId = data.id;
    const box = document.getElementById("ai-messages");
    const empty = document.getElementById("ai-empty-state");
    if (empty) empty.style.display = "none";
    if (box) {
      box.replaceChildren();
      const messages = data.messages || [];
      const lastAssistant = messages.findLastIndex((message) => message.role === "assistant");
      for (const [index, message] of messages.entries()) {
        renderAiStoredMessage(message, index === lastAssistant ? (data.approvals || []) : []);
      }
      if (lastAssistant < 0) {
        for (const approval of data.approvals || []) {
          if (approval.status === "pending") renderAiApproval(approval, box);
        }
      }
      box.parentElement.scrollTop = box.parentElement.scrollHeight;
    }
    await refreshAiHistory();
  }

  function initAiAssistant() {
    const sidebar = document.getElementById("ai-sidebar");
    if (!sidebar || sidebar.dataset.agentInitialized) return;
    sidebar.dataset.agentInitialized = "true";
    const promptInput = document.getElementById("ai-prompt-input");
    const fileInput = document.getElementById("ai-file-input");
    const mentionPopover = document.getElementById("ai-mention-popover");
    renderAiPendingAttachments();
    document.getElementById("ai-attach-btn")?.addEventListener("click", () => fileInput?.click());
    fileInput?.addEventListener("change", () => {
      addAiFiles(Array.from(fileInput.files || []));
      fileInput.value = "";
    });
    promptInput?.addEventListener("input", () => {
      updateAiMention();
      positionAiMentionPopover();
      renderAiPendingAttachments();
    });
    promptInput?.addEventListener("paste", (event) => {
      const files = Array.from(event.clipboardData?.files || []);
      if (!files.length) return;
      event.preventDefault();
      addAiFiles(files);
    });
    promptInput?.addEventListener("keydown", (event) => {
      if (!mentionPopover || mentionPopover.hidden || !aiMentionState) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeAiMention();
        return;
      }
      const items = aiMentionState.items || [];
      const readable = items
        .map((item, index) => item.readable === true ? index : -1)
        .filter((index) => index >= 0);
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        if (!readable.length) return;
        event.preventDefault();
        const direction = event.key === "ArrowDown" ? 1 : -1;
        const current = readable.indexOf(aiMentionActiveIndex);
        aiMentionActiveIndex = readable[
          (current + direction + readable.length) % readable.length
        ];
        renderAiMentionResults(items);
      } else if (event.key === "Enter" || event.key === "Tab") {
        const index = readable.includes(aiMentionActiveIndex)
          ? aiMentionActiveIndex
          : readable[0];
        if (index !== undefined) {
          event.preventDefault();
          selectAiMention(items[index]);
        }
      }
    });
    mentionPopover?.addEventListener("click", (event) => {
      const option = event.target.closest("[data-ai-mention-index]");
      if (!option || option.disabled || !aiMentionState) return;
      selectAiMention(aiMentionState.items[Number(option.dataset.aiMentionIndex)]);
    });
    document.addEventListener("pointerdown", (event) => {
      if (
        !event.target.closest("#ai-mention-popover") &&
        !event.target.closest("#ai-prompt-input")
      ) {
        closeAiMention();
      }
    });
    window.addEventListener("resize", positionAiMentionPopover);
    sidebar.addEventListener("dragover", (event) => {
      if (!Array.from(event.dataTransfer?.types || []).includes("Files")) return;
      event.preventDefault();
      sidebar.classList.add("ai-drop-active");
    });
    sidebar.addEventListener("dragleave", (event) => {
      if (!sidebar.contains(event.relatedTarget)) sidebar.classList.remove("ai-drop-active");
    });
    sidebar.addEventListener("drop", (event) => {
      const files = Array.from(event.dataTransfer?.files || []);
      if (!files.length) return;
      event.preventDefault();
      sidebar.classList.remove("ai-drop-active");
      addAiFiles(files);
    });
    const quoteButton = document.getElementById("ai-quote-btn");
    quoteButton?.addEventListener("pointerdown", (event) => event.preventDefault());
    quoteButton?.addEventListener("click", () => addAiQuote());
    document.addEventListener("selectionchange", updateAiQuoteButton);
    window.addEventListener("scroll", hideAiQuoteButton, true);
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        closeAiMention();
        hideAiQuoteButton();
      }
    });
    const historyButton = document.getElementById("ai-history-btn");
    const historyPopover = document.getElementById("ai-history-popover");
    historyButton?.addEventListener("click", async () => {
      if (!historyPopover) return;
      historyPopover.hidden = !historyPopover.hidden;
      historyButton.setAttribute("aria-expanded", String(!historyPopover.hidden));
      if (!historyPopover.hidden) await refreshAiHistory();
    });
    document.getElementById("ai-new-chat-btn")?.addEventListener("click", () => {
      if (aiJobPollTimer) clearInterval(aiJobPollTimer);
      aiJobPollTimer = null;
      aiConversationId = null;
      clearAiPendingAttachments(true);
      const box = document.getElementById("ai-messages");
      const empty = document.getElementById("ai-empty-state");
      if (box) box.replaceChildren();
      if (empty) empty.style.display = "";
      if (historyPopover) historyPopover.hidden = true;
      historyButton?.setAttribute("aria-expanded", "false");
      refreshAiHistory();
      document.getElementById("ai-prompt-input")?.focus();
    });
    historyPopover?.addEventListener("click", (event) => {
      const button = event.target.closest("[data-agent-conversation]");
      if (!button) return;
      historyPopover.hidden = true;
      historyButton?.setAttribute("aria-expanded", "false");
      loadAiConversation(button.dataset.agentConversation);
    });
    sidebar.addEventListener("click", async (event) => {
      const button = event.target.closest("[data-agent-approval]");
      if (!button) return;
      button.disabled = true;
      const response = await fetch("/api/agent/approvals/" + encodeURIComponent(button.dataset.agentApproval) + "/decision", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ approve: button.dataset.agentDecision === "true" }),
      });
      const data = await response.json().catch(() => ({}));
      if (response.ok && aiConversationId) await loadAiConversation(aiConversationId);
      else {
        button.disabled = false;
        toast(data.error || "Could not update send approval");
      }
    });
    refreshAiHistory();
  }

  async function sendAiPrompt(promptText) {
    const text = (promptText || "").trim();
    const attachments = aiAttachmentReferences();
    if (
      aiPendingAttachments.some((attachment) => attachment.status === "uploading") ||
      (!text && !attachments.length)
    ) return;
    const displayText = text || "Please review the attached.";
    const empty = document.getElementById("ai-empty-state");
    const box = document.getElementById("ai-messages");
    if (empty) empty.style.display = "none";
    if (!box) return;

    const u = document.createElement("div");
    u.className = "ai-msg user";
    u.textContent = displayText;
    box.appendChild(u);

    const pending = document.createElement("div");
    pending.className = "ai-msg assistant";
    pending.textContent = "Thinking…";
    box.appendChild(pending);
    box.parentElement.scrollTop = box.parentElement.scrollHeight;

    try {
      const res = await fetch("/api/ai/chat", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          prompt: text,
          message_id: aiContext.id,
          mailbox_id: document.body.dataset.mailboxId || undefined,
          conversation_id: aiConversationId || undefined,
          attachments,
        }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok || data.error) {
        pending.classList.add("error");
        pending.textContent = data.error || "Could not reach assistant.";
        return;
      }
      renderAiMessageAttachments(u, data.attachments || []);
      clearAiPendingAttachments(false);
      renderAiMarkdown(pending, data.reply || "Assistant returned an empty response.");
      if (data.conversation_id) aiConversationId = data.conversation_id;
      if (data.draft_reply && aiContext.id) {
        const link = document.createElement("a");
        link.className = "text-link-btn";
        link.style.display = "inline-block";
        link.style.marginTop = "8px";
        link.href = "/compose?reply_to=" + encodeURIComponent(aiContext.id);
        link.textContent = "Open in Compose →";
        pending.appendChild(document.createElement("br"));
        pending.appendChild(link);
      }
      if (Array.isArray(data.tool_trace) && data.tool_trace.length) {
        const details = document.createElement("details");
        details.className = "ai-tool-trace";
        const summary = document.createElement("summary");
        summary.textContent = "Tool-call trace · " + data.tool_trace.length;
        const pre = document.createElement("pre");
        pre.textContent = JSON.stringify(data.tool_trace, null, 2);
        details.append(summary, pre);
        pending.appendChild(details);
      }
      if (data.approval) renderAiApproval(data.approval, pending);
      if (data.job_id) {
        if (aiJobPollTimer) clearInterval(aiJobPollTimer);
        const progress = document.createElement("small");
        progress.className = "ai-job-progress";
        progress.textContent = "Queued";
        pending.appendChild(progress);
        aiJobPollTimer = setInterval(async () => {
          const jobResponse = await fetch("/api/agent/jobs/" + encodeURIComponent(data.job_id));
          if (!jobResponse.ok) return;
          const job = await jobResponse.json();
          if (job.status === "failed") {
            progress.classList.add("error");
            progress.textContent = job.error || job.progress || "Provider request failed.";
          } else if (job.status === "completed" && typeof job.result === "string" && job.result) {
            renderAiMarkdown(pending, job.result);
          } else {
            progress.textContent = job.progress || job.status || "Working…";
          }
          if (job.status === "completed" || job.status === "failed") {
            clearInterval(aiJobPollTimer);
            aiJobPollTimer = null;
            if (aiConversationId) await loadAiConversation(aiConversationId);
          }
        }, 1500);
      }
      refreshAiHistory();
    } catch {
      pending.classList.add("error");
      pending.textContent = "Could not reach assistant.";
    }
    box.parentElement.scrollTop = box.parentElement.scrollHeight;
  }

  /* 3. Live Seamless Dark Canvas Reader */
  function messageActionMatrix(summary, now = Math.floor(Date.now() / 1000)) {
    const role = summary.folder_role || null;
    const snoozed = Number(summary.snoozed_until) > now;
    if (snoozed) return { star: true, actions: ["archive", "trash", "unsnooze", "read"] };
    if (role === "archive") return { star: true, actions: ["inbox", "trash", "spam", "read"] };
    if (role === "sent") return { star: true, actions: ["trash"] };
    if (role === "drafts" || role === "scheduled") return { star: false, actions: ["trash"] };
    if (role === "spam") return { star: false, actions: ["not_spam", "delete_forever", "read"] };
    if (role === "trash") return { star: false, actions: ["inbox", "delete_forever", "read"] };
    return { star: true, actions: ["archive", "trash", "spam", "snooze", "read"] };
  }

  function renderReaderMessageActions(summary) {
    const { star, actions } = messageActionMatrix(summary);
    const id = esc(summary.id);
    let html = "";
    if (star) {
      const starred = !!summary.is_starred;
      html += '<button type="button" class="ico-btn sm' + (starred ? " starred" : "") +
        '" data-star-btn="' + id + '" data-starred="' + (starred ? "1" : "0") + '" title="' +
        (starred ? "Unstar" : "Star") + '">' + (starred ? ICO.starFilled : ICO.star) + "</button>";
    }
    actions.forEach((action) => {
      const title = action === "inbox"
        ? (summary.folder_role === "trash" ? "Restore" : "Move to Inbox")
        : ({ archive: "Archive", trash: "Delete", spam: "Report spam", snooze: "Snooze",
          unsnooze: "Unsnooze", not_spam: "Not spam", delete_forever: "Delete forever",
          read: summary.is_read ? "Mark unread" : "Mark read" })[action];
      const icon = action === "archive" ? ICO.archive
        : action === "trash" || action === "delete_forever" ? ICO.trash
          : action === "spam" ? ICO.shield
            : action === "inbox" || action === "not_spam" ? ICO.inbox
              : action === "read" ? (summary.is_read ? ICO.mail : ICO.mailOpen)
                : action === "snooze" ? ICO_SNOOZE
                  : ICO_UNSNOOZE;
      const danger = action === "trash" || action === "delete_forever";
      if (action === "read") {
        html += '<button type="button" class="ico-btn sm" data-msg-action="toggle-read" data-msg-id="' +
          id + '" data-is-read="' + (summary.is_read ? "1" : "0") + '" title="' + title + '" aria-label="' +
          title + '">' + icon + "</button>";
      } else {
        html += '<button type="button" class="ico-btn sm' + (danger ? " danger" : "") +
          '" data-msg-action="' + action + '" data-msg-id="' + id + '" title="' + title +
          '" aria-label="' + title + '">' + icon + "</button>";
      }
    });
    return html;
  }

  function messageActionAllowed(action, role, snoozedUntil) {
    const matrix = messageActionMatrix({
      folder_role: role || null,
      snoozed_until: Number(snoozedUntil) || null,
    });
    return action === "star" ? matrix.star : matrix.actions.includes(action);
  }

  async function loadMessageIntoReader(id, allowImages) {
    const reader = document.getElementById("live-reader");
    if (!reader) return false;
    document.querySelectorAll(".msg-row").forEach((r) => {
      r.classList.toggle("selected", r.dataset.msgRow === id);
    });
    const token = (reader._loadToken = (reader._loadToken || 0) + 1);
    reader.classList.add("is-loading");
    let skeletonTimer = null;
    if (reader.dataset.loaded !== "1") {
      skeletonTimer = setTimeout(() => {
        if (reader._loadToken === token) {
          reader.innerHTML = '<div class="reader-skeleton" aria-hidden="true"><span></span><span></span><span></span><span></span></div>';
        }
      }, 150);
    }
    try {
      const res = await fetch(
        "/api/messages/" + encodeURIComponent(id) + (allowImages ? "?images=1" : "")
      );
      if (!res.ok) throw new Error("fetch failed");
      const d = await res.json();
      if (reader._loadToken !== token) return false;
      const s = d.summary;
      if (!s.is_read || isConversationThreadList()) {
        const readPayload = { is_read: true };
        if (isConversationThreadList()) readPayload.thread = true;
        const response = await fetch("/api/messages/" + encodeURIComponent(id) + "/read", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(readPayload),
        });
        if (response.ok) {
          s.is_read = true;
          const row = Array.from(document.querySelectorAll(".msg-row")).find((item) => item.dataset.msgRow === id);
          if (row) {
            row.dataset.unread = "0";
            row.classList.remove("unread");
          }
        }
      }
      setAiContext(s.id, s.subject);
      const senderName = s.sender_name && s.sender_name.trim() ? s.sender_name : s.sender_address;
      const init = initials(senderName);
      const dateStr = new Date(s.received_at * 1000).toLocaleString([], {
        month: "short",
        day: "numeric",
        hour: "numeric",
        minute: "2-digit",
      });

      let html = '<div class="reader-toolbar">';
      html += '<div class="reader-toolbar-left">';
      html += '<button type="button" class="ico-btn sm reader-back-btn" id="reader-back-btn" title="Back to inbox" aria-label="Back to inbox"><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg></button>';
      html += renderReaderMessageActions(s);
      html += '<span class="toolbar-sep"></span>';
      html += '<a class="ico-btn sm" href="/compose?reply_to=' + encodeURIComponent(s.id) + '" title="Reply">' + ICO.reply + "</a>";
      html += "</div>";
      html += '<div class="reader-toolbar-right">';
      html += '<button type="button" class="ico-btn sm" id="reader-ask-ai" data-msg-id="' + esc(s.id) + '" data-msg-subject="' + esc(s.subject) + '" title="Ask AI about this email" aria-label="Ask AI about this email">' + ICO.sparkle + "</button>";
      html += '<a class="ico-btn sm" href="/messages/' + encodeURIComponent(s.id) + '" title="Open full view">' + ICO.ext + "</a>";
      html += "</div></div>";

      html += '<div class="reader-scroll">';
      html += '<h1 class="reader-subject">' + esc(s.subject) + "</h1>";
      html += '<div class="reader-sender-row">';
      html += '<span class="avatar av-blue">' + esc(init) + "</span>";
      html += '<div class="reader-sender-meta"><div><span class="reader-sender-name">' + esc(senderName) + '</span><span class="reader-sender-addr">&lt;' + esc(s.sender_address) + "&gt;</span></div>";
      const toLine = Array.isArray(d.recipient_addresses) ? d.recipient_addresses.join(", ") : (d.recipient_addresses || "");
      html += '<div class="reader-to-line">to ' + esc(toLine) + "</div></div>";
      html += '<div class="reader-date-actions"><span>' + esc(dateStr) + "</span></div>";
      html += "</div>";

      if (!allowImages && d.blocked_remote_images > 0) {
        html += '<div class="privacy-inline">' + ICO.shield;
        html += "<span><strong>" + d.blocked_remote_images + "</strong> remote image(s) blocked for privacy.</span>";
        html += '<span class="privacy-links">';
        html += '<button type="button" class="text-link-btn" data-reload-images="' + esc(s.id) + '">Load once</button>';
        html += '<button type="button" class="text-link-btn" data-trust-sender="' + esc(s.sender_address) + '">Always trust</button>';
        html += "</span></div>";
      }

      if (d.body_html_sanitized && d.body_html_sanitized.trim()) {
        html += '<div class="email-body" data-message-id="' + esc(s.id) + '" data-message-subject="' + esc(s.subject) + '">' + d.body_html_sanitized + "</div>";
      } else {
        html += '<div class="email-body" data-message-id="' + esc(s.id) + '" data-message-subject="' + esc(s.subject) + '"><pre>' + esc(d.body_text || s.snippet || "") + "</pre></div>";
      }

      if (d.attachments && d.attachments.length) {
        html += '<div class="att-strip">';
        d.attachments.forEach((a) => {
          html += '<div class="att-pill">' + ICO.clip;
          html += "<span>" + esc(a.filename) + '</span><span class="att-pill-size">' + esc(formatBytes(a.size_bytes)) + "</span>";
          html += '<button type="button" class="ico-btn sm" data-preview-url="/api/attachments/' + encodeURIComponent(a.id) + '?disposition=inline" data-preview-name="' + esc(a.filename) + '" data-preview-mime="' + esc(a.content_type) + '" title="Preview">' + ICO.eye + "</button>";
          html += '<a class="ico-btn sm" href="/api/attachments/' + encodeURIComponent(a.id) + '" download title="Download">' + ICO.download + "</a>";
          html += "</div>";
        });
        html += "</div>";
      }
      html += "</div>";
      if (reader._loadToken !== token) return false;
      clearTimeout(skeletonTimer);
      reader.innerHTML = html;
      reader.dataset.loaded = "1";
      reader.classList.remove("is-loading");
      reader.scrollTop = 0;
      reader.firstElementChild?.classList.add("reader-enter");
      return true;
    } catch {
      if (reader._loadToken !== token) return false;
      clearTimeout(skeletonTimer);
      reader.innerHTML = '<div class="empty-reader reader-enter"><strong>Could not load message</strong></div>';
      reader.dataset.loaded = "0";
      reader.classList.remove("is-loading");
      return false;
    }
  }

  /* 4. Inbox Multi-Select & Filter */
  function syncBulkToolbar() {
    const checks = Array.from(document.querySelectorAll(".row-check"));
    const checked = checks.filter((c) => c.checked);
    const defBar = document.getElementById("toolbar-default");
    const bulkBar = document.getElementById("toolbar-bulk");
    const countEl = document.getElementById("bulk-count");
    const selectAll = document.getElementById("select-all-cb");
    if (!defBar || !bulkBar) return;
    if (checked.length > 0) {
      defBar.style.display = "none";
      bulkBar.style.display = "flex";
      if (countEl) countEl.textContent = checked.length + " selected";
    } else {
      defBar.style.display = "flex";
      bulkBar.style.display = "none";
    }
    if (selectAll) {
      selectAll.checked = checks.length > 0 && checked.length === checks.length;
      selectAll.indeterminate = checked.length > 0 && checked.length < checks.length;
    }
  }

  function applyInboxFilter(kind) {
    document.querySelectorAll(".filter-opt").forEach((b) => {
      b.classList.toggle("active", b.dataset.inboxFilter === kind);
    });
    const list = document.getElementById("inbox-msg-list");
    if (!list) return;
    const rows = Array.from(list.querySelectorAll(".msg-row"));
    let visibleRows = 0;
    rows.forEach((row) => {
      let show = true;
      if (kind === "unread") show = row.dataset.unread === "1";
      else if (kind === "starred") show = row.dataset.starred === "1";
      else if (kind === "attachments") show = row.dataset.hasAtt === "1";
      row.style.display = show ? "" : "none";
      if (show) visibleRows += 1;
    });
    let filteredEmpty = list.querySelector("[data-inbox-filter-empty]");
    if (!filteredEmpty) {
      filteredEmpty = document.createElement("div");
      filteredEmpty.className = "empty-reader";
      filteredEmpty.dataset.inboxFilterEmpty = "1";
      filteredEmpty.innerHTML =
        "<strong>No unread emails</strong><span>Switch the filter to All messages to see everything.</span>";
      list.append(filteredEmpty);
    }
    const noUnread = kind === "unread" && visibleRows === 0;
    const baseEmpty = Array.from(list.querySelectorAll(".empty-reader"))
      .find((empty) => empty !== filteredEmpty);
    if (baseEmpty) baseEmpty.style.display = noUnread ? "none" : "";
    filteredEmpty.style.display = noUnread ? "flex" : "none";
  }

  /* 5. Fantastical Natural-Language Parser + Month Calendar */
  function parseNaturalEvent(raw) {
    const text = (raw || "").trim();
    const now = new Date();
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1, 12, 0, 0);
    let person = "";
    let location = "";
    let title = text || "Quick event";

    const locM = text.match(/\bat\s+([A-Za-z0-9][A-Za-z0-9\s\-&/]{1,30})$/i);
    if (locM) {
      location = locM[1].trim();
      title = title.replace(locM[0], "").trim();
    }
    const perM = text.match(/\bwith\s+([A-Z][a-z]+(?:\s+[A-Z][a-z]+)?)/);
    if (perM) person = perM[1].trim();

    if (/\btoday\b/i.test(text)) {
      start.setDate(now.getDate());
      title = title.replace(/\btoday\b/i, "").trim();
    } else if (/\btomorrow\b/i.test(text)) {
      start.setDate(now.getDate() + 1);
      title = title.replace(/\btomorrow\b/i, "").trim();
    }

    const timeM = text.match(/\b(\d{1,2})(?::(\d{2}))?\s*(am|pm)\b/i);
    if (timeM) {
      let hr = parseInt(timeM[1], 10);
      const min = timeM[2] ? parseInt(timeM[2], 10) : 0;
      const ap = timeM[3].toLowerCase();
      if (ap === "pm" && hr < 12) hr += 12;
      if (ap === "am" && hr === 12) hr = 0;
      start.setHours(hr, min, 0, 0);
      title = title.replace(timeM[0], "").trim();
    }

    title = title.replace(/\s{2,}/g, " ").trim() || "Quick event";
    const end = new Date(start.getTime() + 60 * 60 * 1000);
    return { title, person, location, start, end };
  }

  function initFantasticalCalendar() {
    const grid = document.getElementById("cal-month-grid");
    const dataEl = document.getElementById("cal-events-data");
    if (!grid || !dataEl) return;

    let events = [];
    try {
      events = JSON.parse(dataEl.textContent || "[]");
    } catch {
      events = [];
    }

    // Seed month view around first event or current date
    const anchor = events.length ? new Date(events[0].starts_at * 1000) : new Date();
    let viewYear = anchor.getFullYear();
    let viewMonth = anchor.getMonth();
    let selectedDayKey = null;
    const dotClasses = ["dot-blue", "dot-purple", "dot-green", "dot-amber"];

    function dayKey(d) {
      return d.getFullYear() + "-" + (d.getMonth() + 1) + "-" + d.getDate();
    }

    function renderGrid() {
      const titleEl = document.getElementById("cal-month-title");
      const first = new Date(viewYear, viewMonth, 1);
      if (titleEl) {
        titleEl.textContent = first.toLocaleDateString([], { month: "long", year: "numeric" });
      }
      const startDay = first.getDay();
      const startDate = new Date(viewYear, viewMonth, 1 - startDay);
      const todayK = dayKey(new Date());
      let html = "";
      for (let i = 0; i < 42; i++) {
        const d = new Date(startDate.getFullYear(), startDate.getMonth(), startDate.getDate() + i);
        const k = dayKey(d);
        const other = d.getMonth() !== viewMonth ? " other-month" : "";
        const isToday = k === todayK ? " today" : "";
        const isSel = k === selectedDayKey ? " selected" : "";
        const dayEvents = events.filter((e) => dayKey(new Date(e.starts_at * 1000)) === k);
        const dots = dayEvents
          .slice(0, 4)
          .map((_, idx) => '<span class="cal-dot ' + dotClasses[idx % dotClasses.length] + '"></span>')
          .join("");
        html +=
          '<div class="cal-day' + other + isToday + isSel + '" data-cal-day="' + k + '">' +
          '<span class="cal-day-num">' + d.getDate() + "</span>" +
          '<div class="cal-dots">' + dots + "</div></div>";
      }
      grid.innerHTML = html;
    }

    grid.addEventListener("click", (e) => {
      const cell = e.target.closest("[data-cal-day]");
      if (!cell) return;
      selectedDayKey = cell.dataset.calDay;
      renderGrid();
      const showAll = document.getElementById("cal-show-all");
      if (showAll) showAll.style.display = "inline";
      document.querySelectorAll("#cal-agenda-list .agenda-item").forEach((item) => {
        const k = dayKey(new Date(Number(item.dataset.startTs) * 1000));
        item.style.display = k === selectedDayKey ? "" : "none";
      });
    });

    const showAllBtn = document.getElementById("cal-show-all");
    if (showAllBtn) {
      showAllBtn.addEventListener("click", () => {
        selectedDayKey = null;
        showAllBtn.style.display = "none";
        renderGrid();
        document.querySelectorAll("#cal-agenda-list .agenda-item").forEach((it) => {
          it.style.display = "";
        });
      });
    }

    const prev = document.getElementById("cal-prev");
    const next = document.getElementById("cal-next");
    const today = document.getElementById("cal-today");
    if (prev) prev.onclick = () => { viewMonth--; if (viewMonth < 0) { viewMonth = 11; viewYear--; } renderGrid(); };
    if (next) next.onclick = () => { viewMonth++; if (viewMonth > 11) { viewMonth = 0; viewYear++; } renderGrid(); };
    if (today) today.onclick = () => { const n = new Date(); viewYear = n.getFullYear(); viewMonth = n.getMonth(); renderGrid(); };
    const reminderLabel = (minutes) => minutes === 0 ? "None" : `${minutes} min`;
    const updateReminderPicker = (picker, minutes) => {
      picker.dataset.reminderValue = String(minutes);
      const trigger = picker.querySelector("[data-reminder-open]");
      const value = picker.querySelector("#cal-reminder-picker");
      if (value) value.value = String(minutes);
      trigger.innerHTML = minutes ? ICO.bellFilled : ICO.bell;
      trigger.classList.toggle("has-reminder", minutes > 0);
      trigger.title = minutes ? `Reminder: ${reminderLabel(minutes)}` : "Set event reminder";
      trigger.setAttribute("aria-label", trigger.title);
      picker.querySelectorAll("[data-reminder-choice]").forEach((option) => {
        option.setAttribute("aria-checked", String(Number(option.dataset.reminderChoice) === minutes));
        option.classList.toggle("selected", Number(option.dataset.reminderChoice) === minutes);
      });
    };
    document.querySelectorAll("[data-reminder-picker]").forEach((picker) => {
      const menu = picker.querySelector("[data-reminder-menu]");
      const trigger = picker.querySelector("[data-reminder-open]");
      updateReminderPicker(picker, Number(picker.dataset.reminderValue || 0));
      trigger.addEventListener("click", () => {
        document.querySelectorAll("[data-reminder-menu]").forEach((other) => {
          if (other !== menu) {
            other.hidden = true;
            other.parentElement.querySelector("[data-reminder-open]")?.setAttribute("aria-expanded", "false");
          }
        });
        menu.hidden = !menu.hidden;
        trigger.setAttribute("aria-expanded", String(!menu.hidden));
      });
      menu.addEventListener("click", async (event) => {
        const choice = event.target.closest("[data-reminder-choice]");
        if (!choice) return;
        const minutes = Number(choice.dataset.reminderChoice);
        if (picker.dataset.reminderEvent) {
          const response = await fetch(`/api/calendar/events/${encodeURIComponent(picker.dataset.reminderEvent)}/reminder`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ reminder_minutes: minutes }),
          });
          if (!response.ok) {
            toast("Could not update reminder");
            return;
          }
        }
        updateReminderPicker(picker, minutes);
        menu.hidden = true;
        trigger.setAttribute("aria-expanded", "false");
      });
    });
    if (!window.__reminderDismissBound) {
      window.__reminderDismissBound = true;
      document.addEventListener("click", (event) => {
        if (event.target.closest(".calendar-reminder-picker")) return;
        document.querySelectorAll("[data-reminder-menu]").forEach((menu) => {
          menu.hidden = true;
          menu.parentElement.querySelector("[data-reminder-open]")?.setAttribute("aria-expanded", "false");
        });
      });
      document.addEventListener("keydown", (event) => {
        if (event.key !== "Escape") return;
        document.querySelectorAll("[data-reminder-menu]").forEach((menu) => { menu.hidden = true; });
        document.querySelectorAll("[data-reminder-open]").forEach((button) => button.setAttribute("aria-expanded", "false"));
      });
    }

    // Natural Language Quick-Add
    const nlInput = document.getElementById("fan-nl-input");
    const nlForm = document.getElementById("fan-nl-form");
    const focusBtn = document.getElementById("cal-focus-nl");
    if (focusBtn && nlInput) focusBtn.onclick = () => nlInput.focus();
    if (nlInput) {
      const updateTokens = () => {
        const p = parseNaturalEvent(nlInput.value);
        const tEl = document.getElementById("tok-title");
        const pWrap = document.getElementById("tok-person-wrap");
        const pEl = document.getElementById("tok-person");
        const tmEl = document.getElementById("tok-time");
        const lWrap = document.getElementById("tok-loc-wrap");
        const lEl = document.getElementById("tok-loc");
        if (tEl) tEl.textContent = p.title;
        if (pWrap && pEl) {
          pWrap.style.display = p.person ? "inline-flex" : "none";
          pEl.textContent = p.person;
        }
        if (tmEl) {
          tmEl.textContent = p.start.toLocaleString([], {
            weekday: "short",
            month: "short",
            day: "numeric",
            hour: "numeric",
            minute: "2-digit",
          });
        }
        if (lWrap && lEl) {
          lWrap.style.display = p.location ? "inline-flex" : "none";
          lEl.textContent = p.location;
        }
      };
      nlInput.addEventListener("input", updateTokens);
      updateTokens();
    }
    if (nlForm && nlInput) {
      nlForm.addEventListener("submit", async (e) => {
        e.preventDefault();
        if (!nlInput.value.trim()) return;
        const p = parseNaturalEvent(nlInput.value);
        const res = await fetch("/api/calendar/events", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            title: p.title,
            location: p.location || null,
            starts_at: Math.floor(p.start.getTime() / 1000),
            ends_at: Math.floor(p.end.getTime() / 1000),
            all_day: false,
            reminder_minutes: Number(document.getElementById("cal-reminder-picker")?.value || 0),
          }),
        });
        if (res.ok) {
          toast("Event added: " + p.title);
          pjaxNavigate("/calendar");
        } else {
          toast("Could not add event");
        }
      });
    }

    renderGrid();
  }

  function initBookingCalendar() {
    const panel = document.getElementById("calendar-booking-panel");
    if (!panel) return;
    const calendar = document.getElementById("calendar-view-panel");
    const onBookingTab = new URLSearchParams(location.search).get("tab") === "booking";
    panel.hidden = !onBookingTab;
    if (calendar) calendar.hidden = onBookingTab;
    document.getElementById("calendar-booking-tab")?.classList.toggle("active", onBookingTab);
    document.getElementById("calendar-events-tab")?.classList.toggle("active", !onBookingTab);
    if (!onBookingTab) return;

    const cards = document.getElementById("booking-event-cards");
    const form = document.getElementById("booking-event-form");
    const status = document.getElementById("booking-editor-status");
    let userSlug = panel.dataset.bookingUser;
    const escape = (value) => String(value ?? "").replace(/[&<>"']/g, (char) => ({
      "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
    })[char]);
    const icon = (kind) => kind === "copy"
      ? '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/></svg>'
      : kind === "edit"
        ? '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L8 18l-4 1 1-4Z"/></svg>'
        : '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="m19 6-1 14H6L5 6"/></svg>';

    async function loadEvents() {
      if (!cards) return;
      const response = await fetch("/api/calendar/booking-events");
      if (!response.ok) {
        cards.textContent = "Could not load booking event types.";
        return;
      }
      const data = await response.json();
      if (!data.events?.length) {
        cards.innerHTML = '<p class="booking-muted">No event types yet. Create one to share your booking page.</p>';
        return;
      }
      cards.innerHTML = data.events.map((event) => {
        const url = `${location.origin}/book/${encodeURIComponent(userSlug)}/${encodeURIComponent(event.slug)}`;
        return `<article class="booking-event-card" data-booking-card="${escape(event.id)}">
          <div class="booking-event-card-copy"><h3>${escape(event.title)}</h3>
          <p>${Number(event.duration_minutes)} min · ${Number(event.buffer_minutes)} min buffer · ${event.enabled ? "Available" : "Paused"}</p>
          <a href="${escape(url)}" target="_blank" rel="noreferrer">${escape(url)}</a></div>
          <div class="booking-event-card-actions">
            <button type="button" class="ico-btn sm" data-copy-booking="${escape(url)}" title="Copy booking link" aria-label="Copy booking link">${icon("copy")}</button>
            <button type="button" class="ico-btn sm" data-edit-booking="${escape(event.id)}" title="Edit event type" aria-label="Edit event type">${icon("edit")}</button>
            <button type="button" class="ico-btn sm danger" data-delete-booking="${escape(event.id)}" title="Delete event type" aria-label="Delete event type">${icon("delete")}</button>
          </div></article>`;
      }).join("");
      cards.querySelectorAll("[data-copy-booking]").forEach((button) => {
        button.addEventListener("click", async () => {
          try {
            await navigator.clipboard.writeText(button.dataset.copyBooking);
            toast("Booking link copied");
          } catch {
            toast("Could not copy booking link");
          }
        });
      });
      cards.querySelectorAll("[data-edit-booking]").forEach((button) => {
        button.addEventListener("click", () => {
          const event = data.events.find((item) => item.id === button.dataset.editBooking);
          if (!event || !form) return;
          form.hidden = false;
          form.elements.id.value = event.id;
          form.elements.title.value = event.title;
          form.elements.slug.value = event.slug;
          form.elements.duration_minutes.value = event.duration_minutes;
          form.elements.buffer_minutes.value = event.buffer_minutes;
          form.elements.availability.value = JSON.stringify(event.availability, null, 2);
          form.elements.enabled.checked = event.enabled;
          form.elements.title.focus();
        });
      });
      cards.querySelectorAll("[data-delete-booking]").forEach((button) => {
        button.addEventListener("click", async () => {
          const response = await fetch(`/api/calendar/booking-events/${encodeURIComponent(button.dataset.deleteBooking)}`, { method: "DELETE" });
          if (response.ok) loadEvents();
          else toast("Could not delete booking event type");
        });
      });
    }

    document.getElementById("booking-new-event")?.addEventListener("click", () => {
      if (!form) return;
      form.reset();
      form.elements.id.value = "";
      form.elements.availability.value = JSON.stringify({
        monday: [{ start: "09:00", end: "17:00" }],
        tuesday: [{ start: "09:00", end: "17:00" }],
        wednesday: [{ start: "09:00", end: "17:00" }],
        thursday: [{ start: "09:00", end: "17:00" }],
        friday: [{ start: "09:00", end: "17:00" }],
      }, null, 2);
      form.hidden = false;
      form.elements.title.focus();
    });
    document.getElementById("booking-cancel-edit")?.addEventListener("click", () => {
      if (form) form.hidden = true;
    });
    form?.addEventListener("submit", async (event) => {
      event.preventDefault();
      let availability;
      try {
        availability = JSON.parse(form.elements.availability.value);
      } catch {
        if (status) status.textContent = "Availability must be valid JSON.";
        return;
      }
      const id = form.elements.id.value;
      const response = await fetch(id
        ? `/api/calendar/booking-events/${encodeURIComponent(id)}`
        : "/api/calendar/booking-events", {
        method: id ? "PUT" : "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          title: form.elements.title.value,
          slug: form.elements.slug.value,
          duration_minutes: Number(form.elements.duration_minutes.value),
          buffer_minutes: Number(form.elements.buffer_minutes.value),
          availability,
          enabled: form.elements.enabled.checked,
        }),
      });
      if (response.ok) {
        form.hidden = true;
        loadEvents();
      } else if (status) {
        const error = await response.json().catch(() => ({}));
        status.textContent = error.error || "Could not save event type.";
      }
    });
    const slugForm = document.getElementById("booking-slug-form");
    slugForm?.addEventListener("submit", async (event) => {
      event.preventDefault();
      const slugStatus = document.getElementById("booking-slug-status");
      const response = await fetch("/api/calendar/booking-slug", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ slug: slugForm.elements.slug.value }),
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) {
        if (slugStatus) slugStatus.textContent = data.error || "Could not save booking URL.";
        return;
      }
      userSlug = data.slug;
      panel.dataset.bookingUser = userSlug;
      if (slugStatus) slugStatus.textContent = "Saved";
      loadEvents();
    });
    loadEvents();
  }

  function initPublicBooking() {
    const root = document.querySelector(".public-booking[data-booking-event]");
    if (!root) return;
    const timezone = document.getElementById("booking-timezone");
    const slots = document.getElementById("booking-slots");
    const daysEl = document.getElementById("booking-calendar-days");
    const monthLabel = document.getElementById("booking-month-label");
    const selectedLabel = document.getElementById("booking-selected-label");
    const prev = document.getElementById("booking-month-prev");
    const next = document.getElementById("booking-month-next");
    const form = document.getElementById("public-booking-form");
    const submit = document.getElementById("booking-submit");
    const status = document.getElementById("booking-status");
    let selectedSlot = null;
    let selectedDate = null;
    let monthRequest = 0;
    if (form) form.hidden = true;
    if (timezone && !timezone.value) {
      timezone.value = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
    }
    const today = new Date();
    let visibleMonth = new Date(today.getFullYear(), today.getMonth(), 1);
    const dateKey = (year, month, day) =>
      `${year}-${String(month + 1).padStart(2, "0")}-${String(day).padStart(2, "0")}`;
    const monthKey = (date) => `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}`;
    const todayKey = dateKey(today.getFullYear(), today.getMonth(), today.getDate());
    const slotsUrl = (date) => {
      const query = new URLSearchParams({ date, timezone: timezone?.value || "UTC" });
      return `/api/book/${encodeURIComponent(root.dataset.bookingUser)}/${encodeURIComponent(root.dataset.bookingEvent)}/slots?${query}`;
    };
    async function loadSlots(date) {
      if (!date || !timezone?.value || !slots) return;
      selectedDate = date;
      selectedSlot = null;
      if (form) form.hidden = true;
      if (submit) submit.disabled = true;
      slots.textContent = "Loading available times…";
      selectedLabel.textContent = new Date(`${date}T12:00:00`).toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" });
      const response = await fetch(slotsUrl(date));
      const data = await response.json().catch(() => ({}));
      if (!response.ok) {
        slots.textContent = data.error || "Could not load available times.";
        return;
      }
      if (!data.slots?.length) {
        slots.innerHTML = '<p class="booking-muted">No times are available for this date.</p>';
        return;
      }
      slots.innerHTML = data.slots.map((slot) =>
        `<label class="booking-slot-option"><input type="radio" name="booking-slot" value="${Number(slot.starts_at)}"><span>${String(slot.local_time).replace(/[&<>"']/g, "")}</span></label>`
      ).join("");
      slots.querySelectorAll('input[name="booking-slot"]').forEach((input) => {
        input.addEventListener("change", () => {
          selectedSlot = Number(input.value);
          slots.querySelectorAll(".booking-slot-option").forEach((option) => option.classList.toggle("selected", option.contains(input)));
          if (form) form.hidden = false;
          if (submit) submit.disabled = false;
        });
      });
      daysEl?.querySelectorAll("[data-booking-date]").forEach((button) =>
        button.classList.toggle("selected", button.dataset.bookingDate === selectedDate)
      );
    }
    async function loadMonth() {
      const requestId = ++monthRequest;
      const year = visibleMonth.getFullYear();
      const month = visibleMonth.getMonth();
      monthLabel.textContent = visibleMonth.toLocaleDateString(undefined, { month: "long", year: "numeric" });
      const days = new Date(year, month + 1, 0).getDate();
      const offset = new Date(year, month, 1).getDay();
      const dates = Array.from({ length: days }, (_, index) => dateKey(year, month, index + 1));
      const availability = await Promise.all(dates.map(async (date) => {
        if (date < todayKey) return false;
        try {
          const response = await fetch(slotsUrl(date));
          const data = await response.json();
          return response.ok && Array.isArray(data.slots) && data.slots.length > 0;
        } catch (_) {
          return false;
        }
      }));
      if (requestId !== monthRequest || !daysEl) return;
      daysEl.innerHTML = Array.from({ length: offset }, () => '<span class="booking-calendar-empty"></span>').join("") +
        dates.map((date, index) => {
          const past = date < todayKey;
          const available = availability[index];
          const classes = ["booking-calendar-day", available ? "available" : "", past ? "past" : "", date === selectedDate ? "selected" : ""].filter(Boolean).join(" ");
          return `<button type="button" class="${classes}" data-booking-date="${date}" ${past || !available ? "disabled" : ""} aria-label="${date}${available ? ", available" : ""}">${index + 1}</button>`;
        }).join("");
      daysEl.querySelectorAll("[data-booking-date]").forEach((button) =>
        button.addEventListener("click", () => loadSlots(button.dataset.bookingDate))
      );
      const firstAvailable = dates.find((date, index) => date >= todayKey && availability[index]);
      if (!selectedDate || selectedDate.slice(0, 7) !== monthKey(visibleMonth)) {
        if (firstAvailable) await loadSlots(firstAvailable);
        else {
          selectedDate = null;
          selectedLabel.textContent = "No available dates";
          slots.innerHTML = '<p class="booking-muted">No times are available this month.</p>';
        }
      }
      prev.disabled = monthKey(visibleMonth) <= monthKey(today);
    }
    prev?.addEventListener("click", () => {
      visibleMonth = new Date(visibleMonth.getFullYear(), visibleMonth.getMonth() - 1, 1);
      loadMonth();
    });
    next?.addEventListener("click", () => {
      visibleMonth = new Date(visibleMonth.getFullYear(), visibleMonth.getMonth() + 1, 1);
      loadMonth();
    });
    timezone?.addEventListener("change", () => loadMonth());
    form?.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (!selectedSlot) return;
      if (status) status.textContent = "Confirming your booking…";
      const response = await fetch(`/api/book/${encodeURIComponent(root.dataset.bookingUser)}/${encodeURIComponent(root.dataset.bookingEvent)}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          name: form.elements.name.value,
          email: form.elements.email.value,
          website: form.elements.website.value,
          starts_at: selectedSlot,
          timezone: timezone?.value || "UTC",
        }),
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) {
        if (status) status.textContent = data.error || "Could not confirm this time. Please choose another.";
        await loadSlots();
        return;
      }
      form.hidden = true;
      slots.hidden = true;
      const confirmation = document.getElementById("booking-confirmation");
      if (confirmation) confirmation.hidden = false;
    });
    loadMonth();
  }

  /* 6. Full CRM Contacts Workspace (P4) */
  function initCrmContacts() {
    const rowsEl = document.getElementById("crm-rows");
    if (!rowsEl) {
      document.body.classList.remove("crm-inspector-open");
      return;
    }
    if (window.innerWidth <= 1099) document.body.classList.remove("crm-inspector-open");

    const starredSet = new Set(JSON.parse(localStorage.getItem("mg_starred_contacts") || "[]"));
    const saveStarred = () => localStorage.setItem("mg_starred_contacts", JSON.stringify(Array.from(starredSet)));

    function syncStars() {
      rowsEl.querySelectorAll("[data-crm-star]").forEach((btn) => {
        btn.classList.toggle("starred", starredSet.has(btn.dataset.crmStar));
      });
    }
    syncStars();

    let activeFilter = "all";
    function filterRows() {
      const q = (document.getElementById("crm-search-input")?.value || "").trim().toLowerCase();
      rowsEl.querySelectorAll(".crm-row").forEach((row) => {
        let ok = true;
        if (activeFilter === "starred") ok = starredSet.has(row.dataset.crmId);
        else if (activeFilter.startsWith("org:")) ok = row.dataset.crmOrg === activeFilter.slice(4);
        if (ok && q) {
          const hay = (row.dataset.crmName + " " + row.dataset.crmEmail + " " + row.dataset.crmOrg).toLowerCase();
          ok = hay.includes(q);
        }
        row.style.display = ok ? "" : "none";
      });
    }

    document.querySelectorAll("[data-crm-filter]").forEach((btn) => {
      btn.onclick = () => {
        activeFilter = btn.dataset.crmFilter;
        document.querySelectorAll("[data-crm-filter]").forEach((b) => b.classList.toggle("active", b === btn));
        filterRows();
      };
    });
    const searchEl = document.getElementById("crm-search-input");
    if (searchEl) searchEl.addEventListener("input", filterRows);

    function selectContact(row) {
      document.body.classList.add("crm-inspector-open");
      rowsEl.querySelectorAll(".crm-row").forEach((r) => r.classList.toggle("active", r === row));
      const rowAvatar = row.querySelector(".avatar.sm");
      if (rowAvatar) {
        rowAvatar.textContent = row.dataset.crmInit;
        if (row.dataset.crmAvatar) {
          const image = document.createElement("img");
          image.className = "crm-avatar-image";
          image.alt = "";
          image.onerror = () => image.remove();
          rowAvatar.append(image);
          image.src = row.dataset.crmAvatar;
        }
      }
      const body = document.getElementById("crm-inspector-body");
      if (!body) return;
      body.dataset.activeId = row.dataset.crmId;
      const av = document.getElementById("crm-det-avatar");
      if (av) {
        av.className = "avatar lg " + row.dataset.crmTone;
        av.textContent = row.dataset.crmInit;
        if (row.dataset.crmAvatar) {
          const image = document.createElement("img");
          image.className = "crm-avatar-image";
          image.alt = "";
          image.onerror = () => image.remove();
          av.append(image);
          image.src = row.dataset.crmAvatar;
        }
      }
      document.getElementById("crm-det-name").textContent = row.dataset.crmName;
      document.getElementById("crm-det-org").textContent = row.dataset.crmOrg || "";
      document.getElementById("crm-det-email-link").href = "/compose?to=" + encodeURIComponent(row.dataset.crmEmail || "");
      const unblock = document.getElementById("crm-det-unblock");
      if (unblock) {
        unblock.dataset.contactUnblock = row.dataset.crmId;
        unblock.hidden = row.dataset.crmBlocked !== "1";
      }
      const recent = document.getElementById("crm-recent-emails");
      if (recent) {
        recent.textContent = "Loading…";
        fetch(`/api/contacts/${encodeURIComponent(row.dataset.crmId)}/recent-emails`, {
          credentials: "same-origin",
        })
          .then((response) => response.ok ? response.json() : { emails: [] })
          .then((payload) => {
            recent.replaceChildren();
            const emails = payload.emails || [];
            if (!emails.length) {
              recent.textContent = "No recent emails";
              return;
            }
            for (const email of emails) {
              const link = document.createElement("a");
              link.className = "crm-recent-email";
              link.href = `/messages/${encodeURIComponent(email.id)}`;
              link.textContent = email.subject || "(no subject)";
              recent.append(link);
            }
          })
          .catch(() => { recent.textContent = "Recent emails unavailable"; });
      }
      document.getElementById("crm-ed-name").value = row.dataset.crmName || "";
      document.getElementById("crm-ed-email").value = row.dataset.crmEmail || "";
      document.getElementById("crm-ed-phone").value = row.dataset.crmPhone || "";
      document.getElementById("crm-ed-org").value = row.dataset.crmOrg || "";
      document.getElementById("crm-ed-notes").value = row.dataset.crmNotes || "";
      const st = document.getElementById("crm-save-status");
      if (st) st.textContent = "";
    }

    function syncCrmBulk() {
      const checked = Array.from(rowsEl.querySelectorAll(".crm-check:checked"));
      const bar = document.getElementById("crm-bulk-bar");
      const cnt = document.getElementById("crm-bulk-count");
      if (!bar) return;
      bar.classList.toggle("open", checked.length > 0);
      if (cnt) cnt.textContent = checked.length + " selected";
    }

    rowsEl.addEventListener("click", (e) => {
      const star = e.target.closest("[data-crm-star]");
      if (star) {
        e.stopPropagation();
        const id = star.dataset.crmStar;
        if (starredSet.has(id)) starredSet.delete(id);
        else starredSet.add(id);
        saveStarred();
        syncStars();
        filterRows();
        return;
      }
      if (e.target.closest(".row-check-wrap")) {
        syncCrmBulk();
        return;
      }
      const row = e.target.closest(".crm-row");
      if (row) selectContact(row);
    });
    const initialContact = rowsEl.querySelector(".crm-row");
    if (initialContact && window.innerWidth > 1099) selectContact(initialContact);
    else rowsEl.querySelectorAll(".crm-row.active").forEach((r) => r.classList.remove("active"));

    const copyBtn = document.getElementById("crm-det-copy");
    if (copyBtn) {
      copyBtn.onclick = () => {
        const em = document.getElementById("crm-ed-email")?.value;
        if (em && navigator.clipboard) {
          navigator.clipboard.writeText(em);
          toast("Copied " + em);
        }
      };
    }

    const delBtn = document.getElementById("crm-det-delete");
    if (delBtn) {
      delBtn.onclick = async () => {
        const id = document.getElementById("crm-inspector-body")?.dataset.activeId;
        if (!id) return;
        const r = await fetch("/api/contacts/" + encodeURIComponent(id), { method: "DELETE" });
        if (r.ok) {
          toast("Contact deleted");
          pjaxNavigate("/contacts");
        }
      };
    }

    const avatarPicker = document.getElementById("crm-avatar-upload");
    const avatarInput = document.getElementById("crm-avatar-input");
    if (avatarPicker && avatarInput) {
      avatarPicker.onclick = () => avatarInput.click();
      avatarInput.onchange = async () => {
        const file = avatarInput.files?.[0];
        const id = document.getElementById("crm-inspector-body")?.dataset.activeId;
        if (!file || !id) return;
        const response = await fetch(`/api/contacts/${encodeURIComponent(id)}/avatar`, {
          method: "POST",
          headers: { "Content-Type": file.type },
          body: file,
        });
        if (response.ok) {
          toast("Avatar updated");
          pjaxNavigate("/contacts");
        } else {
          toast("Could not upload avatar");
        }
      };
    }

    const editForm = document.getElementById("crm-edit-form");
    if (editForm) {
      editForm.onsubmit = async (e) => {
        e.preventDefault();
        const id = document.getElementById("crm-inspector-body")?.dataset.activeId;
        if (!id) return;
        const payload = {
          full_name: document.getElementById("crm-ed-name").value,
          email: document.getElementById("crm-ed-email").value || null,
          phone: document.getElementById("crm-ed-phone").value || null,
          organization: document.getElementById("crm-ed-org").value || null,
          notes: document.getElementById("crm-ed-notes").value || null,
        };
        const r = await fetch("/api/contacts/" + encodeURIComponent(id), {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        if (r.ok) {
          const st = document.getElementById("crm-save-status");
          if (st) st.textContent = "Saved";
          toast("Contact updated");
          pjaxNavigate("/contacts");
        }
      };
    }

    const bulkEmail = document.getElementById("crm-bulk-email");
    if (bulkEmail) {
      bulkEmail.onclick = () => {
        const emails = Array.from(rowsEl.querySelectorAll(".crm-check:checked"))
          .map((c) => c.closest(".crm-row")?.dataset.crmEmail)
          .filter(Boolean);
        if (emails.length) window.location.href = "/compose?to=" + encodeURIComponent(emails.join(", "));
      };
    }
    const bulkDel = document.getElementById("crm-bulk-delete");
    if (bulkDel) {
      bulkDel.onclick = async () => {
        const ids = Array.from(rowsEl.querySelectorAll(".crm-check:checked")).map((c) => c.dataset.crmCheck);
        await Promise.all(ids.map((id) => fetch("/api/contacts/" + encodeURIComponent(id), { method: "DELETE" })));
        toast("Deleted " + ids.length + " contact(s)");
        pjaxNavigate("/contacts");
      };
    }

    const createForm = document.getElementById("create-contact-form");
    if (createForm) {
      createForm.onsubmit = async (e) => {
        e.preventDefault();
        const fd = new FormData(createForm);
        const r = await fetch("/api/contacts", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            full_name: fd.get("full_name"),
            email: fd.get("email") || null,
            phone: fd.get("phone") || null,
            organization: fd.get("organization") || null,
          }),
        });
        if (r.ok) {
          toast("Contact created");
          pjaxNavigate("/contacts");
        }
      };
    }
  }

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && document.body.classList.contains("crm-inspector-open")) {
      document.body.classList.remove("crm-inspector-open");
    }
  });

  /* 7. Drive D2 + D3 Grid/List + Filter + Upload */
  function initDrive() {
    const drop = document.getElementById("drive-dropzone");
    if (!drop) return;
    const activeUploads = new Map();
    const progressPanel = document.getElementById("drive-upload-progress");
    const savedView = localStorage.getItem("mg_drive_view") || "grid";
    drop.dataset.view = savedView;
    document.querySelectorAll("[data-drive-view]").forEach((b) => {
      b.classList.toggle("active", b.dataset.driveView === savedView);
      b.onclick = () => {
        const v = b.dataset.driveView;
        localStorage.setItem("mg_drive_view", v);
        drop.dataset.view = v;
        document.querySelectorAll("[data-drive-view]").forEach((x) => x.classList.toggle("active", x === b));
      };
    });
    document.querySelectorAll("[data-drive-filter]").forEach((b) => {
      b.onclick = () => {
        const cat = b.dataset.driveFilter;
        document.querySelectorAll("[data-drive-filter]").forEach((x) => x.classList.toggle("active", x === b));
        drop.querySelectorAll("[data-drive-item]").forEach((item) => {
          item.style.display = cat === "all" || item.dataset.driveCat === cat ? "" : "none";
        });
      };
    });
    let refreshAfterUploads = false;
    async function uploadFile(file, destinationFolder = currentFolder) {
      if (!file) return;
      const controller = new AbortController();
      let uploadId = null;
      let progressRow = null;
      activeUploads.set(file, { controller, cancel: () => uploadId && fetch(`/api/drive/uploads/${encodeURIComponent(uploadId)}`, { method: "DELETE" }) });
      try {
        if (file.size > 8 * 1024 * 1024) {
          progressPanel.hidden = false;
          progressRow = document.createElement("div");
          progressRow.className = "drive-upload-row";
          progressRow.innerHTML = `<div><span data-upload-name></span> · <span data-upload-percent>0%</span><button type="button" class="ico-btn sm" data-cancel-upload aria-label="Cancel upload" title="Cancel upload">×</button></div><progress max="100" value="0"></progress>`;
          progressRow.querySelector("[data-upload-name]").textContent = file.name;
          progressPanel.appendChild(progressRow);
          progressRow.querySelector("[data-cancel-upload]").onclick = () => {
            controller.abort();
            activeUploads.get(file)?.cancel();
          };
          const progress = progressRow.querySelector("progress");
          const percentLabel = progressRow.querySelector("[data-upload-percent]");
          const init = await fetch("/api/drive/uploads", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              filename: file.name,
              content_type: file.type || "application/octet-stream",
              size_bytes: file.size,
              parent_id: destinationFolder,
            }),
            signal: controller.signal,
          });
          if (!init.ok) throw new Error("Could not start upload");
          const plan = await init.json();
          uploadId = plan.id;
          activeUploads.set(file, { controller, cancel: () => fetch(`/api/drive/uploads/${encodeURIComponent(uploadId)}`, { method: "DELETE" }) });
          for (let part = 0; part < plan.part_count; part++) {
            const start = part * plan.part_size;
            const response = await fetch(`/api/drive/uploads/${encodeURIComponent(plan.id)}/parts/${part}`, {
              method: "PUT",
              body: file.slice(start, Math.min(file.size, start + plan.part_size)),
              signal: controller.signal,
            });
            if (!response.ok) throw new Error("Upload part failed");
            const percent = Math.round(Math.min(file.size, start + plan.part_size) / file.size * 100);
            progress.value = percent;
            percentLabel.textContent = `${percent}%`;
          }
          const complete = await fetch(`/api/drive/uploads/${encodeURIComponent(plan.id)}/complete`, { method: "POST", signal: controller.signal });
          if (!complete.ok) throw new Error("Could not complete upload");
        } else {
          const response = await fetch("/api/drive/files", {
            method: "POST",
            headers: {
              "Content-Type": file.type || "application/octet-stream",
              "X-Filename": file.name,
              ...(destinationFolder ? { "X-Drive-Folder": destinationFolder } : {}),
            },
            body: file,
            signal: controller.signal,
          });
          if (!response.ok) throw new Error("Upload failed");
        }
        toast("Uploaded " + file.name);
        refreshAfterUploads = true;
      } catch (error) {
        if (uploadId) activeUploads.get(file)?.cancel();
        if (error.name !== "AbortError") toast(error.message || "Upload failed");
      } finally {
        activeUploads.delete(file);
        progressRow?.remove();
        if (progressPanel) progressPanel.hidden = progressPanel.childElementCount === 0;
        if (!activeUploads.size && refreshAfterUploads) {
          refreshAfterUploads = false;
          pjaxNavigate(location.pathname + location.search);
        }
      }
    }
    const fileInput = document.getElementById("drive-file-input");
    const upBtn = document.getElementById("drive-upload-btn");
    if (upBtn && fileInput) upBtn.onclick = () => fileInput.click();
    if (fileInput) fileInput.onchange = () => {
      Array.from(fileInput.files || []).forEach((file) => uploadFile(file));
      fileInput.value = "";
    };
    drop.addEventListener("dragover", (e) => { e.preventDefault(); drop.classList.add("dragover"); });
    drop.addEventListener("dragleave", () => drop.classList.remove("dragover"));
    drop.addEventListener("drop", (e) => {
      e.preventDefault();
      drop.classList.remove("dragover");
      const destination = e.target.closest("[data-folder-drop]")?.dataset.folderDrop || currentFolder;
      Array.from(e.dataTransfer.files || []).forEach((file) => uploadFile(file, destination));
    });
    const currentFolder = drop.dataset.currentFolder || null;
    const sendJson = (url, method, data) => fetch(url, {
      method,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(data),
    });
    document.getElementById("drive-new-folder")?.addEventListener("click", async () => {
      const name = await appDialog({
        title: "New Drive folder",
        message: "Choose a name for the new folder.",
        input: { value: "", placeholder: "Folder name" },
        confirmLabel: "Create",
      });
      if (!name?.trim()) return;
      const response = await sendJson("/api/drive/folders", "POST", { name, parent_id: currentFolder });
      if (response.ok) pjaxNavigate(location.pathname + location.search);
      else toast("Could not create folder");
    });
    drop.querySelectorAll("[data-rename-folder]").forEach((button) => {
      button.addEventListener("click", async () => {
        const folder = button.closest("[data-drive-folder]");
        const name = await appDialog({
          title: "Rename folder",
          message: "Choose a new folder name.",
          input: { value: folder?.dataset.name || "", placeholder: "Folder name" },
          confirmLabel: "Save",
        });
        if (!name?.trim() || !folder) return;
        const response = await sendJson(`/api/drive/folders/${encodeURIComponent(button.dataset.renameFolder)}`, "PUT", {
          name, parent_id: folder.dataset.parentId || null,
        });
        if (response.ok) pjaxNavigate(location.pathname + location.search);
        else toast("Could not rename folder");
      });
    });
    drop.querySelectorAll("[data-delete-folder]").forEach((button) => {
      button.addEventListener("click", async () => {
        if (!await appDialog({ title: "Delete folder?", message: "Delete this empty folder?", confirmLabel: "Delete", danger: true })) return;
        const response = await fetch(`/api/drive/folders/${encodeURIComponent(button.dataset.deleteFolder)}`, { method: "DELETE" });
        if (response.ok) pjaxNavigate(location.pathname + location.search);
        else toast("Move or delete folder contents first");
      });
    });
    const shareDialog = document.getElementById("drive-share-dialog");
    const shareForm = document.getElementById("drive-share-form");
    const shareResult = document.getElementById("drive-share-result");
    const shareCopy = document.getElementById("drive-share-copy");
    const existingShares = document.getElementById("drive-existing-shares");
    const shareEscape = (value) => String(value ?? "").replace(/[&<>"']/g, (char) => ({
      "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
    })[char]);
    fetch("/api/drive/users").then((response) => response.ok ? response.json() : { users: [] }).then((data) => {
      const userSelect = shareForm?.elements.user_id;
      if (userSelect) userSelect.innerHTML = (data.users || []).map((user) =>
        `<option value="${shareEscape(user.id)}">${shareEscape(user.display_name)} · ${shareEscape(user.email)}</option>`
      ).join("");
    }).catch(() => {});
    const setShareVisibility = () => {
      const visibility = shareForm?.elements.visibility.value;
      shareDialog?.querySelectorAll("[data-share-workspace], [data-share-permission]").forEach((el) => { el.hidden = visibility !== "workspace"; });
      shareDialog?.querySelectorAll("[data-share-public]").forEach((el) => { el.hidden = visibility !== "public"; });
    };
    shareForm?.elements.visibility.addEventListener("change", setShareVisibility);
    document.getElementById("drive-share-close")?.addEventListener("click", () => { shareDialog.hidden = true; });
    shareCopy?.addEventListener("click", async () => {
      if (!shareCopy.dataset.url) return;
      try {
        await navigator.clipboard.writeText(shareCopy.dataset.url);
        toast("Public link copied");
      } catch { shareResult.textContent = "Select and copy the link above."; }
    });
    async function loadShares(fileId) {
      const response = await fetch(`/api/drive/files/${encodeURIComponent(fileId)}/shares`);
      const data = await response.json().catch(() => ({}));
      if (!response.ok) { existingShares.textContent = "Could not load shares."; return; }
      const workspaceItems = (data.workspace || []).map((share) =>
        `<div class="drive-share-item"><span>${shareEscape(share.display_name)} · ${shareEscape(share.permission)}</span><button type="button" class="ico-btn sm danger" data-revoke-share="${shareEscape(share.id)}" title="Revoke access" aria-label="Revoke access">×</button></div>`
      ).join("");
      const publicItems = (data.public || []).map((share) => {
        const expiry = share.expires_at ? ` · expires ${new Date(Number(share.expires_at) * 1000).toLocaleString()}` : "";
        return `<div class="drive-share-item"><span>Public link · ${Number(share.download_count)} downloads${share.password_protected ? " · password" : ""}${shareEscape(expiry)}</span><button type="button" class="ico-btn sm danger" data-revoke-share="${shareEscape(share.id)}" title="Revoke link" aria-label="Revoke public link">×</button></div>`;
      }).join("");
      existingShares.innerHTML = workspaceItems + publicItems;
      existingShares.querySelectorAll("[data-revoke-share]").forEach((button) => button.addEventListener("click", async () => {
        const removed = await fetch(`/api/drive/shares/${encodeURIComponent(button.dataset.revokeShare)}`, { method: "DELETE" });
        if (removed.ok) loadShares(fileId);
      }));
    }
    drop.querySelectorAll("[data-share-drive]").forEach((button) => button.addEventListener("click", async () => {
      shareForm.dataset.fileId = button.dataset.shareDrive;
      shareForm.reset();
      shareResult.textContent = "";
      shareCopy.hidden = true;
      shareCopy.dataset.url = "";
      setShareVisibility();
      existingShares.textContent = "Loading shares…";
      shareDialog.hidden = false;
      loadShares(button.dataset.shareDrive);
    }));
    shareForm?.addEventListener("submit", async (event) => {
      event.preventDefault();
      const visibility = shareForm.elements.visibility.value;
      const expiresValue = shareForm.elements.expires_at.value;
      const payload = {
        visibility,
        user_id: visibility === "workspace" ? shareForm.elements.user_id.value : null,
        permission: shareForm.elements.permission.value,
        expires_at: visibility === "public" && expiresValue ? Math.floor(new Date(expiresValue).getTime() / 1000) : null,
        password: visibility === "public" ? shareForm.elements.password.value || null : null,
      };
      const response = await sendJson(`/api/drive/files/${encodeURIComponent(shareForm.dataset.fileId)}/shares`, "POST", payload);
      const data = await response.json().catch(() => ({}));
      if (!response.ok) { shareResult.textContent = data.error || "Could not create share."; return; }
      if (data.url) {
        const link = location.origin + data.url;
        shareResult.innerHTML = `<a href="${shareEscape(link)}" target="_blank" rel="noreferrer">${shareEscape(link)}</a>`;
        shareCopy.dataset.url = link;
        shareCopy.hidden = false;
      } else {
        shareResult.textContent = "Workspace access granted.";
        shareCopy.hidden = true;
      }
      loadShares(shareForm.dataset.fileId);
    });
    const selected = new Set();
    const bulkBar = document.getElementById("drive-bulk-bar");
    const bulkMoveButton = document.getElementById("drive-bulk-move");
    const bulkDeleteButton = document.getElementById("drive-bulk-delete");
    const syncSelection = () => {
      document.getElementById("drive-selection-count").textContent = `${selected.size} selected`;
      bulkBar.hidden = selected.size === 0;
      const canManage = [...selected].every((id) =>
        drop.querySelector(`[data-select-drive="${CSS.escape(id)}"]`)?.dataset.canManage === "true"
      );
      if (bulkMoveButton) bulkMoveButton.disabled = !canManage;
      if (bulkDeleteButton) bulkDeleteButton.disabled = !canManage;
    };
    drop.querySelectorAll("[data-select-drive]").forEach((checkbox) => {
      checkbox.addEventListener("change", () => {
        const id = checkbox.dataset.selectDrive;
        if (checkbox.checked) selected.add(id);
        else selected.delete(id);
        drop.querySelectorAll(`[data-select-drive="${CSS.escape(id)}"]`).forEach((item) => { item.checked = checkbox.checked; });
        syncSelection();
      });
    });
    const bulkDestination = document.getElementById("drive-bulk-destination");
    fetch("/api/drive/folders?all=true").then((response) => response.ok ? response.json() : { folders: [] }).then((data) => {
      if (!bulkDestination) return;
      const folders = data.folders || [];
      const byId = new Map(folders.map((folder) => [folder.id, folder]));
      const label = (folder) => {
        const parts = [folder.name];
        let parent = folder.parent_id;
        for (let depth = 0; parent && depth < 64; depth++) {
          const ancestor = byId.get(parent);
          if (!ancestor) break;
          parts.unshift(ancestor.name);
          parent = ancestor.parent_id;
        }
        return parts.join(" / ");
      };
      bulkDestination.innerHTML = '<option value="">Drive root</option>' + folders.map((folder) =>
        `<option value="${shareEscape(folder.id)}">${shareEscape(label(folder))}</option>`
      ).join("");
    }).catch(() => {});
    document.getElementById("drive-bulk-delete")?.addEventListener("click", async () => {
      if (!selected.size || !await appDialog({
        title: "Delete selected files?",
        message: `Delete ${selected.size} selected files?`,
        confirmLabel: "Delete",
        danger: true,
      })) return;
      const response = await sendJson("/api/drive/bulk", "POST", { action: "delete", file_ids: [...selected] });
      if (response.ok) pjaxNavigate(location.pathname + location.search);
      else toast("Could not delete selected files");
    });
    document.getElementById("drive-bulk-move")?.addEventListener("click", async () => {
      if (!selected.size) return;
      const response = await sendJson("/api/drive/bulk", "POST", {
        action: "move", file_ids: [...selected], parent_id: bulkDestination?.value || null,
      });
      if (response.ok) pjaxNavigate(location.pathname + location.search);
      else toast("Could not move selected files");
    });
    document.getElementById("drive-bulk-download")?.addEventListener("click", async () => {
      if (!selected.size) return;
      const response = await sendJson("/api/drive/bulk.zip", "POST", { file_ids: [...selected] });
      if (!response.ok) { toast("Could not create ZIP"); return; }
      const url = URL.createObjectURL(await response.blob());
      const link = document.createElement("a");
      link.href = url;
      link.download = "drive-files.zip";
      link.click();
      URL.revokeObjectURL(url);
    });
    drop.addEventListener("dragstart", (event) => {
      const file = event.target.closest("[data-drive-item]");
      const folder = event.target.closest("[data-drive-folder]");
      if (file) event.dataTransfer.setData("text/drive-file", file.dataset.driveItem);
      else if (folder) event.dataTransfer.setData("text/drive-folder", folder.dataset.driveFolder);
    });
    drop.querySelectorAll("[data-folder-drop]").forEach((folder) => {
      folder.addEventListener("dragover", (event) => {
        event.preventDefault();
        folder.classList.add("folder-drop-active");
      });
      folder.addEventListener("dragleave", () => folder.classList.remove("folder-drop-active"));
      folder.addEventListener("drop", async (event) => {
        event.preventDefault();
        event.stopPropagation();
        folder.classList.remove("folder-drop-active");
        if (event.dataTransfer.files.length) {
          Array.from(event.dataTransfer.files).forEach((file) => uploadFile(file, folder.dataset.folderDrop));
          return;
        }
        const fileId = event.dataTransfer.getData("text/drive-file");
        const folderId = event.dataTransfer.getData("text/drive-folder");
        if (fileId) {
          const response = await sendJson(`/api/drive/files/${encodeURIComponent(fileId)}/move`, "PUT", { parent_id: folder.dataset.folderDrop });
          if (response.ok) pjaxNavigate(location.pathname + location.search);
        } else if (folderId && folderId !== folder.dataset.folderDrop) {
          const source = drop.querySelector(`[data-drive-folder="${CSS.escape(folderId)}"]`);
          const response = await sendJson(`/api/drive/folders/${encodeURIComponent(folderId)}`, "PUT", {
            name: source?.dataset.name || "Folder", parent_id: folder.dataset.folderDrop,
          });
          if (response.ok) pjaxNavigate(location.pathname + location.search);
        }
      });
    });
  }

  /* 8. Admin Branding & Logo Upload */
  function initAdminDomains() {
    const app = document.getElementById("admin-domains-app");
    if (!app) return;
    const list = document.getElementById("admin-domain-list");
    const listHeader = document.getElementById("admin-domain-list-header");
    const detail = document.getElementById("admin-domain-detail");
    const wizard = document.getElementById("admin-domain-wizard");
    const providers = ["none", "memory", "cloudflare", "resend", "ses", "smtp"];
    const providerLabel = (provider) => ({
      cloudflare: "Cloudflare", resend: "Resend", ses: "Amazon SES",
      smtp: "SMTP", memory: "Memory (local testing)", none: "None",
    }[provider] || provider);
    let current = null;
    let currentDns = null;
    const credentialForms = (saved = {}) => `
      <fieldset class="domain-provider-form" data-credential-provider="cloudflare" data-saved="${!!saved.cloudflare}"><legend>Cloudflare</legend><p>${saved.cloudflare ? "Saved credentials · " + esc(JSON.stringify(saved.cloudflare)) : "Credentials are validated on save."}</p><label>Account ID<input class="input" name="cf_account_id" autocomplete="off"></label><label>API token<input class="input" name="cf_api_token" type="password" autocomplete="new-password"></label></fieldset>
      <fieldset class="domain-provider-form" data-credential-provider="resend" data-saved="${!!saved.resend}"><legend>Resend</legend><p>${saved.resend ? "Saved credentials · " + esc(JSON.stringify(saved.resend)) : "Webhook secret is used to verify inbound events."}</p><label>API key<input class="input" name="resend_api_key" type="password" autocomplete="new-password"></label><label>Webhook secret<input class="input" name="resend_webhook_secret" type="password" autocomplete="new-password"></label></fieldset>
      <fieldset class="domain-provider-form" data-credential-provider="ses" data-saved="${!!saved.ses}"><legend>Amazon SES</legend><p>${saved.ses ? "Saved credentials · " + esc(JSON.stringify(saved.ses)) : "Credentials are checked with STS before saving."}</p><label>Region<input class="input" name="ses_region" placeholder="us-east-1"></label><label>Access key ID<input class="input" name="ses_access_key_id" autocomplete="off"></label><label>Secret access key<input class="input" name="ses_secret_access_key" type="password" autocomplete="new-password"></label><label>Inbound S3 bucket<input class="input" name="ses_s3_bucket"></label><label>SNS topic ARN<input class="input" name="ses_sns_topic"></label></fieldset>
      <fieldset class="domain-provider-form" data-credential-provider="smtp" data-saved="${!!saved.smtp}"><legend>SMTP</legend><p>${saved.smtp ? "Saved credentials · " + esc(JSON.stringify(saved.smtp)) : "Native deployments connect directly to this host."}</p><label>Host<input class="input" name="smtp_host"></label><label>Port<input class="input" name="smtp_port" type="number" min="1" max="65535"></label><label>Security<select class="input" name="smtp_tls">${saved.smtp ? '<option value="" selected>Keep saved setting</option>' : ''}<option value="starttls">STARTTLS</option><option value="tls">TLS</option><option value="none">None</option></select></label><label>Username<input class="input" name="smtp_username"></label><label>Password<input class="input" name="smtp_password" type="password" autocomplete="new-password"></label></fieldset>`;
    const toggleCredentialForms = (root, selected) => root.querySelectorAll("[data-credential-provider]").forEach((panel) => {
      const active = selected.includes(panel.dataset.credentialProvider);
      panel.hidden = !active;
      const requiredFields = { cloudflare: ["cf_account_id", "cf_api_token"], resend: ["resend_api_key", "resend_webhook_secret"], ses: ["ses_region", "ses_access_key_id", "ses_secret_access_key", "ses_s3_bucket", "ses_sns_topic"], smtp: ["smtp_host", "smtp_port"] }[panel.dataset.credentialProvider] || [];
      panel.querySelectorAll("input").forEach((input) => { input.required = active && panel.dataset.saved !== "true" && requiredFields.includes(input.name); });
    });
    const collectCredentials = (form, selected) => {
      const values = Object.fromEntries(new FormData(form));
      const credentials = {};
      [...new Set(selected.filter((provider) => !["none", "memory"].includes(provider)))].forEach((provider) => {
        const saved = form.querySelector('[data-credential-provider="' + provider + '"]')?.dataset.saved === "true";
        const include = (name) => !saved || String(values[name] || "").trim() ? values[name] : undefined;
        if (provider === "cloudflare") credentials.cloudflare = { account_id: include("cf_account_id") || "", api_token: include("cf_api_token") || "" };
        if (provider === "resend") credentials.resend = { api_key: include("resend_api_key") || "", webhook_secret: include("resend_webhook_secret") || "" };
        if (provider === "ses") credentials.ses = { region: include("ses_region") || "", access_key_id: include("ses_access_key_id") || "", secret_access_key: include("ses_secret_access_key") || "", inbound_s3_bucket: include("ses_s3_bucket") || "", sns_topic: include("ses_sns_topic") || "" };
        if (provider === "smtp") {
          const port = include("smtp_port");
          credentials.smtp = { host: include("smtp_host") || "", port: port ? Number(port) : undefined, tls: include("smtp_tls") || "", username: include("smtp_username") || undefined, password: include("smtp_password") || undefined };
        }
      });
      return credentials;
    };
    const renderInboundHook = (container, provider) => {
      const path = provider === "resend" ? "/api/inbound/resend" : provider === "ses" ? "/api/inbound/ses" : null;
      container.innerHTML = path ? '<p>Configure the inbound provider webhook at this URL: <code>' + esc(location.origin + path) + '</code> <button class="pill-btn domain-hook-copy" type="button">' + ICO.clip + ' Copy</button></p>' : "";
      container.querySelector(".domain-hook-copy")?.addEventListener("click", () => navigator.clipboard?.writeText(location.origin + path).then(() => toast("Webhook URL copied")));
    };
    const api = async (url, method = "GET", body) => fetch(url, {
      method,
      headers: body ? { "Content-Type": "application/json" } : {},
      body: body ? JSON.stringify(body) : undefined,
    });
    const renderDns = (target, data) => {
      const copyButton = (row) => '<button class="ico-btn sm domain-copy" type="button" title="Copy expected value" data-copy="' + esc(row.expected) + '" aria-label="Copy expected value"><svg aria-hidden="true" viewBox="0 0 24 24"><rect x="8" y="8" width="12" height="12" rx="2"></rect><path d="M16 8V5a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h3"></path></svg></button>';
      const statusText = (row) => row.status[0].toUpperCase() + row.status.slice(1);
      const statusClass = (row) => row.status === "pass" ? "ok" : row.status === "missing" ? "warn" : "bad";
      const tableRows = data.records.map((row) => '<tr><td>' + esc(row.kind) + '</td><td>' + esc(row.name) + '</td><td>' + esc(row.expected) + '</td><td>' + esc(row.live) + '</td><td><span class="status-pill ' + statusClass(row) + '">' + esc(statusText(row)) + '</span></td><td>' + copyButton(row) + '</td></tr>').join("");
      const cards = data.records.map((row) => '<article class="domain-dns-card"><header class="domain-dns-card-header"><span class="domain-dns-type">' + esc(row.kind) + '</span><span class="status-pill ' + statusClass(row) + '">' + esc(statusText(row)) + '</span>' + copyButton(row) + '</header><dl class="domain-dns-fields"><div><dt>Name</dt><dd>' + esc(row.name) + '</dd></div><div><dt>Expected</dt><dd>' + esc(row.expected) + '</dd></div><div><dt>Live</dt><dd>' + esc(row.live) + '</dd></div></dl></article>').join("");
      target.innerHTML = '<p class="domain-source">Live values · ' + esc(data.source) + '</p><div class="domain-dns-table"><table class="domain-dns"><thead><tr><th>Type</th><th>Name</th><th>Expected</th><th>Live</th><th>Status</th><th>Copy</th></tr></thead><tbody>' + tableRows + '</tbody></table><div class="domain-dns-cards">' + cards + '</div></div>';
      target.querySelectorAll("[data-copy]").forEach((button) => button.onclick = () => navigator.clipboard?.writeText(button.dataset.copy).then(() => toast("DNS value copied")));
    };
    const loadDns = async (id, target) => {
      const response = await api("/api/admin/domains/" + encodeURIComponent(id) + "/dns");
      if (!response.ok) { target.textContent = "DNS lookup unavailable."; return null; }
      const data = await response.json();
      currentDns = data;
      renderDns(target, data);
      return data;
    };
    const withMxConfirmation = async (id, receivingProvider, proceed) => {
      const checkUrl = "/api/admin/domains/" + encodeURIComponent(id) + "/providers/confirm-mx";
      const check = await api(checkUrl, "POST", { receiving_provider: receivingProvider, confirmed: false });
      if (check.ok) return (await proceed()) !== false;
      const error = await check.json().catch(() => ({}));
      const message = String(error.message || error.error || "");
      if (check.status !== 409 || !message.includes("MX_CONFLICT:")) {
        toast(error.message || error.error || "Could not verify MX ownership");
        return false;
      }
      await loadDns(id, document.createElement("div"));
      const dialog = document.getElementById("admin-mx-conflict-dialog");
      document.getElementById("admin-mx-conflict-copy").textContent =
        "Current MX owner: " + (currentDns?.mx_owner || "unknown") + ". Switching to " +
        receivingProvider + " will not edit DNS. Review the required records before continuing.";
      const form = dialog.querySelector("form");
      const accepted = await new Promise((resolve) => {
        const finish = (value) => {
          form.onsubmit = null;
          dialog.removeEventListener("cancel", cancel);
          if (dialog.open) dialog.close();
          resolve(value);
        };
        const cancel = (event) => { event.preventDefault(); finish(false); };
        form.onsubmit = (event) => { event.preventDefault(); finish(event.submitter?.value === "confirm"); };
        dialog.addEventListener("cancel", cancel, { once: true });
        dialog.showModal();
      });
      if (!accepted) return false;
      const confirmed = await api(checkUrl, "POST", { receiving_provider: receivingProvider, confirmed: true });
      if (!confirmed.ok) { toast("MX confirmation failed"); return false; }
      return (await proceed()) !== false;
    };
    const refresh = async () => {
      const response = await api("/api/admin/domains");
      if (!response.ok) { list.innerHTML = '<p class="settings-empty">Could not load domains.</p>'; return; }
      const data = await response.json();
      list.innerHTML = data.domains.map((domain) => '<button class="domain-row" type="button" data-domain-open="' + esc(domain.id) + '"><span><strong>' + esc(domain.name) + '</strong><small>' + esc(domain.status) + ' · ' + esc(domain.dns_mode) + '</small></span><span><small>Sending</small>' + esc(providerLabel(domain.sending_provider)) + '</span><span><small>Receiving</small>' + esc(providerLabel(domain.receiving_provider)) + '</span><span class="status-pill ' + esc(domain.dns_health_status === "ok" ? "ok" : domain.dns_health_status === "warn" ? "warn" : "bad") + '">' + esc(domain.dns_health || "0/5") + ' passing</span></button>').join("") || '<p class="settings-empty">No domains yet. Add one to configure mail delivery.</p>';
      list.querySelectorAll("[data-domain-open]").forEach((button) => button.onclick = () => openDomain(button.dataset.domainOpen));
    };
    const openDomain = async (id) => {
      const response = await api("/api/admin/domains/" + encodeURIComponent(id));
      if (!response.ok) return;
      const data = await response.json();
      current = data.domain;
      listHeader.hidden = true;
      list.hidden = true;
      detail.hidden = false;
      detail.innerHTML = `
        <header class="domain-detail-heading">
          <button class="domain-back-button" type="button" data-domain-back><svg aria-hidden="true" viewBox="0 0 24 24"><path d="m15 18-6-6 6-6"></path></svg><span>Domains</span></button>
          <div><h2>${esc(current.name)}</h2><p>Provider switching never edits DNS records.</p></div>
        </header>
        <div class="domain-provider-cards">${providers.map((provider) => '<article class="domain-provider-card"><strong>' + esc(providerLabel(provider)) + '</strong><small>' + (data.providers.credentials[provider] ? 'Credentials saved · ' + esc(JSON.stringify(data.providers.credentials[provider])) : 'Not configured') + '</small></article>').join("")}</div>
        <form id="domain-provider-form" class="domain-provider-editor">
          <div class="domain-provider-selects">
            <label class="domain-field-label">Sending<select class="input" name="sending_provider">${providers.map((provider) => '<option value="' + provider + '"' + (current.sending_provider === provider ? ' selected' : '') + '>' + esc(providerLabel(provider)) + '</option>').join("")}</select></label>
            <label class="domain-field-label">Receiving<select class="input" name="receiving_provider">${providers.map((provider) => '<option value="' + provider + '"' + (current.receiving_provider === provider ? ' selected' : '') + '>' + esc(providerLabel(provider)) + '</option>').join("")}</select></label>
          </div>
          <div data-domain-credential-forms class="domain-credential-forms">${credentialForms(data.providers.credentials)}</div>
          <div data-domain-webhook class="domain-provider-webhook"></div>
          <footer class="domain-provider-actions"><button class="pill-btn primary" type="submit">Save providers</button></footer>
        </form>
        <form id="domain-test-form" class="domain-test-row">
          <label class="domain-field-label">Send a test email<input class="input" name="to" type="email" placeholder="name@example.com" required></label>
          <button class="pill-btn" type="submit">Send email</button>
        </form>
        <section class="card settings-section domain-dns-section"><header><h3>DNS records</h3><p>MX, SPF, provider DKIM, DMARC and return-path.</p></header><div id="domain-dns-table"></div></section>`;
      detail.querySelector("[data-domain-back]").onclick = () => { detail.hidden = true; list.hidden = false; listHeader.hidden = false; };
      const dnsTarget = document.getElementById("domain-dns-table");
      await loadDns(id, dnsTarget);
      const cloudflarePanel = document.createElement("section");
      cloudflarePanel.className = "card settings-section";
      cloudflarePanel.hidden = true;
      cloudflarePanel.innerHTML = '<header><h3>Cloudflare Email Routing</h3><p data-cloudflare-status>Checking zone status…</p></header><div class="settings-actions"><button class="pill-btn" type="button" data-cloudflare-apply>Apply DNS via Cloudflare</button><button class="pill-btn" type="button" data-cloudflare-enable>Enable Email Routing</button></div>';
      detail.insertBefore(cloudflarePanel, detail.firstChild.nextSibling);
      if (current.receiving_provider === "cloudflare") {
        const cloudflareStatus = await api("/api/admin/domains/" + encodeURIComponent(id) + "/cloudflare/status");
        if (cloudflareStatus.ok) {
          const status = await cloudflareStatus.json();
          cloudflarePanel.hidden = false;
          cloudflarePanel.querySelector("[data-cloudflare-status]").textContent = "Zone " + status.zone.name + " · Email Routing " + (status.email_routing.enabled ? "enabled" : "disabled");
          cloudflarePanel.querySelector("[data-cloudflare-enable]").disabled = status.email_routing.enabled;
          cloudflarePanel.querySelector("[data-cloudflare-enable]").onclick = async () => {
            const result = await api("/api/admin/domains/" + encodeURIComponent(id) + "/cloudflare/email-routing/enable", "POST", {});
            toast(result.ok ? "Email Routing enabled" : "Could not enable Email Routing");
            if (result.ok) await openDomain(id);
          };
          cloudflarePanel.querySelector("[data-cloudflare-apply]").onclick = async () => {
            const preview = await api("/api/admin/domains/" + encodeURIComponent(id) + "/cloudflare/dns-preview", "POST", {});
            if (!preview.ok) { toast("Could not preview Cloudflare DNS changes"); return; }
            const plan = await preview.json();
            const dialog = document.createElement("dialog");
            dialog.className = "card domain-dialog";
            dialog.innerHTML = '<form method="dialog"><h2>Apply DNS via Cloudflare?</h2><p>Review the record changes before continuing.</p><ul>' + (plan.changes.length ? plan.changes.map((change) => '<li><strong>' + esc(change.action) + ' ' + esc(change.record_type) + '</strong> ' + esc(change.name) + ': ' + esc(change.current || "Missing") + ' → ' + esc(change.expected) + '</li>').join("") : '<li>No DNS changes are needed.</li>') + '</ul><div class="settings-actions"><button class="pill-btn" value="cancel">Cancel</button><button class="pill-btn primary" value="confirm">Apply changes</button></div></form>';
            document.body.append(dialog);
            dialog.addEventListener("close", async () => {
              if (dialog.returnValue === "confirm") {
                const applied = await api("/api/admin/domains/" + encodeURIComponent(id) + "/cloudflare/apply-dns", "POST", { confirm: true });
                toast(applied.ok ? "Cloudflare DNS updated" : "Could not update Cloudflare DNS");
              }
              dialog.remove();
            }, { once: true });
            dialog.showModal();
          };
        }
      }
      const providerForm = document.getElementById("domain-provider-form");
      const credentialRoot = detail.querySelector("[data-domain-credential-forms]");
      const updateProviderFields = () => {
        const selected = [providerForm.elements.sending_provider.value, providerForm.elements.receiving_provider.value];
        toggleCredentialForms(credentialRoot, selected);
        renderInboundHook(detail.querySelector("[data-domain-webhook]"), providerForm.elements.receiving_provider.value);
      };
      providerForm.elements.sending_provider.addEventListener("change", updateProviderFields);
      providerForm.elements.receiving_provider.addEventListener("change", updateProviderFields);
      updateProviderFields();
      providerForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(providerForm));
        await saveProviders(input, id, providerForm, refresh, openDomain, input.receiving_provider !== current.receiving_provider);
      };
      document.getElementById("domain-test-form").onsubmit = async (event) => {
        event.preventDefault();
        const to = new FormData(event.currentTarget).get("to");
        const result = await api("/api/admin/domains/" + encodeURIComponent(id) + "/test-email", "POST", { to });
        toast(result.ok ? "Test email sent" : "Test email failed");
      };
    };
    const saveProviders = async (input, id, form, refreshList, reopen, requireMxConfirmation = true) => {
      const credentials = collectCredentials(form, [input.sending_provider, input.receiving_provider]);
      const save = async () => {
        const response = await api("/api/admin/domains/" + encodeURIComponent(id) + "/providers", "PUT", {
          sending_provider: input.sending_provider, receiving_provider: input.receiving_provider, credentials,
        });
        if (response.ok) { toast("Providers saved"); await refreshList(); await reopen(id); return true; }
        else { const error = await response.json().catch(() => ({})); toast(error.message || error.error || "Could not save providers"); return false; }
      };
      if (requireMxConfirmation) return withMxConfirmation(id, input.receiving_provider, save);
      else await save();
    };
    const form = wizard.querySelector("form");
    const wizardCredentialRoot = wizard.querySelector("[data-wizard-credential-forms]");
    wizardCredentialRoot.innerHTML = credentialForms();
    form.elements.sending_provider.addEventListener("change", () => toggleCredentialForms(wizardCredentialRoot, [form.elements.sending_provider.value, form.elements.receiving_provider.value]));
    form.elements.receiving_provider.addEventListener("change", () => {
      toggleCredentialForms(wizardCredentialRoot, [form.elements.sending_provider.value, form.elements.receiving_provider.value]);
      renderInboundHook(wizard.querySelector("[data-inbound-webhook]"), form.elements.receiving_provider.value);
    });
    let step = 1;
    const setStep = (next) => {
      step = Math.max(1, Math.min(6, next));
      wizard.querySelectorAll("[data-domain-step]").forEach((panel) => { panel.hidden = Number(panel.dataset.domainStep) !== step; });
      document.getElementById("admin-domain-step-label").textContent = "Step " + step + " of 6 · " + ["Domain", "Receiving provider", "Sending provider", "Credentials", "DNS records", "Verify"][step - 1];
      wizard.querySelector("[data-domain-prev]").disabled = step === 1;
      wizard.querySelector("[data-domain-next]").textContent = step === 6 ? "Done" : "Continue";
      if (step === 2) renderInboundHook(wizard.querySelector("[data-inbound-webhook]"), form.elements.receiving_provider.value);
      if (step === 4) toggleCredentialForms(wizard.querySelector("[data-wizard-credential-forms]"), [form.elements.sending_provider.value, form.elements.receiving_provider.value]);
    };
    wizard.querySelector("[data-domain-prev]").onclick = () => setStep(step - 1);
    wizard.querySelector("[data-domain-next]").onclick = async () => {
      if (step === 6) { wizard.close(); await refresh(); return; }
      if (step === 4) {
        if (!form.reportValidity()) return;
        const input = Object.fromEntries(new FormData(form));
        if (!wizard.dataset.domainId) {
          const created = await api("/api/admin/domains", "POST", { name: input.name, dns_mode: input.dns_mode });
          if (!created.ok) { toast("Could not create domain"); return; }
          const domain = await created.json();
          wizard.dataset.domainId = domain.id;
        }
        const credentials = collectCredentials(form, [input.sending_provider, input.receiving_provider]);
        const domainId = wizard.dataset.domainId;
        const saved = await withMxConfirmation(domainId, input.receiving_provider, async () => {
          const saved = await api("/api/admin/domains/" + encodeURIComponent(domainId) + "/providers", "PUT", { sending_provider: input.sending_provider, receiving_provider: input.receiving_provider, credentials });
          if (!saved.ok) { toast("Domain created; provider credentials still need setup"); return false; }
          await loadDns(domainId, wizard.querySelector("[data-wizard-dns]"));
          return true;
        });
        if (!saved) return;
      }
      if (step === 5 && wizard.dataset.domainId) {
        await loadDns(wizard.dataset.domainId, wizard.querySelector("[data-wizard-dns]"));
      }
      setStep(step + 1);
    };
    wizard.querySelector("[data-domain-verify]").onclick = async () => {
      const target = wizard.querySelector("[data-wizard-verify]");
      const result = await loadDns(wizard.dataset.domainId, wizard.querySelector("[data-wizard-dns]"));
      target.textContent = result ? result.records.filter((record) => record.status === "pass").length + " of " + result.records.length + " DNS records passed. Live values are shown above." : "DNS verification could not complete.";
    };
    document.getElementById("admin-domain-add").onclick = () => { form.reset(); delete wizard.dataset.domainId; setStep(1); wizard.showModal(); };
    refresh();
  }

  function adminDomainId() {
    const main = document.querySelector(".admin-main");
    return encodeURIComponent((main && main.dataset.domainId) || "");
  }

  function initAdmin() {
    initAdminDomains();
    const form = document.getElementById("branding-form");
    if (form) {
      form.onsubmit = async (e) => {
        e.preventDefault();
        const fd = new FormData(form);
        const r = await fetch("/api/admin/domains/" + adminDomainId() + "/branding", {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            app_name: fd.get("app_name") || null,
            accent_color: fd.get("accent_color") || null,
          }),
        });
        if (r.ok) toast("Branding saved");
      };
    }
    const generalForm = document.getElementById("admin-general-form");
    if (generalForm) {
      generalForm.onsubmit = async (e) => {
        e.preventDefault();
        const fd = new FormData(generalForm);
        const status = document.getElementById("admin-general-status");
        const input = Object.fromEntries(fd);
        input.trash_retention_days = Number(input.trash_retention_days);
        input.max_message_size_mb = Number(input.max_message_size_mb);
        input.vapid_subject = String(input.vapid_subject || "").trim() || null;
        input.blocked_attachment_extensions = String(input.blocked_attachment_extensions || "")
          .split(",").map((extension) => extension.trim()).filter(Boolean);
        const response = await fetch("/api/admin/general", {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(input),
        });
        if (response.ok) {
          status.textContent = "Settings saved.";
          toast("Workspace settings saved");
        } else {
          const error = await response.json().catch(() => ({}));
          status.textContent = error.error || "Could not save settings.";
        }
      };
    }
    const spamForm = document.getElementById("admin-spam-settings-form");
    const spamLists = document.getElementById("admin-spam-lists");
    if (spamForm && spamLists) {
      const refreshSpam = async () => {
        const response = await fetch("/api/admin/spam-filter");
        if (!response.ok) return;
        const data = await response.json();
        spamForm.elements.threshold.value = data.settings.threshold;
        spamForm.elements.reject_threshold.value = data.settings.reject_threshold ?? "";
        Object.entries(data.settings.analyzers || {}).forEach(([name, enabled]) => {
          const checkbox = spamForm.elements["analyzer_" + name];
          if (checkbox) checkbox.checked = enabled;
        });
        spamLists.innerHTML = data.lists.map((entry) =>
          '<div class="settings-list-row"><span>' + esc(entry.kind === "allow_sender" ? "Allow" : "Block") +
          '<small>' + esc(entry.pattern) + '</small></span><button class="pill-btn" type="button" data-delete-spam-list="' +
          esc(entry.id) + '">Remove</button></div>'
        ).join("") || '<p class="settings-empty">No sender list entries.</p>';
        spamLists.querySelectorAll("[data-delete-spam-list]").forEach((button) => {
          button.onclick = async () => {
            const result = await fetch("/api/admin/spam-filter/lists/" + encodeURIComponent(button.dataset.deleteSpamList), { method: "DELETE" });
            if (result.ok) refreshSpam();
          };
        });
        const trained = (data.training || []).reduce((sum, entry) => sum + Number(entry.count || 0), 0);
        const trainingLabel = document.getElementById("admin-spam-training");
        if (trainingLabel) trainingLabel.textContent = trained + " trained messages · feedback updates the Bayesian corpus.";
      };
      spamForm.onsubmit = async (event) => {
        event.preventDefault();
        const analyzers = {};
        spamForm.querySelectorAll('input[type="checkbox"][name^="analyzer_"]').forEach((checkbox) => {
          analyzers[checkbox.name.slice("analyzer_".length)] = checkbox.checked;
        });
        const input = {
          threshold: Number(spamForm.elements.threshold.value),
          reject_threshold: spamForm.elements.reject_threshold.value ? Number(spamForm.elements.reject_threshold.value) : null,
          analyzers,
        };
        const response = await fetch("/api/admin/spam-filter", {
          method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        document.getElementById("admin-spam-status").textContent = response.ok ? "Policy saved." : "Could not save policy.";
        if (response.ok) refreshSpam();
      };
      const listForm = document.getElementById("admin-spam-list-form");
      if (listForm) listForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(listForm));
        const response = await fetch("/api/admin/spam-filter/lists", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (response.ok) { listForm.reset(); refreshSpam(); }
        else toast("Could not add sender");
      };
      const reset = document.getElementById("admin-spam-reset");
      if (reset) reset.onclick = async () => {
        if (!await appDialog({ title: "Reset spam training?", message: "Reset all Bayesian training feedback?", confirmLabel: "Reset", danger: true })) return;
        const response = await fetch("/api/admin/spam-filter/reset", { method: "POST" });
        if (response.ok) refreshSpam();
      };
      refreshSpam();
    }
    const webhookForm = document.getElementById("admin-webhook-form");
    const webhookList = document.getElementById("admin-webhook-list");
    if (webhookList) {
      let configuredWebhooks = [];
      const refreshWebhooks = async () => {
        const response = await fetch("/api/admin/webhooks");
        if (!response.ok) {
          webhookList.innerHTML = '<p class="settings-empty">Could not load webhooks.</p>';
          return;
        }
        configuredWebhooks = (await response.json()).webhooks || [];
        webhookList.innerHTML = configuredWebhooks.map((webhook) =>
          '<div class="settings-list-row"><span><strong>' + esc(webhook.name) + '</strong><small>' +
          esc(webhook.target_url) + ' · ' + esc((webhook.events || []).join(", ")) + '</small></span>' +
          '<span class="settings-actions"><span class="status-pill ' + (webhook.enabled ? "ok" : "") + '">' +
          (webhook.enabled ? "Enabled" : "Paused") + '</span><button class="pill-btn" type="button" data-webhook-toggle="' +
          esc(webhook.id) + '">' + (webhook.enabled ? "Disable" : "Enable") + '</button><button class="pill-btn" type="button" data-webhook-test="' +
          esc(webhook.id) + '">Test ping</button><button class="pill-btn" type="button" data-webhook-deliveries="' +
          esc(webhook.id) + '">Deliveries</button><button class="pill-btn" type="button" data-webhook-delete="' +
          esc(webhook.id) + '">Delete</button></span></div>'
        ).join("") || '<p class="settings-empty">No webhook endpoints.</p>';
        webhookList.querySelectorAll("[data-webhook-toggle]").forEach((button) => {
          button.onclick = async () => {
            const webhook = configuredWebhooks.find((entry) => entry.id === button.dataset.webhookToggle);
            if (!webhook) return;
            const response = await fetch("/api/admin/webhooks/" + encodeURIComponent(webhook.id), {
              method: "PUT", headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ ...webhook, enabled: !webhook.enabled }),
            });
            if (response.ok) refreshWebhooks();
          };
        });
        webhookList.querySelectorAll("[data-webhook-delete]").forEach((button) => {
          button.onclick = async () => {
            if (!await appDialog({ title: "Delete webhook?", message: "Delete this webhook and its delivery history?", confirmLabel: "Delete", danger: true })) return;
            const response = await fetch("/api/admin/webhooks/" + encodeURIComponent(button.dataset.webhookDelete), { method: "DELETE" });
            if (response.ok) refreshWebhooks();
          };
        });
        webhookList.querySelectorAll("[data-webhook-test]").forEach((button) => {
          button.onclick = async () => {
            const response = await fetch("/api/admin/webhooks/" + encodeURIComponent(button.dataset.webhookTest) + "/test", { method: "POST" });
            if (response.ok) {
              toast("Test ping sent");
              loadWebhookDeliveries(button.dataset.webhookTest);
            } else toast("Test ping failed");
          };
        });
        webhookList.querySelectorAll("[data-webhook-deliveries]").forEach((button) => {
          button.onclick = () => loadWebhookDeliveries(button.dataset.webhookDeliveries);
        });
      };
      const loadWebhookDeliveries = async (id) => {
        const drawer = document.getElementById("admin-webhook-drawer");
        const deliveries = document.getElementById("admin-webhook-deliveries");
        drawer.hidden = false;
        deliveries.innerHTML = '<p class="settings-empty">Loading deliveries…</p>';
        const response = await fetch("/api/admin/webhooks/" + encodeURIComponent(id) + "/deliveries");
        if (!response.ok) {
          deliveries.innerHTML = '<p class="settings-empty">Could not load deliveries.</p>';
          return;
        }
        const data = await response.json();
        deliveries.innerHTML = (data.deliveries || []).map((delivery) =>
          '<div class="settings-list-row"><span><strong>' + esc(delivery.event) + ' · ' + esc(delivery.status) +
          '</strong><small>Attempt ' + esc(delivery.attempts) + ' · HTTP ' + esc(delivery.response_code ?? "—") +
          (delivery.response_body ? ' · ' + esc(delivery.response_body) : "") + '</small><details><summary>Payload</summary><pre>' +
          esc(delivery.payload) + '</pre></details></span>' + (delivery.status !== "delivered" ?
          '<button class="pill-btn" type="button" data-webhook-retry="' + esc(delivery.id) + '">Retry</button>' : "") + '</div>'
        ).join("") || '<p class="settings-empty">No deliveries yet.</p>';
        deliveries.querySelectorAll("[data-webhook-retry]").forEach((button) => {
          button.onclick = async () => {
            const result = await fetch("/api/admin/webhooks/deliveries/" + encodeURIComponent(button.dataset.webhookRetry) + "/retry", { method: "POST" });
            if (result.ok) loadWebhookDeliveries(id);
          };
        });
      };
      const closeDrawer = document.getElementById("admin-webhook-drawer-close");
      if (closeDrawer) closeDrawer.onclick = () => { document.getElementById("admin-webhook-drawer").hidden = true; };
      if (webhookForm) webhookForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(webhookForm));
        input.events = Array.from(webhookForm.querySelectorAll('[name="event"]:checked')).map((entry) => entry.value);
        const response = await fetch("/api/admin/webhooks", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (!response.ok) { toast("Could not create webhook"); return; }
        const created = await response.json();
        document.getElementById("webhook-secret-value").textContent = created.secret;
        document.getElementById("webhook-secret-dialog").showModal();
        webhookForm.reset();
        refreshWebhooks();
      };
      const secretCopy = document.getElementById("webhook-secret-copy");
      if (secretCopy) secretCopy.onclick = async () => {
        await navigator.clipboard.writeText(document.getElementById("webhook-secret-value").textContent || "");
        toast("Signing secret copied");
      };
      refreshWebhooks();
    }
    const adminApiKeyForm = document.getElementById("admin-api-key-form");
    const adminApiKeyList = document.getElementById("admin-api-key-list");
    if (adminApiKeyList) {
      const refreshAdminKeys = async () => {
        const response = await fetch("/api/admin/api-keys");
        if (!response.ok) {
          adminApiKeyList.innerHTML = '<p class="settings-empty">Could not load API keys.</p>';
          return;
        }
        const data = await response.json();
        adminApiKeyList.innerHTML = (data.keys || []).map((key) =>
          '<div class="settings-list-row"><span><strong>' + esc(key.name) + ' · <code>' + esc(key.key_prefix) +
          '</code></strong><small>' + esc((key.scopes || []).join(", ")) + ' · Created ' +
          esc(new Date(key.created_at * 1000).toLocaleString()) + ' · Last used ' +
          (key.last_used_at ? esc(new Date(key.last_used_at * 1000).toLocaleString()) : "Never") +
          (key.expires_at ? ' · Expires ' + esc(new Date(key.expires_at * 1000).toLocaleString()) : "") + '</small></span>' +
          (key.revoked_at ? '<span class="status-pill">Revoked</span>' :
          '<button class="pill-btn" type="button" data-admin-key-revoke="' + esc(key.id) + '">Revoke</button>') + '</div>'
        ).join("") || '<p class="settings-empty">No admin API keys.</p>';
        adminApiKeyList.querySelectorAll("[data-admin-key-revoke]").forEach((button) => {
          button.onclick = async () => {
            if (!await appDialog({ title: "Revoke API key?", message: "Revoke this admin API key?", confirmLabel: "Revoke", danger: true })) return;
            const result = await fetch("/api/admin/api-keys/" + encodeURIComponent(button.dataset.adminKeyRevoke), { method: "DELETE" });
            if (result.ok) refreshAdminKeys();
          };
        });
      };
      if (adminApiKeyForm) adminApiKeyForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(adminApiKeyForm));
        input.scopes = Array.from(adminApiKeyForm.querySelectorAll('[name="scope"]:checked')).map((scope) => scope.value);
        const days = Number(input.expires_in_days);
        if (days > 0) input.expires_in_days = days;
        else delete input.expires_in_days;
        const response = await fetch("/api/admin/api-keys", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (!response.ok) { toast("Could not create API key"); return; }
        const created = await response.json();
        document.getElementById("admin-api-key-token").textContent = created.token;
        document.getElementById("admin-api-key-dialog").showModal();
        adminApiKeyForm.reset();
        refreshAdminKeys();
      };
      const copyToken = document.getElementById("admin-api-key-copy");
      if (copyToken) copyToken.onclick = async () => {
        await navigator.clipboard.writeText(document.getElementById("admin-api-key-token").textContent || "");
        toast("API key copied");
      };
      refreshAdminKeys();
    }
    const backupSettingsForm = document.getElementById("admin-backup-settings-form");
    const backupList = document.getElementById("admin-backup-list");
    if (backupList) {
      let restoreDocument = null;
      const refreshBackups = async () => {
        const response = await fetch("/api/admin/backups");
        if (!response.ok) {
          backupList.innerHTML = '<p class="settings-empty">Could not load backups.</p>';
          return;
        }
        const data = await response.json();
        backupList.innerHTML = (data.backups || []).map((backup) =>
          '<div class="settings-list-row"><span><strong>' + esc(backup.status) + ' · ' +
          esc(new Date(backup.created_at * 1000).toLocaleString()) + '</strong><small>' +
          esc(backup.size_bytes ?? "—") + ' bytes · SHA-256 ' + esc((backup.checksum || "").slice(0, 16)) +
          (backup.error ? ' · ' + esc(backup.error) : "") + '</small></span><span class="settings-actions">' +
          (backup.status === "completed" ? '<a class="pill-btn" href="/api/admin/backups/' + encodeURIComponent(backup.id) + '/download">Download</a>' : "") +
          '<button class="pill-btn" type="button" data-backup-delete="' + esc(backup.id) + '">Delete</button></span></div>'
        ).join("") || '<p class="settings-empty">No backups stored.</p>';
        backupList.querySelectorAll("[data-backup-delete]").forEach((button) => {
          button.onclick = async () => {
            if (!await appDialog({ title: "Delete backup?", message: "Delete this backup and its stored file?", confirmLabel: "Delete", danger: true })) return;
            const result = await fetch("/api/admin/backups/" + encodeURIComponent(button.dataset.backupDelete), { method: "DELETE" });
            if (result.ok) refreshBackups();
          };
        });
      };
      fetch("/api/admin/backups/settings")
        .then((response) => response.ok ? response.json() : null)
        .then((settings) => {
          if (!settings || !backupSettingsForm) return;
          backupSettingsForm.elements.enabled.checked = !!settings.enabled;
          backupSettingsForm.elements.retention_days.value = settings.retention_days || 30;
        })
        .catch(() => {});
      if (backupSettingsForm) backupSettingsForm.onsubmit = async (event) => {
        event.preventDefault();
        const response = await fetch("/api/admin/backups/settings", {
          method: "PUT", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            enabled: backupSettingsForm.elements.enabled.checked,
            daily: true,
            retention_days: Number(backupSettingsForm.elements.retention_days.value) || 30,
          }),
        });
        const status = document.getElementById("admin-backup-settings-status");
        status.textContent = response.ok ? "Settings saved" : "Could not save settings";
      };
      const createBackup = document.getElementById("admin-backup-create");
      if (createBackup) createBackup.onclick = async () => {
        createBackup.disabled = true;
        const response = await fetch("/api/admin/backups", { method: "POST" });
        createBackup.disabled = false;
        if (response.ok) refreshBackups();
        else toast("Backup creation failed");
      };
      const previewButton = document.getElementById("admin-backup-preview");
      const confirmButton = document.getElementById("admin-backup-confirm");
      const previewResult = document.getElementById("admin-backup-preview-result");
      const backupFile = document.getElementById("admin-backup-file");
      if (backupFile) backupFile.onchange = () => {
        restoreDocument = null;
        confirmButton.disabled = true;
        previewResult.textContent = "Choose Preview restore to inspect this backup.";
      };
      if (previewButton) previewButton.onclick = async () => {
        const file = backupFile.files && backupFile.files[0];
        if (!file) { previewResult.textContent = "Choose a JSON backup file first."; return; }
        try {
          restoreDocument = JSON.parse(await file.text());
        } catch (_) {
          restoreDocument = null;
          previewResult.textContent = "The selected file is not valid JSON.";
          return;
        }
        const response = await fetch("/api/admin/backups/restore/dry-run", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(restoreDocument),
        });
        const result = await response.json().catch(() => ({}));
        if (!response.ok) {
          restoreDocument = null;
          previewResult.textContent = result.error || "Backup preview failed.";
          confirmButton.disabled = true;
          return;
        }
        previewResult.innerHTML = '<strong>' + esc(result.total_rows) + ' rows to restore</strong><div>' +
          Object.entries(result.tables || {}).map(([table, count]) => '<div class="settings-list-row"><span>' +
            esc(table) + '</span><strong>' + esc(count) + '</strong></div>').join("") + '</div>';
        confirmButton.disabled = false;
      };
      if (confirmButton) confirmButton.onclick = async () => {
        if (!restoreDocument || !await appDialog({
          title: "Restore backup rows?",
          message: "Existing rows are preserved when IDs already exist.",
          confirmLabel: "Restore",
          danger: true,
        })) return;
        confirmButton.disabled = true;
        const response = await fetch("/api/admin/backups/restore", {
          method: "POST", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ document: restoreDocument, confirm: true }),
        });
        const result = await response.json().catch(() => ({}));
        previewResult.textContent = response.ok ? "Restore complete · " + result.restored_rows + " rows processed." : (result.error || "Restore failed.");
        restoreDocument = null;
        refreshBackups();
      };
      refreshBackups();
    }
    const activityList = document.getElementById("admin-activity-list");
    if (activityList) {
      let page = 1;
      let filters = {};
      const loadActivity = async () => {
        const params = new URLSearchParams({ ...filters, page: String(page), limit: "50" });
        const response = await fetch("/api/admin/activity?" + params.toString());
        if (!response.ok) {
          activityList.innerHTML = '<p class="settings-empty">Could not load activity.</p>';
          return;
        }
        const data = await response.json();
        activityList.innerHTML = (data.items || []).map((item) =>
          '<div class="settings-list-row"><span><strong>' + esc(item.summary) + '</strong><small>' +
          esc(item.kind) + ' · ' + esc(item.detail || "") + (item.actor ? ' · ' + esc(item.actor) : "") +
          (item.ip ? ' · ' + esc(item.ip) : "") + '</small></span><time>' +
          esc(new Date(item.timestamp * 1000).toLocaleString()) + '</time></div>'
        ).join("") || '<p class="settings-empty">No activity matches these filters.</p>';
        document.getElementById("admin-activity-page").textContent = "Page " + page;
        document.getElementById("admin-activity-prev").disabled = page <= 1;
        document.getElementById("admin-activity-next").disabled = !data.has_more;
      };
      const filter = document.getElementById("admin-activity-filter");
      if (filter) filter.onsubmit = (event) => {
        event.preventDefault();
        filters = Object.fromEntries(new FormData(filter));
        page = 1;
        loadActivity();
      };
      document.getElementById("admin-activity-prev").onclick = () => { page = Math.max(1, page - 1); loadActivity(); };
      document.getElementById("admin-activity-next").onclick = () => { page += 1; loadActivity(); };
      loadActivity();
    }
    const auditList = document.getElementById("admin-audit-list");
    if (auditList) {
      let page = 1;
      let filters = {};
      const loadAudit = async () => {
        const params = new URLSearchParams({ ...filters, page: String(page), limit: "50" });
        const response = await fetch("/api/admin/audit-logs?" + params.toString());
        if (!response.ok) {
          auditList.innerHTML = '<p class="settings-empty">Could not load audit events.</p>';
          return;
        }
        const data = await response.json();
        auditList.innerHTML = (data.items || []).map((item) =>
          '<div class="settings-list-row"><span><strong>' + esc(item.action) + '</strong><small>' +
          esc(item.actor || "System") + ' · IP ' + esc(item.ip || "—") + ' · ' +
          esc(item.target_type || "—") + ': ' + esc(item.target_id || "—") + '</small></span><time>' +
          esc(new Date(item.created_at * 1000).toLocaleString()) + '</time></div>'
        ).join("") || '<p class="settings-empty">No audit events match these filters.</p>';
        document.getElementById("admin-audit-page").textContent = "Page " + page;
        document.getElementById("admin-audit-prev").disabled = page <= 1;
        document.getElementById("admin-audit-next").disabled = !data.has_more;
      };
      const filter = document.getElementById("admin-audit-filter");
      if (filter) filter.onsubmit = (event) => {
        event.preventDefault();
        filters = Object.fromEntries(new FormData(filter));
        page = 1;
        loadAudit();
      };
      document.getElementById("admin-audit-prev").onclick = () => { page = Math.max(1, page - 1); loadAudit(); };
      document.getElementById("admin-audit-next").onclick = () => { page += 1; loadAudit(); };
      loadAudit();
    }
    const aiUsageList = document.getElementById("admin-ai-usage-list");
    if (aiUsageList) {
      const aiUsageDaily = document.getElementById("admin-ai-usage-daily");
      fetch("/api/admin/ai-usage").then((response) => response.ok ? response.json() : null).then((data) => {
        if (!data) {
          aiUsageList.innerHTML = '<p class="settings-empty">Could not load AI usage.</p>';
          return;
        }
        const total = data.totals || {};
        document.getElementById("admin-ai-usage-total").innerHTML =
          '<div class="stat-card"><div class="stat-label">Requests</div><div class="stat-value">' + esc(total.requests || 0) +
          '</div></div><div class="stat-card"><div class="stat-label">Tokens</div><div class="stat-value">' +
          esc((total.input_tokens || 0) + (total.output_tokens || 0)) + '</div></div><div class="stat-card"><div class="stat-label">Cost</div><div class="stat-value">$' +
          ((Number(total.cost_micros || 0) / 1000000).toFixed(4)) + '</div></div>';
        aiUsageList.innerHTML = (data.groups || []).map((group) =>
          '<div class="settings-list-row"><span><strong>' + esc(group.user || "Unknown user") + ' · ' + esc(group.model) +
          '</strong><small>' + esc(group.requests) + ' requests · ' + esc(group.input_tokens) + ' input / ' +
          esc(group.output_tokens) + ' output tokens</small></span><strong>$' +
          (Number(group.cost_micros || 0) / 1000000).toFixed(4) + '</strong></div>'
        ).join("") || '<p class="settings-empty">No AI usage recorded yet.</p>';
        if (aiUsageDaily) aiUsageDaily.innerHTML = (data.daily || []).map((day) =>
          '<div class="settings-list-row"><span><strong>' + esc(day.day) + ' · ' +
          esc(day.user || "Unknown user") + ' · ' + esc(day.model) + '</strong><small>' +
          esc(day.requests) + ' requests · ' + esc(day.input_tokens) + ' input / ' +
          esc(day.output_tokens) + ' output tokens</small></span><strong>$' +
          (Number(day.cost_micros || 0) / 1000000).toFixed(4) + '</strong></div>'
        ).join("") || '<p class="settings-empty">No daily usage recorded yet.</p>';
      }).catch(() => { aiUsageList.innerHTML = '<p class="settings-empty">Could not load AI usage.</p>'; });
    }
    const agentForm = document.getElementById("admin-agent-form");
    if (agentForm) {
      const status = document.getElementById("admin-agent-status");
      const keyState = document.getElementById("admin-agent-key-state");
      const fields = Object.fromEntries(["provider", "model", "base_url", "account_id", "temperature", "max_tokens", "monthly_token_budget"].map((name) => [name, agentForm.elements.namedItem(name)]));
      const apiKeyInput = agentForm.elements.namedItem("api_key");
      const testButton = document.getElementById("admin-agent-test");
      const modelSuggestions = document.getElementById("admin-agent-model-suggestions");
      const suggestionsByProvider = {
        openai: ["gpt-4o-mini", "gpt-4o", "gpt-4.1-mini"],
        anthropic: ["claude-haiku-4-5", "claude-sonnet-4-5", "claude-opus-4-1"],
        "anthropic-compatible": ["claude-haiku-4-5", "claude-sonnet-4-5", "claude-opus-4-1"],
        gemini: ["gemini-2.5-flash", "gemini-2.5-pro"],
      };
      const formatTemperature = (value) => {
        const temperature = Number(value);
        return Number.isFinite(temperature)
          ? temperature.toFixed(2).replace(/\.?0+$/, "")
          : "";
      };
      const updateProviderFields = () => {
        const provider = fields.provider?.value || "local";
        if (modelSuggestions) {
          modelSuggestions.replaceChildren();
          for (const model of suggestionsByProvider[provider] || []) {
            const option = document.createElement("option");
            option.value = model;
            modelSuggestions.appendChild(option);
          }
        }
        if (fields.base_url) {
          fields.base_url.required = ["openai-compatible", "anthropic-compatible"].includes(provider);
          fields.base_url.placeholder = provider === "gemini"
            ? "Optional · https://generativelanguage.googleapis.com"
            : "https://api.example.com/v1";
        }
      };
      const loadAgent = async () => {
        const response = await fetch("/api/admin/agent");
        if (!response.ok) throw new Error("Could not load AI agent settings.");
        const data = await response.json();
        for (const [name, field] of Object.entries(fields)) {
          if (!field) continue;
          field.value = name === "temperature"
            ? formatTemperature(data[name])
            : (data[name] ?? "");
        }
        updateProviderFields();
        if (apiKeyInput) apiKeyInput.placeholder = data.key_configured ? "Leave blank to keep the current key" : "Enter a key for the selected provider";
        if (keyState) keyState.textContent = data.key_configured ? "Key configured: " + data.masked_key : "No key configured.";
      };
      fields.provider?.addEventListener("change", updateProviderFields);
      loadAgent().catch((error) => { if (status) status.textContent = error.message; });
      agentForm.addEventListener("submit", async (event) => {
        event.preventDefault();
        const payload = Object.fromEntries(new FormData(agentForm));
        payload.temperature = Number(payload.temperature);
        payload.max_tokens = Number(payload.max_tokens);
        payload.monthly_token_budget = Number(payload.monthly_token_budget);
        const response = await fetch("/api/admin/agent", {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        const data = await response.json().catch(() => ({}));
        if (status) {
          status.className = "agent-test-result";
          status.textContent = response.ok ? "Configuration saved." : (data.error || "Could not save configuration.");
        }
        if (response.ok) {
          apiKeyInput.value = "";
          apiKeyInput.placeholder = data.key_configured ? "Leave blank to keep the current key" : "Enter a key for the selected provider";
          if (keyState) keyState.textContent = data.key_configured ? "Key configured: " + data.masked_key : "No key configured.";
        }
      });
      testButton?.addEventListener("click", async () => {
        if (status) {
          status.className = "agent-test-result";
          status.textContent = "Testing connection…";
        }
        testButton.disabled = true;
        const payload = Object.fromEntries(new FormData(agentForm));
        payload.temperature = Number(payload.temperature);
        try {
          const response = await fetch("/api/admin/ai/test", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(payload),
          });
          const data = await response.json().catch(() => ({}));
          if (status) {
            const success = response.ok && data.ok === true;
            status.className = "agent-test-result " + (success ? "success" : "failure");
            status.textContent = success
              ? `✓ ${data.model} · ${data.latency_ms} ms${data.reply ? " · " + data.reply : ""}`
              : (data.error || "Connection failed.");
          }
        } catch {
          if (status) {
            status.className = "agent-test-result failure";
            status.textContent = "Could not reach the AI test endpoint.";
          }
        } finally {
          testButton.disabled = false;
        }
      });
    }
    const mailboxAgentForm = document.getElementById("agent-mailbox-form");
    if (mailboxAgentForm) {
      const mailboxSelect = mailboxAgentForm.elements.namedItem("mailbox_id");
      const mailboxStatus = document.getElementById("agent-mailbox-status");
      const loadMailboxAgentSettings = async () => {
        const mailboxId = mailboxSelect.value;
        if (!mailboxId) return;
        const response = await fetch("/api/agent/settings?mailbox_id=" + encodeURIComponent(mailboxId));
        if (!response.ok) {
          if (mailboxStatus) mailboxStatus.textContent = "Could not load mailbox settings.";
          return;
        }
        const settings = await response.json();
        mailboxAgentForm.elements.namedItem("enabled").checked = !!settings.enabled;
        mailboxAgentForm.elements.namedItem("instructions").value = settings.instructions || "";
        mailboxAgentForm.elements.namedItem("require_approval_before_send").checked =
          settings.require_approval_before_send !== false;
        const allowed = new Set(settings.allowed_tools || []);
        mailboxAgentForm.querySelectorAll('[name="allowed_tools"]').forEach((input) => {
          input.checked = allowed.has(input.value);
        });
        if (mailboxStatus) mailboxStatus.textContent = "";
      };
      fetch("/api/mailboxes")
        .then((response) => response.ok ? response.json() : Promise.reject(new Error("Could not load mailboxes.")))
        .then((data) => {
          const mailboxes = data.mailboxes || [];
          mailboxSelect.replaceChildren();
          for (const mailbox of mailboxes) {
            const option = document.createElement("option");
            option.value = mailbox.id;
            option.textContent = mailbox.email || mailbox.address || mailbox.id;
            mailboxSelect.appendChild(option);
          }
          if (mailboxes.length) loadMailboxAgentSettings();
          else if (mailboxStatus) mailboxStatus.textContent = "No accessible mailboxes.";
        })
        .catch((error) => { if (mailboxStatus) mailboxStatus.textContent = error.message; });
      mailboxSelect.addEventListener("change", loadMailboxAgentSettings);
      mailboxAgentForm.addEventListener("submit", async (event) => {
        event.preventDefault();
        const payload = {
          mailbox_id: mailboxSelect.value,
          enabled: mailboxAgentForm.elements.namedItem("enabled").checked,
          instructions: mailboxAgentForm.elements.namedItem("instructions").value,
          allowed_tools: Array.from(mailboxAgentForm.querySelectorAll('[name="allowed_tools"]:checked')).map((input) => input.value),
          require_approval_before_send: mailboxAgentForm.elements.namedItem("require_approval_before_send").checked,
        };
        const response = await fetch("/api/agent/settings", {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        const data = await response.json().catch(() => ({}));
        if (mailboxStatus) mailboxStatus.textContent = response.ok ? "Mailbox settings saved." : (data.error || "Could not save settings.");
      });
    }
    const applyMigrations = document.getElementById("admin-apply-migrations");
    if (applyMigrations && !applyMigrations.disabled) applyMigrations.onclick = async () => {
      applyMigrations.disabled = true;
      const response = await fetch("/api/admin/migrations/apply", { method: "POST" });
      const result = await response.json().catch(() => ({}));
      document.getElementById("admin-migration-status").textContent = response.ok
        ? result.applied + " migration(s) applied."
        : (result.error || "Could not apply migrations.");
      if (response.ok) window.location.reload();
      else applyMigrations.disabled = false;
    };
    const accountList = document.getElementById("admin-account-list");
    if (accountList) {
      const search = document.getElementById("admin-account-search");
      const role = document.getElementById("admin-account-role");
      const status = document.getElementById("admin-account-status");
      const count = document.getElementById("admin-account-count");
      const empty = document.getElementById("admin-account-empty");
      const views = document.getElementById("admin-account-views");
      const savedView = localStorage.getItem("wasi-mailer.accounts.view");
      let currentView = savedView || (matchMedia("(min-width: 1100px)").matches ? "table" : "list");
      let accounts = [];
      const roleLabel = (value) => value === "admin" ? "Admin" : "Member";
      const stateLabel = (account) => account.deleted ? "Deleted" : account.disabled ? "Disabled" : "Enabled";
      const initials = (name) => (name || "").trim().split(/\s+/).slice(0, 2).map((part) => part[0] || "").join("").toUpperCase();
      const render = () => {
        if (currentView === "table" && innerWidth < 768) currentView = "list";
        const filtered = accounts.filter((account) => {
          const text = (account.display_name + " " + account.email).toLowerCase();
          return (!search.value.trim() || text.includes(search.value.trim().toLowerCase()))
            && (!role.value || account.role === role.value)
            && (!status.value || stateLabel(account).toLowerCase() === status.value);
        });
        if (count) count.textContent = String(accounts.length);
        const pills = (account) => '<span class="admin-account-pill">' + esc(roleLabel(account.role)) + '</span><span class="admin-account-pill ' + stateLabel(account).toLowerCase() + '">' + esc(stateLabel(account)) + '</span>' + (account.is_primary ? '<span class="admin-account-pill primary-account">Primary</span>' : "");
        const identity = (account, showPrimary = false) => '<a class="admin-account-identity" href="/accounts/' + esc(account.id) + '"><span class="admin-account-avatar">' + esc(initials(account.display_name)) + '</span><span class="admin-account-copy"><span class="admin-account-name"><strong>' + esc(account.display_name) + '</strong>' + (showPrimary && account.is_primary ? '<span class="admin-account-pill primary-account">Primary</span>' : '') + '</span><small>' + esc(account.email) + '</small></span></a>';
        accountList.className = "admin-account-results view-" + currentView;
        if (currentView === "table") {
          accountList.innerHTML = '<table class="admin-account-table"><thead><tr><th>Name</th><th>Role</th><th>Status</th></tr></thead><tbody>' + filtered.map((account) => '<tr><td>' + identity(account, true) + '</td><td><span class="admin-account-pill">' + esc(roleLabel(account.role)) + '</span></td><td><span class="admin-account-pill ' + stateLabel(account).toLowerCase() + '">' + esc(stateLabel(account)) + '</span></td></tr>').join("") + '</tbody></table>';
        } else if (currentView === "cards") {
          accountList.innerHTML = '<div class="admin-account-cards">' + filtered.map((account) => '<article class="admin-account-card">' + identity(account) + '<div class="admin-account-pills">' + pills(account) + '</div></article>').join("") + '</div>';
        } else {
          accountList.innerHTML = '<div class="admin-account-list">' + filtered.map((account) => '<div class="admin-account-list-row">' + identity(account) + '<div class="admin-account-pills">' + pills(account) + '</div></div>').join("") + '</div>';
        }
        empty.hidden = filtered.length > 0;
        accountList.hidden = filtered.length === 0;
        views.querySelectorAll("[data-account-view]").forEach((button) => {
          const active = button.dataset.accountView === currentView;
          button.classList.toggle("selected", active);
          button.setAttribute("aria-pressed", String(active));
          button.hidden = button.dataset.accountView === "table" && innerWidth < 768;
        });
      };
      const refresh = async () => {
        const response = await fetch("/api/admin/accounts");
        if (!response.ok) return;
        accounts = (await response.json()).accounts || [];
        render();
      };
      const createModal = document.getElementById("admin-create-user-modal");
      const inviteModal = document.getElementById("admin-invite-modal");
      document.getElementById("admin-account-new").onclick = () => { createModal.showModal(); createModal.querySelector('[name="display_name"]').focus(); };
      document.getElementById("admin-account-invite").onclick = () => { inviteModal.showModal(); inviteModal.querySelector('[name="email"]').focus(); };
      document.querySelectorAll(".app-modal").forEach((modal) => {
        modal.querySelectorAll("[data-modal-close]").forEach((button) => button.onclick = () => modal.close());
        modal.addEventListener("click", (event) => { if (event.target === modal) modal.close(); });
      });
      createModal.querySelector("form").onsubmit = async (event) => {
        event.preventDefault();
        const form = event.currentTarget;
        const payload = Object.fromEntries(new FormData(form));
        payload.password = payload.password || null;
        const response = await fetch("/api/admin/users", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(payload) });
        const data = await response.json().catch(() => ({}));
        const error = createModal.querySelector(".admin-modal-error");
        error.hidden = response.ok;
        error.textContent = data.error || "Could not create account.";
        if (response.ok) { createModal.close(); form.reset(); toast("Account created"); await refresh(); }
      };
      const inviteForm = inviteModal.querySelector("form");
      inviteForm.onsubmit = async (event) => {
        event.preventDefault();
        const fields = new FormData(inviteForm);
        const response = await fetch("/api/admin/invites", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ email: fields.get("email") || null, expires_in_days: Number(fields.get("expires_in_days") || 7) }) });
        const data = await response.json().catch(() => ({}));
        const error = inviteModal.querySelector(".admin-modal-error");
        error.hidden = response.ok;
        error.textContent = data.error || "Could not create invite.";
        if (!response.ok) return;
        const link = new URL("/register?token=" + encodeURIComponent(data.token), location.href).toString();
        inviteModal.querySelector(".admin-invite-link").hidden = false;
        inviteModal.querySelector("[data-invite-link]").value = link;
        inviteForm.querySelector('button[type="submit"]').disabled = true;
        inviteModal.querySelector("[data-copy-invite]").onclick = async () => { await navigator.clipboard.writeText(link); toast("Invite link copied"); };
        await refreshInvites();
      };
      inviteModal.addEventListener("close", () => { inviteForm.reset(); inviteForm.querySelector('button[type="submit"]').disabled = false; inviteModal.querySelector(".admin-invite-link").hidden = true; });
      async function refreshInvites() {
        const response = await fetch("/api/admin/invites");
        if (!response.ok) return;
        const invites = (await response.json()).invites || [];
        const section = document.getElementById("admin-pending-invites");
        const target = document.getElementById("admin-pending-invite-list");
        section.hidden = invites.length === 0;
        target.innerHTML = invites.map((invite) => '<div class="admin-invite-row"><span>' + esc(invite.email || "Anyone") + '</span><span>' + new Date(invite.expires_at * 1000).toLocaleDateString() + '</span><span>' + new Date(invite.created_at * 1000).toLocaleDateString() + '</span><button class="icon-btn" type="button" data-revoke-invite="' + esc(invite.id) + '" aria-label="Revoke invite" title="Revoke invite"><svg aria-hidden="true" viewBox="0 0 24 24"><path d="m6 6 12 12M18 6 6 18"></path></svg></button></div>').join("");
        target.querySelectorAll("[data-revoke-invite]").forEach((button) => button.onclick = async () => {
          if (!await appDialog({ title: "Revoke invite?", message: "This registration link will stop working.", confirmLabel: "Revoke", danger: true })) return;
          const result = await fetch("/api/admin/invites/" + encodeURIComponent(button.dataset.revokeInvite), { method: "DELETE" });
          if (result.ok) { toast("Invite revoked"); await refreshInvites(); } else toast("Could not revoke invite");
        });
      }
      views.querySelectorAll("[data-account-view]").forEach((button) => button.onclick = () => { currentView = button.dataset.accountView; localStorage.setItem("wasi-mailer.accounts.view", currentView); render(); });
      document.querySelector("[data-account-clear]").onclick = () => { search.value = ""; role.value = ""; status.value = ""; render(); };
      let timer;
      search.addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(render, 160); });
      role.addEventListener("change", render);
      status.addEventListener("change", render);
      addEventListener("resize", render);
      refresh().then(refreshInvites);
    }
    const accountProfileForm = document.getElementById("admin-account-profile-form");
    if (accountProfileForm) {
      accountProfileForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(accountProfileForm));
        const response = await fetch("/api/admin/accounts/" + encodeURIComponent(accountProfileForm.dataset.accountId) + "/profile", {
          method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        const status = document.getElementById("admin-account-profile-status");
        status.textContent = response.ok ? "Profile saved." : "Could not save profile.";
      };
    }
    document.querySelectorAll("[data-account-status]").forEach((button) => {
      button.onclick = async () => {
        const response = await fetch("/api/admin/accounts/" + encodeURIComponent(button.dataset.accountStatus) + "/status", {
          method: "PUT", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ disabled: button.dataset.disabled !== "true" }),
        });
        if (response.ok) pjaxNavigate(location.pathname);
        else toast("Could not update account status");
      };
    });
    document.querySelectorAll("[data-account-delete]").forEach((button) => {
      button.onclick = async () => {
        if (!await appDialog({ title: "Delete account?", message: "Soft-delete this account? It can be restored later.", confirmLabel: "Delete account", danger: true })) return;
        const response = await fetch("/api/admin/accounts/" + encodeURIComponent(button.dataset.accountDelete), { method: "DELETE" });
        if (response.ok) pjaxNavigate("/accounts");
        else toast("Could not delete account");
      };
    });
    document.querySelectorAll("[data-account-restore]").forEach((button) => {
      button.onclick = async () => {
        const response = await fetch("/api/admin/accounts/" + encodeURIComponent(button.dataset.accountRestore) + "/restore", { method: "POST" });
        if (response.ok) pjaxNavigate(location.pathname);
        else toast("Could not restore account");
      };
    });
    document.querySelectorAll("[data-account-primary]").forEach((button) => {
      button.onclick = async () => {
        if (!await appDialog({ title: "Transfer admin ownership?", message: "Transfer primary admin ownership to this account?", confirmLabel: "Transfer", danger: true })) return;
        const response = await fetch("/api/admin/accounts/primary", {
          method: "POST", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ user_id: button.dataset.accountPrimary }),
        });
        if (response.ok) pjaxNavigate(location.pathname);
        else toast("Could not transfer primary admin");
      };
    });
    const accountPasswordForm = document.getElementById("admin-account-password-form");
    if (accountPasswordForm) {
      accountPasswordForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(accountPasswordForm));
        const response = await fetch("/api/admin/accounts/" + encodeURIComponent(accountPasswordForm.dataset.accountId) + "/password", {
          method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        document.getElementById("admin-account-password-status").textContent =
          response.ok ? "Password reset; existing sessions revoked." : "Could not reset password.";
        if (response.ok) accountPasswordForm.reset();
      };
    }
    const accountPermissionsForm = document.getElementById("admin-account-permissions-form");
    if (accountPermissionsForm) {
      const id = encodeURIComponent(accountPermissionsForm.dataset.accountId);
      const permissionList = document.getElementById("admin-account-permission-list");
      const permissions = ["manage_users", "manage_domains", "manage_mailboxes", "manage_routing", "manage_spam", "manage_webhooks", "manage_backups", "manage_agent"];
      fetch("/api/admin/accounts/" + id).then((response) => response.json()).then(({ account }) => {
        const selected = new Set(String(account.permissions || "").split(",").filter(Boolean));
        permissionList.innerHTML = permissions.map((permission) =>
          '<label class="settings-toggle"><input type="checkbox" name="permissions" value="' + permission + '"' +
          (selected.has(permission) ? " checked" : "") + '> ' + permission.replaceAll("_", " ") + "</label>"
        ).join("");
      }).catch(() => {});
      accountPermissionsForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = { permissions: [...accountPermissionsForm.querySelectorAll('input[name="permissions"]:checked')].map((item) => item.value) };
        const response = await fetch("/api/admin/accounts/" + id + "/permissions", {
          method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        document.getElementById("admin-account-permissions-status").textContent = response.ok ? "Permissions saved." : "Could not save permissions.";
      };
    }
    const accountDetail = document.getElementById("admin-account-detail");
    if (accountDetail) {
      const id = encodeURIComponent(accountDetail.dataset.accountId);
      const mailboxList = document.getElementById("admin-account-mailbox-list");
      const mailboxSelect = document.getElementById("admin-account-mailbox-select");
      const loadMailboxOptions = async () => {
        const response = await fetch("/api/admin/mailboxes");
        if (!response.ok) return;
        const { mailboxes } = await response.json();
        const existing = new Set([...mailboxList.querySelectorAll("[data-revoke-mailbox]")].map((button) => button.dataset.revokeMailbox));
        mailboxSelect.innerHTML = '<option value="">Select a mailbox</option>' + mailboxes
          .filter((mailbox) => !existing.has(mailbox.id))
          .map((mailbox) => '<option value="' + esc(mailbox.id) + '">' + esc(mailbox.address) + '</option>')
          .join("");
      };
      const loadMailboxAccess = async () => {
        const response = await fetch("/api/admin/accounts/" + id + "/mailboxes");
        if (!response.ok) return;
        const { mailboxes } = await response.json();
        mailboxList.innerHTML = mailboxes.map((mailbox) =>
          '<div class="settings-list-row"><span>' + esc(mailbox.address) + '<small>' + esc(mailbox.permission.replaceAll("_", " ")) + '</small></span>' +
          '<button class="pill-btn" type="button" data-revoke-mailbox="' + esc(mailbox.id) + '">Revoke</button></div>'
        ).join("") || '<p class="settings-empty">No mailbox access grants.</p>';
        mailboxList.querySelectorAll("[data-revoke-mailbox]").forEach((button) => {
          button.onclick = async () => {
            const result = await fetch("/api/admin/accounts/" + id + "/mailboxes/" + encodeURIComponent(button.dataset.revokeMailbox), { method: "DELETE" });
            if (result.ok) loadMailboxAccess();
          };
        });
        loadMailboxOptions();
      };
      loadMailboxAccess();
      const grantForm = document.getElementById("admin-account-grant-form");
      if (grantForm) grantForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(grantForm));
        const response = await fetch("/api/admin/accounts/" + id + "/mailboxes", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (response.ok) { grantForm.reset(); loadMailboxAccess(); }
        else toast("Could not grant mailbox access");
      };
    }
    const mailboxList = document.getElementById("admin-mailbox-list");
    if (mailboxList) {
      const loadMailboxes = async () => {
        const response = await fetch("/api/admin/mailboxes");
        if (!response.ok) {
          mailboxList.innerHTML = '<p class="settings-empty">Could not load mailboxes.</p>';
          return;
        }
        const { mailboxes } = await response.json();
        mailboxList.innerHTML = mailboxes.map((mailbox) =>
          '<a class="settings-list-row mailbox-settings-link" href="/mailboxes/' + esc(mailbox.id) + '">' +
          '<span><strong>' + esc(mailbox.address) + '</strong><small>' + esc(mailbox.display_name) +
          (mailbox.owner_email ? " · " + esc(mailbox.owner_email) : "") + '</small></span>' +
          '<span class="crm-org-pill">' + (mailbox.catch_all ? "Catch-all" : mailbox.is_shared ? "Shared" : "Mailbox") + '</span></a>'
        ).join("") || '<p class="settings-empty">No mailboxes configured.</p>';
      };
      loadMailboxes();
    }
    const mailboxCreateForm = document.getElementById("admin-mailbox-create-form");
    if (mailboxCreateForm) {
      mailboxCreateForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(mailboxCreateForm));
        const response = await fetch("/api/admin/mailboxes", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (response.ok) {
          const { id } = await response.json();
          pjaxNavigate("/mailboxes/" + encodeURIComponent(id));
        } else {
          toast("Could not create mailbox");
        }
      };
    }
    const mailboxDetail = document.getElementById("admin-mailbox-detail");
    if (mailboxDetail) {
      const id = encodeURIComponent(mailboxDetail.dataset.mailboxId);
      const aliasList = document.getElementById("admin-mailbox-alias-list");
      const aclList = document.getElementById("admin-mailbox-acl-list");
      let mailboxAddress = "";
      const loadMailboxDetail = async () => {
        const response = await fetch("/api/admin/mailboxes/" + id);
        if (!response.ok) return;
        const data = await response.json();
        mailboxAddress = data.mailbox.address;
        document.getElementById("admin-mailbox-catchall").checked = data.mailbox.catch_all;
        aliasList.innerHTML = data.aliases.map((alias) =>
          '<div class="settings-list-row"><span>' + esc(alias.address) + '<small>' + esc(alias.display_name) + '</small></span>' +
          '<button class="pill-btn" type="button" data-delete-alias="' + esc(alias.id) + '">Remove</button></div>'
        ).join("") || '<p class="settings-empty">No aliases.</p>';
        aliasList.querySelectorAll("[data-delete-alias]").forEach((button) => {
          button.onclick = async () => {
            const result = await fetch("/api/admin/mailboxes/" + id + "/aliases/" + encodeURIComponent(button.dataset.deleteAlias), { method: "DELETE" });
            if (result.ok) loadMailboxDetail();
          };
        });
        aclList.innerHTML = data.members.map((member) =>
          '<div class="settings-list-row"><span>' + esc(member.email) + '<small>' + esc(member.permission.replaceAll("_", " ")) + '</small></span>' +
          '<button class="pill-btn" type="button" data-revoke-acl="' + esc(member.user_id) + '">Revoke</button></div>'
        ).join("") || '<p class="settings-empty">No sharing grants.</p>';
        aclList.querySelectorAll("[data-revoke-acl]").forEach((button) => {
          button.onclick = async () => {
            const result = await fetch("/api/admin/mailboxes/" + id + "/access/" + encodeURIComponent(button.dataset.revokeAcl), { method: "DELETE" });
            if (result.ok) loadMailboxDetail();
          };
        });
      };
      loadMailboxDetail();
      const aliasForm = document.getElementById("admin-mailbox-alias-form");
      if (aliasForm) aliasForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(aliasForm));
        const response = await fetch("/api/admin/mailboxes/" + id + "/aliases", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (response.ok) { aliasForm.reset(); loadMailboxDetail(); }
        else toast("Could not add alias");
      };
      const catchAllSave = document.getElementById("admin-mailbox-catchall-save");
      if (catchAllSave) catchAllSave.onclick = async () => {
        const response = await fetch("/api/admin/mailboxes/" + id + "/catch-all", {
          method: "PUT", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ enabled: document.getElementById("admin-mailbox-catchall").checked }),
        });
        if (response.ok) toast("Catch-all setting saved");
        else toast("Could not update catch-all");
      };
      const aclForm = document.getElementById("admin-mailbox-acl-form");
      if (aclForm) aclForm.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(aclForm));
        const response = await fetch("/api/admin/mailboxes/" + id + "/access", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (response.ok) { aclForm.reset(); loadMailboxDetail(); }
        else toast("Could not grant mailbox access");
      };
      const deleteForm = document.getElementById("admin-mailbox-delete-form");
      if (deleteForm) deleteForm.onsubmit = async (event) => {
        event.preventDefault();
        const confirmAddress = new FormData(deleteForm).get("confirm_address");
        if (String(confirmAddress).trim().toLowerCase() !== mailboxAddress.toLowerCase()) {
          toast("Type the full mailbox address to confirm");
          return;
        }
        if (!await appDialog({
          title: "Permanently delete mailbox?",
          message: "Permanently delete " + mailboxAddress + " and its contents?",
          confirmLabel: "Delete mailbox",
          danger: true,
        })) return;
        const response = await fetch("/api/admin/mailboxes/" + id, {
          method: "DELETE", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ confirm_address: confirmAddress }),
        });
        if (response.ok) pjaxNavigate("/mailboxes");
        else toast("Could not delete mailbox");
      };
    }
    const routingRuleList = document.getElementById("admin-routing-rule-list");
    if (routingRuleList) {
      const loadRoutingRules = async () => {
        const response = await fetch("/api/admin/routing/rules?domain_id=" + adminDomainId());
        if (!response.ok) {
          routingRuleList.innerHTML = '<p class="settings-empty">Could not load routing rules.</p>';
          return;
        }
        const { rules } = await response.json();
        routingRuleList.innerHTML = rules.map((rule) =>
          '<div class="settings-list-row"><span><strong>' + esc(rule.phase) + " · " + esc(rule.action) + '</strong>' +
          '<small>' + esc(rule.match_field) + " matches " + esc(rule.match_value) +
          (rule.action_value ? " → " + esc(rule.action_value) : "") +
          (rule.mailbox_id ? " → " + esc(rule.mailbox_id) : "") +
          " · priority " + esc(rule.priority) + '</small></span>' +
          '<button class="pill-btn" type="button" data-delete-routing-rule="' + esc(rule.id) + '">Remove</button></div>'
        ).join("") || '<p class="settings-empty">No domain routing rules configured.</p>';
        routingRuleList.querySelectorAll("[data-delete-routing-rule]").forEach((button) => {
          button.onclick = async () => {
            const result = await fetch("/api/admin/routing/rules/" + encodeURIComponent(button.dataset.deleteRoutingRule), { method: "DELETE" });
            if (result.ok) loadRoutingRules();
          };
        });
      };
      loadRoutingRules();
      const form = document.getElementById("admin-routing-rule-form");
      const phase = form.querySelector('[name="phase"]');
      const action = form.querySelector('[name="action"]');
      const updateActions = () => {
        [...action.options].forEach((option) => {
          option.hidden = phase.value === "reject" ? option.value !== "reject" : option.value === "reject";
        });
        action.value = phase.value === "reject" ? "reject" : "store";
        updateFields();
      };
      const updateFields = () => {
        form.querySelectorAll("[data-routing-field]").forEach((field) => {
          field.hidden = field.dataset.routingField !== action.value;
        });
      };
      phase.addEventListener("change", updateActions);
      action.addEventListener("change", updateFields);
      updateActions();
      fetch("/api/admin/mailboxes")
        .then((response) => response.ok ? response.json() : { mailboxes: [] })
        .then(({ mailboxes }) => {
          const select = form.querySelector('[name="mailbox_id"]');
          (mailboxes || []).forEach((mailbox) => select.add(new Option(mailbox.address, mailbox.id)));
        })
        .catch(() => {});
      form.onsubmit = async (event) => {
        event.preventDefault();
        const input = Object.fromEntries(new FormData(form));
        input.priority = Number(input.priority);
        input.action_value = input.action === "forward" ? input.action_value || null : null;
        input.mailbox_id = input.action === "store" ? input.mailbox_id || null : null;
        const response = await fetch("/api/admin/routing/rules", {
          method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
        });
        if (response.ok) { form.querySelector('[name="match_value"]').value = ""; loadRoutingRules(); }
        else toast("Could not add routing rule");
      };
    }
    const routingTestForm = document.getElementById("admin-routing-test-form");
    if (routingTestForm) routingTestForm.onsubmit = async (event) => {
      event.preventDefault();
      const result = document.getElementById("admin-routing-test-result");
      result.textContent = "Evaluating…";
      const response = await fetch("/api/admin/routing/test", {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify(Object.fromEntries(new FormData(routingTestForm))),
      });
      if (!response.ok) { result.textContent = "Could not test this address."; return; }
      const decision = await response.json();
      result.textContent = [
        "Decision: " + decision.decision,
        decision.mailbox_id ? "Mailbox: " + decision.mailbox_id : null,
        decision.matched_by ? "Matched by: " + decision.matched_by : null,
        decision.matched_rule ? "Rule: " + decision.matched_rule : null,
        decision.forward_to ? "Forward intent: " + decision.forward_to : null,
      ].filter(Boolean).join("\n");
    };
    const logoInput = document.getElementById("logo-file-input");
    if (logoInput) {
      logoInput.onchange = async () => {
        const f = logoInput.files[0];
        if (!f) return;
        const r = await fetch("/api/admin/domains/" + adminDomainId() + "/logo", {
          method: "POST",
          headers: { "Content-Type": f.type || "image/png" },
          body: await f.arrayBuffer(),
        });
        if (r.ok) {
          toast("Logo uploaded");
          pjaxNavigate("/admin");
        }
      };
    }
  }

  /* 9. Lightbox */
  async function openLightbox(url, name, mime) {
    const lb = document.getElementById("lightbox");
    const stage = document.getElementById("lightbox-stage");
    const title = document.getElementById("lightbox-title");
    const dl = document.getElementById("lightbox-download");
    if (!lb || !stage) return;
    title.textContent = name || "Preview";
    dl.href = url.replace("?disposition=inline", "");
    stage.innerHTML = '<span style="color:#9aa0ab">Loading…</span>';
    lb.classList.add("open");
    if ((mime || "").startsWith("image/")) {
      stage.innerHTML = '<img src="' + esc(url) + '" alt="' + esc(name) + '">';
    } else {
      try {
        const res = await fetch(url);
        const txt = await res.text();
        stage.innerHTML = "<pre>" + esc(txt) + "</pre>";
      } catch {
        stage.innerHTML = '<span style="color:#f87171">Preview unavailable</span>';
      }
    }
  }

  /* 10. Command Palette & Search Modal */
  let paletteIdx = 0;
  let paletteItems = [];

  async function openPalette() {
    const m = document.getElementById("palette-modal");
    const inp = document.getElementById("palette-input");
    const res = document.getElementById("palette-results");
    if (!m || !inp || !res) return;
    m.classList.add("open");
    inp.value = "";
    inp.focus();

    let mailboxes = [];
    let folders = [];
    try {
      const [mailboxResponse, folderResponse] = await Promise.all([
        fetch("/api/mailboxes"),
        fetch("/api/folders"),
      ]);
      mailboxes = (await mailboxResponse.json()).mailboxes || [];
      folders = (await folderResponse.json()).folders || [];
    } catch {
      mailboxes = [];
      folders = [];
    }
    const navigation = [
      { label: "Inbox", sub: "Navigation", href: "/inbox", hint: "g i" },
      { label: "Starred", sub: "Navigation", href: "/starred", hint: "g s" },
      { label: "Snoozed", sub: "Navigation", href: "/snoozed", hint: "g z" },
      { label: "Scheduled", sub: "Navigation", href: "/scheduled", hint: "" },
      { label: "Sent", sub: "Navigation", href: "/sent", hint: navigationHint("/sent") },
      { label: "Drafts", sub: "Navigation", href: "/drafts", hint: "g d" },
      { label: "Archive", sub: "Navigation", href: "/archived", hint: "g a" },
      { label: "Spam", sub: "Navigation", href: "/spam", hint: "g !" },
      { label: "Trash", sub: "Navigation", href: "/trash", hint: navigationHint("/trash") },
      { label: "Contacts", sub: "Navigation", href: "/contacts", hint: "g c" },
      { label: "Calendar", sub: "Navigation", href: "/calendar", hint: "g k" },
      { label: "Drive", sub: "Navigation", href: "/drive", hint: "g f" },
      { label: "Settings", sub: "Navigation", href: "/settings", hint: "g ," },
      { label: "All mailboxes", sub: "Mailboxes", href: "/inbox", hint: "" },
      ...folders
        .filter((folder) => !folder.system_role)
        .map((folder) => ({
          label: folder.name,
          sub: "Folders",
          href: "/folders/" + encodeURIComponent(folder.slug) + "?mailbox_id=" + encodeURIComponent(folder.mailbox_id),
          hint: "",
        })),
    ];
    if (document.querySelector('.nav-link[href="/admin"]')) {
      navigation.push(
        ...[
          ["Admin", "/admin"],
          ["General settings", "/general"],
          ["Branding", "/branding"],
          ["Accounts", "/accounts"],
          ["Domains", "/domains"],
          ["Mailboxes", "/mailboxes"],
          ["Routing", "/routing"],
          ["Webhooks", "/webhooks"],
          ["Spam filter", "/spam-filter"],
          ["Backups", "/backups"],
          ["Activity", "/activity"],
          ["API keys", "/api-keys"],
          ["AI agent", "/agent"],
          ["Licenses", "/licenses"],
        ].map(([label, href]) => ({ label, sub: "Admin", href, hint: "" }))
      );
    }
    const actions = [
      { label: "Compose message", sub: "Actions", href: "/compose", hint: "c" },
      { label: "Search mail", sub: "Actions", href: "/search", hint: "/" },
      { label: "Create folder", sub: "Actions", action: "create-folder", hint: "" },
      { label: "Keyboard shortcuts", sub: "Actions", action: "shortcuts", hint: "?" },
    ];
    const mailboxItems = [
      { label: "All Mailboxes", sub: "Mailboxes", href: "/inbox", hint: "" },
      ...mailboxes.map((mb) => ({
        label: mb.address,
        sub: "Mailboxes",
        href: "/inbox?mailbox_id=" + encodeURIComponent(mb.id),
        hint: "",
      })),
    ];
    const render = () => {
      const raw = inp.value.trim().toLowerCase();
      const mailboxMode = raw.startsWith("@");
      const actionMode = raw.startsWith(">");
      const q = raw.replace(/^[@>]/, "").trim();
      const base = mailboxMode ? mailboxItems : actionMode ? actions : [...navigation, ...actions, ...mailboxItems.slice(1)];
      paletteItems = base.filter((it) => (it.label + " " + it.sub).toLowerCase().includes(q));
      if (paletteIdx >= paletteItems.length) paletteIdx = 0;
      const groups = [];
      paletteItems.forEach((item, idx) => {
        const group = item.sub || "Navigation";
        let section = groups.find((entry) => entry.name === group);
        if (!section) {
          section = { name: group, items: [] };
          groups.push(section);
        }
        section.items.push({ ...item, idx });
      });
      res.innerHTML = groups
        .map((group) =>
          '<div class="palette-category"><div class="palette-category-label">' +
          esc(group.name) +
          "</div>" +
          group.items.map((it) =>
            '<button type="button" class="modal-item' +
            (it.idx === paletteIdx ? " focused" : "") +
            '" data-pal-idx="' + it.idx + '"><span>' + esc(it.label) + "</span>" +
            (it.hint ? "<kbd>" + esc(it.hint) + "</kbd>" : "") +
            "</button>"
          ).join("") +
          "</div>"
        )
        .join("");
    };
    inp.oninput = () => { paletteIdx = 0; render(); };
    inp.onkeydown = (e) => {
      if (e.key === "ArrowDown") { e.preventDefault(); paletteIdx = (paletteIdx + 1) % Math.max(1, paletteItems.length); render(); }
      else if (e.key === "ArrowUp") { e.preventDefault(); paletteIdx = (paletteIdx - 1 + paletteItems.length) % Math.max(1, paletteItems.length); render(); }
      else if (e.key === "Enter" && paletteItems[paletteIdx]) { e.preventDefault(); runPaletteItem(paletteItems[paletteIdx]); }
      else if (e.key === "Escape") m.classList.remove("open");
    };
    res.onclick = (e) => {
      const b = e.target.closest("[data-pal-idx]");
      if (b && paletteItems[Number(b.dataset.palIdx)]) runPaletteItem(paletteItems[Number(b.dataset.palIdx)]);
    };
    res.onmouseover = (e) => {
      const b = e.target.closest("[data-pal-idx]");
      if (!b) return;
      const next = Number(b.dataset.palIdx);
      if (next === paletteIdx) return;
      res.querySelector('[data-pal-idx="' + paletteIdx + '"]')?.classList.remove("focused");
      paletteIdx = next;
      b.classList.add("focused");
    };
    render();
  }

  function runPaletteItem(item) {
    document.getElementById("palette-modal")?.classList.remove("open");
    if (item.action === "create-folder") {
      document.getElementById("folder-create-modal")?.classList.add("open");
    } else if (item.action === "shortcuts") {
      openShortcuts();
    } else if (item.href) {
      pjaxNavigate(item.href);
    }
  }

  function openShortcuts() {
    const modal = document.getElementById("shortcuts-modal");
    const toggle = document.getElementById("shortcuts-enabled");
    const filter = document.getElementById("shortcuts-filter");
    const grid = document.querySelector(".shortcut-grid");
    if (!modal) return;
    if (toggle) toggle.checked = document.body.dataset.shortcuts !== "off";
    if (grid) {
      const groups = new Map();
      SHORTCUTS.forEach((shortcut) => {
        if (!groups.has(shortcut.group)) groups.set(shortcut.group, []);
        groups.get(shortcut.group).push(shortcut);
      });
      grid.innerHTML = Array.from(groups, ([group, shortcuts]) =>
        '<section><h3>' + esc(group) + '</h3>' +
        shortcuts.map((shortcut) =>
          '<p><span class="shortcut-keys">' +
          shortcut.keys.map((key) => '<kbd>' + esc(key) + '</kbd>').join(" ") +
          '</span> ' + esc(shortcut.label) + '</p>'
        ).join("") + '</section>'
      ).join("");
    }
    if (filter) {
      filter.value = "";
      filter.oninput = () => {
        const query = filter.value.trim().toLowerCase();
        document.querySelectorAll(".shortcut-grid section").forEach((section) => {
          const entries = Array.from(section.querySelectorAll("p"));
          entries.forEach((entry) => {
            entry.hidden = !entry.textContent.toLowerCase().includes(query);
          });
          section.hidden = entries.every((entry) => entry.hidden);
        });
      };
      filter.focus();
    }
    modal.classList.add("open");
  }

  let pendingSnoozeIds = [];
  function closeSnoozeMenu() {
    document.querySelector(".snooze-menu")?.remove();
    pendingSnoozeIds = [];
  }

  function localDateTimeValue(date) {
    return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
  }

  function positionSnoozeMenu(menu) {
    const anchorRect = menu._anchorRect;
    if (!anchorRect) return;
    const menuRect = menu.getBoundingClientRect();
    const maxLeft = Math.max(8, window.innerWidth - menuRect.width - 8);
    const left = Math.max(
      8,
      Math.min(anchorRect.right - menuRect.width, maxLeft)
    );
    const below = anchorRect.bottom + 6;
    const preferredTop =
      below + menuRect.height <= window.innerHeight - 8
        ? below
        : anchorRect.top - menuRect.height - 6;
    const maxTop = Math.max(8, window.innerHeight - menuRect.height - 8);
    const top = Math.min(Math.max(8, preferredTop), maxTop);
    menu.style.left = `${left}px`;
    menu.style.top = `${top}px`;
  }

  function openSnoozeMenu(anchor, ids) {
    const current = document.querySelector(".snooze-menu");
    if (current?._anchor === anchor) {
      closeSnoozeMenu();
      return;
    }
    closeSnoozeMenu();
    const rect = anchor.getBoundingClientRect();
    pendingSnoozeIds = ids;
    const menu = document.createElement("div");
    menu.className = "snooze-menu";
    menu.innerHTML =
      '<button data-snooze-seconds="10800">Later today</button>' +
      '<button data-snooze-seconds="86400">Tomorrow morning</button>' +
      '<button data-snooze-seconds="604800">Next week</button>' +
      '<button data-snooze-custom>Pick date and time…</button>';
    menu._anchor = anchor;
    menu._anchorRect = {
      left: rect.left,
      right: rect.right,
      top: rect.top,
      bottom: rect.bottom,
    };
    document.body.append(menu);
    positionSnoozeMenu(menu);
  }

  async function submitSnooze(until) {
    const response = await fetch("/api/messages/bulk", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ids: pendingSnoozeIds, action: "snooze", until }),
    });
    document.querySelector(".snooze-menu")?.remove();
    if (response.ok) {
      toast("Snoozed " + pendingSnoozeIds.length + " message(s)");
      pendingSnoozeIds = [];
      pjaxNavigate(window.location.pathname + window.location.search, false);
    } else {
      toast("Unable to snooze messages");
    }
  }

  document.addEventListener("pointerdown", (event) => {
    const menu = document.querySelector(".snooze-menu");
    if (
      menu &&
      !menu.contains(event.target) &&
      !event.target.closest("[data-row-act='snooze'], [data-msg-action='snooze'], [data-bulk-act='snooze']")
    ) closeSnoozeMenu();
  }, true);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && document.querySelector(".snooze-menu")) {
      event.preventDefault();
      closeSnoozeMenu();
    }
  }, true);
  window.addEventListener("scroll", closeSnoozeMenu, true);
  window.addEventListener("resize", closeSnoozeMenu);

  let searchGlobal = false;
  function openSearchModal(globalMode) {
    searchGlobal = !!globalMode;
    const m = document.getElementById("search-modal");
    const inp = document.getElementById("search-modal-input");
    const badge = document.getElementById("search-scope-badge");
    const res = document.getElementById("search-modal-results");
    if (!m || !inp || !res) return;
    if (badge) badge.textContent = searchGlobal ? "All accounts" : "Current account";
    m.classList.add("open");
    inp.value = "";
    inp.focus();
    res.innerHTML = '<div class="empty-reader"><span>Type to search messages…</span></div>';
    let timer = null;
    inp.oninput = () => {
      clearTimeout(timer);
      const q = inp.value.trim();
      if (!q) return;
      timer = setTimeout(async () => {
        const mb = !searchGlobal ? document.body.dataset.mailboxId : "";
        const url = "/api/search?q=" + encodeURIComponent(q) + (mb ? "&mailbox_id=" + encodeURIComponent(mb) : "");
        const r = await fetch(url);
        const d = await r.json();
        const items = d.items || [];
        res.innerHTML = items.length
          ? items
              .map(
                (it) =>
                  '<a class="modal-item" href="/messages/' +
                  encodeURIComponent(it.id) +
                  '"><span>' +
                  esc(it.subject) +
                  '</span><span class="drive-file-meta">' +
                  esc(it.sender_address || "") +
                  "</span></a>"
              )
              .join("")
          : '<div class="empty-reader"><span>No matches</span></div>';
      }, 160);
    };
  }

  /* 11. Zero-Flash PJAX Navigation */
  async function pjaxNavigate(href, push = true) {
    hideAiQuoteButton();
    closeAiMention();
    closeSnoozeMenu();
    const bar = document.getElementById("nav-progress");
    if (bar) { bar.classList.remove("done"); bar.classList.add("active"); }
    try {
      const res = await fetch(href, { headers: { "X-Requested-With": "pjax" } });
      if (!res.ok) { window.location.href = href; return; }
      const html = await res.text();
      const doc = new DOMParser().parseFromString(html, "text/html");
      // Auto full-reload if the server deployed a newer CSS/JS asset version
      const curCss = document.querySelector('link[rel="stylesheet"]')?.getAttribute("href");
      const newCss = doc.querySelector('link[rel="stylesheet"]')?.getAttribute("href");
      if (curCss && newCss && curCss !== newCss) {
        window.location.href = href;
        return;
      }
      const newArea = doc.querySelector(".workspace-area");
      const curArea = document.querySelector(".workspace-area");
      const newContent = doc.querySelector("[data-pjax-content]");
      const curContent = document.querySelector("[data-pjax-content]");
      const newSidebar = doc.querySelector(".sidebar");
      const curSidebar = document.querySelector(".sidebar");
      if (!newArea || !curArea || !newContent || !curContent) { window.location.href = href; return; }

      curContent.innerHTML = newContent.innerHTML;
      document.body.classList.remove("reader-open");
      if (newSidebar && curSidebar) {
        if (newSidebar.dataset.sidebarMode !== curSidebar.dataset.sidebarMode) {
          curSidebar.replaceWith(newSidebar);
        } else {
          const activeHref = newSidebar.querySelector(".nav-link.active")?.getAttribute("href");
          curSidebar.querySelectorAll(".nav-link").forEach((link) => {
            link.classList.toggle("active", activeHref != null && link.getAttribute("href") === activeHref);
          });
        }
      }
      document.title = doc.title;
      document.body.dataset.mailboxId = doc.body.dataset.mailboxId || "";
      document.body.dataset.mailboxAddress = doc.body.dataset.mailboxAddress || "";
      if (push) history.pushState({}, "", href);
      applyTheme();
      initPage();
    } catch {
      window.location.href = href;
    } finally {
      if (bar) {
        bar.classList.add("done");
        setTimeout(() => bar.classList.remove("active", "done"), 220);
      }
    }
  }

  function initPage() {
    formatTimestamps();
    syncBulkToolbar();
    if (document.body.dataset.userId) {
      updateMailBadges();
      initUserAvatar();
    }
    initConversationReader();
    initFantasticalCalendar();
    initBookingCalendar();
    initPublicBooking();
  initAiAssistant();
  initCrmContacts();
  initDrive();
  initAdmin();
  initSettings();
  initWebPushSettings();
  initComposer();
  }

  function initWebPushSettings() {
    const toggle = document.getElementById("settings-push-enabled");
    if (!toggle || toggle.dataset.initialized) return;
    toggle.dataset.initialized = "true";
    const status = document.getElementById("settings-push-status");
    const setStatus = (text) => { if (status) status.textContent = text; };
    if (!("serviceWorker" in navigator) || !("PushManager" in window) || !("Notification" in window)) {
      toggle.disabled = true;
      setStatus("Web Push is not supported in this browser.");
      return;
    }
    let registration;
    navigator.serviceWorker.register("/sw.js").then(async (value) => {
      registration = value;
      const subscription = await registration.pushManager.getSubscription();
      toggle.checked = Boolean(subscription);
      if (subscription) {
        await settingsJson("/api/settings/push/subscriptions", {
          method: "POST", body: JSON.stringify(subscription.toJSON())
        });
      }
    }).catch(() => {
      toggle.disabled = true;
      setStatus("Could not register the notification service worker.");
    });
    toggle.addEventListener("change", async () => {
      toggle.disabled = true;
      try {
        registration ||= await navigator.serviceWorker.register("/sw.js");
        if (toggle.checked) {
          const permission = Notification.permission === "default" ? await Notification.requestPermission() : Notification.permission;
          if (permission !== "granted") throw new Error("Notification permission was not granted.");
          const { public_key: publicKey } = await settingsJson("/api/settings/push/vapid-key");
          let subscription = await registration.pushManager.getSubscription();
          if (!subscription) {
            const encodedKey = publicKey.replaceAll("-", "+").replaceAll("_", "/");
            const paddedKey = encodedKey + "=".repeat((4 - encodedKey.length % 4) % 4);
            const applicationServerKey = Uint8Array.from(atob(paddedKey), (c) => c.charCodeAt(0));
            subscription = await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey });
          }
          await settingsJson("/api/settings/push/subscriptions", { method: "POST", body: JSON.stringify(subscription.toJSON()) });
          toggle.checked = true;
          setStatus("Web Push is enabled for this browser.");
        } else {
          const subscription = await registration.pushManager.getSubscription();
          if (subscription) {
            await settingsJson("/api/settings/push/subscriptions", { method: "DELETE", body: JSON.stringify({ endpoint: subscription.endpoint }) });
            await subscription.unsubscribe();
          }
          setStatus("Web Push is disabled for this browser.");
        }
      } catch (error) {
        toggle.checked = !toggle.checked;
        setStatus(error.message || "Could not update Web Push settings.");
      } finally {
        toggle.disabled = false;
      }
    });
  }

  function initUserAvatar() {
    const image = document.querySelector(".user-avatar-image[data-avatar-src]");
    if (!image) return;
    fetch("/api/settings/profile", { credentials: "same-origin" })
      .then((response) => (response.ok ? response.json() : null))
      .then((profile) => {
        if (!profile?.avatar_key) return;
        image.addEventListener("load", () => {
          image.hidden = false;
          if (image.nextElementSibling) image.nextElementSibling.hidden = true;
        }, { once: true });
        image.addEventListener("error", () => {
          image.hidden = true;
          if (image.nextElementSibling) image.nextElementSibling.hidden = false;
        }, { once: true });
        image.src = image.dataset.avatarSrc;
      })
      .catch(() => {});
  }

  async function initConversationReader() {
    const container = document.getElementById("conversation-thread");
    if (!container) return;
    const preferences = await fetch("/api/settings/preferences", { credentials: "same-origin" })
      .then((response) => response.ok ? response.json() : null)
      .catch(() => null);
    if (!preferences?.conversation_view) return;
    const response = await fetch(`/api/messages/${encodeURIComponent(container.dataset.messageId)}/thread`, {
      credentials: "same-origin",
    }).catch(() => null);
    if (!response?.ok) return;
    const payload = await response.json().catch(() => ({}));
    const messages = payload.messages || [];
    if (messages.length < 2) return;
    const latest = messages[messages.length - 1];
    document.getElementById("reader-current-body")?.setAttribute("hidden", "");
    const reply = document.getElementById("reader-reply");
    if (reply && latest?.summary?.id) {
      reply.href = `/compose?reply_to=${encodeURIComponent(latest.summary.id)}`;
    }
    container.innerHTML = messages.map((message, index) => {
      const summary = message.summary || {};
      const title = esc(summary.sender_name || summary.sender_address || "Message");
      const snippet = esc(summary.snippet || "");
      const body = message.body_html_sanitized || `<pre>${esc(message.body_text || "")}</pre>`;
      const expanded = index === messages.length - 1;
      return `<article class="conversation-item${expanded ? " expanded" : ""}">
        <button type="button" class="conversation-summary" aria-expanded="${expanded}">${title} · ${esc(summary.subject || "")} — ${snippet}</button>
        <div class="conversation-body"${expanded ? "" : " hidden"}>${body}</div>
      </article>`;
    }).join("");
    container.hidden = false;
    container.querySelectorAll(".conversation-summary").forEach((button) => {
      button.addEventListener("click", async () => {
        const body = button.nextElementSibling;
        body.hidden = !body.hidden;
        button.setAttribute("aria-expanded", String(!body.hidden));
      });
    });
  }

  function initComposer() {
    if (window.wasiMailerComposerAutosave) window.clearInterval(window.wasiMailerComposerAutosave);
    if (window.wasiMailerComposerSaveTimeout) window.clearTimeout(window.wasiMailerComposerSaveTimeout);
    const form = document.getElementById("compose-form");
    const editor = document.getElementById("body_editor");
    if (!form || !editor) return;
    document.body.classList.add("composer-enabled");
    const mailbox = document.getElementById("mailbox_id");
    const bodyText = document.getElementById("body_text");
    const bodyHtml = document.getElementById("body_html");
    const to = document.getElementById("to");
    const toEntry = document.getElementById("to-entry");
    const chips = document.getElementById("to-chips");
    const status = document.getElementById("compose-status");
    const draftId = document.getElementById("draft_id");
    const sendAt = document.getElementById("send_at");
    const trackOpens = document.getElementById("compose-track-opens");
    const followUp = document.getElementById("compose-follow-up");
    let autosaveId = draftId?.value || "";
    let recipients = (to?.value || "").split(",").map((address) => address.trim()).filter(Boolean);
    const contacts = [];
    const inlineFiles = [];
    const draftAttachments = [];
    const cleanHtml = (html) => {
      const documentHtml = new DOMParser().parseFromString(html, "text/html");
      documentHtml.querySelectorAll("script,style,iframe,object,embed,form").forEach((node) => node.remove());
      documentHtml.body.querySelectorAll("*").forEach((node) => {
        [...node.attributes].forEach((attribute) => {
          if (attribute.name.toLowerCase().startsWith("on") || attribute.name === "style") node.removeAttribute(attribute.name);
          if (["href", "src"].includes(attribute.name.toLowerCase()) && !/^(https?:|mailto:|cid:)/i.test(attribute.value)) node.removeAttribute(attribute.name);
        });
      });
      return documentHtml.body.innerHTML;
    };
    const renderRecipients = () => {
      chips.replaceChildren();
      recipients.forEach((address, index) => {
        const chip = document.createElement("span");
        chip.className = "compose-chip";
        chip.append(document.createTextNode(address));
        const remove = document.createElement("button");
        remove.type = "button";
        remove.setAttribute("aria-label", `Remove ${address}`);
        remove.textContent = "×";
        remove.addEventListener("click", () => {
          recipients.splice(index, 1);
          to.value = recipients.join(", ");
          renderRecipients();
        });
        chip.append(remove);
        chips.append(chip);
      });
      to.value = recipients.join(", ");
    };
    const addRecipient = (raw) => {
      const value = raw.trim().replace(/,$/, "");
      if (!value) return;
      const contact = contacts.find((item) => item.name === value || item.email === value);
      const match = value.match(/<([^>]+)>/);
      const address = contact?.email || match?.[1] || value;
      if (!recipients.some((item) => item.toLowerCase() === address.toLowerCase())) recipients.push(address);
      renderRecipients();
      toEntry.value = "";
    };
    recipients.forEach((item) => {
      const contact = contacts.find((entry) => entry.name === item);
      if (contact) return;
    });
    renderRecipients();
    fetch("/api/settings/preferences", { credentials: "same-origin" })
      .then((response) => (response.ok ? response.json() : null))
      .then((preferences) => {
        if (trackOpens && preferences) trackOpens.checked = !!preferences.track_opens_default;
      })
      .catch(() => {});
    toEntry?.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === ",") {
        event.preventDefault();
        addRecipient(toEntry.value);
      } else if (event.key === "Backspace" && !toEntry.value && recipients.length) {
        recipients.pop();
        renderRecipients();
      }
    });
    toEntry?.addEventListener("blur", () => {
      if (toEntry.value.trim()) addRecipient(toEntry.value);
    });
    fetch("/api/contacts", { credentials: "same-origin" }).then((response) => response.json()).then((data) => {
      const list = document.getElementById("contact-suggestions");
      (data.contacts || []).forEach((contact) => {
        const email = contact.email || contact.primary_email || contact.address;
        const name = contact.display_name || contact.name || email;
        if (!email) return;
        contacts.push({ email, name });
        const option = document.createElement("option");
        option.value = email;
        option.label = name;
        list.append(option);
      });
    }).catch(() => {});
    document.querySelectorAll("[data-recipient-toggle]").forEach((button) => {
      button.addEventListener("click", () => {
        const row = document.getElementById(`${button.dataset.recipientToggle}-row`);
        row.hidden = !row.hidden;
        if (!row.hidden) row.querySelector("input")?.focus();
      });
    });
    document.getElementById("compose-attach")?.addEventListener("click", () => attachmentInput?.click());
    document.querySelectorAll("[data-editor-command]").forEach((button) => {
      button.addEventListener("click", async () => {
        editor.focus();
        const command = button.dataset.editorCommand;
        const value = button.dataset.editorValue || (command === "formatBlock" ? "blockquote" : "");
        if (command === "createLink") {
          const url = await appDialog({ title: "Insert link", message: "Enter a URL.", input: { value: "", placeholder: "https://example.com", type: "url" }, confirmLabel: "Insert" });
          if (url && /^https?:\/\//i.test(url)) document.execCommand(command, false, url);
        } else {
          document.execCommand(command, false, value);
        }
      });
    });
    editor.addEventListener("keydown", async (event) => {
      if (!(event.metaKey || event.ctrlKey)) return;
      const command = ({ b: "bold", i: "italic", u: "underline", k: "createLink" })[event.key.toLowerCase()];
      if (!command) return;
      event.preventDefault();
      if (command === "createLink") {
        const url = await appDialog({ title: "Insert link", message: "Enter a URL.", input: { value: "", placeholder: "https://example.com", type: "url" }, confirmLabel: "Insert" });
        if (url && /^https?:\/\//i.test(url)) document.execCommand(command, false, url);
      } else {
        document.execCommand(command);
      }
    });
    editor.addEventListener("paste", (event) => {
      const imageFiles = [...(event.clipboardData?.items || [])]
        .filter((item) => item.kind === "file" && item.type.startsWith("image/"))
        .map((item) => item.getAsFile())
        .filter(Boolean);
      if (imageFiles.length) {
        event.preventDefault();
        imageFiles.forEach((file) => {
          const cid = `inline-${crypto.randomUUID()}`;
          inlineFiles.push({ file, cid });
          document.execCommand("insertHTML", false, `<img src="cid:${cid}" alt="${file.name.replace(/[&\"<>]/g, "")}">`);
        });
        updateAttachmentList();
        return;
      }
      event.preventDefault();
      const html = event.clipboardData?.getData("text/html");
      const text = event.clipboardData?.getData("text/plain") || "";
      document.execCommand("insertHTML", false, html ? cleanHtml(html) : text.replace(/[&<>]/g, (char) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[char]).replace(/\\n/g, "<br>"));
    });
    const dropzone = document.getElementById("compose-dropzone");
    const attachmentInput = document.getElementById("compose-attachments");
    const editorCard = document.querySelector(".compose-editor-card");
    const removeFile = (kind, index) => {
      if (kind === "draft") {
        draftAttachments.splice(index, 1);
      } else if (kind === "inline") {
        const [entry] = inlineFiles.splice(index, 1);
        editor.querySelectorAll(`img[src="cid:${CSS.escape(entry.cid)}"]`).forEach((image) => image.remove());
      } else if (attachmentInput) {
        const transfer = new DataTransfer();
        [...attachmentInput.files].forEach((file, fileIndex) => {
          if (fileIndex !== index) transfer.items.add(file);
        });
        attachmentInput.files = transfer.files;
      }
      updateAttachmentList();
    };
    const updateAttachmentList = () => {
      const list = document.getElementById("compose-attachment-list");
      list.replaceChildren();
      const files = [
        ...draftAttachments.map((file, index) => ({ file, kind: "draft", index })),
        ...Array.from(attachmentInput?.files || []).map((file, index) => ({ file, kind: "file", index })),
        ...inlineFiles.map((entry, index) => ({ file: entry.file, kind: "inline", index })),
      ];
      files.forEach(({ file, kind, index }) => {
        const pill = document.createElement("span");
        pill.className = "compose-attachment-pill";
        pill.append(document.createTextNode(file.filename || file.name));
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "ico-btn sm";
        remove.setAttribute("aria-label", `Remove ${file.filename || file.name}`);
        remove.title = `Remove ${file.filename || file.name}`;
        remove.textContent = "×";
        remove.addEventListener("click", () => removeFile(kind, index));
        pill.append(remove);
        list.append(pill);
      });
    };
    if (autosaveId) {
      settingsJson(`/api/drafts/${encodeURIComponent(autosaveId)}`).then((draft) => {
        if (draft.mailbox_id && [...mailbox.options].some((option) => option.value === draft.mailbox_id)) {
          mailbox.value = draft.mailbox_id;
          mailbox.dispatchEvent(new Event("change"));
        }
        recipients = draft.to || [];
        renderRecipients();
        document.getElementById("cc").value = (draft.cc || []).join(", ");
        document.getElementById("bcc").value = (draft.bcc || []).join(", ");
        if (draft.cc?.length) document.getElementById("cc-row").hidden = false;
        if (draft.bcc?.length) document.getElementById("bcc-row").hidden = false;
        document.getElementById("subject").value = draft.subject || "";
        editor.innerHTML = cleanHtml(draft.body_html || "");
        draftAttachments.push(...(draft.attachments || []));
        updateAttachmentList();
      }).catch(() => {
        if (status) status.textContent = "This draft could not be loaded.";
      });
    }
    attachmentInput?.addEventListener("change", updateAttachmentList);
    editorCard?.addEventListener("dragenter", (event) => {
      if (![...(event.dataTransfer?.types || [])].includes("Files")) return;
      event.preventDefault();
      dropzone.hidden = false;
    });
    editorCard?.addEventListener("dragover", (event) => {
      if (![...(event.dataTransfer?.types || [])].includes("Files")) return;
      event.preventDefault();
      dropzone.hidden = false;
    });
    editorCard?.addEventListener("dragleave", (event) => {
      if (!editorCard.contains(event.relatedTarget)) dropzone.hidden = true;
    });
    editorCard?.addEventListener("drop", (event) => {
      event.preventDefault();
      if (attachmentInput && event.dataTransfer?.files) {
        const transfer = new DataTransfer();
        [...attachmentInput.files, ...event.dataTransfer.files].forEach((file) => transfer.items.add(file));
        attachmentInput.files = transfer.files;
        updateAttachmentList();
      }
      dropzone.hidden = true;
    });
    let insertedSignature = "";
    const insertSignature = async () => {
      if (!mailbox?.value) return;
      const mailboxId = mailbox.selectedOptions[0]?.dataset.mailboxId || mailbox.value;
      const data = await settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}`).catch(() => null);
      const signature = data?.signature ? cleanHtml(data.signature) : "";
      if (!signature || editor.innerHTML.includes(signature)) return;
      if (insertedSignature && editor.innerHTML.endsWith(insertedSignature)) editor.innerHTML = editor.innerHTML.slice(0, -insertedSignature.length);
      insertedSignature = `<br><br>--<br>${signature}`;
      editor.insertAdjacentHTML("beforeend", insertedSignature);
    };
    insertSignature();
    mailbox?.addEventListener("change", insertSignature);
    const templatePopover = document.getElementById("template-popover");
    const templateButton = document.getElementById("compose-template-toggle");
    const templateList = document.getElementById("template-list");
    let activeTemplateId = "";
    const loadTemplates = async () => {
      const data = await settingsJson("/api/email-templates").catch(() => ({ templates: [] }));
      templateList.replaceChildren();
      (data.templates || []).forEach((template) => {
        const row = document.createElement("div");
        row.className = "compose-template-row";
        const button = document.createElement("button");
        button.type = "button";
        button.className = "text-btn compose-template-item";
        button.textContent = template.name;
        button.addEventListener("click", () => {
          const contact = contacts.find((item) => String(item.email || "").toLowerCase() === recipients[0]?.toLowerCase());
          const firstName = contact?.name.split(/\s+/)[0] || recipients[0]?.split("@")[0] || "there";
          activeTemplateId = template.id;
          document.getElementById("template-name").value = template.name;
          document.getElementById("subject").value = template.subject.replaceAll("{{first_name}}", firstName);
          const bodyHtml = template.body_html || template.body_text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/\n/g, "<br>");
          editor.innerHTML = cleanHtml(bodyHtml.replaceAll("{{first_name}}", firstName));
        });
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "ico-btn sm";
        remove.textContent = "×";
        remove.setAttribute("aria-label", `Delete ${template.name}`);
        remove.addEventListener("click", async () => {
          await settingsJson(`/api/email-templates/${encodeURIComponent(template.id)}`, { method: "DELETE" });
          if (activeTemplateId === template.id) activeTemplateId = "";
          await loadTemplates();
        });
        row.append(button, remove);
        templateList.append(row);
      });
      if (!data.templates?.length) templateList.textContent = "No templates yet";
    };
    templateButton?.addEventListener("click", () => {
      templatePopover.hidden = !templatePopover.hidden;
      if (!templatePopover.hidden) loadTemplates();
    });
    document.getElementById("template-save")?.addEventListener("click", async () => {
      const name = document.getElementById("template-name").value.trim();
      if (!name) return;
      await settingsJson(activeTemplateId ? `/api/email-templates/${encodeURIComponent(activeTemplateId)}` : "/api/email-templates", {
        method: activeTemplateId ? "PUT" : "POST",
        body: JSON.stringify({
          name,
          subject: document.getElementById("subject").value,
          body_html: cleanHtml(editor.innerHTML),
          body_text: editor.innerText,
        }),
      });
      activeTemplateId = "";
      document.getElementById("template-name").value = "";
      await loadTemplates();
    });
    const laterPopover = document.getElementById("send-later-popover");
    document.getElementById("compose-send-later")?.addEventListener("click", () => {
      laterPopover.hidden = !laterPopover.hidden;
    });
    const setScheduledTime = (timestamp) => {
      sendAt.value = String(timestamp);
      document.getElementById("compose-send").querySelector("span").textContent = "Schedule";
      laterPopover.hidden = true;
    };
    document.querySelectorAll("[data-send-delay]").forEach((button) => {
      button.addEventListener("click", () => {
        if (button.dataset.sendDelay === "tomorrow") {
          const morning = new Date();
          morning.setDate(morning.getDate() + 1);
          morning.setHours(9, 0, 0, 0);
          setScheduledTime(Math.floor(morning.getTime() / 1000));
        } else {
          setScheduledTime(Math.floor(Date.now() / 1000) + Number(button.dataset.sendDelay));
        }
      });
    });
    document.getElementById("send-later-confirm")?.addEventListener("click", () => {
      const value = document.getElementById("send-later-custom").value;
      const timestamp = Math.floor(new Date(value).getTime() / 1000);
      if (Number.isFinite(timestamp) && timestamp > Math.floor(Date.now() / 1000)) setScheduledTime(timestamp);
    });
    document.querySelectorAll("[data-popover-close]").forEach((button) => {
      button.addEventListener("click", () => {
        document.getElementById(button.dataset.popoverClose).hidden = true;
      });
    });
    const draftPayload = async () => ({
      mailbox_id: mailbox.value.startsWith("alias:") ? document.querySelector(`#mailbox_id option[value="${CSS.escape(mailbox.value)}"]`)?.dataset.mailboxId : mailbox.value,
      to: recipients,
      cc: document.getElementById("cc").value.split(",").map((item) => item.trim()).filter(Boolean),
      bcc: document.getElementById("bcc").value.split(",").map((item) => item.trim()).filter(Boolean),
      subject: document.getElementById("subject").value,
      body_text: editor.innerText,
      body_html: cleanHtml(editor.innerHTML),
      attachments: await encodeCurrentAttachments(),
    });
    const saveDraft = async () => {
      if (!mailbox?.value || (!editor.innerText.trim() && !document.getElementById("subject").value && !recipients.length)) return;
      const payload = await draftPayload();
      const response = await settingsJson(autosaveId ? `/api/drafts/${encodeURIComponent(autosaveId)}` : "/api/drafts", {
        method: autosaveId ? "PUT" : "POST",
        body: JSON.stringify(payload),
      }).catch(() => null);
      if (response?.id) {
        autosaveId = response.id;
        if (draftId) draftId.value = autosaveId;
        status.textContent = "Draft saved";
      }
    };
    window.wasiMailerComposerAutosave = window.setInterval(saveDraft, 3000);
    form.addEventListener("input", () => {
      window.clearTimeout(window.wasiMailerComposerSaveTimeout);
      window.wasiMailerComposerSaveTimeout = window.setTimeout(saveDraft, 3000);
    });
    const encodeFile = async (file, contentId = null) => {
      const bytes = new Uint8Array(await file.arrayBuffer());
      let binary = "";
      for (let offset = 0; offset < bytes.length; offset += 0x8000) {
        binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
      }
      return {
        filename: file.name,
        content_type: file.type || "application/octet-stream",
        content_id: contentId,
        data_base64: btoa(binary),
      };
    };
    const encodeCurrentAttachments = async () => Promise.all([
      ...draftAttachments,
      ...Array.from(attachmentInput?.files || []).map((file) => encodeFile(file)),
      ...inlineFiles.map((entry) => encodeFile(entry.file, entry.cid)),
    ]);
    document.getElementById("compose-discard")?.addEventListener("click", async () => {
      if (!await appDialog({ title: "Discard draft?", message: "Discard this draft?", confirmLabel: "Discard", danger: true })) return;
      if (autosaveId) await settingsJson(`/api/drafts/${encodeURIComponent(autosaveId)}`, { method: "DELETE" }).catch(() => null);
      window.location.href = "/inbox";
    });
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const aliasOption = mailbox.selectedOptions[0];
      const payload = {
        ...await draftPayload(),
        mailbox_id: aliasOption.value,
        draft_id: autosaveId || null,
        body_html: cleanHtml(editor.innerHTML),
        send_at: sendAt.value ? Number(sendAt.value) : null,
        track_opens: !!trackOpens?.checked,
        follow_up_days: followUp?.value ? Number(followUp.value) : null,
      };
      status.textContent = "Sending…";
      try {
        const result = await settingsJson("/api/messages/send", { method: "POST", body: JSON.stringify(payload) });
        if (window.wasiMailerComposerAutosave) window.clearInterval(window.wasiMailerComposerAutosave);
        if (window.wasiMailerComposerSaveTimeout) window.clearTimeout(window.wasiMailerComposerSaveTimeout);
        if (result.undo_until) {
          const undo = document.createElement("button");
          undo.type = "button";
          undo.className = "pill-btn";
          undo.textContent = "↶ Undo";
          undo.addEventListener("click", async () => {
            await settingsJson(`/api/outbound/${encodeURIComponent(result.id)}/undo`, { method: "POST", body: "{}" });
            status.classList.remove("is-undo-toast");
            status.textContent = "Send cancelled · saved to Drafts";
            undo.remove();
          });
          status.textContent = "Message queued";
          status.classList.add("is-undo-toast");
          status.append(" ", undo);
        } else {
          status.textContent = result.scheduled ? "Scheduled for later" : "Message sent";
          window.setTimeout(() => { window.location.href = result.scheduled ? "/scheduled" : "/inbox?folder=sent"; }, 1200);
        }
      } catch (error) {
        status.textContent = error.message || "Could not send message";
      }
    });
    form.addEventListener("keydown", (event) => {
      if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
        event.preventDefault();
        form.requestSubmit();
      }
    });
  }

  const decodeWebAuthn = (value) => {
    const normalized = value.replace(/-/g, "+").replace(/_/g, "/");
    const padded = normalized.padEnd(Math.ceil(normalized.length / 4) * 4, "=");
    return Uint8Array.from(atob(padded), (character) => character.charCodeAt(0));
  };
  const encodeWebAuthn = (value) => {
    const bytes = new Uint8Array(value);
    return btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
  };
  async function runPasskeySignIn(button) {
    const status = document.getElementById("passkey-login-status");
    const isMfa = button.dataset.mfa === "true";
    const email = document.getElementById("email")?.value?.trim();
    if (!isMfa && !email) {
      status.textContent = "Enter your email address first.";
      document.getElementById("email")?.focus();
      return;
    }
    if (!navigator.credentials?.get) {
      status.textContent = "Passkeys are unavailable in this browser.";
      return;
    }
    button.disabled = true;
    status.textContent = "Waiting for your passkey…";
    try {
      const options = await settingsJson("/api/auth/passkey/challenge", {
        method: "POST",
        body: JSON.stringify(isMfa ? {} : { email }),
      });
      const credential = await navigator.credentials.get({
        publicKey: {
          challenge: new TextEncoder().encode(options.challenge),
          rpId: location.hostname,
          allowCredentials: options.credentials.map((id) => ({
            type: "public-key",
            id: decodeWebAuthn(id),
          })),
          userVerification: "required",
          timeout: 60000,
        },
      });
      if (!credential) throw new Error("Passkey authentication was cancelled.");
      const result = await settingsJson("/api/auth/passkey/verify", {
        method: "POST",
        body: JSON.stringify({
          challenge: options.challenge,
          credential_id: encodeWebAuthn(credential.rawId),
          client_data_json: encodeWebAuthn(credential.response.clientDataJSON),
          authenticator_data: encodeWebAuthn(credential.response.authenticatorData),
          signature: encodeWebAuthn(credential.response.signature),
        }),
      });
      location.assign(result.next_path || "/inbox");
    } catch (error) {
      status.textContent = error.message || "Could not verify this passkey.";
      button.disabled = false;
    }
  }
  document.getElementById("login-passkey")?.addEventListener("click", (event) => runPasskeySignIn(event.currentTarget));
  document.getElementById("mfa-passkey")?.addEventListener("click", (event) => runPasskeySignIn(event.currentTarget));

  async function settingsJson(url, options = {}) {
    const response = await fetch(url, {
      ...options,
      headers: { "Content-Type": "application/json", ...(options.headers || {}) },
    });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.message || body.error || "Request failed");
    return body;
  }

  function renderSettingsRows(container, rows) {
    if (!container) return;
    container.innerHTML = rows.length ? rows.join("") : '<p class="settings-empty">Nothing here yet.</p>';
  }

  let importJobsTimer = null;
  let desktopNotificationTimer = null;
  let desktopNotificationSocket = null;
  let desktopNotificationFallbackTimer = null;
  let desktopNotificationCursor = Math.floor(Date.now() / 1000);
  let desktopNotificationsEnabled = false;
  const seenDesktopEvents = new Set();

  function startDesktopNotifications(enabled = true) {
    if (document.body.classList.contains("public-booking-body")) return;
    desktopNotificationsEnabled = Boolean(enabled);
    if (desktopNotificationTimer !== null || desktopNotificationSocket !== null) return;
    const showEvent = (event) => {
      desktopNotificationCursor = Math.max(desktopNotificationCursor, Number(event.timestamp) || 0);
      if (event.event_type === "message.counts") updateMailBadges();
      const id = event.payload?.id || "";
      const key = `${event.topic}:${id}:${event.timestamp}`;
      if (seenDesktopEvents.has(key)) return;
      seenDesktopEvents.add(key);
      if (seenDesktopEvents.size > 256) seenDesktopEvents.delete(seenDesktopEvents.values().next().value);
      if (event.event_type === "message.received") updateMailBadges();
      if (event.event_type === "calendar.reminder") {
        toast("Reminder: " + (event.payload?.title || "Upcoming event"));
        return;
      }
      if (event.event_type !== "message.received" || !desktopNotificationsEnabled || !("Notification" in window) || Notification.permission !== "granted") return;
      const notification = new Notification(event.payload?.sender || "New message", {
        body: event.payload?.subject || "You received a new message.",
        tag: id || key,
      });
      if (id) notification.onclick = () => { window.focus(); pjaxNavigate("/messages/" + encodeURIComponent(id)); };
    };
    const poll = async () => {
      try {
        const response = await fetch(`/api/events?since=${desktopNotificationCursor}`);
        if (!response.ok) return;
        const data = await response.json();
        for (const event of data.events || []) showEvent(event);
      } catch {}
    };
    const startPolling = () => {
      if (desktopNotificationTimer !== null) return;
      poll();
      desktopNotificationTimer = setInterval(poll, 10000);
    };
    if (!("WebSocket" in window) || document.body.dataset.realtime !== "ws") {
      startPolling();
      return;
    }
    const protocol = location.protocol === "https:" ? "wss:" : "ws:";
    try {
      const socket = new WebSocket(`${protocol}//${location.host}/api/realtime/ws`);
      desktopNotificationSocket = socket;
      socket.onopen = () => {
        if (desktopNotificationTimer !== null) {
          clearInterval(desktopNotificationTimer);
          desktopNotificationTimer = null;
        }
        if (desktopNotificationFallbackTimer !== null) {
          clearTimeout(desktopNotificationFallbackTimer);
          desktopNotificationFallbackTimer = null;
        }
      };
      socket.onmessage = (event) => {
        try {
          showEvent(JSON.parse(event.data));
        } catch {}
      };
      socket.onerror = () => socket.close();
      socket.onclose = () => {
        if (desktopNotificationSocket !== socket) return;
        desktopNotificationSocket = null;
        if (desktopNotificationFallbackTimer !== null) {
          clearTimeout(desktopNotificationFallbackTimer);
          desktopNotificationFallbackTimer = null;
        }
        startPolling();
      };
      desktopNotificationFallbackTimer = setTimeout(startPolling, 5000);
    } catch {
      desktopNotificationSocket = null;
      startPolling();
    }
  }

  async function initSettings() {
    const section = location.pathname.split("/").filter(Boolean)[1];
    if (!section || !["account", "inbox", "security", "api-keys", "app-passwords", "rules", "mailboxes", "import", "export"].includes(section)) return;
    if (section !== "import" && importJobsTimer !== null) {
      clearInterval(importJobsTimer);
      importJobsTimer = null;
    }
    if (section === "account") {
      const profile = await settingsJson("/api/settings/profile").catch(() => null);
      const preferences = await settingsJson("/api/settings/preferences").catch(() => null);
      const name = document.getElementById("settings-display-name");
      const recovery = document.getElementById("settings-reset-email");
      const preview = document.getElementById("settings-avatar-preview");
      if (name && profile?.display_name) name.value = profile.display_name;
      if (recovery) recovery.value = profile?.reset_email || "";
      if (preview && profile?.avatar_key) {
        preview.src = "/api/profile/avatar/" + encodeURIComponent(document.body.dataset.userId || "");
        preview.hidden = false;
      }
      const zone = document.getElementById("settings-time-zone");
      if (zone) {
        const zones = typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : ["UTC", "America/Los_Angeles", "America/New_York", "Europe/London", "Europe/Paris", "Asia/Tokyo"];
        const defaultZone = preferences?.time_zone || Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
        if (!zones.includes(defaultZone)) zones.unshift(defaultZone);
        zone.innerHTML = zones.map((value) => `<option value="${esc(value)}">${esc(value.replaceAll("_", " "))}</option>`).join("");
        zone.value = defaultZone;
      }
    } else if (section === "inbox") {
      const prefs = await settingsJson("/api/settings/preferences").catch(() => null);
      if (prefs) {
        for (const [key, id] of [["theme", "settings-theme"], ["density", "settings-density"], ["reading_layout", "settings-layout"], ["remote_content", "settings-remote-content"], ["undo_send_seconds", "settings-undo-send"], ["trash_retention_days", "settings-trash-retention"]]) {
          const input = document.getElementById(id);
          if (input) input.value = String(prefs[key]);
        }
        for (const key of ["conversation_view", "latest_first", "shortcuts_enabled", "notifications_enabled", "track_opens_default"]) {
          const input = document.querySelector(`#settings-preferences-form [name="${key}"]`);
          if (input) input.checked = !!prefs[key];
        }
      }
      await loadAutoReplySettings();
      await loadAliasSettings();
    } else if (section === "security") {
      await loadSessionSettings();
      await loadMfaStatus();
      await loadAppPasswords();
    } else if (section === "api-keys") {
      await loadApiKeys();
    } else if (section === "app-passwords") {
      await loadAppPasswords();
    } else if (section === "rules") {
      await loadInboxRules();
    } else if (section === "mailboxes") {
      document.querySelectorAll("[data-mailbox-avatar]").forEach((img) => {
        img.addEventListener("error", () => {
          img.hidden = true;
          if (img.previousElementSibling) img.previousElementSibling.hidden = false;
        }, { once: true });
        img.addEventListener("load", () => {
          img.hidden = false;
          if (img.previousElementSibling) img.previousElementSibling.hidden = true;
        });
      });
      await loadMailboxSettings();
    } else if (section === "import") {
      await loadImportJobs();
      if (importJobsTimer === null) importJobsTimer = window.setInterval(loadImportJobs, 3000);
    }
  }

  let inboxRules = [];
  function appendRuleRow(kind, values = {}) {
    const container = document.getElementById(`settings-rule-${kind === "condition" ? "conditions" : "actions"}`);
    const template = document.getElementById(`settings-rule-${kind}-template`);
    if (!container || !template) return;
    const row = template.content.firstElementChild.cloneNode(true);
    for (const [name, value] of Object.entries(values)) {
      const field = row.querySelector(`[name="${name}"]`);
      if (field) field.value = value;
    }
    container.appendChild(row);
    container.querySelectorAll("[data-rule-remove]").forEach((button) => {
      button.disabled = container.children.length === 1;
    });
  }
  function resetRuleRows(rule = null) {
    document.getElementById("settings-rule-conditions")?.replaceChildren();
    document.getElementById("settings-rule-actions")?.replaceChildren();
    (rule?.conditions?.length ? rule.conditions : [{ field: "from", op: "contains", value: "" }])
      .forEach((condition) => appendRuleRow("condition", condition));
    (rule?.actions?.length ? rule.actions.map((action) => ({ action: action.kind, action_value: action.value })) : [{ action: "mark_read", action_value: "" }])
      .forEach((action) => appendRuleRow("action", action));
  }
  async function loadInboxRules() {
    const mailbox = document.getElementById("settings-rule-mailbox");
    const container = document.getElementById("settings-rule-list");
    if (!mailbox?.value || !container) return;
    const data = await settingsJson("/api/rules?mailbox_id=" + encodeURIComponent(mailbox.value)).catch(() => null);
    inboxRules = data?.rules || [];
    renderSettingsRows(container, inboxRules.map((rule) =>
      `<div class="settings-list-row" draggable="false" data-rule-row="${esc(rule.id)}"><span class="rule-drag-handle" draggable="true" data-rule-drag="${esc(rule.id)}" title="Drag to reorder">⠿</span><label><input type="checkbox" data-rule-enabled="${esc(rule.id)}" ${rule.enabled ? "checked" : ""}> ${esc(rule.name)}<small>${esc(rule.match_mode)} · ${(rule.conditions || []).map((condition) => `${esc(condition.field)} ${esc(condition.op)} ${esc(condition.value)}`).join(" / ")}</small></label><span><button class="pill-btn" type="button" data-rule-edit="${esc(rule.id)}">Edit</button> <button class="pill-btn" type="button" data-rule-apply="${esc(rule.id)}">Apply existing</button> <button class="pill-btn danger" type="button" data-rule-delete="${esc(rule.id)}">Delete</button></span></div>`
    ));
  }

  let mailboxSettings = null;
  async function loadMailboxSettings() {
    const root = document.getElementById("mailbox-settings-detail");
    if (!root) return;
    const mailboxId = root.dataset.mailboxId;
    mailboxSettings = await settingsJson("/api/settings/mailboxes/" + encodeURIComponent(mailboxId)).catch(() => null);
    if (!mailboxSettings) return;
    const name = document.getElementById("mailbox-display-name");
    const signature = document.getElementById("mailbox-signature");
    if (name) name.value = mailboxSettings.display_name || "";
    if (signature) signature.innerHTML = mailboxSettings.signature || "";
    const canManage = mailboxSettings.permission === "full_access";
    if (!canManage) {
      document.getElementById("mailbox-profile-form").hidden = true;
      document.getElementById("mailbox-alias-form").hidden = true;
      document.querySelector(".signature-toolbar").hidden = true;
      document.getElementById("mailbox-signature-save").hidden = true;
      if (signature) signature.contentEditable = "false";
    }
    const preview = document.getElementById("mailbox-avatar-preview");
    if (preview && mailboxSettings.avatar_key) {
      preview.src = `/api/settings/mailboxes/${encodeURIComponent(mailboxId)}/avatar?v=${Date.now()}`;
      preview.hidden = false;
    }
    const aliases = await settingsJson("/api/settings/aliases?mailbox_id=" + encodeURIComponent(mailboxId)).catch(() => null);
      renderSettingsRows(document.getElementById("mailbox-alias-list"), (aliases?.aliases || []).map((alias) =>
      `<div class="settings-list-row"><span>${esc(alias.address)}<small>${esc(alias.display_name)}</small></span>${canManage ? `<button class="pill-btn danger" type="button" data-mailbox-alias-delete="${esc(alias.id)}">Remove</button>` : ""}</div>`
    ));
    if (mailboxSettings.permission === "full_access") {
      const sharing = await settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}/sharing`).catch(() => null);
      renderSettingsRows(document.getElementById("mailbox-sharing-list"), (sharing?.members || []).map((member) =>
        `<div class="settings-list-row"><span>${esc(member.display_name)}<small>${esc(member.email)} · ${esc(member.permission.replaceAll("_", " "))}</small></span>${member.id === document.body.dataset.userId ? "" : `<button class="pill-btn danger" type="button" data-mailbox-member-remove="${esc(member.id)}">Remove</button>`}</div>`
      ));
    }
  }

  async function loadImportJobs() {
    const container = document.getElementById("settings-import-jobs");
    if (!container) return;
    const data = await settingsJson("/api/import/jobs").catch(() => null);
    renderSettingsRows(container, (data?.jobs || []).map((job) =>
      `<div class="settings-list-row"><span><strong>${esc(job.filename || job.source)}</strong><small>${esc(job.status)} · ${esc(job.imported)} imported · ${esc(job.skipped)} skipped · ${esc(job.failed)} failed</small><progress value="${Math.min(100, Number(job.progress) || 0)}" max="100" aria-label="Import progress"></progress></span><span>${["fetching", "processing", "queued"].includes(job.status) ? `<button class="pill-btn danger" type="button" data-import-cancel="${esc(job.id)}">Cancel</button>` : ["cancelled", "failed", "paused"].includes(job.status) ? `<button class="pill-btn" type="button" data-import-resume="${esc(job.id)}">Resume</button>` : ""}</span></div>`
    ));
  }

  async function loadAutoReplySettings() {
    const select = document.getElementById("settings-mailbox");
    if (!select?.value) return;
    const reply = await settingsJson("/api/settings/auto-reply?mailbox_id=" + encodeURIComponent(select.value)).catch(() => null);
    if (!reply) return;
    const form = document.getElementById("settings-auto-reply-form");
    if (!form) return;
    for (const key of ["enabled", "subject", "body_text", "once_per_days"]) {
      const input = form.elements.namedItem(key);
      if (!input) continue;
      if (input.type === "checkbox") input.checked = !!reply[key];
      else input.value = reply[key] ?? "";
    }
    for (const key of ["starts_at", "ends_at"]) {
      const input = form.elements.namedItem(key);
      if (input) input.value = reply[key] ? new Date(reply[key] * 1000).toISOString().slice(0, 16) : "";
    }
  }

  async function loadAliasSettings() {
    const mailbox = document.getElementById("settings-mailbox")?.value;
    const container = document.getElementById("settings-alias-list");
    if (!mailbox || !container) return;
    const data = await settingsJson("/api/settings/aliases?mailbox_id=" + encodeURIComponent(mailbox)).catch(() => null);
    renderSettingsRows(container, (data?.aliases || []).map((alias) =>
      `<div class="settings-list-row"><span>${esc(alias.address)}<small>${esc(alias.display_name || "")}</small></span><button class="pill-btn danger" type="button" data-delete-alias="${esc(alias.id)}">Remove</button></div>`
    ));
  }

  async function loadApiKeys() {
    const container = document.getElementById("settings-api-key-list");
    const data = await settingsJson("/api/settings/api-keys").catch(() => null);
    renderSettingsRows(container, (data?.keys || []).map((key) =>
      `<div class="settings-list-row"><span>${esc(key.name)}<small>${esc(key.prefix)} · ${(key.scopes || []).map(esc).join(", ")}</small></span><button class="pill-btn danger" type="button" data-revoke-api-key="${esc(key.id)}">Revoke</button></div>`
    ));
  }

  async function loadAppPasswords() {
    const container = document.getElementById("settings-app-password-list");
    const data = await settingsJson("/api/settings/app-passwords").catch(() => null);
    renderSettingsRows(container, (data?.app_passwords || []).map((key) =>
      `<div class="settings-list-row"><span>${esc(key.label)}<small>${esc(key.prefix)} · JMAP</small></span><button class="pill-btn danger" type="button" data-revoke-device-key="${esc(key.id)}">Revoke</button></div>`
    ));
  }

  async function loadSessionSettings() {
    const container = document.getElementById("settings-session-list");
    const data = await settingsJson("/api/settings/sessions").catch(() => null);
    renderSettingsRows(container, (data?.sessions || []).map((session) =>
      `<div class="settings-list-row"><span>${esc(session.device)}${session.is_current ? " <b>This device</b>" : ""}<small>${esc(session.ip || "IP unavailable")} · ${esc(session.user_agent || "")}</small></span>${session.is_current ? "" : `<button class="pill-btn danger" type="button" data-revoke-session="${esc(session.id)}">Revoke</button>`}</div>`
    ));
  }

  async function loadMfaStatus() {
    const data = await settingsJson("/api/mfa/status").catch(() => null);
    const label = document.getElementById("settings-totp-status");
    if (!label || !data) return;
    label.textContent = data.enabled ? "Enabled" : "Not enabled";
    const toggle = (id, show) => { const node = document.getElementById(id); if (node) node.hidden = !show; };
    toggle("settings-totp-enroll", !data.enabled);
    toggle("settings-totp-recovery", data.enabled);
    toggle("settings-totp-disable", data.enabled);
  }

  document.addEventListener("submit", async (event) => {
    const form = event.target;
    if (!(form instanceof HTMLFormElement)) return;
    const setStatus = (id, text) => { const node = document.getElementById(id); if (node) node.textContent = text; };
    if (form.id === "settings-profile-form") {
      event.preventDefault();
      const data = new FormData(form);
      Promise.all([
        settingsJson("/api/settings/profile", { method: "PUT", body: JSON.stringify({ display_name: data.get("display_name"), reset_email: data.get("reset_email") }) }),
        settingsJson("/api/settings/preferences", { method: "PUT", body: JSON.stringify({ time_zone: data.get("time_zone") }) }),
      ]).then(() => setStatus("settings-profile-status", "Saved")).catch((error) => setStatus("settings-profile-status", error.message));
    } else if (form.id === "settings-preferences-form") {
      event.preventDefault();
      const data = new FormData(form);
      const patch = {
        theme: data.get("theme"), density: data.get("density"), reading_layout: data.get("reading_layout"),
        remote_content: data.get("remote_content"), undo_send_seconds: Number(data.get("undo_send_seconds")),
        trash_retention_days: Number(data.get("trash_retention_days")),
      };
      for (const key of ["conversation_view", "latest_first", "shortcuts_enabled", "notifications_enabled", "track_opens_default"]) patch[key] = form.elements.namedItem(key).checked;
      settingsJson("/api/settings/preferences", { method: "PUT", body: JSON.stringify(patch) })
        .then((prefs) => {
          localStorage.setItem("mg_theme", prefs.theme);
          document.body.dataset.shortcuts = prefs.shortcuts_enabled ? "on" : "off";
          if (prefs.notifications_enabled && "Notification" in window && Notification.permission === "default") {
            Notification.requestPermission().then(() => startDesktopNotifications(true));
          } else {
            startDesktopNotifications(Boolean(prefs.notifications_enabled));
          }
          applyTheme();
          setStatus("settings-inbox-status", "Saved");
        }).catch((error) => setStatus("settings-inbox-status", error.message));
    } else if (form.id === "settings-auto-reply-form") {
      event.preventDefault();
      const data = new FormData(form);
      settingsJson("/api/settings/auto-reply", { method: "PUT", body: JSON.stringify({
        mailbox_id: document.getElementById("settings-mailbox")?.value, enabled: data.has("enabled"),
        subject: data.get("subject"), body_text: data.get("body_text"), once_per_days: Number(data.get("once_per_days")),
        starts_at: data.get("starts_at") ? Math.floor(new Date(data.get("starts_at")).getTime() / 1000) : null,
        ends_at: data.get("ends_at") ? Math.floor(new Date(data.get("ends_at")).getTime() / 1000) : null,
      }) }).then(() => setStatus("settings-auto-reply-status", "Saved")).catch((error) => setStatus("settings-auto-reply-status", error.message));
    } else if (form.id === "settings-alias-form") {
      event.preventDefault();
      const data = new FormData(form);
      settingsJson("/api/settings/aliases", { method: "POST", body: JSON.stringify({
        mailbox_id: document.getElementById("settings-mailbox")?.value, address: data.get("address"), display_name: data.get("display_name"),
      }) }).then(() => { form.reset(); loadAliasSettings(); }).catch((error) => toast(error.message));
    } else if (form.id === "settings-api-key-form") {
      event.preventDefault();
      const data = new FormData(form);
      settingsJson("/api/settings/api-keys", { method: "POST", body: JSON.stringify({
        name: data.get("name"), scopes: data.getAll("scope"), mailbox_ids: data.getAll("mailbox_ids"), expires_in_days: data.get("expires_in_days") ? Number(data.get("expires_in_days")) : null,
      }) }).then((key) => {
        document.getElementById("api-key-once").textContent = key.token;
        document.getElementById("api-key-modal")?.classList.add("open");
        form.reset(); loadApiKeys();
      }).catch((error) => setStatus("settings-api-key-status", error.message));
    } else if (form.id === "settings-app-password-form") {
      event.preventDefault();
      settingsJson("/api/settings/app-passwords", { method: "POST", body: JSON.stringify({ label: new FormData(form).get("label") }) })
        .then((key) => {
          document.getElementById("app-password-once").textContent = key.password;
          document.getElementById("app-password-server").textContent = key.server;
          document.getElementById("app-password-username").textContent = key.username;
          document.getElementById("app-password-qr").innerHTML = key.qr_svg;
          document.getElementById("app-password-modal")?.classList.add("open");
          form.reset(); loadAppPasswords();
        }).catch((error) => toast(error.message));
    } else if (form.id === "settings-password-form") {
      event.preventDefault();
      settingsJson("/api/settings/password", { method: "POST", body: JSON.stringify(Object.fromEntries(new FormData(form))) })
        .then(() => { form.reset(); setStatus("settings-password-status", "Password updated; other sessions were signed out."); })
        .catch((error) => setStatus("settings-password-status", error.message));
    } else if (form.id === "settings-rule-form") {
      event.preventDefault();
      const data = new FormData(form);
      const id = data.get("id");
      const payload = {
        mailbox_id: document.getElementById("settings-rule-mailbox")?.value,
        name: data.get("name"),
        enabled: true,
        priority: inboxRules.find((rule) => rule.id === id)?.priority ?? (inboxRules.length + 1) * 10,
        match_mode: data.get("match_mode"),
        conditions: [...form.querySelectorAll("[data-rule-condition-row]")].map((row) => ({
          field: row.querySelector('[name="field"]').value,
          op: row.querySelector('[name="op"]').value,
          value: row.querySelector('[name="value"]').value,
        })),
        actions: [...form.querySelectorAll("[data-rule-action-row]")].map((row) => ({
          kind: row.querySelector('[name="action"]').value,
          value: row.querySelector('[name="action_value"]').value,
        })),
      };
      settingsJson(id ? "/api/rules/" + encodeURIComponent(id) : "/api/rules", {
        method: id ? "PUT" : "POST", body: JSON.stringify(payload),
      }).then(() => {
        document.getElementById("settings-rule-modal")?.classList.remove("open");
        loadInboxRules();
      }).catch((error) => toast(error.message));
    } else if (form.id === "mailbox-profile-form") {
      event.preventDefault();
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}`, {
        method: "PUT",
        body: JSON.stringify({
          display_name: new FormData(form).get("display_name"),
          signature: document.getElementById("mailbox-signature")?.innerHTML || "",
        }),
      }).then(() => setStatus("mailbox-profile-status", "Mailbox identity saved.")).catch((error) => setStatus("mailbox-profile-status", error.message));
    } else if (form.id === "mailbox-alias-form") {
      event.preventDefault();
      const data = new FormData(form);
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      settingsJson("/api/settings/aliases", {
        method: "POST",
        body: JSON.stringify({ mailbox_id: mailboxId, address: data.get("address"), display_name: data.get("display_name") }),
      }).then(() => { form.reset(); loadMailboxSettings(); }).catch((error) => toast(error.message));
    } else if (form.id === "mailbox-share-form") {
      event.preventDefault();
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}/sharing`, {
        method: "POST", body: JSON.stringify(Object.fromEntries(new FormData(form))),
      }).then(() => { form.reset(); loadMailboxSettings(); }).catch((error) => toast(error.message));
    } else if (form.id === "settings-import-form") {
      event.preventDefault();
      const data = new FormData(form);
      const files = Array.from(form.elements.namedItem("file").files || []);
      if (!files.length) return;
      const source = data.get("source");
      const selected = source === "eml" ? files : files.slice(0, 1);
      try {
        for (const file of selected) {
          const headers = {
            "X-Mailbox-Id": data.get("mailbox_id"),
            "X-Import-Source": source,
            "X-Import-Filename": file.name,
            "Content-Type": file.type || "application/octet-stream",
          };
          const response = await fetch("/api/import/messages", { method: "POST", headers, body: file });
          if (!response.ok) {
            const body = await response.json();
            throw new Error(body.message || body.error);
          }
        }
        form.reset(); setStatus("settings-import-status", "Import job(s) queued."); loadImportJobs();
      } catch (error) {
        setStatus("settings-import-status", error.message);
      }
    } else if (form.id === "settings-imap-form") {
      event.preventDefault();
      const input = Object.fromEntries(new FormData(form));
      input.tls = form.elements.namedItem("tls").checked;
      settingsJson("/api/import/imap", { method: "POST", body: JSON.stringify(input) })
        .then(() => { setStatus("settings-imap-status", "IMAP import started."); loadImportJobs(); })
        .catch((error) => setStatus("settings-imap-status", error.message));
    } else if (form.id === "totp-confirm-form") {
      event.preventDefault();
      settingsJson("/api/mfa/totp/verify", { method: "POST", body: JSON.stringify({ code: new FormData(form).get("code") }) })
        .then(() => { document.getElementById("totp-modal")?.classList.remove("open"); loadMfaStatus(); })
        .catch((error) => toast(error.message));
    }
  });

  document.addEventListener("change", (event) => {
    if (event.target.id === "settings-mailbox") { loadAutoReplySettings(); loadAliasSettings(); }
    if (event.target.id === "settings-rule-mailbox") loadInboxRules();
    if (event.target.id === "mailbox-avatar") {
      const file = event.target.files?.[0];
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      if (file && mailboxId) fetch(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}/avatar`, {
        method: "POST", headers: { "Content-Type": file.type }, body: file,
      }).then((response) => response.ok ? response.json() : response.json().then((body) => Promise.reject(new Error(body.message || body.error))))
        .then(() => loadMailboxSettings()).catch((error) => toast(error.message));
    }
    if (event.target.dataset.ruleEnabled) {
      const rule = inboxRules.find((item) => item.id === event.target.dataset.ruleEnabled);
      if (rule) settingsJson("/api/rules/" + encodeURIComponent(rule.id), {
        method: "PUT",
        body: JSON.stringify({ ...rule, enabled: event.target.checked }),
      }).then(loadInboxRules).catch((error) => toast(error.message));
    }
    if (event.target.id === "settings-avatar") {
      const file = event.target.files?.[0];
      if (!file) return;
      fetch("/api/profile/avatar", { method: "POST", headers: { "Content-Type": file.type }, body: file })
        .then((response) => response.ok ? response.json() : response.json().then((body) => Promise.reject(new Error(body.message || body.error))))
        .then(() => {
          const preview = document.getElementById("settings-avatar-preview");
          if (preview) { preview.src = "/api/profile/avatar/" + encodeURIComponent(document.body.dataset.userId || "") + "?v=" + Date.now(); preview.hidden = false; }
        }).catch((error) => toast(error.message));
    }
  });

  document.addEventListener("click", async (event) => {
    const target = event.target.closest("button");
    if (!target) return;
    if (target.dataset.closeModal) document.getElementById(target.dataset.closeModal)?.classList.remove("open");
    if (target.dataset.ruleAdd) appendRuleRow(target.dataset.ruleAdd);
    if (target.dataset.ruleRemove) {
      const kind = target.dataset.ruleRemove;
      const container = document.getElementById(`settings-rule-${kind === "condition" ? "conditions" : "actions"}`);
      if (container?.children.length > 1) {
        target.closest(".settings-rule-row")?.remove();
        container.querySelector("[data-rule-remove]")?.toggleAttribute("disabled", container.children.length === 1);
      }
    }
    if (target.id === "settings-avatar-remove") settingsJson("/api/profile/avatar", { method: "DELETE" }).then(() => {
      const preview = document.getElementById("settings-avatar-preview");
      if (preview) preview.hidden = true;
    }).catch((error) => toast(error.message));
    if (target.id === "settings-rule-create") {
      const form = document.getElementById("settings-rule-form");
      form?.reset();
      if (form) form.elements.namedItem("id").value = "";
      resetRuleRows();
      document.getElementById("settings-rule-title").textContent = "Create rule";
      document.getElementById("settings-rule-modal")?.classList.add("open");
    }
    if (target.dataset.ruleEdit) {
      const rule = inboxRules.find((item) => item.id === target.dataset.ruleEdit);
      const form = document.getElementById("settings-rule-form");
      if (!rule || !form) return;
      form.elements.namedItem("id").value = rule.id;
      form.elements.namedItem("name").value = rule.name;
      form.elements.namedItem("match_mode").value = rule.match_mode;
      resetRuleRows(rule);
      document.getElementById("settings-rule-title").textContent = "Edit rule";
      document.getElementById("settings-rule-modal")?.classList.add("open");
    }
    if (target.dataset.ruleDelete) settingsJson("/api/rules/" + encodeURIComponent(target.dataset.ruleDelete), { method: "DELETE" }).then(loadInboxRules).catch((error) => toast(error.message));
    if (target.dataset.ruleApply) settingsJson("/api/rules/" + encodeURIComponent(target.dataset.ruleApply) + "/apply", {
      method: "POST", body: JSON.stringify({ mailbox_id: document.getElementById("settings-rule-mailbox")?.value }),
    }).then((data) => { toast(`Applied to ${data.applied} messages`); }).catch((error) => toast(error.message));
    if (target.id === "mailbox-signature-save") {
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}`, {
        method: "PUT",
        body: JSON.stringify({
          display_name: document.getElementById("mailbox-display-name")?.value,
          signature: document.getElementById("mailbox-signature")?.innerHTML || "",
        }),
      }).then((data) => {
        document.getElementById("mailbox-signature").innerHTML = data.signature;
        setStatus("mailbox-signature-status", "Signature saved.");
      }).catch((error) => setStatus("mailbox-signature-status", error.message));
    }
    if (target.dataset.signatureCommand) {
      const command = target.dataset.signatureCommand;
      document.getElementById("mailbox-signature")?.focus();
      if (command === "createLink") {
        const url = await appDialog({ title: "Insert link", message: "Enter a URL.", input: { value: "", placeholder: "https://example.com", type: "url" }, confirmLabel: "Insert" });
        if (url && /^https?:\/\//i.test(url)) document.execCommand(command, false, url);
      } else {
        document.execCommand(command);
      }
    }
    if (target.id === "mailbox-avatar-remove") {
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}/avatar`, { method: "DELETE" })
        .then(() => { const img = document.getElementById("mailbox-avatar-preview"); if (img) img.hidden = true; })
        .catch((error) => toast(error.message));
    }
    if (target.dataset.mailboxAliasDelete) settingsJson("/api/settings/aliases/" + encodeURIComponent(target.dataset.mailboxAliasDelete), { method: "DELETE" })
      .then(loadMailboxSettings).catch((error) => toast(error.message));
    if (target.dataset.mailboxMemberRemove) {
      const mailboxId = document.getElementById("mailbox-settings-detail")?.dataset.mailboxId;
      settingsJson(`/api/settings/mailboxes/${encodeURIComponent(mailboxId)}/sharing/${encodeURIComponent(target.dataset.mailboxMemberRemove)}`, { method: "DELETE" })
        .then(loadMailboxSettings).catch((error) => toast(error.message));
    }
    if (target.dataset.importCancel) settingsJson(`/api/import/jobs/${encodeURIComponent(target.dataset.importCancel)}/cancel`, { method: "POST" })
      .then(loadImportJobs).catch((error) => toast(error.message));
    if (target.dataset.importResume) settingsJson(`/api/import/jobs/${encodeURIComponent(target.dataset.importResume)}/resume`, { method: "POST" })
      .then(loadImportJobs).catch((error) => toast(error.message));
    if (target.id === "settings-imap-folders") {
      const form = document.getElementById("settings-imap-form");
      const input = Object.fromEntries(new FormData(form));
      input.tls = form.elements.namedItem("tls").checked;
      settingsJson("/api/import/imap/folders", { method: "POST", body: JSON.stringify(input) })
        .then((data) => {
          const select = form.elements.namedItem("folder");
          select.innerHTML = (data.folders || []).map((folder) => `<option value="${esc(folder)}">${esc(folder)}</option>`).join("");
        }).catch((error) => setStatus("settings-imap-status", error.message));
    }
    if (target.id === "settings-totp-enroll") settingsJson("/api/mfa/totp/enroll", { method: "POST", body: "{}" }).then((data) => {
      document.getElementById("totp-qr").innerHTML = data.qr_svg;
      document.getElementById("totp-secret").textContent = data.secret_b32;
      document.getElementById("totp-recovery-codes").textContent = (data.recovery_codes || []).join(" · ");
      document.getElementById("totp-modal")?.classList.add("open");
    }).catch((error) => toast(error.message));
    if (target.id === "settings-totp-disable") {
      const code = await appDialog({
        title: "Disable MFA",
        message: "Enter your authenticator or recovery code to disable MFA.",
        input: { value: "", placeholder: "Authenticator or recovery code" },
        confirmLabel: "Disable MFA",
        danger: true,
      });
      if (code) settingsJson("/api/mfa/totp/disable", { method: "POST", body: JSON.stringify({ code }) }).then(loadMfaStatus).catch((error) => toast(error.message));
    }
    if (target.id === "settings-totp-recovery") {
      const code = await appDialog({
        title: "Generate recovery codes",
        message: "Enter your authenticator or recovery code.",
        input: { value: "", placeholder: "Authenticator or recovery code" },
        confirmLabel: "Continue",
      });
      if (code) settingsJson("/api/mfa/totp/recovery-codes", { method: "POST", body: JSON.stringify({ code }) }).then((data) => {
        document.getElementById("recovery-codes").textContent = data.recovery_codes.join(" · ");
        document.getElementById("recovery-modal")?.classList.add("open");
      }).catch((error) => toast(error.message));
    }
    if (target.id === "settings-revoke-sessions") settingsJson("/api/settings/sessions/revoke-others", { method: "DELETE" }).then(loadSessionSettings).catch((error) => toast(error.message));
    if (target.id === "settings-passkey-add") {
      if (!navigator.credentials?.create) return toast("Passkeys are unavailable in this browser");
      (async () => {
        const challenge = await settingsJson("/api/passkeys/challenge", { method: "POST", body: "{}" });
        const credential = await navigator.credentials.create({ publicKey: {
          challenge: new TextEncoder().encode(challenge.challenge), rp: { name: "WASI Mailer", id: location.hostname },
          user: { id: new TextEncoder().encode(document.body.dataset.userId || "user"), name: document.body.dataset.userEmail || "user", displayName: document.body.dataset.userName || "User" },
          pubKeyCredParams: [{ type: "public-key", alg: -7 }, { type: "public-key", alg: -257 }],
          authenticatorSelection: { residentKey: "preferred", userVerification: "required" },
          timeout: 60000, attestation: "none",
        } });
        const publicKey = credential.response.getPublicKey?.();
        if (!publicKey) throw new Error("This browser cannot export the passkey public key.");
        const label = await appDialog({
          title: "Name this passkey",
          message: "Choose a recognizable name for this passkey.",
          input: { value: "", placeholder: "Passkey name" },
          confirmLabel: "Save",
        });
        await settingsJson("/api/passkeys/register", { method: "POST", body: JSON.stringify({
          challenge: challenge.challenge, credential_id: encodeWebAuthn(credential.rawId), label: label || "Passkey", public_key_cose: encodeWebAuthn(publicKey),
        }) });
        location.reload();
      })().catch((error) => toast(error.message));
    }
    if (target.dataset.deletePasskey) settingsJson("/api/passkeys/" + encodeURIComponent(target.dataset.deletePasskey), { method: "DELETE" }).then(() => location.reload()).catch((error) => toast(error.message));
    if (target.dataset.renamePasskey) {
      const label = await appDialog({
        title: "Rename passkey",
        message: "Choose a name for this passkey.",
        input: { value: "", placeholder: "Passkey name" },
        confirmLabel: "Save",
      });
      if (label) settingsJson("/api/passkeys/" + encodeURIComponent(target.dataset.renamePasskey), { method: "PUT", body: JSON.stringify({ label }) }).then(() => location.reload()).catch((error) => toast(error.message));
    }
    const deletes = [
      ["revokeApiKey", "/api/settings/api-keys/", loadApiKeys],
      ["revokeDeviceKey", "/api/settings/app-passwords/", loadAppPasswords],
      ["revokeSession", "/api/settings/sessions/", loadSessionSettings],
      ["deleteAlias", "/api/settings/aliases/", loadAliasSettings],
    ];
    for (const [key, endpoint, refresh] of deletes) {
      if (target.dataset[key]) settingsJson(endpoint + encodeURIComponent(target.dataset[key]), { method: "DELETE" }).then(refresh).catch((error) => toast(error.message));
    }
    if (target.id === "api-key-copy") navigator.clipboard?.writeText(document.getElementById("api-key-once")?.textContent || "").then(() => toast("Copied"));
    if (target.id === "app-password-copy") navigator.clipboard?.writeText(document.getElementById("app-password-once")?.textContent || "").then(() => toast("Copied"));
    if (target.id === "recovery-copy") navigator.clipboard?.writeText(document.getElementById("recovery-codes")?.textContent || "").then(() => toast("Copied"));
  });

  const exportMailbox = document.getElementById("settings-export-mailbox");
  const exportLink = document.getElementById("settings-export-mbox");
  if (exportMailbox && exportLink) exportMailbox.addEventListener("change", () => {
    exportLink.href = `/api/export/messages?format=mbox&mailbox_id=${encodeURIComponent(exportMailbox.value)}`;
  });

  let draggedRuleId = null;
  document.addEventListener("dragstart", (event) => {
    if (!event.target.dataset.ruleDrag) return;
    draggedRuleId = event.target.dataset.ruleDrag;
    event.dataTransfer.effectAllowed = "move";
  });
  document.addEventListener("dragover", (event) => {
    if (event.target.closest("[data-rule-row]")) event.preventDefault();
  });
  document.addEventListener("drop", (event) => {
    const row = event.target.closest("[data-rule-row]");
    if (!row || !draggedRuleId) return;
    event.preventDefault();
    const ids = inboxRules.map((rule) => rule.id);
    const from = ids.indexOf(draggedRuleId);
    const to = ids.indexOf(row.dataset.ruleRow);
    if (from < 0 || to < 0 || from === to) return;
    ids.splice(to, 0, ids.splice(from, 1)[0]);
    settingsJson("/api/rules/reorder", {
      method: "POST",
      body: JSON.stringify({ mailbox_id: document.getElementById("settings-rule-mailbox")?.value, ids }),
    }).then(loadInboxRules).catch((error) => toast(error.message));
    draggedRuleId = null;
  });

  let mailCountsStore = null;
  let mailCountsRequest = 0;

  function renderMailBadges() {
    if (!mailCountsStore) return;
    document.querySelectorAll("[data-view-count]").forEach((badge) => {
      const value = mailCountsStore[badge.dataset.viewCount];
      badge.textContent = value > 0 ? String(value) : "";
    });
    document.querySelectorAll("[data-folder-count]").forEach((badge) => {
      const value = mailCountsStore.folders?.[badge.dataset.folderCount] || 0;
      badge.textContent = value > 0 ? String(value) : "";
    });
  }

  function isConversationThreadList() {
    return Boolean(document.querySelector('.msg-list[data-conversation-view="1"]'));
  }

  async function updateMailBadges() {
    const requestId = ++mailCountsRequest;
    const mailboxId = document.body.dataset.mailboxId;
    const query = mailboxId ? "?mailbox_id=" + encodeURIComponent(mailboxId) : "";
    try {
      const response = await fetch("/api/messages/counts" + query, { cache: "no-store" });
      if (!response.ok) return;
      const counts = await response.json();
      if (requestId !== mailCountsRequest) return;
      mailCountsStore = counts;
      renderMailBadges();
      window.dispatchEvent(new CustomEvent("mail:counts-updated", { detail: mailCountsStore }));
    } catch {
      return;
    }
  }

  const countsAwareFetch = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const url = typeof input === "string" ? input : input.url || input.href;
    const method = (init?.method || (typeof Request !== "undefined" && input instanceof Request ? input.method : "GET")).toUpperCase();
    const response = await countsAwareFetch(input, init);
    if (response.ok && method !== "GET") {
      try {
        const path = new URL(url, location.href).pathname;
        if (path === "/api/messages" || path.startsWith("/api/messages/")) void updateMailBadges();
      } catch {}
    }
    return response;
  };

  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") void updateMailBadges();
  });

  /* Global Delegated Event Listeners */
  document.addEventListener("click", async (e) => {
    if (e.target.closest("[data-close-crm-inspector]")) {
      document.body.classList.remove("crm-inspector-open");
      return;
    }

    // Theme chips
    const themeBtn = e.target.closest("[data-set-theme]");
    if (themeBtn) {
      applyTheme(themeBtn.dataset.setTheme);
      return;
    }

    // Dismiss floating sidebar helper (handles both mobile drawer and tablet floating overlay)
    function dismissFloatingSidebar() {
      const wasFloating =
        document.body.classList.contains("drawer-open") ||
        document.body.classList.contains("sidebar-expanded-tablet");
      if (!wasFloating) return false;
      document.body.classList.remove("drawer-open", "sidebar-expanded-tablet");
      if (window.innerWidth > 767 && window.innerWidth <= 1099) {
        document.body.classList.add("sidebar-mini");
        userSidebarPref = "1";
      }
      const toggleBtn = document.querySelector("[data-sidebar-toggle]");
      if (toggleBtn) toggleBtn.setAttribute("aria-expanded", "false");
      return true;
    }

    // Sidebar toggle (Mobile: drawer; Tablet: floating overlay vs mini rail; Desktop: full vs mini)
    if (e.target.closest("[data-sidebar-toggle]")) {
      const w = window.innerWidth;
      const toggleBtn = e.target.closest("[data-sidebar-toggle]");
      if (w <= 767) {
        const isOpen = document.body.classList.toggle("drawer-open");
        toggleBtn.setAttribute("aria-expanded", String(isOpen));
      } else if (w <= 1099) {
        const isNowMini = document.body.classList.toggle("sidebar-mini");
        document.body.classList.toggle("sidebar-expanded-tablet", !isNowMini);
        userSidebarPref = isNowMini ? "1" : "expanded-tablet";
        toggleBtn.setAttribute("aria-expanded", String(!isNowMini));
      } else {
        const isNowMini = document.body.classList.toggle("sidebar-mini");
        userSidebarPref = isNowMini ? "1" : "0";
        localStorage.setItem("mg_sidebar_mini", userSidebarPref);
        toggleBtn.setAttribute("aria-expanded", String(!isNowMini));
      }
      return;
    }

    // Click backdrop or anywhere outside floating sidebar -> dismiss cleanly
    if (e.target.id === "drawer-backdrop") {
      e.preventDefault();
      e.stopPropagation();
      dismissFloatingSidebar();
      return;
    }
    if (
      (document.body.classList.contains("drawer-open") ||
        document.body.classList.contains("sidebar-expanded-tablet")) &&
      !e.target.closest(".sidebar")
    ) {
      e.preventDefault();
      e.stopPropagation();
      dismissFloatingSidebar();
      return;
    }

    // Auto-dismiss floating sidebar when clicking any navigation link inside it
    if (
      (document.body.classList.contains("drawer-open") ||
        document.body.classList.contains("sidebar-expanded-tablet")) &&
      e.target.closest(".sidebar a, .sidebar button")
    ) {
      dismissFloatingSidebar();
    }
    if (e.target.id === "ai-backdrop") {
      document.body.classList.remove("ai-open", "ai-expanded");
      return;
    }
    if (e.target.closest("#reader-back-btn")) {
      document.body.classList.remove("reader-open");
      return;
    }

    const unsubscribeButton = e.target.closest("[data-unsubscribe-msg]");
    if (unsubscribeButton) {
      e.preventDefault();
      const id = unsubscribeButton.dataset.unsubscribeMsg;
      settingsJson(`/api/messages/${encodeURIComponent(id)}/unsubscribe`, { method: "POST", body: "{}" })
        .then((result) => {
          if (result.mailto) window.location.href = result.mailto;
          else toast("Unsubscribed");
        })
        .catch((error) => toast(error.message || "Could not unsubscribe"));
      return;
    }
    const blockSenderButton = e.target.closest("[data-block-sender-msg]");
    if (blockSenderButton) {
      e.preventDefault();
      settingsJson(`/api/messages/${encodeURIComponent(blockSenderButton.dataset.blockSenderMsg)}/block-sender`, {
        method: "POST",
        body: "{}",
      })
        .then(() => {
          toast("Sender blocked");
          window.location.reload();
        })
        .catch((error) => toast(error.message || "Could not block sender"));
      return;
    }
    const unblockContactButton = e.target.closest("[data-contact-unblock]");
    if (unblockContactButton) {
      e.preventDefault();
      settingsJson(`/api/contacts/${encodeURIComponent(unblockContactButton.dataset.contactUnblock)}/block`, {
        method: "PUT",
        body: JSON.stringify({ blocked: false }),
      })
        .then(() => {
          toast("Sender unblocked");
          window.location.reload();
        })
        .catch((error) => toast(error.message || "Could not unblock sender"));
      return;
    }

    // User avatar popover
    const userBtn = e.target.closest("#user-menu-btn");
    const userPop = document.getElementById("user-menu-popover");
    if (userBtn && userPop) {
      e.stopPropagation();
      userPop.classList.toggle("open");
      return;
    }
    if (userPop && !e.target.closest("#user-menu-popover")) {
      userPop.classList.remove("open");
    }

    // Inbox filter popover
    const fltBtn = e.target.closest("#inbox-filter-btn");
    const fltPop = document.getElementById("inbox-filter-popover");
    if (fltBtn && fltPop) {
      e.stopPropagation();
      fltPop.classList.toggle("open");
      return;
    }
    const fltOpt = e.target.closest("[data-inbox-filter]");
    if (fltOpt) {
      applyInboxFilter(fltOpt.dataset.inboxFilter);
      if (fltPop) fltPop.classList.remove("open");
      return;
    }
    if (fltPop && !e.target.closest("#inbox-filter-popover")) {
      fltPop.classList.remove("open");
    }

    // AI Assistant controls
    if (e.target.closest("#ai-toggle-btn")) {
      document.body.classList.toggle("ai-open");
      if (!document.body.classList.contains("ai-open")) document.body.classList.remove("ai-expanded");
      return;
    }
    const aiMessageButton = e.target.closest("#ai-open-for-msg, #reader-ask-ai");
    if (aiMessageButton) {
      const b = aiMessageButton;
      setAiContext(b.dataset.msgId, b.dataset.msgSubject);
      document.body.classList.add("ai-open");
      return;
    }
    if (e.target.closest("#ai-expand-btn")) {
      document.body.classList.toggle("ai-expanded");
      return;
    }
    if (e.target.closest("#ai-close-btn")) {
      document.body.classList.remove("ai-open", "ai-expanded");
      return;
    }
    if (e.target.closest("#ai-ctx-clear")) {
      setAiContext(null, null);
      return;
    }
    const aiCard = e.target.closest("[data-ai-prompt]");
    if (aiCard) {
      sendAiPrompt(aiCard.dataset.aiPrompt);
      return;
    }

    // Palette & Search modal triggers
    if (e.target.closest("[data-open-palette]")) {
      if (userPop) userPop.classList.remove("open");
      openPalette();
      return;
    }
    if (e.target.closest("[data-open-shortcuts]")) {
      if (userPop) userPop.classList.remove("open");
      openShortcuts();
      return;
    }
    if (e.target.closest("[data-open-search-local]")) {
      openSearchModal(false);
      return;
    }
    if (e.target.closest("#search-scope-toggle")) {
      openSearchModal(!searchGlobal);
      return;
    }

    // Generic modals
    const openM = e.target.closest("[data-open-modal]");
    if (openM) {
      document.getElementById(openM.dataset.openModal)?.classList.add("open");
      return;
    }
    const closeM = e.target.closest("[data-close-modal]");
    if (closeM) {
      document.getElementById(closeM.dataset.closeModal)?.classList.remove("open");
      return;
    }
    if (e.target.classList.contains("modal-backdrop")) {
      e.target.classList.remove("open");
      return;
    }
    if (e.target.closest("#lightbox-close")) {
      document.getElementById("lightbox")?.classList.remove("open");
      return;
    }

    // Preview lightbox
    const prevBtn = e.target.closest("[data-preview-url]");
    if (prevBtn) {
      openLightbox(prevBtn.dataset.previewUrl, prevBtn.dataset.previewName, prevBtn.dataset.previewMime);
      return;
    }

    // Reload images / trust sender
    const relImg = e.target.closest("[data-reload-images]");
    if (relImg) {
      loadMessageIntoReader(relImg.dataset.reloadImages, true);
      return;
    }
    const trustBtn = e.target.closest("[data-trust-sender]");
    if (trustBtn) {
      toast("Trusted images from " + trustBtn.dataset.trustSender);
      const id = aiContext.id;
      if (id) loadMessageIntoReader(id, true);
      return;
    }

    const snoozeCustom = e.target.closest("[data-snooze-custom]");
    if (snoozeCustom) {
      const menu = snoozeCustom.closest(".snooze-menu");
      if (!menu) return;
      const now = new Date();
      const tomorrowMorning = new Date(now);
      tomorrowMorning.setDate(tomorrowMorning.getDate() + 1);
      tomorrowMorning.setHours(8, 0, 0, 0);
      menu.innerHTML =
        '<label class="snooze-custom-label" for="snooze-custom-until">Pick date and time</label>' +
        '<input class="input snooze-custom-input" id="snooze-custom-until" type="datetime-local" min="' +
        esc(localDateTimeValue(now)) + '" value="' + esc(localDateTimeValue(tomorrowMorning)) + '">' +
        '<button type="button" class="snooze-custom-submit" data-snooze-submit>Snooze</button>';
      menu.querySelector("input")?.focus();
      positionSnoozeMenu(menu);
      return;
    }
    const snoozeSubmit = e.target.closest("[data-snooze-submit]");
    if (snoozeSubmit) {
      const input = snoozeSubmit.closest(".snooze-menu")?.querySelector("input[type=datetime-local]");
      const parsed = input?.value ? new Date(input.value).getTime() : NaN;
      if (!Number.isFinite(parsed) || parsed <= Date.now()) {
        toast("Choose a future date and time");
        return;
      }
      await submitSnooze(Math.floor(parsed / 1000));
      return;
    }
    const snoozePreset = e.target.closest("[data-snooze-seconds]");
    if (snoozePreset) {
      await submitSnooze(Math.floor(Date.now() / 1000) + Number(snoozePreset.dataset.snoozeSeconds));
      return;
    }

    const folderOptions = e.target.closest("[data-folder-options]");
    if (folderOptions) {
      const row = folderOptions.closest("[data-folder-id]");
      const name = row?.querySelector(".nav-label")?.textContent || "";
      const nextName = await appDialog({
        title: "Rename folder",
        message: "Leave the name blank to delete this folder.",
        input: { value: name, placeholder: "Folder name" },
        confirmLabel: "Continue",
      });
      if (nextName === null) return;
      const id = folderOptions.dataset.folderOptions;
      if (!nextName.trim()) {
        if (!await appDialog({
          title: "Delete folder?",
          message: "Its messages will move to Inbox.",
          confirmLabel: "Delete folder",
          danger: true,
        })) return;
        const response = await fetch("/api/folders/" + encodeURIComponent(id), { method: "DELETE" });
        if (response.ok) pjaxNavigate("/inbox");
        else toast("Unable to delete folder");
        return;
      }
      const color = await appDialog({
        title: "Folder color",
        message: "Enter a hexadecimal color.",
        input: { value: row?.querySelector(".folder-dot")?.style.getPropertyValue("--folder-color") || "#94a3b8", placeholder: "#94a3b8" },
        confirmLabel: "Save",
      });
      if (color === null) return;
      const response = await fetch("/api/folders/" + encodeURIComponent(id), {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ name: nextName, color }),
      });
      if (response.ok) {
        const updated = await response.json();
        pjaxNavigate("/folders/" + encodeURIComponent(updated.slug) + "?mailbox_id=" + encodeURIComponent(updated.mailbox_id));
      } else toast("Unable to update folder");
      return;
    }

    const overflowToggle = e.target.closest("[data-reader-overflow]");
    if (overflowToggle) {
      overflowToggle.closest(".reader-overflow")?.classList.toggle("open");
      return;
    }
    const originalButton = e.target.closest("[data-original-id]");
    if (originalButton) {
      const modal = document.getElementById("original-message-modal");
      const content = document.getElementById("original-message-content");
      if (modal && content) {
        modal.classList.add("open");
        content.textContent = "Loading original message…";
        const response = await fetch("/api/messages/" + encodeURIComponent(originalButton.dataset.originalId) + "/original");
        content.textContent = response.ok ? await response.text() : "Unable to load the original message.";
      }
      originalButton.closest(".reader-overflow")?.classList.remove("open");
      return;
    }
    const authButton = e.target.closest("[data-auth-id]");
    if (authButton) {
      const response = await fetch("/api/messages/" + encodeURIComponent(authButton.dataset.authId) + "/authentication");
      if (!response.ok) { toast("Unable to load authentication details"); return; }
      const auth = await response.json();
      let popover = document.getElementById("authentication-popover");
      if (!popover) {
        popover = document.createElement("div");
        popover.id = "authentication-popover";
        popover.className = "authentication-popover";
        document.body.append(popover);
      }
      popover.innerHTML = ["spf", "dkim", "dmarc"].map((name) =>
        '<span class="auth-chip auth-' + esc(auth[name] || "none") + '">' +
        esc(name.toUpperCase()) + " " + esc(auth[name] || "none") + "</span>"
      ).join("");
      popover.classList.add("open");
      authButton.closest(".reader-overflow")?.classList.remove("open");
      return;
    }
    const readerNav = e.target.closest("[data-reader-nav]");
    if (readerNav) {
      const query = new URLSearchParams({
        id: readerNav.dataset.messageId,
        view: readerNav.dataset.view,
        mailbox_id: document.body.dataset.mailboxId || "",
      });
      const response = await fetch("/api/messages/navigation?" + query.toString());
      if (!response.ok) { toast("No message in that direction"); return; }
      const navigation = await response.json();
      const id = readerNav.dataset.readerNav === "previous" ? navigation.previous_id : navigation.next_id;
      if (id) pjaxNavigate("/messages/" + encodeURIComponent(id));
      return;
    }

    const emptyView = e.target.closest("[data-empty-view]");
    if (emptyView) {
      const view = emptyView.dataset.emptyView;
      if (!await appDialog({
        title: "Empty " + view + "?",
        message: "Permanently delete all messages in " + view + "?",
        confirmLabel: "Delete forever",
        danger: true,
      })) return;
      const response = await fetch("/api/messages/empty", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          view,
          mailbox_id: document.body.dataset.mailboxId || null,
        }),
      });
      if (response.ok) {
        const result = await response.json();
        toast("Deleted " + result.deleted + " message(s)");
        pjaxNavigate(window.location.pathname + window.location.search, false);
      } else toast("Unable to empty " + view);
      return;
    }

    // Live reader message open (Desktop: split pane; Tablet & Mobile: single-pane switch to reader)
    const liveLink = e.target.closest("[data-live-msg]");
    if (liveLink && document.getElementById("live-reader")) {
      e.preventDefault();
      if (window.innerWidth <= 1099) {
        document.body.classList.add("reader-open");
      }
      loadMessageIntoReader(liveLink.dataset.liveMsg, false);
      return;
    }

    // Row star toggle
    const starBtn = e.target.closest("[data-star-btn]");
    if (starBtn) {
      const id = starBtn.dataset.starBtn;
      const next = starBtn.dataset.starred !== "1";
      await fetch("/api/messages/" + encodeURIComponent(id) + "/star", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ is_starred: next }),
      });
      starBtn.dataset.starred = next ? "1" : "0";
      starBtn.classList.toggle("starred", next);
      starBtn.innerHTML = next ? ICO.starFilled : ICO.star;
      starBtn.title = next ? "Unstar" : "Star";
      starBtn.setAttribute("aria-label", next ? "Unstar message" : "Star message");
      const row = starBtn.closest(".msg-row");
      if (row) row.dataset.starred = next ? "1" : "0";
      return;
    }

    // Row hover actions & reader actions
    const rowAct = e.target.closest("[data-row-act]");
    if (rowAct) {
      const act = rowAct.dataset.rowAct;
      const id = rowAct.dataset.rowId;
      if (act === "snooze") {
        openSnoozeMenu(rowAct, [id]);
      } else if (["archive", "trash", "spam", "not_spam", "inbox", "unsnooze", "delete_forever"].includes(act)) {
        if (act === "delete_forever" &&
            !await appDialog({ title: "Delete forever?", message: "This message will be permanently deleted.", confirmLabel: "Delete forever", danger: true })) return;
        await fetch("/api/messages/bulk", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ ids: [id], action: act }),
        });
        rowAct.closest(".msg-row")?.remove();
        toast(act === "archive" ? "Archived" : act === "spam" ? "Moved to Spam" : "Updated message");
      } else {
        const readPayload = { is_read: act === "read" };
        if (isConversationThreadList()) readPayload.thread = true;
        await fetch("/api/messages/" + encodeURIComponent(id) + "/read", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(readPayload),
        });
        pjaxNavigate(window.location.pathname + window.location.search, false);
      }
      return;
    }

    const msgAct = e.target.closest("[data-msg-action]");
    if (msgAct) {
      const act = msgAct.dataset.msgAction;
      const id = msgAct.dataset.msgId;
      if (act === "snooze") {
        openSnoozeMenu(msgAct, [id]);
      } else if (["archive", "trash", "spam", "not_spam", "inbox", "unsnooze", "delete_forever"].includes(act)) {
        if (act === "delete_forever" &&
            !await appDialog({ title: "Delete forever?", message: "This message will be permanently deleted.", confirmLabel: "Delete forever", danger: true })) return;
        await fetch("/api/messages/bulk", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ ids: [id], action: act }),
        });
        toast(act === "archive" ? "Archived" : "Updated message");
        pjaxNavigate(window.location.pathname + window.location.search);
      } else if (act === "toggle-read") {
        const nextRead = msgAct.dataset.isRead !== "1";
        await fetch("/api/messages/" + encodeURIComponent(id) + "/read", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ is_read: nextRead }),
        });
        toast(nextRead ? "Marked as read" : "Marked as unread");
        pjaxNavigate(window.location.pathname + window.location.search, false);
      }
      return;
    }

    const spamWhy = e.target.closest("[data-spam-why]");
    if (spamWhy) {
      const dialog = document.getElementById("spam-why-dialog");
      const content = document.getElementById("spam-why-signals");
      if (!dialog || !content) return;
      content.textContent = "Loading explanation…";
      dialog.showModal();
      const response = await fetch("/api/messages/" + encodeURIComponent(spamWhy.dataset.msgId) + "/spam-details");
      if (!response.ok) {
        content.textContent = "Spam explanation is unavailable.";
        return;
      }
      const data = await response.json();
      const spam = data.spam || {};
      content.innerHTML = '<p>Score <strong>' + esc(spam.score ?? "—") + '</strong> · threshold ' +
        esc(spam.threshold ?? "—") + '</p>' +
        ((spam.signals || []).map((signal) => '<div class="settings-list-row"><span>' +
          esc(signal.explanation) + '<small>Weight: ' + esc(signal.weight) + '</small></span></div>').join("") ||
          '<p class="settings-empty">No analyzer signals were recorded.</p>');
      return;
    }

    // Bulk inbox actions
    const bulkBtn = e.target.closest("[data-bulk-act]");
    if (bulkBtn) {
      const act = bulkBtn.dataset.bulkAct;
      const ids = Array.from(document.querySelectorAll(".row-check:checked")).map((c) => c.dataset.msgCheck);
      if (act === "snooze") { openSnoozeMenu(bulkBtn, ids); return; }
      if (act === "delete_forever" &&
          !await appDialog({ title: "Delete forever?", message: "The selected messages will be permanently deleted.", confirmLabel: "Delete forever", danger: true })) return;
      const payload = { ids, action: act };
      if (isConversationThreadList() && ["read", "unread"].includes(act)) payload.thread = true;
      const response = await fetch("/api/messages/bulk", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      });
      if (!response.ok) { toast("Unable to update selected messages"); return; }
      toast("Updated " + ids.length + " message(s)");
      pjaxNavigate(window.location.pathname + window.location.search, false);
      return;
    }

    // Delete calendar event / drive file
    const delEv = e.target.closest("[data-delete-event]");
    if (delEv) {
      const r = await fetch("/api/calendar/events/" + encodeURIComponent(delEv.dataset.deleteEvent), { method: "DELETE" });
      if (r.ok) { toast("Event deleted"); pjaxNavigate("/calendar"); }
      return;
    }
    const delDrv = e.target.closest("[data-delete-drive]");
    if (delDrv) {
      const r = await fetch("/api/drive/files/" + encodeURIComponent(delDrv.dataset.deleteDrive), { method: "DELETE" });
      if (r.ok) { toast("File deleted"); pjaxNavigate("/drive"); }
      return;
    }

    // PJAX internal links
    const a = e.target.closest("a[href]");
    if (
      a &&
      a.origin === window.location.origin &&
      !a.hasAttribute("download") &&
      !a.pathname.startsWith("/api/") &&
      !a.pathname.startsWith("/logout") &&
      !e.metaKey &&
      !e.ctrlKey &&
      !e.shiftKey
    ) {
      e.preventDefault();
      if (userPop) userPop.classList.remove("open");
      pjaxNavigate(a.pathname + a.search);
    }
  });

  document.addEventListener("change", (e) => {
    if (e.target.id === "select-all-cb") {
      document.querySelectorAll(".row-check").forEach((c) => {
        c.checked = e.target.checked;
      });
      syncBulkToolbar();
    } else if (e.target.classList.contains("row-check")) {
      syncBulkToolbar();
    } else if (e.target.matches("[data-bulk-move]") && e.target.value) {
      const ids = Array.from(document.querySelectorAll(".row-check:checked")).map((c) => c.dataset.msgCheck);
      fetch("/api/messages/bulk", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ ids, action: "move", folder_slug: e.target.value }),
      }).then((response) => {
        if (response.ok) pjaxNavigate(window.location.pathname + window.location.search, false);
        else toast("Unable to move selected messages");
      });
      e.target.value = "";
    }
  });

  let draggedFolder = null;
  document.addEventListener("dragstart", (e) => {
    const row = e.target.closest(".custom-folder-row");
    if (!row) return;
    draggedFolder = row;
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setData("text/plain", row.dataset.folderId);
  });
  document.addEventListener("dragover", (e) => {
    if (e.target.closest(".custom-folder-row")) e.preventDefault();
  });
  document.addEventListener("drop", async (e) => {
    const target = e.target.closest(".custom-folder-row");
    if (!target || !draggedFolder || target === draggedFolder) return;
    e.preventDefault();
    if (target.dataset.folderMailbox !== draggedFolder.dataset.folderMailbox) return;
    target.parentElement.insertBefore(draggedFolder, target);
    const mailboxId = target.dataset.folderMailbox;
    const ids = Array.from(target.parentElement.querySelectorAll(".custom-folder-row"))
      .filter((row) => row.dataset.folderMailbox === mailboxId)
      .map((row) => row.dataset.folderId);
    const response = await fetch("/api/folders/reorder", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mailbox_id: mailboxId, ids }),
    });
    if (!response.ok) toast("Unable to reorder folders");
    draggedFolder = null;
  });

  document.addEventListener("submit", (e) => {
    if (e.target.id === "folder-create-form") {
      e.preventDefault();
      (async () => {
        let mailboxId = document.body.dataset.mailboxId;
        if (!mailboxId) {
          const data = await fetch("/api/mailboxes").then((response) => response.json());
          mailboxId = data.mailboxes?.[0]?.id;
        }
        if (!mailboxId) { toast("No writable mailbox available"); return; }
        const form = new FormData(e.target);
        const response = await fetch("/api/folders", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            mailbox_id: mailboxId,
            name: form.get("name"),
            color: form.get("color"),
          }),
        });
        if (!response.ok) { toast("Unable to create folder"); return; }
        const folder = await response.json();
        document.getElementById("folder-create-modal")?.classList.remove("open");
        pjaxNavigate("/folders/" + encodeURIComponent(folder.slug) + "?mailbox_id=" + encodeURIComponent(mailboxId));
      })();
      return;
    }
    if (e.target.id === "ai-chat-form") {
      e.preventDefault();
      const inp = document.getElementById("ai-prompt-input");
      const readyAttachments = aiAttachmentReferences();
      const uploading = aiPendingAttachments.some((attachment) => attachment.status === "uploading");
      if (inp && !uploading && (inp.value.trim() || readyAttachments.length)) {
        void sendAiPrompt(inp.value);
        inp.value = "";
        renderAiPendingAttachments();
      }
    }
  });

  document.addEventListener("keydown", (e) => {
    if (shortcutAction(e) === "quote") {
      const quote = selectedAiQuote();
      if (quote) {
        e.preventDefault();
        addAiQuote(quote);
        return;
      }
    }
    if (e.key === "Escape") {
      closeAiMention();
      hideAiQuoteButton();
    }
    const tag = (document.activeElement?.tagName || "").toLowerCase();
    const inInput =
      tag === "input" ||
      tag === "textarea" ||
      tag === "select" ||
      document.activeElement?.isContentEditable;
    if (shortcutAction(e) === "dismiss") {
      const hadOverlay = document.querySelector(".modal-backdrop.open, .lightbox-backdrop.open");
      document.querySelectorAll(".modal-backdrop.open, .lightbox-backdrop.open").forEach((m) => m.classList.remove("open"));
      if (!hadOverlay) {
        if (document.body.classList.contains("ai-open")) {
          document.body.classList.remove("ai-open", "ai-expanded");
        } else if (
          document.body.classList.contains("drawer-open") ||
          document.body.classList.contains("sidebar-expanded-tablet")
        ) {
          document.body.classList.remove("drawer-open", "sidebar-expanded-tablet");
          if (window.innerWidth > 767 && window.innerWidth <= 1099) {
            document.body.classList.add("sidebar-mini");
            userSidebarPref = "1";
          }
        } else if (document.body.classList.contains("reader-open")) {
          document.body.classList.remove("reader-open");
        }
      }
      pendingSnoozeIds = [];
      closeSnoozeMenu();
      return;
    }
    if (document.body.dataset.shortcuts === "off") return;
    const action = shortcutAction(e);
    if (action === "palette") {
      e.preventDefault();
      openPalette();
      return;
    }
    if (action === "send") {
      const compose = document.querySelector("#compose-form");
      if (compose) { e.preventDefault(); compose.requestSubmit(); }
      return;
    }
    if (action === "global-search") {
      e.preventDefault();
      openSearchModal(e.shiftKey);
      return;
    }
    if (inInput) return;
    if (action === "shortcuts") {
      e.preventDefault();
      openShortcuts();
      return;
    }
    if (action === "search") {
      e.preventDefault();
      openSearchModal(false);
      return;
    }
    if (action === "sequence-prefix") {
      e.preventDefault();
      window.wasiMailerSequencePending = true;
      clearTimeout(window.wasiMailerSequenceTimer);
      let hint = document.getElementById("key-sequence-hint");
      if (!hint) {
        hint = document.createElement("span");
        hint.id = "key-sequence-hint";
        hint.className = "key-sequence-hint";
        document.querySelector(".topbar")?.append(hint);
      }
      hint.textContent = "g…";
      window.wasiMailerSequenceTimer = setTimeout(() => {
        window.wasiMailerSequencePending = false;
        hint?.remove();
      }, 1000);
      return;
    }
    if (window.wasiMailerSequencePending) {
      e.preventDefault();
      window.wasiMailerSequencePending = false;
      clearTimeout(window.wasiMailerSequenceTimer);
      document.getElementById("key-sequence-hint")?.remove();
      const shortcut = SHORTCUTS.find((entry) =>
        entry.sequence?.[1] === e.key.toLowerCase()
      );
      if (shortcut?.href) pjaxNavigate(shortcut.href);
      return;
    }
    const rows = Array.from(document.querySelectorAll(".msg-row"));
    const currentRow = document.querySelector(".msg-row.keyboard-selected");
    const moveSelection = (delta) => {
      if (!rows.length) return null;
      const current = rows.indexOf(currentRow);
      const next = current < 0 ? (delta > 0 ? 0 : rows.length - 1) : (current + delta + rows.length) % rows.length;
      rows.forEach((row) => row.classList.toggle("keyboard-selected", row === rows[next]));
      rows[next].scrollIntoView({ block: "nearest" });
      return rows[next];
    };
    const selected = currentRow || rows[0];
    if (selected && ["star", "spam", "archive", "snooze"].includes(action) &&
        !messageActionAllowed(action, selected.dataset.folderRole, selected.dataset.snoozedUntil)) {
      const role = selected.dataset.folderRole || "";
      const folder = ({ inbox: "Inbox", archive: "Archive", sent: "Sent", drafts: "Drafts",
        scheduled: "Scheduled", spam: "Spam", trash: "Trash" })[role] || "this folder";
      const verb = ({ star: "star", spam: "report spam", archive: "archive", snooze: "snooze" })[action];
      toast("Can't " + verb + " messages in " + folder);
      return;
    }
    if (action === "next" || action === "previous") {
      e.preventDefault();
      moveSelection(action === "next" ? 1 : -1);
    } else if (action === "open") {
      e.preventDefault();
      selected?.querySelector("[data-live-msg]")?.click();
    } else if (action === "select") {
      const checkbox = selected?.querySelector(".row-check");
      if (checkbox) { checkbox.checked = !checkbox.checked; syncBulkToolbar(); }
    } else if (action === "star") {
      selected?.querySelector("[data-star-btn]")?.click();
    } else if (action === "archive" || action === "trash" || action === "spam") {
      const id = selected?.dataset.msgRow;
      if (id) fetch("/api/messages/bulk", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ ids: [id], action }),
      }).then(() => selected.remove());
    } else if (action === "reply" || action === "reply-all" || action === "forward") {
      const id = selected?.dataset.msgRow || document.querySelector("[data-msg-id]")?.dataset.msgId;
      if (id) pjaxNavigate("/compose?reply_to=" + encodeURIComponent(id) + (action === "forward" ? "&forward=1" : ""));
    } else if (action === "unread") {
      if (selected?.dataset.msgRow) {
        const payload = { ids: [selected.dataset.msgRow], action: "unread" };
        if (isConversationThreadList()) payload.thread = true;
        fetch("/api/messages/bulk", {
          method: "POST", headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
      }
    } else if (action === "read") {
      if (selected?.dataset.msgRow) {
        const payload = { ids: [selected.dataset.msgRow], action: "read" };
        if (isConversationThreadList()) payload.thread = true;
        fetch("/api/messages/bulk", {
          method: "POST", headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
      }
    } else if (action === "back") {
      if (document.body.classList.contains("reader-open")) {
        document.body.classList.remove("reader-open");
      } else if (window.location.pathname.startsWith("/messages/")) {
        history.back();
      } else {
        pjaxNavigate("/inbox");
      }
    } else if (action === "snooze") {
      const id = selected?.dataset.msgRow || document.querySelector("[data-msg-id]")?.dataset.msgId;
      const anchor = document.querySelector("[data-msg-action='snooze']") ||
        selected?.querySelector("[data-row-act='snooze']");
      if (id && anchor) openSnoozeMenu(anchor, [id]);
    } else if (action === "compose") {
      pjaxNavigate("/compose");
    }
  });

  document.addEventListener("click", async (event) => {
    const retry = event.target.closest("[data-outbound-retry]");
    if (!retry) return;
    retry.disabled = true;
    try {
      const response = await fetch("/api/outbound/" + encodeURIComponent(retry.dataset.outboundRetry) + "/retry", {
        method: "POST",
      });
      if (!response.ok) throw new Error("Could not retry delivery");
      toast("Delivery queued for retry");
      pjaxNavigate(window.location.pathname + window.location.search, false);
    } catch {
      retry.disabled = false;
      toast("Could not retry delivery");
    }
  });

  window.addEventListener("popstate", () => {
    pjaxNavigate(window.location.pathname + window.location.search, false);
  });

  initPage();
  if (localStorage.getItem("mg_shortcuts_enabled") === "0") {
    document.body.dataset.shortcuts = "off";
  }
  const signedIn = Boolean(document.body.dataset.userId);
  (signedIn ? fetch("/api/settings/preferences") : Promise.resolve({ ok: false }))
    .then((response) => response.ok ? response.json() : null)
    .then((preferences) => {
      const enabled = preferences?.shortcuts_enabled;
      if (typeof enabled === "boolean") {
        document.body.dataset.shortcuts = enabled ? "on" : "off";
        localStorage.setItem("mg_shortcuts_enabled", enabled ? "1" : "0");
      }
      if (signedIn) startDesktopNotifications(Boolean(preferences?.notifications_enabled));
    })
    .catch(() => {});
})();
