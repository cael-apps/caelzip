use crate::config::AppConfig;
use crate::smart::detect_available_ram_bytes;
use crate::{APP_VERSION, META};
use cael_core::fonts::UserFontsPayload;
use cael_core::i18n::{strip_unsafe_bidi_controls, I18nBootPayload, Localizer};
use cael_core::themes::{load_themes, render_theme_style_payload, ThemeInfo, ThemeWarning};
use cael_core::util::{escape_html_text, strip_bidi_controls};
use cael_shell::appearance::{effective_theme_str, ThemeMode};
use cael_shell::csp::{build_csp, generate_nonce, safe_json_for_script_tag, CspOptions};
use cael_shell::webview::custom_protocol_origin;
use cael_ui::{
    render_html_root_attrs_with_locale, render_shared_overlays_html_i18n, render_skip_link_html,
    render_sr_announcer_html,
};
use serde::Serialize;

#[derive(Serialize)]
struct RecentItem {
    path: String,
    display: String,
}

#[derive(Serialize)]
struct BootPayload<'a> {
    app_name: &'static str,
    version: &'static str,
    description: &'a str,
    repo_url: String,
    license_url: String,
    is_windows: bool,
    available_ram_mb: Option<u64>,
    config: &'a AppConfig,
    effective_theme: &'static str,
    themes: Vec<ThemeInfo>,
    theme_warnings: Vec<ThemeWarning>,
    recent_display: Vec<RecentItem>,
    config_path_display: String,
    themes_dir_display: String,
    custom_css_display: String,
    i18n: I18nBootPayload,
    user_fonts: &'a UserFontsPayload,
}

