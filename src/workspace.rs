//! ルートビュー：状態と操作。描画は ui.rs / sidebar.rs / palette.rs / preview.rs。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::future::{Either, select};
use gpui::{
    App, AppContext, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle, Focusable, Pixels, Point, PromptButton, PromptLevel, ScrollHandle, Subscription, Task, Window,
};

use crate::actions::*;
use crate::fileop::{self, Done, FileOp};
use crate::fs::{self, Entry, Listing, LoadError, SortKey};
use crate::i18n::t;
use crate::menu::ContextMenuState;
use crate::palette::{Palette, PaletteMode};
use crate::preview::PreviewState;
use crate::settings::{OpenWindows, Session, SessionGroup, Settings};
use crate::shell::{self, DropKind};
use crate::sidebar::{SearchState, TreeState};
use crate::tab::{Chain, Tab};
use crate::text_input::{InputEvent, TextInput};

/// 続けて開いた列は、選択が落ち着くまでこの時間だけ読み込みを待つ。
const SETTLE: Duration = Duration::from_millis(150);
/// これより多くの項目を一度に開くときは確かめる。
const OPEN_MANY: usize = 10;

/// 項目がこれより多いフォルダでは、ファイルの書き換えを調べない。
const DEEP_CHECK: usize = 2000;

/// 文字の大きさの既定値。行の高さや更新日時などの幅は、これとの比で決める。
const BASE_FONT: f32 = 13.;

/// 確認の窓の答え。Esc と × はキャンセルになる。
fn answers(yes: &str) -> [PromptButton; 2] {
    [PromptButton::Other(t(yes).into()), PromptButton::Cancel(t("cancel").into())]
}

/// 画面を分割できる数。
pub const MAX_GROUPS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SidebarView {
    Explorer,
    Favorites,
    Search,
}

pub struct Group {
    pub tabs: Vec<Chain>,
    pub active: usize,
    /// 区画の大きさの比。区画の先頭のグループのものを使う。
    pub weight: f32,
    /// 前のグループと同じ区画に入れ、並びと交わる向きに重ねる。
    pub joined: bool,
    /// 区画の中での大きさの比。
    pub inner: f32,
    pub focus: FocusHandle,
    pub tab_scroll: ScrollHandle,
    /// 最後にスクロール位置を合わせたときの状態（タブ id、見出し、タブの数、幅）。
    shown_tab: (u64, String, usize, i32),
}

impl Group {
    fn new(tabs: Vec<Chain>, weight: f32, cx: &App) -> Self {
        let (focus, tab_scroll) = (cx.focus_handle(), ScrollHandle::new());
        Self { tabs, active: 0, weight, joined: false, inner: 1., focus, tab_scroll, shown_tab: Default::default() }
    }

    /// 選択中のタブが隠れていたら、見える位置までタブ列をスクロールする。
    /// 選択やタブの数、幅が変わったときだけ動かし、手でスクロールした位置は保つ。
    pub fn reveal_active_tab(&mut self, width: f32) {
        let now = (self.chain().id, self.tab().title(), self.tabs.len(), width.round() as i32);
        if self.shown_tab != now {
            self.shown_tab = now;
            self.tab_scroll.scroll_to_item(self.active);
        }
    }

    /// 表示中のタブ（列の連なり）。
    pub fn chain(&self) -> &Chain {
        &self.tabs[self.active]
    }
    pub fn chain_mut(&mut self) -> &mut Chain {
        &mut self.tabs[self.active]
    }
    /// 表示中のタブの、操作中の列。
    pub fn tab(&self) -> &Tab {
        self.chain().tab()
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        self.chain_mut().tab_mut()
    }
    fn view_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().flat_map(|c| &mut c.views).find(|v| v.id == id)
    }
}

pub struct RenameState {
    pub group: usize,
    pub tab_id: u64,
    pub path: PathBuf,
}

#[derive(Clone, Copy)]
pub enum ResizeKind {
    Sidebar,
    Preview,
    /// グループ `a` と `b` の境界。`inner` なら、同じ区画の中の境界。
    Group { a: usize, b: usize, inner: bool },
    /// 連なりの列の右端。`width` は、つかんだときの名前の部分の幅。
    /// `step` は、幅を 1 変えたときに境界が動く量（右端に寄せて表示しているときは負）。
    Column { width: f32, step: f32 },
}

pub struct RowClick {
    pub group: usize,
    pub tab_id: u64,
    pub entry: Entry,
    /// 押したときの、その列の左端の位置。
    pub left: f32,
}

/// 一覧の行を押して、まだ離していない状態。動かすとドラッグになる。
pub struct Press {
    pub at: Point<Pixels>,
    pub paths: Vec<PathBuf>,
    /// 複数選択の中の 1 つを押したとき：ドラッグせずに離したら、それだけを選ぶ（グループ、列、項目）。
    pub collapse: Option<(usize, u64, PathBuf)>,
}

/// 終わっていないファイル操作を待ってから閉じるもの。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Window,
    App,
}

pub struct Resize {
    pub kind: ResizeKind,
    pub start: f32,
    pub start_a: f32,
    pub start_b: f32,
}

pub struct Workspace {
    pub focus_handle: FocusHandle,
    pub settings: Settings,
    pub groups: Vec<Group>,
    pub active_group: usize,
    /// 区画を並べる向き。true なら上下。
    pub vertical_split: bool,
    pub sidebar_view: SidebarView,
    pub tree: TreeState,
    pub search: SearchState,
    pub palette: Option<Palette>,
    pub palette_input: Entity<TextInput>,
    pub address_editing: bool,
    pub address_input: Entity<TextInput>,
    pub filter_input: Entity<TextInput>,
    pub rename: Option<RenameState>,
    /// 次の描画で名前変更の入力欄にフォーカスする（window を持たない処理から開始するため）。
    pub focus_rename: bool,
    pub rename_input: Entity<TextInput>,
    pub menu: Option<ContextMenuState>,
    pub toast: Option<(String, bool)>,
    toast_task: Option<Task<()>>,
    pub closed_tabs: Vec<PathBuf>,
    pub recent: Vec<PathBuf>,
    pub preview: PreviewState,
    pub resize: Option<Resize>,
    /// 直前に 1 回だけ押した行。ダブルクリックの途中で列がずれても、この行を開く。
    pub last_click: Option<RowClick>,
    pub press: Option<Press>,
    /// パス欄の横のボタンを指しているグループ。対象の列に色を付ける。
    pub target_hint: Option<usize>,
    /// 取り消せる操作（新しいものが後ろ）。
    pub undo_stack: Vec<fileop::Undo>,
    undoing: bool,
    /// いちばん新しい取り消しに、1 度失敗している。
    undo_failed: bool,
    /// 切り取った項目（薄く見せる）と、そのときのクリップボードの番号。
    pub cut: HashSet<PathBuf>,
    cut_sequence: u32,
    /// ファイルをドラッグしている間、落とすとどうなるかの案内と、その位置。
    pub drop_hint: Option<(Point<Pixels>, String)>,
    window_active: bool,
    /// 終わっていないコピーや移動、削除の数。
    pub busy: usize,
    /// 閉じてよいかを尋ねている。
    asking: bool,
    pub leaving: Option<Leave>,
    /// 更新日時を調べている途中のフォルダ。つながらない場所を何度も調べないために覚える。
    polling: HashSet<PathBuf>,
    last_child: Option<Instant>,
    goto_task: Option<Task<()>>,
    _poll: Task<()>,
    typeahead: (String, Instant),
    load_tasks: HashMap<u64, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let palette_input = cx.new(|cx| TextInput::new("", cx));
        let address_input = cx.new(|cx| TextInput::new(t("path_placeholder"), cx));
        let filter_input = cx.new(|cx| TextInput::new(t("filter_placeholder"), cx));
        let rename_input = cx.new(|cx| TextInput::new("", cx));
        let search_input = cx.new(|cx| TextInput::new(t("search_placeholder"), cx));

