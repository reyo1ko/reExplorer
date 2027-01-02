//! コピー・移動・削除と、その取り消し。Windows の `IFileOperation` を使う（進行状況・競合の確認は Windows 標準）。
//!
//! 進行状況の窓を出す処理は STA のスレッドが要るので、`spawn` が専用のスレッドで動かす。

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::channel::oneshot;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI,
    FOF_RENAMEONCOLLISION, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName,
    SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, implement};

#[derive(Clone, Debug, PartialEq)]
pub enum FileOp {
    Copy { from: Vec<PathBuf>, to: PathBuf },
    Move { from: Vec<PathBuf>, to: PathBuf },
    Recycle(Vec<PathBuf>),
    Delete { paths: Vec<PathBuf>, confirm: bool },
}

/// 直前の操作を取り消す方法。
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    /// (今の場所, 元の場所)。移動と名前の変更。
    MoveBack(Vec<(PathBuf, PathBuf)>),
    /// (ごみ箱の中の実体, 元の場所)。
    Restore(Vec<(PathBuf, PathBuf)>),
    /// コピーや新規作成でできたもの。ごみ箱へ入れる。
    Recycle(Vec<PathBuf>),
}

impl Undo {
    /// 取り消しで中身が変わるフォルダ。
    pub fn dirs(&self) -> Vec<PathBuf> {
        let parent = |p: &PathBuf| p.parent().map(Path::to_path_buf);
        match self {
            Undo::MoveBack(pairs) => pairs.iter().flat_map(|(a, b)| [parent(a), parent(b)]).flatten().collect(),
            Undo::Restore(pairs) => pairs.iter().filter_map(|(_, was)| parent(was)).collect(),
            Undo::Recycle(paths) => paths.iter().filter_map(parent).collect(),
        }
    }

    /// まだ取り消せる分。取り消しが済んだものや、ほかで消されたものは除く。
    pub fn remaining(&self) -> Option<Undo> {
        let there = |p: &Path| !p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let mut left = self.clone();
        let empty = match &mut left {
            Undo::MoveBack(pairs) | Undo::Restore(pairs) => {
                pairs.retain(|(now, _)| there(now));
                pairs.is_empty()
            }
            Undo::Recycle(paths) => {
                paths.retain(|p| there(p));
                paths.is_empty()
            }
        };
        (!empty).then_some(left)
    }
}

#[derive(Debug, Default)]
pub struct Done {
    /// 途中で取り消された。
    pub aborted: bool,
    pub undo: Option<Undo>,
    /// コピーや移動でできたもの。
    pub made: Vec<PathBuf>,
}

/// 専用のスレッドで `work` を動かし、結果を待てるようにする。
pub fn spawn<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> impl Future<Output = Result<T>> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        unsafe {
            let started = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let _ = tx.send(work());
            if started.is_ok() {
                CoUninitialize();
            }
        }
    });
    async move { rx.await.unwrap_or_else(|_| Err(anyhow!("file operation stopped"))) }
}

