//! タブの状態。タブ（`Chain`）は、左から右へ連なるフォルダの列（`Tab`）を持つ。描画と I/O は持たない。

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui::{ScrollHandle, UniformListScrollHandle, point, px};

use crate::fs::{Entry, SortKey, sort_entries};

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 同じ場所か。Windows のパスなので大文字と小文字は区別しない。
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || Path::new(&a.to_string_lossy().to_lowercase()) == Path::new(&b.to_string_lossy().to_lowercase())
}

/// `root` から `deep` までのフォルダを、浅い順に並べる。つながっていなければ `root` だけ。
fn lineage(root: &Path, deep: &Path) -> Vec<PathBuf> {
    let mut paths = vec![deep.to_path_buf()];
    while !same_path(&paths[paths.len() - 1], root) {
        let last = &paths[paths.len() - 1];
        if last.as_os_str().is_empty() {
            return vec![root.to_path_buf()];
        }
        let parent = last.parent().map(Path::to_path_buf).unwrap_or_default();
        paths.push(parent);
    }
    paths.reverse();
    paths
}

/// 履歴の 1 件：左端の列、操作していた列、右端の列。
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    root: PathBuf,
    at: PathBuf,
    deep: PathBuf,
}

/// 1 つのタブ。フォルダを選ぶたびに、その中身の列が右に連なる。
///
/// 読み込みが済んだ列では「選択がフォルダ 1 つだけなら、次の列はそのフォルダ。それ以外なら次の列はない」
/// が成り立つ（`sync_child` が保つ）。
pub struct Chain {
    pub id: u64,
    pub views: Vec<Tab>,
    /// 操作中の列。
    pub active: usize,
    /// VS Code のプレビュータブ（斜体、次のシングルクリックで置き換わる）。
    pub preview: bool,
    pub back: Vec<Place>,
    pub forward: Vec<Place>,
    pub scroll: ScrollHandle,
    /// 前回の続きとして開き、まだ読み込めていない。フォルダがなくなっていたらタブごと閉じる。
    pub restored: bool,
    pub layout: Layout,
    /// 列ごとの（列、幅）。落ち着く先と、最後に描いたもの。
    goal: Vec<(u64, f32)>,
    drawn: Vec<(u64, f32)>,
    /// 動かし始めた時刻と、そのときの幅。
    motion: Option<(Instant, Vec<f32>)>,
    /// 前回の表示幅と列の幅。
    size: (i32, i32),
}

impl Chain {
    pub fn new(path: PathBuf) -> Self {
        Self {
            id: next_id(),
            views: vec![Tab::new(path)],
            active: 0,
            preview: false,
            back: Vec::new(),
            forward: Vec::new(),
            scroll: ScrollHandle::new(),
            restored: false,
            layout: Layout::default(),
            goal: Vec::new(),
            drawn: Vec::new(),
            motion: None,
            size: (0, 0),
        }
    }

    /// 並び順を決める。読み込む前に使う。
    pub fn sorted(mut self, (sort, ascending): (SortKey, bool)) -> Self {
        for view in &mut self.views {
            (view.sort, view.ascending) = (sort, ascending);
        }
        self
    }

    /// `root` から `deep` までの列を開いた状態で作る。
    pub fn restore(root: PathBuf, deep: PathBuf) -> Self {
        let mut chain = Self::new(root.clone());
        chain.restored = true;
        chain.go_to(Place { root, at: deep.clone(), deep });
        chain
    }

