//! Workspace の描画：アクティビティバー、エディタグループ（タブ・ナビゲーション・一覧）、
//! ステータスバー。

use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, CursorStyle, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, SharedString, Svg,
    Window, div, prelude::*, px, relative, svg, uniform_list,
};

use crate::fs::{self, SortKey};
use crate::i18n::t;
use crate::icons;
use crate::text_input::TextInput;
use crate::theme::theme;
use crate::menu::MenuItem;
use crate::workspace::{MAX_GROUPS, Resize, ResizeKind, SidebarView, Workspace};

pub const ROW_H: f32 = 22.0;
const ACTIVITY_W: f32 = 48.0;

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg().path(icons::path(name)).size(px(size)).flex_none().text_color(color)
}

struct TooltipView(SharedString);

impl Render for TooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let th = theme();
        div()
            .px_2()
            .py_1()
            .bg(th.menu_bg)
            .border_1()
            .border_color(th.input_border)
            .rounded_sm()
            .text_size(px(12.))
            .text_color(th.fg)
            .child(self.0.clone())
    }
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| TooltipView(text.clone())).into()
}

pub fn input_box(input: Entity<TextInput>, large: bool) -> AnyElement {
    let th = theme();
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .h(px(if large { 30. } else { 26. }))
        .px_2()
        .bg(th.input_bg)
        .border_1()
        .border_color(th.input_border)
        .rounded_sm()
        .text_color(th.fg)
        .child(input)
        .into_any_element()
}

pub fn resize_handle(id: &'static str, kind: ResizeKind, horizontal: bool, cx: &mut Context<Workspace>) -> AnyElement {
    div()
        .id(id)
        .when(horizontal, |d| d.w(px(4.)).h_full().cursor(CursorStyle::ResizeLeftRight))
        .when(!horizontal, |d| d.h(px(4.)).w_full().cursor(CursorStyle::ResizeUpDown))
        .flex_none()
        .hover(|d| d.bg(theme().accent.opacity(0.6)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.begin_resize(kind, ev.position, horizontal);
            }),
        )
        .into_any_element()
}

