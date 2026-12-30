use crate::archive::{
    CreateReport, ExtractReport, InspectResult, PreviewResult, ProgressSnapshot, TestReport,
};
use crate::config::DuplicatePolicy;
use crate::diff::ArchiveDiffReport;
use cael_core::fonts::{SystemFonts, UserFontsPayload};
use cael_core::i18n::I18nBootPayload;
use cael_core::metrics::MemoryMetrics;
use cael_core::updater::UpdateCheckResult;
use cael_shell::csp::safe_json_for_script_tag;
use serde::{Deserialize, Serialize};

pub const MAX_IPC_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum IpcRequest {
    Ready,
    Reload,
    ChooseArchive,
    OpenArchive {
        path: String,
    },
    ClearRecent,
    PreviewEntry {
        index: usize,
        session_gen: u64,
    },
    ChooseExtractDest {
        duplicate_policy: Option<DuplicatePolicy>,
        selected_indices: Option<Vec<usize>>,
    },
    ExtractArchive {
        dest_dir: String,
        duplicate_policy: Option<DuplicatePolicy>,
        selected_indices: Option<Vec<usize>>,
    },
    TestArchive,
    ChooseCreateSources {
        include_dirs: bool,
    },
    ChooseCreateOutput {
        format: String,
    },
    CreateArchive {
        sources: Vec<String>,
        output_path: String,
        format: String,
        level: u32,
        auto_store: bool,
        similarity_sort: bool,
        zstd_long: bool,
        zstd_ram_mb: u32,
        exclude_globs: Vec<String>,
        root_folder: Option<String>,
    },
    ChooseDiffArchive,
    DiffArchives {
        right_path: String,
    },
    CancelJob,
    SetPref {
        key: String,
        value: serde_json::Value,
    },
    CycleThemeMode,
    ToggleAlwaysOnTop,
    ToggleFullscreen,
    OpenThemesDir,
    OpenCustomCss,
    ReloadThemes,
    ExportTheme,
    ListFonts,
    ReloadFonts,
    OpenFontsFolder,
    SetLanguage {
        language: String,
    },
    ReloadLocales,
    OpenLocalesFolder,
    ExportLocaleTemplate {
        mode: String,
    },
    CheckUpdates,
    OpenExternal {
        url: String,
    },
    RequestRamMetrics,
    DialogResponse {
        id: u64,
        choice: String,
    },
    Exit,
}

pub fn parse_ipc_request(raw: &str) -> Option<IpcRequest> {
    if raw.len() > MAX_IPC_MESSAGE_BYTES {
        return None;
    }
    serde_json::from_str::<IpcRequest>(raw).ok()
}

#[derive(Debug)]
pub enum AppEvent {
    Ipc(IpcRequest),
    OpenExternalPath(String),
    ArchiveInspected {
        job_id: u64,
        result: Result<InspectResult, String>,
    },
    PreviewLoaded {
        job_id: u64,
        session_gen: u64,
        result: Result<PreviewResult, String>,
    },
    ExtractFinished {
        job_id: u64,
        result: Result<ExtractReport, String>,
    },
    CreateFinished {
        job_id: u64,
        result: Result<CreateReport, String>,
    },
    TestFinished {
        job_id: u64,
        result: Result<TestReport, String>,
    },
    DiffFinished {
        job_id: u64,
        result: Result<ArchiveDiffReport, String>,
    },
    JobProgress {
        job_id: u64,
        snapshot: ProgressSnapshot,
    },
    UpdateChecked(UpdateCheckResult),
    FontsListed(SystemFonts),
    SystemThemeChanged,
    FocusWindow,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage<'a> {
    ConfigUpdated {
        config: &'a crate::config::AppConfig,
    },
    ArchiveLoaded {
        session_gen: u64,
        archive: &'a InspectResult,
    },
    ArchiveError {
        title: String,
        detail: String,
    },
    PreviewResult {
        session_gen: u64,
        preview: &'a PreviewResult,
    },
    ExtractReport {
        report: &'a ExtractReport,
    },
    CreateSourcesSelected {
        paths: Vec<String>,
    },
    CreateOutputSelected {
        path: String,
    },
    CreateReport {
        report: &'a CreateReport,
    },
    TestReport {
        report: &'a TestReport,
    },
    DiffReport {
        report: &'a ArchiveDiffReport,
    },
    JobStarted {
        job_id: u64,
        kind: &'static str,
    },
    JobProgress {
        job_id: u64,
        snapshot: &'a ProgressSnapshot,
    },
    JobFinished {
        job_id: u64,
    },
    ThemeApplied {
        effective_theme: &'static str,
        theme_mode: &'static str,
        color_theme: &'a str,
        boost_contrast: bool,
        backdrop_blur: bool,
        css: &'a str,
    },
    ThemesReloaded {
        themes: Vec<cael_core::themes::ThemeInfo>,
        theme_warnings: Vec<cael_core::themes::ThemeWarning>,
        css: &'a str,
    },
    UserFontsUpdated {
        user_fonts: UserFontsPayload,
    },
    SystemFontsListed {
        fonts: SystemFonts,
    },
    I18nUpdated {
        i18n: I18nBootPayload,
    },
    UpdateResult {
        result: &'a UpdateCheckResult,
    },
    RamMetrics {
        metrics: &'a MemoryMetrics,
    },
    Dialog {
        spec: cael_shell::dialog::AppDialogSpec,
    },
    Toast {
        message: String,
    },
}

pub fn build_push_script(msg: &ServerMessage<'_>) -> String {
    let payload = safe_json_for_script_tag(msg);
    format!("window.__CAEL_HANDLE_MESSAGE__ && window.__CAEL_HANDLE_MESSAGE__({payload});")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_ipc_rejects_oversized_and_unknown() {
        let huge = "a".repeat(MAX_IPC_MESSAGE_BYTES + 1);
        assert!(parse_ipc_request(&huge).is_none());
        assert!(parse_ipc_request(r#"{"action":"nope"}"#).is_none());
        assert!(matches!(
            parse_ipc_request(r#"{"action":"reload"}"#),
            Some(IpcRequest::Reload)
        ));
        assert!(matches!(
            parse_ipc_request(r#"{"action":"test_archive"}"#),
            Some(IpcRequest::TestArchive)
        ));
    }
}
