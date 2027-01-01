//! 画面を組み立てて、キーやドロップを送って確かめる。ファイルは一時フォルダの本物を使う。

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Entity, ExternalPaths, FileDropEvent, TestAppContext, VisualTestContext, point};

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
