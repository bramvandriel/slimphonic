//! The Windows crash recorder: a vectored exception handler that writes the record. A fault may
//! have struck inside the heap or on a nearly full stack, so the handler works in statics,
//! allocates nothing itself and calls only the system.

use super::*;
use std::io::{Cursor, Write as _};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows_sys::Wdk::System::Threading::{NtQueryInformationThread, ThreadNameInformation};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DeleteFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, EXCEPTION_RECORD,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32EnumProcessModules, K32GetModuleFileNameExW, K32GetModuleInformation, MODULEINFO,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, GetCurrentThreadStackLimits, Sleep,
};

const PATH_UNITS: usize = 1024;
const MAX_MODULES: usize = 1024;
/// A module's line: its path at up to three bytes a unit, and the numbers before it.
const LINE_BYTES: usize = PATH_UNITS * 3 + 128;

static PATH: Slot<[u16; PATH_UNITS]> = Slot(UnsafeCell::new([0; PATH_UNITS]));
static STACK: Slot<[u64; MAX_STACK_WORDS]> = Slot(UnsafeCell::new([0; MAX_STACK_WORDS]));
static MODULES: Slot<[HMODULE; MAX_MODULES]> = Slot(UnsafeCell::new([null_mut(); MAX_MODULES]));
static MODULE_PATH: Slot<[u16; PATH_UNITS]> = Slot(UnsafeCell::new([0; PATH_UNITS]));
static THREAD_NAME: Slot<[u64; 128]> = Slot(UnsafeCell::new([0; 128]));
static LINE: Slot<[u8; LINE_BYTES]> = Slot(UnsafeCell::new([0; LINE_BYTES]));

/// The id of the thread that claimed the one record of this process: 0 before any fault,
/// `RUN_ENDED` (no thread id) once the run is over.
static WRITER: AtomicU32 = AtomicU32::new(0);
const RUN_ENDED: u32 = u32::MAX;
static WRITTEN: AtomicBool = AtomicBool::new(false);
const WAIT_FOR_RECORD_MS: u32 = 2000;

/// Records where the process died: the first fatal exception writes one record to `file` and is
/// then handed on, so the process ends as it would have. Windows also shows the handler faults
/// that a plugin goes on to handle, so `forget_record` deletes the record of a run that ends
/// well. Installed once; the folder of `file` is made here.
pub(crate) fn install_crash_recorder(file: &std::path::Path) {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if store_path(file) {
            // SAFETY: a plain function that lives as long as the process.
            unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        }
    });
}

/// Copies `file` NUL-terminated into the handler's buffer; false when it does not fit.
fn store_path(file: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    // SAFETY: only `install_crash_recorder` writes it, once, before the handler exists.
    let buffer = unsafe { &mut *PATH.0.get() };
    let units = file.as_os_str().encode_wide().chain([0]);
    if units.clone().count() > PATH_UNITS {
        return false;
    }
    buffer
        .iter_mut()
        .zip(units)
        .for_each(|(to, unit)| *to = unit);
    true
}

/// The run ended well: deletes this process's record, if a handled fault left one, and lets no
/// later fault write another (Windows swallows those raised while the process unloads).
pub(super) fn forget_record() {
    WRITER.store(RUN_ENDED, Ordering::Release);
    WRITTEN.store(true, Ordering::Release);
    // SAFETY: `PATH` is NUL-terminated (empty when never stored, so the call fails harmlessly).
    unsafe { DeleteFileW((*PATH.0.get()).as_ptr()) };
}

/// What ends a process unless something handles it. Left out: C++ and CLR exceptions,
/// breakpoints and debugger output, which are ordinary traffic.
fn is_fatal(code: NTSTATUS) -> bool {
    matches!(
        code,
        EXCEPTION_ACCESS_VIOLATION
            | EXCEPTION_IN_PAGE_ERROR
            | EXCEPTION_ILLEGAL_INSTRUCTION
            | EXCEPTION_PRIV_INSTRUCTION
            | EXCEPTION_STACK_OVERFLOW
            | STATUS_STACK_BUFFER_OVERRUN
            // Array bounds, the seven floating-point codes, integer division and overflow.
            | EXCEPTION_ARRAY_BOUNDS_EXCEEDED..=EXCEPTION_INT_OVERFLOW
    )
}

unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid records; the last error is restored for a fault that the
    // interrupted code handles.
    let exception = &*(*info).ExceptionRecord;
    if is_fatal(exception.ExceptionCode) {
        let last_error = GetLastError();
        let thread = GetCurrentThreadId();
        match WRITER.compare_exchange(0, thread, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                write_record(exception, (*(*info).ContextRecord).Rsp);
                WRITTEN.store(true, Ordering::Release);
            }
            // This thread's own death must not cut the record short.
            Err(writer) if writer != thread => wait_for_record(),
            // A fault while writing: nobody would finish the record.
            Err(_) => {}
        }
        SetLastError(last_error);
    }
    EXCEPTION_CONTINUE_SEARCH
}

