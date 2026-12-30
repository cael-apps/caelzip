(() => {
  "use strict";

  const ALL_LOCALES = window.__MOCK_LOCALES || {};
  const THEMES = Array.isArray(window.__MOCK_THEMES) ? window.__MOCK_THEMES : [];

  const M = {
    calls: [],
    config: {
      theme_mode: "system",
      color_theme: "default",
      accent_light: "default",
      accent_dark: "default",
      language: "system",
      ui_font: "default",
      mono_font: "default",
      boost_contrast: false,
      backdrop_blur: false,
      match_titlebar_color: true,
      mica_backdrop: false,
      gpu_acceleration: false,
      show_ram_metrics: false,
      always_on_top: false,
      sidebar_open: true,
      sidebar_width: 260,
      zoom_percent: 100,
      smart_auto_store: true,
      smart_similarity_sort: true,
      smart_zstd_long: true,
      zstd_long_ram_mb: 128,
      duplicate_policy: "safe_skip",
      max_extract_bytes: 17179869184,
      max_extract_entries: 100000,
      max_ratio: 200,
      recent_archives: [],
    },
    themes: THEMES.map((t) => ({ id: t.id, name: t.name, is_user: Boolean(t.is_user) })),
    themeWarnings: [],
    userFonts: { generation: 1, families: [], faces: [], warnings: [] },
    systemFonts: { all: ["Arial", "Georgia", "Segoe UI"], monospace: ["Consolas", "Courier New"] },
    systemDark: false,
  };
  window.__MOCK = M;

  function emit(msg) {
    setTimeout(() => {
      if (typeof window.__CAEL_HANDLE_MESSAGE__ === "function") {
        window.__CAEL_HANDLE_MESSAGE__(msg);
      }
    }, 0);
  }

  M.emitSampleArchive = () => {
    emit({
      type: "archive_loaded",
      session_gen: 1,
      archive: {
        archive_path: "sample.tar.zst",
        archive_display: "sample.tar.zst",
        archive_size_bytes: 4096,
        format: "tar_zst",
        format_label: "TAR.ZST",
        entries: [
          {
            index: 0,
            path: "docs/readme.txt",
            display_name: "docs/readme.txt",
            kind: "file",
            size: 1200,
            compressed_size: 400,
            ratio_percent: 67,
            mtime: "2026-12-29T12:00:00Z",
            crc32: "DEADBEEF",
            method: "TAR.ZST",
            link_target: null,
            invalid_utf8: false,
            suspicious: false,
            duplicate_skip: false,
            flags: [],
          },
          {
            index: 1,
            path: "web/index.html",
            display_name: "web/index.html",
            kind: "file",
            size: 256,
            compressed_size: 180,
            ratio_percent: 30,
            mtime: "2026-12-29T12:00:00Z",
            crc32: "CAFEBABE",
            method: "TAR.ZST",
            link_target: null,
            invalid_utf8: false,
            suspicious: false,
            duplicate_skip: false,
            flags: [],
          },
          {
            index: 2,
            path: "../escape.txt",
            display_name: "../escape.txt",
            kind: "file",
            size: 64,
            compressed_size: 64,
            ratio_percent: 0,
            mtime: null,
            crc32: null,
            method: "TAR.ZST",
            link_target: null,
            invalid_utf8: false,
            suspicious: true,
            duplicate_skip: false,
            flags: ["zip_slip"],
          },
        ],
        preflight: {
          total_entries: 3,
          file_count: 3,
          dir_count: 0,
          link_count: 0,
          total_declared_bytes: 1520,
          total_compressed_bytes: 644,
          overall_ratio: 2.36,
          has_motw: true,
          blocked_count: 1,
          warning_count: 0,
          duplicate_count: 0,
          invalid_utf8_count: 0,
          flags: [
            {
              kind: "zip_slip",
              severity: "block",
              entry_path: "../escape.txt",
              detail: "Path traversal ('..') is blocked.",
            },
          ],
        },
      },
    });
  };

  function themeCssFor(id) {
    const found = THEMES.find((t) => t.id === id) || THEMES[0];
    return found && typeof found.css === "string" ? found.css : "";
  }

  function resolveEffective() {
    if (M.config.theme_mode === "dark") return "dark";
    if (M.config.theme_mode === "light") return "light";
    return M.systemDark ? "dark" : "light";
  }

  function emitThemeApplied() {
    emit({
      type: "theme_applied",
      effective_theme: resolveEffective(),
      theme_mode: M.config.theme_mode,
      color_theme: M.config.color_theme,
      boost_contrast: M.config.boost_contrast,
      backdrop_blur: M.config.backdrop_blur,
      css: themeCssFor(M.config.color_theme),
    });
  }

  function localePayloadFor(lang) {
    const code = !lang || lang === "system" ? "en-US" : lang;
    const base = ALL_LOCALES[code] || ALL_LOCALES["en-US"];
    if (!base) return null;
    return { ...base, config_language: lang || "system" };
  }

  window.ipc = {
    postMessage: (raw) => {
      let msg = null;
      try {
        msg = JSON.parse(raw);
      } catch (_err) {
        return;
      }
      if (!msg || typeof msg.action !== "string") return;
      M.calls.push(msg);

      switch (msg.action) {
        case "ready":
        case "reload": {
          emit({ type: "config_updated", config: { ...M.config } });
          break;
        }
        case "preview_entry": {
          emit({
            type: "preview_result",
            session_gen: msg.session_gen,
            preview: {
              kind: "text",
              entry_path: "web/index.html",
              content: "<script>alert(1)</script>",
              truncated: false,
              total_bytes: 25,
              is_markup_escaped: true,
            },
          });
          break;
        }
        case "set_pref": {
          const k = msg.key;
          M.config[k] = msg.value;
          emit({ type: "config_updated", config: { ...M.config } });
          if (
            k === "theme_mode" ||
            k === "color_theme" ||
            k === "accent_light" ||
            k === "accent_dark" ||
            k === "boost_contrast" ||
            k === "backdrop_blur"
          ) {
            emitThemeApplied();
          }
          break;
        }
        case "cycle_theme_mode": {
          M.config.theme_mode =
            M.config.theme_mode === "system"
              ? "light"
              : M.config.theme_mode === "light"
                ? "dark"
                : "system";
          emit({ type: "config_updated", config: { ...M.config } });
          emitThemeApplied();
          break;
        }
        case "toggle_always_on_top": {
          M.config.always_on_top = !M.config.always_on_top;
          emit({ type: "config_updated", config: { ...M.config } });
          break;
        }
        case "reload_themes": {
          emit({
            type: "themes_reloaded",
            themes: M.themes.map((t) => ({ ...t })),
            theme_warnings: M.themeWarnings.map((w) => ({ ...w })),
            css: themeCssFor(M.config.color_theme),
          });
          break;
        }
        case "list_fonts": {
          emit({ type: "system_fonts_listed", fonts: M.systemFonts });
          break;
        }
        case "reload_fonts": {
          emit({ type: "user_fonts_updated", user_fonts: M.userFonts });
          break;
        }
        case "set_language": {
          M.config.language = msg.language || "system";
          emit({ type: "config_updated", config: { ...M.config } });
          const i18n = localePayloadFor(M.config.language);
          if (i18n) emit({ type: "i18n_updated", i18n });
          break;
        }
        case "reload_locales": {
          const i18n = localePayloadFor(M.config.language);
          if (i18n) emit({ type: "i18n_updated", i18n });
          break;
        }
        case "check_updates": {
          emit({
            type: "update_result",
            result: {
              status: "up_to_date",
              message: "You are up to date (v0.1.0).",
              retry_after_secs: 30,
            },
          });
          break;
        }
        case "request_ram_metrics": {
          emit({
            type: "ram_metrics",
            metrics: {
              app_bytes: 12_000_000,
              webview_bytes: 28_000_000,
              total_bytes: 40_000_000,
              webview_processes: 1,
            },
          });
          break;
        }
        default:
          break;
      }
    },
  };
})();
