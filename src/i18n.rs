use cael_core::i18n::{
    build_boot_payload, build_localizer, detect_system_locale, export_merged_locale_json,
    load_dropin_dir, sanitize_config_language, I18nBootPayload, LocaleMeta, Localizer, RawCatalog,
    TextDir, BUILTIN_COMMON_LOCALES, DEFAULT_LOCALE,
};
use cael_core::AppMeta;
use std::collections::BTreeMap;

use crate::META;

include!(concat!(env!("OUT_DIR"), "/builtin_locales.rs"));

fn load_dropins() -> (
    BTreeMap<String, RawCatalog>,
    BTreeMap<String, RawCatalog>,
    Vec<cael_core::i18n::LoadWarning>,
) {
    let (app_dropins, mut warnings) = load_dropin_dir(&META.locales_dir(), "app");
    let (shared_dropins, shared_warnings) =
        load_dropin_dir(&AppMeta::shared_locales_dir(), "shared");
    warnings.extend(shared_warnings);
    (app_dropins, shared_dropins, warnings)
}

pub fn load_runtime_i18n(config_language: &str) -> (Localizer, I18nBootPayload) {
    let clean_config = sanitize_config_language(config_language);
    let system_locale = detect_system_locale();
    let (app_dropins, shared_dropins, warnings) = load_dropins();
    let (localizer, _build_warnings) = build_localizer(
        &clean_config,
        &system_locale,
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &app_dropins,
        &shared_dropins,
    );
    let payload = build_boot_payload(
        &META,
        &clean_config,
        &system_locale,
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &app_dropins,
        &shared_dropins,
        warnings,
    );
    (localizer, payload)
}

pub fn build_export_locale_json(
    mode: &str,
    config_language: &str,
) -> Result<(String, String), String> {
    match mode {
        "english" => {
            let empty = BTreeMap::new();
            let (localizer, _warnings) = build_localizer(
                DEFAULT_LOCALE,
                DEFAULT_LOCALE,
                BUILTIN_APP_LOCALES,
                BUILTIN_COMMON_LOCALES,
                &empty,
                &empty,
            );
            let meta = LocaleMeta {
                code: DEFAULT_LOCALE.to_string(),
                name: "English (US)".to_string(),
                native_name: "English (US)".to_string(),
                dir: TextDir::Ltr,
                fallback: None,
            };
            let json = export_merged_locale_json(&localizer, &meta)?;
            Ok((format!("{}-{DEFAULT_LOCALE}.json", META.slug), json))
        }
        "current" => {
            let (localizer, payload) = load_runtime_i18n(config_language);
            let active = localizer.active_locale();
            let summary = payload.available_locales.iter().find(|s| s.code == active);
            let (name, native_name) = match summary {
                Some(s) => (s.name.clone(), s.native_name.clone()),
                None => (active.to_string(), active.to_string()),
            };
            let fallback = if active == DEFAULT_LOCALE {
                None
            } else {
                Some(DEFAULT_LOCALE.to_string())
            };
            let meta = LocaleMeta {
                code: active.to_string(),
                name,
                native_name,
                dir: localizer.dir(),
                fallback,
            };
            let json = export_merged_locale_json(&localizer, &meta)?;
            Ok((format!("{}-{active}.json", META.slug), json))
        }
        _ => Err("Unsupported export mode.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_locale_loads_with_app_and_common_keys() {
        let (loc, payload) = load_runtime_i18n("en-US");
        assert_eq!(payload.active_locale, "en-US");
        assert_eq!(loc.dir(), TextDir::Ltr);
        assert_ne!(loc.t("caelzip.app.description"), "caelzip.app.description");
        assert_ne!(loc.t("common.toolbar.about"), "common.toolbar.about");
    }

    #[test]
    fn test_export_locale_roundtrip() {
        let (name, json) = build_export_locale_json("english", "en-US").expect("export english");
        assert_eq!(name, "caelzip-en-US.json");
        assert!(json.contains("caelzip.app.description"));
        assert!(build_export_locale_json("invalid", "en-US").is_err());
    }
}
