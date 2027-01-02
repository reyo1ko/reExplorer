//! 画面を組み立てて、キーやドロップを送って確かめる。ファイルは一時フォルダの本物を使う。

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    Entity, ExternalPaths, FileDropEvent, Modifiers, MouseButton, NavigationDirection, TestAppContext, VisualTestContext, point, px,
};

use crate::fs::{TestDir, test_dir};
use crate::settings::{Session, SessionGroup};
use crate::workspace::Workspace;

/// `folders` をそれぞれ 1 つのタブで開いた画面。
fn open<'a>(cx: &'a mut TestAppContext, folders: &[PathBuf]) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    // ファイル操作は専用のスレッドで動くので、終わるのを待てるようにする。
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::text_input::bind_keys(cx);
        crate::actions::bind_keys(cx);
    });
    let group = SessionGroup { tabs: folders.to_vec(), columns: folders.to_vec(), ..Default::default() };
    let session = Session { groups: vec![group], ..Default::default() };
    let (view, cx) = cx.add_window_view(|window, cx| Workspace::new(session, window, cx));
    cx.run_until_parked();
    (view, cx)
}

/// `done` になるまで待つ。5 秒たっても変わらなければ失敗。
fn wait(cx: &mut VisualTestContext, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..500 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what}");
}

fn names(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |ws, _| ws.tab().entries.iter().map(|e| e.name.clone()).collect())
}

fn select(view: &Entity<Workspace>, path: &Path, cx: &mut VisualTestContext) {
    view.update_in(cx, |ws, _, cx| {
        ws.tab_mut().select_path(path);
        cx.notify();
    });
}

fn folder(name: &str) -> TestDir {
    let d = test_dir(name);
    std::fs::create_dir(d.join("sub")).unwrap();
    std::fs::write(d.join("a.txt"), "a").unwrap();
    d
}

#[gpui::test]
fn recycle_then_ctrl_z(cx: &mut TestAppContext) {
    let d = folder("ui-undo");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    assert_eq!(names(&view, cx).len(), 2);
    select(&view, &d.join("a.txt"), cx);
    cx.simulate_keystrokes("delete");
    wait(cx, "ごみ箱に入らない", |cx| names(&view, cx) == ["sub"]);
    cx.simulate_keystrokes("ctrl-z");
    wait(cx, "元に戻らない", |cx| names(&view, cx).len() == 2);
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "a");
    // 履歴が尽きた後に押しても、何も起きない。
    cx.simulate_keystrokes("ctrl-z");
    cx.run_until_parked();
    assert!(d.join("a.txt").exists());
}

#[gpui::test]
fn new_folder_starts_renaming_and_undoes(cx: &mut TestAppContext) {
    let d = folder("ui-new");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-shift-n");
    wait(cx, "名前の変更が始まらない", |cx| view.read_with(cx, |ws, _| ws.rename.is_some()));
    cx.simulate_input("新しい名前");
    cx.simulate_keystrokes("enter");
    wait(cx, "名前が変わらない", |cx| names(&view, cx).contains(&"新しい名前".to_string()));
    // 名前の変更、作成の順に取り消す。
    cx.simulate_keystrokes("ctrl-z");
    wait(cx, "名前が戻らない", |cx| !names(&view, cx).contains(&"新しい名前".to_string()));
    assert_eq!(std::fs::read_dir(&*d).unwrap().count(), 3);
    wait(cx, "取り消しが終わらない", |cx| {
        cx.simulate_keystrokes("ctrl-z");
        std::fs::read_dir(&*d).unwrap().count() == 2
    });
}

#[gpui::test]
fn files_dropped_on_a_column_move_there(cx: &mut TestAppContext) {
    let (d, other) = (folder("ui-drop"), test_dir("ui-drop-from"));
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    let size = view.update_in(cx, |_, window, _| window.viewport_size());
    // 列の中の空いた所と、列の右の空白。
    for (name, x) in [("列の中.txt", 0.3), ("右の空白.txt", 0.7)] {
        std::fs::write(other.join(name), "x").unwrap();
        let position = point(size.width * x, size.height * 0.7);
        let paths = ExternalPaths([other.join(name)].into_iter().collect());
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        cx.simulate_event(FileDropEvent::Pending { position });
        cx.simulate_event(FileDropEvent::Submit { position });
        wait(cx, name, |cx| names(&view, cx).contains(&name.to_string()));
        assert!(!other.join(name).exists());
    }
}

