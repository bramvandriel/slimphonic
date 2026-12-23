//! The Windows Recycle Bin through the shell's `IFileOperation`. The shell reports success for a
//! file it could not keep (one larger than the bin is simply gone), so a hard link beside the file
//! holds its content until the shell has named the file's new place.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use windows::core::{implement, Ref, Result as ComResult, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHCreateItemFromParsingName, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SIGDN_FILESYSPATH,
    TSF_DELETE_RECYCLE_IF_POSSIBLE,
};

use super::{bin_name, TrashError};

/// Moves the file `path` into its drive's Recycle Bin; the file's new place. On any error the
/// file is where it was. The first call takes about half a second (the shell loads), later ones
/// 20 to 30 ms: accepted on the GUI thread.
pub(crate) fn put(path: &Path, _home: &Path) -> Result<PathBuf, TrashError> {
    // The suite must not fill the user's own bin.
    if cfg!(test) {
        let why = "no Recycle Bin in a test build";
        return Err(TrashError::Failed(why.to_string()));
    }
    // The shell parses only an absolute path with backslashes.
    let path = std::path::absolute(path).map_err(|e| failed(path, e))?;
    put_by(&path, |file, link| std::fs::hard_link(file, link), recycle)
}

/// `file` was taken out of the bin: its `$I` record goes, or the bin lists a file it lost.
pub(crate) fn release(file: &Path) {
    if let Some(record) = record_file(file) {
        std::fs::remove_file(record).ok();
    }
}

/// Whether `file` is a recycled file, `<drive>:\$Recycle.Bin\<user>\$R<random>.<ext>`.
pub(crate) fn is_in_wastebasket(file: &Path) -> bool {
    record_file(file).is_some()
}

/// The `$I` record of a recycled file.
fn record_file(file: &Path) -> Option<PathBuf> {
    let bin = file.parent()?.parent()?.file_name()?;
    let rest = file.file_name()?.to_str()?.strip_prefix("$R")?;
    bin.eq_ignore_ascii_case("$Recycle.Bin")
        .then(|| file.with_file_name(format!("$I{rest}")))
}

/// What the shell's delete reported.
#[derive(Clone)]
enum Deleted {
    /// It would have deleted the file for good, and was stopped.
    Refused,
    To(PathBuf),
    /// Neither: the file is locked, or gone.
    Nowhere,
}

/// `put` over its two steps, the safety link and the shell's delete.
fn put_by(
    path: &Path,
    hard_link: impl FnOnce(&Path, &Path) -> io::Result<()>,
    delete: impl FnOnce(&Path) -> Result<Deleted, String>,
) -> Result<PathBuf, TrashError> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let (pid, nanos) = (std::process::id(), now.unwrap_or_default().as_nanos());
    let link = path.with_file_name(format!(".slimphonic-{pid}-{nanos}"));
    // FAT, exFAT and network drives have no hard links, and no bin to rely on either.
    hard_link(path, &link).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => failed(path, e),
        _ => TrashError::NoBin,
    })?;
    let deleted = delete(path);
    if !matches!(deleted, Ok(Deleted::To(_))) && path.symlink_metadata().is_err() {
        // Larger than the bin: the shell destroyed it.
        std::fs::rename(&link, path)
            .map_err(|e| failed(path, format!("{e} (it is now {})", link.display())))?;
        return Err(TrashError::NoBin);
    }
    std::fs::remove_file(&link).ok();
    match deleted {
        Ok(Deleted::To(place)) => Ok(place),
        Ok(Deleted::Refused) => Err(TrashError::NoBin),
        Ok(Deleted::Nowhere) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Err(TrashError::Failed(format!("{name} is in use")))
        }
        Err(e) => Err(failed(path, e)),
    }
}

fn failed(path: &Path, why: impl std::fmt::Display) -> TrashError {
    TrashError::Failed(format!(
        "{} could not go to the {}: {why}",
        path.display(),
        bin_name()
    ))
}

/// COM on this thread while it lives.
struct Com {
    balance: bool,
}

impl Com {
    fn start() -> Self {
        // SAFETY: no arguments to get wrong; balanced in `drop`. Already started counts as a
        // success to balance; started in the other mode fails, and COM works all the same.
        let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            balance: started.is_ok(),
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.balance {
            // SAFETY: balances the successful `CoInitializeEx` of `start`, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The shell's delete of `path`, stopped when it would not recycle.
fn recycle(path: &Path) -> Result<Deleted, String> {
    let _com = Com::start();
    let seen = Arc::new(Mutex::new(Deleted::Nowhere));
    let run = || -> ComResult<()> {
        let sink: IFileOperationProgressSink = Sink(seen.clone()).into();
        // SAFETY: COM is started on this thread and every interface is dropped before `_com`.
        unsafe {
            let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            operation.SetOperationFlags(
                FOF_ALLOWUNDO
                    | FOF_NOCONFIRMATION
                    | FOF_SILENT
                    | FOF_NOERRORUI
                    | FOFX_RECYCLEONDELETE,
            )?;
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
            operation.DeleteItem(&item, &sink)?;
            // Its result says nothing (`S_OK` for a file it lost): the sink does.
            operation.PerformOperations().ok();
        }
        Ok(())
    };
    run().map_err(|e| e.message())?;
    let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    Ok(seen.clone())
}

#[implement(IFileOperationProgressSink)]
struct Sink(Arc<Mutex<Deleted>>);

impl Sink {
    fn saw(&self, what: Deleted) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = what;
    }
}

type Item<'a> = Ref<'a, IShellItem>;

#[rustfmt::skip] // One line per callback nobody needs.
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Item) -> ComResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.saw(Deleted::Refused);
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(&self, _: u32, _: Item, _: HRESULT, new: Item) -> ComResult<()> {
        if let Some(new) = new.as_ref() {
            // SAFETY: the shell's string is copied, then freed once.
            let place = unsafe {
                let text = new.GetDisplayName(SIGDN_FILESYSPATH)?;
                let place = text.to_string();
                CoTaskMemFree(Some(text.0 as *const _));
                place
            };
            if let Ok(place) = place {
                self.saw(Deleted::To(place.into()));
            }
        }
        Ok(())
    }

    fn StartOperations(&self) -> ComResult<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> ComResult<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> ComResult<()> { Ok(()) }
    fn PostRenameItem(&self, _: u32, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> ComResult<()> { Ok(()) }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> ComResult<()> { Ok(()) }
    fn PostMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> ComResult<()> { Ok(()) }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> ComResult<()> { Ok(()) }
    fn PostCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, _: HRESULT, _: Item) -> ComResult<()> { Ok(()) }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> ComResult<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Item, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Item) -> ComResult<()> { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> ComResult<()> { Ok(()) }
    fn ResetTimer(&self) -> ComResult<()> { Ok(()) }
    fn PauseTimer(&self) -> ComResult<()> { Ok(()) }
    fn ResumeTimer(&self) -> ComResult<()> { Ok(()) }
}

#[cfg(test)]
#[path = "recycle_bin_tests.rs"]
mod tests;
