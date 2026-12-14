/* Beacon front-end: htmx does the page work; this file adds the editor,
   chunked uploads (tus), modals, menus and toasts. No inline JS (CSP). */
(function () {
  "use strict";
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
  const CHUNK = 16 * 1024 * 1024; // well under Cloudflare's 100 MB request cap

  // ---------- timezone cookie ----------
  const tz = -new Date().getTimezoneOffset();
  const had = document.cookie.split("; ").find((c) => c.startsWith("tz="));
  document.cookie = `tz=${tz}; path=/; max-age=31536000; samesite=lax`;
  if ($("#calendar") && (had || "tz=0") !== `tz=${tz}` && document.cookie.split("; ").includes(`tz=${tz}`)) location.reload();

  // ---------- small helpers ----------
  function el(tag, attrs = {}, ...kids) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v == null || v === false) continue;
      if (k === "class") e.className = v;
      else if (k === "text") e.textContent = v;
      else e.setAttribute(k, v === true ? "" : v);
    }
    for (const k of kids.flat()) if (k != null) e.append(k.nodeType ? k : document.createTextNode(k));
    return e;
  }
  function fmtBytes(b) {
    const u = ["B", "KB", "MB", "GB", "TB"]; let i = 0;
    while (b >= 1024 && i < u.length - 1) { b /= 1024; i++; }
    return `${b.toFixed(i >= 3 ? 2 : i ? 1 : 0)} ${u[i]}`;
  }
  function fmtTime(s) {
    if (!isFinite(s) || s < 0) return "…";
    s = Math.round(s);
    if (s < 60) return `${s}s`;
    if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
    return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
  }

  // ---------- toasts ----------
  const ICONS = {
    ok: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="10" stroke="#6CE9A6" stroke-width="2"/><path d="M7.5 12l3 3 6-6" stroke="#6CE9A6" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>',
    error: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none"><circle cx="12" cy="12" r="10" stroke="#f87171" stroke-width="2"/><path d="M12 7v6M12 16.5v.5" stroke="#f87171" stroke-width="2" stroke-linecap="round"/></svg>',
    warning: '<svg width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M12 3l10 18H2L12 3z" stroke="#FEC84B" stroke-width="2" stroke-linejoin="round"/><path d="M12 10v5M12 18v.5" stroke="#FEC84B" stroke-width="2" stroke-linecap="round"/></svg>',
  };
  let toastTimer;
  function toast(msg, kind = "ok") {
    if (!msg) return;
    const root = $("#toast-root");
    if (!root) return;
    root.innerHTML = "";
    const t = el("div", { class: `toast ${kind}` });
    const ico = el("span", { class: "ico" }); ico.innerHTML = ICONS[kind] || ICONS.ok;
    t.append(ico, el("span", { text: msg }));
    root.append(t);
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => t.remove(), 5200);
  }
  window.beaconToast = toast;

  // ---------- confirm dialog (Postiz style, replaces window.confirm) ----------
  function askConfirm({ title = "Are you sure?", text = "", yes = "Yes", no = "No, cancel", destructive = false } = {}) {
    return new Promise((resolve) => {
      const root = document.getElementById("confirm-root");
      const previous = document.activeElement;
      const yesBtn = el("button", { type: "button", class: `btn ${destructive ? "danger" : "primary"}` }, el("span", { text: yes }));
      const noBtn = el("button", { type: "button", class: "btn primary" }, el("span", { text: no }));
      const box = el("div", { class: `modal confirm ${destructive ? "destructive" : ""}`, role: "dialog", "aria-modal": "true", "aria-label": title },
        el("div", { class: "mtitle", text: title }),
        text ? el("div", { class: "confirm-text", text }) : null,
        el("div", { class: "confirm-btns" }, yesBtn, noBtn));
      const ov = el("div", { class: "overlay", style: "z-index:600" }, el("div", { class: "modal-pos", "data-confirm-backdrop": "" }, box));
      root.replaceChildren(ov);
      const done = (v) => { ov.remove(); document.removeEventListener("keydown", onKey, true); previous?.focus(); resolve(v); };
      const onKey = (e) => {
        if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); done(false); }
        if (e.key === "Tab") {
          e.preventDefault();
          (document.activeElement === yesBtn ? noBtn : yesBtn).focus();
        }
      };
      document.addEventListener("keydown", onKey, true);
      yesBtn.addEventListener("click", () => done(true));
      noBtn.addEventListener("click", () => done(false));
      ov.addEventListener("click", (e) => { if (e.target.matches("[data-confirm-backdrop]")) done(false); });
      noBtn.focus();
    });
  }
  window.beaconConfirm = askConfirm;

  // htmx hx-confirm → our dialog. Buttons can set data-confirm-yes / data-confirm-title.
  document.body.addEventListener("htmx:confirm", (e) => {
    const q = e.detail.question;
    if (!q) return;
    e.preventDefault();
    const elt = e.detail.elt;
    const path = elt.getAttribute("hx-post") || elt.getAttribute("hx-delete") || "";
    const destructive = elt.hasAttribute("hx-delete") || /\/(delete|cancel)$/.test(path) || elt.dataset.confirmDanger === "1";
    askConfirm({
      title: elt.dataset.confirmTitle || "Are you sure?",
      text: q,
      yes: elt.dataset.confirmYes || (destructive ? "Yes, delete it!" : "Yes"),
      destructive,
    }).then((ok) => ok && e.detail.issueRequest(true));
  });

  // ---------- date picker (Postiz style, replaces datetime-local) ----------
  const MONTHS = ["January","February","March","April","May","June","July","August","September","October","November","December"];
  const pad = (n) => String(n).padStart(2, "0");
  const parseLocal = (v) => {
    const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(v || "");
    return m ? new Date(+m[1], +m[2] - 1, +m[3], +m[4], +m[5]) : null;
  };
  const fmtLocal = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const fmtNice = (d) => d.toLocaleString(undefined, { weekday: "short", month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit" });

  function initDatePicker(wrap) {
    const input = $("[data-when]", wrap);
    const label = $("[data-dp-label]", wrap);
    const toggle = $("[data-dp-toggle]", wrap);
    let value = parseLocal(input.value) || new Date(Date.now() + 3600e3);
    const show = () => (label.textContent = fmtNice(value));
    show();
    let pop = null;
    const close = () => { pop?.remove(); pop = null; document.removeEventListener("mousedown", outside, true); };
    const outside = (e) => { if (pop && !wrap.contains(e.target)) close(); };
    const open = () => {
      let draft = new Date(value);
      let view = new Date(draft.getFullYear(), draft.getMonth(), 1);
      pop = el("div", { class: "dp-pop", role: "dialog" });
      const render = () => {
        const today = new Date(); today.setHours(0, 0, 0, 0);
        const head = el("div", { class: "dp-head" },
          el("button", { type: "button", class: "dp-nav", "data-dp": "prev", text: "‹" }),
          el("div", { class: "dp-title", text: `${MONTHS[view.getMonth()]} ${view.getFullYear()}` }),
          el("button", { type: "button", class: "dp-nav", "data-dp": "next", text: "›" }));
        const grid = el("div", { class: "dp-grid" });
        ["Mo","Tu","We","Th","Fr","Sa","Su"].forEach((d) => grid.append(el("div", { class: "dp-dow", text: d })));
        const first = (view.getDay() + 6) % 7;
        const start = new Date(view); start.setDate(1 - first);
        for (let i = 0; i < 42; i++) {
          const d = new Date(start); d.setDate(start.getDate() + i);
          const cls = ["dp-day"];
          if (d.getMonth() !== view.getMonth()) cls.push("other");
          if (d < today) cls.push("past");
          if (d.getTime() === today.getTime()) cls.push("today");
          if (d.toDateString() === draft.toDateString()) cls.push("sel");
          grid.append(el("button", { type: "button", class: cls.join(" "), "data-day": d.getTime(), disabled: d < today ? "" : null, text: String(d.getDate()) }));
        }
        const h12 = draft.getHours() % 12 || 12;
        const hourSel = el("select", { class: "select dp-sel", "data-dp": "hour" });
        for (let h = 1; h <= 12; h++) hourSel.append(el("option", { value: h, text: String(h), selected: h === h12 ? "" : null }));
        const minSel = el("select", { class: "select dp-sel", "data-dp": "min" });
        for (let m = 0; m < 60; m++) minSel.append(el("option", { value: m, text: pad(m), selected: m === draft.getMinutes() ? "" : null }));
        const pm = draft.getHours() >= 12;
        const ampm = el("div", { class: "dp-ampm" },
          el("button", { type: "button", class: pm ? "" : "on", "data-dp": "am", text: "AM" }),
          el("button", { type: "button", class: pm ? "on" : "", "data-dp": "pm", text: "PM" }));
        const time = el("div", { class: "dp-time" }, el("span", { class: "dp-tl", text: "Time" }), hourSel, el("span", { text: ":" }), minSel, ampm);
        const foot = el("div", { class: "dp-foot" },
          el("button", { type: "button", class: "btn simple sm", "data-dp": "cancel", text: "Cancel" }),
          el("button", { type: "button", class: "btn primary sm", "data-dp": "apply", text: "Apply" }));
        pop.replaceChildren(head, grid, time, foot);
      };
      const setTime = () => {
        const h = +$("[data-dp=hour]", pop).value % 12 + ($("[data-dp=pm]", pop).classList.contains("on") ? 12 : 0);
        draft.setHours(h, +$("[data-dp=min]", pop).value, 0, 0);
      };
      pop.addEventListener("change", () => setTime());
      pop.addEventListener("click", (e) => {
        const b = e.target.closest("button"); if (!b) return;
        const a = b.dataset.dp;
        if (b.dataset.day) { const d = new Date(+b.dataset.day); setTime(); draft.setFullYear(d.getFullYear(), d.getMonth(), d.getDate()); view = new Date(d.getFullYear(), d.getMonth(), 1); render(); }
        else if (a === "prev") { view.setMonth(view.getMonth() - 1); render(); }
        else if (a === "next") { view.setMonth(view.getMonth() + 1); render(); }
        else if (a === "am" || a === "pm") { $$(".dp-ampm button", pop).forEach((x) => x.classList.toggle("on", x === b)); setTime(); }
        else if (a === "cancel") close();
        else if (a === "apply") {
          setTime();
          if (draft.getTime() < Date.now() - 60e3) { toast("That time is in the past. Pick a later time, or use Post now.", "warning"); return; }
          value = draft; input.value = fmtLocal(value); show(); close();
          input.dispatchEvent(new Event("change", { bubbles: true }));
        }
      });
      render();
      wrap.append(pop);
      document.addEventListener("mousedown", outside, true);
    };
    toggle.addEventListener("click", () => (pop ? close() : open()));
    wrap.addEventListener("keydown", (e) => { if (e.key === "Escape" && pop) { e.stopPropagation(); close(); } });
  }

  // ---------- modals ----------
  function syncBlur() {
    const open = $("#modal-root")?.children.length || $("#modal2-root")?.children.length;
    const shell = $("#shell");
    if (shell) { shell.classList.toggle("blurred", !!open); shell.inert = !!open; }
    $("#modal-root").inert = !!$("#modal2-root")?.children.length;
    document.body.style.overflow = open ? "hidden" : "";
  }
  async function closeModal(node) {
    const m = node.closest("[data-modal]");
    if (!m) return;
    if (m.hasAttribute("data-editor-root") && uploadsActive(m)) {
      const ok = await askConfirm({ text: "A video is still uploading. Closing stops it (choose the same file again later and it resumes).", yes: "Yes, close it!", destructive: true });
      if (!ok) return;
      abortUploads(m);
    } else if (m.hasAttribute("data-editor-root") && m.dataset.dirty === "1") {
      const ok = await askConfirm({ title: "Discard changes?", text: "Your unsaved edits will be lost.", yes: "Discard", no: "Keep editing", destructive: true });
      if (!ok) return;
    }
    m.remove();
    syncBlur();
  }
  function closeAll() {
    $("#modal-root").innerHTML = "";
    $("#modal2-root").innerHTML = "";
    syncBlur();
  }
  new MutationObserver(syncBlur).observe(document.body, { childList: true, subtree: false });
  for (const id of ["modal-root", "modal2-root"]) {
    const r = document.getElementById(id);
    if (r) new MutationObserver(syncBlur).observe(r, { childList: true });
  }

  document.addEventListener("click", (e) => {
    const close = e.target.closest("[data-close]");
    if (close) { closeModal(close); return; }
    const bd = e.target.matches("[data-backdrop]") ? e.target : null;
    if (bd && !bd.closest("[data-editor-root]")) { closeModal(bd); return; }

    // channel ⋮ menus
    const mb = e.target.closest("[data-menu]");
    $$(".pop-menu").forEach((m) => { if (!mb || m.id !== mb.dataset.menu) m.hidden = true; });
    if (mb) {
      const menu = document.getElementById(mb.dataset.menu);
      const r = mb.getBoundingClientRect();
      menu.hidden = !menu.hidden;
      menu.style.left = `${Math.min(r.left, window.innerWidth - 260)}px`;
      menu.style.top = `${r.bottom + 6}px`;
      e.stopPropagation();
      return;
    }

    // Customers: pick an existing name in the "Move / add to customer" window.
    const cp = e.target.closest("[data-cust-pick]");
    if (cp) {
      const inp = $("#cust-name");
      if (inp) { inp.value = cp.dataset.custPick; inp.focus(); }
      $$("[data-cust-pick]").forEach((b) => b.classList.toggle("active", b === cp));
      return;
    }
    // Customers: collapse or expand a channel group (remembered per browser).
    const gt = e.target.closest("[data-group-toggle]");
    if (gt) {
      const g = gt.closest("[data-group]");
      const closed = g.classList.toggle("collapsed");
      gt.setAttribute("aria-expanded", String(!closed));
      try { localStorage.setItem(`beacon.group.${g.dataset.group}`, closed ? "closed" : "open"); } catch {}
      return;
    }

    const copy = e.target.closest("[data-copy]");
    if (copy) {
      const text = copy.getAttribute("data-copy");
      (navigator.clipboard?.writeText(text) || Promise.reject()).then(
        () => toast(copy.dataset.copyMsg || "Caption copied. Paste it in TikTok."),
        () => {
          const ta = el("textarea"); ta.value = text; document.body.append(ta); ta.select();
          document.execCommand("copy"); ta.remove(); toast("Caption copied.");
        }
      );
    }
  });
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    const top = $("#modal2-root [data-modal]") || $("#modal-root [data-modal]");
    if (top) closeModal(top);
  });

  // ---------- tag input (YouTube tags) ----------
  // Chips over a hidden comma-separated field, so the form posts what it always did.
  function initTagInput(box) {
    const hidden = $('input[type="hidden"]', box);
    const text = $(".ti-text", box);
    const counter = $("[data-tags-count]", box.parentElement);
    const max = +box.dataset.max || 500;
    let tags = hidden.value.split(",").map((t) => t.trim()).filter(Boolean);
    // YouTube's 500-character budget: commas between tags count, and a tag with a space is quoted.
    const cost = (list) => list.reduce((n, t) => n + [...t].length + (/\s/.test(t) ? 2 : 0), 0) + Math.max(0, list.length - 1);
    function render() {
      $$(".ti-chip", box).forEach((c) => c.remove());
      for (const t of tags) {
        const x = el("button", { type: "button", class: "ti-x", "aria-label": `Remove tag ${t}`, title: "Remove", text: "×" });
        x.addEventListener("click", () => { tags = tags.filter((v) => v !== t); changed(); text.focus(); });
        box.insertBefore(el("span", { class: "ti-chip" }, el("span", { text: t }), x), text);
      }
      hidden.value = tags.join(", ");
      text.placeholder = tags.length ? "" : "Add a tag";
      const used = cost(tags);
      box.classList.toggle("over", used > max);
      if (counter) counter.textContent = tags.length
        ? `${tags.length} tag${tags.length === 1 ? "" : "s"} · ${used}/${max} characters${used > max ? " (YouTube allows " + max + ")" : ""}`
        : "Press Enter or comma after each tag.";
    }
    function changed() { render(); hidden.dispatchEvent(new Event("input", { bubbles: true })); }
    function add(raw) {
      let added = false;
      for (let t of raw.split(",")) {
        t = t.replace(/[<>]/g, "").replace(/\s+/g, " ").trim().replace(/^#+/, "");
        if (!t || tags.some((v) => v.toLowerCase() === t.toLowerCase())) continue;
        tags.push([...t].slice(0, 100).join("")); added = true;
      }
      if (added) changed();
    }
    const commit = () => { if (text.value.trim()) add(text.value); text.value = ""; };
    text.addEventListener("keydown", (e) => {
      if (e.isComposing) return; // Burmese and other IMEs use Enter to pick a word
      if (e.key === "Enter" || e.key === ",") { e.preventDefault(); commit(); }
      else if (e.key === "Backspace" && !text.value && tags.length) { tags.pop(); changed(); }
    });
    text.addEventListener("input", () => { if (text.value.includes(",")) commit(); }); // pasted lists
    text.addEventListener("blur", commit);
    box.addEventListener("click", (e) => { if (e.target === box) text.focus(); });
    render();
  }

  // ---------- in-place refresh (idiomorph) ----------
  // Live views (calendar, post details) re-fetch every few seconds while a post uploads.
  // Morphing patches only what changed, so modals don't replay their fade-in, images
  // don't reload and the week view keeps its scroll position.
  if (window.Idiomorph) {
    Idiomorph.defaults.ignoreActiveValue = true;
    const keepAttrs = new Set(["data-init", "data-scrolled"]);
    const clientText = ["data-iso", "data-ts", "data-ts-rel", "data-num", "data-spark", "data-clock", "data-tzname"];
    const cb = Idiomorph.defaults.callbacks;
    // Flags our own scripts set on elements are not in the server's HTML: keep them.
    cb.beforeAttributeUpdated = (name, node, type) =>
      !(type === "remove" && keepAttrs.has(name)) && !(name === "hidden" && node.classList?.contains("pop-menu"));
    // Text the browser formats (relative times, numbers, sparklines): leave it alone
    // unless the underlying value changed, so it never blanks out between polls.
    // A morph can turn one element into another (a chip's body into its head). htmx keeps
    // the old element's listeners until it is processed again, so the morphed element went on
    // firing the old request (a details window opening inside the chip, again on every click).
    // Re-process any element whose hx-* attributes the morph changed.
    const hxSig = (n) => [...n.attributes].filter((a) => a.name.startsWith("hx-")).map((a) => `${a.name}=${a.value}`).sort().join("\n");
    const stale = new WeakSet();
    cb.beforeNodeMorphed = (oldNode, newNode) => {
      if (oldNode.nodeType !== 1 || newNode.nodeType !== 1) return true;
      for (const a of clientText) {
        if (oldNode.hasAttribute(a)) return oldNode.getAttribute(a) !== newNode.getAttribute(a);
      }
      if (oldNode["htmx-internal-data"] && hxSig(oldNode) !== hxSig(newNode)) stale.add(oldNode);
      return true;
    };
    cb.afterNodeMorphed = (node) => {
      if (node.nodeType === 1 && stale.has(node)) { stale.delete(node); htmx.process(node); }
    };
  }

  // Pollers stay wired up (changing hx-trigger would re-initialise them); a poll only
  // goes out while its view holds a .live-flag, i.e. something is still uploading.
  // (htmx's own [filter] syntax needs eval, which our CSP rightly forbids.)
  document.body.addEventListener("htmx:confirm", (e) => {
    const scope = e.detail.elt?.dataset?.poll;
    if (scope && !document.querySelector(`${scope} .live-flag`)) e.preventDefault();
  });

  // ---------- htmx events ----------
  function refreshCalendar() {
    if ($("#calendar")) htmx.ajax("GET", location.pathname + location.search, { target: "#calendar", swap: "morph:innerHTML" });
  }
  document.body.addEventListener("toast", (e) => toast(e.detail.msg, e.detail.kind));
  document.body.addEventListener("post-saved", (e) => {
    closeAll();
    toast(e.detail?.message || "Saved.");
    refreshCalendar();
  });
  document.body.addEventListener("accounts-changed", (e) => {
    toast(e.detail?.message || "Done.");
    setTimeout(() => location.reload(), 600);
  });
  document.body.addEventListener("htmx:responseError", (e) => {
    const x = e.detail.xhr;
    toast(x.responseText?.slice(0, 400) || `Error ${x.status}`, "error");
  });
  document.body.addEventListener("htmx:sendError", () => toast("Can't reach the server. Check your connection.", "error"));

  // ---------- clock, timestamps ----------
  function tick() {
    const c = $("[data-clock]");
    if (c) c.textContent = new Date().toLocaleString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" }) + " · " + Intl.DateTimeFormat().resolvedOptions().timeZone;
  }
  setInterval(tick, 30000);

  // ---------- uploads (tus) ----------
  const active = new Set();
  function uploadsActive(scope) { return [...active].some((u) => !scope || scope.contains(u._row)); }
  function abortUploads(scope) { for (const u of [...active]) if (!scope || scope.contains(u._row)) { u.abort(); active.delete(u); } }
  window.addEventListener("beforeunload", (e) => { if (active.size) { e.preventDefault(); e.returnValue = ""; } });

  function startUpload(file, list, onDone) {
    list.hidden = false;
    const pct = el("span", { text: "0%" });
    const info = el("span", { class: "muted", text: "starting…" });
    const bar = el("div");
    const cancel = el("button", { type: "button", class: "muted", text: "Cancel" });
    const row = el("div", { class: "up-item" },
      el("div", { class: "top" }, el("span", { class: "nm", text: `${file.name} · ${fmtBytes(file.size)}` }), info, pct, cancel),
      el("div", { class: "bar" }, bar));
    list.append(row);
    let last = { t: Date.now(), b: 0 }, speed = 0;
    const up = new tus.Upload(file, {
      endpoint: "/api/uploads",
      chunkSize: CHUNK,
      retryDelays: [0, 1000, 3000, 5000, 10000, 20000, 30000, 60000, 60000, 120000],
      metadata: { filename: file.name, filetype: file.type || "" },
      storeFingerprintForResuming: true,
      removeFingerprintOnSuccess: true,
      onProgress(sent, total) {
        const now = Date.now();
        if (now - last.t > 1000) {
          const inst = ((sent - last.b) / (now - last.t)) * 1000;
          speed = speed ? speed * 0.7 + inst * 0.3 : inst;
          last = { t: now, b: sent };
        }
        const p = (sent / total) * 100;
        bar.style.width = `${p}%`;
        pct.textContent = `${p.toFixed(1)}%`;
        if (speed > 0) info.textContent = `${fmtBytes(speed)}/s · ${fmtTime((total - sent) / speed)} left`;
      },
      onError(err) {
        active.delete(up);
        row.classList.add("err");
        let msg = err?.originalResponse?.getBody?.() || err.message || String(err);
        info.textContent = "";
        pct.textContent = "failed";
        row.append(el("div", { class: "small", style: "color:#f87171", text: msg.slice(0, 300) }));
        toast(`Upload failed: ${msg.slice(0, 200)}`, "error");
      },
      onSuccess() {
        active.delete(up);
        pct.textContent = "done";
        info.textContent = "";
        cancel.remove();
        const id = up.url.split("/").pop();
        setTimeout(() => row.remove(), 1500);
        onDone && onDone(id, file);
      },
    });
    up._row = row;
    cancel.addEventListener("click", () => {
      up.abort(true).catch(() => {});
      active.delete(up);
      row.remove();
      if (!list.children.length) list.hidden = true;
    });
    active.add(up);
    up.findPreviousUploads().then((prev) => {
      if (!active.has(up)) return;
      if (prev.length) { up.resumeFromPreviousUpload(prev[0]); info.textContent = "resuming…"; }
      up.start();
    });
    return up;
  }

  // ---------- media page ----------
  function initMediaPage(root) {
    const list = $("[data-uploads]", root);
    const go = (files) => {
      for (const f of files) startUpload(f, list, () => htmx.trigger(document.body, "media-changed"));
    };
    $$("[data-file]", root).forEach((inp) => inp.addEventListener("change", () => { go(inp.files); inp.value = ""; }));
    bindDrop(root, go);
  }
  function bindSearch(root) {
    const s = $("[data-media-search]", root);
    if (!s) return;
    s.addEventListener("input", () => {
      const q = s.value.trim().toLowerCase();
      $$("[data-tile]", root).forEach((t) => (t.style.display = !q || t.dataset.name.includes(q) ? "" : "none"));
    });
  }
  function bindDrop(zone, onFiles) {
    let depth = 0;
    zone.addEventListener("dragenter", (e) => { if (!e.dataTransfer?.types.includes("Files")) return; e.preventDefault(); depth++; zone.classList.add("dragging"); });
    zone.addEventListener("dragover", (e) => { if (e.dataTransfer?.types.includes("Files")) e.preventDefault(); });
    zone.addEventListener("dragleave", () => { if (--depth <= 0) { depth = 0; zone.classList.remove("dragging"); } });
    zone.addEventListener("drop", (e) => {
      if (!e.dataTransfer?.files.length) return;
      e.preventDefault(); depth = 0; zone.classList.remove("dragging");
      onFiles(e.dataTransfer.files);
    });
  }

  // ---------- Facebook background presets (approximate colours, as Postiz does) ----------
  const FB_PALETTE = { purple: "#8a3ffc", magenta: "#d6249f", pink: "#ec4899", red: "#e0294b", orange: "#f97316", yellow: "#f4c430", green: "#2fbf71", teal: "#17a2a2", blue: "#2d88ff", grey: "#65676b", brown: "#8b5e34", beige: "#d9c7a7", black: "#18191a" };
  const FB_SUBJECTS = { heart: "red", flame: "orange", rose: "pink", "heart-eyes": "yellow", laughter: "yellow", smiling: "yellow", emoji: "yellow", rocket: "blue" };
  const hexRgb = (h) => { const n = parseInt(h.slice(1), 16); return [(n >> 16) & 255, (n >> 8) & 255, n & 255]; };
  const rgbHex = (r, g, b) => "#" + [r, g, b].map((v) => Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, "0")).join("");
  const mixHex = (h, t, a) => { const [r, g, b] = hexRgb(h), [x, y, z] = hexRgb(t); return rgbHex(r + (x - r) * a, g + (y - g) * a, b + (z - b) * a); };
  const lum = (h) => { const [r, g, b] = hexRgb(h).map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  function fbPresetBg(name) {
    if (!name) return null;
    const n = name.toLowerCase();
    const light = /light/.test(n), dark = /\bdark\b|dark-/.test(n);
    let cols = Object.keys(FB_PALETTE).filter((c) => n.includes(c)).map((c) => FB_PALETTE[c]);
    if (!cols.length) { const sub = Object.keys(FB_SUBJECTS).find((k) => n.includes(k)); cols = [FB_PALETTE[sub ? FB_SUBJECTS[sub] : "grey"]]; }
    cols = cols.map((c) => (light ? mixHex(c, "#ffffff", 0.5) : dark ? mixHex(c, "#000000", 0.32) : c));
    return { background: n.includes("gradient") && cols.length >= 2 ? `linear-gradient(135deg, ${cols.join(", ")})` : cols[0], text: lum(cols[0]) > 0.5 ? "#1c1e21" : "#ffffff" };
  }

  // ---------- post editor ----------
  function initEditor(form) {
    const root = form.closest("[data-editor-root]");
    const picks = () => $$("[data-picks] input[type=checkbox]", form);
    const chosen = () => picks().filter((p) => p.checked && !p.disabled);
    const tabs = $$("[data-tab]", form);
    let current = "global";
    const markDirty = () => (root.dataset.dirty = "1");
    const toggle = $("[data-preview-toggle]", form);
    function showPreview(show) {
      form.classList.toggle("previewing", show);
      toggle.textContent = show ? "Edit" : "Preview";
      toggle.setAttribute("aria-expanded", String(show));
    }
    toggle.addEventListener("click", () => showPreview(!form.classList.contains("previewing")));
    form.addEventListener("invalid", () => showPreview(false), true);
    const mode = $("[name=tt_mode]", form);
    if (mode) {
      const syncMode = () => { $("[data-inbox-note]", form).hidden = mode.value === "direct"; };
      mode.addEventListener("change", syncMode);
      syncMode();
    }

    function setTab(id) {
      current = id;
      tabs.forEach((t) => t.classList.toggle("active", t.dataset.tab === String(id)));
      $$("[data-pane]", form).forEach((p) => (p.hidden = p.dataset.pane !== String(id)));
      count(); preview();
    }
    function sync() {
      const ids = new Set(chosen().map((c) => c.value));
      tabs.forEach((t) => { if (t.dataset.tab !== "global") t.hidden = !ids.has(t.dataset.tab); });
      if (current !== "global" && !ids.has(String(current))) setTab("global");
      const plats = new Set(chosen().map((c) => c.dataset.platform));
      $$("[data-prov]", form).forEach((d) => (d.hidden = !plats.has(d.dataset.prov)));
      const cta = $("[data-cta]", form), lab = $("[data-cta-label]", form);
      if (!form.dataset.ctaText) form.dataset.ctaText = lab.textContent;
      lab.textContent = ids.size ? form.dataset.ctaText : "Pick a channel";
      cta.disabled = !ids.size;
      $('[value="now"]', form).disabled = !ids.size;
      fbSync(); count(); preview();
    }
    function count() {
      const pane = $(`[data-pane="${current}"]`, form);
      const ta = pane && $("textarea", pane);
      const c = $("[data-count]", form);
      const n = [...(ta?.value || $("[data-caption]", form).value)].length;
      const plats = chosen().filter((p) => current === "global" || current === p.value).map((p) => p.dataset.platform);
      // Telegram: 4096 for a text message, 1024 once a photo or video is attached.
      const tg = plats.includes("telegram") ? ($('[data-card="video"]', form) ? 1024 : 4096) : Infinity;
      const limit = Math.min(tg, plats.includes("tiktok") ? 2200 : plats.includes("youtube") || !plats.length ? 5000 : 63206);
      c.textContent = `${n} / ${limit}`;
      c.classList.toggle("over", n > limit);
    }
    function textFor(accId) {
      const g = { title: $("[data-title]", form).value, caption: $("[data-caption]", form).value };
      if (!accId) return g;
      const pane = $(`[data-pane="${accId}"]`, form);
      if (pane?.dataset.custom === "true") {
        return { title: $("[data-otitle]", pane).value || g.title, caption: $("[data-ocaption]", pane).value || g.caption };
      }
      return g;
    }
    function videoEl(platform) {
      const card = $('[data-card="video"]', form);
      if (!card) return null;
      const image = card.dataset.kind === "image";
      // Cover shown before playback: the custom thumbnail (YouTube is the only platform
      // that receives it), else the frame Beacon grabbed from the video.
      const custom = $('[data-card="thumb"]', form);
      const poster = platform === "youtube" && custom ? `/media/${custom.dataset.id}/file`
        : $("img", card) ? `/media/${card.dataset.id}/thumb` : undefined;
      const v = image
        ? el("img", { src: `/media/${card.dataset.id}/file`, alt: "" })
        : el("video", { src: `/media/${card.dataset.id}/file`, poster, controls: true, preload: "metadata", playsinline: true });
      const vertical = +card.dataset.h > +card.dataset.w;
      return { v, vertical, image };
    }
    const fbIcons = () => {
      const w = el("span", { class: "fb-reacts" });
      w.innerHTML = '<svg width="31" height="16" viewBox="0 0 31 16"><defs><linearGradient id="fbl" x1="0" y1="0" x2="0" y2="1"><stop stop-color="#18AFFF"/><stop offset="1" stop-color="#0062DF"/></linearGradient><linearGradient id="fbh" x1="0" y1="0" x2="0" y2="1"><stop stop-color="#FF6680"/><stop offset="1" stop-color="#E61739"/></linearGradient></defs><circle cx="8" cy="8" r="8" fill="url(#fbl)"/><path d="M12.16 7.34c.18.12.34.24.34.67 0 .43-.23.6-.47.72.1.17.13.36.09.55-.08.34-.39.61-.67.69.12.19.16.38.02.62-.19.3-.35.41-1.06.41H7.5C6.51 11 6 10.45 6 10V7.67c0-1.23 1.47-2.28 1.47-3.13L7.36 3.47c0-.07.01-.22.06-.27.08-.08.3-.2.63-.2.22 0 .37.04.54.12.58.28.73.98.73 1.54 0 .27-.41 1.08-.47 1.36 0 0 .87-.19 1.88-.2 1.06-.01 1.75.19 1.75.84 0 .26-.22.52-.31.67ZM3.6 7h.8c.33 0 .6.27.6.6v3.8c0 .33-.27.6-.6.6h-.8a.6.6 0 0 1-.6-.6V7.6c0-.33.27-.6.6-.6Z" fill="#fff"/><circle cx="23" cy="8" r="8" fill="url(#fbh)"/><path d="M25.47 4C23.28 4 23 5.82 23 5.82S22.73 4 20.53 4c-2.11 0-2.73 2.22-2.47 3.41.68 3.14 4.94 5.34 4.94 5.34s4.27-2.2 4.95-5.34C28.2 6.22 27.59 4 25.47 4Z" fill="#fff"/></svg>';
      return w;
    };
    function fbPreview(p, t, vid) {
      const story = $("[data-fb-type]", form)?.value === "story";
      const bgOpt = $("[data-fb-bg]", form)?.selectedOptions[0];
      const link = $("[data-fb-url]", form)?.value.trim();
      const bg = !story && !vid && !link && bgOpt?.value && [...(t.caption || "")].length <= 130 ? fbPresetBg(bgOpt.dataset.name) : null;
      if (story) {
        return el("div", { class: "pv-fb story" },
          el("div", { class: "fb-story" }, vid ? vid.v : el("div", { class: "muted", text: "Add a photo or video for the story" }),
            el("div", { class: "fb-story-hd" }, avatar(p), el("span", { text: p.dataset.name }))));
      }
      const body = bg
        ? el("div", { class: "fb-bgtext", style: `background:${bg.background};color:${bg.text}`, text: t.caption || "" })
        : el("div", { class: "fb-text", text: t.caption || "" });
      const vtitle = $("[name=fb_title]", form)?.value.trim() || t.title;
      return el("div", { class: "pv-fb" },
        el("div", { class: "fb-hd" }, avatar(p), el("div", {}, el("div", { class: "nm", text: p.dataset.name }), el("div", { class: "fb-meta", text: "30m • 🌐" }))),
        body,
        vid && !vid.image && vtitle ? el("div", { class: "fb-vtitle", text: vtitle }) : null,
        vid ? el("div", { class: "fb-media" }, vid.v) : null,
        !vid && link ? el("div", { class: "fb-link" }, el("div", { class: "small muted", text: (() => { try { return new URL(link).hostname.toUpperCase(); } catch { return link; } })() }), el("div", { style: "font-weight:600", text: "Link preview" })) : null,
        el("div", { class: "fb-counts" }, el("div", { class: "l" }, fbIcons(), el("span", { text: "You & 12 other" })), el("span", { text: "20 Comments" })),
        el("div", { class: "fb-actions" }, el("span", { text: "👍 Like" }), el("span", { text: "💬 Comments" }), el("span", { text: "↗ Share" })));
    }
    function avatar(p) {
      return p.dataset.avatar ? el("img", { src: p.dataset.avatar, referrerpolicy: "no-referrer", alt: "" }) : el("span", { class: "p", text: p.dataset.name[0] });
    }
    function previewFor(p) {
      const t = textFor(p.value);
      const vid = videoEl(p.dataset.platform);
      if (p.dataset.platform === "youtube") {
        const privacy = $("[data-yt-privacy]", form)?.value || "public";
        const frame = el("div", { class: `frame ${vid?.vertical ? "vertical" : ""}` }, vid ? vid.v : el("span", { class: "muted", text: "No video yet" }));
        return el("div", { class: "pv-yt" }, frame,
          el("div", { class: "t", text: t.title || "(title)" }),
          el("div", { class: "chrow" }, avatar(p), el("div", {}, el("div", { text: p.dataset.name }), el("div", { class: "small muted", text: "YouTube" })), el("span", { class: "sub", text: "Subscribe" })),
          el("div", { class: "desc" }, el("b", { text: privacy[0].toUpperCase() + privacy.slice(1) }), "\n", t.caption || ""));
      }
      if (p.dataset.platform === "facebook") return fbPreview(p, t, vid);
      const tt = p.dataset.platform === "tiktok";
      return el("div", { class: `pv-card ${tt ? "tt" : ""}` },
        el("div", { class: "hd" }, avatar(p), el("div", {}, el("div", { class: "nm", text: p.dataset.name }), el("div", { class: "small muted", text: !tt ? "Telegram" : $('[name="tt_mode"]', form)?.value === "direct" ? "TikTok · Direct post" : "TikTok · goes to your inbox" }))),
        el("div", { class: "tx", text: t.caption || "" }),
        vid ? el("div", { class: "media" }, vid.v) : null);
    }
    let pvTimer;
    function preview() {
      clearTimeout(pvTimer);
      pvTimer = setTimeout(() => {
        const box = $("[data-preview]", form);
        box.innerHTML = "";
        let list = chosen();
        if (current !== "global") list = list.filter((p) => p.value === String(current));
        else {
          const seen = new Set();
          list = list.filter((p) => !seen.has(p.dataset.platform) && seen.add(p.dataset.platform));
        }
        const g = textFor(null);
        if (!list.length) {
          box.append(el("div", { class: "pv-empty", text: g.caption || g.title || $('[data-card="video"]', form) ? "Pick a channel at the top to see its preview." : "Start writing your post for a preview" }));
          return;
        }
        box.append(el("div", { style: "display:flex;flex-direction:column;gap:20px" }, list.map(previewFor)));
      }, 250);
    }

    // Facebook settings: show only the fields that apply (Postiz behaviour).
    function fbSync() {
      const box = $("[data-fb]", form);
      if (!box) return;
      const story = $("[data-fb-type]", box).value === "story";
      const hasMedia = !!$('[data-card="video"]', form);
      const url = $("[data-fb-url]", box);
      url.disabled = box.hidden || story || hasMedia;
      url.closest(".field").hidden = hasMedia;
      $("[data-fb-nonstory]", box).hidden = story;
      $("[data-fb-storynote]", box).hidden = !story;
      const bgOk = !story && !hasMedia && !$("[data-fb-url]", box).value.trim();
      $("[data-fb-bgwrap]", box).hidden = !bgOk;
      const bgSel = $("[data-fb-bg]", box);
      if (!bgOk) bgSel.value = "";
      const b = fbPresetBg(bgSel.selectedOptions[0]?.dataset.name);
      bgSel.style.background = b ? b.background : ""; bgSel.style.color = b ? b.text : "";
    }
    $$("[data-fb-bg] option", form).forEach((o) => { const b = fbPresetBg(o.dataset.name); if (b) { o.style.background = b.background.startsWith("linear") ? b.background.match(/#[0-9a-f]{6}/i)[0] : b.background; o.style.color = b.text; } });
    form.addEventListener("change", (e) => { if (e.target.closest("[data-fb]")) { fbSync(); preview(); } });
    $("[data-fb-url]", form)?.addEventListener("input", () => fbSync());

    // channel picks
    picks().forEach((p) => p.addEventListener("change", () => { markDirty(); sync(); }));
    // "Select Customer": pick exactly that customer's channels (as Postiz does).
    form.addEventListener("click", (e) => {
      const b = e.target.closest("[data-pick-customer]");
      if (!b) return;
      const cid = b.dataset.pickCustomer;
      let n = 0;
      picks().forEach((p) => {
        const want = p.dataset.customer === cid && !p.disabled;
        if (want) n++;
        if (p.checked !== want) p.checked = want;
      });
      markDirty(); sync();
      const name = b.firstChild.textContent.trim();
      toast(n ? `${name}: ${n} channel${n === 1 ? "" : "s"} selected.` : `${name} has no channels ready to post.`, n ? "ok" : "error");
    });
    tabs.forEach((t) => t.addEventListener("click", () => setTab(t.dataset.tab)));
    // per-channel customise / back to global
    form.addEventListener("click", (e) => {
      const cz = e.target.closest("[data-customize]");
      if (cz) {
        const pane = $(`[data-pane="${cz.dataset.customize}"]`, form);
        pane.dataset.custom = "true";
        $("[data-lock]", pane).hidden = true;
        $("[data-override-note]", pane).hidden = false;
        const ot = $("[data-otitle]", pane), oc = $("[data-ocaption]", pane);
        ot.disabled = oc.disabled = false;
        if (!ot.value) ot.value = $("[data-title]", form).value;
        if (!oc.value) oc.value = $("[data-caption]", form).value;
        $(`[data-tab="${cz.dataset.customize}"]`, form).classList.add("custom");
        oc.focus(); markDirty(); count(); preview();
      }
      const bg = e.target.closest("[data-back-global]");
      if (bg) {
        const pane = $(`[data-pane="${bg.dataset.backGlobal}"]`, form);
        pane.dataset.custom = "false";
        $("[data-lock]", pane).hidden = false;
        $("[data-override-note]", pane).hidden = true;
        const ot = $("[data-otitle]", pane), oc = $("[data-ocaption]", pane);
        ot.value = oc.value = ""; ot.disabled = oc.disabled = true;
        $(`[data-tab="${bg.dataset.backGlobal}"]`, form).classList.remove("custom");
        markDirty(); count(); preview();
      }
      const rm = e.target.closest("[data-remove]");
      if (rm) {
        const role = rm.dataset.remove;
        $(role === "video" ? "[data-media-input]" : "[data-thumb-input]", form).value = "";
        rm.closest("[data-card]").remove();
        markDirty(); fbSync(); preview();
      }
      const op = e.target.closest("[data-open-picker]");
      if (op) openPicker(op.dataset.openPicker);
    });
    $$("[data-pane]", form).forEach((p) => {
      if (p.dataset.custom === "true") $(`[data-tab="${p.dataset.pane}"]`, form)?.classList.add("custom");
    });
    form.addEventListener("input", () => { markDirty(); count(); preview(); });

    // media
    const attaching = new Map();
    async function setMedia(id, role, refresh = false) {
      const input = $(role === "video" ? "[data-media-input]" : "[data-thumb-input]", form);
      const slot = $(role === "video" ? "[data-media-slot]" : "[data-thumb-slot]", form);
      if (refresh && (!form.isConnected || input.value !== id)) return;
      const request = {};
      if (!refresh) attaching.set(role, request);
      try {
        const res = await fetch(`/media/${id}/card?role=${role}`);
        const html = await res.text();
        if (refresh ? input.value !== id : attaching.get(role) !== request) return;
        if (!res.ok) { if (!refresh) toast(html, "error"); return; }
        slot.innerHTML = html;
        if (!refresh) {
          input.value = id;
          markDirty(); fbSync();
          if (role === "video" && !$("img", slot)) setTimeout(() => setMedia(id, role, true), 4000);
        }
        preview();
      } catch {
        if (!refresh) toast("Couldn't attach the file. Choose it again from the library.", "error");
      } finally {
        if (attaching.get(role) === request) attaching.delete(role);
      }
    }
    const uploads = $("[data-uploads]", form);
    function handleFiles(files) {
      for (const f of files) {
        const isImg = (f.type || "").startsWith("image/") || /\.(jpe?g|png|webp)$/i.test(f.name);
        const asThumb = isImg && $('[data-card="video"][data-kind="video"]', form) && chosen().some((c) => c.dataset.platform === "youtube");
        startUpload(f, uploads, (id) => setMedia(id, asThumb ? "thumb" : "video"));
      }
    }
    $$("[data-file]", form).forEach((inp) => inp.addEventListener("change", () => { handleFiles(inp.files); inp.value = ""; }));
    bindDrop($("[data-drop]", form), handleFiles);

    function openPicker(kind) {
      htmx.ajax("GET", "/media/picker", { target: "#modal2-root", swap: "innerHTML" }).then(() => {
        const pk = $("#modal2-root [data-picker]");
        if (!pk) return;
        $$("[data-pick]", pk).forEach((t) => { if (kind === "image" && t.dataset.kind !== "image") t.remove(); });
        if (!$$("[data-pick]", pk).length) {
          const g = $(".mgrid, .media-empty", pk);
          $(".media-tools", pk).hidden = true;
          g.replaceWith(el("div", { class: "media-empty" }, el("h3", { text: kind === "video" ? "No media yet" : "No images yet" }), el("div", { class: "muted", text: "Use the Upload button in the editor." })));
        }
        bindSearch(pk);
        pk.addEventListener("click", (e) => {
          const t = e.target.closest("[data-pick]");
          if (!t) return;
          setMedia(t.dataset.pick, kind === "video" ? "video" : "thumb");
          pk.remove(); syncBlur();
        });
      });
    }

    form.addEventListener("submit", (e) => {
      if (uploadsActive(root) || attaching.size) {
        e.preventDefault(); e.stopImmediatePropagation();
        toast("Wait for the file to finish attaching.", "warning");
      }
    }, true);
    form.addEventListener("htmx:beforeRequest", () => { $("#form-error", form).innerHTML = ""; });
    form.addEventListener("htmx:afterRequest", (e) => {
      if ($("#form-error", form).children.length) {
        showPreview(false);
        $("#form-error", form).scrollIntoView({ behavior: "smooth", block: "center" });
      }
    });

    sync();
  }

  // click a key box to copy it
  document.addEventListener("click", (e) => {
    const k = e.target.closest("[data-copy-src]");
    if (!k) return;
    navigator.clipboard.writeText(k.textContent.trim()).then(() => toast("Copied."), () => toast("Copy failed: select the text and copy it.", "error"));
  });

  document.addEventListener("click", (e) => {
    const b = e.target.closest("[data-showmore]");
    if (!b) return;
    const list = b.previousElementSibling;
    const open = list.classList.toggle("collapsed") === false;
    b.textContent = open ? "- Show less" : "+ Show more (" + b.dataset.showmore + ")";
  });

  // ---------- drag a channel onto another customer's group (as in Postiz) ----------
  let dragRow = null;
  const dropZone = (e) => (dragRow ? e.target.closest?.("#channels [data-drop-customer]") : null);
  const clearDrop = () => $$("#channels .drop-target").forEach((z) => z.classList.remove("drop-target"));
  document.addEventListener("dragstart", (e) => {
    const row = e.target.closest?.('#channels .ch-row[draggable="true"]');
    if (!row) return;
    dragRow = row;
    e.dataTransfer.setData("text/beacon-channel", row.dataset.channel);
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setDragImage(row, 24, 26);
    $$(".pop-menu").forEach((m) => (m.hidden = true));
    setTimeout(() => { row.classList.add("dragging"); document.body.classList.add("ch-dragging"); }, 0);
  });
  document.addEventListener("dragend", () => {
    if (!dragRow) return;
    dragRow.classList.remove("dragging");
    document.body.classList.remove("ch-dragging");
    clearDrop();
    dragRow = null;
  });
  document.addEventListener("dragover", (e) => {
    const zone = dropZone(e);
    if (!zone) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
    const home = dragRow.closest("[data-drop-customer]");
    $$("#channels .drop-target").forEach((z) => z !== zone && z.classList.remove("drop-target"));
    zone.classList.toggle("drop-target", zone !== home && zone.dataset.dropCustomer !== home?.dataset.dropCustomer);
  });
  document.addEventListener("drop", (e) => {
    const zone = dropZone(e);
    if (!zone) return;
    e.preventDefault();
    const row = dragRow;
    const home = row.closest("[data-drop-customer]");
    const name = zone.dataset.dropCustomer;
    clearDrop();
    if (zone === home || name === home?.dataset.dropCustomer) return;
    // Show it in place right away; the page reloads once the server confirms.
    $(".ch-gbody", zone)?.append(row);
    htmx.ajax("POST", `/accounts/${row.dataset.channel}/customer`, { values: name ? { name } : { remove: "1" }, swap: "none" });
  });

  // ---------- drag a chip to another slot to reschedule ----------
  document.addEventListener("dragstart", (e) => {
    const chip = e.target.closest?.('.chip[draggable="true"]');
    if (!chip) return;
    e.dataTransfer.setData("text/beacon-post", chip.dataset.post);
    e.dataTransfer.setData("text/beacon-ts", chip.dataset.at || "");
    e.dataTransfer.effectAllowed = "move";
    setTimeout(() => (chip.style.opacity = "0.3"), 0);
  });
  document.addEventListener("dragend", (e) => {
    const chip = e.target.closest?.(".chip");
    if (chip) chip.style.opacity = "";
    $$(".slot.drop").forEach((s) => s.classList.remove("drop"));
  });
  document.addEventListener("dragover", (e) => {
    const slot = e.target.closest?.(".slot[data-slot]:not(.past)");
    if (!slot || !e.dataTransfer.types.includes("text/beacon-post")) return;
    e.preventDefault();
    $$(".slot.drop").forEach((s) => s !== slot && s.classList.remove("drop"));
    slot.classList.add("drop");
  });
  document.addEventListener("drop", (e) => {
    const slot = e.target.closest?.(".slot[data-slot]:not(.past)");
    const id = e.dataTransfer?.getData("text/beacon-post");
    if (!slot || !id) return;
    e.preventDefault();
    slot.classList.remove("drop");
    const orig = +e.dataTransfer.getData("text/beacon-ts");
    let at;
    if (slot.dataset.day) {
      // Month view: keep the original time of day.
      const d = orig ? new Date(orig * 1000) : new Date();
      at = +slot.dataset.day + d.getHours() * 3600 + d.getMinutes() * 60;
    } else {
      at = +slot.dataset.slot + (orig ? new Date(orig * 1000).getMinutes() * 60 : 0);
    }
    htmx.ajax("POST", `/posts/${id}/move`, { values: { at }, swap: "none" });
  });

  // ---------- boot on every htmx load ----------
  htmx.onLoad((root) => {
    tick();
    $$("[data-ts]", root).forEach((s) => (s.textContent = new Date(+s.dataset.ts * 1000).toLocaleString()));
    $$("[data-iso]", root).forEach((s) => {
      const m = Math.round((Date.now() - Date.parse(s.dataset.iso)) / 60000);
      s.textContent = m < 1 ? "just now" : m < 60 ? m + " min ago" : m < 1440 ? Math.round(m / 60) + " h ago" : new Date(s.dataset.iso).toLocaleString();
    });
    $$("[data-num]", root).forEach((s) => { if (s.dataset.num !== "") s.textContent = Number(s.dataset.num).toLocaleString(); });
    $$("[data-spark]", root).forEach((svg) => {
      const pts = JSON.parse(svg.dataset.spark || "[]").filter((v) => v != null);
      if (pts.length < 2) return;
      const lo = Math.min(...pts), hi = Math.max(...pts), span = hi - lo || 1;
      const d = pts.map((v, i) => (i / (pts.length - 1)) * 200 + "," + (38 - ((v - lo) / span) * 36)).join(" ");
      const pl = document.createElementNS("http://www.w3.org/2000/svg", "polyline");
      pl.setAttribute("points", d); pl.setAttribute("fill", "none"); pl.setAttribute("stroke", "#7236f1");
      pl.setAttribute("stroke-width", "2"); pl.setAttribute("vector-effect", "non-scaling-stroke");
      svg.replaceChildren(pl);
    });
    $$("[data-ts-rel]", root).forEach((s) => {
      const d = Math.round((+s.dataset.tsRel * 1000 - Date.now()) / 86400000);
      s.textContent = d <= 0 ? "today" : d === 1 ? "tomorrow" : `in ${d} days`;
    });
    const tzn = $("[data-tzname]", root); if (tzn) tzn.textContent = Intl.DateTimeFormat().resolvedOptions().timeZone;
    const f = root.matches?.("[data-editor]") ? root : $("[data-editor]", root);
    if (f && !f.dataset.init) { f.dataset.init = "1"; initEditor(f); }
    $$("[data-datepicker]", root).forEach((w) => { if (!w.dataset.init) { w.dataset.init = "1"; initDatePicker(w); } });
    $$("[data-tags]", root).forEach((w) => { if (!w.dataset.init) { w.dataset.init = "1"; initTagInput(w); } });
    $$("[data-group]", root).forEach((g) => {
      let closed = false;
      try { closed = localStorage.getItem(`beacon.group.${g.dataset.group}`) === "closed"; } catch {}
      g.classList.toggle("collapsed", closed);
      $("[data-group-toggle]", g)?.setAttribute("aria-expanded", String(!closed));
    });
    const mp = root.matches?.("[data-media-page]") ? root : $("[data-media-page]", root);
    if (mp && !mp.dataset.init) { mp.dataset.init = "1"; initMediaPage(mp); bindSearch(mp); }
    const wk = root.matches?.(".week") ? root : $(".week", root);
    if (wk && !wk.dataset.scrolled) {
      wk.dataset.scrolled = "1";
      const target = $(".nowbadge", wk)?.closest(".hour") || $$(".hour", wk)[8];
      if (target) wk.scrollTop = Math.max(0, target.offsetTop - 140);
      const today = $(".hcell.today", wk);
      if (today && wk.scrollWidth > wk.clientWidth) wk.scrollLeft = today.offsetLeft - (wk.clientWidth - today.offsetWidth) / 2;
    }
    syncBlur();
  });

  document.addEventListener("DOMContentLoaded", () => {
    const tr = $("#toast-root");
    if (tr?.dataset.toast) {
      toast(tr.dataset.toast, tr.dataset.toastKind === "error" ? "error" : "ok");
      const u = new URL(location.href); u.searchParams.delete("toast"); u.searchParams.delete("kind");
      history.replaceState(null, "", u);
    }
  });
})();
