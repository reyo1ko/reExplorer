// リリースビルドではコンソールウィンドウを出さない。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// exe 名（= クレート名）を reExplorer にするため。
#![allow(non_snake_case)]

mod actions;
mod fileop;
mod fs;
mod i18n;
mod icons;
mod menu;
mod palette;
mod office;
mod preview;
mod settings;
mod shell;
mod sidebar;
mod tab;
mod text_input;
mod theme;
mod ui;
#[cfg(test)]
mod ui_tests;
mod workspace;

use std::rc::Rc;

use gpui::{App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};
use gpui_platform_windows::WindowsPlatform;

use settings::{Session, Settings};
use workspace::Workspace;

pub const APP_NAME: &str = "reExplorer";

pub fn open_main_window(restore: bool, cx: &mut App) {
    let session = if restore { Session::load() } else { Session::default() };
    let bounds = match session.window {
        Some([x, y, w, h]) if w >= 400. && h >= 300. => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        _ => Bounds::centered(None, size(px(1200.), px(760.)), cx),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some(APP_NAME.into()), ..Default::default() }),
        window_min_size: Some(size(px(480.), px(320.))),
        app_id: Some(APP_NAME.into()),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        shell::sync_title_bar(window);
        // OS の明暗が切り替わると、gpui はこの通知の後でタイトルバーを変える。
        // その処理が済んでから設定し直すため、別のタスクに回す。
        window
            .observe_window_appearance(|window, cx| {
                window
                    .spawn(cx, async move |cx| {
                        let _ = cx.update(|window, _| shell::sync_title_bar(window));
                    })
                    .detach();
            })
            .detach();
        let view = cx.new(|cx| Workspace::new(session, window, cx));
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |ws, _| ws.save_session(window));
            }
            true
        });
        view
    })
    .detach();
}

fn main() {
    let settings = Settings::load();
    i18n::set_language(&settings.language);
    theme::apply(&settings.theme);
    shell::ensure_com();

    let platform = WindowsPlatform::new(false).expect("画面の初期化に失敗しました");
    Application::with_platform(Rc::new(platform)).with_assets(icons::Assets).run(|cx: &mut App| {
        text_input::bind_keys(cx);
        actions::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        open_main_window(true, cx);
        cx.activate(true);
    });
}
