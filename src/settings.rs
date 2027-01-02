//! settings.json / session.json の読み書き。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const APP_DIR: &str = "reExplorer";

/// 設定。ほかのウィンドウや、エディタでの編集と両立させるため、保存は「このウィンドウで変えた項目」だけを
/// ファイルに書き足す形で行う（`save`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 最後にファイルと揃えたときの内容。これと違う項目が、このウィンドウで変えたもの。
    #[serde(skip)]
    base: Map<String, Value>,
    pub theme: String,
    pub language: String,
    pub font_family: String,
    pub font_size: f32,
    pub show_hidden: bool,
    /// 一覧に更新日時・種類・サイズの列を出す。
    pub show_details: bool,
    /// 新しく開くタブの並び順（"name" | "modified" | "kind" | "size"）。並べ替えるたびに覚える。
    pub sort_by: String,
    pub sort_ascending: bool,
    /// 右に連なる列の幅（更新日時などを除いた、名前の部分）。0 なら 3 階層分がちょうど並ぶ幅。
    pub column_width: f32,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub preview_visible: bool,
    pub preview_width: f32,
    pub date_format: String,
    pub favorites: Vec<PathBuf>,
    pub restore_session: bool,
    /// 完全に削除する前に確認する。
    pub confirm_permanent_delete: bool,
    /// office-peek.exe の場所。なければ reExplorer.exe と同じフォルダを見る。
    pub office_peek_path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base: Map::new(),
            theme: "light".into(),
            language: "auto".into(),
            font_family: "Segoe UI".into(),
            font_size: 13.0,
            show_hidden: false,
            show_details: false,
            sort_by: "name".into(),
            sort_ascending: true,
            column_width: 0.0,
            sidebar_visible: true,
            sidebar_width: 260.0,
            preview_visible: false,
            preview_width: 360.0,
            date_format: crate::fs::DATE_FORMAT.into(),
            favorites: Vec::new(),
            restore_session: true,
            confirm_permanent_delete: true,
            office_peek_path: None,
        }
    }
}

/// ウィンドウ 1 つ分の状態。ファイルには 1 つ目のウィンドウを書き、残りを `others` に入れる。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub window: Option<[f32; 4]>,
    pub maximized: bool,
    pub vertical_split: bool,
    pub groups: Vec<SessionGroup>,
    pub active_group: usize,
    pub recent: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Session>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionGroup {
    /// 各タブの左端の列のフォルダ。
    pub tabs: Vec<PathBuf>,
    /// 各タブの右端の列のフォルダ（`tabs` と同じ並び）。
    pub columns: Vec<PathBuf>,
    pub active: usize,
    pub weight: f32,
    /// 前のグループと同じ区画に重ねているか。`inner` は、その区画の中での大きさの比。
    pub joined: bool,
    pub inner: f32,
}

/// 設定フォルダ。exe の横に portable.txt があれば exe のフォルダを使う。
pub fn config_dir() -> PathBuf {
    if cfg!(test) {
        // テストで本物の設定に触れない。並んで動くテストどうしでも分ける。
        return std::env::temp_dir()
            .join(format!("reExplorer-test-{}-config", std::process::id()))
            .join(format!("{:?}", std::thread::current().id()).replace(['(', ')'], ""));
    }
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
        let mut s = Self::default();
        s.base = s.to_map();
        s.sync(&settings_path(), true);
        s
    }

    /// このウィンドウで変えた項目をファイルに書く。ほかで変わった項目は、逆にこちらへ取り込む。
    pub fn save(&mut self) {
        self.sync(&settings_path(), true);
    }

    /// ファイルで変わった項目を取り込む。変わったものがあれば true。
    pub fn reload(&mut self) -> bool {
        let before = self.to_map();
        self.sync(&settings_path(), false);
        before != self.to_map()
    }

    fn to_map(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }

    fn sync(&mut self, path: &Path, broken_ok: bool) {
        let mine = self.to_map();
        let text = std::fs::read_to_string(path).ok();
        // 読めるのは、JSON として正しく、値の型も合っているものだけ。
        let disk = text.as_ref().and_then(|t| {
            let map: Map<String, Value> = serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()?;
            Settings::deserialize(Value::Object(map.clone())).ok()?;
            Some(map)
        });
        if disk.is_none() && !broken_ok {
            return; // エディタで書きかけかもしれない
        }
        if disk.is_none() && text.is_some() {
            // 壊れたファイルは、上書きする前に退避する。
            let _ = std::fs::copy(path, path.with_extension("json.bak"));
        }
        let mut merged = disk.clone().unwrap_or_default();
        for (key, value) in &mine {
            if !merged.contains_key(key) || self.base.get(key) != Some(value) {
                merged.insert(key.clone(), value.clone());
            }
        }
        if let Ok(new) = Settings::deserialize(Value::Object(merged.clone())) {
            *self = new;
        }
        self.base = self.to_map();
        if disk.as_ref() != Some(&merged) {
            save_json(path, &merged);
        }
    }
}

