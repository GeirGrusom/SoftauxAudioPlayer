//! Makes the player's credits: the crates it is built from, out of Cargo's
//! dependency graph, and the other works it carries, grouped by licence.
//!
//! The build script uses this, and so do the tests in `tests/credits_list.rs`,
//! which is why nothing here reads a file or runs a program.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde_json::Value;

/// A work the player contains that is not the project's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub name: String,
    pub version: String,
    pub authors: Vec<String>,
    /// Its licence as it states it: an SPDX expression.
    pub licence: String,
    /// Its copyright line, where the list has one.
    pub notice: String,
}

/// A licence and the works under it, by their places in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub licence: String,
    pub works: Vec<usize>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The crates built into the package `root`, from what `cargo metadata`
/// printed: every crate reached from it by ordinary dependencies, without
/// the workspace's own. Dependencies of tests and of build scripts are not
/// in the program, and neither is what a procedural macro is built from.
pub fn crates(metadata: &Value, root: &str) -> Result<Vec<Work>, String> {
    let packages: BTreeMap<&str, &Value> = list(metadata, "packages")
        .iter()
        .map(|package| (text(package, "id"), package))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata
        .get("resolve")
        .map(|resolve| list(resolve, "nodes"))
        .unwrap_or_default()
        .iter()
        .map(|node| (text(node, "id"), node))
        .collect();
    let start = packages
        .values()
        .find(|package| text(package, "name") == root && package["source"].is_null())
        .map(|package| text(package, "id"))
        .ok_or_else(|| format!("the dependency graph has no package `{root}`"))?;

    let mut reached = BTreeSet::new();
    let mut ahead = vec![start];
    while let Some(id) = ahead.pop() {
        if !reached.insert(id) {
            continue;
        }
        let is_macro = packages.get(id).is_some_and(|package| {
            list(package, "targets").iter().any(|target| {
                list(target, "kind")
                    .iter()
                    .any(|kind| kind.as_str() == Some("proc-macro"))
            })
        });
        if is_macro {
            continue;
        }
        let Some(node) = nodes.get(id) else { continue };
        for dependency in list(node, "deps") {
            let ordinary = list(dependency, "dep_kinds")
                .iter()
                .any(|kind| kind["kind"].is_null());
            if ordinary {
                ahead.push(text(dependency, "pkg"));
            }
        }
    }

    let mut works: Vec<Work> = reached
        .into_iter()
        .filter_map(|id| packages.get(id))
        .filter(|package| !package["source"].is_null())
        .map(|package| Work {
            name: text(package, "name").to_owned(),
            version: text(package, "version").to_owned(),
            authors: list(package, "authors")
                .iter()
                .filter_map(Value::as_str)
                .map(without_address)
                .filter(|author| !author.is_empty())
                .collect(),
            licence: text(package, "license").to_owned(),
            notice: String::new(),
        })
        .collect();
    works.sort_by_key(|work| (work.name.to_lowercase(), work.version.clone()));
    Ok(works)
}

/// An author as Cargo has it, `Name <address>`, without the address.
fn without_address(author: &str) -> String {
    author
        .split('<')
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The works named in `works.toml`.
pub fn named(file: &str) -> Result<Vec<Work>, String> {
    let table: toml::Table = file
        .parse()
        .map_err(|error| format!("works.toml is not valid: {error}"))?;
    let entries = table
        .get("work")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    entries
        .iter()
        .map(|entry| {
            let field = |key: &str| {
                entry
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("a work in works.toml has no `{key}`"))
            };
            Ok(Work {
                name: field("name")?,
                version: field("version")?,
                authors: entry
                    .get("authors")
                    .and_then(toml::Value::as_array)
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                licence: field("licence")?,
                notice: field("notice")?,
            })
        })
        .collect()
}

/// A licence expression: one licence, a choice, or several together.
#[derive(Debug, PartialEq, Eq)]
enum Terms {
    Licence(String),
    Any(Vec<Terms>),
    All(Vec<Terms>),
}

/// Reads an SPDX expression. Cargo also lets a choice be written with a
/// slash, as older crates do.
fn terms(expression: &str) -> Result<Terms, String> {
    let spaced = expression
        .replace('(', " ( ")
        .replace(')', " ) ")
        .replace('/', " OR ");
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let mut at = 0;
    let read = choice(&words, &mut at)?;
    if at == words.len() {
        Ok(read)
    } else {
        Err(format!("`{expression}` is not a licence expression"))
    }
}

fn choice(words: &[&str], at: &mut usize) -> Result<Terms, String> {
    let mut parts = vec![together(words, at)?];
    while words
        .get(*at)
        .is_some_and(|word| word.eq_ignore_ascii_case("or"))
    {
        *at += 1;
        parts.push(together(words, at)?);
    }
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        Terms::Any(parts)
    })
}

fn together(words: &[&str], at: &mut usize) -> Result<Terms, String> {
    let mut parts = vec![one(words, at)?];
    while words
        .get(*at)
        .is_some_and(|word| word.eq_ignore_ascii_case("and"))
    {
        *at += 1;
        parts.push(one(words, at)?);
    }
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        Terms::All(parts)
    })
}

