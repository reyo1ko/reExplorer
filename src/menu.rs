//! アプリ内の右クリックメニュー：部品（項目・描画・キー操作）と、ファイル用・余白用の中身。

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    Action, AnyElement, ClickEvent, Context, Keystroke, MouseButton, MouseMoveEvent, Pixels, Point, SharedString, Window,
    anchored, deferred, div, point, prelude::*, px,
};

use crate::actions::*;
use crate::fs::SortKey;
use crate::i18n::t;
use crate::office;
use crate::shell;
use crate::theme::theme;
use crate::workspace::{MAX_GROUPS, Workspace};

/// メニューが開いているか。開いている間は、メニューに重ならないようツールチップを隠す。
pub static MENU_OPEN: AtomicBool = AtomicBool::new(false);

pub type MenuAction = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

pub struct MenuItem {
    label: SharedString,
    action: MenuAction,
    /// 右端に薄く出す文字（ショートカットキーなど）。
    hint: SharedString,
    enabled: bool,
    /// 上に区切り線を引く。
    separated: bool,
    checked: bool,
    /// 右端にオン・オフのスイッチを出す。
    switch: Option<bool>,
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        action: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            action: Rc::new(action),
            hint: SharedString::default(),
            enabled: true,
            separated: false,
            checked: false,
            switch: None,
        }
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn switch(mut self, on: bool) -> Self {
        self.switch = Some(on);
        self
    }

    pub fn separated(mut self) -> Self {
        self.separated = true;
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
}

pub struct ContextMenuState {
    position: Point<Pixels>,
    items: Vec<MenuItem>,
    highlighted: Option<usize>,
    /// 開いたときのアクティブなタブ。変わったら、別のファイルに操作が効かないよう閉じる。
    owner: (u64, PathBuf),
}

