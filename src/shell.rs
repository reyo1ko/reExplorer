//! Windows シェル連携。`unsafe` はこのモジュールと fileop.rs に閉じ込める。

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT, WAIT_ABANDONED_0, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0,
    TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData, GetClipboardSequenceNumber,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_HDROP, DROPEFFECT, IDropSource};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CFSTR_DROPDESCRIPTION, CMF_CANRENAME, CMF_NORMAL, CMINVOKECOMMANDINFO, DROPDESCRIPTION, DROPFILES, DROPIMAGE_COPY,
    DROPIMAGE_INVALID, DROPIMAGE_MOVE, DROPIMAGE_NONE, DragQueryFileW, GCS_VERBA, HDROP, IContextMenu,
    IShellFolder, ILFindLastID, SHBindToParent, SHDoDragDrop, SHOP_FILEPATH,
    SHObjectProperties, SHParseDisplayName, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CreatePopupMenu, DestroyMenu, GetCursorPos, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW, SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx,
};
use windows::core::{HSTRING, PCSTR, PCWSTR, PSTR, w};

/// このアプリが、すでに動いているか。
pub enum Instance {
    /// 最初の 1 つ。後から起動されるたびに知らせが届く。
    First(UnboundedReceiver<Call>),
    /// 動いているほうに、ウィンドウを開いてもらった。
    Handed,
    /// 動いているほうから返事がないので、別に動く。
    Alone,
}

/// 後から起動されたアプリからの呼び出し。
pub struct Call(isize);

impl Call {
    /// ウィンドウを開いたことを伝える。
    pub fn done(self) {
        unsafe { _ = SetEvent(HANDLE(self.0 as _)) };
    }
}

/// 同じ設定フォルダを使うアプリのうち、最初の 1 つになるか、動いているほうを呼ぶ。
pub fn claim_instance(config: &Path) -> Instance {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    config.to_string_lossy().to_lowercase().hash(&mut h);
    let name = |kind: &str| HSTRING::from(format!("Local\\reExplorer-{kind}-{:016x}", h.finish()));
    unsafe {
        let (Ok(owner), Ok(call), Ok(opened)) = (
            CreateMutexW(None, false, &name("owner")),
            CreateEventW(None, false, false, &name("call")),
            CreateEventW(None, false, false, &name("opened")),
        ) else {
            return Instance::Alone;
        };
        // 相手が終わると owner が空く。終わりかけの相手を呼んでしまっても、そのときは自分が最初の 1 つになる。
        let mut free = WaitForSingleObject(owner, 0);
        if free == WAIT_TIMEOUT {
            let _ = ResetEvent(opened);
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetEvent(call);
            free = match WaitForMultipleObjects(&[opened, owner], false, 5000) {
                WAIT_OBJECT_0 => return Instance::Handed,
                r if r.0 == WAIT_OBJECT_0.0 + 1 || r.0 == WAIT_ABANDONED_0.0 + 1 => WAIT_OBJECT_0,
                _ => return Instance::Alone,
            };
            let _ = ResetEvent(call);
        }
        if free != WAIT_OBJECT_0 && free != WAIT_ABANDONED_0 {
            return Instance::Alone;
        }
        // owner は閉じずに持ち続け、アプリが終わるときに空ける。
        let (call, opened) = (call.0 as isize, opened.0 as isize);
        let (tx, rx) = unbounded();
        std::thread::spawn(move || {
            while WaitForSingleObject(HANDLE(call as _), INFINITE) == WAIT_OBJECT_0 && tx.unbounded_send(Call(opened)).is_ok() {}
        });
        Instance::First(rx)
    }
}

/// はい・いいえを尋ねる。専用のスレッドから呼ぶ。
pub fn confirm(owner: Option<isize>, message: &str) -> bool {
    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
    unsafe { MessageBoxW(Some(hwnd(owner)), &HSTRING::from(message), w!("reExplorer"), style) == IDYES }
}

