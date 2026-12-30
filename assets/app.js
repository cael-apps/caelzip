(() => {
  "use strict";

  const boot = window.__CAEL_BOOT__ || {};
  const UI = window.CaelUI;
  const I18n = window.CaelI18n;

  const ROW_HEIGHT = 28;
  const OVERSCAN = 10;
  const SAFE_IMAGE_URI_RE = /^data:image\/(png|jpeg|gif|webp|bmp|x-icon);base64,[A-Za-z0-9+/=]+$/;

  const state = {
    config: { ...(boot.config || {}) },
    effectiveTheme: boot.effective_theme || "dark",
    i18nPayload: boot.i18n || {},
    themes: Array.isArray(boot.themes) ? boot.themes : [],
    themeWarnings: Array.isArray(boot.theme_warnings) ? boot.theme_warnings : [],
    userFonts: boot.user_fonts || { families: [], faces: [], warnings: [] },
    availableRamMb: typeof boot.available_ram_mb === "number" ? boot.available_ram_mb : null,
    systemFonts: null,
    loadingSystemFonts: false,
    activeAccentPrefsApi: null,
    activeThemeActionsApi: null,
    activeFontPrefsApi: null,
    updateResult: null,
    sessionGen: 0,
    archive: null,
    filteredEntries: [],
    sortCol: "name",
    sortAsc: true,
    filterText: "",
    filterKind: "all",
    selectedIndex: null,
    previewOpen: false,
    createSources: [],
    createOutputPath: "",
    lastModalTrigger: null,
    lastThemeMode: boot.config?.theme_mode || "system",
    ramTimer: null,
    lastRamText: "",
  };

  if (I18n && boot.i18n) {
    I18n.init(boot.i18n);
  }

  function tStr(key, fallback, vars) {
    if (!I18n || typeof I18n.t !== "function") return fallback;
    const val = I18n.t(key, vars);
    return typeof val === "string" && val !== key ? val : fallback;
  }

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function formatBytes(n) {
    const num = Number(n) || 0;
    if (num < 1024) return `${num} B`;
    if (num < 1024 * 1024) return `${(num / 1024).toFixed(1)} KiB`;
    if (num < 1024 * 1024 * 1024) return `${(num / (1024 * 1024)).toFixed(2)} MiB`;
    return `${(num / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  }

  function themeModeLabel(mode) {
    if (mode === "light") return tStr("common.toolbar.theme_light", "Light");
    if (mode === "dark") return tStr("common.toolbar.theme_dark", "Dark");
    return tStr("common.toolbar.theme_system", "System");
  }

  function postIpc(payload) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(payload));
    }
  }

  function setPref(key, value) {
    state.config[key] = value;
    postIpc({ action: "set_pref", key, value });
  }

  function isFindOpen() {
    const bar = document.getElementById("find-bar");
    return Boolean(bar && !bar.classList.contains("hidden"));
  }

  function toggleFindBar(forceState) {
    const bar = document.getElementById("find-bar");
    if (!bar) return;
    const open = typeof forceState === "boolean" ? forceState : !isFindOpen();
    bar.classList.toggle("hidden", !open);
    if (open) {
      const input = document.getElementById("find-input");
      if (input) {
        input.focus();
        input.select();
      }
    }
    renderToolbar();
  }

  function applySidebar() {
    const sb = document.getElementById("sidebar");
    if (sb) sb.classList.toggle("hidden", state.config.sidebar_open === false);
  }

  function applyZoom() {
    const pct = Math.max(50, Math.min(250, Math.round(Number(state.config.zoom_percent) || 100)));
    state.config.zoom_percent = pct;
    document.documentElement.style.setProperty("--zoom-scale", String(pct / 100));
  }

  function stepZoom(delta) {
    const next = Math.max(50, Math.min(250, (Number(state.config.zoom_percent) || 100) + delta));
    setPref("zoom_percent", next);
    applyZoom();
    renderToolbar();
  }

  function resetZoom() {
    setPref("zoom_percent", 100);
    applyZoom();
    renderToolbar();
  }

  function applyFonts() {
    if (!UI) return;
    UI.syncUserFontFaces(state.userFonts.faces || [], { urlPrefix: "" });
    UI.applyFontPreferences({
      uiFont: state.config.ui_font || "default",
      monoFont: state.config.mono_font || "default",
    });
  }

  function renderSummarySidebar() {
    const box = document.getElementById("sidebar-summary");
    if (!box) return;
    box.textContent = "";
    const addKv = (k, v) => {
      const row = el("div", "summary-kv");
      row.appendChild(el("span", "k", k));
      row.appendChild(el("span", "v", v));
      box.appendChild(row);
    };
    if (!state.archive) {
      box.appendChild(
        el("p", "note-muted", tStr("caelzip.sidebar.no_archive", "No archive open.")),
      );
      if (state.availableRamMb) {
        addKv(tStr("caelzip.sidebar.free_ram", "Free RAM"), `${state.availableRamMb} MiB`);
      }
      addKv(
        tStr("caelzip.sidebar.zstd_cap", "zstd --long cap"),
        `${state.config.zstd_long_ram_mb || 128} MiB`,
      );
      addKv(
        tStr("caelzip.sidebar.dup_policy", "Duplicate policy"),
        state.config.duplicate_policy === "rename"
          ? tStr("caelzip.policy.rename", "Rename")
          : tStr("caelzip.policy.safe_skip", "Safe skip"),
      );
      return;
    }
    const pf = state.archive.preflight;
    addKv(tStr("caelzip.sidebar.format", "Format"), state.archive.format_label);
    addKv(
      tStr("caelzip.sidebar.archive_size", "Archive size"),
      formatBytes(state.archive.archive_size_bytes),
    );
    addKv(tStr("caelzip.sidebar.entries", "Entries"), String(pf.total_entries));
    addKv(tStr("caelzip.sidebar.files_dirs", "Files / Dirs"), `${pf.file_count} / ${pf.dir_count}`);
    addKv(tStr("caelzip.sidebar.expanded", "Expanded"), formatBytes(pf.total_declared_bytes));
    addKv(tStr("caelzip.sidebar.ratio", "Ratio"), `${pf.overall_ratio.toFixed(1)}:1`);
    addKv(tStr("caelzip.sidebar.blocked_flags", "Blocked flags"), String(pf.blocked_count));
    addKv(tStr("caelzip.sidebar.warnings", "Warnings"), String(pf.warning_count));
    addKv(tStr("caelzip.sidebar.duplicates", "Duplicates"), String(pf.duplicate_count));
    addKv(
      "MOTW",
      pf.has_motw ? tStr("caelzip.motw.tagged", "Tagged") : tStr("caelzip.motw.none", "None"),
    );
  }

  function renderRecentList() {
    const sec = document.getElementById("recent-section");
    const list = document.getElementById("recent-list");
    if (!sec || !list) return;
    const recents = Array.isArray(state.config.recent_archives) ? state.config.recent_archives : [];
    list.textContent = "";
    sec.classList.toggle("hidden", recents.length === 0);
    recents.forEach((p) => {
      const li = document.createElement("li");
      const btn = el("button", "recent-btn", p);
      btn.type = "button";
      btn.title = p;
      btn.addEventListener("click", () => postIpc({ action: "open_archive", path: p }));
      li.appendChild(btn);
      list.appendChild(li);
    });
  }

  function computeFilteredAndSorted() {
    if (!state.archive) {
      state.filteredEntries = [];
      return;
    }
    const q = state.filterText.trim().toLowerCase();
    const list = state.archive.entries.filter((entry) => {
      if (state.filterKind === "files" && entry.kind !== "file") return false;
      if (state.filterKind === "dirs" && entry.kind !== "directory") return false;
      if (state.filterKind === "flagged" && !entry.suspicious) return false;
      if (q && !entry.display_name.toLowerCase().includes(q)) return false;
      return true;
    });
    const dir = state.sortAsc ? 1 : -1;
    list.sort((a, b) => {
      switch (state.sortCol) {
        case "kind":
          return a.kind.localeCompare(b.kind) * dir;
        case "size":
          return (a.size - b.size) * dir;
        case "packed":
          return (a.compressed_size - b.compressed_size) * dir;
        case "ratio":
          return ((a.ratio_percent ?? -1) - (b.ratio_percent ?? -1)) * dir;
        case "mtime":
          return (a.mtime || "").localeCompare(b.mtime || "") * dir;
        case "crc":
          return (a.crc32 || "").localeCompare(b.crc32 || "") * dir;
        default:
          return a.display_name.localeCompare(b.display_name) * dir;
      }
    });
    state.filteredEntries = list;
    const fc = document.getElementById("find-count");
    if (fc) {
      fc.textContent = `${list.length} / ${state.archive.entries.length}`;
    }
    renderVirtualRows();
  }

  function renderVirtualRows() {
    const wrap = document.getElementById("entry-scroll-wrap");
    const spacer = document.getElementById("entry-spacer");
    const vp = document.getElementById("entry-viewport");
    if (!wrap || !spacer || !vp) return;

    const total = state.filteredEntries.length;
    spacer.style.height = `${total * ROW_HEIGHT}px`;
    const scrollTop = wrap.scrollTop || 0;
    const viewH = wrap.clientHeight || 500;
    const start = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
    const end = Math.min(total, Math.ceil((scrollTop + viewH) / ROW_HEIGHT) + OVERSCAN);

    vp.style.transform = `translateY(${start * ROW_HEIGHT}px)`;
    const frag = document.createDocumentFragment();
    for (let i = start; i < end; i++) {
      const e = state.filteredEntries[i];
      const row = el("div", "entry-row entry-item");
      row.setAttribute("role", "listitem");
      row.dataset.index = String(e.index);
      if (e.index === state.selectedIndex) row.classList.add("selected");
      if (e.suspicious) row.classList.add("flagged");

      const nameCell = el("div", "entry-cell mono", e.display_name);
      nameCell.title = e.display_name;
      row.appendChild(nameCell);
      row.appendChild(el("div", "entry-cell", e.kind));
      row.appendChild(
        el("div", "entry-cell num", e.kind === "directory" ? "—" : formatBytes(e.size)),
      );
      row.appendChild(
        el("div", "entry-cell num", e.compressed_size > 0 ? formatBytes(e.compressed_size) : "—"),
      );
      row.appendChild(
        el(
          "div",
          "entry-cell num",
          e.ratio_percent !== null && e.ratio_percent !== undefined ? `${e.ratio_percent}%` : "—",
        ),
      );
      row.appendChild(
        el("div", "entry-cell mono", e.mtime ? e.mtime.slice(0, 19).replace("T", " ") : "—"),
      );
      const flagsText =
        e.flags && e.flags.length > 0 ? e.flags.join(", ") : e.crc32 || e.method || "—";
      row.appendChild(el("div", "entry-cell mono", flagsText));

      row.addEventListener("click", () => {
        state.selectedIndex = e.index;
        renderVirtualRows();
        if (state.previewOpen || e.kind === "file") {
          setPreviewOpen(true);
          requestPreview(e.index);
        }
      });
      frag.appendChild(row);
    }
    vp.textContent = "";
    vp.appendChild(frag);
  }

  function setPreviewOpen(open) {
    state.previewOpen = Boolean(open);
    const drawer = document.getElementById("preview-drawer");
    if (drawer) drawer.classList.toggle("hidden", !state.previewOpen);
  }

  function requestPreview(index) {
    const body = document.getElementById("preview-body");
    if (body) {
      body.textContent = "";
      body.appendChild(
        el("p", "preview-empty", tStr("caelzip.preview.loading", "Loading preview…")),
      );
    }
    postIpc({ action: "preview_entry", index, session_gen: state.sessionGen });
  }

  function renderPreview(preview) {
    const body = document.getElementById("preview-body");
    const badge = document.getElementById("preview-badge");
    if (!body || !badge) return;
    body.textContent = "";
    badge.classList.add("hidden");
    badge.className = "badge hidden";

    if (!preview) return;
    if (preview.kind === "text") {
      if (preview.is_markup_escaped) {
        badge.textContent = tStr(
          "caelzip.preview.markup_escaped",
          "Escaped text — active content blocked",
        );
        badge.className = "badge badge-warn";
      } else if (preview.truncated) {
        badge.textContent = tStr("caelzip.preview.truncated", "Truncated (4 MiB cap / {size})", {
          size: formatBytes(preview.total_bytes),
        });
        badge.className = "badge badge-format";
      }
      body.appendChild(el("pre", "preview-pre", preview.content));
    } else if (preview.kind === "image") {
      if (typeof preview.data_uri === "string" && SAFE_IMAGE_URI_RE.test(preview.data_uri)) {
        const img = document.createElement("img");
        img.className = "preview-img";
        img.alt = preview.entry_path || tStr("caelzip.preview.image_alt", "Image preview");
        img.src = preview.data_uri;
        body.appendChild(img);
        badge.textContent = `${preview.mime} · ${formatBytes(preview.total_bytes)}`;
        badge.className = "badge badge-ok";
      } else {
        body.appendChild(
          el(
            "p",
            "preview-empty",
            tStr("caelzip.preview.blocked_uri", "Blocked unsupported image URI."),
          ),
        );
      }
    } else if (preview.kind === "binary") {
      badge.textContent = tStr("caelzip.preview.binary", "Binary");
      badge.className = "badge badge-format";
      body.appendChild(
        el("p", "note-muted", `${preview.reason} (${formatBytes(preview.total_bytes)})`),
      );
      body.appendChild(el("pre", "preview-hex", preview.hex_sample));
    } else {
      badge.textContent = tStr("caelzip.preview.blocked", "Blocked");
      badge.className = "badge badge-danger";
      body.appendChild(
        el(
          "p",
          "preview-empty",
          preview.reason || tStr("caelzip.preview.cannot_preview", "Cannot preview entry."),
        ),
      );
    }
  }

  function showCustomModal(id, buildFn) {
    const modal = document.getElementById(id);
    if (!modal) return;
    state.lastModalTrigger = document.activeElement;
    modal.textContent = "";
    buildFn(modal);
    modal.classList.remove("hidden");
    const firstBtn = modal.querySelector("button, input, select, textarea");
    if (firstBtn) firstBtn.focus();
  }

  function closeCustomModal(id) {
    const modal = document.getElementById(id);
    if (!modal) return;
    modal.classList.add("hidden");
    modal.textContent = "";
    if (state.lastModalTrigger && typeof state.lastModalTrigger.focus === "function") {
      state.lastModalTrigger.focus();
      state.lastModalTrigger = null;
    }
  }

  function openSafetyModal(withExtractButton) {
    if (!state.archive) return;
    const pf = state.archive.preflight;
    showCustomModal("safety-modal", (modal) => {
      const card = el("div", "modal-card wide");
      const head = el("div", "modal-head");
      const title = el("h2", "", tStr("caelzip.safety.title", "Pre-Flight Safety Check"));
      title.id = "safety-modal-title";
      head.appendChild(title);
      const closeX = el("button", "tb-btn", "×");
      closeX.type = "button";
      closeX.setAttribute("aria-label", tStr("common.dialog.close", "Close"));
      closeX.addEventListener("click", () => closeCustomModal("safety-modal"));
      head.appendChild(closeX);
      card.appendChild(head);

      const body = el("div", "modal-body");
      const cards = el("div", "stat-cards");
      const addStat = (label, value) => {
        const sc = el("div", "stat-card");
        sc.appendChild(el("div", "label", label));
        sc.appendChild(el("div", "value", value));
        cards.appendChild(sc);
      };
      addStat(tStr("caelzip.sidebar.entries", "Entries"), String(pf.total_entries));
      addStat(
        tStr("caelzip.safety.expanded_size", "Expanded Size"),
        formatBytes(pf.total_declared_bytes),
      );
      addStat(tStr("caelzip.sidebar.ratio", "Ratio"), `${pf.overall_ratio.toFixed(1)}:1`);
      addStat(tStr("caelzip.preview.blocked", "Blocked"), String(pf.blocked_count));
      addStat(tStr("caelzip.sidebar.warnings", "Warnings"), String(pf.warning_count));
      addStat(tStr("caelzip.sidebar.duplicates", "Duplicates"), String(pf.duplicate_count));
      addStat(tStr("caelzip.safety.invalid_utf8", "Invalid UTF-8"), String(pf.invalid_utf8_count));
      addStat(
        "MOTW",
        pf.has_motw ? tStr("caelzip.motw.tagged", "Tagged") : tStr("caelzip.motw.clean", "Clean"),
      );
      body.appendChild(cards);

      const polRow = el("div", "picker-row");
      const polLabel = el(
        "label",
        "",
        tStr("caelzip.safety.dup_label", "Duplicate / case-collision handling:"),
      );
      polLabel.htmlFor = "safety-dup-policy";
      const polSel = document.createElement("select");
      polSel.id = "safety-dup-policy";
      [
        ["safe_skip", tStr("caelzip.policy.safe_skip_rec", "Safe Skip (Recommended)")],
        ["rename", tStr("caelzip.policy.rename_collisions", "Rename Collisions")],
      ].forEach(([val, lbl]) => {
        const o = document.createElement("option");
        o.value = val;
        o.textContent = lbl;
        polSel.appendChild(o);
      });
      polSel.value = state.config.duplicate_policy || "safe_skip";
      polRow.appendChild(polLabel);
      polRow.appendChild(polSel);
      body.appendChild(polRow);

      if (pf.flags.length === 0) {
        body.appendChild(
          el(
            "p",
            "note-muted",
            tStr(
              "caelzip.safety.clean_note",
              "No path traversal, link escape, duplicate, or ratio warnings detected.",
            ),
          ),
        );
      } else {
        const tbl = el("table", "report-table");
        const thead = document.createElement("thead");
        const hr = document.createElement("tr");
        [
          tStr("caelzip.safety.col_severity", "Severity"),
          tStr("caelzip.safety.col_rule", "Rule"),
          tStr("caelzip.safety.col_entry", "Entry"),
          tStr("caelzip.safety.col_detail", "Detail"),
        ].forEach((h) => {
          hr.appendChild(el("th", "", h));
        });
        thead.appendChild(hr);
        tbl.appendChild(thead);
        const tbody = document.createElement("tbody");
        pf.flags.slice(0, 500).forEach((f) => {
          const tr = document.createElement("tr");
          const sevCls = f.severity === "block" ? "badge badge-danger" : "badge badge-warn";
          const sevTd = document.createElement("td");
          sevTd.appendChild(el("span", sevCls, f.severity));
          tr.appendChild(sevTd);
          tr.appendChild(el("td", "", f.kind));
          tr.appendChild(el("td", "", f.entry_path));
          tr.appendChild(el("td", "", f.detail));
          tbody.appendChild(tr);
        });
        tbl.appendChild(tbody);
        body.appendChild(tbl);
        if (pf.flags.length > 500) {
          body.appendChild(
            el(
              "p",
              "note-muted",
              tStr("caelzip.safety.showing_first", "Showing first {shown} of {total} flags.", {
                shown: 500,
                total: pf.flags.length,
              }),
            ),
          );
        }
      }
      card.appendChild(body);

      const foot = el("div", "modal-foot");
      const cancelBtn = el("button", "about-btn", tStr("common.dialog.close", "Close"));
      cancelBtn.type = "button";
      cancelBtn.addEventListener("click", () => closeCustomModal("safety-modal"));
      foot.appendChild(cancelBtn);
      if (withExtractButton) {
        const goBtn = el(
          "button",
          "about-btn about-btn-primary",
          tStr("caelzip.safety.extract_safely", "Extract Safely…"),
        );
        goBtn.type = "button";
        goBtn.addEventListener("click", () => {
          const pol = polSel.value;
          closeCustomModal("safety-modal");
          postIpc({ action: "choose_extract_dest", duplicate_policy: pol, selected_indices: null });
        });
        foot.appendChild(goBtn);
      }
      card.appendChild(foot);
      modal.appendChild(card);
    });
  }

  function openCreateWizard() {
    showCustomModal("create-modal", (modal) => {
      const card = el("div", "modal-card");
      const head = el("div", "modal-head");
      const title = el("h2", "", tStr("caelzip.create.title", "Create Standard Archive"));
      title.id = "create-modal-title";
      head.appendChild(title);
      const closeX = el("button", "tb-btn", "×");
      closeX.type = "button";
      closeX.setAttribute("aria-label", tStr("common.dialog.close", "Close"));
      closeX.addEventListener("click", () => closeCustomModal("create-modal"));
      head.appendChild(closeX);
      card.appendChild(head);

      const body = el("div", "modal-body");
      const grid = el("div", "form-grid");

      grid.appendChild(el("label", "", tStr("caelzip.create.sources", "Sources")));
      const srcWrap = el("div");
      const srcBtns = el("div", "picker-row");
      const addFiles = el("button", "mini-btn", tStr("caelzip.create.add_files", "Add Files…"));
      addFiles.type = "button";
      addFiles.addEventListener("click", () =>
        postIpc({ action: "choose_create_sources", include_dirs: false }),
      );
      const addDirs = el("button", "mini-btn", tStr("caelzip.create.add_folders", "Add Folders…"));
      addDirs.type = "button";
      addDirs.addEventListener("click", () =>
        postIpc({ action: "choose_create_sources", include_dirs: true }),
      );
      const clearSrc = el("button", "link-btn", tStr("caelzip.empty.clear", "Clear"));
      clearSrc.type = "button";
      clearSrc.addEventListener("click", () => {
        state.createSources = [];
        syncCreateSourcesList();
      });
      srcBtns.append(addFiles, addDirs, clearSrc);
      const srcList = el("ul", "source-list");
      srcList.id = "create-sources-list";
      srcWrap.append(srcBtns, srcList);
      grid.appendChild(srcWrap);

      const fmtLbl = el("label", "", tStr("caelzip.sidebar.format", "Format"));
      fmtLbl.htmlFor = "create-format";
      grid.appendChild(fmtLbl);
      const fmtSel = document.createElement("select");
      fmtSel.id = "create-format";
      [
        ["tar.zst", tStr("caelzip.create.fmt_tar_zst", ".tar.zst (Zstd solid — recommended)")],
        ["zip", tStr("caelzip.create.fmt_zip", ".zip (Universal compatibility)")],
        ["7z", tStr("caelzip.create.fmt_7z", ".7z (LZMA2 pure-Rust)")],
        ["tar.gz", tStr("caelzip.create.fmt_tar_gz", ".tar.gz (Gzip)")],
        ["tar.xz", tStr("caelzip.create.fmt_tar_xz", ".tar.xz (XZ / LZMA2)")],
        ["tar.bz2", tStr("caelzip.create.fmt_tar_bz2", ".tar.bz2 (Bzip2)")],
        ["tar", tStr("caelzip.create.fmt_tar", ".tar (Uncompressed container)")],
      ].forEach(([val, lbl]) => {
        const o = document.createElement("option");
        o.value = val;
        o.textContent = lbl;
        fmtSel.appendChild(o);
      });
      grid.appendChild(fmtSel);

      const outLbl = el("label", "", tStr("caelzip.create.output_file", "Output File"));
      outLbl.htmlFor = "create-output-path";
      grid.appendChild(outLbl);
      const outRow = el("div", "picker-row");
      const outInput = document.createElement("input");
      outInput.type = "text";
      outInput.id = "create-output-path";
      outInput.value = state.createOutputPath;
      outInput.placeholder = tStr(
        "caelzip.create.output_placeholder",
        "Choose output archive path…",
      );
      outInput.addEventListener("input", () => {
        state.createOutputPath = outInput.value;
      });
      const outPick = el("button", "mini-btn", tStr("caelzip.create.browse", "Browse…"));
      outPick.type = "button";
      outPick.addEventListener("click", () =>
        postIpc({ action: "choose_create_output", format: fmtSel.value }),
      );
      outRow.append(outInput, outPick);
      grid.appendChild(outRow);

      const lvlLbl = el("label", "", tStr("caelzip.create.level", "Compression Level"));
      lvlLbl.htmlFor = "create-level";
      grid.appendChild(lvlLbl);
      const lvlWrap = el("div", "picker-row");
      const lvl = document.createElement("input");
      lvl.type = "range";
      lvl.id = "create-level";
      lvl.min = "0";
      lvl.max = "9";
      lvl.value = "5";
      const lvlVal = el("span", "badge badge-format", "5");
      lvl.addEventListener("input", () => {
        lvlVal.textContent = lvl.value;
      });
      lvlWrap.append(lvl, lvlVal);
      grid.appendChild(lvlWrap);

      const rootLbl = el("label", "", tStr("caelzip.create.root_folder", "Optional Root Folder"));
      rootLbl.htmlFor = "create-root-folder";
      grid.appendChild(rootLbl);
      const rootIn = document.createElement("input");
      rootIn.type = "text";
      rootIn.id = "create-root-folder";
      rootIn.placeholder = tStr(
        "caelzip.create.root_placeholder",
        "e.g. my-backup (leave blank for flat paths)",
      );
      grid.appendChild(rootIn);

      const excLbl = el("label", "", tStr("caelzip.create.excludes", "Exclude Globs"));
      excLbl.htmlFor = "create-excludes";
      grid.appendChild(excLbl);
      const exc = document.createElement("textarea");
      exc.id = "create-excludes";
      exc.placeholder = "*.tmp\nnode_modules/**\nThumbs.db";
      grid.appendChild(exc);
      body.appendChild(grid);

      const smartBox = el("div", "smart-box");
      smartBox.appendChild(
        el(
          "h3",
          "",
          tStr("caelzip.create.smart_heading", "Smart Compression (100% Standard Formats)"),
        ),
      );
      const mkChk = (id, label, checked) => {
        const l = el("label", "pop-check");
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.id = id;
        cb.checked = checked;
        l.append(cb, el("span", "", label));
        return l;
      };
      const cbStore = mkChk(
        "create-auto-store",
        tStr(
          "caelzip.create.auto_store",
          "Auto-Store high-entropy / already-compressed files (64 KiB capped scan)",
        ),
        state.config.smart_auto_store !== false,
      );
      const cbSort = mkChk(
        "create-similarity-sort",
        tStr(
          "caelzip.create.similarity_sort",
          "Deterministic similarity / extension sorting for solid .tar.zst and .7z",
        ),
        state.config.smart_similarity_sort !== false,
      );
      const cbLong = mkChk(
        "create-zstd-long",
        tStr(
          "caelzip.create.zstd_long",
          "RAM-capped zstd --long distance matching (standard RFC 8878 frames)",
        ),
        state.config.smart_zstd_long !== false,
      );
      smartBox.append(cbStore, cbSort, cbLong);

      const ramRow = el("div", "picker-row");
      const ramLbl = el("label", "", tStr("caelzip.create.zstd_ram_label", "zstd --long RAM cap:"));
      ramLbl.htmlFor = "create-zstd-ram";
      const ramSlider = document.createElement("input");
      ramSlider.type = "range";
      ramSlider.id = "create-zstd-ram";
      ramSlider.min = "16";
      ramSlider.max = "2048";
      ramSlider.step = "16";
      ramSlider.value = String(state.config.zstd_long_ram_mb || 128);
      const ramBadge = el("span", "badge badge-format", `${ramSlider.value} MiB`);
      ramSlider.addEventListener("input", () => {
        ramBadge.textContent = `${ramSlider.value} MiB`;
      });
      ramRow.append(ramLbl, ramSlider, ramBadge);
      smartBox.appendChild(ramRow);
      if (state.availableRamMb) {
        smartBox.appendChild(
          el(
            "p",
            "note-muted",
            tStr(
              "caelzip.create.detected_ram",
              "Detected free RAM: {mb} MiB (CaelZip clamps window ≤ 25% of free RAM).",
              { mb: state.availableRamMb },
            ),
          ),
        );
      }
      body.appendChild(smartBox);
      card.appendChild(body);

      const foot = el("div", "modal-foot");
      const cancelBtn = el("button", "about-btn", tStr("common.dialog.cancel", "Cancel"));
      cancelBtn.type = "button";
      cancelBtn.addEventListener("click", () => closeCustomModal("create-modal"));
      const createBtn = el(
        "button",
        "about-btn about-btn-primary",
        tStr("caelzip.create.submit", "Create Archive"),
      );
      createBtn.type = "button";
      createBtn.addEventListener("click", () => {
        if (state.createSources.length === 0 || !outInput.value.trim()) {
          UI?.showToast?.(
            tStr("caelzip.create.missing_inputs", "Select at least one source and an output file."),
          );
          return;
        }
        const globs = exc.value
          .split(/\r?\n/)
          .map((s) => s.trim())
          .filter(Boolean);
        postIpc({
          action: "create_archive",
          sources: state.createSources,
          output_path: outInput.value.trim(),
          format: fmtSel.value,
          level: Number(lvl.value) || 5,
          auto_store: Boolean(document.getElementById("create-auto-store")?.checked),
          similarity_sort: Boolean(document.getElementById("create-similarity-sort")?.checked),
          zstd_long: Boolean(document.getElementById("create-zstd-long")?.checked),
          zstd_ram_mb: Number(ramSlider.value) || 128,
          exclude_globs: globs,
          root_folder: rootIn.value.trim() || null,
        });
        closeCustomModal("create-modal");
      });
      foot.append(cancelBtn, createBtn);
      card.appendChild(foot);
      modal.appendChild(card);
      syncCreateSourcesList();
    });
  }

  function syncCreateSourcesList() {
    const ul = document.getElementById("create-sources-list");
    if (!ul) return;
    ul.textContent = "";
    if (state.createSources.length === 0) {
      ul.appendChild(
        el("li", "note-muted", tStr("caelzip.create.no_sources", "No files or folders added yet.")),
      );
      return;
    }
    state.createSources.forEach((p) => {
      ul.appendChild(el("li", "", p));
    });
  }

  function openReportModal(titleText, buildBody) {
    showCustomModal("report-modal", (modal) => {
      const card = el("div", "modal-card wide");
      const head = el("div", "modal-head");
      const title = el("h2", "", titleText);
      title.id = "report-modal-title";
      head.appendChild(title);
      const closeX = el("button", "tb-btn", "×");
      closeX.type = "button";
      closeX.setAttribute("aria-label", tStr("common.dialog.close", "Close"));
      closeX.addEventListener("click", () => closeCustomModal("report-modal"));
      head.appendChild(closeX);
      card.appendChild(head);
      const body = el("div", "modal-body");
      buildBody(body);
      card.appendChild(body);
      const foot = el("div", "modal-foot");
      const ok = el("button", "about-btn about-btn-primary", tStr("common.dialog.close", "Close"));
      ok.type = "button";
      ok.addEventListener("click", () => closeCustomModal("report-modal"));
      foot.appendChild(ok);
      card.appendChild(foot);
      modal.appendChild(card);
    });
  }

  function renderDiffModal(report) {
    openReportModal(tStr("caelzip.diff.title", "Archive-to-Archive Diff"), (body) => {
      const cards = el("div", "stat-cards");
      const addStat = (l, v) => {
        const sc = el("div", "stat-card");
        sc.appendChild(el("div", "label", l));
        sc.appendChild(el("div", "value", v));
        cards.appendChild(sc);
      };
      addStat(tStr("caelzip.diff.added", "Added"), String(report.added));
      addStat(tStr("caelzip.diff.removed", "Removed"), String(report.removed));
      addStat(tStr("caelzip.diff.modified", "Modified"), String(report.modified));
      addStat(tStr("caelzip.diff.unchanged", "Unchanged"), String(report.unchanged));
      body.appendChild(cards);
      body.appendChild(
        el(
          "p",
          "note-muted",
          tStr("caelzip.diff.left", "Left: {path}", { path: report.left_path }),
        ),
      );
      body.appendChild(
        el(
          "p",
          "note-muted",
          tStr("caelzip.diff.right", "Right: {path}", { path: report.right_path }),
        ),
      );

      const filters = el("div", "diff-filters");
      const tbody = document.createElement("tbody");
      const renderRows = (mode) => {
        tbody.textContent = "";
        report.entries
          .filter((e) => mode === "all" || e.status === mode)
          .slice(0, 1000)
          .forEach((e) => {
            const tr = document.createElement("tr");
            tr.appendChild(el("td", `diff-${e.status}`, e.status));
            tr.appendChild(el("td", "", e.path));
            tr.appendChild(el("td", "", e.left_size !== null ? formatBytes(e.left_size) : "—"));
            tr.appendChild(el("td", "", e.right_size !== null ? formatBytes(e.right_size) : "—"));
            tr.appendChild(el("td", "", (e.right_hash || e.left_hash || "").slice(0, 12)));
            tbody.appendChild(tr);
          });
      };
      [
        ["all", tStr("caelzip.diff.all", "All")],
        ["added", tStr("caelzip.diff.added", "Added")],
        ["removed", tStr("caelzip.diff.removed", "Removed")],
        ["modified", tStr("caelzip.diff.modified", "Modified")],
        ["unchanged", tStr("caelzip.diff.unchanged", "Unchanged")],
      ].forEach(([m, label]) => {
        const b = el("button", "mini-btn", label);
        b.type = "button";
        b.addEventListener("click", () => renderRows(m));
        filters.appendChild(b);
      });
      body.appendChild(filters);

      const tbl = el("table", "report-table");
      const thead = document.createElement("thead");
      const hr = document.createElement("tr");
      [
        tStr("caelzip.diff.col_status", "Status"),
        tStr("caelzip.diff.col_path", "Path"),
        tStr("caelzip.diff.col_left_size", "Left Size"),
        tStr("caelzip.diff.col_right_size", "Right Size"),
        "SHA-256",
      ].forEach((h) => {
        hr.appendChild(el("th", "", h));
      });
      thead.appendChild(hr);
      tbl.appendChild(thead);
      tbl.appendChild(tbody);
      body.appendChild(tbl);
      renderRows("all");
    });
  }

  function openMenu(kind, anchorId, focusFirst) {
    if (!UI) return;
    if (kind === "file") {
      UI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: tStr("caelzip.menu.file_aria", "File menu"),
        focusFirst,
        items: [
          {
            id: "mi-open",
            label: tStr("caelzip.menu.open", "Open Archive…"),
            shortcut: "Ctrl+O",
            onClick: () => postIpc({ action: "choose_archive" }),
          },
          {
            id: "mi-create",
            label: tStr("caelzip.menu.create", "Create Archive…"),
            shortcut: "Ctrl+N",
            onClick: openCreateWizard,
          },
          {
            id: "mi-compare",
            label: tStr("caelzip.menu.compare", "Compare Archives…"),
            onClick: () => postIpc({ action: "choose_diff_archive" }),
          },
          { type: "divider" },
          {
            id: "mi-test",
            label: tStr("caelzip.menu.test", "Test Archive"),
            disabled: !state.archive,
            onClick: () => postIpc({ action: "test_archive" }),
          },
          {
            id: "mi-extract",
            label: tStr("caelzip.menu.extract", "Extract All…"),
            disabled: !state.archive,
            onClick: () => triggerExtract(),
          },
          { type: "divider" },
          {
            id: "mi-prefs",
            label: `${tStr("common.prefs.title", "Preferences")}…`,
            shortcut: "Ctrl+,",
            onClick: () => openPrefs("appearance"),
          },
          { type: "divider" },
          {
            id: "mi-exit",
            label: tStr("caelzip.menu.exit", "Exit"),
            onClick: () => postIpc({ action: "exit" }),
          },
        ],
      });
    } else if (kind === "edit") {
      UI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: tStr("caelzip.menu.edit_aria", "Edit menu"),
        focusFirst,
        items: [
          {
            id: "mi-find",
            label: tStr("caelzip.menu.find", "Find Entry…"),
            shortcut: "Ctrl+F",
            onClick: () => toggleFindBar(true),
          },
        ],
      });
    } else if (kind === "view") {
      UI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: tStr("caelzip.menu.view_aria", "View menu"),
        focusFirst,
        items: [
          {
            id: "mi-sidebar",
            label: tStr("caelzip.toolbar.sidebar", "Sidebar"),
            role: "menuitemcheckbox",
            checked: state.config.sidebar_open !== false,
            onClick: () => {
              setPref("sidebar_open", state.config.sidebar_open === false);
              applySidebar();
              renderToolbar();
            },
          },
          {
            id: "mi-preview",
            label: tStr("caelzip.action.preview", "Preview"),
            role: "menuitemcheckbox",
            checked: state.previewOpen,
            onClick: () => setPreviewOpen(!state.previewOpen),
          },
          { type: "divider" },
          {
            id: "mi-theme",
            label: tStr("common.toolbar.theme_cycle_title", "Cycle Theme"),
            shortcut: "Ctrl+Shift+T",
            onClick: () => postIpc({ action: "cycle_theme_mode" }),
          },
          {
            id: "mi-pin",
            label: tStr("common.toolbar.always_on_top_aria", "Always on top"),
            role: "menuitemcheckbox",
            checked: Boolean(state.config.always_on_top),
            shortcut: "Ctrl+Shift+P",
            onClick: () => postIpc({ action: "toggle_always_on_top" }),
          },
          {
            id: "mi-fs",
            label: tStr("caelzip.menu.fullscreen", "Toggle Fullscreen"),
            shortcut: "F11",
            onClick: () => postIpc({ action: "toggle_fullscreen" }),
          },
        ],
      });
    }
  }

  function triggerExtract() {
    if (!state.archive) return;
    const pf = state.archive.preflight;
    if (pf.blocked_count > 0 || pf.warning_count > 0 || pf.duplicate_count > 0 || pf.has_motw) {
      openSafetyModal(true);
    } else {
      postIpc({
        action: "choose_extract_dest",
        duplicate_policy: state.config.duplicate_policy || "safe_skip",
        selected_indices: null,
      });
    }
  }

  function renderToolbar() {
    const bar = document.getElementById("toolbar");
    if (!bar || !UI) return;
    UI.renderStandardToolbar(bar, {
      menus: [
        { id: "file", kind: "file", label: tStr("caelzip.menu.file", "File") },
        { id: "edit", kind: "edit", label: tStr("caelzip.menu.edit", "Edit") },
        { id: "view", kind: "view", label: tStr("caelzip.menu.view", "View") },
      ],
      onOpenMenu: openMenu,
      onCommands: openPalette,
      onAbout: openAbout,
      standardActions: {
        reload: {
          id: "btn-reload",
          title: tStr("caelzip.toolbar.reload_title", "Reload archive (Ctrl+R)"),
          ariaLabel: tStr("caelzip.toolbar.reload", "Reload"),
          onClick: (e) => {
            UI.spinIconButton(e.currentTarget);
            postIpc({ action: "reload" });
          },
        },
        sidebar: {
          id: "btn-sidebar",
          active: state.config.sidebar_open !== false,
          ariaPressed: state.config.sidebar_open !== false,
          title: tStr("caelzip.toolbar.sidebar_title", "Toggle Summary Sidebar"),
          ariaLabel: tStr("caelzip.toolbar.sidebar", "Sidebar"),
          onClick: () => {
            setPref("sidebar_open", state.config.sidebar_open === false);
            applySidebar();
            renderToolbar();
          },
        },
        find: {
          id: "btn-find",
          active: isFindOpen(),
          ariaPressed: isFindOpen(),
          title: tStr("caelzip.toolbar.find_title", "Search entries (Ctrl+F)"),
          ariaLabel: tStr("caelzip.toolbar.find", "Find"),
          onClick: () => toggleFindBar(),
        },
      },
      zoom: {
        percent: state.config.zoom_percent || 100,
        onOut: () => stepZoom(-10),
        onReset: resetZoom,
        onIn: () => stepZoom(10),
      },
      theme: {
        mode: state.config.theme_mode || "system",
        onCycle: () => postIpc({ action: "cycle_theme_mode" }),
      },
      pin: {
        active: Boolean(state.config.always_on_top),
        onToggle: () => postIpc({ action: "toggle_always_on_top" }),
      },
    });
  }

  function renderStatusBar(metricsText) {
    const bar = document.getElementById("status-bar");
    if (!bar || !UI) return;
    UI.renderStandardStatusBar(bar, {
      showMetrics: Boolean(state.config.show_ram_metrics),
      metricsText: metricsText !== undefined ? metricsText : state.lastRamText || "",
      defaultReady: true,
    });
  }

  function formatRamMetrics(metrics) {
    if (!metrics || typeof metrics !== "object") return "";
    const total = Number(metrics.total_bytes) || 0;
    const app = Number(metrics.app_bytes) || 0;
    const wv = Number(metrics.webview_bytes) || 0;
    const toMb = (b) => `${(b / (1024 * 1024)).toFixed(1)} MB`;
    if (total > 0) {
      return `RAM ${toMb(total)} (${toMb(app)} + ${toMb(wv)})`;
    }
    return "";
  }

  function syncRamTimer() {
    const want = Boolean(state.config.show_ram_metrics) && !document.hidden;
    if (want && state.ramTimer === null) {
      postIpc({ action: "request_ram_metrics" });
      state.ramTimer = window.setInterval(() => {
        if (!document.hidden && state.config.show_ram_metrics) {
          postIpc({ action: "request_ram_metrics" });
        }
      }, 3000);
    } else if (!want && state.ramTimer !== null) {
      window.clearInterval(state.ramTimer);
      state.ramTimer = null;
    }
  }

  function openPrefs(activeTab, preserveFocus) {
    if (!UI) return;
    const i18nPayload = state.i18nPayload || {};
    const makeCheck = (id, key, label, desc) => {
      const row = el("div", "prefs-row");
      const lbl = el("label", "pop-check");
      const cb = document.createElement("input");
      cb.id = id;
      cb.type = "checkbox";
      cb.checked = Boolean(state.config[key]);
      cb.addEventListener("change", () => setPref(key, cb.checked));
      lbl.append(cb, el("span", "", label));
      row.appendChild(lbl);
      if (desc) row.appendChild(el("div", "prefs-desc", desc));
      return row;
    };

    const categories = [
      {
        id: "appearance",
        label: tStr("caelzip.prefs.appearance", "Appearance"),
        render: (panel) => {
          panel.textContent = "";
          panel.appendChild(
            el(
              "h3",
              "prefs-section-title",
              tStr("caelzip.prefs.theme_contrast", "Theme & Contrast"),
            ),
          );

          const modeRow = el("div", "prefs-row");
          modeRow.appendChild(
            el("div", "prefs-row-label", tStr("caelzip.prefs.theme_mode", "Theme Mode")),
          );
          const seg = el("div", "seg-group three");
          ["system", "light", "dark"].forEach((mode) => {
            const btn = el("button", "seg-btn", themeModeLabel(mode));
            btn.type = "button";
            if ((state.config.theme_mode || "system") === mode) {
              btn.classList.add("active", "cael-active");
            }
            btn.addEventListener("click", () => {
              setPref("theme_mode", mode);
              seg.querySelectorAll(".seg-btn").forEach((b) => {
                b.classList.toggle("active", b === btn);
                b.classList.toggle("cael-active", b === btn);
              });
            });
            seg.appendChild(btn);
          });
          modeRow.appendChild(seg);
          panel.appendChild(modeRow);

          const themeRow = el("div", "prefs-row");
          const themeLabel = el(
            "label",
            "prefs-row-label",
            tStr("common.prefs.theme.color_label", "Color Theme"),
          );
          themeLabel.htmlFor = "pref-color-theme";
          themeRow.appendChild(themeLabel);
          const themeSel = document.createElement("select");
          themeSel.className = "pop-select";
          themeSel.id = "pref-color-theme";
          UI.orderThemes(state.themes).forEach((t) => {
            const opt = document.createElement("option");
            opt.value = t.id;
            const label = UI.themeDisplayName(t);
            opt.textContent = t.is_user
              ? tStr("caelzip.prefs.theme_custom_suffix", "{name} (Custom)", { name: label })
              : label;
            themeSel.appendChild(opt);
          });
          themeSel.value = state.config.color_theme || "default";
          themeSel.addEventListener("change", () => setPref("color_theme", themeSel.value));
          themeRow.appendChild(themeSel);
          panel.appendChild(themeRow);

          state.activeAccentPrefsApi = UI.buildAccentPrefsSection({
            accentLight: state.config.accent_light || "default",
            accentDark: state.config.accent_dark || "default",
            effectiveTheme: state.effectiveTheme,
            onChange: (mode, value) =>
              setPref(mode === "dark" ? "accent_dark" : "accent_light", value),
          });
          panel.appendChild(state.activeAccentPrefsApi.element);

          panel.appendChild(
            makeCheck(
              "pref-boost-contrast",
              "boost_contrast",
              tStr("caelzip.prefs.boost_contrast", "Boost UI Contrast"),
              tStr(
                "caelzip.prefs.boost_contrast_desc",
                "Stronger borders and WCAG 2.1 AA accent highlights.",
              ),
            ),
          );
          panel.appendChild(
            makeCheck(
              "pref-backdrop-blur",
              "backdrop_blur",
              tStr("caelzip.prefs.backdrop_blur", "Modal Backdrop Blur"),
              tStr(
                "caelzip.prefs.backdrop_blur_desc",
                "Blur background behind dialogs (uses extra GPU/CPU).",
              ),
            ),
          );
          if (boot.is_windows) {
            panel.appendChild(
              makeCheck(
                "pref-match-titlebar",
                "match_titlebar_color",
                tStr("caelzip.prefs.match_titlebar", "Match Titlebar Color"),
                tStr(
                  "caelzip.prefs.match_titlebar_desc",
                  "Tint the Windows caption bar to match the active theme.",
                ),
              ),
            );
            panel.appendChild(
              makeCheck(
                "pref-mica",
                "mica_backdrop",
                tStr("caelzip.prefs.mica_backdrop", "Mica Window Backdrop"),
                tStr(
                  "caelzip.prefs.mica_backdrop_desc",
                  "Enable Windows 11 translucent Mica backdrop.",
                ),
              ),
            );
          }

          state.activeThemeActionsApi = UI.buildThemeActionsSection({
            deferReloadStatus: true,
            warnings: state.themeWarnings,
            showCustomCss: true,
            customCssLabel: tStr("caelzip.prefs.open_custom_css", "Open custom.css"),
            onOpenFolder: () => postIpc({ action: "open_themes_dir" }),
            onOpenCustomCss: () => postIpc({ action: "open_custom_css" }),
            onExportCurrent: () => postIpc({ action: "export_theme" }),
            onReload: () => postIpc({ action: "reload_themes" }),
          });
          panel.appendChild(state.activeThemeActionsApi.element);

          if (!state.systemFonts && !state.loadingSystemFonts) {
            state.loadingSystemFonts = true;
            postIpc({ action: "list_fonts" });
          }
          state.activeFontPrefsApi = UI.buildFontPrefsSection({
            uiFont: state.config.ui_font || "default",
            monoFont: state.config.mono_font || "default",
            systemFonts: state.systemFonts,
            userFonts: state.userFonts,
            loadingSystemFonts: state.loadingSystemFonts,
            onUiFontChange: (v) => {
              setPref("ui_font", v);
              applyFonts();
            },
            onMonoFontChange: (v) => {
              setPref("mono_font", v);
              applyFonts();
            },
            onOpenFontsFolder: () => postIpc({ action: "open_fonts_folder" }),
            onReloadFonts: () => postIpc({ action: "reload_fonts" }),
          });
          panel.appendChild(state.activeFontPrefsApi.element);
        },
      },
      {
        id: "compression",
        label: tStr("caelzip.prefs.compression", "Compression & Safety"),
        render: (panel) => {
          panel.textContent = "";
          panel.appendChild(
            el(
              "h3",
              "prefs-section-title",
              tStr("caelzip.prefs.smart_defaults", "Smart Compression Defaults"),
            ),
          );
          panel.appendChild(
            makeCheck(
              "pref-auto-store",
              "smart_auto_store",
              tStr("caelzip.prefs.auto_store", "Auto-Store high-entropy files"),
              tStr(
                "caelzip.prefs.auto_store_desc",
                "Sample up to 64 KiB + magic bytes; skip recompressing already-compressed payloads.",
              ),
            ),
          );
          panel.appendChild(
            makeCheck(
              "pref-sim-sort",
              "smart_similarity_sort",
              tStr("caelzip.prefs.sim_sort", "Deterministic similarity sorting"),
              tStr(
                "caelzip.prefs.sim_sort_desc",
                "Order solid .tar.zst and .7z entries by type, extension, and size bucket.",
              ),
            ),
          );
          panel.appendChild(
            makeCheck(
              "pref-zstd-long",
              "smart_zstd_long",
              tStr("caelzip.prefs.zstd_long", "Enable RAM-capped zstd --long"),
              tStr(
                "caelzip.prefs.zstd_long_desc",
                "Uses standard RFC 8878 long-distance matching frames.",
              ),
            ),
          );
          const ramRow = el("div", "prefs-row");
          const ramLbl = el(
            "label",
            "prefs-row-label",
            tStr("caelzip.prefs.zstd_ram_cap", "zstd --long RAM Cap (MiB)"),
          );
          ramLbl.htmlFor = "pref-zstd-ram";
          const ramIn = document.createElement("input");
          ramIn.id = "pref-zstd-ram";
          ramIn.type = "range";
          ramIn.min = "16";
          ramIn.max = "2048";
          ramIn.step = "16";
          ramIn.value = String(state.config.zstd_long_ram_mb || 128);
          const ramOut = el("span", "badge badge-format", `${ramIn.value} MiB`);
          ramIn.addEventListener("input", () => {
            ramOut.textContent = `${ramIn.value} MiB`;
          });
          ramIn.addEventListener("change", () => setPref("zstd_long_ram_mb", Number(ramIn.value)));
          ramRow.append(ramLbl, ramIn, ramOut);
          panel.appendChild(ramRow);

          panel.appendChild(
            el(
              "h3",
              "prefs-section-title",
              tStr("caelzip.prefs.extraction_safety", "Extraction Safety"),
            ),
          );
          const dupRow = el("div", "prefs-row");
          const dupLbl = el(
            "label",
            "prefs-row-label",
            tStr("caelzip.prefs.dup_policy", "Duplicate / Case-Collision Policy"),
          );
          dupLbl.htmlFor = "pref-dup-policy";
          const dupSel = document.createElement("select");
          dupSel.id = "pref-dup-policy";
          dupSel.className = "pop-select";
          [
            ["safe_skip", tStr("caelzip.policy.safe_skip_rec", "Safe Skip (Recommended)")],
            ["rename", tStr("caelzip.policy.rename_collisions", "Rename Collisions")],
          ].forEach(([v, l]) => {
            const o = document.createElement("option");
            o.value = v;
            o.textContent = l;
            dupSel.appendChild(o);
          });
          dupSel.value = state.config.duplicate_policy || "safe_skip";
          dupSel.addEventListener("change", () => setPref("duplicate_policy", dupSel.value));
          dupRow.append(dupLbl, dupSel);
          panel.appendChild(dupRow);
        },
      },
      UI.buildLanguagePrefsCategory({
        configLanguage: i18nPayload.config_language,
        activeLocale: i18nPayload.active_locale,
        systemLocale: i18nPayload.system_locale,
        availableLocales: i18nPayload.available_locales,
        localesDirDisplay: i18nPayload.locales_dir_display,
        sharedLocalesDirDisplay: i18nPayload.shared_locales_dir_display,
        loadWarnings: i18nPayload.load_warnings,
        onChange: (language) => postIpc({ action: "set_language", language }),
        onReload: () => postIpc({ action: "reload_locales" }),
        onOpenFolder: () => postIpc({ action: "open_locales_folder" }),
        onExportTemplate: () => postIpc({ action: "export_locale_template", mode: "english" }),
        onExportCurrent: () => postIpc({ action: "export_locale_template", mode: "current" }),
      }),
    ];

    UI.openPrefsModal({
      title: tStr("common.prefs.title", "Preferences"),
      activeTab: typeof activeTab === "string" ? activeTab : "appearance",
      preserveFocus: Boolean(preserveFocus),
      categories,
      onClose: () => {
        state.activeAccentPrefsApi = null;
        state.activeThemeActionsApi = null;
        state.activeFontPrefsApi = null;
      },
    });
  }

  function openAbout() {
    if (!UI) return;
    UI.openAboutModal({
      name: boot.app_name || "CaelZip",
      version: boot.version || "0.1.0",
      description: boot.description || "",
      iconUrl: "/icon-128.png",
      repoUrl: boot.repo_url || "https://github.com/cael-apps/caelzip",
      licenseUrl: boot.license_url || "https://opensource.org/license/mit",
      onOpenUrl: (url) => postIpc({ action: "open_external", url }),
      onCheckUpdates: () => postIpc({ action: "check_updates" }),
      lastUpdateResult: state.updateResult,
    });
  }

  function openPalette() {
    if (!UI) return;
    UI.openCommandPalette({
      hints: [
        { prefix: ">", label: tStr("common.palette.hint_commands", "commands") },
        { prefix: "@", label: tStr("common.palette.hint_themes", "themes") },
      ],
      getItems: () => [
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("caelzip.menu.open", "Open Archive…"),
          run: () => postIpc({ action: "choose_archive" }),
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("caelzip.menu.create", "Create Archive…"),
          run: openCreateWizard,
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("caelzip.menu.compare", "Compare Archives…"),
          run: () => postIpc({ action: "choose_diff_archive" }),
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("caelzip.menu.test", "Test Archive"),
          run: () => postIpc({ action: "test_archive" }),
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("common.prefs.title", "Preferences"),
          run: () => openPrefs("appearance"),
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("common.toolbar.theme_cycle_title", "Cycle Theme"),
          run: () => postIpc({ action: "cycle_theme_mode" }),
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("caelzip.toolbar.find", "Find"),
          run: () => toggleFindBar(true),
        },
        {
          mode: "commands",
          badge: "Cmd",
          title: tStr("common.toolbar.about", "About"),
          run: openAbout,
        },
        ...state.themes.map((th) => ({
          mode: "themes",
          badge: "@",
          title: UI.themeDisplayName(th),
          run: () => setPref("color_theme", th.id),
        })),
      ],
    });
  }

  function updateSafetyButton() {
    const safetyBtn = document.getElementById("btn-safety-report");
    if (!safetyBtn || !state.archive) return;
    const pf = state.archive.preflight;
    safetyBtn.textContent =
      pf.blocked_count > 0
        ? tStr("caelzip.safety.btn_blocked", "Safety ({count} blocked)", {
            count: pf.blocked_count,
          })
        : pf.warning_count > 0
          ? tStr("caelzip.safety.btn_warnings", "Safety ({count} warnings)", {
              count: pf.warning_count,
            })
          : tStr("caelzip.safety.btn_clean", "Safety (Clean)");
  }

  function showArchive(sessionGen, archive) {
    state.sessionGen = sessionGen;
    state.archive = archive;
    state.selectedIndex = null;
    document.getElementById("empty-state")?.classList.add("hidden");
    document.getElementById("archive-view")?.classList.remove("hidden");
    const pathEl = document.getElementById("active-archive-path");
    if (pathEl) pathEl.textContent = archive.archive_display;
    const fmtEl = document.getElementById("archive-format-badge");
    if (fmtEl) fmtEl.textContent = archive.format_label;
    const motwEl = document.getElementById("archive-motw-badge");
    if (motwEl) motwEl.classList.toggle("hidden", !archive.preflight.has_motw);
    updateSafetyButton();
    renderSummarySidebar();
    computeFilteredAndSorted();
  }

  window.__CAEL_HANDLE_MESSAGE__ = (msg) => {
    if (!msg || typeof msg !== "object") return;
    switch (msg.type) {
      case "config_updated":
        if (msg.config) {
          state.config = { ...msg.config };
          applyZoom();
          applySidebar();
          applyFonts();
          renderRecentList();
          renderSummarySidebar();
          renderToolbar();
          renderStatusBar();
          syncRamTimer();
        }
        break;
      case "ram_metrics":
        state.lastRamText = formatRamMetrics(msg.metrics);
        renderStatusBar(state.lastRamText);
        break;
      case "archive_loaded":
        showArchive(msg.session_gen, msg.archive);
        break;
      case "archive_error":
        openReportModal(msg.title || tStr("caelzip.report.error_title", "Error"), (body) => {
          body.appendChild(
            el("p", "", msg.detail || tStr("caelzip.report.op_failed", "Operation failed.")),
          );
        });
        break;
      case "preview_result":
        if (msg.session_gen === state.sessionGen) {
          renderPreview(msg.preview);
        }
        break;
      case "extract_report": {
        const r = msg.report;
        openReportModal(tStr("caelzip.report.extract_title", "Extraction Complete"), (body) => {
          const cards = el("div", "stat-cards");
          const addS = (l, v) => {
            const sc = el("div", "stat-card");
            sc.appendChild(el("div", "label", l));
            sc.appendChild(el("div", "value", v));
            cards.appendChild(sc);
          };
          addS(
            tStr("caelzip.report.extracted_files", "Extracted Files"),
            String(r.extracted_files),
          );
          addS(tStr("caelzip.report.folders", "Folders"), String(r.created_dirs));
          addS(tStr("caelzip.report.skipped", "Skipped"), String(r.skipped_entries));
          addS(tStr("caelzip.preview.blocked", "Blocked"), String(r.blocked_entries));
          addS(tStr("caelzip.report.written", "Written"), formatBytes(r.bytes_written));
          addS(
            "MOTW",
            r.motw_propagated
              ? tStr("caelzip.report.propagated", "Propagated")
              : tStr("caelzip.motw.none", "None"),
          );
          body.appendChild(cards);
          body.appendChild(
            el(
              "p",
              "note-muted",
              tStr("caelzip.report.destination", "Destination: {path}", { path: r.destination }),
            ),
          );
          if (r.warnings && r.warnings.length > 0) {
            body.appendChild(
              el(
                "p",
                "note-muted",
                tStr(
                  "caelzip.report.safety_skipped",
                  "{count} item(s) were skipped or blocked for safety.",
                  { count: r.warnings.length },
                ),
              ),
            );
          }
        });
        break;
      }
      case "create_sources_selected":
        if (Array.isArray(msg.paths)) {
          const seen = new Set(state.createSources);
          msg.paths.forEach((p) => {
            if (!seen.has(p)) state.createSources.push(p);
          });
          syncCreateSourcesList();
        }
        break;
      case "create_output_selected":
        if (typeof msg.path === "string") {
          state.createOutputPath = msg.path;
          const outIn = document.getElementById("create-output-path");
          if (outIn) outIn.value = msg.path;
        }
        break;
      case "create_report": {
        const r = msg.report;
        openReportModal(tStr("caelzip.report.created_title", "Archive Created"), (body) => {
          const cards = el("div", "stat-cards");
          const addS = (l, v) => {
            const sc = el("div", "stat-card");
            sc.appendChild(el("div", "label", l));
            sc.appendChild(el("div", "value", v));
            cards.appendChild(sc);
          };
          addS(tStr("caelzip.sidebar.format", "Format"), r.format_label);
          addS(tStr("caelzip.sidebar.entries", "Entries"), String(r.entries_written));
          addS(tStr("caelzip.report.source_size", "Source Size"), formatBytes(r.source_bytes));
          addS(tStr("caelzip.sidebar.archive_size", "Archive size"), formatBytes(r.archive_bytes));
          addS(tStr("caelzip.report.auto_stored", "Auto-Stored"), String(r.stored_count));
          addS(tStr("caelzip.report.compressed", "Compressed"), String(r.compressed_count));
          body.appendChild(cards);
          if (r.zstd_plan) {
            body.appendChild(
              el(
                "p",
                "note-muted",
                `zstd window: 2^${r.zstd_plan.window_log} (${r.zstd_plan.effective_ram_mb} MiB, long-distance=${r.zstd_plan.long_distance ? "on" : "off"}${r.zstd_plan.clamped_by_host_ram ? ", clamped to host RAM" : ""})`,
              ),
            );
          }
          body.appendChild(
            el(
              "p",
              "note-muted",
              tStr("caelzip.report.saved_to", "Saved to: {path} ({ms} ms)", {
                path: r.output_path,
                ms: r.duration_ms,
              }),
            ),
          );
        });
        break;
      }
      case "test_report": {
        const r = msg.report;
        openReportModal(
          r.ok
            ? tStr("caelzip.report.test_passed", "Test Passed")
            : tStr("caelzip.report.test_failed", "Test Failed"),
          (body) => {
            const badge = el(
              "span",
              r.ok ? "badge badge-ok" : "badge badge-danger",
              r.ok
                ? tStr("caelzip.report.integrity_ok", "Integrity OK")
                : tStr("caelzip.report.failures", "{count} failure(s)", {
                    count: r.failed_entries.length,
                  }),
            );
            body.appendChild(badge);
            body.appendChild(
              el(
                "p",
                "note-muted",
                tStr(
                  "caelzip.report.tested_summary",
                  "Tested {count} entries ({size}) in {ms} ms.",
                  {
                    count: r.entries_tested,
                    size: formatBytes(r.bytes_verified),
                    ms: r.duration_ms,
                  },
                ),
              ),
            );
            if (r.failed_entries.length > 0) {
              const ul = document.createElement("ul");
              r.failed_entries.forEach((f) => {
                ul.appendChild(el("li", "", f));
              });
              body.appendChild(ul);
            }
          },
        );
        break;
      }
      case "diff_report":
        renderDiffModal(msg.report);
        break;
      case "job_started":
        document.getElementById("progress-banner")?.classList.remove("hidden");
        break;
      case "job_progress": {
        const s = msg.snapshot;
        const lbl = document.getElementById("progress-label");
        const bar = document.getElementById("progress-bar");
        if (lbl) lbl.textContent = `${s.phase}: ${s.current_item || ""}`;
        if (bar) {
          if (s.total > 0) {
            bar.value = Math.min(100, Math.round((s.done / s.total) * 100));
          } else {
            bar.removeAttribute("value");
          }
        }
        break;
      }
      case "job_finished":
        document.getElementById("progress-banner")?.classList.add("hidden");
        break;
      case "theme_applied": {
        state.effectiveTheme = msg.effective_theme || state.effectiveTheme;
        if (typeof msg.theme_mode === "string") state.config.theme_mode = msg.theme_mode;
        if (typeof msg.color_theme === "string") state.config.color_theme = msg.color_theme;
        if (typeof msg.boost_contrast === "boolean") {
          state.config.boost_contrast = msg.boost_contrast;
        }
        if (typeof msg.backdrop_blur === "boolean") {
          state.config.backdrop_blur = msg.backdrop_blur;
        }
        const root = document.documentElement;
        root.setAttribute("data-theme", msg.effective_theme || "dark");
        root.setAttribute("data-theme-mode", msg.theme_mode || "system");
        root.setAttribute("data-contrast", msg.boost_contrast ? "high" : "standard");
        root.setAttribute("data-backdrop-blur", msg.backdrop_blur ? "on" : "off");
        const styleEl = document.getElementById("cael-theme-css");
        if (styleEl && typeof msg.css === "string") styleEl.textContent = msg.css;
        UI?.clearAccentPreviewCss?.();
        state.activeAccentPrefsApi?.sync?.({
          accentLight: state.config.accent_light || "default",
          accentDark: state.config.accent_dark || "default",
          effectiveTheme: state.effectiveTheme,
        });
        renderToolbar();
        if (typeof msg.theme_mode === "string" && state.lastThemeMode !== msg.theme_mode) {
          state.lastThemeMode = msg.theme_mode;
          UI?.announce?.(themeModeLabel(msg.theme_mode));
        }
        break;
      }
      case "themes_reloaded": {
        state.themes = Array.isArray(msg.themes) ? msg.themes : state.themes;
        state.themeWarnings = Array.isArray(msg.theme_warnings) ? msg.theme_warnings : [];
        const styleEl = document.getElementById("cael-theme-css");
        if (styleEl && typeof msg.css === "string") styleEl.textContent = msg.css;
        const themeSel = document.getElementById("pref-color-theme");
        if (themeSel && UI) {
          themeSel.textContent = "";
          UI.orderThemes(state.themes).forEach((t) => {
            const opt = document.createElement("option");
            opt.value = t.id;
            const label = UI.themeDisplayName(t);
            opt.textContent = t.is_user
              ? tStr("caelzip.prefs.theme_custom_suffix", "{name} (Custom)", { name: label })
              : label;
            themeSel.appendChild(opt);
          });
          themeSel.value = state.config.color_theme || "default";
        }
        state.activeThemeActionsApi?.updateWarnings?.(
          state.themeWarnings,
          tStr("common.prefs.theme.reloaded", "Themes reloaded."),
        );
        break;
      }
      case "user_fonts_updated":
        state.userFonts = msg.user_fonts || state.userFonts;
        applyFonts();
        state.activeFontPrefsApi?.updateLists?.({ userFonts: state.userFonts });
        break;
      case "system_fonts_listed":
        state.systemFonts = msg.fonts || state.systemFonts;
        state.loadingSystemFonts = false;
        state.activeFontPrefsApi?.updateLists?.({
          systemFonts: state.systemFonts,
          loadingSystemFonts: false,
        });
        break;
      case "i18n_updated":
        if (I18n && msg.i18n) {
          I18n.init(msg.i18n);
          state.i18nPayload = msg.i18n;
          document.documentElement.lang = I18n.getLocale();
          document.documentElement.dir = I18n.getDir();
          I18n.applyDom(document);
          renderToolbar();
          renderStatusBar();
          renderSummarySidebar();
          if (state.archive) updateSafetyButton();
          const prefsModal = document.getElementById("prefs-modal");
          if (prefsModal && !prefsModal.classList.contains("hidden")) {
            const activeTabBtn = prefsModal.querySelector(
              ".prefs-nav-btn[aria-current='page'], .prefs-nav-btn.active",
            );
            openPrefs(activeTabBtn?.getAttribute("data-prefs-tab") || "language", true);
          }
        }
        break;
      case "update_result":
        state.updateResult = msg.result || null;
        UI?.setUpdateResult?.(msg.result);
        break;
      case "dialog":
        if (UI && msg.spec) {
          UI.openAppDialog(msg.spec, (choice) => {
            postIpc({ action: "dialog_response", id: msg.spec.id, choice });
          });
        }
        break;
      case "toast":
        if (UI && msg.message) UI.showToast(msg.message);
        break;
      default:
        break;
    }
  };

  function trapModalTab(e, modal) {
    const focusables = Array.from(
      modal.querySelectorAll(
        'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ).filter((n) => n.offsetParent !== null);
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  }

  document.addEventListener("keydown", (e) => {
    if (e.key === "Tab") {
      for (const id of ["report-modal", "safety-modal", "create-modal"]) {
        const m = document.getElementById(id);
        if (m && !m.classList.contains("hidden")) {
          trapModalTab(e, m);
          return;
        }
      }
    }
    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    if (mod && !e.altKey && key === "o") {
      e.preventDefault();
      postIpc({ action: "choose_archive" });
    } else if (mod && !e.altKey && key === "n") {
      e.preventDefault();
      openCreateWizard();
    } else if (mod && !e.altKey && key === ",") {
      e.preventDefault();
      openPrefs("appearance");
    } else if (mod && !e.altKey && key === "k") {
      e.preventDefault();
      openPalette();
    } else if (mod && !e.altKey && key === "f") {
      e.preventDefault();
      toggleFindBar(true);
    } else if (mod && !e.altKey && key === "r") {
      e.preventDefault();
      postIpc({ action: "reload" });
    } else if (mod && !e.altKey && (e.key === "=" || e.key === "+")) {
      e.preventDefault();
      stepZoom(10);
    } else if (mod && !e.altKey && e.key === "-") {
      e.preventDefault();
      stepZoom(-10);
    } else if (mod && !e.altKey && e.key === "0") {
      e.preventDefault();
      resetZoom();
    } else if (mod && e.shiftKey && key === "t") {
      e.preventDefault();
      postIpc({ action: "cycle_theme_mode" });
    } else if (mod && e.shiftKey && key === "p") {
      e.preventDefault();
      postIpc({ action: "toggle_always_on_top" });
    } else if (e.key === "F11") {
      e.preventDefault();
      postIpc({ action: "toggle_fullscreen" });
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const wrap = document.getElementById("entry-scroll-wrap");
      if (
        wrap &&
        (document.activeElement === wrap || wrap.contains(document.activeElement)) &&
        state.filteredEntries.length > 0
      ) {
        e.preventDefault();
        const curPos = state.filteredEntries.findIndex((x) => x.index === state.selectedIndex);
        const delta = e.key === "ArrowDown" ? 1 : -1;
        const nextPos = Math.max(
          0,
          Math.min(state.filteredEntries.length - 1, curPos < 0 ? 0 : curPos + delta),
        );
        state.selectedIndex = state.filteredEntries[nextPos].index;
        const top = nextPos * ROW_HEIGHT;
        if (top < wrap.scrollTop) wrap.scrollTop = top;
        else if (top + ROW_HEIGHT > wrap.scrollTop + wrap.clientHeight) {
          wrap.scrollTop = top + ROW_HEIGHT - wrap.clientHeight;
        }
        renderVirtualRows();
      }
    } else if (e.key === "Enter" && state.selectedIndex !== null) {
      const wrap = document.getElementById("entry-scroll-wrap");
      if (wrap && (document.activeElement === wrap || wrap.contains(document.activeElement))) {
        e.preventDefault();
        setPreviewOpen(true);
        requestPreview(state.selectedIndex);
      }
    } else if (e.key === "Escape") {
      for (const id of ["report-modal", "safety-modal", "create-modal"]) {
        const m = document.getElementById(id);
        if (m && !m.classList.contains("hidden")) {
          closeCustomModal(id);
          return;
        }
      }
      if (isFindOpen()) toggleFindBar(false);
    }
  });

  document.getElementById("btn-find-close")?.addEventListener("click", () => toggleFindBar(false));
  document.getElementById("find-input")?.addEventListener("input", (e) => {
    state.filterText = e.target.value || "";
    computeFilteredAndSorted();
  });
  document.getElementById("find-filter")?.addEventListener("change", (e) => {
    state.filterKind = e.target.value || "all";
    computeFilteredAndSorted();
  });
  document.getElementById("entry-scroll-wrap")?.addEventListener("scroll", renderVirtualRows);
  document.querySelectorAll("#entry-header .col-head").forEach((btn) => {
    btn.addEventListener("click", () => {
      const col = btn.dataset.sort;
      if (!col) return;
      if (state.sortCol === col) {
        state.sortAsc = !state.sortAsc;
      } else {
        state.sortCol = col;
        state.sortAsc = true;
      }
      computeFilteredAndSorted();
    });
  });

  document
    .getElementById("btn-empty-open")
    ?.addEventListener("click", () => postIpc({ action: "choose_archive" }));
  document.getElementById("btn-empty-create")?.addEventListener("click", openCreateWizard);
  document
    .getElementById("btn-empty-compare")
    ?.addEventListener("click", () => postIpc({ action: "choose_diff_archive" }));
  document
    .getElementById("btn-compare-active")
    ?.addEventListener("click", () => postIpc({ action: "choose_diff_archive" }));
  document
    .getElementById("btn-clear-recent")
    ?.addEventListener("click", () => postIpc({ action: "clear_recent" }));
  document
    .getElementById("btn-test-archive")
    ?.addEventListener("click", () => postIpc({ action: "test_archive" }));
  document
    .getElementById("btn-safety-report")
    ?.addEventListener("click", () => openSafetyModal(false));
  document.getElementById("btn-extract-all")?.addEventListener("click", triggerExtract);
  document
    .getElementById("btn-toggle-preview")
    ?.addEventListener("click", () => setPreviewOpen(!state.previewOpen));
  document
    .getElementById("btn-preview-close")
    ?.addEventListener("click", () => setPreviewOpen(false));
  document
    .getElementById("btn-cancel-job")
    ?.addEventListener("click", () => postIpc({ action: "cancel_job" }));

  document.addEventListener("visibilitychange", syncRamTimer);

  applyZoom();
  applySidebar();
  applyFonts();
  renderRecentList();
  renderSummarySidebar();
  renderToolbar();
  renderStatusBar();
  syncRamTimer();
  postIpc({ action: "ready" });
})();