/// 操作を行う。呼び出し元のスレッドを止めるので `spawn` の中で呼ぶ。
pub fn run(owner: Option<isize>, op: &FileOp) -> Result<Done> {
    let (FileOp::Copy { from, .. } | FileOp::Move { from, .. } | FileOp::Recycle(from) | FileOp::Delete { paths: from, .. }) = op;
    // シェルは、ドライブを渡すと中身をすべて消してしまう。
    if from.iter().any(|f| f.parent().is_none()) {
        bail!("{}", crate::i18n::t("not_for_drives"));
    }
    let keep_undo = FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR;
    let mut flags = match op {
        FileOp::Copy { .. } | FileOp::Move { .. } => keep_undo,
        FileOp::Recycle(_) => FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING,
        FileOp::Delete { confirm: true, .. } => FILEOPERATION_FLAGS(0),
        FileOp::Delete { confirm: false, .. } => FOF_NOCONFIRMATION,
    };
    let mut steps = Vec::new();
    let mut taken = Vec::new();
    match op {
        FileOp::Copy { from, to } | FileOp::Move { from, to } => {
            let copy = matches!(op, FileOp::Copy { .. });
            for f in from {
                let here = f.parent().is_some_and(|p| crate::tab::same_path(p, to));
                if here && !copy {
                    continue; // 同じフォルダへの移動は何もしない
                }
                if contains(f, to) {
                    bail!("{}: {}", crate::i18n::t("into_itself"), crate::fs::display_name(f));
                }
                // 同じフォルダへのコピーは「- コピー」を付けて複製する（Explorer と同じ）。
                if here {
                    flags |= FOF_RENAMEONCOLLISION;
                } else if let Some(target) = f.file_name().map(|n| to.join(n))
                    && target.symlink_metadata().is_ok()
                {
                    taken.push(target);
                }
                steps.push(if copy { Step::Copy(f, to, None) } else { Step::Move(f, to, None) });
            }
        }
        FileOp::Recycle(paths) | FileOp::Delete { paths, .. } => steps.extend(paths.iter().map(|p| Step::Delete(p))),
    }
    let (aborted, made) = perform(owner, flags, &steps)?;

    let now = match op {
        FileOp::Copy { .. } | FileOp::Move { .. } => made.iter().map(|(_, now)| now.clone()).collect(),
        _ => Vec::new(),
    };
    // 同じ名前のものがあった先は、統合や上書きが済んでいて元に戻せない。取り消しの対象から外す。
    let pairs: Vec<(PathBuf, PathBuf)> =
        made.into_iter().filter(|(_, now)| !taken.iter().any(|t| crate::tab::same_path(t, now))).collect();
    let undo = match op {
        _ if pairs.is_empty() => None,
        FileOp::Copy { .. } => Some(Undo::Recycle(pairs.into_iter().map(|(_, now)| now).collect())),
        FileOp::Move { .. } => Some(Undo::MoveBack(pairs.into_iter().map(|(was, now)| (now, was)).collect())),
        FileOp::Recycle(_) => Some(Undo::Restore(pairs.into_iter().map(|(was, now)| (now, was)).collect())),
        FileOp::Delete { .. } => None,
    };
    Ok(Done { aborted, undo, made: now })
}

/// 操作を取り消す。戻り値は、途中でやめたら false。
pub fn undo(owner: Option<isize>, undo: &Undo) -> Result<bool> {
    let Some(undo) = undo.remaining() else { bail!("{}", crate::i18n::t("undo_gone")) };
    match &undo {
        Undo::Recycle(paths) => Ok(!run(owner, &FileOp::Recycle(paths.clone()))?.aborted),
        Undo::MoveBack(pairs) | Undo::Restore(pairs) => {
            // 戻す先に別のものがあるときは、上書きせずに何もしない。
            for (now, was) in pairs {
                // 大文字と小文字だけの名前の変更では、戻す先は自分自身。
                if was.symlink_metadata().is_ok() && !crate::tab::same_path(now, was) {
                    bail!("{}: {}", crate::i18n::t("undo_taken"), crate::fs::display_name(was));
                }
            }
            let mut rest = Vec::new();
            for (now, was) in pairs {
                if now.parent() == was.parent() {
                    std::fs::rename(now, was)?;
                } else {
                    let dir = was.parent().context("no parent")?;
                    let name = was.file_name().context("no name")?;
                    std::fs::create_dir_all(dir)?;
                    rest.push(Step::Move(now, dir, Some(name.to_string_lossy().into_owned())));
                }
            }
            let (aborted, _) = perform(owner, FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR, &rest)?;
            if matches!(undo, Undo::Restore(_)) && !aborted {
                for (bin, _) in pairs {
                    forget_recycled(bin);
                }
            }
            Ok(!aborted)
        }
    }
}

/// ごみ箱から中身（`$R…`）を戻した後に残る、元の場所の記録（`$I…`）を消す。
fn forget_recycled(bin: &Path) {
    if let Some(id) = bin.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("$R"))
        && bin.symlink_metadata().is_err()
    {
        let _ = std::fs::remove_file(bin.with_file_name(format!("$I{id}")));
    }
}

/// `inner` が `outer` 自身か、その中にあるか。
pub fn contains(outer: &Path, inner: &Path) -> bool {
    inner.ancestors().any(|a| crate::tab::same_path(a, outer))
}

enum Step<'a> {
    Copy(&'a Path, &'a Path, Option<String>),
    Move(&'a Path, &'a Path, Option<String>),
    Delete(&'a Path),
}

impl Step<'_> {
    /// シェルが扱えない長さのパスが出てくるか。シェルはエラーも出さずに失敗するので、先に調べる。
    fn too_long(&self) -> bool {
        match self {
            Step::Copy(f, to, name) | Step::Move(f, to, name) => {
                let name = name.as_ref().map(Into::into).or(f.file_name().map(|n| n.to_os_string())).unwrap_or_default();
                let target = length(&to.join(name));
                let base = length(f);
                // 同じドライブの中の移動は、中身のパスに触れない。
                let inside = match self {
                    Step::Move(..) if f.components().next() == to.components().next() => 0,
                    _ => deepest(f).saturating_sub(base),
                };
                base.max(target) + inside >= SHELL_LIMIT
            }
            Step::Delete(f) => length(f) >= SHELL_LIMIT,
        }
    }
}