/// gpui のウィンドウから HWND を取り出す。
pub fn hwnd_of(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// タイトルバーの明暗を、OS の設定ではなくアプリのテーマに合わせる。
pub fn sync_title_bar(window: &gpui::Window) {
    let Some(raw) = hwnd_of(window) else { return };
    let dark = i32::from(crate::theme::is_dark());
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd(Some(raw)),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

fn hwnd(raw: Option<isize>) -> HWND {
    HWND(raw.unwrap_or(0) as *mut _)
}

pub fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

pub fn is_japanese_ui() -> bool {
    // LANG_JAPANESE = 0x11
    unsafe { GetUserDefaultUILanguage() & 0x3ff == 0x11 }
}

pub fn system_prefers_dark() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    r.is_ok() && value == 0
}

/// (`C:\`, `Windows (C:)`) の一覧。ネットワークドライブなどでブロックしないよう、
/// ボリュームラベルは固定ドライブとリムーバブルドライブだけ問い合わせる。
pub fn logical_drives() -> Vec<(String, String)> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let hroot = HSTRING::from(root.as_str());
        let kind = unsafe { GetDriveTypeW(&hroot) };
        // 2 = REMOVABLE, 3 = FIXED, 4 = REMOTE, 5 = CDROM, 6 = RAMDISK
        let mut label = String::new();
        if kind == 3 || kind == 6 {
            let mut buf = [0u16; 261];
            if unsafe { GetVolumeInformationW(&hroot, Some(&mut buf), None, None, None, None) }.is_ok() {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
                label = String::from_utf16_lossy(&buf[..len]);
            }
        }
        if label.is_empty() {
            label = match kind {
                2 => crate::i18n::t("drive_removable"),
                4 => crate::i18n::t("drive_network"),
                5 => crate::i18n::t("drive_cd"),
                _ => crate::i18n::t("drive_local"),
            }
            .to_string();
        }
        out.push((root, format!("{label} ({letter}:)")));
    }
    out
}

pub fn open(path: &Path) -> Result<()> {
    let dir = path.parent().map(|p| HSTRING::from(p.as_os_str())).unwrap_or_default();
    let r = unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(path.as_os_str()), PCWSTR::null(), &dir, SW_SHOWNORMAL)
    };
    if r.0 as isize <= 32 {
        return Err(anyhow!("ShellExecute failed ({})", r.0 as isize));
    }
    Ok(())
}