fn one(words: &[&str], at: &mut usize) -> Result<Terms, String> {
    let is_name = |word: &str| {
        !["(", ")"].contains(&word)
            && !["or", "and", "with"]
                .iter()
                .any(|keyword| word.eq_ignore_ascii_case(keyword))
    };
    match words.get(*at) {
        Some(&"(") => {
            *at += 1;
            let inner = choice(words, at)?;
            if words.get(*at) == Some(&")") {
                *at += 1;
                Ok(inner)
            } else {
                Err("a bracket of the licence expression is not closed".to_owned())
            }
        }
        Some(word) if is_name(word) => {
            let mut licence = (*word).to_owned();
            *at += 1;
            if words
                .get(*at)
                .is_some_and(|word| word.eq_ignore_ascii_case("with"))
            {
                match words.get(*at + 1) {
                    Some(exception) if is_name(exception) => {
                        licence = format!("{licence} WITH {exception}");
                        *at += 2;
                    }
                    _ => return Err("WITH is not followed by an exception".to_owned()),
                }
            }
            Ok(Terms::Licence(licence))
        }
        _ => Err("a licence is missing from the licence expression".to_owned()),
    }
}

/// The licences of an expression a work is listed under: those with a text.
/// `None` when the expression cannot be met with the texts there are: no
/// licence of a choice has one, or one of several together lacks it.
fn listed(terms: &Terms, has_text: &dyn Fn(&str) -> bool) -> Option<Vec<String>> {
    match terms {
        Terms::Licence(licence) => has_text(licence).then(|| vec![licence.clone()]),
        Terms::Any(parts) => {
            let found: Vec<String> = parts
                .iter()
                .filter_map(|part| listed(part, has_text))
                .flatten()
                .collect();
            (!found.is_empty()).then_some(found)
        }
        Terms::All(parts) => parts
            .iter()
            .map(|part| listed(part, has_text))
            .collect::<Option<Vec<_>>>()
            .map(|found| found.into_iter().flatten().collect()),
    }
}

/// The works by licence. A work offered under a choice of licences is under
/// each that has a text, and a licence the player has no text for is one it
/// does not take the work under.
pub fn by_licence(works: &[Work], has_text: &dyn Fn(&str) -> bool) -> Result<Vec<Group>, String> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (place, work) in works.iter().enumerate() {
        let named = format!("{} {}", work.name, work.version);
        let terms = terms(&work.licence).map_err(|error| format!("{}: {error}", named.trim()))?;
        let licences = listed(&terms, has_text).ok_or_else(|| {
            format!(
                "{} is under `{}`, and the credits have no licence text for it",
                named.trim(),
                work.licence
            )
        })?;
        for licence in licences {
            let works = groups.entry(licence).or_default();
            if works.last() != Some(&place) {
                works.push(place);
            }
        }
    }
    Ok(groups
        .into_iter()
        .map(|(licence, works)| Group { licence, works })
        .collect())
}

/// The Rust source of the list: `WORKS` and `LICENCES`, as `src/credits.rs`
/// declares them. `text_of` gives the Rust expression for a licence's text.
pub fn source(works: &[Work], groups: &[Group], text_of: &dyn Fn(&str) -> String) -> String {
    let mut out = String::from("pub static WORKS: &[Work] = &[\n");
    for work in works {
        let _ = writeln!(
            out,
            "    Work {{ name: {:?}, version: {:?}, authors: &{:?}, licence: {:?}, notice: {:?} }},",
            work.name, work.version, work.authors, work.licence, work.notice
        );
    }
    out.push_str("];\n\npub static LICENCES: &[Licence] = &[\n");
    for group in groups {
        let _ = writeln!(
            out,
            "    Licence {{ id: {:?}, text: {}, works: &{:?} }},",
            group.licence,
            text_of(&group.licence),
            group.works
        );
    }
    out.push_str("];\n");
    out
}

/// The list as a text file, for a copy of the player to carry: each licence
/// with the works under it and then its text. `text_of` gives a licence's
/// text.
pub fn as_text(works: &[Work], groups: &[Group], text_of: &dyn Fn(&str) -> String) -> String {
    let mut out = String::from(
        "Softaux Audio Player contains the works below, each under the licence it is\n\
         listed under. A work offered under a choice of licences is listed under each\n\
         the player takes it under.\n",
    );
    for group in groups {
        let _ = write!(
            out,
            "\n\n{}\n{}\n\n",
            group.licence,
            "=".repeat(group.licence.len())
        );
        for work in group.works.iter().filter_map(|place| works.get(*place)) {
            let by = if work.notice.is_empty() {
                work.authors.join(", ")
            } else {
                work.notice.clone()
            };
            let name = format!("{} {}", work.name, work.version);
            if by.is_empty() {
                let _ = writeln!(out, "{}", name.trim());
            } else {
                let _ = writeln!(out, "{}: {by}", name.trim());
            }
        }
        let _ = write!(out, "\n{}\n", text_of(&group.licence).trim_end());
    }
    out
}