    pub fn tab(&self) -> &Tab {
        &self.views[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.views[self.active]
    }

    pub fn root(&self) -> &Path {
        &self.views[0].path
    }

    pub fn deepest(&self) -> &Path {
        &self.views[self.views.len() - 1].path
    }

    pub fn position(&self, path: &Path) -> Option<usize> {
        self.views.iter().position(|v| same_path(&v.path, path))
    }

    fn place(&self) -> Place {
        Place { root: self.root().into(), at: self.tab().path.clone(), deep: self.deepest().into() }
    }

    /// 移動する前に、今の場所を履歴に積む。
    pub fn remember(&mut self) {
        let place = self.place();
        if self.back.last() != Some(&place) {
            self.back.push(place);
        }
        if self.back.len() > 100 {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    /// `path` へ移動する。連なりの中にあればその列まで戻り、なければ新しい左端にする。
    pub fn navigate(&mut self, path: PathBuf) {
        if self.tab().path == path {
            return;
        }
        self.remember();
        if let Some(k) = self.position(&path) {
            self.views.truncate(k + 1);
            self.active = k;
            self.views[k].selected.clear();
        } else {
            let mut view = Tab::new(path);
            (view.sort, view.ascending) = (self.tab().sort, self.tab().ascending);
            self.views = vec![view];
            self.active = 0;
        }
    }

    pub fn can_go_up(&self) -> bool {
        self.active > 0 || self.views[0].parent().is_some()
    }

    /// 親フォルダへ。左に列があればそこへ移り、左端なら親の列を左に足す。
    pub fn go_up(&mut self) -> bool {
        if self.active > 0 {
            self.remember();
            self.active -= 1;
            return true;
        }
        let Some(parent) = self.views[0].parent() else { return false };
        self.remember();
        let mut view = Tab::new(parent);
        (view.sort, view.ascending) = (self.views[0].sort, self.views[0].ascending);
        view.pending_select = vec![self.views[0].path.clone()];
        self.views.insert(0, view);
        true
    }

    pub fn go_back(&mut self) -> bool {
        let Some(prev) = self.back.pop() else { return false };
        self.forward.push(self.place());
        self.go_to(prev);
        true
    }

    pub fn go_forward(&mut self) -> bool {
        let Some(next) = self.forward.pop() else { return false };
        self.back.push(self.place());
        self.go_to(next);
        true
    }

    /// 今ある列のうち共通する分は残して、`place` の列を並べ直す。
    fn go_to(&mut self, place: Place) {
        let paths = lineage(&place.root, &place.deep);
        let (sort, ascending) = (self.views[0].sort, self.views[0].ascending);
        let keep = self.views.iter().zip(&paths).take_while(|(v, p)| same_path(&v.path, p)).count();
        self.views.truncate(keep);
        for p in &paths[keep..] {
            let mut view = Tab::new(p.clone());
            (view.sort, view.ascending) = (sort, ascending);
            self.views.push(view);
        }
        for (view, child) in self.views.iter_mut().zip(&paths[1..]) {
            view.select_path(child);
        }
        let last = self.views.len() - 1;
        self.views[last].selected.clear();
        self.active = self.position(&place.at).unwrap_or(last);
    }

    /// 列 `k` の選択に合わせて、右の列を開くか閉じる。新しく開いたら true（読み込みは呼び出し側）。
    pub fn sync_child(&mut self, k: usize) -> bool {
        let Some(view) = self.views.get(k).filter(|v| v.loaded_once) else { return false };
        let folder = if view.selected.len() == 1 {
            view.selected.first().and_then(|&i| view.entry(i)).filter(|e| e.is_dir).map(|e| e.path.clone())
        } else {
            None
        };
        if let (Some(f), Some(next)) = (&folder, self.views.get(k + 1))
            && same_path(f, &next.path)
        {
            return false;
        }
        let (sort, ascending) = (view.sort, view.ascending);
        self.views.truncate(k + 1);
        self.active = self.active.min(k);
        let Some(folder) = folder else { return false };
        let mut child = Tab::new(folder);
        (child.sort, child.ascending) = (sort, ascending);
        self.views.push(child);
        true
    }

    /// 今回描く列の幅を決める。`snap` は、幅をドラッグしている間など、動きを付けないとき。
    /// 戻り値が true なら、まだ動いている途中。
    pub fn arrange(&mut self, area: f32, column: f32, snap: bool) -> bool {
        let n = self.views.len();
        self.layout = Layout::next(self.layout.end, self.active, n, area, column);
        let goal: Vec<(u64, f32)> = self.views.iter().enumerate().map(|(k, v)| (v.id, self.layout.width(k))).collect();
        let size = (area.round() as i32, column.round() as i32);
        if self.goal != goal {
            let ids = |l: &[(u64, f32)]| l.iter().map(|c| c.0).collect::<Vec<_>>();
            if ids(&self.goal) != ids(&goal) || self.size != size {
                // 右に隠れた列を見るために手でずらした分は、列が変わったら戻す。
                self.scroll.set_offset(point(px(0.), px(0.)));
            }
            let moves = !snap && self.size == size && !self.drawn.is_empty();
            self.motion = moves.then(|| {
                // 右に開いた列ははじめから普通の幅で、左に足した列は 0 から広げる。
                let first = goal.iter().position(|g| self.drawn.iter().any(|d| d.0 == g.0)).unwrap_or(0);
                let from = goal.iter().enumerate().map(|(k, g)| {
                    let was = self.drawn.iter().find(|d| d.0 == g.0).map(|d| d.1);
                    was.unwrap_or(if k < first { 0. } else { g.1 })
                });
                (Instant::now(), from.collect())
            });
            self.goal = goal;
        }
        self.size = size;
        self.drawn = self.goal.clone();
        if let Some((start, from)) = &self.motion {
            let t = start.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
            if t < 1. {
                let eased = 1. - (1. - t).powi(3);
                for (d, from) in self.drawn.iter_mut().zip(from) {
                    d.1 = from + (d.1 - from) * eased;
                }
                return true;
            }
            self.motion = None;
        }
        false
    }

    /// 列 `k` を描く幅。
    pub fn drawn_width(&self, k: usize) -> f32 {
        self.drawn.get(k).map_or(0., |d| d.1)
    }

    /// 最後に描いたときの、列 `id` の左端。
    pub fn drawn_left(&self, id: u64) -> Option<f32> {
        let k = self.drawn.iter().position(|d| d.0 == id)?;
        Some(self.drawn[..k].iter().map(|d| d.1).sum::<f32>() + f32::from(self.scroll.offset().x))
    }
}

/// 列がずれるときにかける時間。
const SLIDE: Duration = Duration::from_millis(140);

/// 列の並べ方。
///
/// 入りきるうちは同じ幅で並べる。入りきらなくなったら、深い側の `full` 列（既定の幅なら 2 列）を
/// いつも同じ位置に置き、それより上の階層は、残った左の場所に重ねて縮める。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// 普通の幅で見せる、いちばん右の列。列が閉じた後も、場所を空けて位置を保つために、列の数を超えることがある。
    end: usize,
    /// 普通の幅で見せる列の数。
    full: usize,
    /// 縮めた列の合計の幅。全部入りきるときは None。
    rest: Option<f32>,
    column: f32,
}

impl Layout {
    fn next(end: usize, active: usize, n: usize, area: f32, column: f32) -> Self {
        // 縮めた列のために、列の半分の幅は残す。
        let full = ((area / column - 0.5) as usize).max(1);
        // 右の列が開いたら、それが見えるところまで進む。閉じただけでは戻らない。
        let mut end = end.max((active + 1).min(n - 1));
        // 操作中の列が縮んだ側に入ったら、広げるために戻る。1 列しか入らない狭い場所では、その隣まで許す。
        if active + full.max(2) <= end {
            end = active + full.max(2) - 1;
        }
        let fits = n.max(end + 1) as f32 * column <= area + 1.;
        Self { end, full, rest: (!fits).then(|| (area - full as f32 * column).max(0.)), column }
    }

    fn squeezed(&self) -> usize {
        if self.rest.is_some() { (self.end + 1).saturating_sub(self.full) } else { 0 }
    }

    fn width(&self, k: usize) -> f32 {
        let (squeezed, rest) = (self.squeezed(), self.rest.unwrap_or(0.));
        if k >= squeezed {
            return self.column;
        }
        if self.full > 1 {
            return (rest / squeezed as f32).min(self.column);
        }
        // 狭い場所では操作中の列も縮むので、その分を多く取る。
        let above = if squeezed > 1 { ((rest - MIN_COLUMN_W).max(0.) / (squeezed - 1) as f32).min(28.) } else { 0. };
        if k + 1 < squeezed { above } else { (rest - above * k as f32).clamp(MIN_COLUMN_W, self.column.max(MIN_COLUMN_W)) }
    }

    /// 普通の列の幅を 1 変えたときに、列 `k` の右端が動く量。つかんだ境界をマウスに付いてこさせるために使う。
    pub fn step(&self, k: usize) -> f32 {
        if self.rest.is_none() || k >= self.end {
            return (k + 1) as f32;
        }
        let right = (self.end - k).min(self.full) as f32;
        let squeezed = self.squeezed();
        if k < squeezed { -(right * (k + 1) as f32 / squeezed as f32).max(1.) } else { -right }
    }
}

/// 既定で横に並べて見せる階層の数。これより深く進むと、上の階層を左に重ねて縮める。
const VISIBLE_LEVELS: f32 = 3.;
pub const MIN_COLUMN_W: f32 = 140.;

/// 幅 `area` の場所に並べる列 1 つの幅。`setting` が 0 なら `VISIBLE_LEVELS` 列がちょうど入る幅。
/// `details` は更新日時などに使う幅で、名前の部分は `MIN_COLUMN_W` より狭くしない。
pub fn column_width(setting: f32, details: f32, area: f32) -> f32 {
    if setting > 0. {
        setting.max(MIN_COLUMN_W) + details
    } else {
        (area / VISIBLE_LEVELS).floor().max(MIN_COLUMN_W + details)
    }
}

/// 1 つの列（1 つのフォルダの一覧）。
pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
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
    /// 読み込んだときのフォルダの更新日時。変わっていたら読み直す。
    pub stamp: Option<SystemTime>,
    /// 読み込んだときの中身をまとめた値（`fs::digest`）。
    pub digest: u64,
    pub filter_open: bool,
    pub loading: bool,
    pub loaded_once: bool,
    /// 読み込みに時間がかかっている（それまでは「読み込み中」を出さず、ちらつきを防ぐ）。
    pub slow: bool,
    pub error: Option<String>,
    pub scroll: UniformListScrollHandle,
    pub load_gen: u64,
    /// 読み込み完了後に選択する項目と、続けて名前変更を始めるか。
    pub pending_select: Vec<PathBuf>,
    pub pending_rename: bool,
    /// 読み込み完了後に、何も選んでいなければ先頭を選ぶ。
    pub select_first: bool,
    /// 読み込み完了後に、何も選んでいなければカーソルの項目を選ぶ（削除した項目の隣へ移る）。
    pub select_cursor: bool,
}

impl Tab {
    pub fn new(path: PathBuf) -> Self {
        Self {
            id: next_id(),
            path,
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
            slow: false,
            error: None,
            scroll: UniformListScrollHandle::new(),
            load_gen: 0,
            pending_select: Vec::new(),
            pending_rename: false,
            stamp: None,
            digest: 0,
            select_first: false,
            select_cursor: false,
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

    /// 名前の変更やプロパティ、プレビューの対象。選んでいない項目は対象にしない。
    pub fn target_entry(&self) -> Option<&Entry> {
        self.cursor.filter(|c| self.selected.contains(c)).or(self.selected.first().copied()).and_then(|c| self.entry(c))
    }

    /// カーソルの項目がなくなるときに、代わりになる隣の項目。下、なければ上を探す。
    fn neighbor(&self, left: &[Entry]) -> Option<PathBuf> {
        let at = self.cursor?;
        let left: HashSet<&Path> = left.iter().map(|e| e.path.as_path()).collect();
        if left.contains(self.entry(at)?.path.as_path()) {
            return None;
        }
        let order = (at..self.visible.len()).chain((0..at).rev());
        order.filter_map(|i| self.entry(i)).map(|e| &e.path).find(|p| left.contains(p.as_path())).cloned()
    }

    /// 親フォルダへ。ドライブのルートからは「PC」へ。
    pub fn parent(&self) -> Option<PathBuf> {
        if self.path.as_os_str().is_empty() {
            return None;
        }
        Some(self.path.parent().map(Path::to_path_buf).unwrap_or_default())
    }

    /// `path` の項目を選ぶ。まだ読み込んでいなければ、読み込んだ後に選ぶ。
    pub fn select_path(&mut self, path: &Path) {
        match (0..self.visible.len()).find(|&i| self.entry(i).is_some_and(|e| same_path(&e.path, path))) {
            Some(i) => self.move_cursor_to(i, false),
            None => self.pending_select = vec![path.to_path_buf()],
        }
    }

    /// 読み込んだ項目を反映する。選択は可能な限りパスで引き継ぐ。
    pub fn set_entries(&mut self, mut entries: Vec<Entry>, show_hidden: bool) {
        let keep: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        let cursor_path = self.neighbor(&entries).or_else(|| self.cursor_entry().map(|e| e.path.clone()));
        sort_entries(&mut entries, self.sort, self.ascending);
        self.entries = entries;
        let first = !self.loaded_once;
        self.loading = false;
        self.loaded_once = true;
        self.error = None;
        // 読み直しただけなら、見ている位置を動かさない。
        let reveal = first || !self.pending_select.is_empty();
        self.rebuild_visible(show_hidden, &keep, cursor_path);
        if std::mem::take(&mut self.select_cursor)
            && self.selected.is_empty()
            && let Some(c) = self.cursor
        {
            self.select_only(c);
        }
        if reveal {
            self.reveal_cursor();
        }
    }

    pub fn resort(&mut self, show_hidden: bool) {
        let keep: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        let cursor_path = self.cursor_entry().map(|e| e.path.clone());
        sort_entries(&mut self.entries, self.sort, self.ascending);
        self.rebuild_visible(show_hidden, &keep, cursor_path);
        self.reveal_cursor();
    }

    pub fn refilter(&mut self, show_hidden: bool) {
        let keep: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        let cursor_path = self.cursor_entry().map(|e| e.path.clone());
        self.rebuild_visible(show_hidden, &keep, cursor_path);
        self.reveal_cursor();
    }

    fn rebuild_visible(&mut self, show_hidden: bool, keep: &HashSet<PathBuf>, cursor_path: Option<PathBuf>) {
        let needle = self.filter.to_lowercase();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| show_hidden || !e.hidden)
            .filter(|(_, e)| needle.is_empty() || crate::fs::name_matches(&e.name.to_lowercase(), &needle))
            .map(|(i, _)| i)
            .collect();
        self.selected.clear();
        self.cursor = None;
        let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        let pending: HashSet<PathBuf> = std::mem::take(&mut self.pending_select).iter().map(|p| lower(p)).collect();
        let mut pending_at = BTreeSet::new();
        for (vi, &ei) in self.visible.iter().enumerate() {
            let p = &self.entries[ei].path;
            if keep.contains(p) {
                self.selected.insert(vi);
            }
            if cursor_path.as_ref() == Some(p) {
                self.cursor = Some(vi);
            }
            if !pending.is_empty() && pending.contains(&lower(p)) {
                pending_at.insert(vi);
            }
        }
        // 引き継いだ選択より優先する。名前の変更はカーソルの項目に効くので、並び順に左右されてはいけない。
        if let Some(&vi) = pending_at.first() {
            self.selected = pending_at;
            self.cursor = Some(vi);
        }
        if self.cursor.is_none() && !self.visible.is_empty() {
            self.cursor = self.selected.iter().next().copied();
        }
        self.anchor = self.cursor;
    }

    fn reveal_cursor(&self) {
        if let Some(c) = self.cursor {
            self.scroll.scroll_to_item(c, gpui::ScrollStrategy::Center);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> Entry {
        let path = PathBuf::from(path);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        Entry { name, path, is_dir, ..Default::default() }
    }

    fn paths(chain: &Chain) -> Vec<String> {
        chain.views.iter().map(|v| v.path.to_string_lossy().into_owned()).collect()
    }

    /// `C:\w` に a, b（フォルダ）と f.txt があり、`a` を選んで右に開いた状態。
    fn opened() -> Chain {
        let mut chain = Chain::new("C:\\w".into());
        chain.views[0]
            .set_entries(vec![entry("C:\\w\\a", true), entry("C:\\w\\b", true), entry("C:\\w\\f.txt", false)], false);
        chain.views[0].select_only(0);
        assert!(chain.sync_child(0));
        chain
    }

    #[test]
    fn selection_opens_and_closes_child() {
        let mut chain = opened();
        assert_eq!(paths(&chain), ["C:\\w", "C:\\w\\a"]);
        assert_eq!(chain.active, 0);
        // 同じ選択なら開き直さない
        assert!(!chain.sync_child(0));
        // 別のフォルダなら入れ替わる
        chain.views[0].select_only(1);
        assert!(chain.sync_child(0));
        assert_eq!(paths(&chain), ["C:\\w", "C:\\w\\b"]);
        // 複数選択とファイルでは閉じる
        chain.views[0].toggle(0);
        assert!(!chain.sync_child(0));
        assert_eq!(chain.views.len(), 1);
        chain.views[0].select_only(2);
        assert!(!chain.sync_child(0));
        assert_eq!(chain.views.len(), 1);
    }

    #[test]
    fn pending_item_wins_over_kept_selection() {
        // 新しい項目が、前のカーソルより上と下のどちらに並んでも、それだけが選ばれる。
        for new in ["C:\\w\\0", "C:\\w\\z"] {
            let mut tab = Tab::new("C:\\w".into());
            tab.set_entries(vec![entry("C:\\w\\m", true)], false);
            tab.select_only(0);
            tab.pending_select = vec![new.into()];
            tab.set_entries(vec![entry("C:\\w\\m", true), entry(new, true)], false);
            assert_eq!(tab.cursor_entry().unwrap().path, Path::new(new));
            assert_eq!(tab.selected_paths(), [PathBuf::from(new)]);
        }
    }

    #[test]
    fn all_pasted_items_are_selected() {
        let mut tab = Tab::new("C:\\w".into());
        tab.pending_select = vec!["C:\\w\\C".into(), "C:\\w\\b".into()];
        tab.set_entries(["a", "b", "c"].map(|n| entry(&format!("C:\\w\\{n}"), false)).into(), false);
        assert_eq!((tab.selected, tab.cursor), (BTreeSet::from([1, 2]), Some(1)));
    }

    /// 列 `n` 本を並べたときの（左端、幅）。
    fn spans(l: &Layout, n: usize) -> Vec<(f32, f32)> {
        let mut x = 0.;
        (0..n).map(|k| { let w = l.width(k); x += w; (x - w, w) }).collect()
    }

    #[test]
    fn deep_columns_stay_in_place() {
        let w = column_width(0., 0., 900.);
        let next = |l: &Layout, active, n| Layout::next(l.end, active, n, 900., w);
        // 3 階層目までは同じ幅で並ぶ。3 列目でファイルを選んでも動かない。
        let l = next(&Layout::default(), 1, 3);
        assert_eq!(spans(&l, 3), [(0., 300.), (300., 300.), (600., 300.)]);
        assert_eq!(next(&l, 2, 3), l);
        // 4 階層目からは、操作中の列が中央、その中身が右。上の階層は左に重なる。
        let l4 = next(&l, 2, 4);
        assert_eq!(spans(&l4, 4), [(0., 150.), (150., 150.), (300., 300.), (600., 300.)]);
        let l6 = next(&next(&l4, 3, 5), 4, 6);
        assert_eq!(spans(&l6, 6)[4..], [(300., 300.), (600., 300.)]);
        // 右の列が閉じても、開き直しても、位置は変わらない。
        assert_eq!(next(&l4, 2, 3), l4);
        assert_eq!(next(&next(&l4, 2, 3), 2, 4), l4);
        // 縮んだ列に戻ると、その列が広がる。
        let back = next(&l4, 1, 3);
        assert_eq!(spans(&back, 3), [(0., 300.), (300., 300.), (600., 300.)]);
    }

    #[test]
    fn narrow_places_keep_the_active_column_readable() {
        // 更新日時などを出していて、1 列しか入りきらない。
        let l = Layout::next(0, 2, 4, 700., 500.);
        let s = spans(&l, 4);
        assert!(s[2].1 >= MIN_COLUMN_W && s[0].1 > 20. && s[3] == (200., 500.), "{s:?}");
        assert!(Layout::next(0, 0, 1, 100., 140.).width(0) == 140.);
    }

    #[test]
    fn column_edges_follow_the_mouse() {
        assert_eq!(column_width(200., 360., 1000.), 560.);
        assert_eq!(column_width(0., 0., 300.), MIN_COLUMN_W);
        for (active, n) in [(0, 2), (2, 4), (3, 5)] {
            let l = Layout::next(0, active, n, 900., 300.);
            let wider = Layout::next(0, active, n, 900., 302.);
            for k in 0..l.end {
                let edge = |l: &Layout| { let s = spans(l, n)[k]; s.0 + s.1 };
                assert!((edge(&wider) - edge(&l) - 2. * l.step(k)).abs() < 1.5, "{n} 列の {k}");
            }
        }
    }

    #[test]
    fn child_closes_when_folder_disappears() {
        let mut chain = opened();
        chain.active = 1;
        chain.views[0].set_entries(vec![entry("C:\\w\\b", true)], false);
        assert!(!chain.sync_child(0));
        assert_eq!(paths(&chain), ["C:\\w"]);
        assert_eq!(chain.active, 0);
    }

    #[test]
    fn unloaded_column_keeps_children() {
        let mut chain = Chain::restore("C:\\w".into(), "C:\\w\\a\\x".into());
        assert_eq!(paths(&chain), ["C:\\w", "C:\\w\\a", "C:\\w\\a\\x"]);
        assert!(!chain.sync_child(0));
        assert_eq!(chain.views.len(), 3);
        // 読み込むと、途中のフォルダが選ばれ、右の列はそのまま残る
        chain.views[0].set_entries(vec![entry("C:\\w\\A", true), entry("C:\\w\\b", true)], false);
        assert!(!chain.sync_child(0));
        assert_eq!(chain.views.len(), 3);
        assert_eq!(chain.views[0].selected_paths(), [PathBuf::from("C:\\w\\A")]);
    }

    #[test]
    fn up_adds_parent_and_history_restores_columns() {
        let mut chain = opened();
        assert!(chain.go_up());
        assert_eq!(paths(&chain), ["C:\\", "C:\\w", "C:\\w\\a"]);
        assert_eq!(chain.active, 0);
        assert!(chain.go_back());
        assert_eq!(paths(&chain), ["C:\\w", "C:\\w\\a"]);
        chain.navigate("D:\\z".into());
        assert_eq!(paths(&chain), ["D:\\z"]);
        assert!(chain.forward.is_empty());
        assert!(chain.go_back());
        assert_eq!(paths(&chain), ["C:\\w", "C:\\w\\a"]);
        assert!(chain.go_forward());
        assert_eq!(paths(&chain), ["D:\\z"]);
    }

    #[test]
    fn navigate_inside_chain_returns_to_column() {
        let mut chain = opened();
        chain.active = 1;
        chain.navigate("C:\\w".into());
        assert_eq!(paths(&chain), ["C:\\w"]);
        assert!(chain.views[0].selected.is_empty());
    }

    #[test]
    fn lineage_reaches_root() {
        let l = |a: &str, b: &str| lineage(Path::new(a), Path::new(b)).len();
        assert_eq!(l("", "C:\\w\\a"), 4);
        assert_eq!(l("C:\\w", "C:\\w"), 1);
        assert_eq!(l("D:\\", "C:\\w"), 1);
    }
}