#[gpui::test]
fn changes_made_elsewhere_show_up(cx: &mut TestAppContext) {
    let d = folder("ui-poll");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    std::fs::write(d.join("b.txt"), "b").unwrap();
    wait(cx, "自動で更新されない", |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        names(&view, cx).contains(&"b.txt".to_string())
    });
}

#[gpui::test]
fn only_missing_folders_are_closed_on_restore(cx: &mut TestAppContext) {
    let d = folder("ui-restore");
    let (view, cx) = open(cx, &[d.join("ない"), d.to_path_buf(), d.join("sub")]);
    let tabs = view.read_with(cx, |ws, _| ws.groups[0].tabs.len());
    assert_eq!(tabs, 2);
    assert_eq!(view.read_with(cx, |ws, _| ws.tab().path.clone()), d.to_path_buf());
}

#[gpui::test]
fn opening_many_files_asks_first(cx: &mut TestAppContext) {
    let d = folder("ui-many");
    for i in 0..11 {
        // 万一開いても何も起きないよう、関連付けのない拡張子にする。
        std::fs::write(d.join(format!("{i}.reexplorer-test")), "").unwrap();
    }
    std::fs::remove_file(d.join("a.txt")).unwrap();
    std::fs::remove_dir(d.join("sub")).unwrap();
    let (_view, cx) = open(cx, &[d.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-a enter");
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer(crate::i18n::t("cancel"));
    cx.run_until_parked();
}

/// 選択中の項目の名前を変える。
fn rename(view: &Entity<Workspace>, to: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    view.update_in(cx, |ws, _, cx| ws.rename_input.update(cx, |i, cx| i.set_text(to.to_string(), None, cx)));
    cx.simulate_keystrokes("enter");
}

fn selected(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |ws, _| ws.tab().selected_entries().iter().map(|e| e.name.clone()).collect())
}

fn toast(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |ws, _| ws.toast.clone().map(|t| t.0).unwrap_or_default())
}

#[gpui::test]
fn deleting_selects_the_next_item(cx: &mut TestAppContext) {
    let d = test_dir("ui-next");
    for n in 1..=4 {
        std::fs::write(d.join(format!("{n}.txt")), "x").unwrap();
    }
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    select(&view, &d.join("3.txt"), cx);
    // ごみ箱に試験用のファイルを残さない。
    view.update(cx, |ws, _| ws.settings.confirm_permanent_delete = false);
    for next in ["4.txt", "2.txt"] {
        cx.simulate_keystrokes("shift-delete");
        wait(cx, "隣が選ばれない", |cx| selected(&view, cx) == [next]);
    }
    // ほかのアプリが消したときは、位置だけを保ち、選びはしない。
    std::fs::remove_file(d.join("2.txt")).unwrap();
    cx.simulate_keystrokes("f5");
    wait(cx, "更新されない", |cx| names(&view, cx) == ["1.txt"]);
    assert!(selected(&view, cx).is_empty());
    cx.simulate_keystrokes("f2");
    assert!(view.read_with(cx, |ws, _| ws.rename.is_none()), "選んでいない項目の名前を変えようとした");
}

#[gpui::test]
fn renaming_never_moves_the_file(cx: &mut TestAppContext) {
    let d = folder("ui-rename");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    select(&view, &d.join("a.txt"), cx);
    rename(&view, "sub\\b.txt", cx);
    cx.run_until_parked();
    assert_eq!(toast(&view, cx), crate::i18n::t("bad_name"));
    assert!(view.read_with(cx, |ws, _| ws.rename.is_some()), "入力が消えた");
    assert!(d.join("a.txt").exists() && !d.join("sub/b.txt").exists());
    // そのまま直して確定できる。
    view.update_in(cx, |ws, _, cx| ws.rename_input.update(cx, |i, cx| i.set_text("b.txt".to_string(), None, cx)));
    cx.simulate_keystrokes("enter");
    wait(cx, "名前が変わらない", |cx| names(&view, cx).contains(&"b.txt".to_string()));
}

