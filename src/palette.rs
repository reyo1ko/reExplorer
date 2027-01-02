//! コマンドパレット（Ctrl+Shift+P）とフォルダへ移動（Ctrl+P）。

use std::path::PathBuf;

use gpui::{Action, AnyElement, Context, Entity, Focusable, MouseButton, MouseDownEvent, ScrollHandle, SharedString, Window, div, prelude::*, px};

use crate::actions::{self, PaletteDown, PaletteUp};
use crate::fs;
use crate::i18n::{en, t};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::theme;
use crate::ui::icon;
use crate::workspace::Workspace;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    Commands,
    GoTo,
}

pub enum PaletteItem {
    Command { label: String, search: String, keys: String, action: Box<dyn Action> },
    Folder { path: PathBuf, label: String, detail: String },
}

pub struct Palette {
    pub mode: PaletteMode,
    pub items: Vec<PaletteItem>,
    pub matches: Vec<usize>,
    pub selected: usize,
    pub scroll: ScrollHandle,
}

/// 一度に並べる候補の数。
const MAX_ROWS: usize = 200;

/// あいまい一致（部分列）。一致しなければ None、小さいほど良いスコア。
pub fn fuzzy_score(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let h: Vec<char> = haystack.to_lowercase().chars().collect();
    let n: Vec<char> = needle.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(pos) = haystack.to_lowercase().find(&needle.to_lowercase()) {
        return Some(pos);
    }
    let mut hi = 0;
    let mut first = None;
    let mut gaps = 0;
    for c in n {
        let start = hi;
        while hi < h.len() && h[hi] != c {
            hi += 1;
        }
        if hi == h.len() {
            return None;
        }
        first.get_or_insert(hi);
        gaps += hi - start;
        hi += 1;
    }
    Some(1000 + gaps + first.unwrap_or(0))
}

