//! ファイルシステムの読み込み・並べ替え・表示用の整形。UI に依存しない。

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_drive: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    /// シンボリックリンクかジャンクション。
    pub is_link: bool,
}

impl Entry {
    pub fn ext(&self) -> String {
        if self.is_dir {
            return String::new();
        }
        Path::new(&self.name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Kind,
    Size,
}

/// フォルダの中身を読む。`path` が空なら「PC」（ドライブ一覧）を返す。
pub fn read_dir(path: &Path) -> std::io::Result<Vec<Entry>> {
    if path.as_os_str().is_empty() {
        return Ok(drives());
    }
    let mut out = Vec::new();
    for item in std::fs::read_dir(path)? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        let p = item.path();
        // リンクだけは先を調べ、失敗したらリンク自体の情報を使う。ほかは一覧と一緒に届いた情報で足りる。
        let is_link = item.file_type().is_ok_and(|t| t.is_symlink());
        let meta = if is_link { std::fs::metadata(&p).or_else(|_| item.metadata()) } else { item.metadata() };
        let (is_dir, size, modified, attrs) = match meta {
            Ok(m) => (m.is_dir(), if m.is_dir() { 0 } else { m.len() }, m.modified().ok(), attributes(&m)),
            Err(_) => (false, 0, None, 0),
        };
        out.push(Entry {
            name,
            path: p,
            is_dir,
            is_drive: false,
            size,
            modified,
            hidden: attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0,
            is_link,
        });
    }
    Ok(out)
}

/// 読み込みに失敗した理由。
pub struct LoadError {
    pub message: String,
    /// フォルダがなくなっている（ネットワークにつながらない場合などは含まない）。
    pub missing: bool,
}

/// 読み込んだ中身と、そのときのフォルダの更新日時。
pub struct Listing {
    pub entries: Vec<Entry>,
    pub stamp: Option<SystemTime>,
}

pub fn load(path: &Path) -> Result<Listing, LoadError> {
    // 読んでいる間の変更を見落とさないよう、日時は先に調べる。
    let stamp = stamp(path);
    match read_dir(path) {
        Ok(entries) => Ok(Listing { entries, stamp }),
        // 2 = ファイルがない、3 = パスがない
        Err(e) => Err(LoadError { missing: matches!(e.raw_os_error(), Some(2 | 3)), message: e.to_string() }),
    }
}

/// フォルダの更新日時。項目が増えたり減ったり、名前が変わったりすると変わる。
pub fn stamp(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(windows)]
fn attributes(m: &std::fs::Metadata) -> u32 {
    m.file_attributes()
}
#[cfg(not(windows))]
fn attributes(_m: &std::fs::Metadata) -> u32 {
    0
}

/// 存在するドライブの一覧（`C:\` など）。
pub fn drives() -> Vec<Entry> {
    crate::shell::logical_drives()
        .into_iter()
        .map(|(root, label)| Entry {
            name: label,
            path: PathBuf::from(&root),
            is_dir: true,
            is_drive: true,
            ..Default::default()
        })
        .collect()
}

/// サブフォルダだけを名前順で返す（ツリー用）。
pub fn read_subdirs(path: &Path, show_hidden: bool) -> Vec<(String, PathBuf)> {
    let Ok(entries) = read_dir(path) else {
        return Vec::new();
    };
    let mut dirs: Vec<_> = entries
        .into_iter()
        .filter(|e| e.is_dir && (show_hidden || !e.hidden))
        .map(|e| (e.name, e.path))
        .collect();
    dirs.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    dirs
}

pub fn sort_entries(entries: &mut [Entry], key: SortKey, ascending: bool) {
    entries.sort_by(|a, b| {
        // フォルダは常に先（降順でも）。
        match (a.is_dir, b.is_dir) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let ord = match key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            SortKey::Modified => a.modified.cmp(&b.modified).then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Kind => a.ext().cmp(&b.ext()).then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Size => a.size.cmp(&b.size).then_with(|| natural_cmp(&a.name, &b.name)),
        };
        if ascending { ord } else { ord.reverse() }
    });
}

/// 数字部分を数値として比べる自然順比較（大文字小文字を区別しない）。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let na: String = std::iter::from_fn(|| ai.next_if(|c| c.is_ascii_digit())).collect();
                    let nb: String = std::iter::from_fn(|| bi.next_if(|c| c.is_ascii_digit())).collect();
                    let ta = na.trim_start_matches('0');
                    let tb = nb.trim_start_matches('0');
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    let la = ca.to_lowercase().next().unwrap_or(ca);
                    let lb = cb.to_lowercase().next().unwrap_or(cb);
                    if la != lb {
                        return la.cmp(&lb);
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

pub fn format_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if size < 1024 {
        return format!("{size} B");
    }
    let mut v = size as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v >= 100.0 { format!("{v:.0} {}", UNITS[u]) } else { format!("{v:.1} {}", UNITS[u]) }
}

