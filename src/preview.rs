//! プレビューパネル（画像・テキスト・Office・フォルダ・その他の情報）。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{AnyElement, Context, ImgResourceLoader, ObjectFit, Resource, Task, Window, div, img, prelude::*, px};
use encoding_rs::{CoderResult, SHIFT_JIS, UTF_16BE};

use crate::fs::{self, Entry};
use crate::i18n::t;
use crate::icons::{self, Kind};
use crate::office::{self, OfficeDoc, OfficeEngine};
use crate::theme::theme;
use crate::workspace::{ResizeKind, Workspace};

const TEXT_LIMIT: usize = 256 * 1024;
const TEXT_LINES: usize = 3000;

#[derive(Default)]
pub enum PreviewContent {
    #[default]
    None,
    Loading,
    Image(PathBuf),
    Text { text: String, truncated: bool },
    /// 直下の数と、中全体のファイルの数と大きさ（数え終わるまでは None）。
    Folder { folders: usize, files: usize, total: Option<(u64, u64)> },
    Office(OfficeDoc),
    Info,
    Unsupported,
    /// クラウド上にだけあるファイル。頼まれるまで読まない。
    Cloud,
}

#[derive(Default)]
pub struct PreviewState {
    pub entry: Option<Entry>,
    pub content: PreviewContent,
    pub task: Option<Task<()>>,
    pub office: Option<OfficeEngine>,
    /// フォルダの大きさを数えるのをやめさせる。
    cancel: Arc<AtomicBool>,
}

fn decode_text(bytes: &[u8]) -> Option<String> {
    // UTF-16 LE（BOM 付き）
    if bytes.starts_with(&[0xff, 0xfe]) {
        let u: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return Some(UTF_16BE.decode_without_bom_handling(&bytes[2..]).0.into_owned());
    }
    let b = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    // NUL を含むものはバイナリとみなす。
    if b.iter().take(8192).any(|&c| c == 0) {
        return None;
    }
    match std::str::from_utf8(b) {
        Ok(s) => Some(s.to_string()),
        // 末尾で文字が切れた場合は有効な部分まで使う。
        Err(e) if e.error_len().is_none() => Some(String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned()),
        Err(_) => decode_shift_jis(b),
    }
}

/// Shift_JIS（CP932）として読む。1 文字でも合わなければ None。末尾で切れた文字は捨てる。
fn decode_shift_jis(bytes: &[u8]) -> Option<String> {
    let mut decoder = SHIFT_JIS.new_decoder_without_bom_handling();
    let mut out = String::with_capacity(decoder.max_utf8_buffer_length(bytes.len())?);
    let (result, _, replaced) = decoder.decode_to_string(bytes, &mut out, false);
    (result == CoderResult::InputEmpty && !replaced).then_some(out)
}

fn load(entry: &Entry) -> PreviewContent {
    if entry.is_dir {
        return match fs::read_dir(&entry.path) {
            Ok(items) => {
                let folders = items.iter().filter(|e| e.is_dir).count();
                PreviewContent::Folder { folders, files: items.len() - folders, total: None }
            }
            Err(_) => PreviewContent::Info,
        };
    }
    let ext = entry.ext();
    if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tif" | "tiff") {
        return PreviewContent::Image(entry.path.clone());
    }
    if matches!(icons::kind_of_ext(&ext), Kind::Archive | Kind::Media | Kind::Exe) {
        return PreviewContent::Info;
    }
    let mut buf = Vec::with_capacity(TEXT_LIMIT.min(entry.size as usize));
    let Ok(file) = std::fs::File::open(&entry.path) else { return PreviewContent::Info };
    if file.take(TEXT_LIMIT as u64).read_to_end(&mut buf).is_err() {
        return PreviewContent::Info;
    }
    match decode_text(&buf) {
        Some(text) => {
            let mut truncated = entry.size as usize > TEXT_LIMIT;
            let lines: Vec<&str> = text.lines().take(TEXT_LINES + 1).collect();
            if lines.len() > TEXT_LINES {
                truncated = true;
            }
            let text = lines.into_iter().take(TEXT_LINES).collect::<Vec<_>>().join("\n");
            PreviewContent::Text { text, truncated }
        }
        None => PreviewContent::Unsupported,
    }
}

