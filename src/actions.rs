//! コマンド（アクション）とキーバインド、コマンドパレット用の一覧。

use gpui::{Action, App, KeyBinding, actions};

actions!(
    re_explorer,
    [
        // 全体
        CommandPalette, GoToFolder, ToggleSidebar, ShowExplorer, ShowFavorites, ShowSearch,
        TogglePreview, ToggleTheme, OpenSettings, NewWindow, Quit,
        // タブ・グループ
        NewTab, CloseTab, ReopenClosedTab, NextTab, PrevTab, SplitRight, SplitDown,
        FocusGroup1, FocusGroup2, FocusGroup3, FocusGroup4,
        // ナビゲーション
        GoBack, GoForward, GoUp, EditPath, Refresh, Filter, ToggleHidden, ToggleDetails,
        // 一覧
        ColumnLeft, ColumnRight, SelectUp, SelectDown, SelectPageUp, SelectPageDown, SelectFirst, SelectLast,
        ExtendUp, ExtendDown, ExtendPageUp, ExtendPageDown, ExtendFirst, ExtendLast,
        SelectAllItems, OpenSelected, OpenInNewTab, Escape,
        // ファイル操作
        CopyFiles, CutFiles, PasteFiles, DeleteFiles, DeletePermanently, Rename, NewFolder,
        NewFile, Undo, CopyPath, Properties, OpenTerminal, OpenInExplorer, AddFavorite, ContextMenu,
        // パレット
        PaletteUp, PaletteDown,
        // 検索
        SearchUp, SearchDown,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let ws = Some("Workspace");
    // 名前の変更と絞り込みの入力欄は一覧の中にある。文字を打っている間に、一覧の操作が効いてはいけない。
    let list = Some("FileList && !TextInput");
    let pal = Some("Palette");
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-p", CommandPalette, ws),
        KeyBinding::new("f1", CommandPalette, ws),
        KeyBinding::new("ctrl-p", GoToFolder, ws),
        KeyBinding::new("ctrl-b", ToggleSidebar, ws),
        KeyBinding::new("ctrl-shift-e", ShowExplorer, ws),
        KeyBinding::new("ctrl-shift-d", ShowFavorites, ws),
        KeyBinding::new("ctrl-shift-f", ShowSearch, ws),
        KeyBinding::new("alt-p", TogglePreview, ws),
        KeyBinding::new("ctrl-,", OpenSettings, ws),
        KeyBinding::new("ctrl-n", NewWindow, ws),
        KeyBinding::new("ctrl-q", Quit, ws),
        KeyBinding::new("ctrl-t", NewTab, ws),
        KeyBinding::new("ctrl-w", CloseTab, ws),
        KeyBinding::new("ctrl-f4", CloseTab, ws),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTab, ws),
        KeyBinding::new("ctrl-tab", NextTab, ws),
        KeyBinding::new("ctrl-shift-tab", PrevTab, ws),
        KeyBinding::new("ctrl-pagedown", NextTab, ws),
        KeyBinding::new("ctrl-pageup", PrevTab, ws),
        KeyBinding::new("ctrl-\\", SplitRight, ws),
        KeyBinding::new("ctrl-k ctrl-\\", SplitDown, ws),
        KeyBinding::new("ctrl-1", FocusGroup1, ws),
        KeyBinding::new("ctrl-2", FocusGroup2, ws),
        KeyBinding::new("ctrl-3", FocusGroup3, ws),
        KeyBinding::new("ctrl-4", FocusGroup4, ws),
        KeyBinding::new("alt-left", GoBack, ws),
        KeyBinding::new("alt-right", GoForward, ws),
        KeyBinding::new("alt-up", GoUp, ws),
        KeyBinding::new("ctrl-l", EditPath, ws),
        KeyBinding::new("f5", Refresh, ws),
        KeyBinding::new("ctrl-f", Filter, ws),
        KeyBinding::new("ctrl-h", ToggleHidden, ws),
        KeyBinding::new("ctrl-shift-`", OpenTerminal, ws),
        // 一覧にフォーカスがあるときだけ効くもの（テキスト入力と衝突するキー）
        KeyBinding::new("backspace", GoUp, list),
        KeyBinding::new("left", ColumnLeft, list),
        KeyBinding::new("right", ColumnRight, list),
        KeyBinding::new("up", SelectUp, list),
        KeyBinding::new("down", SelectDown, list),
        KeyBinding::new("pageup", SelectPageUp, list),
        KeyBinding::new("pagedown", SelectPageDown, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("shift-up", ExtendUp, list),
        KeyBinding::new("shift-down", ExtendDown, list),
        KeyBinding::new("shift-pageup", ExtendPageUp, list),
        KeyBinding::new("shift-pagedown", ExtendPageDown, list),
        KeyBinding::new("shift-home", ExtendFirst, list),
        KeyBinding::new("shift-end", ExtendLast, list),
        KeyBinding::new("ctrl-a", SelectAllItems, list),
        KeyBinding::new("enter", OpenSelected, list),
        KeyBinding::new("ctrl-enter", OpenInNewTab, list),
        KeyBinding::new("escape", Escape, list),
        KeyBinding::new("ctrl-c", CopyFiles, list),
        KeyBinding::new("ctrl-x", CutFiles, list),
        KeyBinding::new("ctrl-v", PasteFiles, list),
        KeyBinding::new("delete", DeleteFiles, list),
        KeyBinding::new("shift-delete", DeletePermanently, list),
        KeyBinding::new("f2", Rename, list),
        KeyBinding::new("ctrl-z", Undo, list),
        KeyBinding::new("ctrl-shift-n", NewFolder, ws),
        KeyBinding::new("ctrl-alt-n", NewFile, ws),
        KeyBinding::new("ctrl-shift-c", CopyPath, list),
        KeyBinding::new("alt-enter", Properties, list),
        // キー表示には後に書いた方が使われる。
        KeyBinding::new("menu", ContextMenu, list),
        KeyBinding::new("shift-f10", ContextMenu, list),
        // パレット
        KeyBinding::new("up", PaletteUp, pal),
        KeyBinding::new("down", PaletteDown, pal),
        KeyBinding::new("escape", Escape, pal),
        // 絞り込みながら、一覧の選択を動かす。
        KeyBinding::new("up", SelectUp, Some("Filter")),
        KeyBinding::new("down", SelectDown, Some("Filter")),
        // 検索（入力欄にフォーカスを置いたまま結果を選ぶ）
        KeyBinding::new("up", SearchUp, Some("Search")),
        KeyBinding::new("down", SearchDown, Some("Search")),
    ]);
}

