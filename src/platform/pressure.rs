//! How much other work competes for the CPU: Linux's pressure stall
//! information, the share of the last ten seconds in which some runnable task
//! waited for a CPU. Elsewhere there is no reading.

use std::path::Path;

/// `some avg10` of `/proc/pressure/cpu`, in percent; `None` without the file
/// (an older kernel, PSI off, another OS).
pub(crate) fn cpu_some_avg10() -> Option<f32> {
    cpu_some_avg10_in(Path::new("/proc/pressure/cpu"))
}

#[cfg(target_os = "linux")]
fn cpu_some_avg10_in(path: &Path) -> Option<f32> {
    parse_some_avg10(&std::fs::read_to_string(path).ok()?)
}

#[cfg(not(target_os = "linux"))]
fn cpu_some_avg10_in(_path: &Path) -> Option<f32> {
    None
}

/// The `avg10` of the `some` line: `some avg10=1.23 avg60=... total=...`.
fn parse_some_avg10(text: &str) -> Option<f32> {
    let line = text.lines().find(|l| l.starts_with("some "))?;
    line.split_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))?
        .parse()
        .ok()
        .filter(|v: &f32| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_some_line_s_avg10_is_read_and_anything_else_is_none() {
        let text = "some avg10=23.50 avg60=4.00 avg300=0.02 total=283755620\n\
                    full avg10=1.00 avg60=0.00 avg300=0.00 total=0\n";
        assert_eq!(parse_some_avg10(text), Some(23.5));
        assert_eq!(parse_some_avg10("full avg10=1.00\n"), None);
        assert_eq!(parse_some_avg10("some avg10=x avg60=0\n"), None);
        assert_eq!(parse_some_avg10(""), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_file_reads_none() {
        assert_eq!(
            cpu_some_avg10_in(Path::new("/nonexistent/pressure/cpu")),
            None
        );
    }
}
