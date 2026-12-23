//! How many cores are worth running real-time audio workers on: performance
//! cores only (an efficiency core would make a slow worker the critical
//! path), and physical cores, not SMT siblings. Linux reads sysfs, Windows
//! the processor records; elsewhere half the logical CPUs stands in.

#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
use std::path::Path;

/// Half the logical CPUs, at least 1: the guess when nothing better is known.
fn guess_from_parallelism() -> usize {
    let logical = std::thread::available_parallelism().map_or(2, |n| n.get());
    (logical / 2).max(1)
}

/// Read once: the topology does not change while the app runs, and the GUI
/// asks every frame.
pub(crate) fn performance_cores() -> usize {
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CORES.get_or_init(|| performance_cores_in(Path::new("/sys")))
}

/// `sysfs_root` is `/sys`, or a fixture tree in tests.
#[cfg(target_os = "linux")]
pub(crate) fn performance_cores_in(sysfs_root: &Path) -> usize {
    let cpu_dir = sysfs_root.join("devices/system/cpu");
    let siblings_of = |cpu: usize| {
        std::fs::read_to_string(cpu_dir.join(format!("cpu{cpu}/topology/core_cpus_list")))
            .ok()
            .map(|s| s.trim().to_string())
    };
    // Intel hybrid: the P-core PMU lists exactly the performance CPUs.
    if let Ok(list) = std::fs::read_to_string(sysfs_root.join("devices/cpu_core/cpus")) {
        let cpus = parse_cpu_list(&list);
        if !cpus.is_empty() {
            // A CPU without a topology file counts as a core of its own.
            let cores: BTreeSet<String> = cpus
                .iter()
                .map(|&cpu| siblings_of(cpu).unwrap_or_else(|| format!("cpu{cpu}")))
                .collect();
            return cores.len();
        }
    }
    let mut cores = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(&cpu_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(cpu) = name
                .to_str()
                .and_then(|n| n.strip_prefix("cpu"))
                .and_then(|n| n.parse::<usize>().ok())
            else {
                continue;
            };
            if let Some(siblings) = siblings_of(cpu) {
                cores.insert(siblings);
            }
        }
    }
    if cores.is_empty() {
        guess_from_parallelism()
    } else {
        cores.len()
    }
}

#[cfg(windows)]
pub(crate) fn performance_cores_in(_sysfs_root: &Path) -> usize {
    cores_in_the_highest_class(&efficiency_classes())
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn performance_cores_in(_sysfs_root: &Path) -> usize {
    guess_from_parallelism()
}

/// `classes` holds one efficiency class per physical core; a higher class is
/// a faster core, and equal cores share one class.
#[cfg(any(windows, test))]
fn cores_in_the_highest_class(classes: &[u8]) -> usize {
    match classes.iter().max() {
        Some(top) => classes.iter().filter(|class| *class == top).count(),
        None => guess_from_parallelism(),
    }
}

/// The efficiency class of every physical core; empty when Windows does not
/// answer.
#[cfg(windows)]
fn efficiency_classes() -> Vec<u8> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut len = 0;
    // SAFETY: a null buffer of length 0 only asks for the needed length.
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len)
    };
    // `u64`s, for the records' alignment.
    let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
    let records = buffer.as_mut_ptr().cast::<u8>();
    // SAFETY: the buffer holds at least `len` bytes.
    let filled = unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, records.cast(), &mut len)
    } != 0;
    let mut classes = Vec::new();
    let mut offset = 0;
    while filled && offset < len as usize {
        // SAFETY: Windows wrote whole records up to `len`, each `Size` bytes
        // long. Read by field: a record may be shorter than the Rust struct.
        unsafe {
            let record = records
                .add(offset)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
            classes.push((*record).Anonymous.Processor.EfficiencyClass);
            offset += (*record).Size as usize;
        }
    }
    classes
}