pub fn build_index_html(
    cfg: &AppConfig,
    system_dark: bool,
    localizer: &Localizer,
    i18n_payload: I18nBootPayload,
    user_fonts: &UserFontsPayload,
) -> String {
    let nonce = generate_nonce();
    let app_origin = custom_protocol_origin(META.slug);
    let csp = build_csp(&CspOptions {
        nonce: &nonce,
        app_origin: &app_origin,
        extra_img_origins: &[],
        allow_remote_https_images: false,
        allow_data_images: true,
        allow_unsafe_inline_styles: true,
    });

    let effective_theme = effective_theme_str(cfg.theme_mode, system_dark);
    let mode_str = match cfg.theme_mode {
        ThemeMode::System => "system",
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    };
    let root_attrs = render_html_root_attrs_with_locale(
        localizer.active_locale(),
        localizer.dir().as_str(),
        effective_theme,
        mode_str,
        cfg.boost_contrast,
        cfg.backdrop_blur,
    );
    let style_css =
        render_theme_style_payload(&META, &cfg.color_theme, &cfg.accent_light, &cfg.accent_dark);
    let t = |key: &str| escape_html_text(&strip_unsafe_bidi_controls(localizer.t(key)));

    let skip_link = render_skip_link_html(
        "#entry-scroll-wrap",
        &strip_unsafe_bidi_controls(localizer.t("caelzip.a11y.skip_to_main")),
    );
    let sr_announcer = render_sr_announcer_html();
    let overlays = render_shared_overlays_html_i18n(
        &strip_unsafe_bidi_controls(localizer.t("common.a11y.context_menu")),
        &strip_unsafe_bidi_controls(localizer.t("common.a11y.command_palette")),
    );

    let recent_display = cfg
        .recent_archives
        .iter()
        .map(|p| RecentItem {
            path: p.clone(),
            display: strip_bidi_controls(p),
        })
        .collect();
    let theme_catalog = load_themes(&META);
    let boot = BootPayload {
        app_name: META.display_name,
        version: APP_VERSION,
        description: localizer.t("caelzip.app.description"),
        repo_url: META.repo_url(),
        license_url: "https://opensource.org/license/mit".to_string(),
        is_windows: cfg!(target_os = "windows"),
        available_ram_mb: detect_available_ram_bytes().map(|b| b / (1024 * 1024)),
        config: cfg,
        effective_theme,
        themes: theme_catalog.themes,
        theme_warnings: theme_catalog.warnings,
        recent_display,
        config_path_display: strip_bidi_controls(&META.config_toml_path().to_string_lossy()),
        themes_dir_display: strip_bidi_controls(&META.themes_dir().to_string_lossy()),
        custom_css_display: strip_bidi_controls(&META.custom_css_path().to_string_lossy()),
        i18n: i18n_payload,
        user_fonts,
    };

    let boot_json = safe_json_for_script_tag(&boot);
    let title = escape_html_text(META.display_name);
    let toolbar_aria = t("caelzip.a11y.toolbar");
    let find_placeholder = t("caelzip.find.placeholder");
    let find_aria = t("caelzip.a11y.find_bar");
    let filter_aria = t("caelzip.find.filter_aria");
    let filter_all = t("caelzip.find.filter_all");
    let filter_files = t("caelzip.find.filter_files");
    let filter_dirs = t("caelzip.find.filter_dirs");
    let filter_flagged = t("caelzip.find.filter_flagged");
    let entries_list_aria = t("caelzip.a11y.entries_list");
    let col_name = t("caelzip.col.name");
    let col_type = t("caelzip.col.type");
    let col_size = t("caelzip.col.size");
    let col_packed = t("caelzip.col.packed");
    let col_saved = t("caelzip.col.saved");
    let col_modified = t("caelzip.col.modified");
    let col_crc_flags = t("caelzip.col.crc_flags");
    let cancel_label = t("common.dialog.cancel");
    let close_label = t("common.dialog.close");
    let empty_subtitle = t("caelzip.empty.subtitle");
    let empty_hint = t("caelzip.empty.hint");
    let btn_open = t("caelzip.action.open_archive");
    let btn_create = t("caelzip.action.create_archive");
    let btn_compare = t("caelzip.action.compare_archives");
    let btn_extract = t("caelzip.action.extract_all");
    let btn_test = t("caelzip.action.test_archive");
    let btn_safety = t("caelzip.action.safety_report");
    let btn_preview = t("caelzip.action.preview");
    let recent_title = t("caelzip.empty.recent");
    let clear_label = t("caelzip.empty.clear");
    let sidebar_title = t("caelzip.sidebar.summary");
    let preview_title = t("caelzip.preview.title");
    let preview_empty = t("caelzip.preview.empty");

    format!(
        r#"<!doctype html>
<html {root_attrs} style="--zoom-scale:{zoom_scale}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="{csp}">
<title>{title}</title>
<link rel="stylesheet" href="/cael/base-tokens.css">
<link rel="stylesheet" href="/cael/chrome.css">
<style id="cael-theme-css">{style_css}</style>
<link rel="stylesheet" href="/app.css">
<script nonce="{nonce}">window.__CAEL_BOOT__ = {boot_json};</script>
</head>
<body>
{skip_link}
{sr_announcer}
<div id="app-root">
  <header id="toolbar" role="toolbar" aria-label="{toolbar_aria}" data-i18n-aria-label="caelzip.a11y.toolbar"></header>

  <div id="find-bar" class="find-bar hidden" role="search" aria-label="{find_aria}" data-i18n-aria-label="caelzip.a11y.find_bar">
    <input id="find-input" type="search" placeholder="{find_placeholder}" data-i18n-placeholder="caelzip.find.placeholder" autocomplete="off" spellcheck="false">
    <select id="find-filter" aria-label="{filter_aria}" data-i18n-aria-label="caelzip.find.filter_aria">
      <option value="all" data-i18n="caelzip.find.filter_all">{filter_all}</option>
      <option value="files" data-i18n="caelzip.find.filter_files">{filter_files}</option>
      <option value="dirs" data-i18n="caelzip.find.filter_dirs">{filter_dirs}</option>
      <option value="flagged" data-i18n="caelzip.find.filter_flagged">{filter_flagged}</option>
    </select>
    <span id="find-count" class="find-count" aria-live="polite"></span>
    <button id="btn-find-close" class="tb-btn" type="button" aria-label="{close_label}" data-i18n-aria-label="common.dialog.close">×</button>
  </div>

  <div id="progress-banner" class="progress-banner hidden" role="status" aria-live="polite">
    <span id="progress-label" class="progress-label"></span>
    <progress id="progress-bar" max="100" value="0"></progress>
    <button id="btn-cancel-job" class="mini-btn cael-btn-danger" type="button" data-i18n="common.dialog.cancel">{cancel_label}</button>
  </div>

  <div id="workspace" class="workspace">
    <aside id="sidebar" class="sidebar" aria-label="{sidebar_title}">
      <h2 class="sidebar-title" data-i18n="caelzip.sidebar.summary">{sidebar_title}</h2>
      <div id="sidebar-summary" class="sidebar-summary"></div>
    </aside>

    <main id="main-pane" class="main-pane" tabindex="-1">
      <section id="empty-state" class="empty-card">
        <img class="empty-icon" src="/icon-128.png" alt="">
        <h1>{title}</h1>
        <p class="empty-subtitle" data-i18n="caelzip.empty.subtitle">{empty_subtitle}</p>
        <div class="empty-actions">
          <button id="btn-empty-open" class="about-btn about-btn-primary" type="button" data-i18n="caelzip.action.open_archive">{btn_open}</button>
          <button id="btn-empty-create" class="about-btn" type="button" data-i18n="caelzip.action.create_archive">{btn_create}</button>
          <button id="btn-empty-compare" class="about-btn" type="button" data-i18n="caelzip.action.compare_archives">{btn_compare}</button>
        </div>
        <p class="empty-hint" data-i18n="caelzip.empty.hint">{empty_hint}</p>
        <div id="recent-section" class="recent-section hidden">
          <div class="recent-header">
            <h2 data-i18n="caelzip.empty.recent">{recent_title}</h2>
            <button id="btn-clear-recent" class="link-btn" type="button" data-i18n="caelzip.empty.clear">{clear_label}</button>
          </div>
          <ul id="recent-list" class="recent-list"></ul>
        </div>
      </section>

      <section id="archive-view" class="archive-view hidden">
        <div class="archive-action-bar">
          <div class="archive-path-wrap">
            <span id="archive-format-badge" class="badge badge-format"></span>
            <span id="archive-motw-badge" class="badge badge-warn hidden">MOTW</span>
            <bdi id="active-archive-path" class="active-archive-path cael-ltr-isolate" dir="ltr"></bdi>
          </div>
          <div class="archive-buttons">
            <button id="btn-safety-report" class="mini-btn" type="button" data-i18n="caelzip.action.safety_report">{btn_safety}</button>
            <button id="btn-test-archive" class="mini-btn" type="button" data-i18n="caelzip.action.test_archive">{btn_test}</button>
            <button id="btn-compare-active" class="mini-btn" type="button" data-i18n="caelzip.action.compare_archives">{btn_compare}</button>
            <button id="btn-toggle-preview" class="mini-btn" type="button" data-i18n="caelzip.action.preview">{btn_preview}</button>
            <button id="btn-extract-all" class="about-btn about-btn-primary" type="button" data-i18n="caelzip.action.extract_all">{btn_extract}</button>
          </div>
        </div>

        <div class="browser-split">
          <div id="entry-scroll-wrap" class="entry-scroll-wrap" dir="ltr" tabindex="0" role="region" aria-label="{entries_list_aria}" data-i18n-aria-label="caelzip.a11y.entries_list">
            <div id="entry-header" class="entry-row entry-header" role="row">
              <button class="col-head col-name" type="button" data-sort="name" data-i18n="caelzip.col.name">{col_name}</button>
              <button class="col-head col-type" type="button" data-sort="kind" data-i18n="caelzip.col.type">{col_type}</button>
              <button class="col-head col-size" type="button" data-sort="size" data-i18n="caelzip.col.size">{col_size}</button>
              <button class="col-head col-packed" type="button" data-sort="packed" data-i18n="caelzip.col.packed">{col_packed}</button>
              <button class="col-head col-ratio" type="button" data-sort="ratio" data-i18n="caelzip.col.saved">{col_saved}</button>
              <button class="col-head col-mtime" type="button" data-sort="mtime" data-i18n="caelzip.col.modified">{col_modified}</button>
              <button class="col-head col-crc" type="button" data-sort="crc" data-i18n="caelzip.col.crc_flags">{col_crc_flags}</button>
            </div>
            <div id="entry-spacer" class="entry-spacer">
              <div id="entry-viewport" class="entry-viewport" role="list"></div>
            </div>
          </div>

          <aside id="preview-drawer" class="preview-drawer hidden" aria-label="{preview_title}">
            <div class="preview-header">
              <h2 data-i18n="caelzip.preview.title">{preview_title}</h2>
              <span id="preview-badge" class="badge hidden"></span>
              <button id="btn-preview-close" class="tb-btn" type="button" aria-label="{close_label}">×</button>
            </div>
            <div id="preview-body" class="preview-body">
              <p class="preview-empty" data-i18n="caelzip.preview.empty">{preview_empty}</p>
            </div>
          </aside>
        </div>
      </section>
    </main>
  </div>

  <footer id="status-bar" role="contentinfo"></footer>

  <div id="create-modal" class="cael-modal-backdrop hidden" aria-modal="true" role="dialog" aria-labelledby="create-modal-title"></div>
  <div id="safety-modal" class="cael-modal-backdrop hidden" aria-modal="true" role="dialog" aria-labelledby="safety-modal-title"></div>
  <div id="report-modal" class="cael-modal-backdrop hidden" aria-modal="true" role="dialog" aria-labelledby="report-modal-title"></div>

  {overlays}
</div>
<script nonce="{nonce}" src="/cael/i18n.js"></script>
<script nonce="{nonce}" src="/cael/chrome.js"></script>
<script nonce="{nonce}" src="/app.js"></script>
</body>
</html>"#,
        zoom_scale = (cfg.zoom_percent as f64) / 100.0,
    )
}
