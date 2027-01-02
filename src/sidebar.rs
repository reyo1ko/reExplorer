//! サイドバー：エクスプローラ（ツリー）・お気に入り・検索。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use gpui::{
    ExternalPaths,
    AnyElement, Context, DragMoveEvent, Entity, MouseButton, MouseDownEvent, SharedString, Task,
    Pixels, Point, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};

use crate::fileop::contains;
use crate::fs::{self, Entry};
use crate::tab::same_path;
use crate::i18n::t;
use crate::icons;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::theme;
use crate::ui::{icon, tooltip};
use crate::actions::{NewFolder, PasteFiles, SearchDown, SearchUp};
use crate::menu::MenuItem;
use crate::shell;
use crate::workspace::{MAX_GROUPS, SidebarView, Workspace};

const SEARCH_LIMIT: usize = 5000;

#[derive(Default)]
pub struct TreeState {
    pub drives: Vec<Entry>,
    pub expanded: HashSet<PathBuf>,
    pub children: HashMap<PathBuf, Vec<(String, PathBuf)>>,
    pub loading: HashSet<PathBuf>,
    /// `children` を読んだときのフォルダの更新日時。
    stamps: HashMap<PathBuf, Option<SystemTime>>,
    pub scroll: UniformListScrollHandle,
    tasks: Vec<Task<()>>,
    /// 最後に合わせたフォルダと、見えるところへ動かそうとしているフォルダ（親の読み込みを待っていることがある）。
    pub followed: PathBuf,
    target: Option<PathBuf>,
}

impl TreeState {
    pub fn load_drives(&mut self, cx: &mut Context<Workspace>) {
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let drives = bg.spawn(async { fs::drives() }).await;
            let _ = this.update(cx, |this, cx| {
                this.tree.drives = drives;
                cx.notify();
            });
        });
        self.tasks.retain(|t| !t.is_ready());
        self.tasks.push(task);
    }

    /// 展開して中身を出しているフォルダ。変わっていないかを定期的に調べる。
    pub fn watched(&self) -> Vec<PathBuf> {
        self.expanded.iter().filter(|p| self.children.contains_key(*p)).cloned().collect()
    }

    /// 子フォルダのキャッシュを捨てる（展開中なら次の描画で読み直す）。
    pub fn invalidate(&mut self, dirs: &[PathBuf]) {
        for d in dirs {
            self.children.remove(d);
        }
    }
}

#[derive(Clone)]
enum TreeRow {
    Header(&'static str),
    Node { depth: usize, path: PathBuf, label: String, icon: &'static str, expandable: bool },
}

pub fn quick_access() -> Vec<(&'static str, &'static str, Option<PathBuf>)> {
    vec![
        ("desktop", "desktop", dirs::desktop_dir()),
        ("downloads", "download", dirs::download_dir()),
        ("documents", "file-text", dirs::document_dir()),
        ("pictures", "file-image", dirs::picture_dir()),
        ("home", "home", dirs::home_dir()),
    ]
}

pub struct SearchState {
    pub input: Entity<TextInput>,
    pub root: PathBuf,
    shared: Arc<Mutex<Vec<(PathBuf, bool)>>>,
    /// 見つかった場所と、フォルダかどうか。
    pub results: Vec<(PathBuf, bool)>,
    pub running: bool,
    pub limit_hit: bool,
    /// 最後まで調べ終わった（0 件のときに、そのことを知らせるため）。
    pub finished: bool,
    /// 途中でやめた。
    pub stopped: bool,
    /// 入力欄から ↑↓ で選んでいる結果。
    pub selected: Option<usize>,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    pub scroll: UniformListScrollHandle,
}

impl SearchState {
    pub fn new(input: Entity<TextInput>) -> Self {
        Self {
            input,
            root: PathBuf::new(),
            shared: Arc::new(Mutex::new(Vec::new())),
            results: Vec::new(),
            running: false,
            limit_hit: false,
            finished: false,
            stopped: false,
            selected: None,
            cancel: Arc::new(AtomicBool::new(false)),
            task: None,
            scroll: UniformListScrollHandle::new(),
        }
    }
}

fn walk(root: PathBuf, needle: String, show_hidden: bool, out: Arc<Mutex<Vec<(PathBuf, bool)>>>, cancel: Arc<AtomicBool>) -> bool {
    let mut stack = vec![root];
    let mut count = 0;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for e in entries {
            if !show_hidden && e.hidden {
                continue;
            }
            if fs::name_matches(&e.name.to_lowercase(), &needle) {
                out.lock().unwrap().push((e.path.clone(), e.is_dir));
                count += 1;
                if count >= SEARCH_LIMIT {
                    return true;
                }
            }
            // リンクの先へは進まない（循環していると終わらない）。
            if e.is_dir && !e.is_link {
                stack.push(e.path);
            }
        }
    }
    false
}

impl Workspace {
    pub fn on_search_input(&mut self, input: &Entity<TextInput>, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            InputEvent::Confirm => {
                if let Some(ix) = self.search.selected {
                    self.reveal_result(ix, false, window, cx);
                    return;
                }
                let needle = input.read(cx).text().trim().to_lowercase();
                self.start_search(needle, cx);
            }
            InputEvent::Cancel => {
                self.search.stopped = self.search.running;
                self.stop_search();
                self.focus_list(window, cx);
            }
            InputEvent::Changed => {
                // 言葉を変えた後の Enter は、もう一度探す。
                self.search.selected = None;
                self.search.finished = false;
                if input.read(cx).text().is_empty() {
                    self.search_here(cx);
                }
                cx.notify();
            }
            InputEvent::Blur => {}
        }
    }