impl Workspace {
    pub fn open_palette(&mut self, mode: PaletteMode, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let items = match mode {
            PaletteMode::Commands => actions::palette_commands()
                .into_iter()
                .map(|(key, action)| {
                    let keys = self.shortcut_text(action.as_ref(), window);
                    let label = t(key).to_string();
                    PaletteItem::Command { search: format!("{label} {}", en(key)), label, keys, action }
                })
                .collect(),
            PaletteMode::GoTo => {
                let mut seen = std::collections::HashSet::new();
                let mut out = Vec::new();
                let favorites = self.settings.favorites.iter().map(|p| (p.clone(), t("favorites")));
                let recent = self.recent.iter().map(|p| (p.clone(), t("recent")));
                let drives = self.tree.drives.iter().map(|d| (d.path.clone(), t("drives")));
                let quick = crate::sidebar::quick_access().into_iter().filter_map(|(_, _, p)| Some((p?, t("quick_access"))));
                let show_hidden = self.settings.show_hidden;
                let inside = self.tab().entries.iter().filter(|e| e.is_dir && !e.is_drive && (show_hidden || !e.hidden));
                let inside = inside.map(|e| (e.path.clone(), t("current_folder")));
                for (p, kind) in favorites.chain(recent).chain(quick).chain(drives).chain(inside) {
                    if seen.insert(p.clone()) {
                        out.push(PaletteItem::Folder {
                            label: fs::display_name(&p),
                            detail: format!("{}  ·  {kind}", p.display()),
                            path: p,
                        });
                    }
                }
                out
            }
        };
        let placeholder = match mode {
            PaletteMode::Commands => t("palette_placeholder"),
            PaletteMode::GoTo => t("goto_placeholder"),
        };
        let initial = if mode == PaletteMode::Commands { ">" } else { "" };
        self.palette_input.update(cx, |i, cx| {
            i.set_placeholder(placeholder);
            i.set_text(initial, None, cx);
        });
        self.palette = Some(Palette { mode, matches: (0..items.len()).collect(), items, selected: 0, scroll: ScrollHandle::new() });
        window.focus(&self.palette_input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.focus_list(window, cx);
        cx.notify();
    }

    fn refilter_palette(&mut self, cx: &mut Context<Self>) {
        let base = self.tab().path.clone();
        let query = self.palette_input.read(cx).text();
        let Some(p) = self.palette.as_mut() else { return };
        let q = query.trim_start_matches('>').trim().to_string();
        // 入力がフルパスなら先頭の候補にする。つながらない場所で止まらないよう、あるかどうかは選んだ後に調べる。
        if p.mode == PaletteMode::GoTo {
            p.items.retain(|i| !matches!(i, PaletteItem::Folder { detail, .. } if detail.is_empty()));
            let candidate = fs::resolve(&q, &base);
            if q.contains(['\\', '/', ':', '%', '~']) && candidate.is_absolute() {
                p.items.insert(
                    0,
                    PaletteItem::Folder { label: format!("{}: {}", t("go_to"), candidate.display()), detail: String::new(), path: candidate },
                );
            }
        }
        let mut scored: Vec<(usize, usize)> = p
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let hay = match item {
                    PaletteItem::Command { search, .. } => search.clone(),
                    PaletteItem::Folder { detail, .. } if detail.is_empty() => return Some((i, 0)),
                    PaletteItem::Folder { label, path, .. } => format!("{label} {}", path.display()),
                };
                fuzzy_score(&hay, &q).map(|s| (i, s))
            })
            .collect();
        scored.sort_by_key(|&(i, s)| (s, i));
        p.matches = scored.into_iter().map(|(i, _)| i).collect();
        p.selected = 0;
        p.scroll.scroll_to_item(0);
        cx.notify();
    }

    pub fn on_palette_input(&mut self, _: &Entity<TextInput>, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            InputEvent::Changed => {
                // コマンドモードで ">" を消したらフォルダへ移動に切り替える（VS Code と同じ）。
                let text = self.palette_input.read(cx).text();
                if let Some(p) = &self.palette
                    && p.mode == PaletteMode::Commands
                    && !text.starts_with('>')
                {
                    self.open_palette(PaletteMode::GoTo, window, cx);
                    self.palette_input.update(cx, |i, cx| i.set_text(text, None, cx));
                }
                self.refilter_palette(cx);
            }
            InputEvent::Confirm => self.run_palette_item(None, window, cx),
            InputEvent::Cancel => self.close_palette(window, cx),
            InputEvent::Blur => {}
        }
    }

    pub fn palette_up(&mut self, _: &PaletteUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.palette.as_mut() {
            p.selected = p.selected.saturating_sub(1);
            p.scroll.scroll_to_item(p.selected);
            cx.notify();
        }
    }

    pub fn palette_down(&mut self, _: &PaletteDown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.palette.as_mut() {
            if p.selected + 1 < p.matches.len().min(MAX_ROWS) {
                p.selected += 1;
                p.scroll.scroll_to_item(p.selected);
            }
            cx.notify();
        }
    }

    fn run_palette_item(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut p) = self.palette.take() else { return };
        let sel = index.unwrap_or(p.selected);
        let Some(&item_ix) = p.matches.get(sel) else {
            self.close_palette(window, cx);
            return;
        };
        let item = p.items.swap_remove(item_ix);
        self.focus_list(window, cx);
        match item {
            PaletteItem::Command { action, .. } => {
                // フォーカスを一覧に戻してから実行し、一覧向けのコマンドも届くようにする。
                window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            }
            PaletteItem::Folder { path, .. } => self.go_to_path(path, window, cx),
        }
        cx.notify();
    }

    pub fn render_palette(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.as_ref()?;
        let th = theme();
        let rows: Vec<AnyElement> = p
            .matches
            .iter()
            .take(MAX_ROWS)
            .enumerate()
            .map(|(row, &ix)| {
                let selected = row == p.selected;
                let base = div()
                    .id(SharedString::from(format!("pal-{row}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(26.))
                    .flex_none()
                    .rounded_sm()
                    .when(selected, |d| d.bg(th.selection))
                    .hover(|d| d.bg(th.hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| this.run_palette_item(Some(row), window, cx)),
                    );
                match &p.items[ix] {
                    PaletteItem::Command { label, keys, .. } => base
                        .child(div().flex_1().truncate().text_color(th.fg).child(label.clone()))
                        .child(div().text_size(px(11.)).text_color(th.fg_muted).child(keys.clone()))
                        .into_any_element(),
                    PaletteItem::Folder { label, detail, .. } => base
                        .child(icon("folder", 16., th.folder))
                        .child(div().flex_none().text_color(th.fg).child(label.clone()))
                        .child(div().truncate().text_size(px(11.)).text_color(th.fg_muted).child(detail.clone()))
                        .into_any_element(),
                }
            })
            .collect();
        Some(
            div()
                .absolute()
                .top(px(8.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .key_context("Palette")
                        .on_action(cx.listener(Self::palette_up))
                        .on_action(cx.listener(Self::palette_down))
                        .w(px(600.))
                        .max_h(px(420.))
                        .flex()
                        .flex_col()
                        .p_1()
                        .gap_1()
                        .bg(th.menu_bg)
                        .border_1()
                        .border_color(th.input_border)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                        .child(crate::ui::input_box(self.palette_input.clone(), true))
                        .child(div().id("palette-list").flex().flex_col().min_h_0().overflow_y_scroll().track_scroll(&p.scroll).children(rows)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn fuzzy() {
        assert_eq!(fuzzy_score("Toggle Sidebar", ""), Some(0));
        assert!(fuzzy_score("Toggle Sidebar", "side").unwrap() < 1000);
        assert!(fuzzy_score("Toggle Sidebar", "tgsb").unwrap() >= 1000);
        assert!(fuzzy_score("Toggle Sidebar", "xyz").is_none());
    }
}
