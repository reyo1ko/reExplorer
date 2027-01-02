//! 配色（VS Code の Dark Modern / Light Modern に近いもの）。

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Hsla, rgb};

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Hsla,
    pub sidebar_bg: Hsla,
    pub activity_bg: Hsla,
    pub activity_fg: Hsla,
    pub activity_active: Hsla,
    pub tab_bar_bg: Hsla,
    pub tab_active_bg: Hsla,
    /// タブどうしの境界と、分割した画面の縁。
    pub tab_border: Hsla,
    /// 分割した画面の間の帯。
    pub split_gap: Hsla,
    /// 1 つのタブの中で連なる列の境界。分割の境界と見分けられるよう、細く薄くする。
    pub column_border: Hsla,
    pub tab_inactive_fg: Hsla,
    pub status_bg: Hsla,
    pub status_fg: Hsla,
    pub fg: Hsla,
    pub fg_muted: Hsla,
    pub border: Hsla,
    pub hover: Hsla,
    pub selection: Hsla,
    pub selection_inactive: Hsla,
    pub accent: Hsla,
    pub input_bg: Hsla,
    pub input_border: Hsla,
    pub menu_bg: Hsla,
    pub error: Hsla,
    pub folder: Hsla,
    pub icon_text: Hsla,
    pub icon_code: Hsla,
    pub icon_image: Hsla,
    pub icon_archive: Hsla,
    pub icon_media: Hsla,
    pub icon_exe: Hsla,
    pub star: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn dark() -> Theme {
    Theme {
        bg: c(0x1f1f1f),
        sidebar_bg: c(0x181818),
        activity_bg: c(0x181818),
        activity_fg: c(0x868686),
        activity_active: c(0xd7d7d7),
        tab_bar_bg: c(0x181818),
        tab_active_bg: c(0x1f1f1f),
        tab_border: c(0x3c3c3c),
        split_gap: c(0x0c0c0c),
        column_border: c(0x303030),
        tab_inactive_fg: c(0x9d9d9d),
        status_bg: c(0x181818),
        status_fg: c(0xcccccc),
        fg: c(0xcccccc),
        fg_muted: c(0x8b8b8b),
        border: c(0x2b2b2b),
        hover: c(0x2a2d2e),
        selection: c(0x04395e),
        selection_inactive: c(0x37373d),
        accent: c(0x0078d4),
        input_bg: c(0x313131),
        input_border: c(0x3c3c3c),
        menu_bg: c(0x252526),
        error: c(0xf14c4c),
        folder: c(0xdcb67a),
        icon_text: c(0x9cdcfe),
        icon_code: c(0x4fc1ff),
        icon_image: c(0xc586c0),
        icon_archive: c(0xce9178),
        icon_media: c(0xf48771),
        icon_exe: c(0x89d185),
        star: c(0xe2c08d),
    }
}

fn light() -> Theme {
    Theme {
        bg: c(0xffffff),
        sidebar_bg: c(0xf8f8f8),
        activity_bg: c(0xf8f8f8),
        activity_fg: c(0x616161),
        activity_active: c(0x1f1f1f),
        tab_bar_bg: c(0xececec),
        tab_active_bg: c(0xffffff),
        tab_border: c(0xb8b8b8),
        split_gap: c(0xdadada),
        column_border: c(0xdedede),
        tab_inactive_fg: c(0x616161),
        status_bg: c(0xf8f8f8),
        status_fg: c(0x3b3b3b),
        fg: c(0x3b3b3b),
        fg_muted: c(0x767676),
        border: c(0xe5e5e5),
        hover: c(0xf2f2f2),
        selection: c(0xcce4f7),
        selection_inactive: c(0xe4e6f1),
        accent: c(0x005fb8),
        input_bg: c(0xffffff),
        input_border: c(0xcecece),
        menu_bg: c(0xffffff),
        error: c(0xe51400),
        folder: c(0xc09553),
        icon_text: c(0x0070c1),
        icon_code: c(0x007acc),
        icon_image: c(0xaf00db),
        icon_archive: c(0xa31515),
        icon_media: c(0xd16969),
        icon_exe: c(0x388a34),
        star: c(0xbf8803),
    }
}

static LIGHT: LazyLock<Theme> = LazyLock::new(light);
static DARK: LazyLock<Theme> = LazyLock::new(dark);
static IS_DARK: AtomicBool = AtomicBool::new(false);

/// 設定の値（"light" / "dark" / "system"）に合わせて配色を選ぶ。起動後に呼んでもよい。
pub fn apply(setting: &str) {
    let dark_mode = match setting {
        "dark" => true,
        "system" => crate::shell::system_prefers_dark(),
        _ => false,
    };
    IS_DARK.store(dark_mode, Ordering::Relaxed);
}

/// 暗い配色を使っているか。
pub fn is_dark() -> bool {
    IS_DARK.load(Ordering::Relaxed)
}

pub fn theme() -> &'static Theme {
    if is_dark() { &DARK } else { &LIGHT }
}
