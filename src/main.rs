#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cael_core::app_meta::AppMeta;
use cael_core::fonts::{list_system_fonts, sanitize_font_pref, UserFontStore};
use cael_core::i18n::{sanitize_config_language, write_exported_locale_atomic};
use cael_core::metrics::sample_memory_metrics;
use cael_core::single_instance;
use cael_core::themes::{
    build_export_theme_css, invalidate_themes_cache, load_themes, render_theme_style_payload,
    sanitize_accent_pref, sanitize_theme_id, write_exported_theme_atomic,
};
use cael_core::updater::check_for_updates;
use cael_core::util::{ensure_safe_dir, strip_bidi_controls};
use cael_core::windows_assoc;
use cael_shell::appearance::{apply_window_appearance, effective_theme_str, ThemeMode};
use cael_shell::config_store::{load_from, DebouncedConfigWriter};
use cael_shell::dialog::{AppDialogSpec, PendingDialogGuard};
use cael_shell::protocol::{build_asset_response, resolve_cael_asset};
#[cfg(target_os = "windows")]
use cael_shell::webview::build_webview2_browser_args;
use cael_shell::webview::{
    cleanup_stale_ephemeral_profiles, init_linux_webkit_env_pre_threads, prepare_web_context,
    WebViewLaunchOptions,
};
use cael_shell::window::{
    build_zero_flash_window, toggle_always_on_top, window_hwnd, WindowGeometry,
    ZeroFlashWindowOptions, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
};
use caelzip::archive::{
    create_archive, extract_archive, inspect_archive, preview_entry, test_archive, ArchiveFormat,
    CreateOptions, ExtractOptions, SmartCompressionOptions,
};
use caelzip::config::{
    AppConfig, DuplicatePolicy, MAX_MAX_EXTRACT_BYTES, MAX_MAX_RATIO, MAX_ZOOM_PERCENT,
    MAX_ZSTD_RAM_MB, MIN_MAX_EXTRACT_BYTES, MIN_MAX_RATIO, MIN_ZOOM_PERCENT, MIN_ZSTD_RAM_MB,
};
use caelzip::diff::diff_archives;
use caelzip::html::build_index_html;
use caelzip::i18n::{build_export_locale_json, load_runtime_i18n};
use caelzip::ipc::{build_push_script, parse_ipc_request, AppEvent, IpcRequest, ServerMessage};
use caelzip::safety::SafetyLimits;
use caelzip::{APP_VERSION, META};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::Fullscreen;
use wry::http::{header, Response, StatusCode};
use wry::WebViewBuilder;

const ICON_64_RGBA: &[u8] = include_bytes!("../assets/icon_64.rgba");
const ICON_128_PNG: &[u8] = include_bytes!("../assets/icon-128.png");
const APP_CSS: &str = include_str!("../assets/app.css");
const APP_JS: &str = include_str!("../assets/app.js");

enum PendingDialogKind {
    ExternalLink(String),
}

fn theme_mode_str(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => "system",
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    }
}

fn is_allowed_protocol_navigation(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://caelzip.localhost") || lower.starts_with("caelzip://localhost")
}

fn build_http_response(
    status: StatusCode,
    content_type: &str,
    body: Vec<u8>,
) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(Cow::Owned(body))
        .expect("build HTTP response")
}

fn push_msg(wv: &wry::WebView, msg: &ServerMessage<'_>) {
    let _ = wv.evaluate_script(&build_push_script(msg));
}

fn ensure_file_exists_with_comment(path: &Path, header_comment: &str) {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, header_comment);
    }
}

fn parse_cli_args() -> (bool, Option<String>) {
    let mut new_window = false;
    let mut initial_path = None;
    for arg in std::env::args_os().skip(1) {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "-h" | "--help" => {
                println!(
                    "{} v{}\n{}\n\nUSAGE:\n  {} [--new-window | -h | -V] [archive_path]",
                    META.display_name, APP_VERSION, META.description, META.slug
                );
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("{} {}", META.display_name, APP_VERSION);
                std::process::exit(0);
            }
            "--new-window" => new_window = true,
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                std::process::exit(2);
            }
            path_arg => {
                if initial_path.is_none() {
                    initial_path = Some(path_arg.to_string());
                }
            }
        }
    }
    (new_window, initial_path)
}