/// キーを Windows のメニューと同じ書き方（Ctrl+Shift+N など）にする。
fn key_text(key: &Keystroke) -> String {
    let m = &key.modifiers;
    let name = match key.key.as_str() {
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        k => k.chars().take(1).flat_map(char::to_uppercase).chain(k.chars().skip(1)).collect::<String>(),
    };
    let mods = [(m.control, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+")];
    mods.iter().filter(|(on, _)| *on).map(|(_, s)| *s).collect::<String>() + &name
}

/// `from` から `delta` の向きに、次に選べる項目を探す（端では反対側へ回る）。
fn next_enabled(enabled: &[bool], from: Option<usize>, delta: isize) -> Option<usize> {
    let n = enabled.len() as isize;
    let start = from.map_or(if delta > 0 { -1 } else { n }, |i| i as isize);
    (1..=n).map(|k| (start + delta * k).rem_euclid(n) as usize).find(|&i| enabled[i])
}

impl Workspace {
    /// 一覧にフォーカスがあるときに、そのコマンドを実行するキー。割り当てがなければ空。
    pub fn shortcut_text(&self, action: &dyn Action, window: &Window) -> String {
        let Some(binding) = window.highest_precedence_binding_for_action_in(action, &self.group().focus) else {
            return String::new();
        };
        binding.keystrokes().iter().map(|k| key_text(k.inner())).collect::<Vec<_>>().join(" ")
    }

    pub fn open_menu(&mut self, position: Point<Pixels>, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        let owner = self.menu_owner();
        self.menu = Some(ContextMenuState { position, items, highlighted: None, owner });
        cx.notify();
    }

    fn menu_owner(&self) -> (u64, PathBuf) {
        (self.tab().id, self.tab().path.clone())
    }

    /// メニューが開いていればハイライトを動かす。開いていなければ false。
    pub fn move_menu_highlight(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &mut self.menu else { return false };
        let enabled: Vec<bool> = menu.items.iter().map(|i| i.enabled).collect();
        menu.highlighted = next_enabled(&enabled, menu.highlighted, delta);
        cx.notify();
        true
    }

    /// メニューが開いていれば、ハイライト中の項目を実行する。開いていなければ false。
    pub fn run_highlighted_menu_item(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &self.menu else { return false };
        if let Some(ix) = menu.highlighted {
            self.run_menu_item(ix, window, cx);
        }
        true
    }

    fn run_menu_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.menu_owner();
        let Some(item) = self.menu.as_ref().filter(|m| m.owner == owner).and_then(|m| m.items.get(ix)) else { return };
        if !item.enabled {
            return;
        }
        let action = item.action.clone();
        self.menu = None;
        action(self, window, cx);
        cx.notify();
    }

    pub fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let owner = self.menu_owner();
        self.menu.take_if(|m| m.owner != owner);
        MENU_OPEN.store(self.menu.is_some(), Ordering::Relaxed);
        let menu = self.menu.as_ref()?;
        let th = theme();
        let has_checks = menu.items.iter().any(|i| i.checked);
        let items: Vec<AnyElement> = menu
            .items
            .iter()
            .enumerate()
            .flat_map(|(i, item)| {
                let line = (item.separated && i > 0)
                    .then(|| div().h(px(1.)).flex_none().my_1().mx_2().bg(th.border).into_any_element());
                let highlighted = item.enabled && menu.highlighted == Some(i);
                let row = div()
                    .id(SharedString::from(format!("menu-{i}")))
                    .px_3()
                    .h(px(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .text_color(if item.enabled { th.fg } else { th.fg_muted.opacity(0.55) })
                    .when(highlighted, |d| d.bg(th.selection))
                    .when(has_checks, |d| d.child(div().w(px(20.)).flex_none().when(item.checked, |d| d.child("✓"))))
                    .child(div().flex_1().whitespace_nowrap().child(item.label.clone()))
                    .child(
                        div()
                            .pl(px(28.))
                            .flex_none()
                            .text_size(px(12.))
                            .when(item.enabled, |d| d.text_color(th.fg_muted))
                            .child(item.hint.clone()),
                    )
                    .children(item.switch.map(|on| {
                        div()
                            .ml_2()
                            .flex_none()
                            .w(px(28.))
                            .h(px(16.))
                            .p(px(2.))
                            .flex()
                            .when(on, |d| d.justify_end())
                            .rounded_full()
                            .bg(if on { th.accent } else { th.fg_muted.opacity(0.6) })
                            .child(div().size(px(12.)).rounded_full().bg(gpui::white()))
                    }))
                    .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                        if let Some(menu) = &mut this.menu
                            && menu.highlighted != Some(i)
                        {
                            menu.highlighted = Some(i);
                            cx.notify();
                        }
                    }))
                    // 押した時ではなく離した時に実行する。Windows のメニューを続けて開くとき、
                    // ボタンを離した操作でその項目が選ばれてしまうのを防ぐため。
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.run_menu_item(i, window, cx)))
                    .into_any_element();
                line.into_iter().chain([row])
            })
            .collect();
        Some(
            deferred(
                anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("context-menu")
                        .occlude()
                        .min_w(px(180.))
                        .max_h(window.viewport_size().height - px(16.))
                        .overflow_y_scroll()
                        .p_1()
                        .flex()
                        .flex_col()
                        .bg(th.menu_bg)
                        .border_1()
                        .border_color(th.input_border)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.menu = None;
                            cx.notify();
                        }))
                        .children(items),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    // ------------------------------------------------------------------
    // 一覧の右クリックメニュー

    /// 選択中の項目に対するメニュー。
    pub fn open_file_menu(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // 名前の変更とプロパティはカーソルの項目に効くので、必ず選択中の項目に合わせる。
        let tab = self.tab_mut();
        if !tab.cursor.is_some_and(|c| tab.selected.contains(&c)) {
            tab.cursor = tab.selected.first().copied();
        }
        let entries = self.tab().selected_entries();
        if entries.is_empty() {
            return;
        }
        let single = entries.len() == 1;
        let has_dir = entries.iter().any(|e| e.is_dir);
        let has_drive = entries.iter().any(|e| e.is_drive);
        let single_dir = entries.first().filter(|e| single && e.is_dir).map(|e| e.path.clone());

        let keys = |action: &dyn Action| self.shortcut_text(action, window);
        let mut items =
            vec![MenuItem::new(t("menu_open"), |this, w, cx| this.open_selected(&OpenSelected, w, cx)).hint(keys(&OpenSelected))];
        if has_dir {
            items.push(
                MenuItem::new(t("menu_open_new_tab"), |this, w, cx| this.open_selected_in_new_tab(&OpenInNewTab, w, cx))
                    .hint(keys(&OpenInNewTab)),
            );
        }
        if let Some(file) = entries.first().filter(|e| single && office::is_office(e)).map(|e| e.path.clone()) {
            // 「…」は、先に office-peek.exe の場所を選ぶ必要があることを示す。
            let more = if self.office_peek_exe().is_some() { "" } else { "…" };
            items.push(MenuItem::new(format!("{}{more}", t("menu_office_peek")), move |this, _, cx| {
                this.open_in_office_peek(file.clone(), cx)
            }));
        }
        if let Some(dir) = single_dir {
            let (fav, right) = (dir.clone(), dir.clone());
            items.push(
                MenuItem::new(t("menu_open_right"), move |this, w, cx| this.split_with(right.clone(), false, w, cx))
                    .enabled(self.groups.len() < MAX_GROUPS),
            );
            items.push(MenuItem::new(t("cmd_terminal"), move |this, _, cx| this.terminal_at(&dir, cx)));
            items.push(MenuItem::new(t("menu_add_favorite"), move |this, _, cx| this.add_favorite(fav.clone(), cx)));
        }
        items.extend([
            MenuItem::new(t("cmd_cut"), |this, w, cx| this.cut_files(&CutFiles, w, cx))
                .hint(keys(&CutFiles))
                .enabled(!has_drive)
                .separated(),
            MenuItem::new(t("cmd_copy"), |this, w, cx| this.copy_files(&CopyFiles, w, cx))
                .hint(keys(&CopyFiles))
                .enabled(!has_drive),
            MenuItem::new(t("menu_copy_path"), |this, w, cx| this.copy_path(&CopyPath, w, cx)).hint(keys(&CopyPath)),
            MenuItem::new(t("cmd_rename"), |this, w, cx| this.rename_action(&Rename, w, cx))
                .hint(keys(&Rename))
                .enabled(single && !has_drive)
                .separated(),
            MenuItem::new(t("cmd_delete"), |this, w, cx| this.delete_files(&DeleteFiles, w, cx))
                .hint(keys(&DeleteFiles))
                .enabled(!has_drive),
            MenuItem::new(t("cmd_properties"), |this, w, cx| this.properties(&Properties, w, cx))
                .hint(keys(&Properties))
                .enabled(single)
                .separated(),
            MenuItem::new(t("menu_more"), |this, w, cx| this.show_shell_menu(w, cx)).separated(),
        ]);
        self.open_menu(pos, items, cx);
    }

    /// 何もない場所のメニュー（開いているフォルダが対象）。
    pub fn open_folder_menu(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let gi = self.active_group;
        let tab = self.tab();
        let dir = tab.path.clone();
        // 「PC」（ドライブ一覧）では、フォルダへの操作はできない。
        let is_folder = !dir.as_os_str().is_empty();
        let (sort, ascending, count) = (tab.sort, tab.ascending, tab.visible.len());

        let keys = |action: &dyn Action| self.shortcut_text(action, window);
        let mut items = vec![
            MenuItem::new(t("cmd_new_folder"), |this, w, cx| this.new_folder(&NewFolder, w, cx))
                .hint(keys(&NewFolder))
                .enabled(is_folder),
            MenuItem::new(t("cmd_new_file"), |this, w, cx| this.new_file(&NewFile, w, cx))
                .hint(keys(&NewFile))
                .enabled(is_folder),
            MenuItem::new(t("cmd_paste"), |this, w, cx| this.paste_files(&PasteFiles, w, cx))
                .hint(keys(&PasteFiles))
                .enabled(is_folder && shell::clipboard_has_files())
                .separated(),
            MenuItem::new(t("cmd_undo"), |this, w, cx| this.undo(&Undo, w, cx))
                .hint(keys(&Undo))
                .enabled(!self.undo_stack.is_empty()),
            MenuItem::new(t("cmd_select_all"), |this, w, cx| this.select_all_items(&SelectAllItems, w, cx))
                .hint(keys(&SelectAllItems))
                .enabled(count > 0),
        ];
        let sorts = [
            ("menu_sort_name", SortKey::Name),
            ("menu_sort_modified", SortKey::Modified),
            ("menu_sort_kind", SortKey::Kind),
            ("menu_sort_size", SortKey::Size),
        ];
        for (i, (label, key)) in sorts.into_iter().enumerate() {
            let current = sort == key;
            let mut item = MenuItem::new(t(label), move |this, _, cx| this.set_sort(gi, key, cx)).checked(current);
            if current {
                item = item.hint(if ascending { "▲" } else { "▼" });
            }
            items.push(if i == 0 { item.separated() } else { item });
        }
        let (fav, props) = (dir.clone(), dir);
        items.extend([
            MenuItem::new(t("menu_show_hidden"), |this, w, cx| this.toggle_hidden(&ToggleHidden, w, cx))
                .hint(keys(&ToggleHidden))
                .checked(self.settings.show_hidden)
                .separated(),
            MenuItem::new(t("menu_show_details"), |this, w, cx| this.toggle_details(&ToggleDetails, w, cx))
                .checked(self.settings.show_details),
            MenuItem::new(t("cmd_refresh"), |this, w, cx| this.refresh(&Refresh, w, cx)).hint(keys(&Refresh)),
            MenuItem::new(t("cmd_split_right"), |this, w, cx| this.split(false, w, cx))
                .hint(keys(&SplitRight))
                .enabled(self.groups.len() < MAX_GROUPS)
                .separated(),
            MenuItem::new(t("cmd_terminal"), |this, w, cx| this.open_terminal(&OpenTerminal, w, cx))
                .hint(keys(&OpenTerminal))
                .enabled(is_folder),
            MenuItem::new(t("menu_add_favorite"), move |this, _, cx| this.add_favorite(fav.clone(), cx)).enabled(is_folder),
            MenuItem::new(t("menu_copy_path"), |this, w, cx| this.copy_path(&CopyPath, w, cx))
                .hint(keys(&CopyPath))
                .enabled(is_folder),
            MenuItem::new(t("cmd_properties"), move |this, w, _| shell::show_properties(this.hwnd(w), &props))
                .enabled(is_folder)
                .separated(),
        ]);
        self.open_menu(pos, items, cx);
    }

    /// キーボードから開く。選択があればその行の下、なければ一覧の左上に出す。
    pub fn open_menu_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab();
        let has_selection = !tab.selected.is_empty();
        let row = tab.cursor.filter(|c| tab.selected.contains(c)).or(tab.selected.first().copied());
        let pos = {
            let state = tab.scroll.0.borrow();
            let bounds = state.base_handle.bounds();
            let y = row.map_or(px(0.), |r| state.base_handle.offset().y + px(self.row_h()) * (r as f32 + 1.));
            bounds.origin + point(px(34.), y.max(px(0.)).min(bounds.size.height))
        };
        if has_selection {
            self.open_file_menu(pos, window, cx);
        } else {
            self.open_folder_menu(pos, window, cx);
        }
        self.move_menu_highlight(1, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{key_text, next_enabled};
    use gpui::Keystroke;

    #[test]
    fn key_names() {
        let text = |k: &'static str| key_text(&Keystroke::parse(k).unwrap());
        assert_eq!(text("ctrl-shift-n"), "Ctrl+Shift+N");
        assert_eq!(text("shift-f10"), "Shift+F10");
        assert_eq!(text("alt-left"), "Alt+←");
        assert_eq!(text("delete"), "Delete");
        assert_eq!(text("ctrl-\\"), "Ctrl+\\");
    }

    #[test]
    fn highlight_skips_disabled_and_wraps() {
        let e = [false, true, false, true];
        assert_eq!(next_enabled(&e, None, 1), Some(1));
        assert_eq!(next_enabled(&e, None, -1), Some(3));
        assert_eq!(next_enabled(&e, Some(1), 1), Some(3));
        assert_eq!(next_enabled(&e, Some(3), 1), Some(1));
        assert_eq!(next_enabled(&e, Some(1), -1), Some(3));
        assert_eq!(next_enabled(&[false, false], None, 1), None);
        assert_eq!(next_enabled(&[], None, 1), None);
    }
}
