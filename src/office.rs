//! Office ファイル（xlsx / pptx）のプレビューと、reOfficePeak（office-peek.exe）の起動。
//!
//! 読み込みと描画は reOfficePeak と共用の `office-render` が専用のスレッドで行う。
//! ここでは結果の画像を受け取り、プレビューパネルに出す。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, ClickEvent, Context, PathPromptOptions, RenderImage, Task, Window, div, img, prelude::*, px,
};
use office_render::engine::{Engine, Event, Image, Job, Meta, SheetView};

use crate::fs::Entry;
use crate::i18n::t;
use crate::preview::PreviewContent;
use crate::theme::theme;
use crate::workspace::Workspace;

/// これより大きいファイルは、選択しただけでは読み込まない。
const SIZE_LIMIT: u64 = 50 * 1024 * 1024;
/// 選択を続けて動かしている間は読み込まないための待ち時間。
const OPEN_DELAY: Duration = Duration::from_millis(150);
/// シートの縮小はここまで。これ以上小さいと文字が読めない。
const MIN_ZOOM: f32 = 0.7;
/// プレビューに出すシートの高さの上限（シート px）。
const MAX_SHEET_H: f32 = 1600.;
/// 画像の左右の余白。
const MARGIN: f32 = 8.;

/// 描画スレッド。最初に Office ファイルを選んだときに作る。
pub struct OfficeEngine {
    engine: Engine,
    _events: Task<()>,
}

/// プレビュー中の Office ファイル。
#[derive(Default)]
pub struct OfficeDoc {
    meta: Option<Meta>,
    /// 表示できるシート / スライドの番号。
    pages: Vec<usize>,
    /// `pages` の中の位置。
    current: usize,
    requested: Option<Job>,
    image: Option<Arc<RenderImage>>,
    error: Option<String>,
}

/// プレビューできる Office ファイルか。`~$` で始まるものは、Office が編集中に作る一時ファイル。
pub fn is_office(e: &Entry) -> bool {
    !e.is_dir
        && !e.name.starts_with("~$")
        && matches!(
            e.ext().as_str(),
            "xlsx" | "xlsm" | "xltx" | "xltm" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm"
        )
}

/// パネルの幅（論理 px）に合わせた描画の要求と、シートの一部しか入らないかどうか。
fn page_job(meta: &Meta, page: usize, width: f32, dpi: f32) -> Option<(Job, bool)> {
    match meta {
        Meta::Book { sheets, .. } => {
            let s = sheets.get(page)?;
            let (sheet_w, sheet_h) = (s.width.max(1.), s.height.max(1.));
            let zoom = (width / sheet_w).clamp(MIN_ZOOM, 1.);
            let (w, h) = (sheet_w.min(width / zoom), sheet_h.min(MAX_SHEET_H));
            let view = SheetView { sheet: page, x: 0., y: 0., width: w, height: h, scale: zoom * dpi };
            Some((Job::Sheet(view), w < sheet_w || h < sheet_h))
        }
        Meta::Deck { slides, width: w, .. } => {
            slides.get(page)?;
            Some((Job::Slide { index: page, scale: width * dpi / w.max(1.) }, false))
        }
    }
}

