//! タブ（1 つのフォルダビュー）の状態。描画と I/O は持たない。

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use gpui::UniformListScrollHandle;

use crate::fs::{Entry, SortKey, sort_entries};

pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    /// 表示中の項目（`entries` の添字）。隠しファイルとフィルタを反映した後のもの。
    pub visible: Vec<usize>,
    /// 選択（`visible` の添字）。
    pub selected: BTreeSet<usize>,
    pub cursor: Option<usize>,
    pub anchor: Option<usize>,
    pub sort: SortKey,
    pub ascending: bool,
    pub filter: String,
    pub filter_open: bool,
    pub loading: bool,
    pub loaded_once: bool,
    pub error: Option<String>,
    /// VS Code のプレビュータブ（斜体、次のシングルクリックで置き換わる）。
    pub preview: bool,
    pub scroll: UniformListScrollHandle,
    pub load_gen: u64,
    /// 読み込み完了後に選択する項目と、続けて名前変更を始めるか。
    pub pending_select: Option<PathBuf>,
    pub pending_rename: bool,
}

impl Tab {
    pub fn new(id: u64, path: PathBuf) -> Self {
        Self {
            id,
            path,
            back: Vec::new(),
            forward: Vec::new(),
            entries: Vec::new(),
            visible: Vec::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            sort: SortKey::Name,
            ascending: true,
            filter: String::new(),
            filter_open: false,
            loading: false,
            loaded_once: false,
            error: None,
            preview: false,
            scroll: UniformListScrollHandle::new(),
            load_gen: 0,
            pending_select: None,
            pending_rename: false,
        }
    }

    pub fn title(&self) -> String {
        crate::fs::display_name(&self.path)
    }

    pub fn entry(&self, visible_ix: usize) -> Option<&Entry> {
        self.visible.get(visible_ix).and_then(|&i| self.entries.get(i))
    }

    pub fn selected_entries(&self) -> Vec<&Entry> {
        self.selected.iter().filter_map(|&i| self.entry(i)).collect()
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_entries().into_iter().map(|e| e.path.clone()).collect()
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor.and_then(|c| self.entry(c))
    }

    /// 移動先を履歴に積んで切り替える（読み込みは呼び出し側）。
    pub fn navigate(&mut self, path: PathBuf) {
        if path == self.path {
            return;
        }
        let old = std::mem::replace(&mut self.path, path);
        self.back.push(old);
        if self.back.len() > 100 {
            self.back.remove(0);
        }
        self.forward.clear();
        self.reset_view();
    }

    pub fn go_back(&mut self) -> bool {
        let Some(prev) = self.back.pop() else { return false };
        let cur = std::mem::replace(&mut self.path, prev);
        self.pending_select = Some(cur.clone());
        self.forward.push(cur);
        self.reset_view();
        true
    }

    pub fn go_forward(&mut self) -> bool {
        let Some(next) = self.forward.pop() else { return false };
        let cur = std::mem::replace(&mut self.path, next);
        self.back.push(cur);
        self.reset_view();
        true
    }

    /// 親フォルダへ。ドライブのルートからは「PC」へ。
    pub fn parent(&self) -> Option<PathBuf> {
        if self.path.as_os_str().is_empty() {
            return None;
        }
        Some(self.path.parent().map(Path::to_path_buf).unwrap_or_default())
    }

    fn reset_view(&mut self) {
        self.entries.clear();
        self.visible.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.filter.clear();
        self.filter_open = false;
        self.error = None;
        self.loaded_once = false;
    }

    /// 読み込んだ項目を反映する。選択は可能な限りパスで引き継ぐ。
    pub fn set_entries(&mut self, mut entries: Vec<Entry>, show_hidden: bool) {
        let keep: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        let cursor_path = self.cursor_entry().map(|e| e.path.clone());
        sort_entries(&mut entries, self.sort, self.ascending);
        self.entries = entries;
        self.loading = false;
        self.loaded_once = true;
        self.error = None;
        self.rebuild_visible(show_hidden, &keep, cursor_path);
    }