unsafe fn wait_for_record() {
    for _ in 0..WAIT_FOR_RECORD_MS {
        if WRITTEN.load(Ordering::Acquire) {
            break;
        }
        Sleep(1);
    }
}

/// Writes the record to the stored path; any failure just ends it early.
///
/// # Safety
/// By the thread that claimed `WRITER` only, after `store_path`.
unsafe fn write_record(exception: &EXCEPTION_RECORD, stack_pointer: u64) {
    let file = CreateFileW(
        (*PATH.0.get()).as_ptr(),
        GENERIC_WRITE,
        0,
        null(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if file == INVALID_HANDLE_VALUE {
        return;
    }
    let code = exception.ExceptionCode;
    let instruction = exception.ExceptionAddress as u64;
    // These two carry the data address they failed on.
    let has_address = matches!(code, EXCEPTION_ACCESS_VIOLATION | EXCEPTION_IN_PAGE_ERROR)
        && exception.NumberParameters >= 2;
    let stack = &mut *STACK.0.get();
    let words = copy_stack(stack_pointer, stack);
    let header = RecordHeader {
        magic: RECORD_MAGIC,
        version: RECORD_VERSION,
        signal: EXCEPTION_RECORD_SIGNAL,
        code,
        stack_words: words as u32,
        fault_address: if has_address {
            exception.ExceptionInformation[1] as u64
        } else {
            instruction
        },
        instruction,
        stack_pointer,
        thread: thread_name(),
    };
    if write_all(file, from_ref(&header).cast(), HEADER_BYTES)
        && write_all(file, stack.as_ptr().cast(), words * 8)
    {
        write_modules(file);
    }
    CloseHandle(file);
}

/// Copies the words from `stack_pointer` up to this thread's stack base, which are all mapped;
/// nothing when it points outside the stack.
unsafe fn copy_stack(stack_pointer: u64, into: &mut [u64; MAX_STACK_WORDS]) -> usize {
    let (mut low, mut high) = (0, 0);
    GetCurrentThreadStackLimits(&mut low, &mut high);
    let from = stack_pointer as usize;
    if !(low..high).contains(&from) {
        return 0;
    }
    let words = ((high - from) / 8).min(MAX_STACK_WORDS);
    std::ptr::copy_nonoverlapping(from as *const u8, into.as_mut_ptr().cast(), words * 8);
    words
}

/// The thread's name, cut to the field; empty when it has none. `GetThreadDescription` would
/// allocate, the query beneath it fills our buffer.
unsafe fn thread_name() -> [u8; THREAD_NAME_BYTES] {
    let mut name = [0; THREAD_NAME_BYTES];
    let buffer = &mut *THREAD_NAME.0.get();
    let status = NtQueryInformationThread(
        GetCurrentThread(),
        ThreadNameInformation,
        buffer.as_mut_ptr().cast(),
        std::mem::size_of_val(buffer) as u32,
        null_mut(),
    );
    let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
    if status >= 0 && !text.Buffer.is_null() {
        let units = std::slice::from_raw_parts(text.Buffer, usize::from(text.Length) / 2);
        for (byte, unit) in name.iter_mut().zip(units) {
            *byte = if (1..128).contains(unit) {
                *unit as u8
            } else {
                b'?'
            };
        }
    }
    name
}

/// One line per loaded module in the form of `/proc/self/maps`, which the reader parses: the
/// whole module counts as code from offset 0.
unsafe fn write_modules(file: HANDLE) {
    let process = GetCurrentProcess();
    let modules = &mut *MODULES.0.get();
    let mut needed = 0;
    let bytes = std::mem::size_of_val(modules) as u32;
    if K32EnumProcessModules(process, modules.as_mut_ptr(), bytes, &mut needed) == 0 {
        return;
    }
    let path = &mut *MODULE_PATH.0.get();
    let buffer = &mut *LINE.0.get();
    for module in modules.iter().take(needed as usize / size_of::<HMODULE>()) {
        let mut info: MODULEINFO = std::mem::zeroed();
        let info_bytes = size_of::<MODULEINFO>() as u32;
        if K32GetModuleInformation(process, *module, &mut info, info_bytes) == 0 {
            continue;
        }
        let units = K32GetModuleFileNameExW(process, *module, path.as_mut_ptr(), PATH_UNITS as u32);
        let start = info.lpBaseOfDll as u64;
        let end = start + u64::from(info.SizeOfImage);
        // In memory, no allocation; `LINE_BYTES` holds the longest line.
        let mut line = Cursor::new(&mut buffer[..]);
        let _ = write!(line, "{start:x}-{end:x} r-xp 00000000 00:00 0 ");
        for c in char::decode_utf16(path[..units as usize].iter().copied()) {
            let _ = write!(line, "{}", c.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        let _ = line.write_all(b"\n");
        let len = line.position() as usize;
        if !write_all(file, buffer.as_ptr(), len) {
            return;
        }
    }
}

unsafe fn write_all(file: HANDLE, from: *const u8, len: usize) -> bool {
    let mut wrote = 0;
    WriteFile(file, from, len as u32, &mut wrote, null_mut()) != 0 && wrote as usize == len
}
