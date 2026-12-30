use cael_core::fonts::{sanitize_font_pref, FONT_VALUE_DEFAULT};
use cael_core::i18n::sanitize_config_language;
use cael_core::themes::{sanitize_accent_pref, sanitize_theme_id, ACCENT_VALUE_DEFAULT};
use cael_core::util::{is_unc_or_device_path_str, strip_bidi_controls};
use cael_shell::appearance::ThemeMode;
use cael_shell::config_store::ClampableConfig;
use cael_shell::window::WindowGeometry;
use serde::{Deserialize, Serialize};

pub const MIN_ZOOM_PERCENT: u32 = 50;
pub const MAX_ZOOM_PERCENT: u32 = 250;
pub const DEFAULT_ZOOM_PERCENT: u32 = 100;

pub const MIN_SIDEBAR_WIDTH: u32 = 180;
pub const MAX_SIDEBAR_WIDTH: u32 = 480;
pub const DEFAULT_SIDEBAR_WIDTH: u32 = 260;

pub const MIN_ZSTD_RAM_MB: u32 = 16;
pub const MAX_ZSTD_RAM_MB: u32 = 2048;
pub const DEFAULT_ZSTD_RAM_MB: u32 = 128;

pub const MIN_MAX_EXTRACT_BYTES: u64 = 1024 * 1024;
pub const MAX_MAX_EXTRACT_BYTES: u64 = 256 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 16 * 1024 * 1024 * 1024;

pub const MIN_MAX_EXTRACT_ENTRIES: u64 = 100;
pub const MAX_MAX_EXTRACT_ENTRIES: u64 = 1_000_000;
pub const DEFAULT_MAX_EXTRACT_ENTRIES: u64 = 100_000;

pub const MIN_MAX_RATIO: u32 = 10;
pub const MAX_MAX_RATIO: u32 = 10_000;
pub const DEFAULT_MAX_RATIO: u32 = 200;

pub const MAX_RECENT_ARCHIVES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicatePolicy {
    #[default]
    SafeSkip,
    Rename,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme_mode: ThemeMode,
    pub color_theme: String,
    pub accent_light: String,
    pub accent_dark: String,
    pub language: String,
    pub ui_font: String,
    pub mono_font: String,
    pub boost_contrast: bool,
    pub backdrop_blur: bool,
    pub match_titlebar_color: bool,
    pub mica_backdrop: bool,
    pub gpu_acceleration: bool,
    pub show_ram_metrics: bool,
    pub always_on_top: bool,
    pub sidebar_open: bool,
    pub sidebar_width: u32,
    pub zoom_percent: u32,
    pub smart_auto_store: bool,
    pub smart_similarity_sort: bool,
    pub smart_zstd_long: bool,
    pub zstd_long_ram_mb: u32,
    pub duplicate_policy: DuplicatePolicy,
    pub max_extract_bytes: u64,
    pub max_extract_entries: u64,
    pub max_ratio: u32,
    pub recent_archives: Vec<String>,
    pub window: WindowGeometry,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            color_theme: "default".to_string(),
            accent_light: ACCENT_VALUE_DEFAULT.to_string(),
            accent_dark: ACCENT_VALUE_DEFAULT.to_string(),
            language: "system".to_string(),
            ui_font: FONT_VALUE_DEFAULT.to_string(),
            mono_font: FONT_VALUE_DEFAULT.to_string(),
            boost_contrast: false,
            backdrop_blur: false,
            match_titlebar_color: true,
            mica_backdrop: false,
            gpu_acceleration: false,
            show_ram_metrics: false,
            always_on_top: false,
            sidebar_open: true,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            smart_auto_store: true,
            smart_similarity_sort: true,
            smart_zstd_long: true,
            zstd_long_ram_mb: DEFAULT_ZSTD_RAM_MB,
            duplicate_policy: DuplicatePolicy::SafeSkip,
            max_extract_bytes: DEFAULT_MAX_EXTRACT_BYTES,
            max_extract_entries: DEFAULT_MAX_EXTRACT_ENTRIES,
            max_ratio: DEFAULT_MAX_RATIO,
            recent_archives: Vec::new(),
            window: WindowGeometry::default(),
        }
    }
}