/// シェルに渡せるパスの長さ（UTF-16）。フォルダは 260 - 12 文字まで。
const SHELL_LIMIT: usize = 248;

fn length(path: &Path) -> usize {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().count()
}

/// `path` の中でいちばん長いパスの長さ。リンクの先は見ない。
fn deepest(path: &Path) -> usize {
    let mut longest = length(path);
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            longest = longest.max(length(&e.path()));
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            }
        }
    }
    longest
}

/// 長いパスのための処理。Windows の窓は使えないので、同じ名前のものがあれば上書きせずにやめる。
fn perform_plain(owner: Option<isize>, flags: FILEOPERATION_FLAGS, steps: &[Step]) -> Result<(bool, Vec<(PathBuf, PathBuf)>)> {
    let has = |f: FILEOPERATION_FLAGS| flags.0 & f.0 != 0;
    let t = crate::i18n::t;
    let mut made = Vec::new();
    if steps.iter().any(|s| matches!(s, Step::Delete(_))) {
        if has(FOF_ALLOWUNDO) {
            bail!("{}", t("too_long_to_recycle"));
        }
        if !has(FOF_NOCONFIRMATION) && !crate::shell::confirm(owner, t("delete_forever")) {
            return Ok((true, made));
        }
    }
    for step in steps {
        match step {
            Step::Delete(f) => remove(f)?,
            Step::Copy(f, to, name) | Step::Move(f, to, name) => {
                let own = f.file_name().context("no name")?.to_string_lossy().into_owned();
                let name = name.clone().unwrap_or(own);
                let mut target = to.join(&name);
                if target.symlink_metadata().is_ok() {
                    if !has(FOF_RENAMEONCOLLISION) {
                        bail!("{}: {name}", t("name_taken"));
                    }
                    let (stem, ext) = match name.rsplit_once('.') {
                        Some((s, e)) if !s.is_empty() && !f.is_dir() => (s, Some(e)),
                        _ => (name.as_str(), None),
                    };
                    target = to.join(crate::fs::unique_name(to, stem, ext));
                }
                let moving = matches!(step, Step::Move(..));
                if !(moving && std::fs::rename(f, &target).is_ok()) {
                    copy_tree(f, &target)?;
                    if moving {
                        remove(f)?;
                    }
                }
                made.push((f.to_path_buf(), target));
            }
        }
    }
    Ok((false, made))
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
    } else if kind.is_symlink() && from.is_dir() {
        bail!("{}: {}", crate::i18n::t("link_not_copied"), crate::fs::display_name(from));
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// 完全に消す。リンクは、リンクだけを消す。
fn remove(path: &Path) -> Result<()> {
    use std::os::windows::fs::FileTypeExt;
    let kind = path.symlink_metadata()?.file_type();
    if kind.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else if kind.is_symlink_dir() {
        std::fs::remove_dir(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn item(path: &Path) -> Result<IShellItem> {
    // シェルは `/` の区切りを受け付けない。
    let path = PathBuf::from(path.to_string_lossy().replace('/', "\\"));
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None) }
        .with_context(|| path.display().to_string())
}

/// まとめて行い、(途中でやめたか, できたものの (元の場所, 今の場所)) を返す。
fn perform(owner: Option<isize>, flags: FILEOPERATION_FLAGS, steps: &[Step]) -> Result<(bool, Vec<(PathBuf, PathBuf)>)> {
    if steps.is_empty() {
        return Ok((false, Vec::new()));
    }
    if steps.iter().any(Step::too_long) {
        return perform_plain(owner, flags, steps);
    }
    let quiet = if cfg!(test) { FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI } else { FILEOPERATION_FLAGS(0) };
    let made = Arc::new(Mutex::new(HashMap::new()));
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(flags | quiet)?;
        if let Some(h) = owner {
            op.SetOwnerWindow(HWND(h as *mut c_void))?;
        }
        let sink: IFileOperationProgressSink = Sink { made: made.clone() }.into();
        let cookie = op.Advise(&sink)?;
        for step in steps {
            match step {
                Step::Copy(f, to, name) | Step::Move(f, to, name) => {
                    let name = name.as_ref().map(HSTRING::from);
                    let name = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
                    if matches!(step, Step::Copy(..)) {
                        op.CopyItem(&item(f)?, &item(to)?, name, None)?;
                    } else {
                        op.MoveItem(&item(f)?, &item(to)?, name, None)?;
                    }
                }
                Step::Delete(f) => op.DeleteItem(&item(f)?, None)?,
            }
        }
        let result = op.PerformOperations();
        let aborted = op.GetAnyOperationsAborted().is_ok_and(|b| b.as_bool());
        let _ = op.Unadvise(cookie);
        if !aborted {
            result?;
        }
        let mut made = made.lock().unwrap();
        // 中のファイルの分も届くので、頼んだものだけを、頼んだ順に取り出す。
        let pairs = steps.iter().filter_map(|s| {
            let (Step::Copy(f, ..) | Step::Move(f, ..) | Step::Delete(f)) = s;
            made.remove(&key(f)).map(|now| (f.to_path_buf(), now))
        });
        Ok((aborted, pairs.collect()))
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 1 件終わるごとに、できたものの場所を控える。
#[implement(IFileOperationProgressSink)]
struct Sink {
    made: Arc<Mutex<HashMap<String, PathBuf>>>,
}

fn path_of(item: Ref<IShellItem>) -> Option<PathBuf> {
    unsafe {
        let name = item.as_ref()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const c_void));
        path
    }
}

impl Sink_Impl {
    fn note(&self, result: HRESULT, from: Ref<IShellItem>, now: Ref<IShellItem>) {
        if result.is_ok()
            && let (Some(from), Some(now)) = (path_of(from), path_of(now))
        {
            self.made.lock().unwrap().insert(key(&from), now);
        }
    }
}

type Com = windows::core::Result<()>;

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PostMoveItem(&self, _: u32, from: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, hr: HRESULT, now: Ref<IShellItem>) -> Com {
        self.note(hr, from, now);
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, from: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, hr: HRESULT, now: Ref<IShellItem>) -> Com {
        self.note(hr, from, now);
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, from: Ref<IShellItem>, hr: HRESULT, now: Ref<IShellItem>) -> Com {
        self.note(hr, from, now);
        Ok(())
    }
    fn StartOperations(&self) -> Com {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Com {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Com {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Com {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Com {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Com {
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Com {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Com {
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Com {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Com {
        Ok(())
    }
    fn ResetTimer(&self) -> Com {
        Ok(())
    }
    fn PauseTimer(&self) -> Com {
        Ok(())
    }
    fn ResumeTimer(&self) -> Com {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::test_dir;
    use std::fs;

    fn done(op: FileOp) -> Done {
        futures::executor::block_on(spawn(move || run(None, &op))).unwrap()
    }
    fn undone(u: Undo) -> Result<bool> {
        futures::executor::block_on(spawn(move || undo(None, &u)))
    }

    #[test]
    fn move_and_undo() {
        let d = test_dir("move");
        fs::create_dir_all(d.join("a/中")).unwrap();
        fs::create_dir(d.join("b")).unwrap();
        fs::write(d.join("a/中/x.txt"), "x").unwrap();
        let r = done(FileOp::Move { from: vec![d.join("a/中")], to: d.join("b") });
        assert!(!r.aborted);
        assert!(!d.join("a/中").exists() && d.join("b/中/x.txt").exists());
        assert!(undone(r.undo.unwrap()).unwrap());
        assert!(d.join("a/中/x.txt").exists() && !d.join("b/中").exists());
    }

    #[test]
    fn copy_and_undo() {
        let d = test_dir("copy");
        fs::create_dir(d.join("b")).unwrap();
        fs::write(d.join("x.txt"), "x").unwrap();
        // 別のフォルダへのコピーと、同じフォルダでの複製。
        let r = done(FileOp::Copy { from: vec![d.join("x.txt")], to: d.join("b") });
        assert!(d.join("b/x.txt").exists());
        undone(r.undo.unwrap()).unwrap();
        assert!(!d.join("b/x.txt").exists() && d.join("x.txt").exists());
        let r = done(FileOp::Copy { from: vec![d.join("x.txt")], to: d.to_path_buf() });
        assert_eq!(fs::read_dir(&*d).unwrap().count(), 3);
        undone(r.undo.unwrap()).unwrap();
        assert_eq!(fs::read_dir(&*d).unwrap().count(), 2);
        assert!(d.join("x.txt").exists());
    }

    #[test]
    fn recycle_and_restore() {
        let d = test_dir("recycle");
        fs::create_dir(d.join("f")).unwrap();
        fs::write(d.join("f/x.txt"), "x").unwrap();
        fs::write(d.join("y.txt"), "y").unwrap();
        let r = done(FileOp::Recycle(vec![d.join("f"), d.join("y.txt")]));
        assert!(!d.join("f").exists() && !d.join("y.txt").exists());
        let u = r.undo.expect("ごみ箱に入った場所が分からない");
        // 戻す先に新しいものがあれば、上書きしない。
        fs::write(d.join("y.txt"), "new").unwrap();
        assert!(undone(u.clone()).is_err());
        assert_eq!(fs::read_to_string(d.join("y.txt")).unwrap(), "new");
        fs::remove_file(d.join("y.txt")).unwrap();
        assert!(undone(u).unwrap());
        assert_eq!(fs::read_to_string(d.join("f/x.txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(d.join("y.txt")).unwrap(), "y");
    }

    /// 実際に消えるものがない、存在しないドライブで確かめる。
    #[test]
    fn drives_are_refused() {
        let drive = ('E'..='Z').map(|c| PathBuf::from(format!("{c}:\\"))).find(|p| !p.exists()).unwrap();
        let (from, to) = (vec![drive], std::env::temp_dir());
        for op in [
            FileOp::Recycle(from.clone()),
            FileOp::Delete { paths: from.clone(), confirm: false },
            FileOp::Move { from: from.clone(), to: to.clone() },
            FileOp::Copy { from, to },
        ] {
            assert_eq!(run(None, &op).unwrap_err().to_string(), crate::i18n::t("not_for_drives"));
        }
    }

    #[test]
    fn overwritten_items_are_not_undone() {
        let d = test_dir("merge");
        fs::create_dir_all(d.join("a/f")).unwrap();
        fs::create_dir_all(d.join("b/f")).unwrap();
        fs::write(d.join("a/f/new.txt"), "n").unwrap();
        fs::write(d.join("b/f/old.txt"), "o").unwrap();
        let r = done(FileOp::Move { from: vec![d.join("a/f")], to: d.join("b") });
        assert!(d.join("b/f/new.txt").exists() && d.join("b/f/old.txt").exists());
        assert_eq!(r.undo, None, "もとからあったフォルダまで動かしてしまう");
    }

    #[test]
    fn refuses_to_move_into_itself() {
        let d = test_dir("self");
        fs::create_dir_all(d.join("a/b")).unwrap();
        for to in ["a", "a/b"] {
            assert!(run(None, &FileOp::Move { from: vec![d.join("a")], to: d.join(to) }).is_err());
        }
        // 同じフォルダへの移動は何もしない。
        let r = done(FileOp::Move { from: vec![d.join("a")], to: d.to_path_buf() });
        assert!(r.undo.is_none() && d.join("a/b").exists());
        assert!(!contains(&d.join("a"), &d.join("ab")));
    }

    #[test]
    fn long_paths() {
        let d = test_dir("long");
        let deep = (0..6).fold(d.to_path_buf(), |p, i| p.join(format!("{i}{}", "あ".repeat(50))));
        fs::create_dir_all(&deep).unwrap();
        let x = deep.join("x.txt");
        assert!(x.as_os_str().len() > 300);
        fs::write(&x, "x").unwrap();
        let r = done(FileOp::Copy { from: vec![x.clone()], to: d.to_path_buf() });
        assert!(d.join("x.txt").exists() && r.undo.is_some());
        fs::rename(d.join("x.txt"), d.join("y.txt")).unwrap();
        let r = done(FileOp::Move { from: vec![d.join("y.txt")], to: deep.clone() });
        assert!(deep.join("y.txt").exists());
        undone(r.undo.unwrap()).unwrap();
        assert!(d.join("y.txt").exists());
        // ごみ箱に入れられないときは、消さずに知らせる。
        assert!(run(None, &FileOp::Recycle(vec![x.clone()])).is_err());
        assert!(x.exists());
        // 名前は短くても、中に長いパスがあるフォルダ。
        let top = d.join(deep.strip_prefix(&*d).unwrap().iter().next().unwrap());
        fs::create_dir(d.join("b")).unwrap();
        done(FileOp::Copy { from: vec![top.clone()], to: d.join("b") });
        assert!(d.join("b").join(x.strip_prefix(&*d).unwrap()).exists());
        // 上書きはしない。
        assert!(run(None, &FileOp::Copy { from: vec![top], to: d.join("b") }).is_err());
        done(FileOp::Delete { paths: vec![x.clone()], confirm: false });
        assert!(!x.exists());
    }
}
