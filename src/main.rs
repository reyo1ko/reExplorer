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
use futures::StreamExt;
use gpui_platform_windows::WindowsPlatform;

use settings::{OpenWindows, Session, Settings};
use workspace::Workspace;

pub const APP_NAME: &str = "reExplorer";

pub fn open_main_window(session: Session, cx: &mut App) {
    let bounds = match session.window {
        Some([x, y, w, h]) if w >= 400. && h >= 300. => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        _ => {
            // 今あるウィンドウにぴったり重なると、開いたことが分からない。
            let shift = px(28. * (cx.windows().len() % 8) as f32);
            let b = Bounds::centered(None, size(px(1200.), px(760.)), cx);
            Bounds::new(b.origin + point(shift, shift), b.size)
        }
    };
    let options = WindowOptions {
        window_bounds: Some(if session.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }),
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
                return view.update(cx, |ws, cx| ws.should_close(window, cx));
            }
            true
        });
        view
    })
    .detach();
}

fn main() {
    // すでに動いていれば、そちらに新しいウィンドウを開いてもらう。別々に動くと、前回の続きの記録を互いに上書きしてしまう。
    let mut calls = match shell::claim_instance(&settings::config_dir()) {
        shell::Instance::First(calls) => Some(calls),
        shell::Instance::Handed => return,
        shell::Instance::Alone => None,
    };
    let settings = Settings::load();
    i18n::set_language(&settings.language);
    theme::apply(&settings.theme);
    shell::ensure_com();

    let platform = WindowsPlatform::new(false).expect("画面の初期化に失敗しました");
    Application::with_platform(Rc::new(platform)).with_assets(icons::Assets).run(move |cx: &mut App| {
        text_input::bind_keys(cx);
        actions::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        // 前回の続きから始めないときも、最近開いた場所と窓の位置は引き継ぐ。
        for mut session in Session::load_all() {
            if !settings.restore_session {
                session.groups.clear();
            }
            open_main_window(session, cx);
            if !settings.restore_session {
                break;
            }
        }
        cx.activate(true);
        if let Some(mut calls) = calls.take() {
            cx.spawn(async move |cx| {
                while let Some(opened) = calls.next().await {
                    cx.update(|cx| {
                        let recent = cx.default_global::<OpenWindows>().recent();
                        open_main_window(Session { recent, ..Default::default() }, cx);
                        cx.activate(true);
                    });
                    opened.done();
                }
            })
            .detach();
        }
    });
}
