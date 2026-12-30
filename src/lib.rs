pub mod archive;
pub mod config;
pub mod diff;
pub mod html;
pub mod i18n;
pub mod ipc;
pub mod safety;
pub mod smart;

use cael_core::AppMeta;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const META: AppMeta = AppMeta {
    display_name: "CaelZip",
    slug: "caelzip",
    winget_id: "Cael.CaelZip",
    repo_owner: "cael-apps",
    repo_slug: "caelzip",
    description:
        "Security-first offline compressed archive manager with smart standard-format compression.",
    prog_id: "CaelZip.Archive",
    file_type_name: "Compressed Archive",
    file_extensions: &["zip", "7z", "tar", "tgz", "gz", "zst", "bz2", "xz"],
    mime_types: &[
        "application/zip",
        "application/x-7z-compressed",
        "application/x-tar",
        "application/gzip",
        "application/zstd",
        "application/x-bzip2",
        "application/x-xz",
    ],
    desktop_categories: "Utility;Archiving;Compression;",
};