#[gpui::test]
fn undo_skips_what_is_gone(cx: &mut TestAppContext) {
    let d = folder("ui-undo-gone");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    for (from, to) in [("a.txt", "b.txt"), ("sub", "sub2")] {
        select(&view, &d.join(from), cx);
        rename(&view, to, cx);
        wait(cx, to, |cx| names(&view, cx).contains(&to.to_string()));
    }
    std::fs::remove_dir(d.join("sub2")).unwrap();
    cx.simulate_keystrokes("ctrl-z");
    wait(cx, "知らせが出ない", |cx| toast(&view, cx).contains(crate::i18n::t("undo_gone")));
    cx.simulate_keystrokes("ctrl-z");
    wait(cx, "前の操作が戻らない", |_| d.join("a.txt").exists());
}

#[gpui::test]
fn undo_gives_up_after_failing_twice(cx: &mut TestAppContext) {
    let d = folder("ui-undo-twice");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    select(&view, &d.join("a.txt"), cx);
    rename(&view, "b.txt", cx);
    wait(cx, "名前が変わらない", |cx| names(&view, cx).contains(&"b.txt".to_string()));
    std::fs::write(d.join("a.txt"), "new").unwrap();
    for left in [1, 0] {
        view.update(cx, |ws, _| ws.toast = None);
        cx.simulate_keystrokes("ctrl-z");
        wait(cx, "知らせが出ない", |cx| !toast(&view, cx).is_empty());
        assert_eq!(view.read_with(cx, |ws, _| ws.undo_stack.len()), left);
    }
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "new");
}

#[gpui::test]
fn sort_order_is_kept(cx: &mut TestAppContext) {
    use crate::fs::SortKey;
    let d = folder("ui-sort");
    let (view, cx) = open(cx, &[d.join("sub")]);
    view.update_in(cx, |ws, window, cx| {
        ws.set_sort(0, SortKey::Modified, cx);
        ws.navigate(d.to_path_buf(), window, cx);
        assert_eq!(ws.tab().sort, SortKey::Modified);
        ws.open_in_new_tab(d.join("sub"), true, window, cx);
        assert_eq!((ws.tab().sort, ws.tab().ascending), (SortKey::Modified, false));
        ws.set_sort(0, SortKey::Name, cx);
    });
}

