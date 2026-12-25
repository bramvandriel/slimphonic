//! The app's resident memory, for the Top menu's readout. Linux reads
//! `/proc/self/statm`, Windows the working set; elsewhere there is no reading.

/// The resident-pages field of `/proc/self/statm` (its second).
#[cfg(target_os = "linux")]
pub(crate) fn parse_statm_resident_pages(text: &str) -> Option<u64> {
    text.split_whitespace().nth(1)?.parse().ok()
}

/// This process's resident set in MiB.
#[cfg(target_os = "linux")]
pub(crate) fn process_memory_mb() -> Option<f64> {
    let pages = parse_statm_resident_pages(&std::fs::read_to_string("/proc/self/statm").ok()?)?;
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (page > 0).then_some(pages as f64 * page as f64 / (1024.0 * 1024.0))
}

/// This process's working set (Windows' resident set) in MiB.
#[cfg(windows)]
pub(crate) fn process_memory_mb() -> Option<f64> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: an all-zero counters struct is valid and the call writes at most `cb` bytes
    // into it; the current-process pseudo handle needs no closing.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) };
    (ok != 0).then_some(counters.WorkingSetSize as f64 / (1024.0 * 1024.0))
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn process_memory_mb() -> Option<f64> {
    None
}
