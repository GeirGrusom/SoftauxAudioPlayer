//! A package's `CREDITS.toml`: the works of others the plugin contains.
//!
//! ```toml
//! [[work]]
//! name = "opuscule"
//! version = "0.2.2"
//! authors = ["..."]
//! licence = "MPL-2.0"
//! source = "https://crates.io/crates/opuscule/0.2.2"
//! notice = "..."
//! ```
//!
//! A work must have a name and a licence. The rest may be left out. The
//! file says whose work is inside the plugin; the plugin's own licence is
//! the package's `LICENSE`.

use serde::Deserialize;

/// The name of the file in a package.
pub const CREDITS: &str = "CREDITS.toml";

/// The most works one file may list.
pub const MAX_WORKS: usize = 2000;

/// A work a plugin contains.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Work {
    pub name: String,
    /// Empty for a work that states no version.
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// Its licence as it states it: an SPDX expression.
    pub licence: String,
    /// Where its source is.
    #[serde(default)]
    pub source: String,
    /// What its licence asks to be kept with a copy: a copyright line, or
    /// the licence's text where it is the work's own.
    #[serde(default)]
    pub notice: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    work: Vec<Work>,
}

/// Why a `CREDITS.toml` was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CreditsError {
    #[error("{CREDITS} is not valid: {0}")]
    Syntax(String),
    /// `place` counts the works from one.
    #[error("{CREDITS}: work {place} has no {field}")]
    Missing { place: usize, field: &'static str },
    #[error("{CREDITS} lists {count} works; the limit is {limit}")]
    TooMany { count: usize, limit: usize },
}

/// Reads the text of a `CREDITS.toml`. The works come in the file's order.
pub fn parse(text: &str) -> Result<Vec<Work>, CreditsError> {
    let file: File =
        toml::from_str(text).map_err(|error| CreditsError::Syntax(error.message().to_owned()))?;
    if file.work.len() > MAX_WORKS {
        return Err(CreditsError::TooMany {
            count: file.work.len(),
            limit: MAX_WORKS,
        });
    }
    for (index, work) in file.work.iter().enumerate() {
        for (field, value) in [("name", &work.name), ("licence", &work.licence)] {
            if value.trim().is_empty() {
                return Err(CreditsError::Missing {
                    place: index + 1,
                    field,
                });
            }
        }
    }
    Ok(file.work)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPUSCULE: &str = r#"
[[work]]
name = "opuscule"
version = "0.2.2"
authors = ["A. Author", "B. Author"]
licence = "MPL-2.0"
source = "https://crates.io/crates/opuscule/0.2.2"
notice = "Copyright the authors"
"#;

    // nornheim: SOFT-148/AC5
    #[test]
    fn work_is_read_with_each_of_its_fields() {
        assert_eq!(
            parse(OPUSCULE).unwrap(),
            [Work {
                name: "opuscule".into(),
                version: "0.2.2".into(),
                authors: vec!["A. Author".into(), "B. Author".into()],
                licence: "MPL-2.0".into(),
                source: "https://crates.io/crates/opuscule/0.2.2".into(),
                notice: "Copyright the authors".into(),
            }]
        );
    }

    // nornheim: SOFT-148/AC5
    #[test]
    fn work_with_only_a_name_and_a_licence_has_the_rest_empty() {
        let works = parse("[[work]]\nname = \"tiny\"\nlicence = \"MIT\"").unwrap();

        assert_eq!(
            works,
            [Work {
                name: "tiny".into(),
                licence: "MIT".into(),
                ..Work::default()
            }]
        );
    }

    // nornheim: SOFT-148/AC5
    #[test]
    fn works_come_in_the_order_of_the_file() {
        let text =
            "[[work]]\nname = \"b\"\nlicence = \"MIT\"\n[[work]]\nname = \"a\"\nlicence = \"ISC\"";

        let names: Vec<String> = parse(text)
            .unwrap()
            .into_iter()
            .map(|work| work.name)
            .collect();

        assert_eq!(names, ["b", "a"]);
    }

    // nornheim: SOFT-148/AC5
    #[test]
    fn empty_file_lists_no_works() {
        assert_eq!(parse("").unwrap(), []);
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn work_without_a_licence_is_refused_naming_its_place_and_the_field() {
        let text =
            "[[work]]\nname = \"a\"\nlicence = \"MIT\"\n[[work]]\nname = \"b\"\nlicence = \" \"";

        assert_eq!(
            parse(text),
            Err(CreditsError::Missing {
                place: 2,
                field: "licence"
            })
        );
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn work_with_a_blank_name_is_refused_naming_its_place_and_the_field() {
        assert_eq!(
            parse("[[work]]\nname = \"\"\nlicence = \"MIT\""),
            Err(CreditsError::Missing {
                place: 1,
                field: "name"
            })
        );
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn field_the_file_does_not_have_is_refused_naming_it() {
        let error =
            parse("[[work]]\nname = \"a\"\nlicence = \"MIT\"\nhomepage = \"x\"").unwrap_err();

        assert!(
            matches!(error, CreditsError::Syntax(ref message) if message.contains("homepage")),
            "{error}"
        );
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn text_that_is_not_toml_is_refused_naming_the_file() {
        let error = parse("[[work").unwrap_err();

        assert!(
            error.to_string().starts_with("CREDITS.toml is not valid: "),
            "{error}"
        );
    }

    // nornheim: SOFT-148/AC8
    #[test]
    fn more_works_than_the_limit_are_refused_naming_the_count_and_the_limit() {
        let text = "[[work]]\nname = \"a\"\nlicence = \"MIT\"\n".repeat(MAX_WORKS + 1);

        assert_eq!(
            parse(&text),
            Err(CreditsError::TooMany {
                count: MAX_WORKS + 1,
                limit: MAX_WORKS
            })
        );
    }
}