/// コマンドパレットに出すコマンド（文言キー, アクション）。
pub fn palette_commands() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("cmd_goto", GoToFolder.boxed_clone()),
        ("cmd_toggle_sidebar", ToggleSidebar.boxed_clone()),
        ("cmd_show_explorer", ShowExplorer.boxed_clone()),
        ("cmd_show_favorites", ShowFavorites.boxed_clone()),
        ("cmd_show_search", ShowSearch.boxed_clone()),
        ("cmd_toggle_preview", TogglePreview.boxed_clone()),
        ("cmd_toggle_theme", ToggleTheme.boxed_clone()),
        ("cmd_open_settings", OpenSettings.boxed_clone()),
        ("cmd_new_window", NewWindow.boxed_clone()),
        ("cmd_new_tab", NewTab.boxed_clone()),
        ("cmd_close_tab", CloseTab.boxed_clone()),
        ("cmd_reopen_tab", ReopenClosedTab.boxed_clone()),
        ("cmd_next_tab", NextTab.boxed_clone()),
        ("cmd_prev_tab", PrevTab.boxed_clone()),
        ("cmd_split_right", SplitRight.boxed_clone()),
        ("cmd_split_down", SplitDown.boxed_clone()),
        ("cmd_back", GoBack.boxed_clone()),
        ("cmd_forward", GoForward.boxed_clone()),
        ("cmd_up", GoUp.boxed_clone()),
        ("cmd_edit_path", EditPath.boxed_clone()),
        ("cmd_refresh", Refresh.boxed_clone()),
        ("cmd_filter", Filter.boxed_clone()),
        ("cmd_toggle_hidden", ToggleHidden.boxed_clone()),
        ("cmd_toggle_details", ToggleDetails.boxed_clone()),
        ("cmd_select_all", SelectAllItems.boxed_clone()),
        ("cmd_open_new_tab", OpenInNewTab.boxed_clone()),
        ("cmd_undo", Undo.boxed_clone()),
        ("cmd_copy", CopyFiles.boxed_clone()),
        ("cmd_cut", CutFiles.boxed_clone()),
        ("cmd_paste", PasteFiles.boxed_clone()),
        ("cmd_delete", DeleteFiles.boxed_clone()),
        ("cmd_delete_permanent", DeletePermanently.boxed_clone()),
        ("cmd_rename", Rename.boxed_clone()),
        ("cmd_new_folder", NewFolder.boxed_clone()),
        ("cmd_new_file", NewFile.boxed_clone()),
        ("cmd_copy_path", CopyPath.boxed_clone()),
        ("cmd_properties", Properties.boxed_clone()),
        ("cmd_terminal", OpenTerminal.boxed_clone()),
        ("cmd_open_explorer", OpenInExplorer.boxed_clone()),
        ("cmd_add_favorite", AddFavorite.boxed_clone()),
        ("cmd_context_menu", ContextMenu.boxed_clone()),
        ("cmd_quit", Quit.boxed_clone()),
    ]
}