impl Workspace {
    /// 選択が変わったらプレビューを更新する。
    pub fn update_preview(&mut self, cx: &mut Context<Self>) {
        if !self.settings.preview_visible {
            return;
        }
        let entry = self.tab().target_entry().cloned();
        let same = match (&self.preview.entry, &entry) {
            (Some(a), Some(b)) => a.path == b.path && a.modified == b.modified && a.cloud == b.cloud,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.release_preview(cx);
        self.preview.entry = entry.clone();
        let Some(entry) = entry else {
            self.preview.content = PreviewContent::None;
            self.preview.task = None;
            return;
        };
        if entry.is_drive {
            self.preview.content = PreviewContent::Info;
            return;
        }
        if entry.cloud {
            // 読むとダウンロードが始まるので、選んだだけでは開かない。
            self.preview.content = PreviewContent::Cloud;
            self.preview.task = None;
            return;
        }
        self.start_preview(entry, cx);
    }

    fn start_preview(&mut self, entry: Entry, cx: &mut Context<Self>) {
        if office::is_office(&entry) {
            self.start_office_preview(&entry, cx);
            return;
        }
        self.preview.content = PreviewContent::Loading;
        let bg = cx.background_executor().clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.preview.cancel = cancel.clone();
        self.preview.task = Some(cx.spawn(async move |this, cx| {
            let e = entry.clone();
            let content = bg.spawn(async move { load(&e) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.preview.entry.as_ref().map(|x| &x.path) == Some(&entry.path) {
                    this.preview.content = content;
                    cx.notify();
                }
            });
            if !entry.is_dir {
                return;
            }
            // 矢印キーで通り過ぎるだけのフォルダは数えない。
            bg.timer(Duration::from_millis(300)).await;
            let path = entry.path.clone();
            let sum = bg.spawn(async move { fs::total(&path, &cancel) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.preview.entry.as_ref().is_some_and(|x| x.path == entry.path)
                    && let PreviewContent::Folder { total, .. } = &mut this.preview.content
                {
                    *total = sum;
                    cx.notify();
                }
            });
        }));
    }

    /// 表示中の資料と画像を手放す。画像は gpui が覚え続けるので、明示して消す。
    pub fn release_preview(&mut self, cx: &mut Context<Self>) {
        self.preview.cancel.store(true, Ordering::Relaxed);
        self.close_office_preview(cx);
        if let PreviewContent::Image(path) = &self.preview.content {
            let source = Resource::Path(path.as_path().into());
            if let Some(Ok(image)) = cx.fetch_asset::<ImgResourceLoader>(&source) {
                cx.drop_image(image, None);
            }
            cx.remove_asset::<ImgResourceLoader>(&source);
            self.preview.content = PreviewContent::None;
        }
    }

    pub fn render_preview(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let th = theme();
        let fmt = self.settings.date_format.clone();
        let header = self.preview.entry.as_ref().map(|e| {
            let (ic, color) = icons::icon_for(e);
            let mut meta = vec![icons::kind_label(e)];
            if !e.is_dir {
                meta.push(fs::format_size(e.size));
            }
            let time = fs::format_time(e.modified, &fmt);
            if !time.is_empty() {
                meta.push(time);
            }
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .border_b_1()
                .border_color(th.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(gpui::svg().path(ic).size(px(18.)).flex_none().text_color(color))
                        .child(div().truncate().text_color(th.fg).child(e.name.clone())),
                )
                .child(div().text_size(px(11.)).text_color(th.fg_muted).child(meta.join("  ·  ")))
        });

        let body: AnyElement = match &self.preview.content {
            PreviewContent::None => muted(t("preview_none")),
            PreviewContent::Loading => muted(t("loading")),
            PreviewContent::Office(_) => self.render_office_preview(window, cx),
            PreviewContent::Info => div().into_any_element(),
            PreviewContent::Unsupported => muted(t("preview_binary")),
            PreviewContent::Cloud => div()
                .p_4()
                .flex()
                .flex_col()
                .items_start()
                .gap_3()
                .text_color(th.fg_muted)
                .child(t("preview_cloud"))
                .child(
                    div()
                        .id("preview-download")
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(th.input_border)
                        .text_color(th.fg)
                        .hover(|d| d.bg(th.hover))
                        .cursor_pointer()
                        .child(t("preview_download"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(entry) = this.preview.entry.clone() {
                                this.start_preview(entry, cx);
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
            PreviewContent::Image(p) => div()
                .flex_1()
                .p_2()
                .flex()
                .justify_center()
                .child(img(Path::new(p).to_path_buf()).max_w_full().max_h_full().object_fit(ObjectFit::Contain))
                .into_any_element(),
            PreviewContent::Text { text, truncated } => div()
                .id("preview-text")
                .flex_1()
                .overflow_scroll()
                .p_3()
                .font_family("Cascadia Mono")
                .text_size(px(12.))
                .text_color(th.fg)
                .child(text.clone())
                .when(*truncated, |d| d.child(div().pt_2().text_color(th.fg_muted).child(t("preview_truncated"))))
                .into_any_element(),
            // 中身の一覧は右の列に出るので、ここでは数と大きさを見せる。
            PreviewContent::Folder { folders, files, total } => {
                let (count, size) = match total {
                    Some((n, bytes)) => (n.to_string(), fs::format_size(*bytes)),
                    None => (t("counting").to_string(), t("counting").to_string()),
                };
                let rows = [
                    ("folder_folders", folders.to_string()),
                    ("folder_files", files.to_string()),
                    ("folder_total_files", count),
                    ("folder_total_size", size),
                ];
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows.map(|(key, value)| {
                        div()
                            .flex()
                            .justify_between()
                            .gap_3()
                            .child(div().text_color(th.fg_muted).child(t(key)))
                            .child(div().text_color(th.fg).child(value))
                    }))
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_row()
            .h_full()
            .flex_none()
            .child(crate::ui::resize_handle("preview-resize", ResizeKind::Preview, true, cx))
            .child(
                div()
                    .w(px(self.settings.preview_width))
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(th.sidebar_bg)
                    .children(header)
                    .child(body),
            )
            .into_any_element()
    }
}

fn muted(text: &str) -> AnyElement {
    div().p_4().text_color(theme().fg_muted).child(text.to_string()).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::decode_text;

    #[test]
    fn decodes() {
        assert_eq!(decode_text(b"\xef\xbb\xbfabc").as_deref(), Some("abc"));
        assert_eq!(decode_text(&[0xff, 0xfe, b'h', 0, b'i', 0]).as_deref(), Some("hi"));
        assert!(decode_text(b"a\0b").is_none());
        // マルチバイト文字の途中で切れても先頭部分を返す
        let s = "あい".as_bytes();
        assert_eq!(decode_text(&s[..4]).as_deref(), Some("あ"));
        assert_eq!(decode_text(&[0xfe, 0xff, 0x30, 0x42]).as_deref(), Some("あ"));
        // Shift_JIS の「日本語」と、その途中で切れたもの
        let sjis = b"\x93\xfa\x96\x7b\x8c\xea";
        assert_eq!(decode_text(sjis).as_deref(), Some("日本語"));
        assert_eq!(decode_text(&sjis[..5]).as_deref(), Some("日本"));
        assert!(decode_text(b"\x89PNG\xff\xff\xfd").is_none());
    }
}