    /// 検索の対象。まだ探していないうちは今のフォルダ、探し始めてからは、移動しても変えない。
    pub fn search_root(&self) -> PathBuf {
        let s = &self.search;
        let used = s.running || s.finished || s.stopped || !s.results.is_empty();
        if used { s.root.clone() } else { self.tab().path.clone() }
    }

    fn stop_search(&mut self) {
        self.search.cancel.store(true, Ordering::Relaxed);
        self.search.task = None;
        self.search.running = false;
    }

    /// 検索の対象を今のフォルダに変える。言葉が入っていれば、続けて探す。
    fn search_here(&mut self, cx: &mut Context<Self>) {
        self.stop_search();
        self.search.root = self.tab().path.clone();
        self.search.results.clear();
        self.search.selected = None;
        (self.search.finished, self.search.stopped, self.search.limit_hit) = (false, false, false);
        let needle = self.search.input.read(cx).text().trim().to_lowercase();
        self.start_search(needle, cx);
        cx.notify();
    }

    pub fn search_up(&mut self, _: &SearchUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_result(-1, cx);
    }
    pub fn search_down(&mut self, _: &SearchDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_result(1, cx);
    }
    fn move_result(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(last) = self.search.results.len().checked_sub(1) else { return };
        // いちばん上で ↑ を押すと、入力欄に戻る。
        self.search.selected = match self.search.selected {
            None if delta > 0 => Some(0),
            None => None,
            Some(i) => i.checked_add_signed(delta).map(|i| i.min(last)),
        };
        if let Some(i) = self.search.selected {
            self.search.scroll.scroll_to_item(i, gpui::ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// 検索結果のあるフォルダを開いて、その項目を選ぶ。続けて見ていけるよう、1 つのタブを使い回す。
    fn reveal_result(&mut self, ix: usize, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, _)) = self.search.results.get(ix).cloned() else { return };
        self.search.selected = Some(ix);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        if new_tab {
            self.open_in_new_tab(dir, true, window, cx);
        } else {
            self.open_in_preview_tab(dir, window, cx);
        }
        let show_hidden = self.settings.show_hidden;
        let tab = self.tab_mut();
        if !tab.filter.is_empty() {
            // 絞り込みで隠れていると選べない。
            tab.filter.clear();
            tab.filter_open = false;
            tab.refilter(show_hidden);
        }
        tab.select_path(&path);
        self.after_selection(cx);
    }

    fn result_menu(&mut self, ix: usize, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, is_dir)) = self.search.results.get(ix).cloned() else { return };
        self.search.selected = Some(ix);
        // メニューの ↑↓ と Enter は、一覧にフォーカスがあるときに効く。
        self.focus_list(window, cx);
        let (p_open, p_copy, p_props) = (path.clone(), path.clone(), path);
        let items = vec![
            MenuItem::new(t("menu_open"), move |this, w, cx| {
                if is_dir {
                    this.open_in_preview_tab(p_open.clone(), w, cx);
                } else if let Err(e) = shell::open(&p_open) {
                    this.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
                }
            }),
            MenuItem::new(t("menu_reveal"), move |this, w, cx| this.reveal_result(ix, false, w, cx)),
            MenuItem::new(t("menu_open_new_tab"), move |this, w, cx| this.reveal_result(ix, true, w, cx)),
            MenuItem::new(t("menu_copy_path"), move |this, _, cx| this.copy_text_path(&p_copy, cx)).separated(),
            MenuItem::new(t("cmd_properties"), move |this, w, _| shell::show_properties(this.hwnd(w), &p_props)),
        ];
        self.open_menu(pos, items, cx);
    }

    fn copy_text_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.to_string_lossy().into_owned()));
        self.show_toast(t("copied_paths").into(), false, cx);
    }

    fn start_search(&mut self, needle: String, cx: &mut Context<Self>) {
        self.search.cancel.store(true, Ordering::Relaxed);
        self.search.root = self.search_root();
        // 場所が空なら「PC」で、すべてのドライブを探す。
        if needle.is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Vec::new()));
        self.search.cancel = cancel.clone();
        self.search.shared = shared.clone();
        self.search.results.clear();
        self.search.running = true;
        self.search.limit_hit = false;
        self.search.finished = false;
        self.search.stopped = false;
        self.search.selected = None;
        let root = self.search.root.clone();
        let show_hidden = self.settings.show_hidden;
        let bg = cx.background_executor().clone();
        let walker = bg.spawn({
            let shared = shared.clone();
            async move { walk(root, needle, show_hidden, shared, cancel) }
        });
        self.search.task = Some(cx.spawn(async move |this, cx| {
            // 結果を 150ms ごとに画面へ反映する。
            let mut walker = Some(walker);
            loop {
                let timer = bg.timer(Duration::from_millis(150));
                timer.await;
                let done = walker.as_ref().is_some_and(|w| w.is_ready());
                let limit = if done { walker.take().unwrap().await } else { false };
                let ok = this
                    .update(cx, |this, cx| {
                        this.search.results = shared.lock().unwrap().clone();
                        if done {
                            this.search.running = false;
                            this.search.limit_hit = limit;
                            this.search.finished = true;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if done || !ok {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn tree_ensure_loaded(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.tree.children.contains_key(path) {
            self.load_tree_node(path, cx);
        }
    }

    /// 展開しているフォルダの更新日時が変わっていたら読み直す。終わるまでは前の中身を出しておく。
    pub fn reload_tree_node(&mut self, path: &Path, stamp: Option<SystemTime>, cx: &mut Context<Self>) {
        if self.tree.expanded.contains(path) && self.tree.stamps.get(path).is_some_and(|s| *s != stamp) {
            self.load_tree_node(path, cx);
        }
    }

    fn load_tree_node(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.tree.loading.insert(path.to_path_buf()) {
            return;
        }
        let p = path.to_path_buf();
        let show_hidden = self.settings.show_hidden;
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let q = p.clone();
            // 読んでいる間の変更を見落とさないよう、日時は先に調べる。
            let (stamp, kids) = bg.spawn(async move { (fs::stamp(&q), fs::read_subdirs(&q, show_hidden)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.tree.loading.remove(&p);
                this.tree.stamps.insert(p.clone(), stamp);
                this.tree.children.insert(p, kids);
                cx.notify();
            });
        });
        self.tree.tasks.retain(|t| !t.is_ready());
        self.tree.tasks.push(task);
    }

    fn tree_rows(&mut self, cx: &mut Context<Self>) -> Vec<TreeRow> {
        let mut rows = vec![TreeRow::Header("quick_access")];
        let mut roots = Vec::new();
        for (key, ic, path) in quick_access() {
            if let Some(p) = path {
                roots.push((0usize, p, t(key).to_string(), ic));
            }
        }
        let mut need_load = Vec::new();
        let mut push_tree = |rows: &mut Vec<TreeRow>, roots: Vec<(usize, PathBuf, String, &'static str)>, tree: &TreeState| {
            let mut stack: Vec<(usize, PathBuf, String, &'static str)> = roots.into_iter().rev().collect();
            while let Some((depth, path, label, ic)) = stack.pop() {
                let expanded = tree.expanded.contains(&path);
                let kids = tree.children.get(&path);
                let expandable = kids.is_none_or(|k| !k.is_empty());
                rows.push(TreeRow::Node { depth, path: path.clone(), label, icon: ic, expandable });
                if expanded {
                    match kids {
                        Some(k) => {
                            for (name, child) in k.iter().rev() {
                                stack.push((depth + 1, child.clone(), name.clone(), "folder"));
                            }
                        }
                        None => need_load.push(path),
                    }
                }
            }
        };
        push_tree(&mut rows, roots, &self.tree);
        rows.push(TreeRow::Header("drives"));
        let drive_roots = self.tree.drives.iter().map(|d| (0usize, d.path.clone(), d.name.clone(), "drive")).collect();
        push_tree(&mut rows, drive_roots, &self.tree);
        for p in need_load {
            self.tree_ensure_loaded(&p, cx);
        }
        rows
    }

    pub fn toggle_tree_node(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.tree.expanded.remove(&path) {
            // 閉じている間の変更は調べないので、次に開くときに読み直す。
            self.tree.children.remove(&path);
        } else {
            self.tree_ensure_loaded(&path, cx);
            self.tree.expanded.insert(path);
        }
        // 手で開け閉めしたら、そちらを優先する。
        self.tree.target = None;
        cx.notify();
    }

    /// 今のフォルダがツリーに出ていなければ、そこまで開いて見えるところへ動かす。移ったときに 1 度だけ行う。
    fn follow_in_tree(&mut self, rows: &[TreeRow], cx: &mut Context<Self>) {
        let active = self.tab().path.clone();
        let find = |rows: &[TreeRow], p: &Path| {
            rows.iter().position(|r| matches!(r, TreeRow::Node { path, .. } if same_path(path, p)))
        };
        if self.tree.followed != active {
            if find(rows, &active).is_none() {
                let quick = quick_access().into_iter().filter_map(|(_, _, p)| p);
                let roots = quick.chain(self.tree.drives.iter().map(|d| d.path.clone()));
                // いちばん近いところから開く。
                let root = roots.filter(|r| contains(r, &active)).max_by_key(|r| r.components().count());
                if root.is_none() && self.tree.drives.is_empty() {
                    return; // ドライブをまだ調べている
                }
                if let Some(root) = root {
                    self.expand_down_to(root, active.clone(), cx);
                }
            }
            self.tree.target = Some(active.clone());
            self.tree.followed = active;
        }
        if let Some(ix) = self.tree.target.as_ref().and_then(|t| find(rows, t)) {
            self.tree.scroll.scroll_to_item(ix, gpui::ScrollStrategy::Nearest);
            self.tree.target = None;
        }
    }

    /// `root` から `to` の親までを開く。途中が隠しフォルダでツリーに出せないなら、何も開かない。
    fn expand_down_to(&mut self, root: PathBuf, to: PathBuf, cx: &mut Context<Self>) {
        let show_hidden = self.settings.show_hidden;
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let path = to.clone();
            let parents = bg
                .spawn(async move {
                    let inside: Vec<PathBuf> = path.ancestors().take_while(|a| contains(&root, a)).map(Path::to_path_buf).collect();
                    // 最後は `root` 自身で、いつも見えている。
                    let shown = show_hidden || !inside.iter().rev().skip(1).any(|p| fs::is_hidden(p));
                    if shown { inside.into_iter().skip(1).collect() } else { Vec::new() }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.tab().path == to {
                    this.tree.expanded.extend(parents);
                    cx.notify();
                }
            });
        });
        self.tree.tasks.retain(|t| !t.is_ready());
        self.tree.tasks.push(task);
    }

    pub fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let title = match self.sidebar_view {
            SidebarView::Explorer => t("explorer"),
            SidebarView::Favorites => t("favorites"),
            SidebarView::Search => t("search"),
        };
        let body = match self.sidebar_view {
            SidebarView::Explorer => self.render_tree(cx),
            SidebarView::Favorites => self.render_favorites(cx),
            SidebarView::Search => self.render_search(window, cx),
        };
        div()
            .flex()
            .flex_col()
            .h_full()
            .w(px(self.settings.sidebar_width))
            .flex_none()
            .bg(th.sidebar_bg)
            .border_r_1()
            .border_color(th.border)
            .child(
                div()
                    .h(px(35.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_5()
                    .text_size(px(11.))
                    .text_color(th.fg_muted)
                    .child(title.to_uppercase()),
            )
            .child(body)
            .into_any_element()
    }

    fn render_tree(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.tree_rows(cx);
        self.follow_in_tree(&rows, cx);
        let rows = Rc::new(rows);
        let active_path = self.tab().path.clone();
        let count = rows.len();
        let row_h = self.row_h();
        uniform_list(
            "tree",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let th = theme();
                range
                    .map(|ix| match &rows[ix] {
                        TreeRow::Header(key) => div()
                            .id(ix)
                            .h(px(row_h))
                            .flex()
                            .items_center()
                            .px_3()
                            .text_size(px(11.))
                            .text_color(th.fg_muted)
                            .child(t(key).to_uppercase())
                            .into_any_element(),
                        TreeRow::Node { depth, path, label, icon: ic, expandable } => {
                            let expanded = this.tree.expanded.contains(path);
                            let active = same_path(path, &active_path);
                            let p_click = path.clone();
                            let (p_drop, p_hint, p_menu) = (path.clone(), path.clone(), path.clone());
                            let depth = *depth;
                            let tip = path.to_string_lossy().into_owned();
                            div()
                                .id(ix)
                                .h(px(row_h))
                                .flex()
                                .items_center()
                                .pl(px(8. + depth as f32 * 12.))
                                .pr_2()
                                .gap_1()
                                .text_color(th.fg)
                                .when(active, |d| d.bg(th.selection_inactive))
                                .hover(|d| d.bg(th.hover))
                                .tooltip(tooltip(tip))
                                .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(theme().selection))
                                .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| this.hint_drop(&p_hint, ev, cx)))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                        this.tree_menu(p_menu.clone(), ev.position, window, cx);
                                    }),
                                )
                                .on_drop(cx.listener(move |this, files: &ExternalPaths, window, cx| {
                                    this.drop_files(files.paths(), &p_drop, window, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                        // 展開アイコン（行の左端 + インデント + 16px）の範囲なら開閉だけ行う。
                                        let chevron_end = 48. + 8. + depth as f32 * 12. + 18.;
                                        if f32::from(ev.position.x) < chevron_end {
                                            this.toggle_tree_node(p_click.clone(), cx);
                                        } else if ev.click_count >= 2 {
                                            this.groups[this.active_group].chain_mut().preview = false;
                                            this.toggle_tree_node(p_click.clone(), cx);
                                        } else {
                                            this.open_in_preview_tab(p_click.clone(), window, cx);
                                        }
                                    }),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("chev-{ix}")))
                                        .w(px(16.))
                                        .flex_none()
                                        .when(*expandable, |d| {
                                            d.child(icon(if expanded { "chevron-down" } else { "chevron-right" }, 14., th.fg_muted))
                                        }),
                                )
                                .child(icon(ic, 16., if *ic == "folder" { th.folder } else { th.fg_muted }))
                                .child(div().truncate().child(label.clone()))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.tree.scroll)
        .flex_1()
        .into_any_element()
    }

    /// ツリーのフォルダの右クリックメニュー。中身が変わる操作は、結果が見えるよう先にそのフォルダを開く。
    fn tree_menu(&mut self, path: PathBuf, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_list(window, cx);
        let with = |f: fn(&mut Self, &PathBuf, &mut Window, &mut Context<Self>)| {
            let path = path.clone();
            move |this: &mut Self, w: &mut Window, cx: &mut Context<Self>| f(this, &path, w, cx)
        };
        let items = vec![
            MenuItem::new(t("menu_open"), with(|this, p, w, cx| this.open_in_preview_tab(p.clone(), w, cx))),
            MenuItem::new(t("menu_open_new_tab"), with(|this, p, w, cx| this.open_in_new_tab(p.clone(), true, w, cx))),
            MenuItem::new(t("menu_open_right"), with(|this, p, w, cx| this.split_with(p.clone(), false, w, cx)))
                .enabled(self.groups.len() < MAX_GROUPS),
            MenuItem::new(t("cmd_terminal"), with(|this, p, _, cx| this.terminal_at(p, cx))),
            MenuItem::new(t("menu_add_favorite"), with(|this, p, _, cx| this.add_favorite(p.clone(), cx))),
            MenuItem::new(
                t("cmd_new_folder"),
                with(|this, p, w, cx| {
                    this.open_in_preview_tab(p.clone(), w, cx);
                    this.new_folder(&NewFolder, w, cx);
                }),
            )
            .separated(),
            MenuItem::new(
                t("cmd_paste"),
                with(|this, p, w, cx| {
                    this.open_in_preview_tab(p.clone(), w, cx);
                    this.paste_files(&PasteFiles, w, cx);
                }),
            )
            .enabled(shell::clipboard_has_files()),
            MenuItem::new(t("menu_copy_path"), with(|this, p, _, cx| this.copy_text_path(p, cx))).separated(),
            MenuItem::new(t("cmd_properties"), with(|this, p, w, _| shell::show_properties(this.hwnd(w), p))),
        ];
        self.open_menu(pos, items, cx);
    }

    fn render_favorites(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let row_h = self.row_h();
        let favorites = self.settings.favorites.clone();
        if favorites.is_empty() {
            return div().p_4().text_color(th.fg_muted).child(t("no_favorites")).into_any_element();
        }
        let active_path = self.tab().path.clone();
        div()
            .id("favorites")
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .children(favorites.into_iter().enumerate().map(|(i, path)| {
                let p1 = path.clone();
                let p2 = path.clone();
                let (p3, p_hint) = (path.clone(), path.clone());
                let label = fs::display_name(&path);
                let active = path == active_path;
                div()
                    .id(SharedString::from(format!("fav-{i}")))
                    .h(px(row_h))
                    .flex()
                    .items_center()
                    .px_3()
                    .gap_2()
                    .text_color(th.fg)
                    .when(active, |d| d.bg(th.selection_inactive))
                    .hover(|d| d.bg(th.hover))
                    .tooltip(tooltip(path.to_string_lossy().into_owned()))
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(theme().selection))
                    .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| this.hint_drop(&p_hint, ev, cx)))
                    .on_drop(cx.listener(move |this, files: &ExternalPaths, window, cx| {
                        this.drop_files(files.paths(), &p3, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            if ev.click_count >= 2 {
                                this.groups[this.active_group].chain_mut().preview = false;
                                cx.notify();
                            } else {
                                this.open_in_preview_tab(p1.clone(), window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.favorite_menu(i, p2.clone(), ev.position, window, cx);
                        }),
                    )
                    .child(icon("star", 14., th.star))
                    .child(div().truncate().child(label))
            }))
            .into_any_element()
    }

    fn favorite_menu(&mut self, i: usize, path: PathBuf, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // メニューの ↑↓ と Enter は、一覧にフォーカスがあるときに効く。
        self.focus_list(window, cx);
        let (p_open, p_right, p_terminal) = (path.clone(), path.clone(), path);
        let last = i + 1 >= self.settings.favorites.len();
        let items = vec![
            MenuItem::new(t("menu_open_new_tab"), move |this, w, cx| this.open_in_new_tab(p_open.clone(), true, w, cx)),
            MenuItem::new(t("menu_open_right"), move |this, w, cx| this.split_with(p_right.clone(), false, w, cx))
                .enabled(self.groups.len() < MAX_GROUPS),
            MenuItem::new(t("cmd_terminal"), move |this, _, cx| this.terminal_at(&p_terminal, cx)),
            MenuItem::new(t("menu_move_up"), move |this, _, _| {
                    if i > 0 {
                        this.settings.favorites.swap(i, i - 1);
                        this.settings.save();
                    }
                })
                .enabled(i > 0)
                .separated(),
            MenuItem::new(t("menu_move_down"), move |this, _, _| {
                    if i + 1 < this.settings.favorites.len() {
                        this.settings.favorites.swap(i, i + 1);
                        this.settings.save();
                    }
                })
                .enabled(!last),
            MenuItem::new(t("menu_remove"), move |this, _, _| {
                    if i < this.settings.favorites.len() {
                        this.settings.favorites.remove(i);
                        this.settings.save();
                    }
                })
                .separated(),
        ];
        self.open_menu(pos, items, cx);
    }

    fn render_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let root = self.search_root();
        let here = same_path(&root, &self.tab().path);
        let full = if root.as_os_str().is_empty() { t("this_pc").to_string() } else { root.to_string_lossy().into_owned() };
        let status = if self.search.running {
            format!("{} {}", t("search_running"), self.search.results.len())
        } else if self.search.stopped {
            format!("{} {} {}", t("search_stopped"), self.search.results.len(), t("search_done"))
        } else if !self.search.results.is_empty() || self.search.limit_hit {
            format!(
                "{} {}{}",
                self.search.results.len(),
                t("search_done"),
                if self.search.limit_hit { t("search_limit") } else { "" }
            )
        } else if self.search.finished {
            t("search_none").into()
        } else {
            String::new()
        };
        let results = Rc::new(self.search.results.clone());
        let count = results.len();
        let (row_h, selected) = (self.row_h(), self.search.selected);
        div()
            .key_context("Search")
            .on_action(cx.listener(Self::search_up))
            .on_action(cx.listener(Self::search_down))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(crate::ui::input_box(self.search.input.clone(), false))
                    .child(
                        // 長いパスでは肝心の末尾が切れるので、フォルダの名前を出し、全体は指したときに見せる。
                        div()
                            .flex()
                            .gap_2()
                            .text_size(px(11.))
                            .text_color(th.fg_muted)
                            .child(
                                div()
                                    .id("search-root")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .tooltip(tooltip(full))
                                    .child(format!("{}: {}", t("search_in"), fs::display_name(&root))),
                            )
                            .children((!here).then(|| {
                                div()
                                    .id("search-here")
                                    .flex_none()
                                    .text_color(th.accent)
                                    .cursor_pointer()
                                    .hover(|d| d.underline())
                                    .tooltip(tooltip(t("search_here_tip").replace("{}", &self.tab().title())))
                                    .child(t("search_here"))
                                    .on_click(cx.listener(|this, _, _, cx| this.search_here(cx)))
                            })),
                    )
                    .when(!status.is_empty(), |d| d.child(div().text_size(px(11.)).text_color(th.fg_muted).child(status))),
            )
            .child(
                uniform_list(
                    "search-results",
                    count,
                    cx.processor(move |_this, range: std::ops::Range<usize>, _window, cx| {
                        let th = theme();
                        range
                            .map(|ix| {
                                let (p, is_dir) = results[ix].clone();
                                let name = fs::display_name(&p);
                                let parent = p.parent().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                                let (ic, color) = if is_dir {
                                    (icons::path("folder"), th.folder)
                                } else {
                                    let e = Entry {
                                        name: name.clone(),
                                        path: p.clone(),
                                        ..Default::default()
                                    };
                                    icons::icon_for(&e)
                                };
                                div()
                                    .id(ix)
                                    .h(px(row_h))
                                    .flex()
                                    .items_center()
                                    .px_3()
                                    .gap_2()
                                    .when(selected == Some(ix), |d| d.bg(th.selection))
                                    .when(selected != Some(ix), |d| d.hover(|d| d.bg(th.hover)))
                                    .tooltip(tooltip(p.to_string_lossy().into_owned()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                            if ev.click_count < 2 {
                                                this.reveal_result(ix, false, window, cx);
                                                return;
                                            }
                                            // ダブルクリック：ファイルは開き、フォルダは開いたタブを残す。
                                            this.groups[this.active_group].chain_mut().preview = false;
                                            if !is_dir && let Err(e) = shell::open(&p) {
                                                this.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
                                            }
                                            cx.notify();
                                        }),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                            this.result_menu(ix, ev.position, window, cx);
                                        }),
                                    )
                                    .child(gpui::svg().path(ic).size(px(16.)).flex_none().text_color(color))
                                    .child(div().flex_none().text_color(th.fg).child(name))
                                    .child(div().truncate().text_size(px(11.)).text_color(th.fg_muted).child(parent))
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.search.scroll)
                .flex_1(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_does_not_follow_links() {
        let d = fs::test_dir("search");
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/b/見積.txt"), "x").unwrap();
        // 親を指すジャンクション。作るのに管理者の権限は要らない。
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([d.join("a").join("b").join("loop"), d.join("a")])
            .output()
            .unwrap();
        assert!(made.status.success());
        let out = Arc::new(Mutex::new(Vec::new()));
        assert!(!walk(d.to_path_buf(), "見積".into(), true, out.clone(), Default::default()));
        assert_eq!(out.lock().unwrap().len(), 1);
    }
}