/// gpui の画像は BGRA。
fn to_render_image(image: Image) -> Option<Arc<RenderImage>> {
    let mut data = image.rgba;
    for p in data.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(image.width as u32, image.height as u32, data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

impl Workspace {
    /// 選択された Office ファイルの読み込みを始める。
    pub fn start_office_preview(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        let mut doc = OfficeDoc::default();
        if entry.size > SIZE_LIMIT {
            doc.error = Some(t("preview_office_large").into());
            self.preview.content = PreviewContent::Office(doc);
            return;
        }
        self.preview.content = PreviewContent::Office(doc);
        let path = entry.path.clone();
        self.preview.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPEN_DELAY).await;
            let _ = this.update(cx, |this, cx| this.office_engine(cx).open(path));
        }));
    }

    fn office_engine(&mut self, cx: &mut Context<Self>) -> &mut Engine {
        &mut self
            .preview
            .office
            .get_or_insert_with(|| {
                let (tx, mut rx) = unbounded();
                let engine = Engine::start(move || {
                    let _ = tx.unbounded_send(());
                });
                let events = cx.spawn(async move |this, cx| {
                    while rx.next().await.is_some() {
                        if this.update(cx, |this, cx| this.on_office_events(cx)).is_err() {
                            break;
                        }
                    }
                });
                OfficeEngine { engine, _events: events }
            })
            .engine
    }

    fn on_office_events(&mut self, cx: &mut Context<Self>) {
        let Some(office) = &self.preview.office else { return };
        let events: Vec<Event> =
            office.engine.events.try_iter().filter(|(g, _)| office.engine.is_current(*g)).map(|(_, e)| e).collect();
        let PreviewContent::Office(doc) = &mut self.preview.content else { return };
        for event in events {
            match event {
                Event::Opened { meta, .. } => {
                    (doc.pages, doc.current) = match &meta {
                        Meta::Book { sheets, active } => {
                            // 名前が空のものは非表示のシート。
                            let pages: Vec<usize> =
                                (0..sheets.len()).filter(|&i| !sheets[i].name.is_empty()).collect();
                            let current = pages.iter().position(|i| i == active).unwrap_or(0);
                            (pages, current)
                        }
                        Meta::Deck { slides, .. } => ((0..slides.len()).collect(), 0),
                    };
                    if doc.pages.is_empty() {
                        doc.error = Some(t("preview_office_empty").into());
                    }
                    doc.meta = Some(meta);
                }
                Event::Rendered { job, image, .. } if doc.requested == Some(job) => {
                    doc.error = None;
                    if let Some(old) = std::mem::replace(&mut doc.image, to_render_image(image)) {
                        cx.drop_image(old, None);
                    }
                }
                Event::OpenFailed { message, .. } => doc.error = Some(message),
                Event::RenderFailed { job, message } if doc.requested == Some(job) => doc.error = Some(message),
                Event::Rendered { .. } | Event::RenderFailed { .. } => {}
            }
        }
        cx.notify();
    }

    /// 表示中の Office ファイルを閉じて、メモリと画像を空ける。
    pub fn close_office_preview(&mut self, cx: &mut Context<Self>) {
        if let PreviewContent::Office(doc) = &mut self.preview.content {
            if let Some(image) = doc.image.take() {
                cx.drop_image(image, None);
            }
            if let Some(office) = &mut self.preview.office {
                office.engine.close();
            }
        }
    }

    fn turn_office_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let PreviewContent::Office(doc) = &mut self.preview.content
            && let Some(next) = doc.current.checked_add_signed(delta).filter(|&n| n < doc.pages.len())
        {
            doc.current = next;
            cx.notify();
        }
    }

    pub fn render_office_preview(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let dpi = window.scale_factor();
        let width = self.settings.preview_width - MARGIN * 2.;
        let PreviewContent::Office(doc) = &mut self.preview.content else { return div().into_any_element() };

        // パネルの幅、画面の倍率、ページのどれかが変わったら描き直す。届くまでは前の画像を出しておく。
        let page = doc.pages.get(doc.current).copied();
        let wanted = doc.meta.as_ref().zip(page).and_then(|(meta, page)| page_job(meta, page, width, dpi));
        if let (Some((job, _)), Some(office)) = (wanted, &self.preview.office)
            && doc.requested != Some(job)
        {
            doc.requested = Some(job);
            office.engine.render(job);
        }

        let count = doc.pages.len();
        let title = match (&doc.meta, page) {
            (Some(Meta::Book { sheets, .. }), Some(p)) => format!("{}  ({} / {count})", sheets[p].name, doc.current + 1),
            (Some(Meta::Deck { slides, .. }), Some(p)) => {
                let hidden = if slides[p].hidden { t("preview_slide_hidden") } else { "" };
                format!("{} / {count}{hidden}", doc.current + 1)
            }
            _ => String::new(),
        };
        let button = |id: &str, name: &'static str, enabled: bool, delta: isize, cx: &mut Context<Self>| {
            crate::ui::icon_button(id.to_string(), name, enabled)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.turn_office_page(delta, cx)))
        };
        let bar = (count > 0).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(th.border)
                .child(button("office-prev", "arrow-left", doc.current > 0, -1, cx))
                .child(div().flex_1().min_w_0().truncate().text_center().text_color(th.fg).child(title))
                .child(button("office-next", "arrow-right", doc.current + 1 < count, 1, cx))
        });
        let message = |text: String| div().p_4().text_color(th.fg_muted).child(text).into_any_element();
        let body = if let Some(error) = &doc.error {
            message(error.clone())
        } else if let Some(image) = &doc.image {
            let size = image.size(0);
            div()
                .p(px(MARGIN))
                .child(
                    img(image.clone())
                        .w(px(i32::from(size.width) as f32 / dpi))
                        .h(px(i32::from(size.height) as f32 / dpi)),
                )
                .when(wanted.is_some_and(|(_, cropped)| cropped), |d| {
                    d.child(div().pt_2().text_color(th.fg_muted).child(t("preview_truncated")))
                })
                .into_any_element()
        } else {
            message(t("loading").into())
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(bar)
            .child(div().id("preview-office").flex_1().min_h_0().overflow_y_scroll().child(body))
            .into_any_element()
    }

    // ------------------------------------------------------------------
    // reOfficePeak の起動

    /// office-peek.exe の場所。設定になければ、reExplorer.exe と同じフォルダを見る。
    pub fn office_peek_exe(&self) -> Option<PathBuf> {
        let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("office-peek.exe")));
        self.settings.office_peek_path.iter().cloned().chain(beside).find(|p| p.is_file())
    }

    /// Office Peek で開く。exe が見つからなければ、場所を選んでもらって覚える。
    pub fn open_in_office_peek(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        if let Some(exe) = self.office_peek_exe() {
            self.launch_office_peek(&exe, &file, cx);
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("pick_office_peek").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(exe) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                if !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("office-peek.exe")) {
                    this.show_toast(t("pick_office_peek").into(), true, cx);
                    return;
                }
                this.settings.office_peek_path = Some(exe.clone());
                this.settings.save();
                this.launch_office_peek(&exe, &file, cx);
            });
        })
        .detach();
    }

    fn launch_office_peek(&mut self, exe: &Path, file: &Path, cx: &mut Context<Self>) {
        if let Err(e) = std::process::Command::new(exe).arg(file).spawn() {
            self.show_toast(format!("{}: {e}", t("op_failed")), true, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use office_render::engine::{SheetMeta, SlideMeta};

    fn book(width: f32, height: f32) -> Meta {
        let sheet = SheetMeta { name: "S".into(), width, height, scroll: (0., 0.), frozen: (0., 0.), notes: Vec::new() };
        Meta::Book { sheets: vec![sheet], active: 0 }
    }

    fn view(meta: &Meta) -> (SheetView, bool) {
        match page_job(meta, 0, 350., 2.) {
            Some((Job::Sheet(v), cropped)) => (v, cropped),
            _ => panic!("シートの要求になっていない"),
        }
    }

    #[test]
    fn sheet_fits_panel() {
        // 小さいシートは等倍のまま全体を出す。
        let (v, cropped) = view(&book(200., 100.));
        assert_eq!((v.width, v.height, v.scale, cropped), (200., 100., 2., false));
        // 大きいシートは読める大きさで止め、入る分だけ出す。
        let (v, cropped) = view(&book(5000., 9000.));
        assert!((v.width - 500.).abs() < 0.1 && v.height == MAX_SHEET_H && cropped);
    }

    #[test]
    fn slide_fills_panel_width() {
        let deck = Meta::Deck { slides: vec![SlideMeta { hidden: false }], width: 700., height: 400. };
        assert_eq!(page_job(&deck, 0, 350., 2.), Some((Job::Slide { index: 0, scale: 1. }, false)));
        assert_eq!(page_job(&deck, 1, 350., 2.), None);
    }
}
