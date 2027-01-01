//! サイドバー：エクスプローラ（ツリー）・お気に入り・検索。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    ExternalPaths,
    AnyElement, Context, Entity, MouseButton, MouseDownEvent, SharedString, Task,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};

use crate::fs::{self, Entry};
use crate::i18n::t;
use crate::icons;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::theme;
use crate::ui::{icon, tooltip};
use crate::menu::MenuItem;
use crate::workspace::{SidebarView, Workspace};

const ROW_H: f32 = 22.0;
const SEARCH_LIMIT: usize = 5000;

#[derive(Default)]
pub struct TreeState {
    pub drives: Vec<Entry>,
    pub expanded: HashSet<PathBuf>,
    pub children: HashMap<PathBuf, Vec<(String, PathBuf)>>,
    pub loading: HashSet<PathBuf>,
    pub scroll: UniformListScrollHandle,
    tasks: Vec<Task<()>>,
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

fn quick_access() -> Vec<(&'static str, &'static str, Option<PathBuf>)> {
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
            if e.name.to_lowercase().contains(&needle) {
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
                let needle = input.read(cx).text().trim().to_lowercase();
                self.start_search(needle, cx);
            }
            InputEvent::Cancel => {
                self.search.cancel.store(true, Ordering::Relaxed);
                self.focus_list(window, cx);
            }
            _ => {}
        }
    }

    fn start_search(&mut self, needle: String, cx: &mut Context<Self>) {
        self.search.cancel.store(true, Ordering::Relaxed);
        if self.search.root.as_os_str().is_empty() {
            self.search.root = self.tab().path.clone();
        }
        if needle.is_empty() || self.search.root.as_os_str().is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Vec::new()));
        self.search.cancel = cancel.clone();
        self.search.shared = shared.clone();
        self.search.results.clear();
        self.search.running = true;
        self.search.limit_hit = false;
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

    fn tree_ensure_loaded(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
        if self.tree.children.contains_key(path) || self.tree.loading.contains(path) {
            return;
        }
        self.tree.loading.insert(path.clone());
        let p = path.clone();
        let show_hidden = self.settings.show_hidden;
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let q = p.clone();
            let kids = bg.spawn(async move { fs::read_subdirs(&q, show_hidden) }).await;
            let _ = this.update(cx, |this, cx| {
                this.tree.loading.remove(&p);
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

    fn toggle_tree_node(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.tree.expanded.remove(&path) {
            self.tree_ensure_loaded(&path, cx);
            self.tree.expanded.insert(path);
        }
        cx.notify();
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
        let rows = Rc::new(self.tree_rows(cx));
        let active_path = self.tab().path.clone();
        let count = rows.len();
        uniform_list(
            "tree",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let th = theme();
                range
                    .map(|ix| match &rows[ix] {
                        TreeRow::Header(key) => div()
                            .id(ix)
                            .h(px(ROW_H))
                            .flex()
                            .items_center()
                            .px_3()
                            .text_size(px(11.))
                            .text_color(th.fg_muted)
                            .child(t(key).to_uppercase())
                            .into_any_element(),
                        TreeRow::Node { depth, path, label, icon: ic, expandable } => {
                            let expanded = this.tree.expanded.contains(path);
                            let active = *path == active_path;
                            let p_click = path.clone();
                            let p_drop = path.clone();
                            let depth = *depth;
                            let tip = path.to_string_lossy().into_owned();
                            div()
                                .id(ix)
                                .h(px(ROW_H))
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

    fn render_favorites(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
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
                let p3 = path.clone();
                let label = fs::display_name(&path);
                let active = path == active_path;
                div()
                    .id(SharedString::from(format!("fav-{i}")))
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .px_3()
                    .gap_2()
                    .text_color(th.fg)
                    .when(active, |d| d.bg(th.selection_inactive))
                    .hover(|d| d.bg(th.hover))
                    .tooltip(tooltip(path.to_string_lossy().into_owned()))
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(theme().selection))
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
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.favorite_menu(i, p2.clone(), ev.position, cx);
                        }),
                    )
                    .child(icon("star", 14., th.star))
                    .child(div().truncate().child(label))
            }))
            .into_any_element()
    }

    fn favorite_menu(&mut self, i: usize, path: PathBuf, pos: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let p_open = path.clone();
        let items = vec![
            MenuItem::new(t("menu_open_new_tab"), move |this, w, cx| this.open_in_new_tab(p_open.clone(), true, w, cx)),
            MenuItem::new(t("menu_move_up"), move |this, _, _| {
                    if i > 0 {
                        this.settings.favorites.swap(i, i - 1);
                        this.settings.save();
                    }
                }),
            MenuItem::new(t("menu_move_down"), move |this, _, _| {
                    if i + 1 < this.settings.favorites.len() {
                        this.settings.favorites.swap(i, i + 1);
                        this.settings.save();
                    }
                }),
            MenuItem::new(t("menu_remove"), move |this, _, _| {
                    if i < this.settings.favorites.len() {
                        this.settings.favorites.remove(i);
                        this.settings.save();
                    }
                }),
        ];
        self.open_menu(pos, items, cx);
    }

    fn render_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let root = if self.search.root.as_os_str().is_empty() { self.tab().path.clone() } else { self.search.root.clone() };
        let status = if self.search.running {
            format!("{} {}", t("search_running"), self.search.results.len())
        } else if !self.search.results.is_empty() || self.search.limit_hit {
            format!(
                "{} {}{}",
                self.search.results.len(),
                t("search_done"),
                if self.search.limit_hit { t("search_limit") } else { "" }
            )
        } else {
            String::new()
        };
        let results = Rc::new(self.search.results.clone());
        let count = results.len();
        div()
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
                        div()
                            .text_size(px(11.))
                            .text_color(th.fg_muted)
                            .truncate()
                            .child(format!("{}: {}", t("search_in"), root.display())),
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
                                    .h(px(ROW_H))
                                    .flex()
                                    .items_center()
                                    .px_3()
                                    .gap_2()
                                    .hover(|d| d.bg(th.hover))
                                    .tooltip(tooltip(p.to_string_lossy().into_owned()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                            let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                                            this.open_in_new_tab(dir, true, window, cx);
                                            this.tab_mut().pending_select = Some(p.clone());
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