impl ClampableConfig for AppConfig {
    fn clamp(&mut self) {
        self.window.clamp();
        self.color_theme = sanitize_theme_id(&self.color_theme);
        self.accent_light = sanitize_accent_pref(&self.accent_light);
        self.accent_dark = sanitize_accent_pref(&self.accent_dark);
        self.language = sanitize_config_language(&self.language);
        self.ui_font = sanitize_font_pref(&self.ui_font);
        self.mono_font = sanitize_font_pref(&self.mono_font);
        self.sidebar_width = self
            .sidebar_width
            .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        self.zoom_percent = self.zoom_percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);
        self.zstd_long_ram_mb = self
            .zstd_long_ram_mb
            .clamp(MIN_ZSTD_RAM_MB, MAX_ZSTD_RAM_MB);
        self.max_extract_bytes = self
            .max_extract_bytes
            .clamp(MIN_MAX_EXTRACT_BYTES, MAX_MAX_EXTRACT_BYTES);
        self.max_extract_entries = self
            .max_extract_entries
            .clamp(MIN_MAX_EXTRACT_ENTRIES, MAX_MAX_EXTRACT_ENTRIES);
        self.max_ratio = self.max_ratio.clamp(MIN_MAX_RATIO, MAX_MAX_RATIO);
        self.recent_archives.retain(|p| {
            !p.trim().is_empty()
                && !p.contains('\0')
                && !is_unc_or_device_path_str(p)
                && strip_bidi_controls(p) == *p
        });
        self.recent_archives.truncate(MAX_RECENT_ARCHIVES);
    }
}

impl AppConfig {
    pub fn record_recent(&mut self, path: &str) {
        if path.trim().is_empty()
            || path.contains('\0')
            || is_unc_or_device_path_str(path)
            || strip_bidi_controls(path) != path
        {
            return;
        }
        self.recent_archives.retain(|existing| {
            if cfg!(target_os = "windows") {
                !existing.eq_ignore_ascii_case(path)
            } else {
                existing != path
            }
        });
        self.recent_archives.insert(0, path.to_string());
        self.recent_archives.truncate(MAX_RECENT_ARCHIVES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_clamp_bounds_and_hostile_values() {
        let mut cfg = AppConfig {
            color_theme: "  ../../Nord!!  ".to_string(),
            accent_light: "red;background:url(evil)".to_string(),
            accent_dark: "#4F46E5".to_string(),
            language: "../../bad".to_string(),
            ui_font: "Arial;}</style><script>".to_string(),
            mono_font: "Consolas".to_string(),
            sidebar_width: 9999,
            zoom_percent: 999,
            zstd_long_ram_mb: 99999,
            max_extract_bytes: 10,
            max_extract_entries: 1,
            max_ratio: 1,
            recent_archives: vec![
                r"\\evil\share\a.zip".to_string(),
                "C:\\ok\\good.zip".to_string(),
                "C:\\bad\\\u{202E}txt.zip".to_string(),
            ],
            ..AppConfig::default()
        };
        cfg.clamp();
        assert_eq!(cfg.color_theme, "nord");
        assert_eq!(cfg.accent_light, ACCENT_VALUE_DEFAULT);
        assert_eq!(cfg.accent_dark, "#4f46e5");
        assert_eq!(cfg.language, "system");
        assert_eq!(cfg.ui_font, FONT_VALUE_DEFAULT);
        assert_eq!(cfg.mono_font, "Consolas");
        assert_eq!(cfg.sidebar_width, MAX_SIDEBAR_WIDTH);
        assert_eq!(cfg.zoom_percent, MAX_ZOOM_PERCENT);
        assert_eq!(cfg.zstd_long_ram_mb, MAX_ZSTD_RAM_MB);
        assert_eq!(cfg.max_extract_bytes, MIN_MAX_EXTRACT_BYTES);
        assert_eq!(cfg.max_extract_entries, MIN_MAX_EXTRACT_ENTRIES);
        assert_eq!(cfg.max_ratio, MIN_MAX_RATIO);
        assert_eq!(cfg.recent_archives, vec!["C:\\ok\\good.zip".to_string()]);
    }
}
