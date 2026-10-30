//! The app's resident memory, for the Top menu's readout. Linux reads
//! `/proc/self/statm`; elsewhere there is no reading.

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
    (page > 0).then(|| pages as f64 * page as f64 / (1024.0 * 1024.0))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn process_memory_mb() -> Option<f64> {
    None
}