fn safe_scale_factor(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn clamp_geometry_to_monitor(
    geom: &mut WindowGeometry,
    monitor_logical_w: u32,
    monitor_logical_h: u32,
) {
    let max_w = monitor_logical_w.max(MIN_WINDOW_WIDTH);
    let max_h = monitor_logical_h.max(MIN_WINDOW_HEIGHT);
    geom.width = geom.width.map(|w| w.clamp(MIN_WINDOW_WIDTH, max_w));
    geom.height = geom.height.map(|h| h.clamp(MIN_WINDOW_HEIGHT, max_h));
}

fn clamp_config_window_to_monitors<T>(
    event_loop: &tao::event_loop::EventLoop<T>,
    geom: &mut WindowGeometry,
) {
    geom.clamp();
    let target_monitor = match (geom.x, geom.y) {
        (Some(x), Some(y)) => event_loop.available_monitors().find(|m| {
            let mp = m.position();
            let ms = m.size();
            x >= mp.x - 16
                && x < mp.x + ms.width as i32 - 80
                && y >= mp.y - 16
                && y < mp.y + ms.height as i32 - 60
        }),
        _ => None,
    }
    .or_else(|| event_loop.primary_monitor())
    .or_else(|| event_loop.available_monitors().next());
    if let Some(m) = target_monitor {
        let logical = m
            .size()
            .to_logical::<u32>(safe_scale_factor(m.scale_factor()));
        clamp_geometry_to_monitor(geom, logical.width, logical.height);
    }
}

fn save_window_geometry(
    window: &tao::window::Window,
    current: &WindowGeometry,
    writer: &DebouncedConfigWriter<AppConfig>,
) {
    if window.is_minimized() {
        return;
    }
    let maximized = window.is_maximized();
    let mut next = current.clone();
    next.maximized = maximized;
    if !maximized {
        if let Ok(pos) = window.outer_position() {
            if pos.x > -30000 && pos.y > -30000 {
                next.x = Some(pos.x);
                next.y = Some(pos.y);
            }
        }
        let logical = window
            .inner_size()
            .to_logical::<u32>(safe_scale_factor(window.scale_factor()));
        if logical.width >= MIN_WINDOW_WIDTH && logical.height >= MIN_WINDOW_HEIGHT {
            next.width = Some(logical.width);
            next.height = Some(logical.height);
        }
    }
    next.clamp();
    writer.schedule(move |c| c.window = next);
}

fn main() {
    let (new_window, initial_path) = parse_cli_args();

    let cfg_path = META.config_toml_path();
    let mut cfg: AppConfig = load_from(&cfg_path);

    // Must run BEFORE spawning background threads or initializing GTK on Linux.
    init_linux_webkit_env_pre_threads(cfg.gpu_acceleration);

    let pipe_name = single_instance::default_pipe_name(&META);
    if !new_window
        && single_instance::try_forward_to_existing(
            &pipe_name,
            initial_path.as_deref().map(Path::new),
        )
    {
        return;
    }

    cleanup_stale_ephemeral_profiles(&META);

    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    if !new_window {
        let ipc_proxy = proxy.clone();
        single_instance::start_listener(&META, pipe_name, move |path| {
            if let Some(p) = path {
                let _ = ipc_proxy
                    .send_event(AppEvent::OpenExternalPath(p.to_string_lossy().to_string()));
            } else {
                let _ = ipc_proxy.send_event(AppEvent::FocusWindow);
            }
        });
    }

    clamp_config_window_to_monitors(&event_loop, &mut cfg.window);

    let window = build_zero_flash_window(
        &event_loop,
        &ZeroFlashWindowOptions {
            title: META.display_name,
            default_size: (1180, 760),
            geometry: &cfg.window,
            always_on_top: cfg.always_on_top,
            icon_rgba64: Some(ICON_64_RGBA),
        },
    )
    .expect("create main window");

    let hwnd = window_hwnd(&window);
    let system_dark = windows_assoc::is_system_dark_mode();
    let bg_rgb = apply_window_appearance(
        hwnd,
        &META,
        cfg.theme_mode,
        &cfg.color_theme,
        system_dark,
        cfg.match_titlebar_color,
        cfg.mica_backdrop,
    );

    let launch_opts = WebViewLaunchOptions {
        ephemeral: true,
        gpu_acceleration: cfg.gpu_acceleration,
        devtools: cfg!(debug_assertions),
    };
    let (mut web_context, mut ephemeral_guard) = prepare_web_context(&META, &launch_opts);

    let initial_cfg_snapshot = cfg.clone();
    let (mut localizer, _initial_i18n) = load_runtime_i18n(&cfg.language);
    let shared_language = Arc::new(Mutex::new(cfg.language.clone()));
    let proto_language = Arc::clone(&shared_language);
    let user_fonts = Arc::new(UserFontStore::new());
    user_fonts.reload(&META.fonts_dir(), &AppMeta::shared_fonts_dir());
    let proto_user_fonts = Arc::clone(&user_fonts);
    let ipc_proxy = proxy.clone();

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_background_color((bg_rgb.0, bg_rgb.1, bg_rgb.2, 255))
        .with_devtools(launch_opts.devtools)
        .with_custom_protocol(META.slug.to_string(), move |_id, request| {
            let path = request.uri().path();
            if let Some(asset) = resolve_cael_asset(path, Some(&proto_user_fonts)) {
                return build_asset_response(200, asset.mime, asset.bytes);
            }
            match path {
                "/" | "/index.html" => {
                    let current_lang = proto_language
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_else(|_| initial_cfg_snapshot.language.clone());
                    let (proto_loc, proto_i18n) = load_runtime_i18n(&current_lang);
                    let mut cfg_snap = initial_cfg_snapshot.clone();
                    cfg_snap.language = current_lang;
                    let fonts_snap = proto_user_fonts.snapshot();
                    let html = build_index_html(
                        &cfg_snap,
                        windows_assoc::is_system_dark_mode(),
                        &proto_loc,
                        proto_i18n,
                        &fonts_snap,
                    );
                    build_http_response(
                        StatusCode::OK,
                        "text/html; charset=utf-8",
                        html.into_bytes(),
                    )
                }
                "/app.css" => build_http_response(
                    StatusCode::OK,
                    "text/css; charset=utf-8",
                    APP_CSS.as_bytes().to_vec(),
                ),
                "/app.js" => build_http_response(
                    StatusCode::OK,
                    "application/javascript; charset=utf-8",
                    APP_JS.as_bytes().to_vec(),
                ),
                "/icon-128.png" => {
                    build_http_response(StatusCode::OK, "image/png", ICON_128_PNG.to_vec())
                }
                _ => build_http_response(
                    StatusCode::NOT_FOUND,
                    "text/plain; charset=utf-8",
                    b"Not found".to_vec(),
                ),
            }
        })
        .with_ipc_handler(move |req| {
            let uri_str = req.uri().to_string();
            if is_allowed_protocol_navigation(&uri_str) {
                if let Some(parsed) = parse_ipc_request(req.body()) {
                    let _ = ipc_proxy.send_event(AppEvent::Ipc(parsed));
                }
            }
        })
        .with_incognito(launch_opts.ephemeral)
        .with_drag_drop_handler(|_| false)
        .with_navigation_handler(|url| is_allowed_protocol_navigation(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);

    #[cfg(target_os = "windows")]
    {
        use wry::WebViewBuilderExtWindows;
        let browser_args = build_webview2_browser_args(cfg.gpu_acceleration);
        builder = builder
            .with_additional_browser_args(&browser_args)
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
            .with_theme(cael_shell::appearance::to_wry_theme(cfg.theme_mode));
    }

    let start_url = if cfg!(target_os = "windows") {
        "http://caelzip.localhost/"
    } else {
        "caelzip://localhost/"
    };
    let webview = builder
        .with_url(start_url)
        .build(&window)
        .expect("build webview");

    #[cfg(target_os = "windows")]
    cael_shell::webview::tune_webview2_runtime(&webview);

    let cfg_writer = DebouncedConfigWriter::<AppConfig>::new(cfg_path);
    let mut pending_dialogs = PendingDialogGuard::<PendingDialogKind>::new();
    let mut webview_opt = Some(webview);
    let mut web_context_opt = Some(web_context);
    let mut window_shown = false;

    let mut active_archive: Option<PathBuf> = None;
    let mut session_gen: u64 = 0;
    let mut next_job_id: u64 = 1;
    let mut active_job: Option<(u64, Arc<AtomicBool>)> = None;
    let mut pending_open = initial_path;

    let start_inspect =
        |path_str: String,
         wv: &wry::WebView,
         cfg: &mut AppConfig,
         cfg_writer: &DebouncedConfigWriter<AppConfig>,
         active_archive: &mut Option<PathBuf>,
         session_gen: &mut u64,
         next_job_id: &mut u64,
         active_job: &mut Option<(u64, Arc<AtomicBool>)>,
         proxy: &tao::event_loop::EventLoopProxy<AppEvent>| {
            if let Some((_, c)) = active_job.take() {
                c.store(true, Ordering::Relaxed);
            }
            let p = PathBuf::from(&path_str);
            *active_archive = Some(p.clone());
            *session_gen = session_gen.wrapping_add(1);
            let jid = *next_job_id;
            *next_job_id += 1;
            let cancel = Arc::new(AtomicBool::new(false));
            *active_job = Some((jid, cancel));
            cfg.record_recent(&path_str);
            let recents = cfg.recent_archives.clone();
            cfg_writer.schedule(move |c| c.recent_archives = recents);
            let limits = SafetyLimits::from_config(cfg);
            push_msg(
                wv,
                &ServerMessage::JobStarted {
                    job_id: jid,
                    kind: "inspect",
                },
            );
            let ev_proxy = proxy.clone();
            let _ = std::thread::Builder::new()
                .name("caelzip-inspect".to_string())
                .spawn(move || {
                    let res = inspect_archive(&p, &limits).map_err(|e| e.message());
                    let _ = ev_proxy.send_event(AppEvent::ArchiveInspected {
                        job_id: jid,
                        result: res,
                    });
                });
        };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::NewEvents(StartCause::Init) => {
                if !window_shown {
                    window.set_visible(true);
                    window_shown = true;
                }
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::Resized(phys_size) => {
                    if !window.is_maximized() && !window.is_minimized() {
                        let logical =
                            phys_size.to_logical::<u32>(safe_scale_factor(window.scale_factor()));
                        if logical.width >= MIN_WINDOW_WIDTH && logical.height >= MIN_WINDOW_HEIGHT
                        {
                            cfg.window.width = Some(logical.width);
                            cfg.window.height = Some(logical.height);
                        }
                    }
                }
                WindowEvent::Moved(pos) => {
                    if !window.is_maximized()
                        && !window.is_minimized()
                        && pos.x > -30000
                        && pos.y > -30000
                    {
                        cfg.window.x = Some(pos.x);
                        cfg.window.y = Some(pos.y);
                    }
                }
                WindowEvent::CloseRequested => {
                    if let Some((_, c)) = active_job.take() {
                        c.store(true, Ordering::Relaxed);
                    }
                    save_window_geometry(&window, &cfg.window, &cfg_writer);
                    *control_flow = ControlFlow::Exit;
                }
                WindowEvent::ThemeChanged(_) => {
                    let _ = proxy.send_event(AppEvent::SystemThemeChanged);
                }
                _ => {}
            },
            Event::UserEvent(app_event) => {
                let Some(ref wv) = webview_opt else {
                    return;
                };
                match app_event {
                    AppEvent::FocusWindow => {
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    AppEvent::SystemThemeChanged => {
                        let sys_dark = windows_assoc::is_system_dark_mode();
                        let bg_rgb = apply_window_appearance(
                            hwnd,
                            &META,
                            cfg.theme_mode,
                            &cfg.color_theme,
                            sys_dark,
                            cfg.match_titlebar_color,
                            cfg.mica_backdrop,
                        );
                        let _ = wv.set_background_color((bg_rgb.0, bg_rgb.1, bg_rgb.2, 255));
                        #[cfg(target_os = "windows")]
                        {
                            use wry::WebViewExtWindows;
                            let _ =
                                wv.set_theme(cael_shell::appearance::to_wry_theme(cfg.theme_mode));
                        }
                        let css = render_theme_style_payload(
                            &META,
                            &cfg.color_theme,
                            &cfg.accent_light,
                            &cfg.accent_dark,
                        );
                        push_msg(
                            wv,
                            &ServerMessage::ThemeApplied {
                                effective_theme: effective_theme_str(cfg.theme_mode, sys_dark),
                                theme_mode: theme_mode_str(cfg.theme_mode),
                                color_theme: &cfg.color_theme,
                                boost_contrast: cfg.boost_contrast,
                                backdrop_blur: cfg.backdrop_blur,
                                css: &css,
                            },
                        );
                    }
                    AppEvent::OpenExternalPath(p) => {
                        window.set_minimized(false);
                        window.set_focus();
                        start_inspect(
                            p,
                            wv,
                            &mut cfg,
                            &cfg_writer,
                            &mut active_archive,
                            &mut session_gen,
                            &mut next_job_id,
                            &mut active_job,
                            &proxy,
                        );
                    }
                    AppEvent::JobProgress { job_id, snapshot } => {
                        if active_job.as_ref().is_some_and(|(id, _)| *id == job_id) {
                            push_msg(
                                wv,
                                &ServerMessage::JobProgress {
                                    job_id,
                                    snapshot: &snapshot,
                                },
                            );
                        }
                    }
                    AppEvent::ArchiveInspected { job_id, result } => {
                        if !active_job.as_ref().is_some_and(|(id, _)| *id == job_id) {
                            return;
                        }
                        active_job = None;
                        push_msg(wv, &ServerMessage::JobFinished { job_id });
                        match result {
                            Ok(archive) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveLoaded {
                                        session_gen,
                                        archive: &archive,
                                    },
                                );
                                push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                            }
                            Err(detail) => {
                                active_archive = None;
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveError {
                                        title: "Could not open archive".to_string(),
                                        detail: strip_bidi_controls(&detail),
                                    },
                                );
                            }
                        }
                    }
                    AppEvent::PreviewLoaded {
                        job_id: _,
                        session_gen: sg,
                        result,
                    } => {
                        if sg != session_gen {
                            return;
                        }
                        match result {
                            Ok(preview) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::PreviewResult {
                                        session_gen: sg,
                                        preview: &preview,
                                    },
                                );
                            }
                            Err(detail) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::Toast {
                                        message: strip_bidi_controls(&detail),
                                    },
                                );
                            }
                        }
                    }
                    AppEvent::ExtractFinished { job_id, result } => {
                        if !active_job.as_ref().is_some_and(|(id, _)| *id == job_id) {
                            return;
                        }
                        active_job = None;
                        push_msg(wv, &ServerMessage::JobFinished { job_id });
                        match result {
                            Ok(report) => {
                                push_msg(wv, &ServerMessage::ExtractReport { report: &report });
                            }
                            Err(detail) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveError {
                                        title: "Extraction stopped".to_string(),
                                        detail: strip_bidi_controls(&detail),
                                    },
                                );
                            }
                        }
                    }
                    AppEvent::CreateFinished { job_id, result } => {
                        if !active_job.as_ref().is_some_and(|(id, _)| *id == job_id) {
                            return;
                        }
                        active_job = None;
                        push_msg(wv, &ServerMessage::JobFinished { job_id });
                        match result {
                            Ok(report) => {
                                push_msg(wv, &ServerMessage::CreateReport { report: &report });
                            }
                            Err(detail) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveError {
                                        title: "Archive creation failed".to_string(),
                                        detail: strip_bidi_controls(&detail),
                                    },
                                );
                            }
                        }
                    }
                    AppEvent::TestFinished { job_id, result } => {
                        if !active_job.as_ref().is_some_and(|(id, _)| *id == job_id) {
                            return;
                        }
                        active_job = None;
                        push_msg(wv, &ServerMessage::JobFinished { job_id });
                        match result {
                            Ok(report) => {
                                push_msg(wv, &ServerMessage::TestReport { report: &report });
                            }
                            Err(detail) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveError {
                                        title: "Archive test failed".to_string(),
                                        detail: strip_bidi_controls(&detail),
                                    },
                                );
                            }
                        }
                    }
                    AppEvent::DiffFinished { job_id, result } => {
                        if !active_job.as_ref().is_some_and(|(id, _)| *id == job_id) {
                            return;
                        }
                        active_job = None;
                        push_msg(wv, &ServerMessage::JobFinished { job_id });
                        match result {
                            Ok(report) => {
                                push_msg(wv, &ServerMessage::DiffReport { report: &report });
                            }
                            Err(detail) => {
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveError {
                                        title: "Archive comparison failed".to_string(),
                                        detail: strip_bidi_controls(&detail),
                                    },
                                );
                            }
                        }
                    }
                    AppEvent::UpdateChecked(result) => {
                        push_msg(wv, &ServerMessage::UpdateResult { result: &result });
                    }
                    AppEvent::FontsListed(fonts) => {
                        push_msg(wv, &ServerMessage::SystemFontsListed { fonts });
                    }
                    AppEvent::Ipc(req) => match req {
                        IpcRequest::Ready => {
                            push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                            if let Some(p) = pending_open.take() {
                                start_inspect(
                                    p,
                                    wv,
                                    &mut cfg,
                                    &cfg_writer,
                                    &mut active_archive,
                                    &mut session_gen,
                                    &mut next_job_id,
                                    &mut active_job,
                                    &proxy,
                                );
                            }
                        }
                        IpcRequest::Reload => {
                            if let Some(ref cur) = active_archive {
                                let p = cur.to_string_lossy().to_string();
                                start_inspect(
                                    p,
                                    wv,
                                    &mut cfg,
                                    &cfg_writer,
                                    &mut active_archive,
                                    &mut session_gen,
                                    &mut next_job_id,
                                    &mut active_job,
                                    &proxy,
                                );
                            } else {
                                push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                            }
                        }
                        IpcRequest::ChooseArchive => {
                            if let Some(picked) = rfd::FileDialog::new()
                                .add_filter(
                                    "Archives",
                                    &[
                                        "zip", "7z", "tar", "tgz", "gz", "zst", "tzst", "bz2",
                                        "xz", "rar",
                                    ],
                                )
                                .pick_file()
                            {
                                start_inspect(
                                    picked.to_string_lossy().to_string(),
                                    wv,
                                    &mut cfg,
                                    &cfg_writer,
                                    &mut active_archive,
                                    &mut session_gen,
                                    &mut next_job_id,
                                    &mut active_job,
                                    &proxy,
                                );
                            }
                        }
                        IpcRequest::OpenArchive { path } => {
                            start_inspect(
                                path,
                                wv,
                                &mut cfg,
                                &cfg_writer,
                                &mut active_archive,
                                &mut session_gen,
                                &mut next_job_id,
                                &mut active_job,
                                &proxy,
                            );
                        }
                        IpcRequest::ClearRecent => {
                            cfg.recent_archives.clear();
                            cfg_writer.schedule(|c| c.recent_archives.clear());
                            push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                        }
                        IpcRequest::PreviewEntry {
                            index,
                            session_gen: sg,
                        } => {
                            if sg != session_gen {
                                return;
                            }
                            let Some(arch) = active_archive.clone() else {
                                return;
                            };
                            let limits = SafetyLimits::from_config(&cfg);
                            let ev_proxy = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-preview".to_string())
                                .spawn(move || {
                                    let res = preview_entry(&arch, index, &limits)
                                        .map_err(|e| e.message());
                                    let _ = ev_proxy.send_event(AppEvent::PreviewLoaded {
                                        job_id: 0,
                                        session_gen: sg,
                                        result: res,
                                    });
                                });
                        }
                        IpcRequest::ChooseExtractDest {
                            duplicate_policy,
                            selected_indices,
                        } => {
                            if active_archive.is_none() {
                                return;
                            }
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                let arch = active_archive.clone().unwrap();
                                let pol = duplicate_policy.unwrap_or(cfg.duplicate_policy);
                                let opts = ExtractOptions {
                                    duplicate_policy: pol,
                                    selected_indices,
                                };
                                let limits = SafetyLimits::from_config(&cfg);
                                if let Some((_, c)) = active_job.take() {
                                    c.store(true, Ordering::Relaxed);
                                }
                                let jid = next_job_id;
                                next_job_id += 1;
                                let cancel = Arc::new(AtomicBool::new(false));
                                active_job = Some((jid, Arc::clone(&cancel)));
                                push_msg(
                                    wv,
                                    &ServerMessage::JobStarted {
                                        job_id: jid,
                                        kind: "extract",
                                    },
                                );
                                let ev_proxy = proxy.clone();
                                let _ = std::thread::Builder::new()
                                    .name("caelzip-extract".to_string())
                                    .spawn(move || {
                                        let p_proxy = ev_proxy.clone();
                                        let res = extract_archive(
                                            &arch,
                                            &folder,
                                            &opts,
                                            &limits,
                                            &cancel,
                                            |snap| {
                                                let _ = p_proxy.send_event(AppEvent::JobProgress {
                                                    job_id: jid,
                                                    snapshot: snap,
                                                });
                                            },
                                        )
                                        .map_err(|e| e.message());
                                        let _ = ev_proxy.send_event(AppEvent::ExtractFinished {
                                            job_id: jid,
                                            result: res,
                                        });
                                    });
                            }
                        }
                        IpcRequest::ExtractArchive {
                            dest_dir,
                            duplicate_policy,
                            selected_indices,
                        } => {
                            let Some(arch) = active_archive.clone() else {
                                return;
                            };
                            let opts = ExtractOptions {
                                duplicate_policy: duplicate_policy.unwrap_or(cfg.duplicate_policy),
                                selected_indices,
                            };
                            let limits = SafetyLimits::from_config(&cfg);
                            if let Some((_, c)) = active_job.take() {
                                c.store(true, Ordering::Relaxed);
                            }
                            let jid = next_job_id;
                            next_job_id += 1;
                            let cancel = Arc::new(AtomicBool::new(false));
                            active_job = Some((jid, Arc::clone(&cancel)));
                            push_msg(
                                wv,
                                &ServerMessage::JobStarted {
                                    job_id: jid,
                                    kind: "extract",
                                },
                            );
                            let dest = PathBuf::from(dest_dir);
                            let ev_proxy = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-extract".to_string())
                                .spawn(move || {
                                    let p_proxy = ev_proxy.clone();
                                    let res = extract_archive(
                                        &arch,
                                        &dest,
                                        &opts,
                                        &limits,
                                        &cancel,
                                        |snap| {
                                            let _ = p_proxy.send_event(AppEvent::JobProgress {
                                                job_id: jid,
                                                snapshot: snap,
                                            });
                                        },
                                    )
                                    .map_err(|e| e.message());
                                    let _ = ev_proxy.send_event(AppEvent::ExtractFinished {
                                        job_id: jid,
                                        result: res,
                                    });
                                });
                        }
                        IpcRequest::TestArchive => {
                            let Some(arch) = active_archive.clone() else {
                                return;
                            };
                            let limits = SafetyLimits::from_config(&cfg);
                            if let Some((_, c)) = active_job.take() {
                                c.store(true, Ordering::Relaxed);
                            }
                            let jid = next_job_id;
                            next_job_id += 1;
                            let cancel = Arc::new(AtomicBool::new(false));
                            active_job = Some((jid, Arc::clone(&cancel)));
                            push_msg(
                                wv,
                                &ServerMessage::JobStarted {
                                    job_id: jid,
                                    kind: "test",
                                },
                            );
                            let ev_proxy = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-test".to_string())
                                .spawn(move || {
                                    let p_proxy = ev_proxy.clone();
                                    let res = test_archive(&arch, &limits, &cancel, |snap| {
                                        let _ = p_proxy.send_event(AppEvent::JobProgress {
                                            job_id: jid,
                                            snapshot: snap,
                                        });
                                    })
                                    .map_err(|e| e.message());
                                    let _ = ev_proxy.send_event(AppEvent::TestFinished {
                                        job_id: jid,
                                        result: res,
                                    });
                                });
                        }
                        IpcRequest::ChooseCreateSources { include_dirs } => {
                            let picked = if include_dirs {
                                rfd::FileDialog::new().pick_folders()
                            } else {
                                rfd::FileDialog::new().pick_files()
                            };
                            if let Some(list) = picked {
                                let paths: Vec<String> = list
                                    .into_iter()
                                    .map(|p| p.to_string_lossy().to_string())
                                    .collect();
                                push_msg(wv, &ServerMessage::CreateSourcesSelected { paths });
                            }
                        }
                        IpcRequest::ChooseCreateOutput { format } => {
                            let fmt =
                                ArchiveFormat::from_id(&format).unwrap_or(ArchiveFormat::TarZst);
                            let suggested = format!("archive.{}", fmt.extension());
                            if let Some(out) =
                                rfd::FileDialog::new().set_file_name(&suggested).save_file()
                            {
                                push_msg(
                                    wv,
                                    &ServerMessage::CreateOutputSelected {
                                        path: out.to_string_lossy().to_string(),
                                    },
                                );
                            }
                        }
                        IpcRequest::CreateArchive {
                            sources,
                            output_path,
                            format,
                            level,
                            auto_store,
                            similarity_sort,
                            zstd_long,
                            zstd_ram_mb,
                            exclude_globs,
                            root_folder,
                        } => {
                            let Some(fmt) = ArchiveFormat::from_id(&format) else {
                                push_msg(
                                    wv,
                                    &ServerMessage::ArchiveError {
                                        title: "Unsupported format".to_string(),
                                        detail: strip_bidi_controls(&format),
                                    },
                                );
                                return;
                            };
                            let opts = CreateOptions {
                                sources: sources.into_iter().map(PathBuf::from).collect(),
                                output_path: PathBuf::from(output_path),
                                format: fmt,
                                level: level.clamp(0, 9),
                                smart: SmartCompressionOptions {
                                    auto_store,
                                    similarity_sort,
                                    zstd_long,
                                    zstd_ram_mb: zstd_ram_mb
                                        .clamp(MIN_ZSTD_RAM_MB, MAX_ZSTD_RAM_MB),
                                },
                                exclude_globs,
                                root_folder,
                            };
                            if let Some((_, c)) = active_job.take() {
                                c.store(true, Ordering::Relaxed);
                            }
                            let jid = next_job_id;
                            next_job_id += 1;
                            let cancel = Arc::new(AtomicBool::new(false));
                            active_job = Some((jid, Arc::clone(&cancel)));
                            push_msg(
                                wv,
                                &ServerMessage::JobStarted {
                                    job_id: jid,
                                    kind: "create",
                                },
                            );
                            let ev_proxy = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-create".to_string())
                                .spawn(move || {
                                    let p_proxy = ev_proxy.clone();
                                    let res = create_archive(&opts, &cancel, |snap| {
                                        let _ = p_proxy.send_event(AppEvent::JobProgress {
                                            job_id: jid,
                                            snapshot: snap,
                                        });
                                    })
                                    .map_err(|e| e.message());
                                    let _ = ev_proxy.send_event(AppEvent::CreateFinished {
                                        job_id: jid,
                                        result: res,
                                    });
                                });
                        }
                        IpcRequest::ChooseDiffArchive => {
                            let Some(left) = active_archive.clone() else {
                                if let Some(first) = rfd::FileDialog::new()
                                    .add_filter(
                                        "Archives",
                                        &["zip", "7z", "tar", "tgz", "gz", "zst", "bz2", "xz"],
                                    )
                                    .pick_file()
                                {
                                    if let Some(second) = rfd::FileDialog::new()
                                        .add_filter(
                                            "Archives",
                                            &["zip", "7z", "tar", "tgz", "gz", "zst", "bz2", "xz"],
                                        )
                                        .pick_file()
                                    {
                                        if let Some((_, c)) = active_job.take() {
                                            c.store(true, Ordering::Relaxed);
                                        }
                                        let limits = SafetyLimits::from_config(&cfg);
                                        let jid = next_job_id;
                                        next_job_id += 1;
                                        let cancel = Arc::new(AtomicBool::new(false));
                                        active_job = Some((jid, Arc::clone(&cancel)));
                                        push_msg(
                                            wv,
                                            &ServerMessage::JobStarted {
                                                job_id: jid,
                                                kind: "diff",
                                            },
                                        );
                                        let ev_proxy = proxy.clone();
                                        let _ = std::thread::Builder::new()
                                            .name("caelzip-diff".to_string())
                                            .spawn(move || {
                                                let res = diff_archives(
                                                    &first, &second, &limits, &cancel,
                                                )
                                                .map_err(|e| e.message());
                                                let _ =
                                                    ev_proxy.send_event(AppEvent::DiffFinished {
                                                        job_id: jid,
                                                        result: res,
                                                    });
                                            });
                                    }
                                }
                                return;
                            };
                            if let Some(right) = rfd::FileDialog::new()
                                .add_filter(
                                    "Archives",
                                    &["zip", "7z", "tar", "tgz", "gz", "zst", "bz2", "xz"],
                                )
                                .pick_file()
                            {
                                let limits = SafetyLimits::from_config(&cfg);
                                if let Some((_, c)) = active_job.take() {
                                    c.store(true, Ordering::Relaxed);
                                }
                                let jid = next_job_id;
                                next_job_id += 1;
                                let cancel = Arc::new(AtomicBool::new(false));
                                active_job = Some((jid, Arc::clone(&cancel)));
                                push_msg(
                                    wv,
                                    &ServerMessage::JobStarted {
                                        job_id: jid,
                                        kind: "diff",
                                    },
                                );
                                let ev_proxy = proxy.clone();
                                let _ = std::thread::Builder::new()
                                    .name("caelzip-diff".to_string())
                                    .spawn(move || {
                                        let res = diff_archives(&left, &right, &limits, &cancel)
                                            .map_err(|e| e.message());
                                        let _ = ev_proxy.send_event(AppEvent::DiffFinished {
                                            job_id: jid,
                                            result: res,
                                        });
                                    });
                            }
                        }
                        IpcRequest::DiffArchives { right_path } => {
                            let Some(left) = active_archive.clone() else {
                                return;
                            };
                            let right = PathBuf::from(right_path);
                            let limits = SafetyLimits::from_config(&cfg);
                            if let Some((_, c)) = active_job.take() {
                                c.store(true, Ordering::Relaxed);
                            }
                            let jid = next_job_id;
                            next_job_id += 1;
                            let cancel = Arc::new(AtomicBool::new(false));
                            active_job = Some((jid, Arc::clone(&cancel)));
                            push_msg(
                                wv,
                                &ServerMessage::JobStarted {
                                    job_id: jid,
                                    kind: "diff",
                                },
                            );
                            let ev_proxy = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-diff".to_string())
                                .spawn(move || {
                                    let res = diff_archives(&left, &right, &limits, &cancel)
                                        .map_err(|e| e.message());
                                    let _ = ev_proxy.send_event(AppEvent::DiffFinished {
                                        job_id: jid,
                                        result: res,
                                    });
                                });
                        }
                        IpcRequest::CancelJob => {
                            if let Some((_, c)) = &active_job {
                                c.store(true, Ordering::Relaxed);
                            }
                        }
                        IpcRequest::SetPref { key, value } => {
                            let mut retheme = false;
                            match key.as_str() {
                                "theme_mode" => {
                                    if let Some(s) = value.as_str() {
                                        cfg.theme_mode = match s {
                                            "light" => ThemeMode::Light,
                                            "dark" => ThemeMode::Dark,
                                            _ => ThemeMode::System,
                                        };
                                        let next = cfg.theme_mode;
                                        cfg_writer.schedule(move |c| c.theme_mode = next);
                                        retheme = true;
                                    }
                                }
                                "color_theme" => {
                                    if let Some(s) = value.as_str() {
                                        let clean = sanitize_theme_id(s);
                                        cfg.color_theme = clean.clone();
                                        cfg_writer.schedule(move |c| c.color_theme = clean);
                                        retheme = true;
                                    }
                                }
                                "accent_light" => {
                                    if let Some(s) = value.as_str() {
                                        let clean = sanitize_accent_pref(s);
                                        cfg.accent_light = clean.clone();
                                        cfg_writer.schedule(move |c| c.accent_light = clean);
                                        retheme = true;
                                    }
                                }
                                "accent_dark" => {
                                    if let Some(s) = value.as_str() {
                                        let clean = sanitize_accent_pref(s);
                                        cfg.accent_dark = clean.clone();
                                        cfg_writer.schedule(move |c| c.accent_dark = clean);
                                        retheme = true;
                                    }
                                }
                                "boost_contrast" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.boost_contrast = b;
                                        cfg_writer.schedule(move |c| c.boost_contrast = b);
                                        retheme = true;
                                    }
                                }
                                "backdrop_blur" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.backdrop_blur = b;
                                        cfg_writer.schedule(move |c| c.backdrop_blur = b);
                                        retheme = true;
                                    }
                                }
                                "match_titlebar_color" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.match_titlebar_color = b;
                                        cfg_writer.schedule(move |c| c.match_titlebar_color = b);
                                        retheme = true;
                                    }
                                }
                                "mica_backdrop" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.mica_backdrop = b;
                                        cfg_writer.schedule(move |c| c.mica_backdrop = b);
                                        retheme = true;
                                    }
                                }
                                "ui_font" => {
                                    if let Some(s) = value.as_str() {
                                        let clean = sanitize_font_pref(s);
                                        cfg.ui_font = clean.clone();
                                        cfg_writer.schedule(move |c| c.ui_font = clean);
                                    }
                                }
                                "mono_font" => {
                                    if let Some(s) = value.as_str() {
                                        let clean = sanitize_font_pref(s);
                                        cfg.mono_font = clean.clone();
                                        cfg_writer.schedule(move |c| c.mono_font = clean);
                                    }
                                }
                                "sidebar_open" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.sidebar_open = b;
                                        cfg_writer.schedule(move |c| c.sidebar_open = b);
                                    }
                                }
                                "show_ram_metrics" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.show_ram_metrics = b;
                                        cfg_writer.schedule(move |c| c.show_ram_metrics = b);
                                    }
                                }
                                "gpu_acceleration" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.gpu_acceleration = b;
                                        cfg_writer.schedule(move |c| c.gpu_acceleration = b);
                                    }
                                }
                                "zoom_percent" => {
                                    if let Some(n) = value.as_u64() {
                                        let clamped =
                                            (n as u32).clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);
                                        cfg.zoom_percent = clamped;
                                        cfg_writer.schedule(move |c| c.zoom_percent = clamped);
                                    }
                                }
                                "smart_auto_store" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.smart_auto_store = b;
                                        cfg_writer.schedule(move |c| c.smart_auto_store = b);
                                    }
                                }
                                "smart_similarity_sort" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.smart_similarity_sort = b;
                                        cfg_writer.schedule(move |c| c.smart_similarity_sort = b);
                                    }
                                }
                                "smart_zstd_long" => {
                                    if let Some(b) = value.as_bool() {
                                        cfg.smart_zstd_long = b;
                                        cfg_writer.schedule(move |c| c.smart_zstd_long = b);
                                    }
                                }
                                "zstd_long_ram_mb" => {
                                    if let Some(n) = value.as_u64() {
                                        let clamped =
                                            (n as u32).clamp(MIN_ZSTD_RAM_MB, MAX_ZSTD_RAM_MB);
                                        cfg.zstd_long_ram_mb = clamped;
                                        cfg_writer.schedule(move |c| c.zstd_long_ram_mb = clamped);
                                    }
                                }
                                "duplicate_policy" => {
                                    if let Some(s) = value.as_str() {
                                        let pol = if s == "rename" {
                                            DuplicatePolicy::Rename
                                        } else {
                                            DuplicatePolicy::SafeSkip
                                        };
                                        cfg.duplicate_policy = pol;
                                        cfg_writer.schedule(move |c| c.duplicate_policy = pol);
                                    }
                                }
                                "max_extract_bytes" => {
                                    if let Some(n) = value.as_u64() {
                                        let clamped =
                                            n.clamp(MIN_MAX_EXTRACT_BYTES, MAX_MAX_EXTRACT_BYTES);
                                        cfg.max_extract_bytes = clamped;
                                        cfg_writer.schedule(move |c| c.max_extract_bytes = clamped);
                                    }
                                }
                                "max_ratio" => {
                                    if let Some(n) = value.as_u64() {
                                        let clamped =
                                            (n as u32).clamp(MIN_MAX_RATIO, MAX_MAX_RATIO);
                                        cfg.max_ratio = clamped;
                                        cfg_writer.schedule(move |c| c.max_ratio = clamped);
                                    }
                                }
                                _ => {}
                            }
                            push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                            if retheme {
                                let _ = proxy.send_event(AppEvent::SystemThemeChanged);
                            }
                        }
                        IpcRequest::CycleThemeMode => {
                            cfg.theme_mode = match cfg.theme_mode {
                                ThemeMode::System => ThemeMode::Light,
                                ThemeMode::Light => ThemeMode::Dark,
                                ThemeMode::Dark => ThemeMode::System,
                            };
                            let next = cfg.theme_mode;
                            cfg_writer.schedule(move |c| c.theme_mode = next);
                            push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                            let _ = proxy.send_event(AppEvent::SystemThemeChanged);
                        }
                        IpcRequest::ToggleAlwaysOnTop => {
                            toggle_always_on_top(&window, &mut cfg.always_on_top);
                            let next = cfg.always_on_top;
                            cfg_writer.schedule(move |c| c.always_on_top = next);
                            push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                        }
                        IpcRequest::ToggleFullscreen => {
                            let next = if window.fullscreen().is_some() {
                                None
                            } else {
                                Some(Fullscreen::Borderless(None))
                            };
                            window.set_fullscreen(next);
                        }
                        IpcRequest::OpenThemesDir => {
                            let dir = META.themes_dir();
                            let _ = ensure_safe_dir(&dir)
                                .and_then(|()| windows_assoc::open_folder(&dir));
                        }
                        IpcRequest::OpenCustomCss => {
                            let path = META.custom_css_path();
                            ensure_file_exists_with_comment(
                                &path,
                                "/* CaelZip custom CSS overrides */\n",
                            );
                            let _ = windows_assoc::reveal_in_explorer(&path);
                        }
                        IpcRequest::ReloadThemes => {
                            invalidate_themes_cache();
                            let catalog = load_themes(&META);
                            let css = render_theme_style_payload(
                                &META,
                                &cfg.color_theme,
                                &cfg.accent_light,
                                &cfg.accent_dark,
                            );
                            push_msg(
                                wv,
                                &ServerMessage::ThemesReloaded {
                                    themes: catalog.themes,
                                    theme_warnings: catalog.warnings,
                                    css: &css,
                                },
                            );
                            push_msg(
                                wv,
                                &ServerMessage::Toast {
                                    message: localizer.t("common.prefs.theme.reloaded").to_string(),
                                },
                            );
                        }
                        IpcRequest::ExportTheme => {
                            let (suggested, css) = build_export_theme_css(&META, &cfg.color_theme);
                            let dir = META.themes_dir();
                            let mut dialog = rfd::FileDialog::new()
                                .add_filter("CSS", &["css"])
                                .set_file_name(&suggested);
                            if ensure_safe_dir(&dir).is_ok() {
                                dialog = dialog.set_directory(&dir);
                            }
                            if let Some(target) = dialog.save_file() {
                                if write_exported_theme_atomic(&target, &css).is_ok() {
                                    let fname = target
                                        .to_string_lossy()
                                        .rsplit(['/', '\\'])
                                        .next()
                                        .map(strip_bidi_controls)
                                        .unwrap_or(suggested);
                                    push_msg(
                                        wv,
                                        &ServerMessage::Toast {
                                            message: localizer.t_fmt(
                                                "common.prefs.theme.exported",
                                                &[("file", fname.as_str())],
                                            ),
                                        },
                                    );
                                }
                            }
                        }
                        IpcRequest::ListFonts => {
                            let p = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-fonts".to_string())
                                .spawn(move || {
                                    let _ =
                                        p.send_event(AppEvent::FontsListed(list_system_fonts()));
                                });
                        }
                        IpcRequest::ReloadFonts => {
                            let payload =
                                user_fonts.reload(&META.fonts_dir(), &AppMeta::shared_fonts_dir());
                            push_msg(
                                wv,
                                &ServerMessage::UserFontsUpdated {
                                    user_fonts: payload,
                                },
                            );
                            push_msg(
                                wv,
                                &ServerMessage::Toast {
                                    message: localizer.t("common.prefs.font.reloaded").to_string(),
                                },
                            );
                        }
                        IpcRequest::OpenFontsFolder => {
                            let dir = META.fonts_dir();
                            let _ = ensure_safe_dir(&dir)
                                .and_then(|()| windows_assoc::open_folder(&dir));
                        }
                        IpcRequest::SetLanguage { language } => {
                            let next = sanitize_config_language(&language);
                            cfg.language = next.clone();
                            if let Ok(mut g) = shared_language.lock() {
                                *g = next.clone();
                            }
                            cfg_writer.schedule(move |c| c.language = next);
                            let (new_loc, i18n_payload) = load_runtime_i18n(&cfg.language);
                            localizer = new_loc;
                            push_msg(wv, &ServerMessage::ConfigUpdated { config: &cfg });
                            push_msg(wv, &ServerMessage::I18nUpdated { i18n: i18n_payload });
                        }
                        IpcRequest::ReloadLocales => {
                            let (new_loc, i18n_payload) = load_runtime_i18n(&cfg.language);
                            localizer = new_loc;
                            push_msg(wv, &ServerMessage::I18nUpdated { i18n: i18n_payload });
                            push_msg(
                                wv,
                                &ServerMessage::Toast {
                                    message: localizer
                                        .t("common.prefs.language.reloaded")
                                        .to_string(),
                                },
                            );
                        }
                        IpcRequest::OpenLocalesFolder => {
                            let dir = META.locales_dir();
                            let _ = ensure_safe_dir(&dir)
                                .and_then(|()| windows_assoc::open_folder(&dir));
                        }
                        IpcRequest::ExportLocaleTemplate { mode } => {
                            if let Ok((suggested, json)) =
                                build_export_locale_json(&mode, &cfg.language)
                            {
                                let dir = META.locales_dir();
                                let mut dialog = rfd::FileDialog::new()
                                    .add_filter("JSON", &["json"])
                                    .set_file_name(&suggested);
                                if ensure_safe_dir(&dir).is_ok() {
                                    dialog = dialog.set_directory(&dir);
                                }
                                if let Some(target) = dialog.save_file() {
                                    if write_exported_locale_atomic(&target, &json).is_ok() {
                                        push_msg(
                                            wv,
                                            &ServerMessage::Toast {
                                                message: strip_bidi_controls(
                                                    &target.to_string_lossy(),
                                                ),
                                            },
                                        );
                                    }
                                }
                            }
                        }
                        IpcRequest::CheckUpdates => {
                            let p = proxy.clone();
                            let _ = std::thread::Builder::new()
                                .name("caelzip-updates".to_string())
                                .spawn(move || {
                                    let res = check_for_updates(&META, APP_VERSION);
                                    let _ = p.send_event(AppEvent::UpdateChecked(res));
                                });
                        }
                        IpcRequest::OpenExternal { url } => {
                            let trimmed = url.trim();
                            let lower = trimmed.to_ascii_lowercase();
                            let safe_scheme = lower.starts_with("http://")
                                || lower.starts_with("https://")
                                || lower.starts_with("mailto:");
                            if safe_scheme
                                && !trimmed.chars().any(|c| c.is_control())
                                && !cael_core::util::contains_bidi_control(trimmed)
                            {
                                let clean = trimmed.to_string();
                                let spec_id = pending_dialogs.alloc_id();
                                pending_dialogs.set(
                                    spec_id,
                                    1,
                                    0,
                                    PendingDialogKind::ExternalLink(clean.clone()),
                                );
                                let spec = AppDialogSpec::confirm_external_link_i18n(
                                    &localizer, spec_id, &clean,
                                );
                                push_msg(wv, &ServerMessage::Dialog { spec });
                            }
                        }
                        IpcRequest::DialogResponse { id, choice } => {
                            if let Some(PendingDialogKind::ExternalLink(url)) =
                                pending_dialogs.take_matching(id, 1, 0, |_| true)
                            {
                                if choice == "open" {
                                    let _ = windows_assoc::open_external_url(&url);
                                }
                            }
                        }
                        IpcRequest::RequestRamMetrics => {
                            if cfg.show_ram_metrics {
                                let metrics = sample_memory_metrics();
                                push_msg(wv, &ServerMessage::RamMetrics { metrics: &metrics });
                            }
                        }
                        IpcRequest::Exit => {
                            if let Some((_, c)) = active_job.take() {
                                c.store(true, Ordering::Relaxed);
                            }
                            save_window_geometry(&window, &cfg.window, &cfg_writer);
                            *control_flow = ControlFlow::Exit;
                        }
                    },
                }
            }
            Event::LoopDestroyed => {
                cfg_writer.flush();
                drop(webview_opt.take());
                drop(web_context_opt.take());
                ephemeral_guard.cleanup_now();
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safe_scale_factor_guards_invalid_values() {
        assert_eq!(safe_scale_factor(0.0), 1.0);
        assert_eq!(safe_scale_factor(-1.5), 1.0);
        assert_eq!(safe_scale_factor(f64::NAN), 1.0);
        assert_eq!(safe_scale_factor(f64::INFINITY), 1.0);
        assert_eq!(safe_scale_factor(1.5), 1.5);
    }

    #[test]
    fn test_clamp_geometry_to_monitor_handles_oversized_and_edge_inputs() {
        let mut geom = WindowGeometry {
            width: Some(3840),
            height: Some(2160),
            x: Some(10),
            y: Some(20),
            maximized: false,
        };
        clamp_geometry_to_monitor(&mut geom, 1280, 720);
        assert_eq!(geom.width, Some(1280));
        assert_eq!(geom.height, Some(720));

        let mut tiny = WindowGeometry {
            width: Some(100),
            height: Some(100),
            x: None,
            y: None,
            maximized: false,
        };
        clamp_geometry_to_monitor(&mut tiny, 320, 240);
        assert_eq!(tiny.width, Some(MIN_WINDOW_WIDTH));
        assert_eq!(tiny.height, Some(MIN_WINDOW_HEIGHT));

        let mut none_geom = WindowGeometry::default();
        clamp_geometry_to_monitor(&mut none_geom, 1920, 1080);
        assert_eq!(none_geom.width, None);
        assert_eq!(none_geom.height, None);
    }
}
