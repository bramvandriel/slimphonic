//! Names in the order a person reads them: runs of digits compare as numbers
//! ("2.Claps" before "10.Synths"), letters without regard to case, as file
//! managers list folders. Every list of names the user sees sorts with it.

use std::cmp::Ordering;
use std::path::PathBuf;

/// `a` against `b` in natural order: digit runs by value (then by length,
/// so "02" follows "2"), everything else case-insensitively, and the plain
/// byte order last so two different names never compare equal.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (m, n) = (digit_run(&mut x), digit_run(&mut y));
                let by_value = m
                    .trim_start_matches('0')
                    .len()
                    .cmp(&n.trim_start_matches('0').len())
                    .then_with(|| m.trim_start_matches('0').cmp(n.trim_start_matches('0')))
                    .then_with(|| m.len().cmp(&n.len()));
                if by_value != Ordering::Equal {
                    return by_value;
                }
            }
            (Some(c), Some(d)) => {
                let by_letter = c.to_lowercase().cmp(d.to_lowercase());
                if by_letter != Ordering::Equal {
                    return by_letter;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn digit_run(chars: &mut std::iter::Peekable<std::str::Chars>) -> String {
    let mut run = String::new();
    while let Some(c) = chars.next_if(char::is_ascii_digit) {
        run.push(c);
    }
    run
}

/// Sorts `paths` in natural order, folder by folder down the path.
pub(crate) fn sort_paths(paths: &mut [PathBuf]) {
    paths.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_folders_read_in_number_order() {
        let mut names = vec![
            "1.Kicks",
            "10.Synths",
            "11.Build-upDrums",
            "12.Vocals",
            "13.Stabs",
            "2.Claps",
            "3.DrumLoops",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "1.Kicks",
                "2.Claps",
                "3.DrumLoops",
                "10.Synths",
                "11.Build-upDrums",
                "12.Vocals",
                "13.Stabs"
            ]
        );
    }

    #[test]
    fn case_numbers_inside_names_and_leading_zeros() {
        let mut names = vec![
            "kick 10.wav",
            "Kick 9.wav",
            "kick 2.wav",
            "Snare",
            "apple",
            "02",
            "2",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "2",
                "02",
                "apple",
                "kick 2.wav",
                "Kick 9.wav",
                "kick 10.wav",
                "Snare"
            ]
        );
        assert_eq!(
            natural_cmp("a", "A"),
            "a".cmp("A"),
            "never equal for different names"
        );
    }

    #[test]
    fn paths_sort_folder_by_folder() {
        let mut paths = vec![
            PathBuf::from("/lib/10.Synths/a.wav"),
            PathBuf::from("/lib/2.Claps/b.wav"),
            PathBuf::from("/lib/2.Claps/a 10.wav"),
            PathBuf::from("/lib/2.Claps/a 9.wav"),
        ];
        sort_paths(&mut paths);
        let names: Vec<_> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "/lib/2.Claps/a 9.wav",
                "/lib/2.Claps/a 10.wav",
                "/lib/2.Claps/b.wav",
                "/lib/10.Synths/a.wav"
            ]
        );
    }
}
