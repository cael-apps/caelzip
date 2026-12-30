use cael_core::fonts::UserFontsPayload;
use cael_core::i18n::{build_boot_payload, build_localizer, BUILTIN_COMMON_LOCALES};
use cael_core::themes::BUILTIN_THEMES;
use cael_ui::get_asset;
use caelzip::config::AppConfig;
use caelzip::html::build_index_html;
use caelzip::i18n::BUILTIN_APP_LOCALES;
use caelzip::META;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("usage: emit_ui_shell <out_dir>")?,
    );
    fs::create_dir_all(out_dir.join("cael").join("fonts"))?;

    let empty = BTreeMap::new();
    let cfg = AppConfig::default();
    let user_fonts = UserFontsPayload::default();

    let (en_loc, _warnings) = build_localizer(
        "en-US",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
    );
    let en_payload = build_boot_payload(
        &META,
        "system",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
        Vec::new(),
    );
    let html = build_index_html(&cfg, false, &en_loc, en_payload, &user_fonts);
    fs::write(out_dir.join("index.html"), html)?;

    for path in [
        "/cael/base-tokens.css",
        "/cael/fonts.css",
        "/cael/chrome.css",
        "/cael/chrome.js",
        "/cael/i18n.js",
        "/cael/fonts/AtkinsonHyperlegibleNext-Variable.woff2",
        "/cael/fonts/AtkinsonHyperlegibleNext-Italic-Variable.woff2",
        "/cael/fonts/AtkinsonHyperlegibleMono-Variable.woff2",
        "/cael/fonts/AtkinsonHyperlegibleMono-Italic-Variable.woff2",
        "/cael/fonts/OFL.txt",
    ] {
        let asset = get_asset(path).ok_or_else(|| format!("missing asset {path}"))?;
        let rel = path.trim_start_matches('/');
        fs::write(out_dir.join(rel), asset.bytes)?;
    }

    fs::write(out_dir.join("app.css"), include_str!("../assets/app.css"))?;
    fs::write(out_dir.join("app.js"), include_str!("../assets/app.js"))?;
    fs::write(
        out_dir.join("icon-128.png"),
        include_bytes!("../assets/icon-128.png"),
    )?;

    let themes_json: Vec<serde_json::Value> = BUILTIN_THEMES
        .iter()
        .map(|(id, name, css)| {
            serde_json::json!({
                "id": id,
                "name": name,
                "is_user": false,
                "css": css,
            })
        })
        .collect();
    fs::write(
        out_dir.join("themes.json"),
        serde_json::to_vec(&themes_json)?,
    )?;

    let mut all_locales = serde_json::Map::new();
    for entry in BUILTIN_APP_LOCALES {
        let payload = build_boot_payload(
            &META,
            entry.code,
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
            Vec::new(),
        );
        all_locales.insert(entry.code.to_string(), serde_json::to_value(payload)?);
    }
    fs::write(
        out_dir.join("all_locales.json"),
        serde_json::to_vec(&all_locales)?,
    )?;

    Ok(())
}