pub fn open_in_explorer(path: &Path, select: Option<&Path>) {
    let params = match select {
        Some(f) => format!("/select,\"{}\"", f.display()),
        None => format!("\"{}\"", path.display()),
    };
    unsafe {
        ShellExecuteW(None, w!("open"), w!("explorer.exe"), &HSTRING::from(params), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// 場所は引数ではなく作業フォルダで渡す。Windows Terminal は引数の `;` を区切りと見なし、
/// 続く文字を別のコマンドとして実行してしまう。
pub fn open_terminal(dir: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    if std::process::Command::new("wt.exe").args(["-d", "."]).current_dir(dir).spawn().is_err() {
        std::process::Command::new("powershell.exe").current_dir(dir).creation_flags(CREATE_NEW_CONSOLE).spawn()?;
    }
    Ok(())
}

pub fn show_properties(window_hwnd: Option<isize>, path: &Path) {
    unsafe {
        let _ = SHObjectProperties(Some(hwnd(window_hwnd)), SHOP_FILEPATH, &HSTRING::from(path.as_os_str()), PCWSTR::null());
    }
}

fn multi_sz(paths: &[PathBuf]) -> Vec<u16> {
    let mut v = Vec::new();
    for p in paths {
        v.extend(p.as_os_str().to_string_lossy().encode_utf16());
        v.push(0);
    }
    v.push(0);
    v
}

fn preferred_drop_effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const DROPEFFECT_LINK: u32 = 4;

unsafe fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err(anyhow!("GlobalLock failed"));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

/// ファイルを Windows クリップボードに置く（Explorer と相互に貼り付け可能）。
pub fn clipboard_set_files(owner: Option<isize>, paths: &[PathBuf], cut: bool) -> Result<()> {
    let header = DROPFILES {
        pFiles: std::mem::size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    let mut bytes = unsafe {
        std::slice::from_raw_parts(&header as *const DROPFILES as *const u8, std::mem::size_of::<DROPFILES>()).to_vec()
    };
    for u in multi_sz(paths) {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let effect = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
    unsafe {
        OpenClipboard(Some(hwnd(owner)))?;
        let result = (|| -> Result<()> {
            EmptyClipboard()?;
            let h = alloc_global(&bytes)?;
            SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(h.0)))?;
            let h2 = alloc_global(&effect.to_le_bytes())?;
            SetClipboardData(preferred_drop_effect_format(), Some(HANDLE(h2.0)))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// 貼り付けられるファイルがクリップボードにあるか。
pub fn clipboard_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

/// クリップボードの中身が変わるたびに増える番号。
pub fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// クリップボードのファイル一覧と「切り取り」かどうか。
pub fn clipboard_get_files(owner: Option<isize>) -> Option<(Vec<PathBuf>, bool)> {
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err() {
            return None;
        }
        OpenClipboard(Some(hwnd(owner))).ok()?;
        let result = (|| {
            let h = GetClipboardData(CF_HDROP.0 as u32).ok()?;
            let hdrop = HDROP(h.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut files = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                files.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            let mut cut = false;
            if let Ok(he) = GetClipboardData(preferred_drop_effect_format()) {
                let g = HGLOBAL(he.0);
                let p = GlobalLock(g) as *const u32;
                if !p.is_null() {
                    cut = (*p & DROPEFFECT_MOVE) != 0;
                    let _ = GlobalUnlock(g);
                }
            }
            Some((files, cut))
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn clipboard_clear(owner: Option<isize>) {
    unsafe {
        if OpenClipboard(Some(hwnd(owner))).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

/// シェルのコンテキストメニューで選ばれた結果。
pub enum ShellMenuResult {
    None,
    /// シェルがコマンドを実行した（一覧を再読み込みする）。
    Invoked,
    /// 「名前の変更」が選ばれた（アプリ側でインライン編集する）。
    Rename,
}

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0 as *const _)) }
    }
}

/// 同じフォルダにある `paths` の、親フォルダと識別子。
fn bind(paths: &[PathBuf]) -> Result<(IShellFolder, Vec<Pidl>)> {
    let mut pidls = Vec::new();
    unsafe {
        for p in paths {
            let mut pidl = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(p.as_os_str()), None, &mut pidl, 0, None)?;
            pidls.push(Pidl(pidl));
        }
        let folder = SHBindToParent(pidls[0].0, None)?;
        Ok((folder, pidls))
    }
}

thread_local! {
    /// このアプリが始めたドラッグの中身。
    static DRAGGED: std::cell::RefCell<Option<IDataObject>> = const { std::cell::RefCell::new(None) };
}

/// 落とすとどうなるか。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DropKind {
    Copy,
    Move,
    /// 落とせないか、落としても何も起きない。
    None,
}

/// このアプリが始めたドラッグなら、カーソルの横に Windows が出す説明を差し替えて true を返す。
/// gpui はいつも「コピー」と答えるので、そのままでは移動のときも「コピー」と出る。
/// `message` の `%1` には `insert` が入る。`what` が None なら、落とす先のアプリに任せる状態に戻す。
pub fn describe_drop(what: Option<(DropKind, &str, &str)>) -> bool {
    let Some(data) = DRAGGED.with_borrow(Clone::clone) else { return false };
    let mut text = DROPDESCRIPTION { r#type: DROPIMAGE_INVALID, ..Default::default() };
    if let Some((kind, message, insert)) = what {
        text.r#type = match kind {
            DropKind::Copy => DROPIMAGE_COPY,
            DropKind::Move => DROPIMAGE_MOVE,
            DropKind::None => DROPIMAGE_NONE,
        };
        let fill = |s: &str| {
            let mut out = [0u16; 260];
            // 最後の 1 つは終わりの印に残す。
            s.encode_utf16().take(259).zip(&mut out).for_each(|(c, o)| *o = c);
            out
        };
        (text.szMessage, text.szInsert) = (fill(message), fill(insert));
    }
    unsafe {
        let bytes = std::slice::from_raw_parts(&text as *const _ as *const u8, std::mem::size_of_val(&text));
        let Ok(memory) = alloc_global(bytes) else { return false };
        let format = FORMATETC {
            cfFormat: RegisterClipboardFormatW(CFSTR_DROPDESCRIPTION) as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let medium =
            STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: memory }, pUnkForRelease: Default::default() };
        let set = data.SetData(&format, &medium, true).is_ok();
        if !set {
            let _ = GlobalFree(Some(memory));
        }
        set
    }
}

/// `paths`（同じフォルダ内）をつかんで、ほかのアプリやこのアプリに落とせるようにする。
/// ボタンを離すまで戻らない。このアプリに落としたときは、gpui のファイルのドロップとして届く。
pub fn drag_files(owner: Option<isize>, paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    unsafe {
        let (folder, pidls) = bind(paths)?;
        let children: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| ILFindLastID(p.0) as *const _).collect();
        let data: IDataObject = folder.GetUIObjectOf(hwnd(owner), &children, None)?;
        let allowed = DROPEFFECT(DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
        DRAGGED.set(Some(data.clone()));
        let result = SHDoDragDrop(Some(hwnd(owner)), &data, None::<&IDropSource>, allowed);
        DRAGGED.set(None);
        result?;
    }
    Ok(())
}

/// (Ctrl, Shift) が今押されているか。ドロップの通知には含まれないので、直接調べる。
/// ほかのアプリからのドラッグ中はこのアプリにキーの通知が来ないので、キーボードそのものの状態を見る。
pub fn modifier_keys() -> (bool, bool) {
    unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) < 0, GetAsyncKeyState(VK_SHIFT.0 as i32) < 0) }
}

/// 選択項目（同じフォルダ内）に対して Windows のコンテキストメニューを表示する。
pub fn show_context_menu(owner: Option<isize>, paths: &[PathBuf]) -> Result<ShellMenuResult> {
    ensure_com();
    if paths.is_empty() {
        return Ok(ShellMenuResult::None);
    }
    let owner_hwnd = hwnd(owner);
    unsafe {
        let (folder, pidls) = bind(paths)?;
        let children: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| ILFindLastID(p.0) as *const _).collect();
        let menu: IContextMenu = folder.GetUIObjectOf(owner_hwnd, &children, None)?;

        let hmenu = CreatePopupMenu()?;
        const FIRST: u32 = 1;
        menu.QueryContextMenu(hmenu, 0, FIRST, 0x7fff, CMF_NORMAL | CMF_CANRENAME).ok()?;
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(owner_hwnd);
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, owner_hwnd, None).0 as u32;
        let result = if cmd >= FIRST {
            let offset = (cmd - FIRST) as usize;
            let mut verb = [0u8; 64];
            let verb_str = if menu
                .GetCommandString(offset, GCS_VERBA, None, PSTR(verb.as_mut_ptr()), verb.len() as u32)
                .is_ok()
            {
                let len = verb.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf8_lossy(&verb[..len]).to_ascii_lowercase()
            } else {
                String::new()
            };
            if verb_str == "rename" {
                ShellMenuResult::Rename
            } else {
                let info = CMINVOKECOMMANDINFO {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                    hwnd: owner_hwnd,
                    lpVerb: PCSTR(offset as *const u8),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                menu.InvokeCommand(&info)?;
                ShellMenuResult::Invoked
            }
        } else {
            ShellMenuResult::None
        };
        let _ = DestroyMenu(hmenu);
        Ok(result)
    }
}
