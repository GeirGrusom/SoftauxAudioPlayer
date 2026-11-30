//! Natural ordering of paths: numbers in names are compared by value, so
//! "Track 2" comes before "Track 10" and a numbered album plays in order.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::path::Path;

/// A name cut into runs of digits and runs of everything else.
fn runs(name: &str) -> impl Iterator<Item = (bool, &str)> {
    let mut rest = name;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let digits = first.is_ascii_digit();
        let end = rest
            .find(|character: char| character.is_ascii_digit() != digits)
            .unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        rest = after;
        Some((digits, run))
    })
}

/// Compares two runs of digits by the number they spell, however long.
fn compare_numbers(a: &str, b: &str) -> Ordering {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Compares two file or folder names: numbers by value, text without regard
/// to case. Names that differ only in case or in leading zeros are still
/// told apart, so that the order is the same every time.
pub fn compare_names(a: &OsStr, b: &OsStr) -> Ordering {
    let (text_a, text_b) = (a.to_string_lossy(), b.to_string_lossy());
    let (mut runs_a, mut runs_b) = (runs(&text_a), runs(&text_b));
    loop {
        let ordering = match (runs_a.next(), runs_b.next()) {
            (None, None) => break,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some((true, a)), Some((true, b))) => compare_numbers(a, b),
            // A number comes before text, as "2" does before "a".
            (Some((true, _)), Some((false, _))) => Ordering::Less,
            (Some((false, _)), Some((true, _))) => Ordering::Greater,
            (Some((false, a)), Some((false, b))) => a
                .chars()
                .flat_map(char::to_lowercase)
                .cmp(b.chars().flat_map(char::to_lowercase)),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    a.cmp(b)
}

/// Compares two paths folder by folder, each name as [`compare_names`] does.
pub fn compare_paths(a: &Path, b: &Path) -> Ordering {
    let (mut parts_a, mut parts_b) = (a.components(), b.components());
    loop {
        match (parts_a.next(), parts_b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) => {
                let ordering = compare_names(a.as_os_str(), b.as_os_str());
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut names: Vec<&str>) -> Vec<&str> {
        names.sort_by(|a, b| compare_names(OsStr::new(a), OsStr::new(b)));
        names
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn numbers_in_names_are_ordered_by_value() {
        assert_eq!(
            sorted(vec!["Track 10.flac", "Track 2.flac", "Track 1.flac"]),
            ["Track 1.flac", "Track 2.flac", "Track 10.flac"]
        );
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn numbers_with_leading_zeros_are_ordered_by_value() {
        assert_eq!(
            sorted(vec!["010 c", "9 b", "0008 a"]),
            ["0008 a", "9 b", "010 c"]
        );
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn numbers_too_long_for_an_integer_are_ordered_by_value() {
        assert_eq!(
            sorted(vec![
                "100000000000000000000000000000",
                "99999999999999999999999999999"
            ]),
            [
                "99999999999999999999999999999",
                "100000000000000000000000000000"
            ]
        );
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn text_is_ordered_without_regard_to_case() {
        assert_eq!(
            sorted(vec!["beta", "Gamma", "alpha", "Ålesund"]),
            ["alpha", "beta", "Gamma", "Ålesund"]
        );
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn names_that_differ_only_in_case_have_a_fixed_order() {
        assert_eq!(sorted(vec!["a.flac", "A.flac"]), ["A.flac", "a.flac"]);
    }

    // nornheim: SOFT-24/AC3
    #[test]
    fn paths_are_ordered_folder_by_folder() {
        let mut paths = vec![
            Path::new("/music/Disc 10/1.flac"),
            Path::new("/music/Disc 2/10.flac"),
            Path::new("/music/Disc 2/9.flac"),
        ];

        paths.sort_by(|a, b| compare_paths(a, b));

        assert_eq!(
            paths,
            [
                Path::new("/music/Disc 2/9.flac"),
                Path::new("/music/Disc 2/10.flac"),
                Path::new("/music/Disc 10/1.flac"),
            ]
        );
    }
}