pub fn icon_button(id: impl Into<SharedString>, name: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    let th = theme();
    div()
        .id(id.into())
        .size(px(24.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded_sm()
        .when(enabled, |d| d.hover(|d| d.bg(th.hover)).cursor_pointer())
        .child(icon(name, 16., if enabled { th.fg } else { th.fg_muted.opacity(0.5) }))
}

/// 名前以外の列のうち、表示するもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Columns {
    modified: bool,
    kind: bool,
    size: bool,
}

impl Columns {
    /// 一覧の幅に入る列を選ぶ。名前に `MIN_NAME_W` を残せないときは、種類、更新日時、サイズの順に隠す。
    fn for_width(width: f32) -> Self {
        let rest = width - MIN_NAME_W;
        Self {
            size: rest >= COL_SIZE_W,
            modified: rest >= COL_SIZE_W + COL_MODIFIED_W,
            kind: rest >= COL_SIZE_W + COL_MODIFIED_W + COL_KIND_W,
        }
    }
}

const MIN_NAME_W: f32 = 180.;
const COL_MODIFIED_W: f32 = 140.;
const COL_KIND_W: f32 = 130.;
const COL_SIZE_W: f32 = 90.;

impl Workspace {
    /// サイドバーとプレビューを除いた、一覧全体の幅。
    fn groups_width(&self, window: &Window) -> f32 {
        let mut w = f32::from(window.viewport_size().width) - ACTIVITY_W;
        if self.settings.sidebar_visible {
            w -= self.settings.sidebar_width;
        }
        if self.settings.preview_visible {
            w -= self.settings.preview_width;
        }
        w
    }

    fn group_width(&self, gi: usize, window: &Window) -> f32 {
        let mut w = self.groups_width(window);
        if !self.vertical_split {
            w *= self.groups[gi].weight / self.groups.iter().map(|g| g.weight).sum::<f32>();
        }
        w
    }

    // ------------------------------------------------------------------
    // リサイズ

    fn begin_resize(&mut self, kind: ResizeKind, pos: Point<Pixels>, horizontal: bool) {
        let start = f32::from(if horizontal { pos.x } else { pos.y });
        let (a, b) = match kind {
            ResizeKind::Sidebar => (self.settings.sidebar_width, 0.),
            ResizeKind::Preview => (self.settings.preview_width, 0.),
            ResizeKind::Group(i) => (self.groups[i].weight, self.groups[i + 1].weight),
        };
        self.resize = Some(Resize { kind, start, start_a: a, start_b: b });
    }

    fn on_root_mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.resize else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.end_resize(cx);
            return;
        }
        let vp = window.viewport_size();
        match r.kind {
            ResizeKind::Sidebar => {
                let d = f32::from(ev.position.x) - r.start;
                self.settings.sidebar_width = (r.start_a + d).clamp(160., 600.);
            }
            ResizeKind::Preview => {
                let d = f32::from(ev.position.x) - r.start;
                self.settings.preview_width = (r.start_a - d).clamp(200., 900.);
            }
            ResizeKind::Group(i) => {
                let (pos, total_px) = if self.vertical_split {
                    (f32::from(ev.position.y), f32::from(vp.height) - 60.)
                } else {
                    (f32::from(ev.position.x), self.groups_width(window))
                };
                let total_weight: f32 = self.groups.iter().map(|g| g.weight).sum();
                let d = (pos - r.start) / total_px.max(1.) * total_weight;
                let pair = r.start_a + r.start_b;
                let a = (r.start_a + d).clamp(pair * 0.1, pair * 0.9);
                self.groups[i].weight = a;
                self.groups[i + 1].weight = pair - a;
            }
        }
        cx.notify();
    }

    fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resize.take().is_some() {
            self.settings.save();
            cx.notify();
        }
    }

    // ------------------------------------------------------------------
    // タブの右クリックメニュー（部品は menu.rs）

    fn tab_menu(&mut self, gi: usize, ix: usize, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let path = self.groups[gi].tabs[ix].path.clone();
        let p_copy = path.clone();
        let p_fav = path.clone();
        let items = vec![
            MenuItem::new(t("menu_close"), move |this, w, cx| this.close_tab_at(gi, ix, w, cx)),
            MenuItem::new(t("menu_close_others"), move |this, w, cx| {
                    let keep = this.groups[gi].tabs.remove(ix);
                    for tab in this.groups[gi].tabs.drain(..) {
                        this.closed_tabs.push(tab.path);
                    }
                    this.groups[gi].tabs.push(keep);
                    this.activate_tab(gi, 0, w, cx);
                }),
            MenuItem::new(t("menu_close_right"), move |this, w, cx| {
                    let removed: Vec<_> = this.groups[gi].tabs.drain(ix + 1..).collect();
                    for tab in removed {
                        this.closed_tabs.push(tab.path);
                    }
                    let active = this.groups[gi].active.min(ix);
                    this.activate_tab(gi, active, w, cx);
                }),
            MenuItem::new(t("menu_copy_path"), move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(p_copy.to_string_lossy().into_owned()))),
            MenuItem::new(t("menu_add_favorite"), move |this, _, cx| this.add_favorite(p_fav.clone(), cx)),
            MenuItem::new(t("menu_split_right"), move |this, w, cx| {
                    this.activate_tab(gi, ix, w, cx);
                    this.split(false, w, cx);
                }),
        ];
        self.open_menu(pos, items, cx);
    }

    // ------------------------------------------------------------------
    // アクティビティバー

    fn render_activity_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let visible = self.settings.sidebar_visible;
        let current = self.sidebar_view;
        let item = |id: &'static str, name: &'static str, view: SidebarView, tip: &'static str, cx: &mut Context<Self>| {
            let active = visible && current == view;
            div()
                .id(id)
                .w(px(ACTIVITY_W))
                .h(px(48.))
                .flex()
                .items_center()
                .justify_center()
                .border_l_2()
                .border_color(if active { th.activity_active } else { gpui::transparent_black() })
                .cursor_pointer()
                .tooltip(tooltip(t(tip)))
                .child(icon(name, 24., if active { th.activity_active } else { th.activity_fg }))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if this.settings.sidebar_visible && this.sidebar_view == view {
                        this.settings.sidebar_visible = false;
                        this.settings.save();
                        cx.notify();
                    } else {
                        this.show_view(view, window, cx);
                    }
                }))
        };
        div()
            .w(px(ACTIVITY_W))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(th.activity_bg)
            .border_r_1()
            .border_color(th.border)
            .child(item("act-explorer", "files", SidebarView::Explorer, "explorer", cx))
            .child(item("act-favorites", "star-outline", SidebarView::Favorites, "favorites", cx))
            .child(item("act-search", "search", SidebarView::Search, "search", cx))
            .child(div().flex_1())
            .child(
                div()
                    .id("act-settings")
                    .w(px(ACTIVITY_W))
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(tooltip(t("settings")))
                    .child(icon("gear", 24., th.activity_fg))
                    .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                        let pos = ev.position();
                        let keys = |action: &dyn gpui::Action| this.shortcut_text(action, window);
                        let items = vec![
                            MenuItem::new(t("cmd_palette"), |this, w, cx| this.open_palette(crate::palette::PaletteMode::Commands, w, cx)),
                            MenuItem::new(t("cmd_open_settings"), |this, w, cx| this.open_settings(&crate::actions::OpenSettings, w, cx)),
                            MenuItem::new(t("menu_dark_theme"), |this, w, cx| this.toggle_theme(&crate::actions::ToggleTheme, w, cx))
                                .switch(crate::theme::is_dark())
                                .separated(),
                            MenuItem::new(t("menu_show_hidden"), |this, w, cx| this.toggle_hidden(&crate::actions::ToggleHidden, w, cx))
                                .hint(keys(&crate::actions::ToggleHidden))
                                .switch(this.settings.show_hidden),
                            MenuItem::new(t("menu_preview_panel"), |this, w, cx| this.toggle_preview(&crate::actions::TogglePreview, w, cx))
                                .hint(keys(&crate::actions::TogglePreview))
                                .switch(this.settings.preview_visible),
                        ];
                        this.open_menu(pos, items, cx);
                    })),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------------
    // エディタグループ

    fn render_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let total: f32 = self.groups.iter().map(|g| g.weight).sum();
        let vertical = self.vertical_split;
        let n = self.groups.len();
        let mut children: Vec<AnyElement> = Vec::new();
        for gi in 0..n {
            let frac = self.groups[gi].weight / total;
            let group = self.render_group(gi, window, cx);
            children.push(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .min_h_0()
                    .flex_shrink(1.)
                    .when(vertical, |d| d.h(relative(frac)).w_full())
                    .when(!vertical, |d| d.w(relative(frac)).h_full())
                    .child(group)
                    .into_any_element(),
            );
            if gi + 1 < n {
                let th = theme();
                children.push(
                    div()
                        .flex_none()
                        .bg(th.tab_border)
                        .when(vertical, |d| d.h(px(1.)).w_full())
                        .when(!vertical, |d| d.w(px(1.)).h_full())
                        .child(
                            div().relative().child(
                                div()
                                    .absolute()
                                    .when(vertical, |d| d.top(px(-2.)).left_0().w_full())
                                    .when(!vertical, |d| d.left(px(-2.)).top_0().h_full())
                                    .child(resize_handle(
                                        ["split-0", "split-1", "split-2"][gi.min(2)],
                                        ResizeKind::Group(gi),
                                        !vertical,
                                        cx,
                                    )),
                            ),
                        )
                        .into_any_element(),
                );
            }
        }
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(vertical, |d| d.flex_col())
            .when(!vertical, |d| d.flex_row())
            .children(children)
            .into_any_element()
    }

    fn render_group(&mut self, gi: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let is_active_group = gi == self.active_group;
        let focus = self.groups[gi].focus.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(th.bg)
            .child(self.render_tab_bar(gi, window, cx))
            .child(self.render_nav_bar(gi, window, cx))
            .when(is_active_group && self.groups[gi].tab().filter_open, |d| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(th.border)
                        .child(input_box(self.filter_input.clone(), false)),
                )
            })
            .child(self.render_list(gi, focus, window, cx))
            .into_any_element()
    }

    fn render_tab_bar(&mut self, gi: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let width = self.group_width(gi, window);
        self.groups[gi].reveal_active_tab(width);
        let group = &self.groups[gi];
        let is_active_group = gi == self.active_group;
        let tabs: Vec<AnyElement> = group
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let active = ix == group.active;
                let title = tab.title();
                let tip = if tab.path.as_os_str().is_empty() { title.clone() } else { tab.path.to_string_lossy().into_owned() };
                let (ic, color) = if tab.path.as_os_str().is_empty() { ("pc", th.fg_muted) } else { ("folder", th.folder) };
                div()
                    .id(SharedString::from(format!("tab-{gi}-{}", tab.id)))
                    .group("tab")
                    .h_full()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .pl_3()
                    .pr_1()
                    .max_w(px(220.))
                    .border_r_1()
                    .border_color(th.tab_border)
                    .when(active, |d| {
                        d.bg(th.tab_active_bg).text_color(th.fg).border_t_1().border_color(if is_active_group { th.accent } else { th.tab_border })
                    })
                    .when(!active, |d| d.text_color(th.tab_inactive_fg).hover(|d| d.bg(th.hover)))
                    .tooltip(tooltip(tip))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.activate_tab(gi, ix, window, cx);
                            if ev.click_count >= 2 {
                                this.groups[gi].tabs[ix].preview = false;
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| this.close_tab_at(gi, ix, window, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.tab_menu(gi, ix, ev.position, cx)),
                    )
                    .child(icon(ic, 16., color))
                    .child(div().truncate().when(tab.preview, |d| d.italic()).child(title))
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-close-{gi}-{}", tab.id)))
                            .size(px(20.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .hover(|d| d.bg(th.hover))
                            .when(!active, |d| d.invisible().group_hover("tab", |d| d.visible()))
                            .child(icon("close", 14., th.fg_muted))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.close_tab_at(gi, ix, window, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .h(px(35.))
            .flex_none()
            .flex()
            .bg(th.tab_bar_bg)
            .border_b_1()
            .border_color(th.tab_border)
            .child(div().id(SharedString::from(format!("tabs-{gi}"))).flex().flex_1().min_w_0().overflow_x_scroll().track_scroll(&group.tab_scroll).children(tabs))
            .child(
                div().flex().items_center().px_1().child(
                    icon_button(format!("split-btn-{gi}"), "split", self.groups.len() < MAX_GROUPS)
                        .tooltip(tooltip(t("cmd_split_right")))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.active_group = gi;
                            this.split(false, window, cx);
                        })),
                ),
            )
            .into_any_element()
    }

    fn render_nav_bar(&mut self, gi: usize, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let tab = self.groups[gi].tab();
        let can_back = !tab.back.is_empty();
        let can_fwd = !tab.forward.is_empty();
        let can_up = tab.parent().is_some();
        let editing = self.address_editing && gi == self.active_group;
        let path = tab.path.clone();

        let address: AnyElement = if editing {
            input_box(self.address_input.clone(), false)
        } else {
            let mut crumbs: Vec<AnyElement> = vec![
                div()
                    .id(SharedString::from(format!("crumb-pc-{gi}")))
                    .flex()
                    .items_center()
                    .px_1()
                    .rounded_sm()
                    .hover(|d| d.bg(th.hover))
                    .child(icon("pc", 14., th.fg_muted))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.active_group = gi;
                        this.navigate(Default::default(), window, cx);
                    }))
                    .into_any_element(),
            ];
            // 深いパスは先頭と末尾 3 つだけ表示し、間を「…」にする（現在のフォルダが隠れないように）。
            let all = fs::breadcrumbs(&path);
            let n = all.len();
            for (i, (label, target)) in all.into_iter().enumerate() {
                if n > 5 && i >= 1 && i < n - 3 {
                    if i == 1 {
                        crumbs.push(icon("chevron-right", 12., th.fg_muted).into_any_element());
                        crumbs.push(div().px_1().text_color(th.fg_muted).child("…").into_any_element());
                    }
                    continue;
                }
                crumbs.push(icon("chevron-right", 12., th.fg_muted).into_any_element());
                crumbs.push(
                    div()
                        .id(SharedString::from(format!("crumb-{gi}-{i}")))
                        .px_1()
                        .rounded_sm()
                        .flex_none()
                        .whitespace_nowrap()
                        .hover(|d| d.bg(th.hover))
                        .child(label)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.active_group = gi;
                            this.navigate(target.clone(), window, cx);
                        }))
                        .into_any_element(),
                );
            }
            div()
                .id(SharedString::from(format!("address-{gi}")))
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_0p5()
                .h(px(26.))
                .px_1()
                .overflow_hidden()
                .bg(th.input_bg)
                .border_1()
                .border_color(th.input_border)
                .rounded_sm()
                .text_color(th.fg)
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        this.active_group = gi;
                        this.begin_address_edit(window, cx);
                        // 押した場所の既定の動作で、入力欄からフォーカスが外れるのを防ぐ。
                        window.prevent_default();
                    }),
                )
                .children(crumbs)
                .into_any_element()
        };

        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(th.border)
            .child(icon_button(format!("back-{gi}"), "arrow-left", can_back).tooltip(tooltip(t("cmd_back"))).on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.active_group = gi;
                    this.go_back(&crate::actions::GoBack, window, cx);
                }),
            ))
            .child(icon_button(format!("fwd-{gi}"), "arrow-right", can_fwd).tooltip(tooltip(t("cmd_forward"))).on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.active_group = gi;
                    this.go_forward(&crate::actions::GoForward, window, cx);
                }),
            ))
            .child(icon_button(format!("up-{gi}"), "arrow-up", can_up).tooltip(tooltip(t("cmd_up"))).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.active_group = gi;
                    this.go_up(&crate::actions::GoUp, window, cx);
                },
            )))
            .child(icon_button(format!("refresh-{gi}"), "refresh", true).tooltip(tooltip(t("cmd_refresh"))).on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.active_group = gi;
                    this.refresh(&crate::actions::Refresh, window, cx);
                }),
            ))
            .child(address)
            .into_any_element()
    }

    fn render_column_header(&mut self, gi: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let tab = self.groups[gi].tab();
        let (sort, asc) = (tab.sort, tab.ascending);
        let show = Columns::for_width(self.group_width(gi, window));
        let col = |id: &'static str, label: &'static str, key: SortKey, width: Option<f32>, right: bool, cx: &mut Context<Self>| {
            let arrow = if sort == key { if asc { " ▲" } else { " ▼" } } else { "" };
            div()
                .id(SharedString::from(format!("{id}-{gi}")))
                .h_full()
                .flex()
                .items_center()
                .px_2()
                .when(right, |d| d.justify_end())
                .when_some(width, |d, w| d.w(px(w)).flex_none())
                .when(width.is_none(), |d| d.flex_1().min_w_0())
                .border_r_1()
                .border_color(th.border)
                .hover(|d| d.bg(th.hover))
                .cursor_pointer()
                .child(format!("{}{arrow}", t(label)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_sort(gi, key, cx)))
        };
        div()
            .h(px(24.))
            .flex_none()
            .flex()
            .text_size(px(12.))
            .text_color(th.fg_muted)
            .border_b_1()
            .border_color(th.border)
            .child(col("col-name", "col_name", SortKey::Name, None, false, cx).pl(px(34.)))
            .children(show.modified.then(|| col("col-mod", "col_modified", SortKey::Modified, Some(COL_MODIFIED_W), false, cx)))
            .children(show.kind.then(|| col("col-kind", "col_kind", SortKey::Kind, Some(COL_KIND_W), false, cx)))
            .children(show.size.then(|| col("col-size", "col_size", SortKey::Size, Some(COL_SIZE_W), true, cx)))
            .into_any_element()
    }

    fn render_list(&mut self, gi: usize, focus: FocusHandle, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let header = self.render_column_header(gi, window, cx);
        let tab = self.groups[gi].tab();
        let count = tab.visible.len();
        let scroll = tab.scroll.clone();
        let message: Option<String> = if let Some(e) = &tab.error {
            Some(e.clone())
        } else if tab.loading && !tab.loaded_once {
            Some(t("loading").into())
        } else if count == 0 && tab.loaded_once {
            Some(if tab.filter.is_empty() { t("empty_folder") } else { t("no_match") }.into())
        } else {
            None
        };
        let is_error = tab.error.is_some();

        let list = uniform_list(
            SharedString::from(format!("list-{gi}")),
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| this.render_rows(gi, range, window, cx)),
        )
        .track_scroll(&scroll)
        .size_full();

        div()
            .key_context("FileList")
            .track_focus(&focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .text_size(px(13.))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                let m = &ev.keystroke.modifiers;
                if m.control || m.alt || m.platform || this.rename.is_some() || this.menu.is_some() {
                    return;
                }
                if let Some(ch) = ev.keystroke.key_char.as_deref()
                    && !ch.is_empty()
                    && ch.chars().all(|c| !c.is_control())
                    && ch != " "
                {
                    this.active_group = gi;
                    this.typeahead(ch, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    // 空白部分のクリック：グループをアクティブにして選択を解除
                    this.active_group = gi;
                    this.groups[gi].tab_mut().selected.clear();
                    window.focus(&this.groups[gi].focus, cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.active_group = gi;
                    this.groups[gi].tab_mut().selected.clear();
                    window.focus(&this.groups[gi].focus, cx);
                    this.open_folder_menu(ev.position, window, cx);
                }),
            )
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .when_some(message, |d, msg| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(24.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .text_color(if is_error { th.error } else { th.fg_muted })
                                .child(msg),
                        )
                    })
                    .relative(),
            )
            .into_any_element()
    }

    fn render_rows(&mut self, gi: usize, range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let th = theme();
        let fmt = self.settings.date_format.clone();
        let show = Columns::for_width(self.group_width(gi, window));
        let group = &self.groups[gi];
        let focused = group.focus.is_focused(window) || (gi == self.active_group && self.rename.is_some());
        let tab = group.tab();
        let tab_id = tab.id;
        let renaming = self.rename.as_ref().filter(|r| r.group == gi && r.tab_id == tab_id).map(|r| r.path.clone());
        range
            .filter_map(|vi| {
                let e = tab.entry(vi)?;
                let selected = tab.selected.contains(&vi);
                let is_cursor = tab.cursor == Some(vi);
                let (ic, color) = icons::icon_for(e);
                let is_renaming = renaming.as_ref() == Some(&e.path);
                let name: AnyElement = if is_renaming {
                    div().flex_1().min_w_0().child(input_box(self.rename_input.clone(), false)).into_any_element()
                } else {
                    div().flex_1().min_w_0().truncate().when(e.hidden, |d| d.opacity(0.6)).child(e.name.clone()).into_any_element()
                };
                let bg = if selected {
                    Some(if focused { th.selection } else { th.selection_inactive })
                } else {
                    None
                };
                Some(
                    div()
                        .id(vi)
                        .h(px(ROW_H))
                        .w_full()
                        .flex()
                        .items_center()
                        .text_color(th.fg)
                        .when_some(bg, |d, c| d.bg(c))
                        .when(bg.is_none(), |d| d.hover(|d| d.bg(th.hover)))
                        .when(is_cursor && focused, |d| d.border_1().border_color(th.accent.opacity(0.7)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.row_click(gi, vi, ev, window, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.active_group = gi;
                                let tab = this.groups[gi].tab_mut();
                                if tab.selected.contains(&vi) {
                                    tab.cursor = Some(vi);
                                } else {
                                    tab.select_only(vi);
                                }
                                window.focus(&this.groups[gi].focus, cx);
                                this.after_selection(cx);
                                this.open_file_menu(ev.position, window, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .pl(px(12.))
                                .pr_2()
                                .child(gpui::svg().path(ic).size(px(16.)).flex_none().text_color(color))
                                .child(name),
                        )
                        .children(show.modified.then(|| {
                            div()
                                .w(px(COL_MODIFIED_W))
                                .flex_none()
                                .px_2()
                                .truncate()
                                .text_color(th.fg_muted)
                                .child(fs::format_time(e.modified, &fmt))
                        }))
                        .children(show.kind.then(|| {
                            div().w(px(COL_KIND_W)).flex_none().px_2().truncate().text_color(th.fg_muted).child(icons::kind_label(e))
                        }))
                        .children(show.size.then(|| {
                            div()
                                .w(px(COL_SIZE_W))
                                .flex_none()
                                .px_2()
                                .flex()
                                .justify_end()
                                .text_color(th.fg_muted)
                                .child(if e.is_dir { String::new() } else { fs::format_size(e.size) })
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn row_click(&mut self, gi: usize, vi: usize, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.active_group = gi;
        self.menu = None;
        window.focus(&self.groups[gi].focus, cx);
        let tab = self.groups[gi].tab_mut();
        if ev.click_count >= 2 {
            tab.select_only(vi);
            if let Some(entry) = tab.entry(vi).cloned() {
                self.open_entry(&entry, window, cx);
            }
            return;
        }
        if ev.modifiers.shift {
            tab.select_range_to(vi);
        } else if ev.modifiers.control {
            tab.toggle(vi);
        } else {
            tab.select_only(vi);
        }
        self.after_selection(cx);
    }

    // ------------------------------------------------------------------
    // ステータスバー

    fn render_status_bar(&mut self) -> AnyElement {
        let th = theme();
        let tab = self.tab();
        let mut left = format!("{} {}", tab.visible.len(), t("items"));
        let sel = tab.selected_entries();
        if !sel.is_empty() {
            let size: u64 = sel.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            left.push_str(&format!("   {} {}", sel.len(), t("selected")));
            if size > 0 {
                left.push_str(&format!(" ({})", fs::format_size(size)));
            }
        }
        let hidden = if self.settings.show_hidden { t("hidden_shown") } else { t("hidden_hidden") };
        let path = if tab.path.as_os_str().is_empty() { t("this_pc").to_string() } else { tab.path.to_string_lossy().into_owned() };
        div()
            .h(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .gap_4()
            .px_3()
            .text_size(px(12.))
            .bg(th.status_bg)
            .text_color(th.status_fg)
            .border_t_1()
            .border_color(th.border)
            .child(div().flex_none().child(left))
            .children(self.toast.as_ref().map(|(msg, err)| {
                div().flex_none().text_color(if *err { th.error } else { th.accent }).child(msg.clone())
            }))
            .child(div().flex_1())
            .child(div().min_w_0().truncate().child(path))
            .child(div().flex_none().child(hidden))
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let th = theme();
        let activity = self.render_activity_bar(cx);
        let sidebar = if self.settings.sidebar_visible {
            Some(self.render_sidebar(window, cx))
        } else {
            None
        };
        let sidebar_handle = sidebar.as_ref().map(|_| resize_handle("sidebar-resize", ResizeKind::Sidebar, true, cx));
        let groups = self.render_groups(window, cx);
        let preview = if self.settings.preview_visible { Some(self.render_preview(window, cx)) } else { None };
        let status = self.render_status_bar();
        if std::mem::take(&mut self.focus_rename) && self.rename.is_some() {
            window.focus(&self.rename_input.read(cx).focus_handle(cx), cx);
        }
        let palette = self.render_palette(cx);
        let menu = self.render_menu(window, cx);

        div()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(th.bg)
            .text_color(th.fg)
            .font_family(self.settings.font_family.clone())
            .text_size(px(self.settings.font_size))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_resize(cx)))
            .on_action(cx.listener(Self::command_palette))
            .on_action(cx.listener(Self::go_to_folder))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::show_explorer))
            .on_action(cx.listener(Self::show_favorites))
            .on_action(cx.listener(Self::show_search))
            .on_action(cx.listener(Self::toggle_preview))
            .on_action(cx.listener(Self::toggle_theme))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::new_window))
            .on_action(cx.listener(Self::quit))
            .on_action(cx.listener(Self::new_tab))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::reopen_closed_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::split_right))
            .on_action(cx.listener(Self::split_down))
            .on_action(cx.listener(Self::focus_group1))
            .on_action(cx.listener(Self::focus_group2))
            .on_action(cx.listener(Self::focus_group3))
            .on_action(cx.listener(Self::focus_group4))
            .on_action(cx.listener(Self::go_back))
            .on_action(cx.listener(Self::go_forward))
            .on_action(cx.listener(Self::go_up))
            .on_action(cx.listener(Self::edit_path))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(Self::filter))
            .on_action(cx.listener(Self::toggle_hidden))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_page_up))
            .on_action(cx.listener(Self::select_page_down))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::extend_up))
            .on_action(cx.listener(Self::extend_down))
            .on_action(cx.listener(Self::extend_page_up))
            .on_action(cx.listener(Self::extend_page_down))
            .on_action(cx.listener(Self::extend_first))
            .on_action(cx.listener(Self::extend_last))
            .on_action(cx.listener(Self::select_all_items))
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(Self::open_selected_in_new_tab))
            .on_action(cx.listener(Self::escape))
            .on_action(cx.listener(Self::copy_files))
            .on_action(cx.listener(Self::cut_files))
            .on_action(cx.listener(Self::paste_files))
            .on_action(cx.listener(Self::delete_files))
            .on_action(cx.listener(Self::delete_permanently))
            .on_action(cx.listener(Self::rename_action))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(Self::new_file))
            .on_action(cx.listener(Self::copy_path))
            .on_action(cx.listener(Self::properties))
            .on_action(cx.listener(Self::open_terminal))
            .on_action(cx.listener(Self::open_in_explorer))
            .on_action(cx.listener(Self::add_favorite_action))
            .on_action(cx.listener(Self::context_menu_action))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(activity)
                    .children(sidebar)
                    .children(sidebar_handle.map(|h| div().relative().w(px(0.)).h_full().child(div().absolute().left(px(-3.)).h_full().child(h))))
                    .child(groups)
                    .children(preview),
            )
            .child(status)
            .children(palette)
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::Columns;

    #[test]
    fn narrow_list_hides_columns() {
        let shown = |w: f32| {
            let c = Columns::for_width(w);
            (c.modified, c.kind, c.size)
        };
        assert_eq!(shown(900.), (true, true, true));
        assert_eq!(shown(450.), (true, false, true));
        assert_eq!(shown(300.), (false, false, true));
        assert_eq!(shown(200.), (false, false, false));
    }
}