/// A sysfs cpulist: comma-separated numbers and `a-b` ranges (`0-3,8,10-11`).
/// Malformed parts are skipped.
#[cfg(target_os = "linux")]
fn parse_cpu_list(list: &str) -> Vec<usize> {
    let mut cpus = Vec::new();
    for part in list.trim().split(',') {
        let part = part.trim();
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                    cpus.extend(a..=b);
                }
            }
            None => cpus.extend(part.parse::<usize>()),
        }
    }
    cpus
}

#[cfg(test)]
mod class_tests {
    use super::*;

    #[test]
    fn only_the_cores_of_the_highest_class_count() {
        let hybrid = [[1; 6].as_slice(), &[0; 8]].concat();
        for (classes, cores) in [
            (vec![0; 8], 8),
            (hybrid, 6),
            (vec![0], 1),
            (vec![], guess_from_parallelism()),
        ] {
            assert_eq!(cores_in_the_highest_class(&classes), cores, "{classes:?}");
        }
    }

    /// The walk over the real records finds cores and stops at their end.
    #[cfg(windows)]
    #[test]
    fn windows_lists_between_one_core_and_one_per_logical_cpu() {
        let cores = efficiency_classes().len();
        println!("{cores} cores, {} performance cores", performance_cores());
        assert!((1..=std::thread::available_parallelism().unwrap().get()).contains(&cores));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A temp sysfs tree: `cpus[i]` is cpu i's `core_cpus_list`.
    fn fixture(name: &str, hybrid_list: Option<&str>, cpus: &[&str]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("slim-cpu-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        if let Some(list) = hybrid_list {
            std::fs::create_dir_all(root.join("devices/cpu_core")).unwrap();
            std::fs::write(root.join("devices/cpu_core/cpus"), list).unwrap();
        }
        for (i, siblings) in cpus.iter().enumerate() {
            let dir = root.join(format!("devices/system/cpu/cpu{i}/topology"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("core_cpus_list"), format!("{siblings}\n")).unwrap();
        }
        std::fs::create_dir_all(root.join("devices/system/cpu/cpufreq")).unwrap();
        root
    }

    #[test]
    fn a_cpu_list_parses_ranges_and_single_numbers() {
        assert_eq!(parse_cpu_list("0-3,8,10-11\n"), vec![0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_cpu_list("5"), vec![5]);
        assert!(parse_cpu_list("").is_empty());
        assert!(parse_cpu_list("x-y,,z").is_empty());
    }

    #[test]
    fn a_hybrid_intel_tree_counts_only_the_performance_cores() {
        // 6 P-cores with SMT (cpus 0-11) and 4 E-cores (cpus 12-15).
        let mut siblings: Vec<String> =
            (0..6).map(|c| format!("{},{}", 2 * c, 2 * c + 1)).collect();
        siblings = siblings
            .iter()
            .flat_map(|s| [s.clone(), s.clone()])
            .collect();
        siblings.extend((12..16).map(|c| c.to_string()));
        let refs: Vec<&str> = siblings.iter().map(String::as_str).collect();
        let root = fixture("hybrid", Some("0-11\n"), &refs);
        assert_eq!(performance_cores_in(&root), 6);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_plain_smt_tree_counts_physical_cores() {
        let siblings: Vec<String> = (0..16)
            .map(|i| format!("{},{}", i % 8, i % 8 + 8))
            .collect();
        let refs: Vec<&str> = siblings.iter().map(String::as_str).collect();
        let root = fixture("smt", None, &refs);
        assert_eq!(performance_cores_in(&root), 8);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tree_without_files_falls_back_to_half_the_logical_cpus() {
        let root = fixture("empty", None, &[]);
        assert_eq!(performance_cores_in(&root), guess_from_parallelism());
        assert_eq!(
            performance_cores_in(&root.join("does-not-exist")),
            guess_from_parallelism()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_real_machine_reports_at_least_one_core() {
        assert!(performance_cores() >= 1);
    }
}
