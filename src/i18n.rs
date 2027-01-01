//! UI 文言（日本語 / 英語）。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

static JAPANESE: AtomicBool = AtomicBool::new(false);

pub fn set_language(setting: &str) {
    let ja = match setting {
        "ja" => true,
        "en" => false,
        _ => crate::shell::is_japanese_ui(),
    };
    JAPANESE.store(ja, Ordering::Relaxed);
}

pub fn is_japanese() -> bool {
    JAPANESE.load(Ordering::Relaxed)
}

/// (キー, 日本語, 英語)
const STRINGS: &[(&str, &str, &str)] = &[
    ("this_pc", "PC", "This PC"),
    ("drive_local", "ローカル ディスク", "Local Disk"),
    ("drive_removable", "リムーバブル ディスク", "Removable Disk"),
    ("drive_network", "ネットワーク ドライブ", "Network Drive"),
    ("drive_cd", "CD ドライブ", "CD Drive"),
    ("explorer", "エクスプローラー", "Explorer"),
    ("favorites", "お気に入り", "Favorites"),
    ("search", "検索", "Search"),
    ("settings", "設定", "Settings"),
    ("quick_access", "クイック アクセス", "Quick Access"),
    ("desktop", "デスクトップ", "Desktop"),
    ("downloads", "ダウンロード", "Downloads"),
    ("documents", "ドキュメント", "Documents"),
    ("pictures", "ピクチャ", "Pictures"),
    ("home", "ホーム", "Home"),
    ("drives", "ドライブ", "Drives"),
    ("col_name", "名前", "Name"),
    ("col_modified", "更新日時", "Date modified"),
    ("col_kind", "種類", "Type"),
    ("col_size", "サイズ", "Size"),
    ("kind_folder", "ファイル フォルダー", "File folder"),
    ("kind_drive", "ドライブ", "Drive"),
    ("kind_file", "ファイル", "File"),
    ("items", "項目", "items"),
    ("selected", "個選択", "selected"),
    ("loading", "読み込み中…", "Loading…"),
    ("empty_folder", "このフォルダーは空です。", "This folder is empty."),
    ("no_match", "一致する項目はありません。", "No matching items."),
    ("filter_placeholder", "フィルター（名前の一部）", "Filter (part of name)"),
    ("path_placeholder", "パスを入力して Enter", "Type a path and press Enter"),
    ("palette_placeholder", "コマンドを入力", "Type a command"),
    ("goto_placeholder", "フォルダー名またはパスを入力", "Type a folder name or path"),
    ("search_placeholder", "ファイル名で検索して Enter", "Search file names, then Enter"),
    ("search_in", "検索対象", "Search in"),
    ("search_running", "検索中…", "Searching…"),
    ("search_done", "件見つかりました", "results"),
    ("search_limit", "（上限に達しました）", "(limit reached)"),
    ("no_favorites", "お気に入りはまだありません。タブを右クリックして追加できます。", "No favorites yet. Right-click a tab to add one."),
    ("hidden_shown", "隠しファイル: 表示", "Hidden: shown"),
    ("hidden_hidden", "隠しファイル: 非表示", "Hidden: hidden"),
    ("preview_none", "ファイルを選択するとプレビューを表示します。", "Select a file to preview it."),
    ("preview_binary", "このファイルはプレビューできません。", "This file cannot be previewed."),
    ("preview_truncated", "（先頭のみ表示）", "(showing the beginning only)"),
    ("preview_office_large", "50 MB を超えるため、プレビューしません。", "Files over 50 MB are not previewed."),
    ("preview_office_empty", "表示できるシートやスライドがありません。", "There are no visible sheets or slides."),
    ("preview_slide_hidden", "（非表示）", " (hidden)"),
    ("preview_folder_items", "個の項目", "items"),
    ("new_folder_name", "新しいフォルダー", "New folder"),
    ("new_file_name", "新しいテキスト ドキュメント", "New Text Document"),
    ("go_to", "移動", "Go to"),
    ("recent", "最近", "Recent"),
    ("not_found", "フォルダーが見つかりません", "Folder not found"),
    ("rename_failed", "名前を変更できませんでした", "Could not rename"),
    ("into_itself", "自分自身の中には入れられません", "Cannot place a folder inside itself"),
    ("name_taken", "同じ名前のものがあります", "The name is already in use"),
    ("too_long_to_recycle", "パスが長すぎてごみ箱に入れられません（完全に削除は Shift+Delete）", "The path is too long for the Recycle Bin (use Shift+Delete)"),
    ("delete_forever", "選択した項目を完全に削除しますか？元には戻せません。", "Permanently delete the selected items? This cannot be undone."),
    ("link_not_copied", "リンクはコピーできません", "Cannot copy a link"),
    ("undo_taken", "元の場所に同じ名前のものがあります", "The original name is already in use"),
    ("undo_done", "元に戻しました", "Undone"),
    ("undo_none", "元に戻す操作がありません", "Nothing to undo"),
    ("open_many", "{} 個のファイルを開きますか？", "Open {} files?"),
    ("open_many_yes", "開く", "Open"),
    ("cancel", "キャンセル", "Cancel"),
    ("folder_gone", "フォルダが見つからないためタブを閉じました", "Closed a tab whose folder no longer exists"),
    ("cmd_undo", "元に戻す", "Undo"),
    ("op_failed", "操作に失敗しました", "Operation failed"),
    ("copied_paths", "パスをコピーしました", "Copied path"),
    ("copied", "コピーしました", "Copied"),
    ("cut_done", "切り取りました", "Cut"),
    ("added_favorite", "お気に入りに追加しました", "Added to favorites"),
    ("settings_opened", "settings.json を開きました（変更は次回起動時に反映）", "Opened settings.json (changes apply on next start)"),
    // メニュー
    ("menu_close", "閉じる", "Close"),
    ("menu_close_others", "他を閉じる", "Close Others"),
    ("menu_close_right", "右側を閉じる", "Close to the Right"),
    ("menu_copy_path", "パスをコピー", "Copy Path"),
    ("menu_add_favorite", "お気に入りに追加", "Add to Favorites"),
    ("menu_remove", "削除", "Remove"),
    ("menu_move_up", "上へ", "Move Up"),
    ("menu_move_down", "下へ", "Move Down"),
    ("menu_split_right", "右に複製", "Duplicate to the Right"),
    ("menu_open", "開く", "Open"),
    ("menu_open_new_tab", "新しいタブで開く", "Open in New Tab"),
    ("menu_office_peek", "Office Peek で開く", "Open in Office Peek"),
    ("pick_office_peek", "office-peek.exe を選んでください", "Select office-peek.exe"),
    ("menu_open_right", "右側に開く", "Open to the Right"),
    ("menu_more", "その他のオプション（Windows のメニュー）", "More Options (Windows Menu)"),
    ("menu_sort_name", "名前で並べ替え", "Sort by Name"),
    ("menu_sort_modified", "更新日時で並べ替え", "Sort by Date Modified"),
    ("menu_sort_kind", "種類で並べ替え", "Sort by Type"),
    ("menu_sort_size", "サイズで並べ替え", "Sort by Size"),
    ("menu_show_details", "更新日時・種類・サイズを表示", "Show Date, Type and Size"),
    ("menu_show_hidden", "隠しファイルを表示", "Show Hidden Files"),
    // コマンド名
    ("cmd_palette", "コマンド パレット", "Command Palette"),
    ("cmd_goto", "フォルダーへ移動", "Go to Folder"),
    ("cmd_toggle_sidebar", "サイドバーの表示切替", "Toggle Sidebar"),
    ("cmd_show_explorer", "エクスプローラーを表示", "Show Explorer"),
    ("cmd_show_favorites", "お気に入りを表示", "Show Favorites"),
    ("cmd_show_search", "検索を表示", "Show Search"),
    ("cmd_toggle_theme", "ダーク テーマの切り替え", "Toggle Dark Theme"),
    ("menu_dark_theme", "ダーク テーマ", "Dark Theme"),
    ("menu_preview_panel", "プレビュー パネル", "Preview Panel"),
    ("cmd_toggle_preview", "プレビューパネルの表示切替", "Toggle Preview Panel"),
    ("cmd_open_settings", "設定ファイルを開く", "Open Settings File"),
    ("cmd_new_window", "新しいウィンドウ", "New Window"),
    ("cmd_quit", "終了", "Quit"),
    ("cmd_new_tab", "新しいタブ", "New Tab"),
    ("cmd_close_tab", "タブを閉じる", "Close Tab"),
    ("cmd_reopen_tab", "閉じたタブを開き直す", "Reopen Closed Tab"),
    ("cmd_next_tab", "次のタブ", "Next Tab"),
    ("cmd_prev_tab", "前のタブ", "Previous Tab"),
    ("cmd_split_right", "エディター グループを右に分割", "Split Group Right"),
    ("cmd_split_down", "エディター グループを下に分割", "Split Group Down"),
    ("cmd_back", "戻る", "Go Back"),
    ("cmd_forward", "進む", "Go Forward"),
    ("cmd_up", "親フォルダーへ", "Go Up"),
    ("cmd_edit_path", "パスを入力", "Edit Path"),
    ("cmd_refresh", "再読み込み", "Refresh"),
    ("cmd_filter", "フィルター", "Filter"),
    ("cmd_toggle_details", "更新日時・種類・サイズの表示切替", "Toggle Date, Type and Size"),
    ("cmd_toggle_hidden", "隠しファイルの表示切替", "Toggle Hidden Files"),
    ("cmd_copy", "コピー", "Copy"),
    ("cmd_cut", "切り取り", "Cut"),
    ("cmd_paste", "貼り付け", "Paste"),
    ("cmd_delete", "削除（ごみ箱へ）", "Delete (to Recycle Bin)"),
    ("cmd_delete_permanent", "完全に削除", "Delete Permanently"),
    ("cmd_rename", "名前の変更", "Rename"),
    ("cmd_new_folder", "新しいフォルダー", "New Folder"),
    ("cmd_new_file", "新しいテキスト ファイル", "New Text File"),
    ("cmd_copy_path", "パスをコピー", "Copy Path"),
    ("cmd_properties", "プロパティ", "Properties"),
    ("cmd_terminal", "ターミナルで開く", "Open in Terminal"),
    ("cmd_open_explorer", "Windows エクスプローラーで開く", "Open in Windows Explorer"),
    ("cmd_select_all", "すべて選択", "Select All"),
    ("cmd_add_favorite", "現在のフォルダーをお気に入りに追加", "Add Current Folder to Favorites"),
    ("cmd_open_new_tab", "選択したフォルダーを新しいタブで開く", "Open Selected Folder in New Tab"),
    ("cmd_context_menu", "コンテキスト メニュー", "Context Menu"),
    ("cmd_focus_group", "グループへフォーカス", "Focus Group"),
];

fn table() -> &'static HashMap<&'static str, (&'static str, &'static str)> {
    static TABLE: OnceLock<HashMap<&'static str, (&'static str, &'static str)>> = OnceLock::new();
    TABLE.get_or_init(|| STRINGS.iter().map(|(k, ja, en)| (*k, (*ja, *en))).collect())
}

pub fn t(key: &str) -> &'static str {
    match table().get(key) {
        Some((ja, en)) => {
            if is_japanese() {
                ja
            } else {
                en
            }
        }
        None => "???",
    }
}

/// 英語の文言（コマンドパレットで日英どちらでも検索できるようにする）。
pub fn en(key: &str) -> &'static str {
    table().get(key).map(|(_, en)| *en).unwrap_or("")
}
