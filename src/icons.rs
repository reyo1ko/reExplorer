//! 内蔵 SVG アイコンと、ファイル種別 → アイコンの対応。

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, SharedString};

use crate::fs::Entry;
use crate::theme::theme;

macro_rules! embed_icons {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../assets/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] = embed_icons![
    "folder", "drive", "file", "file-text", "file-code", "file-image", "file-archive",
    "file-media", "file-exe", "files", "star", "star-outline", "search", "gear",
    "chevron-right", "chevron-down", "arrow-left", "arrow-right", "arrow-up", "refresh",
    "close", "split", "eye", "pc", "home", "download", "desktop",
    "panel-right", "details", "folder-plus", "terminal",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let name = path.trim_start_matches("icons/").trim_end_matches(".svg");
        Ok(ICONS.iter().find(|(n, _)| *n == name).map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ICONS.iter().map(|(n, _)| format!("icons/{n}.svg").into()).collect())
    }
}

pub fn path(name: &str) -> SharedString {
    format!("icons/{name}.svg").into()
}

pub enum Kind {
    Folder,
    Drive,
    Text,
    Code,
    Image,
    Archive,
    Media,
    Exe,
    Other,
}

pub fn kind_of(entry: &Entry) -> Kind {
    if entry.is_drive {
        return Kind::Drive;
    }
    if entry.is_dir {
        return Kind::Folder;
    }
    kind_of_ext(&entry.ext())
}

pub fn kind_of_ext(ext: &str) -> Kind {
    match ext {
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "csv" | "tsv" | "rtf" | "doc" | "docx"
        | "pdf" | "xls" | "xlsx" | "ppt" | "pptx" => Kind::Text,
        "rs" | "c" | "h" | "cpp" | "hpp" | "cs" | "java" | "kt" | "go" | "py" | "rb" | "js"
        | "ts" | "jsx" | "tsx" | "html" | "htm" | "css" | "scss" | "json" | "toml" | "yaml"
        | "yml" | "xml" | "sh" | "ps1" | "bat" | "cmd" | "sql" | "lua" | "php" | "swift"
        | "vue" | "svelte" => Kind::Code,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tif" | "tiff"
        | "heic" | "avif" | "psd" => Kind::Image,
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "cab" | "iso" | "lzh" => {
            Kind::Archive
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "mp4" | "mkv" | "avi" | "mov"
        | "wmv" | "webm" => Kind::Media,
        "exe" | "msi" | "dll" | "lnk" | "appx" | "msix" => Kind::Exe,
        _ => Kind::Other,
    }
}

pub fn icon_for(entry: &Entry) -> (SharedString, Hsla) {
    let t = theme();
    let (name, color) = match kind_of(entry) {
        Kind::Folder => ("folder", t.folder),
        Kind::Drive => ("drive", t.fg_muted),
        Kind::Text => ("file-text", t.icon_text),
        Kind::Code => ("file-code", t.icon_code),
        Kind::Image => ("file-image", t.icon_image),
        Kind::Archive => ("file-archive", t.icon_archive),
        Kind::Media => ("file-media", t.icon_media),
        Kind::Exe => ("file-exe", t.icon_exe),
        Kind::Other => ("file", t.fg_muted),
    };
    (path(name), color)
}

pub fn kind_label(entry: &Entry) -> String {
    if entry.is_drive {
        return crate::i18n::t("kind_drive").into();
    }
    if entry.is_dir {
        return crate::i18n::t("kind_folder").into();
    }
    let ext = entry.ext();
    if ext.is_empty() {
        crate::i18n::t("kind_file").into()
    } else {
        format!("{} {}", ext.to_uppercase(), crate::i18n::t("kind_file"))
    }
}