impl Session {
    /// 前回開いていたウィンドウ。なければ空。
    pub fn load_all() -> Vec<Self> {
        Self::split(load_json(&session_path()))
    }

    fn split(mut first: Self) -> Vec<Self> {
        let others = std::mem::take(&mut first.others);
        std::iter::once(first).chain(others).collect()
    }

    fn join(windows: &[Self]) -> Option<Self> {
        let (first, others) = windows.split_first()?;
        Some(Self { others: others.to_vec(), ..first.clone() })
    }
}

/// 開いているウィンドウの状態。変わるたびにファイルへ書き、アプリが突然終わっても続きから始められるようにする。
#[derive(Default)]
pub struct OpenWindows(Vec<(gpui::WindowId, Session)>);

impl gpui::Global for OpenWindows {}

impl OpenWindows {
    /// 最近開いた場所。新しいウィンドウに引き継ぐ。
    pub fn recent(&self) -> Vec<PathBuf> {
        self.0.first().map(|(_, s)| s.recent.clone()).unwrap_or_default()
    }

    pub fn update(&mut self, id: gpui::WindowId, session: Session) {
        match self.0.iter_mut().find(|(i, _)| *i == id) {
            Some((_, old)) if *old == session => return,
            Some((_, old)) => *old = session,
            None => self.0.push((id, session)),
        }
        self.write();
    }

    /// ウィンドウを閉じた。最後の 1 つなら、次に続きから始めるために残す。
    pub fn close(&mut self, id: gpui::WindowId) {
        if self.0.iter().any(|(i, _)| *i != id) {
            self.0.retain(|(i, _)| *i != id);
            self.write();
        }
    }

    fn write(&self) {
        let windows: Vec<Session> = self.0.iter().map(|(_, s)| s.clone()).collect();
        if let Some(all) = Session::join(&windows) {
            save_json(&session_path(), &all);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::test_dir;
    use std::fs;

    fn open(path: &Path) -> Settings {
        let mut s = Settings::default();
        s.base = s.to_map();
        s.sync(path, true);
        s
    }

    #[test]
    fn edits_made_elsewhere_survive() {
        let d = test_dir("settings");
        let p = d.join("settings.json");
        let (mut a, mut b) = (open(&p), open(&p));
        // エディタで文字サイズを変え、知らない項目も足す。
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.trim_start().starts_with("{\n  \"theme\""), "並び順が変わった: {text}");
        fs::write(&p, text.replacen("\"font_size\": 13.0", "\"font_size\": 18, \"memo\": \"x\"", 1)).unwrap();
        // 別々のウィンドウで別の項目を変えて保存する。
        a.show_hidden = true;
        a.sync(&p, true);
        b.favorites.push("C:\\x".into());
        b.sync(&p, true);
        assert_eq!((b.font_size, b.show_hidden), (18.0, true));
        let c = open(&p);
        assert_eq!((c.font_size, c.show_hidden, c.favorites.len()), (18.0, true, 1));
        assert!(fs::read_to_string(&p).unwrap().contains("memo"));
        // 変えていないウィンドウが最後に保存しても、古い値に戻さない。
        a.sync(&p, true);
        assert_eq!(open(&p).favorites.len(), 1);
    }

    #[test]
    fn all_windows_come_back() {
        let window = |w: f32| Session { window: Some([0., 0., w, 500.]), maximized: w > 900., ..Default::default() };
        let windows = [window(800.), window(1000.), window(700.)];
        let text = serde_json::to_string(&Session::join(&windows).unwrap()).unwrap();
        assert_eq!(Session::split(serde_json::from_str(&text).unwrap()), windows);
        // 前の版のファイルは、ウィンドウ 1 つとして読む。
        let old = Session::split(serde_json::from_str(r#"{"window":[1,2,800,600],"recent":["C:\\x"]}"#).unwrap());
        assert_eq!((old.len(), old[0].recent.len()), (1, 1));
    }

    #[test]
    fn broken_file_is_kept_aside() {
        let d = test_dir("broken");
        let p = d.join("settings.json");
        let mut a = open(&p);
        for broken in ["{ \"font_size\": ", "{ \"font_size\": \"big\" }"] {
            fs::write(&p, broken).unwrap();
            a.sync(&p, false);
            assert_eq!(fs::read_to_string(&p).unwrap(), broken, "書きかけを上書きした");
            a.sync(&p, true);
            assert_eq!(fs::read_to_string(p.with_extension("json.bak")).unwrap(), broken);
            assert_eq!(open(&p).font_size, 13.0);
        }
    }
}