pub fn format_time(t: Option<SystemTime>, fmt: &str) -> String {
    match t {
        Some(t) => {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            dt.format(fmt).to_string()
        }
        None => String::new(),
    }
}

/// `%USERPROFILE%` などの環境変数を展開し、`~` をホームに置き換える。
pub fn expand_path(input: &str) -> PathBuf {
    let s = input.trim().trim_matches('"');
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            match std::env::var(name) {
                Ok(v) if !name.is_empty() => out.push_str(&v),
                _ => {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    if let Some(stripped) = out.strip_prefix('~')
        && let Some(home) = dirs::home_dir()
    {
        return home.join(stripped.trim_start_matches(['\\', '/']));
    }
    // `C:` だけならルートにする。
    if out.len() == 2 && out.ends_with(':') {
        out.push('\\');
    }
    PathBuf::from(out)
}

/// パンくずリスト用にパスを分解する。`C:\a\b` → [("C:", C:\), ("a", C:\a), ("b", C:\a\b)]
pub fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        let label = match comp {
            std::path::Component::Prefix(p) => p.as_os_str().to_string_lossy().into_owned(),
            std::path::Component::RootDir => {
                // Prefix の直後のルートは見出しに含めず、パスにだけ反映する。
                if let Some(last) = out.last_mut() {
                    let (_, p): &mut (String, PathBuf) = last;
                    *p = acc.clone();
                    continue;
                }
                "\\".into()
            }
            other => other.as_os_str().to_string_lossy().into_owned(),
        };
        out.push((label, acc.clone()));
    }
    out
}

/// 衝突しない新しい名前を作る（`新しいフォルダー`, `新しいフォルダー (2)` …）。
pub fn unique_name(dir: &Path, base: &str, ext: Option<&str>) -> String {
    let make = |n: usize| {
        let stem = if n == 1 { base.to_string() } else { format!("{base} ({n})") };
        match ext {
            Some(e) => format!("{stem}.{e}"),
            None => stem,
        }
    };
    (1..)
        .map(make)
        .find(|name| !dir.join(name).exists())
        .expect("infinite iterator")
}

pub fn display_name(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return crate::i18n::t("this_pc").to_string();
    }
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// テスト用の空のフォルダ。終わると消える。
#[cfg(test)]
pub fn test_dir(name: &str) -> TestDir {
    let dir = std::env::temp_dir().join(format!("reExplorer-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 短い形（8.3）の名前のままだと、シェルが返すパスと一致しない。
    let full = std::fs::canonicalize(&dir).unwrap();
    TestDir(PathBuf::from(full.to_string_lossy().trim_start_matches(r"\\?\")))
}

#[cfg(test)]
pub struct TestDir(PathBuf);

#[cfg(test)]
impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["a10", "a2", "A1", "b", "a02x"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["A1", "a2", "a02x", "a10", "b"]);
    }

    #[test]
    fn natural_equal_numbers_fall_back() {
        assert_eq!(natural_cmp("file1", "file1"), Ordering::Equal);
        assert_eq!(natural_cmp("x", "x1"), Ordering::Less);
    }

    #[test]
    fn size_format() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(200 * 1024 * 1024), "200 MB");
    }

    #[test]
    fn crumbs() {
        let c = breadcrumbs(Path::new(r"C:\Users\foo"));
        let labels: Vec<_> = c.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, vec!["C:", "Users", "foo"]);
        assert_eq!(c[0].1, PathBuf::from(r"C:\"));
        assert_eq!(c[2].1, PathBuf::from(r"C:\Users\foo"));
    }

    #[test]
    fn expand() {
        assert_eq!(expand_path("D:"), PathBuf::from(r"D:\"));
        assert_eq!(expand_path("\"C:\\x\""), PathBuf::from(r"C:\x"));
        assert_eq!(expand_path("%__NOPE__%\\a"), PathBuf::from(r"%__NOPE__%\a"));
    }

    #[test]
    fn sort_dirs_first() {
        let e = |n: &str, d: bool, s: u64| Entry {
            name: n.into(),
            path: n.into(),
            is_dir: d,
            size: s,
            ..Default::default()
        };
        let mut v = vec![e("b.txt", false, 1), e("z", true, 0), e("a.txt", false, 5)];
        sort_entries(&mut v, SortKey::Size, false);
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["z", "a.txt", "b.txt"]);
    }
}
