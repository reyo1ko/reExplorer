//! settings.json / session.json の読み書き。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const APP_DIR: &str = "reExplorer";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub language: String,
    pub font_family: String,
    pub font_size: f32,
    pub show_hidden: bool,
    /// 一覧に更新日時・種類・サイズの列を出す。
    pub show_details: bool,
    /// 右に連なる列の幅（更新日時などを除いた、名前の部分）。0 なら 3 階層分がちょうど並ぶ幅。
    pub column_width: f32,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub preview_visible: bool,
    pub preview_width: f32,
    pub date_format: String,
    pub favorites: Vec<PathBuf>,
    pub restore_session: bool,
    /// office-peek.exe の場所。なければ reExplorer.exe と同じフォルダを見る。
    pub office_peek_path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "light".into(),
            language: "auto".into(),
            font_family: "Segoe UI".into(),
            font_size: 13.0,
            show_hidden: false,
            show_details: false,
            column_width: 0.0,
            sidebar_visible: true,
            sidebar_width: 260.0,
            preview_visible: false,
            preview_width: 360.0,
            date_format: "%Y/%m/%d %H:%M".into(),
            favorites: Vec::new(),
            restore_session: true,
            office_peek_path: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub window: Option<[f32; 4]>,
    pub vertical_split: bool,
    pub groups: Vec<SessionGroup>,
    pub active_group: usize,
    pub recent: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionGroup {
    /// 各タブの左端の列のフォルダ。
    pub tabs: Vec<PathBuf>,
    /// 各タブの右端の列のフォルダ（`tabs` と同じ並び）。
    pub columns: Vec<PathBuf>,
    pub active: usize,
    pub weight: f32,
}

/// 設定フォルダ。exe の横に portable.txt があれば exe のフォルダを使う。
pub fn config_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && dir.join("portable.txt").exists()
    {
        return dir.to_path_buf();
    }
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join(APP_DIR)
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

fn session_path() -> PathBuf {
    config_dir().join("session.json")
}

fn load_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(path) else {
        return T::default();
    };
    match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => {
            // 壊れたファイルは退避して既定値で起動する。
            let _ = std::fs::copy(path, path.with_extension("json.bak"));
            T::default()
        }
    }
}

fn save_json<T: Serialize>(path: &Path, value: &T) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let path = settings_path();
        let s: Settings = load_json(&path);
        if !path.exists() {
            s.save();
        }
        s
    }
    pub fn save(&self) {
        save_json(&settings_path(), self);
    }
}

impl Session {
    pub fn load() -> Self {
        load_json(&session_path())
    }
    pub fn save(&self) {
        save_json(&session_path(), self);
    }
}
