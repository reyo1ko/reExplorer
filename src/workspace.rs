//! ルートビュー：状態と操作。描画は ui.rs / sidebar.rs / palette.rs / preview.rs。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, ScrollHandle, Subscription, Task, Window,
};

use crate::actions::*;
use crate::fs::{self, Entry, SortKey};
use crate::i18n::t;
use crate::menu::ContextMenuState;
use crate::palette::{Palette, PaletteMode};
use crate::preview::PreviewState;
use crate::settings::{Session, SessionGroup, Settings};
use crate::shell::{self, FileOp};
use crate::sidebar::{SearchState, TreeState};
use crate::tab::Tab;
use crate::text_input::{InputEvent, TextInput};

/// 画面を分割できる数。
pub const MAX_GROUPS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SidebarView {
    Explorer,
    Favorites,
    Search,
}

pub struct Group {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub weight: f32,
    pub focus: FocusHandle,
    pub tab_scroll: ScrollHandle,
    /// 最後にスクロール位置を合わせたときの状態（タブ id、見出し、タブの数、幅）。
    shown_tab: (u64, String, usize, i32),
}

impl Group {
    fn new(tabs: Vec<Tab>, weight: f32, cx: &App) -> Self {
        let (focus, tab_scroll) = (cx.focus_handle(), ScrollHandle::new());
        Self { tabs, active: 0, weight, focus, tab_scroll, shown_tab: Default::default() }
    }