    pub fn resort(&mut self, show_hidden: bool) {
        let keep: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        let cursor_path = self.cursor_entry().map(|e| e.path.clone());
        sort_entries(&mut self.entries, self.sort, self.ascending);
        self.rebuild_visible(show_hidden, &keep, cursor_path);
    }

    pub fn refilter(&mut self, show_hidden: bool) {
        let keep: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        let cursor_path = self.cursor_entry().map(|e| e.path.clone());
        self.rebuild_visible(show_hidden, &keep, cursor_path);
    }

    fn rebuild_visible(&mut self, show_hidden: bool, keep: &HashSet<PathBuf>, cursor_path: Option<PathBuf>) {
        let needle = self.filter.to_lowercase();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| show_hidden || !e.hidden)
            .filter(|(_, e)| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect();
        self.selected.clear();
        self.cursor = None;
        let pending = self.pending_select.take();
        for (vi, &ei) in self.visible.iter().enumerate() {
            let p = &self.entries[ei].path;
            if keep.contains(p) {
                self.selected.insert(vi);
            }
            if cursor_path.as_ref() == Some(p) {
                self.cursor = Some(vi);
            }
            if pending.as_ref() == Some(p) {
                self.selected.clear();
                self.selected.insert(vi);
                self.cursor = Some(vi);
            }
        }
        if self.cursor.is_none() && !self.visible.is_empty() {
            self.cursor = self.selected.iter().next().copied();
        }
        if let Some(c) = self.cursor {
            self.scroll.scroll_to_item(c, gpui::ScrollStrategy::Center);
        }
        self.anchor = self.cursor;
    }

    pub fn select_only(&mut self, ix: usize) {
        self.selected.clear();
        self.selected.insert(ix);
        self.cursor = Some(ix);
        self.anchor = Some(ix);
    }

    pub fn toggle(&mut self, ix: usize) {
        if !self.selected.remove(&ix) {
            self.selected.insert(ix);
        }
        self.cursor = Some(ix);
        self.anchor = Some(ix);
    }

    pub fn select_range_to(&mut self, ix: usize) {
        let anchor = self.anchor.unwrap_or(ix);
        let (a, b) = if anchor <= ix { (anchor, ix) } else { (ix, anchor) };
        self.selected = (a..=b).collect();
        self.cursor = Some(ix);
    }

    /// カーソルを `delta` 行動かす。`extend` なら範囲選択。
    pub fn move_cursor(&mut self, delta: isize, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() as isize - 1;
        let next = match self.cursor {
            Some(c) => (c as isize + delta).clamp(0, last) as usize,
            None => {
                if delta < 0 {
                    last as usize
                } else {
                    0
                }
            }
        };
        if extend {
            if self.anchor.is_none() {
                self.anchor = self.cursor.or(Some(next));
            }
            self.select_range_to(next);
        } else {
            self.select_only(next);
        }
        self.scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    pub fn move_cursor_to(&mut self, ix: usize, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let ix = ix.min(self.visible.len() - 1);
        if extend {
            self.select_range_to(ix);
        } else {
            self.select_only(ix);
        }
        self.scroll.scroll_to_item(ix, gpui::ScrollStrategy::Nearest);
    }

    /// 名前の先頭一致でジャンプする（タイプアヘッド）。
    pub fn jump_to_prefix(&mut self, prefix: &str) -> bool {
        let prefix = prefix.to_lowercase();
        let start = self.cursor.map(|c| c + if prefix.chars().count() == 1 { 1 } else { 0 }).unwrap_or(0);
        let n = self.visible.len();
        for k in 0..n {
            let vi = (start + k) % n;
            if self.entries[self.visible[vi]].name.to_lowercase().starts_with(&prefix) {
                self.select_only(vi);
                self.scroll.scroll_to_item(vi, gpui::ScrollStrategy::Nearest);
                return true;
            }
        }
        false
    }
}