        let subscriptions = vec![
            cx.subscribe_in(&palette_input, window, Self::on_palette_input),
            cx.subscribe_in(&address_input, window, Self::on_address_input),
            cx.subscribe_in(&filter_input, window, Self::on_filter_input),
            cx.subscribe_in(&rename_input, window, Self::on_rename_input),
            cx.subscribe_in(&search_input, window, Self::on_search_input),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                if this.window_active {
                    this.reload_settings(window, cx);
                    this.refresh_visible_tabs(cx);
                    this.tree.load_drives(cx);
                } else if this.menu.take().is_some() {
                    cx.notify();
                }
            }),
        ];

        // フォルダを監視する代わりに、更新日時を定期的に調べる。監視でフォルダを開いたままにすると、
        // ほかのアプリがその親フォルダの名前を変えられなくなる。
        let poll = cx.spawn_in(window, async move |this, cx| {
            for tick in 0u32.. {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let ok = this.update_in(cx, |this, window, cx| {
                    if this.window_active || tick % 5 == 0 {
                        // ファイルの書き換えは中身を読まないと分からないので、間を空けて調べる。
                        this.poll_folders(this.window_active && tick % 3 == 2, cx);
                    }
                    this.check_cut(cx);
                    this.remember_window(window, cx);
                    this.leave_if_done(window, cx);
                });
                if ok.is_err() {
                    break;
                }
            }
        });

        let mut ws = Self {
            focus_handle: cx.focus_handle(),
            sidebar_view: SidebarView::Explorer,
            tree: TreeState::default(),
            search: SearchState::new(search_input),
            palette: None,
            palette_input,
            address_editing: false,
            address_input,
            filter_input,
            rename: None,
            focus_rename: false,
            rename_input,
            menu: None,
            toast: None,
            toast_task: None,
            closed_tabs: Vec::new(),
            recent: Vec::new(),
            preview: PreviewState::default(),
            resize: None,
            last_click: None,
            press: None,
            target_hint: None,
            undo_stack: Vec::new(),
            undoing: false,
            undo_failed: false,
            cut: HashSet::new(),
            cut_sequence: 0,
            drop_hint: None,
            window_active: true,
            busy: 0,
            asking: false,
            leaving: None,
            polling: HashSet::new(),
            last_child: None,
            goto_task: None,
            _poll: poll,
            typeahead: (String::new(), Instant::now()),
            load_tasks: HashMap::new(),
            groups: Vec::new(),
            active_group: 0,
            vertical_split: false,
            settings,
            _subscriptions: subscriptions,
        };

        let sort = ws.default_sort();
        ws.recent = session.recent.clone();
        ws.vertical_split = session.vertical_split;
        for g in session.groups.iter().take(4) {
            // つながらない場所があっても起動を止めないよう、あるかどうかは読み込みの結果で分かる（finish_load）。
            let tabs: Vec<Chain> = g
                .tabs
                .iter()
                .enumerate()
                .map(|(i, root)| {
                    let deep = g.columns.get(i).unwrap_or(root);
                    Chain::restore(root.clone(), deep.clone()).sorted(sort)
                })
                .collect();
            if tabs.is_empty() {
                continue;
            }
            let mut group = Group::new(tabs, g.weight.max(0.1), cx);
            group.active = g.active.min(group.tabs.len() - 1);
            group.joined = g.joined && !ws.groups.is_empty();
            group.inner = if g.inner > 0. { g.inner.max(0.1) } else { 1. };
            ws.groups.push(group);
        }
        if ws.groups.is_empty() {
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"));
            ws.groups.push(Group::new(vec![Chain::new(home).sorted(sort)], 1.0, cx));
        }
        ws.active_group = session.active_group.min(ws.groups.len() - 1);
        for gi in 0..ws.groups.len() {
            ws.load_chain(gi, cx);
        }
        ws.tree.load_drives(cx);
        ws.focus_list(window, cx);
        ws.remember_window(window, cx);
        ws
    }

    /// 並びの 1 区画ごとの、グループの範囲。
    pub fn cells(&self) -> Vec<Range<usize>> {
        let starts: Vec<usize> = (0..self.groups.len()).filter(|&i| i == 0 || !self.groups[i].joined).collect();
        let ends = starts.iter().skip(1).copied().chain([self.groups.len()]);
        starts.iter().copied().zip(ends).map(|(a, b)| a..b).collect()
    }

    pub fn group(&self) -> &Group {
        &self.groups[self.active_group]
    }
    fn group_mut(&mut self) -> &mut Group {
        &mut self.groups[self.active_group]
    }
    pub fn tab(&self) -> &Tab {
        self.group().tab()
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        self.group_mut().tab_mut()
    }

    /// 新しく開くタブの並び順。
    fn default_sort(&self) -> (SortKey, bool) {
        (SortKey::parse(&self.settings.sort_by), self.settings.sort_ascending)
    }

    fn new_chain(&self, path: PathBuf) -> Chain {
        Chain::new(path).sorted(self.default_sort())
    }

    /// 一覧とツリーの文字の大きさ。極端な設定でも画面が崩れない範囲に収める。
    pub fn font_size(&self) -> f32 {
        self.settings.font_size.clamp(8., 24.)
    }

    /// 既定の文字の大きさとの比。
    pub fn scale(&self) -> f32 {
        self.font_size() / BASE_FONT
    }

    /// 一覧とツリーの行の高さ。
    pub fn row_h(&self) -> f32 {
        (self.font_size() + 9.).max(22.)
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.group().focus, cx);
    }

    pub fn hwnd(&self, window: &Window) -> Option<isize> {
        shell::hwnd_of(window)
    }

    // ------------------------------------------------------------------
    // 読み込み

    /// グループ `gi` の表示中のタブの、すべての列を読み込む。
    pub fn load_chain(&mut self, gi: usize, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get(gi) else { return };
        let ids: Vec<u64> = group.chain().views.iter().map(|v| v.id).collect();
        for id in ids {
            self.load_tab(gi, Some(id), cx);
        }
    }

    fn touch_recent(&mut self, path: &Path) {
        if !path.as_os_str().is_empty() {
            self.recent.retain(|p| p != path);
            self.recent.insert(0, path.to_path_buf());
            self.recent.truncate(50);
        }
    }

    /// グループ `gi` の操作中の列（または `tab_id` の列）を読み込む。
    pub fn load_tab(&mut self, gi: usize, tab_id: Option<u64>, cx: &mut Context<Self>) {
        self.load_tab_after(gi, tab_id, None, cx);
    }

    fn load_tab_after(&mut self, gi: usize, tab_id: Option<u64>, wait: Option<Duration>, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get_mut(gi) else { return };
        let active = group.tab().id;
        let id = tab_id.unwrap_or(active);
        let Some(tab) = group.view_mut(id) else { return };
        tab.loading = true;
        tab.slow = false;
        tab.load_gen += 1;
        let generation = tab.load_gen;
        let path = tab.path.clone();
        if id == active {
            self.touch_recent(&path);
        }
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            if let Some(wait) = wait {
                bg.timer(wait).await;
            }
            let read = bg.spawn(async move { fs::load(&path) });
            let result = match select(read, bg.timer(Duration::from_millis(200))).await {
                Either::Left((result, _)) => result,
                Either::Right((_, read)) => {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(tab) = this.groups.iter_mut().find_map(|g| g.view_mut(id)) {
                            tab.slow = true;
                            cx.notify();
                        }
                    });
                    read.await
                }
            };
            let _ = this.update(cx, |this, cx| this.finish_load(id, generation, result, cx));
        });
        self.load_tasks.insert(id, task);
        cx.notify();
    }

    fn finish_load(&mut self, id: u64, generation: u64, result: Result<Listing, LoadError>, cx: &mut Context<Self>) {
        self.load_tasks.remove(&id);
        let show_hidden = self.settings.show_hidden;
        let Some((gi, ti, k)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs.iter().enumerate().find_map(|(ti, c)| c.views.iter().position(|v| v.id == id).map(|k| (gi, ti, k)))
        }) else {
            return;
        };
        let chain = &mut self.groups[gi].tabs[ti];
        if chain.views[k].load_gen != generation {
            return;
        }
        if k == 0 && std::mem::take(&mut chain.restored) && result.as_ref().is_err_and(|e| e.missing) {
            self.drop_missing_tab(gi, ti, cx);
            return;
        }
        let tab = &mut self.groups[gi].tabs[ti].views[k];
        let ok = result.is_ok();
        match result {
            Ok(listing) => {
                tab.set_entries(listing.entries, show_hidden);
                tab.stamp = listing.stamp;
                tab.digest = listing.digest;
            }
            Err(e) => {
                tab.loading = false;
                tab.loaded_once = true;
                tab.entries.clear();
                tab.visible.clear();
                tab.selected.clear();
                // 権限がなくて読めないだけのフォルダを、変わったと見て読み直し続けないように覚える。
                tab.stamp = e.stamp;
                tab.error = Some(e.message);
            }
        }
        if std::mem::take(&mut tab.select_first) && tab.selected.is_empty() {
            tab.move_cursor_to(0, false);
        }
        // 名前を変えている途中の項目がなくなったら、やめる。
        if self.rename.as_ref().is_some_and(|r| r.tab_id == id && !tab.entries.iter().any(|e| e.path == r.path)) {
            self.rename = None;
        }
        let start_rename = std::mem::take(&mut tab.pending_rename).then(|| tab.cursor_entry().map(|e| e.path.clone())).flatten();
        if ok {
            self.sync_child(gi, ti, k, cx);
        }
        // 待っている間にほかへ移っていたら、始めない。見えない入力欄にキー操作を取られてしまう。
        let here = gi == self.active_group && ti == self.groups[gi].active && self.tab().id == id;
        if let Some(path) = start_rename.filter(|_| here) {
            self.begin_rename(gi, id, path, cx);
        }
        self.update_preview(cx);
        cx.notify();
    }

    /// 列 `k` の選択に合わせて右の列を開くか閉じ、新しい列を読み込む。
    fn sync_child(&mut self, gi: usize, ti: usize, k: usize, cx: &mut Context<Self>) {
        let chain = &mut self.groups[gi].tabs[ti];
        let before = chain.views.len();
        let opened = chain.sync_child(k);
        let child = opened.then(|| chain.views[k + 1].id);
        if opened || chain.views.len() != before {
            self.forget_closed_views();
        }
        if let Some(id) = child {
            // 矢印キーで通り過ぎるだけのフォルダは読まない。1 回だけの選択は待たせない。
            let wait = self.last_child.is_some_and(|t| t.elapsed() < SETTLE).then_some(SETTLE);
            self.last_child = Some(Instant::now());
            self.load_tab_after(gi, Some(id), wait, cx);
        }
    }

    /// 閉じた列の読み込みと名前変更をやめる。
    fn forget_closed_views(&mut self) {
        let alive: HashSet<u64> =
            self.groups.iter().flat_map(|g| &g.tabs).flat_map(|c| &c.views).map(|v| v.id).collect();
        self.load_tasks.retain(|id, _| alive.contains(id));
        self.rename.take_if(|r| !alive.contains(&r.tab_id));
    }

    /// 表示中のすべてのタブを再読み込みする（ウィンドウがアクティブになった時など）。
    pub fn refresh_visible_tabs(&mut self, cx: &mut Context<Self>) {
        if self.rename.is_some() {
            return;
        }
        // 操作中の列は読み直し、ほかの列は変わったものだけを読み直す。
        for gi in 0..self.groups.len() {
            self.load_tab(gi, None, cx);
        }
        self.poll_folders(true, cx);
    }

    /// 表示中の列のフォルダが変わっていたら読み直す。`deep` なら、ファイルの大きさと日時も比べる。
    fn poll_folders(&mut self, deep: bool, cx: &mut Context<Self>) {
        if self.rename.is_some() {
            return;
        }
        let mut paths: HashMap<PathBuf, bool> = self.tree.watched().into_iter().map(|p| (p, false)).collect();
        let shown = self
            .groups
            .iter()
            .flat_map(|g| &g.chain().views)
            .filter(|v| v.loaded_once && !v.loading && !v.path.as_os_str().is_empty())
            .map(|v| (v.path.clone(), deep && v.entries.len() <= DEEP_CHECK));
        paths.extend(shown);
        for (path, deep) in paths {
            if !self.polling.insert(path.clone()) {
                continue;
            }
            let bg = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let p = path.clone();
                let now = bg.spawn(async move { fs::check(&p, deep) }).await;
                let _ = this.update(cx, |this, cx| {
                    this.polling.remove(&path);
                    if this.rename.is_some() {
                        return;
                    }
                    let changed = |v: &&Tab| v.path == path && v.loaded_once && !v.loading && now.differs(v.stamp, v.digest);
                    let stale: Vec<(usize, u64)> = this
                        .groups
                        .iter()
                        .enumerate()
                        .flat_map(|(gi, g)| g.chain().views.iter().filter(changed).map(move |v| (gi, v.id)))
                        .collect();
                    this.reload_tree_node(&path, now.stamp, cx);
                    for (gi, id) in stale {
                        this.load_tab(gi, Some(id), cx);
                    }
                });
            })
            .detach();
        }
    }

    /// 設定ファイルがほかで変わっていたら反映する。
    fn reload_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        let hidden = self.settings.show_hidden;
        if !self.settings.reload() {
            return;
        }
        crate::i18n::set_language(&self.settings.language);
        crate::theme::apply(&self.settings.theme);
        shell::sync_title_bar(window);
        if self.settings.show_hidden != hidden {
            self.apply_hidden(cx);
        }
        cx.refresh_windows();
    }

    /// 前回の続きのタブのうち、フォルダがなくなっていたものを閉じる。
    fn drop_missing_tab(&mut self, gi: usize, ti: usize, cx: &mut Context<Self>) {
        let sort = self.default_sort();
        let group = &mut self.groups[gi];
        if group.tabs.len() > 1 {
            group.tabs.remove(ti);
            if group.active > ti || group.active >= group.tabs.len() {
                group.active -= 1;
            }
        } else {
            group.tabs[0] = Chain::new(dirs::home_dir().unwrap_or_default()).sorted(sort);
        }
        self.forget_closed_views();
        self.load_chain(gi, cx);
        self.sync_filter_input(cx);
        self.show_toast(t("folder_gone").into(), false, cx);
    }

    /// `dirs` のいずれかを表示しているタブを再読み込みする。
    pub fn refresh_paths(&mut self, dirs: &[PathBuf], cx: &mut Context<Self>) {
        let mut targets = Vec::new();
        for (gi, g) in self.groups.iter().enumerate() {
            for t in g.tabs.iter().flat_map(|c| &c.views) {
                if dirs.iter().any(|d| d == &t.path) {
                    targets.push((gi, t.id));
                }
            }
        }
        for (gi, id) in targets {
            self.load_tab(gi, Some(id), cx);
        }
        self.tree.invalidate(dirs);
    }

    // ------------------------------------------------------------------
    // ナビゲーション

    pub fn navigate(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let chain = self.groups[g].chain_mut();
        chain.preview = false;
        chain.navigate(path);
        self.enter_chain(window, cx);
    }

    /// 入力された場所へ移る。つながらない場所で画面が止まらないよう、あるかどうかは裏で調べる。
    pub fn go_to_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let bg = cx.background_executor().clone();
        self.goto_task = Some(cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let look = move || {
                // 完全なパスでないものは、アプリの作業フォルダから見た場所になってしまう。
                let is_dir = p.is_absolute().then(|| std::fs::metadata(&p).map(|m| m.is_dir()).ok()).flatten();
                (if is_dir.is_some() { fs::real_case(p) } else { p }, is_dir)
            };
            let (path, is_dir) = bg.spawn(async move { look() }).await;
            let _ = this.update_in(cx, |this, window, cx| match is_dir {
                Some(true) => this.navigate(path, window, cx),
                Some(false) => {
                    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                    this.navigate(dir, window, cx);
                    this.tab_mut().pending_select = vec![path];
                }
                None => this.show_toast(format!("{}: {}", t("not_found"), path.display()), true, cx),
            });
        }));
    }

    /// タブの列を並べ替えた後の共通処理：読み込みとフォーカス。
    fn enter_chain(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address_editing = false;
        self.forget_closed_views();
        self.load_chain(self.active_group, cx);
        self.sync_filter_input(cx);
        self.update_preview(cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    /// グループ `gi` の列 `k` を操作の対象にする。
    pub fn activate_view(&mut self, gi: usize, k: usize, cx: &mut Context<Self>) {
        self.active_group = gi;
        let chain = self.groups[gi].chain_mut();
        let k = k.min(chain.views.len() - 1);
        if chain.active != k {
            chain.active = k;
            let path = chain.tab().path.clone();
            self.touch_recent(&path);
            self.sync_filter_input(cx);
        }
        cx.notify();
    }

    /// 絞り込みの入力欄は全体で 1 つなので、操作中の列の内容に合わせる。
    fn sync_filter_input(&mut self, cx: &mut Context<Self>) {
        let text = self.tab().filter.clone();
        self.filter_input.update(cx, |input, cx| {
            if input.text() != text {
                input.set_text(text, None, cx);
            }
        });
    }

    /// 右隣の列へ移る。`select_first` なら、何も選んでいないときに先頭を選ぶ。
    fn enter_child(&mut self, select_first: bool, cx: &mut Context<Self>) {
        let gi = self.active_group;
        let chain = self.groups[gi].chain_mut();
        let k = chain.active + 1;
        let Some(child) = chain.views.get_mut(k) else { return };
        if select_first && child.selected.is_empty() {
            if child.loaded_once {
                child.move_cursor_to(0, false);
            } else {
                child.select_first = true;
            }
        }
        chain.preview = false;
        self.activate_view(gi, k, cx);
        self.after_selection(cx);
    }

    /// ツリーなどからのシングルクリック：プレビュータブで開く。
    pub fn open_in_preview_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let sort = self.default_sort();
        let group = &mut self.groups[g];
        // 表示中のタブ、ほかのタブの順に、すでに開いている列を探す。
        let order = std::iter::once(group.active).chain(0..group.tabs.len());
        let found = order.into_iter().find_map(|ix| group.tabs[ix].position(&path).map(|k| (ix, k)));
        if let Some((ix, k)) = found {
            group.active = ix;
            group.tabs[ix].active = k;
        } else {
            let mut chain = Chain::new(path).sorted(sort);
            chain.preview = true;
            if let Some(ix) = group.tabs.iter().position(|t| t.preview) {
                group.tabs[ix] = chain;
                group.active = ix;
            } else {
                group.active += 1;
                group.tabs.insert(group.active, chain);
            }
        }
        self.enter_chain(window, cx);
    }

    pub fn open_in_new_tab(&mut self, path: PathBuf, activate: bool, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let at = self.groups[g].active + 1;
        self.insert_tab(at, path, activate, cx);
        self.address_editing = false;
        self.sync_filter_input(cx);
        self.focus_list(window, cx);
    }

    fn insert_tab(&mut self, at: usize, path: PathBuf, activate: bool, cx: &mut Context<Self>) {
        let g = self.active_group;
        let chain = self.new_chain(path);
        let group = &mut self.groups[g];
        let id = chain.tab().id;
        group.tabs.insert(at, chain);
        if activate {
            group.active = at;
        }
        self.load_tab(g, Some(id), cx);
    }

    /// まとめて開く。ファイルは関連付けられたアプリで、フォルダは並び順のまま新しいタブで。
    fn open_all(&mut self, files: &[PathBuf], dirs: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let failed = files.iter().filter_map(|f| shell::open(f).err().map(|e| (f, e))).collect::<Vec<_>>();
        if let Some((f, e)) = failed.first() {
            self.show_toast(format!("{}: {}: {e}", t("op_failed"), fs::display_name(f)), true, cx);
        }
        if dirs.is_empty() {
            return;
        }
        let at = self.group().active + 1;
        for (i, dir) in dirs.into_iter().enumerate() {
            self.insert_tab(at + i, dir, i == 0, cx);
        }
        self.enter_chain(window, cx);
    }

    /// 数が多いときは、確かめてからまとめて開く。
    fn ask_and_open(&mut self, files: Vec<PathBuf>, dirs: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let n = files.len() + dirs.len();
        if n <= OPEN_MANY {
            self.open_all(&files, dirs, window, cx);
            return;
        }
        let message = t("open_many").replace("{}", &n.to_string());
        let answer = window.prompt(PromptLevel::Info, &message, None, &answers("open_many_yes"), cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update_in(cx, |this, window, cx| this.open_all(&files, dirs, window, cx));
            }
        })
        .detach();
    }

    pub fn activate_tab(&mut self, gi: usize, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active_group = gi;
        self.groups[gi].active = ix;
        self.enter_chain(window, cx);
    }

    pub fn close_tab_at(&mut self, gi: usize, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let group = &mut self.groups[gi];
        let chain = group.tabs.remove(ix);
        self.closed_tabs.push(chain.tab().path.clone());
        if group.tabs.is_empty() {
            if self.groups.len() > 1 {
                let gone = self.groups.remove(gi);
                // 区画の先頭を閉じたら、同じ区画の次のグループが引き継ぐ。
                if !gone.joined && let Some(next) = self.groups.get_mut(gi).filter(|g| g.joined) {
                    next.joined = false;
                    next.weight = gone.weight;
                }
                if self.active_group > gi || self.active_group >= self.groups.len() {
                    self.active_group = self.active_group.saturating_sub(1);
                }
            } else {
                let home = dirs::home_dir().unwrap_or_default();
                let chain = self.new_chain(home);
                self.groups[gi].tabs.push(chain);
                self.groups[gi].active = 0;
                self.load_chain(gi, cx);
            }
        } else {
            if group.active >= ix && group.active > 0 {
                group.active -= 1;
            }
            group.active = group.active.min(group.tabs.len() - 1);
            self.load_chain(gi, cx);
        }
        self.forget_closed_views();
        self.sync_filter_input(cx);
        self.update_preview(cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    pub fn split(&mut self, vertical: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.tab().path.clone();
        self.split_with(path, vertical, window, cx);
    }

    /// 新しいグループを右（`vertical` なら下）に作り、`path` を開く。
    ///
    /// 今の並びと同じ向きなら、区画を 1 つ足す。交わる向きなら、今の区画の中を分ける。
    pub fn split_with(&mut self, path: PathBuf, vertical: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.groups.len() >= MAX_GROUPS {
            self.show_toast(t("split_limit").into(), false, cx);
            return;
        }
        if self.groups.len() == 1 {
            self.vertical_split = vertical;
        }
        let active = self.active_group;
        let Some(cell) = self.cells().into_iter().find(|c| c.contains(&active)) else { return };
        let mut group = Group::new(vec![self.new_chain(path)], 1.0, cx);
        group.joined = vertical != self.vertical_split;
        let at = if group.joined { active + 1 } else { cell.end };
        if group.joined {
            self.groups[cell].iter_mut().for_each(|g| g.inner = 1.);
        } else {
            self.groups.iter_mut().for_each(|g| g.weight = 1.);
        }
        self.groups.insert(at, group);
        self.active_group = at;
        self.load_chain(at, cx);
        self.sync_filter_input(cx);
        self.focus_list(window, cx);
    }

    pub fn focus_group(&mut self, gi: usize, window: &mut Window, cx: &mut Context<Self>) {
        if gi < self.groups.len() {
            self.active_group = gi;
            self.address_editing = false;
            self.sync_filter_input(cx);
            self.update_preview(cx);
            self.focus_list(window, cx);
            cx.notify();
        }
    }

    /// 選択中の 1 件を開く。フォルダなら、右に開いている中身の列へ移る。
    pub fn open_entry(&mut self, entry: &Entry, select_first: bool, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.after_selection(cx);
            self.group_mut().chain_mut().remember();
            self.enter_child(select_first, cx);
            self.focus_list(window, cx);
        } else if let Err(e) = shell::open(&entry.path) {
            self.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
        }
    }

    // ------------------------------------------------------------------
    // 通知

    pub fn show_toast(&mut self, message: String, error: bool, cx: &mut Context<Self>) {
        self.toast = Some((message, error));
        let timer = cx.background_executor().timer(Duration::from_secs(if error { 6 } else { 3 }));
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    // ------------------------------------------------------------------
    // 名前の変更

    pub fn begin_rename(&mut self, gi: usize, tab_id: u64, path: PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let view = self.groups.get_mut(gi).and_then(|g| g.view_mut(tab_id));
        let is_dir = view.is_some_and(|v| v.entries.iter().any(|e| e.is_dir && e.path == path));
        let stem_end = if is_dir { name.len() } else { name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()) };
        self.rename = Some(RenameState { group: gi, tab_id, path });
        self.focus_rename = true;
        self.rename_input.update(cx, |input, cx| input.set_text(name, Some(0..stem_end), cx));
        cx.notify();
    }

    pub fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.rename.take() else { return };
        let input = self.rename_input.read(cx).focus_handle(cx);
        // ほかの入力欄を押して確定したときは、フォーカスを奪わない。
        if window.focused(cx).is_none_or(|f| f == input || f == self.focus_handle) {
            self.focus_list(window, cx);
        }
        let new_name = self.rename_input.read(cx).text().trim().to_string();
        if !fs::valid_name(&new_name) {
            self.show_toast(t("bad_name").into(), true, cx);
            return;
        }
        let old_name = state.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if new_name.is_empty() || new_name == old_name {
            cx.notify();
            return;
        }
        let Some(dir) = state.path.parent().map(Path::to_path_buf) else { return };
        let target = dir.join(&new_name);
        let (gi, id) = (state.group, state.tab_id);
        let work = fileop::spawn(move || {
            // 大文字と小文字だけの変更は許す。
            let case_only = new_name.to_lowercase() == old_name.to_lowercase();
            if target.symlink_metadata().is_ok() && !case_only {
                anyhow::bail!("{}: {new_name}", t("name_taken"));
            }
            std::fs::rename(&state.path, &target)?;
            Ok((state.path, target))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((old, new)) => {
                        if let Some(tab) = this.groups.get_mut(gi).and_then(|g| g.view_mut(id)) {
                            tab.pending_select = vec![new.clone()];
                        }
                        this.push_undo(fileop::Undo::MoveBack(vec![(new, old)]));
                    }
                    Err(e) => this.show_toast(format!("{}: {e}", t("rename_failed")), true, cx),
                }
                this.refresh_paths(&[dir], cx);
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // 入力欄のイベント

    fn on_rename_input(&mut self, _: &Entity<TextInput>, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            // 使えない文字があれば、入力を残したまま直してもらう。
            InputEvent::Confirm if !fs::valid_name(self.rename_input.read(cx).text().trim()) => {
                self.show_toast(t("bad_name").into(), true, cx);
            }
            InputEvent::Confirm | InputEvent::Blur => self.commit_rename(window, cx),
            InputEvent::Cancel => {
                self.rename = None;
                self.focus_list(window, cx);
                cx.notify();
            }
            InputEvent::Changed => {}
        }
    }

    fn on_address_input(
        &mut self,
        input: &Entity<TextInput>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Confirm => {
                let text = input.read(cx).text();
                if text.trim().is_empty() {
                    self.address_editing = false;
                    self.focus_list(window, cx);
                    cx.notify();
                    return;
                }
                self.go_to_path(fs::resolve(&text, &self.tab().path), window, cx);
            }
            InputEvent::Cancel | InputEvent::Blur => {
                self.address_editing = false;
                if matches!(ev, InputEvent::Cancel) {
                    self.focus_list(window, cx);
                }
                cx.notify();
            }
            InputEvent::Changed => {}
        }
    }

    fn on_filter_input(
        &mut self,
        input: &Entity<TextInput>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let show_hidden = self.settings.show_hidden;
        match ev {
            InputEvent::Changed => {
                let text = input.read(cx).text();
                let tab = self.tab_mut();
                tab.filter = text;
                tab.refilter(show_hidden);
                if tab.cursor.is_none() && !tab.visible.is_empty() {
                    tab.select_only(0);
                }
                self.after_selection(cx);
            }
            InputEvent::Confirm => {
                self.focus_list(window, cx);
                cx.notify();
            }
            InputEvent::Cancel => self.close_filter(window, cx),
            InputEvent::Blur => {}
        }
    }

    pub fn close_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let show_hidden = self.settings.show_hidden;
        let tab = self.tab_mut();
        tab.filter_open = false;
        if !tab.filter.is_empty() {
            tab.filter.clear();
            tab.refilter(show_hidden);
        }
        self.focus_list(window, cx);
        self.after_selection(cx);
    }

    // ------------------------------------------------------------------
    // ファイル操作

    fn run_file_op(&mut self, op: FileOp, window: &mut Window, cx: &mut Context<Self>) {
        self.run_file_op_then(op, window, cx, |_, _| {});
    }

    /// 操作を専用のスレッドで行い、終わったら関係する列を読み直す。`done` には結果を渡す。
    fn run_file_op_then(
        &mut self,
        op: FileOp,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &Done) + 'static,
    ) {
        let (from, to) = match &op {
            FileOp::Copy { from, to } | FileOp::Move { from, to } => (from, Some(to)),
            FileOp::Recycle(from) | FileOp::Delete { paths: from, .. } => (from, None),
        };
        if from.is_empty() {
            return;
        }
        let mut dirs: HashSet<PathBuf> = from.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        dirs.extend(to.cloned());
        let owner = self.hwnd(window);
        let work = fileop::spawn(move || fileop::run(owner, &op));
        self.busy += 1;
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy -= 1;
                match result {
                    Ok(r) => {
                        done(this, &r);
                        if let Some(undo) = r.undo {
                            this.push_undo(undo);
                        }
                    }
                    Err(e) => {
                        // 失敗したことが分かるよう、閉じるのをやめる。
                        this.leaving = None;
                        this.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
                    }
                }
                this.refresh_paths(&dirs.into_iter().collect::<Vec<_>>(), cx);
            });
        })
        .detach();
    }

    fn push_undo(&mut self, undo: fileop::Undo) {
        self.undo_failed = false;
        self.undo_stack.push(undo);
        if self.undo_stack.len() > 50 {
            self.undo_stack.remove(0);
        }
    }

    /// 直前のファイル操作を元に戻す。
    pub fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.undoing {
            return;
        }
        let Some(last) = self.undo_stack.pop() else {
            self.show_toast(t("undo_none").into(), false, cx);
            return;
        };
        self.undoing = true;
        self.busy += 1;
        let owner = self.hwnd(window);
        let step = last.clone();
        let work = fileop::spawn(move || {
            let result = fileop::undo(owner, &step);
            Ok((result, step.remaining()))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.undoing = false;
                this.busy -= 1;
                let dirs = last.dirs();
                let (result, left) = result.unwrap_or_else(|e| (Err(e), None));
                let failed_before = std::mem::take(&mut this.undo_failed);
                match result {
                    Ok(true) => this.show_toast(t("undo_done").into(), false, cx),
                    // 途中でやめたときは、残りをもう一度試せるようにする。
                    Ok(false) => this.undo_stack.extend(left),
                    Err(e) => {
                        // 失敗したときも残すが、続けて失敗するか対象がなければ諦めて、前の操作へ進めるようにする。
                        let retry = left.filter(|_| !failed_before);
                        this.undo_failed = retry.is_some();
                        let note = if retry.is_some() { "" } else { t("undo_skipped") };
                        this.undo_stack.extend(retry);
                        this.show_toast(format!("{}: {e}{note}", t("op_failed")), true, cx);
                    }
                }
                this.refresh_paths(&dirs, cx);
            });
        })
        .detach();
    }

    /// `dir` に落とすとコピーになるか。Explorer と同じく、同じドライブなら移動、違えばコピー。
    /// Ctrl でコピー、Shift で移動にできる。
    fn drop_copies(files: &[PathBuf], dir: &Path) -> bool {
        let drive = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_lowercase());
        match shell::modifier_keys() {
            (true, _) => true,
            (false, true) => false,
            _ => !files.iter().all(|f| drive(f) == drive(dir)),
        }
    }

    /// ドラッグ中に、落とすとどうなるかを示す。ほかのアプリから来たドラッグでは、カーソルの印を変えられず
    /// いつも「コピー」になるので、こちらで言葉を添える。
    pub fn hint_drop(&mut self, dir: &Path, ev: &DragMoveEvent<ExternalPaths>, cx: &mut Context<Self>) {
        let at = ev.event.position;
        if !ev.bounds.contains(&at) || dir.as_os_str().is_empty() {
            return;
        }
        let files = ev.drag(cx).paths().to_vec();
        let copy = Self::drop_copies(&files, dir);
        let name = fs::display_name(dir);
        let (kind, short, text) = if files.iter().any(|f| fileop::contains(f, dir)) {
            (DropKind::None, t("into_itself"), t("into_itself").to_string())
        } else if !copy && files.iter().all(|f| f.parent().is_some_and(|p| crate::tab::same_path(p, dir))) {
            (DropKind::None, "", String::new()) // 元の場所なので何も起きない
        } else if copy {
            (DropKind::Copy, t("drop_copy_short"), t("drop_copy").replace("{}", &name))
        } else {
            (DropKind::Move, t("drop_move_short"), t("drop_move").replace("{}", &name))
        };
        let described = shell::describe_drop(Some((kind, short, &name)));
        self.drop_hint = (!described && !text.is_empty()).then_some((at, text));
        cx.notify();
    }

    /// 落とされたファイルを `dir` に入れる。
    pub fn drop_files(&mut self, files: &[PathBuf], dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if dir.as_os_str().is_empty() || files.is_empty() {
            return;
        }
        self.drop_hint = None;
        let copy = Self::drop_copies(files, dir);
        let (from, to) = (files.to_vec(), dir.to_path_buf());
        let op = if copy { FileOp::Copy { from, to } } else { FileOp::Move { from, to } };
        self.run_file_op(op, window, cx);
    }

    /// 押したまま動かした項目を、ほかの列やアプリへ落とせるようにする。
    pub fn start_drag(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.hwnd(window);
        // ドラッグの間はモーダルなメッセージループが回るので、gpui の更新処理の外で始める。
        cx.spawn(async move |this, cx| {
            let result = shell::drag_files(owner, &paths);
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
                }
                let dirs: HashSet<PathBuf> = paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
                this.refresh_paths(&dirs.into_iter().collect::<Vec<_>>(), cx);
            });
        })
        .detach();
    }

    fn current_dir_for_ops(&self) -> Option<PathBuf> {
        let p = &self.tab().path;
        if p.as_os_str().is_empty() { None } else { Some(p.clone()) }
    }

    fn create_new(&mut self, folder: bool, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir_for_ops() else { return };
        let (gi, id) = (self.active_group, self.tab().id);
        let work = fileop::spawn(move || {
            let (base, ext) = if folder { (t("new_folder_name"), None) } else { (t("new_file_name"), Some("txt")) };
            let path = dir.join(fs::unique_name(&dir, base, ext));
            if folder {
                std::fs::create_dir(&path)?;
            } else {
                std::fs::File::create_new(&path)?;
            }
            Ok(path)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(path) => {
                    this.push_undo(fileop::Undo::Recycle(vec![path.clone()]));
                    if let Some(tab) = this.groups.get_mut(gi).and_then(|g| g.view_mut(id)) {
                        tab.pending_select = vec![path];
                        tab.pending_rename = true;
                        tab.filter.clear();
                        tab.filter_open = false;
                        this.load_tab(gi, Some(id), cx);
                    }
                }
                Err(e) => this.show_toast(format!("{}: {e}", t("op_failed")), true, cx),
            });
        })
        .detach();
        cx.notify();
    }

    pub fn show_shell_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let owner = self.hwnd(window);
        let gi = self.active_group;
        let tab_id = self.tab().id;
        let dir = self.tab().path.clone();
        // メニューはモーダルなメッセージループを回すので、gpui の更新処理の外で表示する。
        cx.spawn(async move |this, cx| {
            let result = shell::show_context_menu(owner, &paths);
            let _ = this.update(cx, |this, cx| match result {
                Ok(shell::ShellMenuResult::Rename) => {
                    if let Some(p) = paths.first() {
                        this.begin_rename(gi, tab_id, p.clone(), cx);
                    }
                }
                Ok(shell::ShellMenuResult::Invoked) => this.refresh_paths(&[dir], cx),
                Ok(shell::ShellMenuResult::None) => {}
                Err(e) => this.show_toast(format!("{}: {e}", t("op_failed")), true, cx),
            });
        })
        .detach();
    }

    pub fn add_favorite(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if path.as_os_str().is_empty() {
            return;
        }
        if self.settings.favorites.iter().any(|f| crate::tab::same_path(f, &path)) {
            self.show_toast(t("already_favorite").into(), false, cx);
            return;
        }
        self.settings.favorites.push(path);
        self.settings.save();
        self.show_toast(t("added_favorite").into(), false, cx);
    }

    // ------------------------------------------------------------------
    // セッション

    fn session(&self, window: &Window) -> Session {
        // 最大化していても、元に戻したときの位置を覚える。
        let b = window.window_bounds().get_bounds();
        Session {
            window: Some([
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            ]),
            maximized: window.is_maximized(),
            vertical_split: self.vertical_split,
            groups: self
                .groups
                .iter()
                .map(|g| SessionGroup {
                    tabs: g.tabs.iter().map(|c| c.root().into()).collect(),
                    columns: g.tabs.iter().map(|c| c.deepest().into()).collect(),
                    active: g.active,
                    weight: g.weight,
                    joined: g.joined,
                    inner: g.inner,
                })
                .collect(),
            active_group: self.active_group,
            recent: self.recent.clone(),
            others: Vec::new(),
        }
    }

    /// 変わっていれば、このウィンドウの状態をファイルに書く。
    fn remember_window(&self, window: &Window, cx: &mut App) {
        let session = self.session(window);
        cx.default_global::<OpenWindows>().update(window.window_handle().window_id(), session);
    }

    /// 閉じるボタンなどが押された。コピーなどの途中なら、尋ねて、終わるまで待つ。
    /// 途中で終わると、大きさだけ正しく中身の欠けたファイルが残るため。
    pub fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.busy > 0 {
            self.ask_to_leave(Leave::Window, window, cx);
            return false;
        }
        self.on_close(window, cx);
        true
    }

    fn ask_to_leave(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        if self.asking {
            return;
        }
        self.asking = true;
        let (message, detail) = (t("leave_busy"), t("leave_detail"));
        let answer = window.prompt(PromptLevel::Warning, message, Some(detail), &answers("leave_wait"), cx);
        cx.spawn(async move |this, cx| {
            let wait = answer.await == Ok(0);
            let _ = this.update(cx, |this, _| {
                this.asking = false;
                this.leaving = wait.then_some(leave);
            });
        })
        .detach();
    }

    /// 待っていた操作が終わっていたら閉じる。
    fn leave_if_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.leaving {
            Some(Leave::Window) if self.busy == 0 => {
                self.on_close(window, cx);
                window.remove_window();
            }
            Some(Leave::App) if !self.any_busy(cx) => self.quit_now(window, cx),
            _ => {}
        }
    }

    /// どれかのウィンドウで、ファイル操作が終わっていない。
    fn any_busy(&self, cx: &App) -> bool {
        // このウィンドウは処理の途中なので読めない。自分の分は直接見る。
        let others = cx.windows().into_iter().filter_map(|w| w.downcast::<Workspace>());
        self.busy > 0 || others.into_iter().any(|w| w.read(cx).is_ok_and(|ws| ws.busy > 0))
    }

    fn quit_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_window(window, cx);
        self.settings.save();
        cx.quit();
    }

    /// ウィンドウを閉じる前に呼ぶ。
    fn on_close(&mut self, window: &Window, cx: &mut App) {
        self.remember_window(window, cx);
        cx.default_global::<OpenWindows>().close(window.window_handle().window_id());
        self.settings.save();
    }

    // ------------------------------------------------------------------
    // タイプアヘッド・並べ替え

    pub fn typeahead(&mut self, ch: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        if now.duration_since(self.typeahead.1) > Duration::from_millis(1000) {
            self.typeahead.0.clear();
        }
        self.typeahead.1 = now;
        self.typeahead.0.push_str(ch);
        // 同じ文字を続けて押したら、その文字で始まる次の項目へ進む。
        let repeated = self.typeahead.0.to_lowercase().replace(&ch.to_lowercase(), "").is_empty();
        let prefix = if repeated { ch.to_string() } else { self.typeahead.0.clone() };
        if self.tab_mut().jump_to_prefix(&prefix) {
            self.after_selection(cx);
        }
    }

    /// 並べ替える。連なっている列はすべて同じ並びにする。
    pub fn set_sort(&mut self, gi: usize, key: SortKey, cx: &mut Context<Self>) {
        let show_hidden = self.settings.show_hidden;
        let chain = self.groups[gi].chain_mut();
        let current = chain.tab();
        let ascending = if current.sort == key { !current.ascending } else { key == SortKey::Name };
        for tab in &mut chain.views {
            tab.sort = key;
            tab.ascending = ascending;
            tab.resort(show_hidden);
        }
        self.settings.sort_by = key.name().into();
        self.settings.sort_ascending = ascending;
        self.settings.save();
        cx.notify();
    }

    // ------------------------------------------------------------------
    // アクションのハンドラ

    pub fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(PaletteMode::Commands, window, cx);
    }
    pub fn go_to_folder(&mut self, _: &GoToFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(PaletteMode::GoTo, window, cx);
    }
    pub fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.sidebar_visible = !self.settings.sidebar_visible;
        self.settings.save();
        cx.notify();
    }
    pub fn show_view(&mut self, view: SidebarView, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_view = view;
        self.settings.sidebar_visible = true;
        if view == SidebarView::Search {
            // 結果を見て回っている間は、探した場所を変えない。
            self.search.root = self.search_root();
            window.focus(&self.search.input.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }
    pub fn show_explorer(&mut self, _: &ShowExplorer, window: &mut Window, cx: &mut Context<Self>) {
        self.show_view(SidebarView::Explorer, window, cx);
    }
    pub fn show_favorites(&mut self, _: &ShowFavorites, window: &mut Window, cx: &mut Context<Self>) {
        self.show_view(SidebarView::Favorites, window, cx);
    }
    pub fn show_search(&mut self, _: &ShowSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.show_view(SidebarView::Search, window, cx);
    }
    pub fn toggle_preview(&mut self, _: &TogglePreview, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.preview_visible = !self.settings.preview_visible;
        self.settings.save();
        self.release_preview(cx);
        self.preview = PreviewState::default();
        self.update_preview(cx);
        cx.notify();
    }
    /// 白と黒の配色を切り替える。開いているすべてのウィンドウに反映する。
    pub fn toggle_theme(&mut self, _: &ToggleTheme, window: &mut Window, cx: &mut Context<Self>) {
        let value = if crate::theme::is_dark() { "light" } else { "dark" };
        crate::theme::apply(value);
        self.settings.theme = value.into();
        self.settings.save();
        shell::sync_title_bar(window);
        let current = window.window_handle();
        for other in cx.windows().into_iter().filter(|w| *w != current) {
            if let Some(other) = other.downcast::<Workspace>() {
                let _ = other.update(cx, |ws, window, _| {
                    // ほかのウィンドウが設定を保存したときに、元の配色へ戻さないようにする。
                    ws.settings.theme = value.into();
                    shell::sync_title_bar(window);
                });
            }
        }
        cx.refresh_windows();
    }
    pub fn open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.save();
        let path = crate::settings::settings_path();
        // .json に関連付けがない環境でも開けるよう notepad にフォールバックする。
        if shell::open(&path).is_err() {
            let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
        }
        self.show_toast(t("settings_opened").into(), false, cx);
    }
    pub fn new_window(&mut self, _: &NewWindow, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_window(window, cx);
        self.settings.save();
        crate::open_main_window(Session { recent: self.recent.clone(), ..Default::default() }, cx);
    }
    pub fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        if self.any_busy(cx) {
            self.ask_to_leave(Leave::App, window, cx);
        } else {
            self.quit_now(window, cx);
        }
    }
    pub fn new_tab(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.tab().path.clone();
        self.open_in_new_tab(path, true, window, cx);
    }
    pub fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        let (g, ix) = (self.active_group, self.group().active);
        self.close_tab_at(g, ix, window, cx);
    }
    pub fn reopen_closed_tab(&mut self, _: &ReopenClosedTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.closed_tabs.pop() {
            self.open_in_new_tab(p, true, window, cx);
        }
    }
    pub fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let n = self.groups[g].tabs.len();
        let ix = (self.groups[g].active + 1) % n;
        self.activate_tab(g, ix, window, cx);
    }
    pub fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let n = self.groups[g].tabs.len();
        let ix = (self.groups[g].active + n - 1) % n;
        self.activate_tab(g, ix, window, cx);
    }
    pub fn split_right(&mut self, _: &SplitRight, window: &mut Window, cx: &mut Context<Self>) {
        self.split(false, window, cx);
    }
    pub fn split_down(&mut self, _: &SplitDown, window: &mut Window, cx: &mut Context<Self>) {
        self.split(true, window, cx);
    }
    pub fn focus_group1(&mut self, _: &FocusGroup1, w: &mut Window, cx: &mut Context<Self>) {
        self.focus_group(0, w, cx);
    }
    pub fn focus_group2(&mut self, _: &FocusGroup2, w: &mut Window, cx: &mut Context<Self>) {
        self.focus_group(1, w, cx);
    }
    pub fn focus_group3(&mut self, _: &FocusGroup3, w: &mut Window, cx: &mut Context<Self>) {
        self.focus_group(2, w, cx);
    }
    pub fn focus_group4(&mut self, _: &FocusGroup4, w: &mut Window, cx: &mut Context<Self>) {
        self.focus_group(3, w, cx);
    }
    pub fn go_back(&mut self, _: &GoBack, window: &mut Window, cx: &mut Context<Self>) {
        if self.group_mut().chain_mut().go_back() {
            self.enter_chain(window, cx);
        }
    }
    pub fn go_forward(&mut self, _: &GoForward, window: &mut Window, cx: &mut Context<Self>) {
        if self.group_mut().chain_mut().go_forward() {
            self.enter_chain(window, cx);
        }
    }
    pub fn go_up(&mut self, _: &GoUp, window: &mut Window, cx: &mut Context<Self>) {
        let chain = self.group_mut().chain_mut();
        if chain.go_up() {
            chain.preview = false;
            self.enter_chain(window, cx);
        }
    }
    pub fn column_left(&mut self, _: &ColumnLeft, _: &mut Window, cx: &mut Context<Self>) {
        let k = self.group().chain().active;
        if self.menu.is_none() && k > 0 {
            self.activate_view(self.active_group, k - 1, cx);
            self.update_preview(cx);
        }
    }
    pub fn column_right(&mut self, _: &ColumnRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_none() {
            self.enter_child(true, cx);
        }
    }
    pub fn toggle_details(&mut self, _: &ToggleDetails, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.show_details = !self.settings.show_details;
        self.settings.save();
        cx.notify();
    }
    pub fn edit_path(&mut self, _: &EditPath, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_address_edit(window, cx);
    }
    pub fn begin_address_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.tab().path.to_string_lossy().into_owned();
        let len = text.len();
        self.address_editing = true;
        self.address_input.update(cx, |i, cx| i.set_text(text, Some(0..len), cx));
        window.focus(&self.address_input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }
    pub fn refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        self.load_chain(self.active_group, cx);
        let p = self.tab().path.clone();
        self.tree.invalidate(&[p]);
        self.tree.load_drives(cx);
    }
    pub fn filter(&mut self, _: &Filter, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.tab().filter.clone();
        self.tab_mut().filter_open = true;
        let len = text.len();
        self.filter_input.update(cx, |i, cx| i.set_text(text, Some(0..len), cx));
        window.focus(&self.filter_input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }
    pub fn toggle_hidden(&mut self, _: &ToggleHidden, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.show_hidden = !self.settings.show_hidden;
        self.settings.save();
        self.apply_hidden(cx);
    }
    fn apply_hidden(&mut self, cx: &mut Context<Self>) {
        let show = self.settings.show_hidden;
        for tab in self.groups.iter_mut().flat_map(|g| &mut g.tabs).flat_map(|c| &mut c.views) {
            tab.refilter(show);
        }
        // 隠れたフォルダが選ばれていた列は、右の列を閉じる。
        for gi in 0..self.groups.len() {
            for ti in 0..self.groups[gi].tabs.len() {
                let mut k = 0;
                while k < self.groups[gi].tabs[ti].views.len() {
                    self.sync_child(gi, ti, k, cx);
                    k += 1;
                }
            }
        }
        self.tree.children.clear();
        self.tree.loading.clear();
        self.tree.followed = PathBuf::new();
        cx.notify();
    }
    pub fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if !self.move_menu_highlight(-1, cx) {
            self.move_cursor(-1, false, cx);
        }
    }
    pub fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if !self.move_menu_highlight(1, cx) {
            self.move_cursor(1, false, cx);
        }
    }
    pub fn select_page_up(&mut self, _: &SelectPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(-20, false, cx);
    }
    pub fn select_page_down(&mut self, _: &SelectPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(20, false, cx);
    }
    pub fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.tab_mut().move_cursor_to(0, false);
        self.after_selection(cx);
    }
    pub fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.tab_mut().move_cursor_to(usize::MAX, false);
        self.after_selection(cx);
    }
    pub fn extend_up(&mut self, _: &ExtendUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(-1, true, cx);
    }
    pub fn extend_down(&mut self, _: &ExtendDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(1, true, cx);
    }
    pub fn extend_page_up(&mut self, _: &ExtendPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(-20, true, cx);
    }
    pub fn extend_page_down(&mut self, _: &ExtendPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(20, true, cx);
    }
    pub fn extend_first(&mut self, _: &ExtendFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.tab_mut().move_cursor_to(0, true);
        self.after_selection(cx);
    }
    pub fn extend_last(&mut self, _: &ExtendLast, _: &mut Window, cx: &mut Context<Self>) {
        self.tab_mut().move_cursor_to(usize::MAX, true);
        self.after_selection(cx);
    }
    fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        self.tab_mut().move_cursor(delta, extend);
        self.after_selection(cx);
    }
    /// 操作中の列の選択が変わった後の処理：右の列とプレビューを合わせる。
    pub fn after_selection(&mut self, cx: &mut Context<Self>) {
        let gi = self.active_group;
        let ti = self.groups[gi].active;
        let k = self.groups[gi].chain().active;
        self.sync_child(gi, ti, k, cx);
        self.update_preview(cx);
        cx.notify();
    }
    pub fn select_all_items(&mut self, _: &SelectAllItems, _: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab_mut();
        tab.selected = (0..tab.visible.len()).collect();
        self.after_selection(cx);
    }
    pub fn open_selected(&mut self, _: &OpenSelected, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_highlighted_menu_item(window, cx) {
            return;
        }
        let entries: Vec<Entry> = self.tab().selected_entries().into_iter().cloned().collect();
        if let [single] = entries.as_slice() {
            self.open_entry(single, true, window, cx);
        } else {
            let (dirs, files): (Vec<Entry>, Vec<Entry>) = entries.into_iter().partition(|e| e.is_dir);
            let paths = |v: Vec<Entry>| v.into_iter().map(|e| e.path).collect();
            self.ask_and_open(paths(files), paths(dirs), window, cx);
        }
    }
    pub fn open_selected_in_new_tab(&mut self, _: &OpenInNewTab, window: &mut Window, cx: &mut Context<Self>) {
        let dirs: Vec<PathBuf> =
            self.tab().selected_entries().iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
        self.ask_and_open(Vec::new(), dirs, window, cx);
    }
    pub fn escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
        } else if self.menu.is_some() {
            self.menu = None;
        } else if self.tab().filter_open {
            self.close_filter(window, cx);
        } else {
            self.tab_mut().selected.clear();
            self.after_selection(cx);
        }
        cx.notify();
    }
    pub fn copy_files(&mut self, _: &CopyFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_clipboard(false, window, cx);
    }
    pub fn cut_files(&mut self, _: &CutFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_clipboard(true, window, cx);
    }
    /// 選択中の項目。ドライブが混じっていれば、ファイル操作はさせない。
    fn paths_for_ops(&mut self, cx: &mut Context<Self>) -> Option<Vec<PathBuf>> {
        if self.tab().selected_entries().iter().any(|e| e.is_drive) {
            self.show_toast(t("not_for_drives").into(), true, cx);
            return None;
        }
        Some(self.tab().selected_paths()).filter(|p| !p.is_empty())
    }
    fn set_clipboard(&mut self, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.paths_for_ops(cx) else { return };
        match shell::clipboard_set_files(self.hwnd(window), &paths, cut) {
            Ok(()) => {
                self.cut = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
                self.cut_sequence = shell::clipboard_sequence();
                let msg = format!("{} ({})", if cut { t("cut_done") } else { t("copied") }, paths.len());
                self.show_toast(msg, false, cx);
            }
            Err(e) => self.show_toast(format!("{}: {e}", t("op_failed")), true, cx),
        }
    }
    /// クリップボードの中身が変わっていたら、切り取りの印を消す。
    fn check_cut(&mut self, cx: &mut Context<Self>) {
        let sequence = shell::clipboard_sequence();
        if self.cut.is_empty() || sequence == self.cut_sequence {
            return;
        }
        // 履歴を取るアプリなどが同じ中身を書き直しただけなら残す。読むのに待たされることがあるので裏で行う。
        self.cut_sequence = sequence;
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let now = bg.spawn(async { shell::clipboard_get_files(None) }).await;
            let _ = this.update(cx, |this, cx| {
                if !now.is_some_and(|(files, cut)| cut && files.iter().all(|f| this.cut.contains(f))) {
                    this.cut.clear();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn paste_files(&mut self, _: &PasteFiles, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir_for_ops() else { return };
        let owner = self.hwnd(window);
        let Some((files, cut)) = shell::clipboard_get_files(owner) else { return };
        let sequence = shell::clipboard_sequence();
        let (gi, id) = (self.active_group, self.tab().id);
        // 貼り付けたものを選ぶ。名前は変わることがあるので、できたものの場所を使う。
        let select = move |this: &mut Self, r: &Done| {
            if let Some(tab) = this.groups.get_mut(gi).and_then(|g| g.view_mut(id)) {
                tab.pending_select = r.made.clone();
            }
        };
        if !cut {
            self.run_file_op_then(FileOp::Copy { from: files, to: dir }, window, cx, select);
            return;
        }
        // 取り消したり失敗したりしたときにもう一度貼り付けられるよう、移動が済んでから空にする。
        self.run_file_op_then(FileOp::Move { from: files, to: dir }, window, cx, move |this, r| {
            select(this, r);
            if !r.aborted && shell::clipboard_sequence() == sequence {
                shell::clipboard_clear(owner);
                this.cut.clear();
            }
        });
    }
    pub fn delete_files(&mut self, _: &DeleteFiles, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.paths_for_ops(cx) else { return };
        self.delete_then_select(FileOp::Recycle(paths), window, cx);
    }
    pub fn delete_permanently(&mut self, _: &DeletePermanently, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.paths_for_ops(cx) else { return };
        let confirm = self.settings.confirm_permanent_delete;
        self.delete_then_select(FileOp::Delete { paths, confirm }, window, cx);
    }
    /// 削除して、残った隣の項目を選ぶ。
    fn delete_then_select(&mut self, op: FileOp, window: &mut Window, cx: &mut Context<Self>) {
        let (gi, id) = (self.active_group, self.tab().id);
        self.run_file_op_then(op, window, cx, move |this, r| {
            if !r.aborted && let Some(tab) = this.groups.get_mut(gi).and_then(|g| g.view_mut(id)) {
                tab.select_cursor = true;
            }
        });
    }
    pub fn rename_action(&mut self, _: &Rename, _: &mut Window, cx: &mut Context<Self>) {
        let gi = self.active_group;
        let id = self.tab().id;
        if let Some(e) = self.tab().target_entry().filter(|e| !e.is_drive) {
            let path = e.path.clone();
            self.begin_rename(gi, id, path, cx);
        }
    }
    pub fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.create_new(true, cx);
        self.focus_list(window, cx);
    }
    pub fn new_file(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        self.create_new(false, cx);
        self.focus_list(window, cx);
    }
    pub fn copy_path(&mut self, _: &CopyPath, _: &mut Window, cx: &mut Context<Self>) {
        let mut paths = self.tab().selected_paths();
        if paths.is_empty() {
            paths.push(self.tab().path.clone());
        }
        let text = paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\r\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.show_toast(t("copied_paths").into(), false, cx);
    }
    pub fn properties(&mut self, _: &Properties, window: &mut Window, _: &mut Context<Self>) {
        let target = self.tab().target_entry().map(|e| e.path.clone()).or_else(|| self.current_dir_for_ops());
        if let Some(p) = target {
            shell::show_properties(self.hwnd(window), &p);
        }
    }
    pub fn open_terminal(&mut self, _: &OpenTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(dir) = self.current_dir_for_ops() {
            self.terminal_at(&dir, cx);
        }
    }
    pub fn terminal_at(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if let Err(e) = shell::open_terminal(dir) {
            self.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
        }
    }
    pub fn open_in_explorer(&mut self, _: &OpenInExplorer, _: &mut Window, _: &mut Context<Self>) {
        let dir = self.tab().path.clone();
        let sel = self.tab().target_entry().map(|e| e.path.clone());
        shell::open_in_explorer(&dir, sel.as_deref());
    }
    pub fn add_favorite_action(&mut self, _: &AddFavorite, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.tab().path.clone();
        self.add_favorite(p, cx);
    }
    pub fn context_menu_action(&mut self, _: &ContextMenu, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu_from_keyboard(window, cx);
    }
}