#[gpui::test]
fn search_results_from_the_keyboard(cx: &mut TestAppContext) {
    let d = folder("ui-search");
    std::fs::write(d.join("sub/探す1.txt"), "x").unwrap();
    std::fs::write(d.join("sub/探す2.txt"), "x").unwrap();
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    let search = |word: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("ctrl-shift-f");
        view.update_in(cx, |ws, _, cx| ws.search.input.update(cx, |i, cx| i.set_text(word.to_string(), None, cx)));
        cx.simulate_keystrokes("enter");
        wait(cx, "検索が終わらない", |cx| {
            cx.executor().advance_clock(Duration::from_millis(150));
            view.read_with(cx, |ws, _| !ws.search.running)
        });
    };
    search("ないもの", cx);
    assert!(view.read_with(cx, |ws, _| ws.search.finished && ws.search.results.is_empty()));
    search("探す", cx);
    assert_eq!(view.read_with(cx, |ws, _| ws.search.results.len()), 2);
    for n in ["探す1.txt", "探す2.txt"] {
        cx.simulate_keystrokes("down enter");
        wait(cx, "選ばれない", |cx| selected(&view, cx) == [n]);
        // 結果を見て回っても、タブは増え続けない。
        assert_eq!(view.read_with(cx, |ws, _| ws.groups[0].tabs.len()), 2);
        view.update_in(cx, |ws, window, cx| {
            let handle = gpui::Focusable::focus_handle(ws.search.input.read(cx), cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
fn mouse_side_buttons_go_back_and_forward(cx: &mut TestAppContext) {
    let d = folder("ui-side");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    let other = d.join("sub");
    view.update_in(cx, |ws, window, cx| ws.open_in_preview_tab(other.clone(), window, cx));
    view.update_in(cx, |ws, window, cx| ws.navigate(d.to_path_buf(), window, cx));
    cx.run_until_parked();
    let size = view.update_in(cx, |_, window, _| window.viewport_size());
    let at = point(size.width * 0.6, size.height * 0.6);
    for (direction, path) in [(NavigationDirection::Back, other.as_path()), (NavigationDirection::Forward, &*d)] {
        cx.simulate_mouse_down(at, MouseButton::Navigate(direction), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |ws, _| ws.tab().path.clone()), path);
    }
}

#[gpui::test]
fn dragging_says_what_will_happen(cx: &mut TestAppContext) {
    let (d, other) = (folder("ui-hint"), test_dir("ui-hint-from"));
    std::fs::write(other.join("x.txt"), "x").unwrap();
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    let size = view.update_in(cx, |_, window, _| window.viewport_size());
    let over = |position, file: &Path, cx: &mut VisualTestContext| {
        let paths = ExternalPaths([file.to_path_buf()].into_iter().collect());
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        cx.simulate_event(FileDropEvent::Pending { position });
        let hint = view.read_with(cx, |ws, _| ws.drop_hint.clone().map(|h| h.1));
        cx.simulate_event(FileDropEvent::Exited);
        hint
    };
    let list = point(size.width * 0.4, size.height * 0.7);
    let name = crate::fs::display_name(&d);
    assert_eq!(over(list, &other.join("x.txt"), cx), Some(crate::i18n::t("drop_move").replace("{}", &name)));
    // 元のフォルダの上では、何も起きない。落とせない場所では出さない。
    assert_eq!(over(list, &d.join("a.txt"), cx), None);
    assert_eq!(over(point(px(5.), size.height * 0.5), &other.join("x.txt"), cx), None);
}

#[gpui::test]
fn open_tree_folders_follow_changes(cx: &mut TestAppContext) {
    let d = folder("ui-tree");
    let (view, cx) = open(cx, &[d.join("sub")]);
    // 今のフォルダまでは自動で開く。一時フォルダは隠しフォルダの中にある。
    view.update_in(cx, |ws, window, cx| ws.toggle_hidden(&crate::actions::ToggleHidden, window, cx));
    let kids = |cx: &mut VisualTestContext| {
        view.read_with(cx, |ws, _| ws.tree.children.get(&*d).map_or(0, |k| k.len()))
    };
    wait(cx, "ツリーが読まれない", |cx| kids(cx) == 1);
    std::fs::create_dir(d.join("new")).unwrap();
    wait(cx, "ツリーに出ない", |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        kids(cx) == 2
    });
}

#[gpui::test]
fn cloud_only_files_are_not_read(cx: &mut TestAppContext) {
    use crate::preview::PreviewContent;
    let d = folder("ui-cloud");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    view.update_in(cx, |ws, _, cx| {
        ws.settings.preview_visible = true;
        ws.tab_mut().entries.iter_mut().for_each(|e| e.cloud = !e.is_dir);
        ws.tab_mut().select_path(&d.join("a.txt"));
        ws.after_selection(cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |ws, _| matches!(ws.preview.content, PreviewContent::Cloud)));
}

#[gpui::test]
fn palette_keeps_the_selected_command_in_view(cx: &mut TestAppContext) {
    let d = folder("ui-palette");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-shift-p");
    let in_view = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        // スクロールは次の描画で行われる。
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        view.read_with(cx, |ws, _| {
            let p = ws.palette.as_ref().unwrap();
            let (list, row) = (p.scroll.bounds(), p.scroll.bounds_for_item(p.selected).unwrap());
            let (top, bottom) = (row.top() + p.scroll.offset().y, row.bottom() + p.scroll.offset().y);
            (p.selected, top >= list.top() - px(1.) && bottom <= list.bottom() + px(1.))
        })
    };
    for _ in 0..30 {
        cx.simulate_keystrokes("down");
    }
    assert_eq!(in_view(cx), (30, true));
    for _ in 0..30 {
        cx.simulate_keystrokes("up");
    }
    assert_eq!(in_view(cx), (0, true));
}

#[gpui::test]
fn list_keys_do_nothing_while_typing(cx: &mut TestAppContext) {
    let d = folder("ui-typing");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    view.update(cx, |ws, _| ws.settings.confirm_permanent_delete = false);
    // 取り消せる操作を 1 つ作っておく。
    select(&view, &d.join("a.txt"), cx);
    rename(&view, "b.txt", cx);
    wait(cx, "名前が変わらない", |cx| names(&view, cx).contains(&"b.txt".to_string()));
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    cx.simulate_input("新");
    cx.simulate_keystrokes("shift-delete up down ctrl-z");
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(d.join("b.txt").exists(), "入力中に、ファイルの操作が効いた");
    assert_eq!(selected(&view, cx), ["b.txt"]);
    // Ctrl+Z は文字を戻す。
    assert_eq!(view.read_with(cx, |ws, cx| ws.rename_input.read(cx).text()), "b.txt");
    cx.simulate_keystrokes("escape");
    // 絞り込みの間も消さない。↑↓ は選択を動かす。
    cx.simulate_keystrokes("ctrl-f up");
    assert_eq!(selected(&view, cx), ["sub"]);
    cx.simulate_keystrokes("down shift-delete");
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    assert!(d.join("b.txt").exists());
    assert_eq!(selected(&view, cx), ["b.txt"]);
}

#[gpui::test]
fn renaming_ends_when_the_item_is_gone(cx: &mut TestAppContext) {
    let d = folder("ui-rename-gone");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    select(&view, &d.join("a.txt"), cx);
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    std::fs::remove_file(d.join("a.txt")).unwrap();
    cx.simulate_keystrokes("f5");
    wait(cx, "名前の変更が終わらない", |cx| view.read_with(cx, |ws, _| ws.rename.is_none()));
    cx.run_until_parked();
    // キー操作が、そのまま一覧に効く。
    cx.simulate_keystrokes("home");
    assert_eq!(selected(&view, cx), ["sub"]);
}

#[gpui::test]
fn clicking_another_input_finishes_renaming(cx: &mut TestAppContext) {
    let d = folder("ui-rename-blur");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-shift-f");
    view.update_in(cx, |ws, window, cx| ws.focus_list(window, cx));
    select(&view, &d.join("a.txt"), cx);
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    view.update_in(cx, |ws, window, cx| {
        let handle = gpui::Focusable::focus_handle(ws.search.input.read(cx), cx);
        window.focus(&handle, cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |ws, _| ws.rename.is_none()));
    cx.simulate_input("x");
    assert_eq!(view.read_with(cx, |ws, cx| ws.search.input.read(cx).text()), "x");
}

#[gpui::test]
fn closing_waits_for_file_operations(cx: &mut TestAppContext) {
    use crate::workspace::Leave;
    let d = folder("ui-leave");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    let close = |cx: &mut VisualTestContext| view.update_in(cx, |ws, window, cx| ws.should_close(window, cx));
    view.update(cx, |ws, _| ws.busy = 1);
    assert!(!close(cx));
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer(crate::i18n::t("cancel"));
    cx.run_until_parked();
    assert!(view.read_with(cx, |ws, _| ws.leaving.is_none()));
    assert!(!close(cx));
    cx.simulate_prompt_answer(crate::i18n::t("leave_wait"));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(view.read_with(cx, |ws, _| ws.leaving == Some(Leave::Window)));
    assert_eq!(cx.windows().len(), 1);
    view.update(cx, |ws, _| ws.busy = 0);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(cx.windows().is_empty(), "終わったのに閉じない");
}

#[gpui::test]
fn splits_go_where_they_say(cx: &mut TestAppContext) {
    let d = folder("ui-split");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    let cells = |cx: &mut VisualTestContext| view.read_with(cx, |ws, _| (ws.vertical_split, ws.cells()));
    // 右に分け、その右側を下に分け、さらに右に分ける。
    view.update_in(cx, |ws, window, cx| ws.split(false, window, cx));
    view.update_in(cx, |ws, window, cx| ws.split(true, window, cx));
    assert_eq!(cells(cx), (false, vec![0..1, 1..3]));
    assert_eq!(view.read_with(cx, |ws, _| ws.active_group), 2);
    view.update_in(cx, |ws, window, cx| ws.split(false, window, cx));
    assert_eq!(cells(cx), (false, vec![0..1, 1..3, 3..4]));
    cx.run_until_parked();
    // 区画の先頭を閉じても、残りは同じ場所にとどまる。
    view.update_in(cx, |ws, window, cx| ws.close_tab_at(1, 0, window, cx));
    assert_eq!(cells(cx), (false, vec![0..1, 1..2, 2..3]));
    cx.run_until_parked();
}

#[gpui::test]
fn several_folders_open_in_order(cx: &mut TestAppContext) {
    let d = test_dir("ui-several");
    for n in ["A", "B", "C"] {
        std::fs::create_dir(d.join(n)).unwrap();
    }
    for keys in ["ctrl-a enter", "ctrl-a ctrl-enter"] {
        let (view, cx) = open(&mut *cx, &[d.to_path_buf()]);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        let (tabs, active) = view.read_with(cx, |ws, _| {
            (ws.groups[0].tabs.iter().map(|c| c.tab().title()).collect::<Vec<_>>(), ws.groups[0].active)
        });
        assert_eq!((&tabs[1..], active), (&["A", "B", "C"].map(String::from)[..], 1), "{keys}");
    }
}

#[gpui::test]
fn rewritten_files_show_their_new_size(cx: &mut TestAppContext) {
    let d = folder("ui-rewrite");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    std::fs::write(d.join("a.txt"), "12345").unwrap();
    wait(cx, "サイズが変わらない", |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        view.read_with(cx, |ws, _| ws.tab().entries.iter().any(|e| e.size == 5))
    });
}

#[gpui::test]
fn search_scope_and_cancel(cx: &mut TestAppContext) {
    let d = folder("ui-scope");
    std::fs::write(d.join("sub/x.md"), "x").unwrap();
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.simulate_input("*.MD");
    cx.simulate_keystrokes("enter escape");
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    // 途中でやめたときは、最後まで探したことにしない。
    assert!(view.read_with(cx, |ws, _| ws.search.stopped && !ws.search.finished));
    cx.simulate_keystrokes("ctrl-shift-f enter");
    wait(cx, "見つからない", |cx| {
        cx.executor().advance_clock(Duration::from_millis(150));
        view.read_with(cx, |ws, _| ws.search.finished && ws.search.results.len() == 1)
    });
    // 結果のフォルダへ移ってから開き直しても、探した場所は変わらない。
    cx.simulate_keystrokes("down enter");
    wait(cx, "選ばれない", |cx| selected(&view, cx) == ["x.md"]);
    cx.simulate_keystrokes("ctrl-shift-f");
    assert_eq!(view.read_with(cx, |ws, _| ws.search.root.clone()), d.to_path_buf());
}

#[gpui::test]
fn tree_opens_down_to_the_current_folder(cx: &mut TestAppContext) {
    let d = folder("ui-follow");
    let (view, cx) = open(cx, &[d.join("sub")]);
    // 一時フォルダは隠しフォルダの中にある。
    view.update_in(cx, |ws, window, cx| ws.toggle_hidden(&crate::actions::ToggleHidden, window, cx));
    wait(cx, "ツリーが開かない", |cx| view.read_with(cx, |ws, _| ws.tree.children.contains_key(&*d)));
    // 手で閉じたら、移るまでは開き直さない。
    view.update(cx, |ws, cx| ws.toggle_tree_node(d.to_path_buf(), cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |ws, _| !ws.tree.expanded.contains(&*d)));
}

#[gpui::test]
fn repeated_letter_moves_to_the_next_item(cx: &mut TestAppContext) {
    let d = test_dir("ui-type");
    for n in ["a1", "a2", "ab"] {
        std::fs::write(d.join(n), "").unwrap();
    }
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    for name in ["a1", "a2", "ab", "a1"] {
        cx.simulate_keystrokes("a");
        assert_eq!(selected(&view, cx), [name]);
    }
}

#[gpui::test]
fn folder_preview_counts_everything_inside(cx: &mut TestAppContext) {
    use crate::preview::PreviewContent;
    let d = folder("ui-folder-preview");
    std::fs::create_dir(d.join("sub/deep")).unwrap();
    std::fs::write(d.join("sub/deep/x"), "123").unwrap();
    std::fs::write(d.join("sub/y"), "4").unwrap();
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    view.update_in(cx, |ws, _, cx| {
        ws.settings.preview_visible = true;
        ws.tab_mut().select_path(&d.join("sub"));
        ws.after_selection(cx);
    });
    wait(cx, "数え終わらない", |cx| {
        cx.executor().advance_clock(Duration::from_millis(300));
        view.read_with(cx, |ws, _| {
            matches!(ws.preview.content, PreviewContent::Folder { folders: 1, files: 1, total: Some((2, 4)) })
        })
    });
}

/// 列の中の、左から `x`、上から `y`（タブ列とパス欄を除く）の所を押して離す。
fn click_in_column(cx: &mut VisualTestContext, x: f32, y: f32) {
    cx.simulate_click(point(px(48. + 260. + x), px(35. + 36. + y)), Modifiers::default());
}

#[gpui::test]
fn clicking_inside_the_rename_box_keeps_renaming(cx: &mut TestAppContext) {
    let d = folder("ui-rename-click");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    select(&view, &d.join("sub"), cx);
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    click_in_column(cx, 60., 11.);
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(view.read_with(cx, |ws, _| ws.rename.is_some()), "文字の位置を押しただけで終わった");
}

#[gpui::test]
fn clicking_inside_the_filter_keeps_typing(cx: &mut TestAppContext) {
    let d = folder("ui-filter-click");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-f");
    cx.run_until_parked();
    cx.simulate_input("s");
    assert_eq!(view.read_with(cx, |ws, _| ws.tab().filter.clone()), "s", "打った文字が入らない");
    click_in_column(cx, 60., 16.);
    cx.run_until_parked();
    cx.simulate_keystrokes("end");
    cx.simulate_input("ub");
    assert_eq!(view.read_with(cx, |ws, _| ws.tab().filter.clone()), "sub");
}

#[gpui::test]
fn leaving_the_tab_finishes_renaming(cx: &mut TestAppContext) {
    let (d, other) = (folder("ui-rename-tab"), folder("ui-rename-tab2"));
    let (view, cx) = open(cx, &[d.to_path_buf(), other.to_path_buf()]);
    select(&view, &d.join("a.txt"), cx);
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    cx.simulate_input("b");
    cx.simulate_keystrokes("ctrl-tab");
    wait(cx, "名前が変わらない", |_| d.join("b.txt").exists());
    assert!(view.read_with(cx, |ws, _| ws.rename.is_none()));
}

#[gpui::test]
fn sorting_by_header_keeps_the_selection(cx: &mut TestAppContext) {
    let d = folder("ui-header");
    let (view, cx) = open(cx, &[d.to_path_buf()]);
    view.update_in(cx, |ws, window, cx| ws.toggle_details(&crate::actions::ToggleDetails, window, cx));
    select(&view, &d.join("a.txt"), cx);
    cx.run_until_parked();
    click_in_column(cx, 40., 12.);
    cx.run_until_parked();
    let (ascending, selected) = view.read_with(cx, |ws, _| (ws.tab().ascending, ws.tab().selected_paths()));
    assert!(!ascending, "見出しに当たっていない");
    assert_eq!(selected, [d.join("a.txt")]);
}

#[gpui::test]
fn a_new_folder_in_a_hidden_tab_does_not_take_the_keyboard(cx: &mut TestAppContext) {
    let (d, other) = (folder("ui-new-hidden"), folder("ui-new-hidden2"));
    let (view, cx) = open(cx, &[d.to_path_buf(), other.to_path_buf()]);
    view.update_in(cx, |ws, window, cx| {
        ws.new_folder(&crate::actions::NewFolder, window, cx);
        ws.activate_tab(0, 1, window, cx);
    });
    wait(cx, "フォルダーができない", |cx| {
        view.read_with(cx, |ws, _| ws.groups[0].tabs[0].tab().entries.len() == 3)
    });
    cx.simulate_keystrokes("down");
    assert!(view.read_with(cx, |ws, _| ws.rename.is_none() && !ws.tab().selected.is_empty()));
}

#[gpui::test]
fn unused_search_follows_the_current_folder(cx: &mut TestAppContext) {
    let (d, other) = (folder("ui-search-root"), folder("ui-search-root2"));
    let (view, cx) = open(cx, &[d.to_path_buf(), other.to_path_buf()]);
    cx.simulate_keystrokes("ctrl-shift-f");
    view.update_in(cx, |ws, window, cx| ws.activate_tab(0, 1, window, cx));
    cx.simulate_keystrokes("ctrl-shift-f");
    view.update_in(cx, |ws, window, cx| {
        ws.activate_tab(0, 0, window, cx);
        window.focus(&gpui::Focusable::focus_handle(ws.search.input.read(cx), cx), cx);
    });
    cx.simulate_input("a.txt");
    cx.simulate_keystrokes("enter");
    assert_eq!(view.read_with(cx, |ws, _| ws.search.root.clone()), d.to_path_buf());
}