    /// 選択中のタブが隠れていたら、見える位置までタブ列をスクロールする。
    /// 選択やタブの数、幅が変わったときだけ動かし、手でスクロールした位置は保つ。
    pub fn reveal_active_tab(&mut self, width: f32) {
        let now = (self.tab().id, self.tab().title(), self.tabs.len(), width.round() as i32);
        if self.shown_tab != now {
            self.shown_tab = now;
            self.tab_scroll.scroll_to_item(self.active);
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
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
    /// グループ i と i+1 の境界
    Group(usize),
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
    typeahead: (String, Instant),
    next_tab_id: u64,
    load_tasks: HashMap<u64, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(restore: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
                if window.is_window_active() {
                    this.refresh_visible_tabs(cx);
                } else if this.menu.take().is_some() {
                    cx.notify();
                }
            }),
        ];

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
            typeahead: (String::new(), Instant::now()),
            next_tab_id: 1,
            load_tasks: HashMap::new(),
            groups: Vec::new(),
            active_group: 0,
            vertical_split: false,
            settings,
            _subscriptions: subscriptions,
        };

        let session = if restore && ws.settings.restore_session { Session::load() } else { Session::default() };
        ws.recent = session.recent.clone();
        ws.vertical_split = session.vertical_split;
        for g in session.groups.iter().take(4) {
            let tabs: Vec<PathBuf> =
                g.tabs.iter().filter(|p| p.as_os_str().is_empty() || p.is_dir()).cloned().collect();
            if tabs.is_empty() {
                continue;
            }
            let mut group = Group::new(Vec::new(), g.weight.max(0.1), cx);
            for p in tabs {
                let id = ws.alloc_id();
                group.tabs.push(Tab::new(id, p));
            }
            group.active = g.active.min(group.tabs.len() - 1);
            ws.groups.push(group);
        }
        if ws.groups.is_empty() {
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"));
            let id = ws.alloc_id();
            ws.groups.push(Group::new(vec![Tab::new(id, home)], 1.0, cx));
        }
        ws.active_group = session.active_group.min(ws.groups.len() - 1);
        for gi in 0..ws.groups.len() {
            ws.load_tab(gi, None, cx);
        }
        ws.tree.load_drives(cx);
        ws.focus_list(window, cx);
        ws
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_tab_id += 1;
        self.next_tab_id
    }

    pub fn group(&self) -> &Group {
        &self.groups[self.active_group]
    }
    pub fn tab(&self) -> &Tab {
        self.group().tab()
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        let g = self.active_group;
        self.groups[g].tab_mut()
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.group().focus, cx);
    }

    pub fn hwnd(&self, window: &Window) -> Option<isize> {
        shell::hwnd_of(window)
    }

    // ------------------------------------------------------------------
    // 読み込み

    /// グループ `gi` のアクティブなタブ（または `tab_id` のタブ）を読み込む。
    pub fn load_tab(&mut self, gi: usize, tab_id: Option<u64>, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get_mut(gi) else { return };
        let tab = match tab_id {
            Some(id) => match group.tabs.iter_mut().find(|t| t.id == id) {
                Some(t) => t,
                None => return,
            },
            None => group.tab_mut(),
        };
        tab.loading = true;
        tab.load_gen += 1;
        let generation = tab.load_gen;
        let id = tab.id;
        let path = tab.path.clone();
        if !path.as_os_str().is_empty() {
            self.recent.retain(|p| p != &path);
            self.recent.insert(0, path.clone());
            self.recent.truncate(50);
        }
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let p = path.clone();
            let result = bg.spawn(async move { fs::read_dir(&p).map_err(|e| e.to_string()) }).await;
            let _ = this.update(cx, |this, cx| this.finish_load(id, generation, result, cx));
        });
        self.load_tasks.insert(id, task);
        cx.notify();
    }

    fn finish_load(&mut self, id: u64, generation: u64, result: Result<Vec<Entry>, String>, cx: &mut Context<Self>) {
        self.load_tasks.remove(&id);
        let show_hidden = self.settings.show_hidden;
        let mut start_rename = None;
        for (gi, group) in self.groups.iter_mut().enumerate() {
            if let Some(tab) = group.tabs.iter_mut().find(|t| t.id == id) {
                if tab.load_gen != generation {
                    return;
                }
                match result {
                    Ok(entries) => tab.set_entries(entries, show_hidden),
                    Err(ref e) => {
                        tab.loading = false;
                        tab.loaded_once = true;
                        tab.entries.clear();
                        tab.visible.clear();
                        tab.selected.clear();
                        tab.error = Some(e.clone());
                    }
                }
                if tab.pending_rename {
                    tab.pending_rename = false;
                    if let Some(e) = tab.cursor_entry() {
                        start_rename = Some((gi, id, e.path.clone()));
                    }
                }
                break;
            }
        }
        if let Some((gi, id, path)) = start_rename {
            self.begin_rename(gi, id, path, cx);
        }
        self.update_preview(cx);
        cx.notify();
    }

    /// 表示中のすべてのタブを再読み込みする（ウィンドウがアクティブになった時など）。
    pub fn refresh_visible_tabs(&mut self, cx: &mut Context<Self>) {
        if self.rename.is_some() {
            return;
        }
        for gi in 0..self.groups.len() {
            self.load_tab(gi, None, cx);
        }
    }

    /// `dirs` のいずれかを表示しているタブを再読み込みする。
    pub fn refresh_paths(&mut self, dirs: &[PathBuf], cx: &mut Context<Self>) {
        let mut targets = Vec::new();
        for (gi, g) in self.groups.iter().enumerate() {
            for t in &g.tabs {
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
        let tab = self.groups[g].tab_mut();
        tab.preview = false;
        tab.navigate(path);
        self.address_editing = false;
        self.load_tab(g, None, cx);
        self.focus_list(window, cx);
    }

    /// ツリーなどからのシングルクリック：プレビュータブで開く。
    pub fn open_in_preview_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let group = &mut self.groups[g];
        if group.tab().path == path {
            self.focus_list(window, cx);
            return;
        }
        if let Some(ix) = group.tabs.iter().position(|t| t.path == path) {
            group.active = ix;
            self.load_tab(g, None, cx);
        } else if let Some(ix) = group.tabs.iter().position(|t| t.preview) {
            let id = self.alloc_id();
            let group = &mut self.groups[g];
            let mut tab = Tab::new(id, path);
            tab.preview = true;
            group.tabs[ix] = tab;
            group.active = ix;
            self.load_tab(g, None, cx);
        } else {
            let id = self.alloc_id();
            let group = &mut self.groups[g];
            let mut tab = Tab::new(id, path);
            tab.preview = true;
            let at = group.active + 1;
            group.tabs.insert(at, tab);
            group.active = at;
            self.load_tab(g, None, cx);
        }
        self.address_editing = false;
        self.update_preview(cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    pub fn open_in_new_tab(&mut self, path: PathBuf, activate: bool, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.active_group;
        let id = self.alloc_id();
        let group = &mut self.groups[g];
        let at = group.active + 1;
        group.tabs.insert(at, Tab::new(id, path));
        if activate {
            group.active = at;
        }
        self.load_tab(g, Some(id), cx);
        self.address_editing = false;
        self.focus_list(window, cx);
    }

    pub fn activate_tab(&mut self, gi: usize, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active_group = gi;
        self.groups[gi].active = ix;
        self.address_editing = false;
        self.load_tab(gi, None, cx);
        self.update_preview(cx);
        self.focus_list(window, cx);
    }

    pub fn close_tab_at(&mut self, gi: usize, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let group = &mut self.groups[gi];
        let tab = group.tabs.remove(ix);
        self.load_tasks.remove(&tab.id);
        self.closed_tabs.push(tab.path);
        if group.tabs.is_empty() {
            if self.groups.len() > 1 {
                self.groups.remove(gi);
                if self.active_group > gi || self.active_group >= self.groups.len() {
                    self.active_group = self.active_group.saturating_sub(1);
                }
            } else {
                let home = dirs::home_dir().unwrap_or_default();
                let id = self.alloc_id();
                self.groups[gi].tabs.push(Tab::new(id, home));
                self.groups[gi].active = 0;
                self.load_tab(gi, None, cx);
            }
        } else {
            if group.active >= ix && group.active > 0 {
                group.active -= 1;
            }
            group.active = group.active.min(group.tabs.len() - 1);
            self.load_tab(gi, None, cx);
        }
        self.update_preview(cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    pub fn split(&mut self, vertical: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.tab().path.clone();
        self.split_with(path, vertical, window, cx);
    }

    /// 新しいグループを作り、`path` を開く。
    pub fn split_with(&mut self, path: PathBuf, vertical: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.groups.len() >= MAX_GROUPS {
            return;
        }
        if self.groups.len() == 1 {
            self.vertical_split = vertical;
        }
        let id = self.alloc_id();
        let at = self.active_group + 1;
        let group = Group::new(vec![Tab::new(id, path)], 1.0, cx);
        self.groups.insert(at, group);
        for g in &mut self.groups {
            g.weight = 1.0;
        }
        self.active_group = at;
        self.load_tab(at, None, cx);
        self.focus_list(window, cx);
    }

    pub fn focus_group(&mut self, gi: usize, window: &mut Window, cx: &mut Context<Self>) {
        if gi < self.groups.len() {
            self.active_group = gi;
            self.address_editing = false;
            self.update_preview(cx);
            self.focus_list(window, cx);
            cx.notify();
        }
    }

    pub fn open_entry(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.navigate(entry.path.clone(), window, cx);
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
        let is_dir = path.is_dir();
        let stem_end = if is_dir { name.len() } else { name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()) };
        self.rename = Some(RenameState { group: gi, tab_id, path });
        self.focus_rename = true;
        self.rename_input.update(cx, |input, cx| input.set_text(name, Some(0..stem_end), cx));
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.rename.take() else { return };
        let new_name = self.rename_input.read(cx).text().trim().to_string();
        let old_name = state.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.focus_list(window, cx);
        if new_name.is_empty() || new_name == old_name {
            cx.notify();
            return;
        }
        let Some(dir) = state.path.parent().map(Path::to_path_buf) else { return };
        let target = dir.join(&new_name);
        // 大文字小文字だけの変更は許可する。
        let case_only = new_name.to_lowercase() == old_name.to_lowercase();
        if target.exists() && !case_only {
            self.show_toast(format!("{}: {new_name}", t("rename_failed")), true, cx);
            return;
        }
        match std::fs::rename(&state.path, &target) {
            Ok(()) => {
                if let Some(tab) =
                    self.groups.get_mut(state.group).and_then(|g| g.tabs.iter_mut().find(|t| t.id == state.tab_id))
                {
                    tab.pending_select = Some(target);
                }
                self.refresh_paths(&[dir], cx);
            }
            Err(e) => self.show_toast(format!("{}: {e}", t("rename_failed")), true, cx),
        }
    }

    // ------------------------------------------------------------------
    // 入力欄のイベント

    fn on_rename_input(&mut self, _: &Entity<TextInput>, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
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
                let path = fs::expand_path(&text);
                if path.is_dir() {
                    self.navigate(path, window, cx);
                } else if path.is_file() {
                    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                    self.navigate(dir, window, cx);
                    self.tab_mut().pending_select = Some(path);
                } else {
                    self.show_toast(format!("{}: {text}", t("not_found")), true, cx);
                }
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
                cx.notify();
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
        cx.notify();
    }

    // ------------------------------------------------------------------
    // ファイル操作

    fn run_file_op(
        &mut self,
        op: FileOp,
        from: Vec<PathBuf>,
        to: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from.is_empty() {
            return;
        }
        let owner = self.hwnd(window);
        let mut affected: HashSet<PathBuf> = from.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        if let Some(t) = &to {
            affected.insert(t.clone());
        }
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result = bg.spawn(async move { shell::file_operation(owner, op, &from, to.as_deref()) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
                }
                let dirs: Vec<PathBuf> = affected.into_iter().collect();
                this.refresh_paths(&dirs, cx);
            });
        })
        .detach();
    }

    fn current_dir_for_ops(&self) -> Option<PathBuf> {
        let p = &self.tab().path;
        if p.as_os_str().is_empty() { None } else { Some(p.clone()) }
    }

    fn create_new(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir_for_ops() else { return };
        let name = if folder {
            fs::unique_name(&dir, t("new_folder_name"), None)
        } else {
            fs::unique_name(&dir, t("new_file_name"), Some("txt"))
        };
        let path = dir.join(&name);
        let result = if folder { std::fs::create_dir(&path) } else { std::fs::File::create_new(&path).map(|_| ()) };
        match result {
            Ok(()) => {
                let tab = self.tab_mut();
                tab.pending_select = Some(path);
                tab.pending_rename = true;
                tab.filter.clear();
                tab.filter_open = false;
                let g = self.active_group;
                self.load_tab(g, None, cx);
                self.focus_list(window, cx);
            }
            Err(e) => self.show_toast(format!("{}: {e}", t("op_failed")), true, cx),
        }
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
        if path.as_os_str().is_empty() || self.settings.favorites.contains(&path) {
            return;
        }
        self.settings.favorites.push(path);
        self.settings.save();
        self.show_toast(t("added_favorite").into(), false, cx);
    }

    // ------------------------------------------------------------------
    // セッション

    pub fn session(&self, window: &Window) -> Session {
        let b = window.bounds();
        Session {
            window: Some([
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            ]),
            vertical_split: self.vertical_split,
            groups: self
                .groups
                .iter()
                .map(|g| SessionGroup {
                    tabs: g.tabs.iter().map(|t| t.path.clone()).collect(),
                    active: g.active,
                    weight: g.weight,
                })
                .collect(),
            active_group: self.active_group,
            recent: self.recent.clone(),
        }
    }

    pub fn save_session(&self, window: &Window) {
        self.session(window).save();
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
        let prefix = self.typeahead.0.clone();
        if self.tab_mut().jump_to_prefix(&prefix) {
            self.update_preview(cx);
            cx.notify();
        }
    }

    pub fn set_sort(&mut self, gi: usize, key: SortKey, cx: &mut Context<Self>) {
        let show_hidden = self.settings.show_hidden;
        let tab = self.groups[gi].tab_mut();
        if tab.sort == key {
            tab.ascending = !tab.ascending;
        } else {
            tab.sort = key;
            tab.ascending = key == SortKey::Name;
        }
        tab.resort(show_hidden);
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
            self.search.root = self.tab().path.clone();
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
        self.close_office_preview(cx);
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
        self.save_session(window);
        crate::open_main_window(false, cx);
    }
    pub fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        self.save_session(window);
        cx.quit();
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
        if self.tab_mut().go_back() {
            let g = self.active_group;
            self.load_tab(g, None, cx);
            self.focus_list(window, cx);
        }
    }
    pub fn go_forward(&mut self, _: &GoForward, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_mut().go_forward() {
            let g = self.active_group;
            self.load_tab(g, None, cx);
            self.focus_list(window, cx);
        }
    }
    pub fn go_up(&mut self, _: &GoUp, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.tab().path.clone();
        if let Some(parent) = self.tab().parent() {
            self.navigate(parent, window, cx);
            self.tab_mut().pending_select = Some(current);
        }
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
        let g = self.active_group;
        self.load_tab(g, None, cx);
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
        let show = self.settings.show_hidden;
        for g in &mut self.groups {
            for tab in &mut g.tabs {
                tab.refilter(show);
            }
        }
        self.tree.children.clear();
        self.tree.loading.clear();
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
    pub fn after_selection(&mut self, cx: &mut Context<Self>) {
        self.update_preview(cx);
        cx.notify();
    }
    pub fn select_all_items(&mut self, _: &SelectAllItems, _: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab_mut();
        tab.selected = (0..tab.visible.len()).collect();
        cx.notify();
    }
    pub fn open_selected(&mut self, _: &OpenSelected, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_highlighted_menu_item(window, cx) {
            return;
        }
        let entries: Vec<Entry> = self.tab().selected_entries().into_iter().cloned().collect();
        if let [single] = entries.as_slice() {
            self.open_entry(single, window, cx);
        } else {
            for e in entries.iter().filter(|e| !e.is_dir) {
                let _ = shell::open(&e.path);
            }
        }
    }
    pub fn open_selected_in_new_tab(&mut self, _: &OpenInNewTab, window: &mut Window, cx: &mut Context<Self>) {
        let dirs: Vec<PathBuf> =
            self.tab().selected_entries().iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
        let n = dirs.len();
        for (i, d) in dirs.into_iter().enumerate() {
            self.open_in_new_tab(d, i + 1 == n, window, cx);
        }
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
        }
        cx.notify();
    }
    pub fn copy_files(&mut self, _: &CopyFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_clipboard(false, window, cx);
    }
    pub fn cut_files(&mut self, _: &CutFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.set_clipboard(true, window, cx);
    }
    fn set_clipboard(&mut self, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        match shell::clipboard_set_files(self.hwnd(window), &paths, cut) {
            Ok(()) => {
                let msg = format!("{} ({})", if cut { t("cut_done") } else { t("copied") }, paths.len());
                self.show_toast(msg, false, cx);
            }
            Err(e) => self.show_toast(format!("{}: {e}", t("op_failed")), true, cx),
        }
    }
    pub fn paste_files(&mut self, _: &PasteFiles, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir_for_ops() else { return };
        let owner = self.hwnd(window);
        let Some((files, cut)) = shell::clipboard_get_files(owner) else { return };
        if cut {
            shell::clipboard_clear(owner);
        }
        self.tab_mut().pending_select = files.first().and_then(|f| f.file_name()).map(|n| dir.join(n));
        self.run_file_op(if cut { FileOp::Move } else { FileOp::Copy }, files, Some(dir), window, cx);
    }
    pub fn delete_files(&mut self, _: &DeleteFiles, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.tab().selected_paths();
        self.run_file_op(FileOp::Recycle, paths, None, window, cx);
    }
    pub fn delete_permanently(&mut self, _: &DeletePermanently, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.tab().selected_paths();
        self.run_file_op(FileOp::DeletePermanently, paths, None, window, cx);
    }
    pub fn rename_action(&mut self, _: &Rename, _: &mut Window, cx: &mut Context<Self>) {
        let gi = self.active_group;
        let id = self.tab().id;
        if let Some(e) = self.tab().cursor_entry().filter(|e| !e.is_drive) {
            let path = e.path.clone();
            self.begin_rename(gi, id, path, cx);
        }
    }
    pub fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.create_new(true, window, cx);
    }
    pub fn new_file(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        self.create_new(false, window, cx);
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
        let target = self.tab().cursor_entry().map(|e| e.path.clone()).or_else(|| self.current_dir_for_ops());
        if let Some(p) = target {
            shell::show_properties(self.hwnd(window), &p);
        }
    }
    pub fn open_terminal(&mut self, _: &OpenTerminal, _: &mut Window, _: &mut Context<Self>) {
        if let Some(dir) = self.current_dir_for_ops() {
            shell::open_terminal(&dir);
        }
    }
    pub fn open_in_explorer(&mut self, _: &OpenInExplorer, _: &mut Window, _: &mut Context<Self>) {
        let dir = self.tab().path.clone();
        let sel = self.tab().cursor_entry().map(|e| e.path.clone());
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
