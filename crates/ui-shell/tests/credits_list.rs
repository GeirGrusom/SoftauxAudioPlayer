//! The list of works for the credits: how the build makes it from Cargo's
//! dependency graph, and what the player has compiled in.

#[path = "../build/credits.rs"]
mod making;

use making::{Group, Work};
use serde_json::{Value, json};
use softaux_ui_shell::credits;

/// A package of the graph. One with no source is the workspace's own.
fn package(name: &str, licence: &str, registry: bool, kind: &str) -> Value {
    json!({
        "id": name,
        "name": name,
        "version": "1.0.0",
        "authors": [format!("{name} authors <someone@example.org>")],
        "license": licence,
        "source": if registry { json!("registry+https://example.org") } else { Value::Null },
        "targets": [{ "kind": [kind] }],
    })
}

/// What a package depends on: each by name and kind, where an ordinary
/// dependency has no kind.
fn node(name: &str, dependencies: &[(&str, Option<&str>)]) -> Value {
    let deps: Vec<Value> = dependencies
        .iter()
        .map(|(pkg, kind)| json!({ "pkg": pkg, "dep_kinds": [{ "kind": kind }] }))
        .collect();
    json!({ "id": name, "deps": deps })
}

/// A player that depends on `direct`, which depends on `indirect`; with a
/// crate for its tests, one for its build script, and a macro that is
/// built from `macro-part`. `beside` is in the lock file for another
/// program of the workspace.
fn graph() -> Value {
    json!({
        "packages": [
            package("player", "GPL-3.0-only", false, "bin"),
            package("own-part", "GPL-3.0-only", false, "lib"),
            package("direct", "MIT", true, "lib"),
            package("indirect", "MIT OR Apache-2.0", true, "lib"),
            package("for-tests", "MIT", true, "lib"),
            package("for-build", "MIT", true, "lib"),
            package("macro", "MIT", true, "proc-macro"),
            package("macro-part", "MIT", true, "lib"),
            package("beside", "MIT", true, "lib"),
        ],
        "resolve": { "nodes": [
            node("player", &[
                ("own-part", None),
                ("direct", None),
                ("for-tests", Some("dev")),
                ("for-build", Some("build")),
                ("macro", None),
            ]),
            node("own-part", &[]),
            node("direct", &[("indirect", None)]),
            node("indirect", &[]),
            node("for-tests", &[]),
            node("for-build", &[]),
            node("macro", &[("macro-part", None)]),
            node("macro-part", &[]),
            node("beside", &[]),
        ]},
    })
}

fn names(works: &[Work]) -> Vec<&str> {
    works.iter().map(|work| work.name.as_str()).collect()
}

fn work(name: &str, licence: &str) -> Work {
    Work {
        name: name.into(),
        version: "1.0.0".into(),
        authors: Vec::new(),
        licence: licence.into(),
        notice: String::new(),
    }
}

/// The licences that have a text, in these tests.
fn has_text(licence: &str) -> bool {
    [
        "MIT",
        "Apache-2.0",
        "Apache-2.0 WITH LLVM-exception",
        "Unicode-3.0",
    ]
    .contains(&licence)
}

/// The groups as licence and names.
fn grouped(works: &[Work]) -> Vec<(String, Vec<&str>)> {
    making::by_licence(works, &has_text)
        .unwrap()
        .into_iter()
        .map(
            |Group {
                 licence,
                 works: places,
             }| {
                let names = places
                    .iter()
                    .map(|place| works[*place].name.as_str())
                    .collect();
                (licence, names)
            },
        )
        .collect()
}

// nornheim: SOFT-147/AC6
#[test]
fn crates_of_a_graph_are_those_the_player_reaches_by_ordinary_dependencies() {
    let works = making::crates(&graph(), "player").unwrap();

    assert_eq!(names(&works), ["direct", "indirect", "macro"]);
}

// nornheim: SOFT-147/AC6
#[test]
fn crate_of_a_graph_has_its_version_authors_and_licence_expression() {
    let works = making::crates(&graph(), "player").unwrap();

    assert_eq!(
        works[1],
        Work {
            name: "indirect".into(),
            version: "1.0.0".into(),
            authors: vec!["indirect authors".into()],
            licence: "MIT OR Apache-2.0".into(),
            notice: String::new(),
        }
    );
}

// nornheim: SOFT-147/AC2
#[test]
fn crate_added_to_the_players_dependencies_is_in_the_list() {
    let mut graph = graph();
    graph["packages"]
        .as_array_mut()
        .unwrap()
        .push(package("added", "MIT", true, "lib"));
    graph["resolve"]["nodes"][0]["deps"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "pkg": "added", "dep_kinds": [{ "kind": null }] }));
    graph["resolve"]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(node("added", &[]));

    let works = making::crates(&graph, "player").unwrap();

    assert_eq!(names(&works), ["added", "direct", "indirect", "macro"]);
}

// nornheim: SOFT-147/AC6
#[test]
fn graph_without_the_player_is_refused_naming_the_package() {
    let error = making::crates(&graph(), "softaux-player").unwrap_err();

    assert_eq!(
        error,
        "the dependency graph has no package `softaux-player`"
    );
}

// nornheim: SOFT-147/AC5
#[test]
fn crate_under_a_choice_of_licences_is_under_each_that_has_a_text() {
    let works = [work("either", "MIT OR Apache-2.0"), work("one", "MIT")];

    assert_eq!(
        grouped(&works),
        [
            ("Apache-2.0".to_owned(), vec!["either"]),
            ("MIT".to_owned(), vec!["either", "one"]),
        ]
    );
}

// nornheim: SOFT-147/AC5
#[test]
fn crate_with_a_choice_written_with_a_slash_is_under_each_licence() {
    let works = [work("older", "MIT/Apache-2.0")];

    assert_eq!(
        grouped(&works),
        [
            ("Apache-2.0".to_owned(), vec!["older"]),
            ("MIT".to_owned(), vec!["older"]),
        ]
    );
}

// nornheim: SOFT-147/AC5
#[test]
fn crate_under_a_choice_is_left_out_of_a_licence_that_has_no_text() {
    let works = [work("either", "Unlicense OR MIT")];

    assert_eq!(grouped(&works), [("MIT".to_owned(), vec!["either"])]);
}

// nornheim: SOFT-147/AC5
#[test]
fn crate_under_two_licences_together_is_under_both() {
    let works = [work("both", "(MIT OR Apache-2.0) AND Unicode-3.0")];

    assert_eq!(
        grouped(&works),
        [
            ("Apache-2.0".to_owned(), vec!["both"]),
            ("MIT".to_owned(), vec!["both"]),
            ("Unicode-3.0".to_owned(), vec!["both"]),
        ]
    );
}

// nornheim: SOFT-147/AC5
#[test]
fn licence_with_an_exception_is_a_group_of_its_own() {
    let works = [work("runtime", "Apache-2.0 WITH LLVM-exception")];

    assert_eq!(
        grouped(&works),
        [("Apache-2.0 WITH LLVM-exception".to_owned(), vec!["runtime"])]
    );
}

// nornheim: SOFT-147/AC8
#[test]
fn crate_under_a_licence_with_no_text_is_refused_naming_the_crate_and_the_licence() {
    let works = [work("one", "MIT"), work("odd", "EUPL-1.2")];

    let error = making::by_licence(&works, &has_text).unwrap_err();

    assert_eq!(
        error,
        "odd 1.0.0 is under `EUPL-1.2`, and the credits have no licence text for it"
    );
}

// nornheim: SOFT-147/AC8
#[test]
fn crate_under_two_licences_together_is_refused_when_one_has_no_text() {
    let works = [work("both", "MIT AND EUPL-1.2")];

    let error = making::by_licence(&works, &has_text).unwrap_err();

    assert_eq!(
        error,
        "both 1.0.0 is under `MIT AND EUPL-1.2`, and the credits have no licence text for it"
    );
}

// nornheim: SOFT-147/AC4
#[test]
fn work_named_in_the_works_file_has_its_notice_and_licence() {
    let file = r#"
        [[work]]
        name = "A font"
        version = "2.1"
        authors = ["Its makers"]
        licence = "OFL-1.1"
        notice = "Copyright 2019 Its makers"
    "#;

    assert_eq!(
        making::named(file).unwrap(),
        [Work {
            name: "A font".into(),
            version: "2.1".into(),
            authors: vec!["Its makers".into()],
            licence: "OFL-1.1".into(),
            notice: "Copyright 2019 Its makers".into(),
        }]
    );
}

// nornheim: SOFT-147/AC4
#[test]
fn work_in_the_works_file_without_a_licence_is_refused_naming_the_field() {
    let file = r#"
        [[work]]
        name = "A font"
        version = ""
        notice = ""
    "#;

    assert_eq!(
        making::named(file).unwrap_err(),
        "a work in works.toml has no `licence`"
    );
}

// nornheim: SOFT-147/AC6
#[test]
fn source_of_the_list_declares_each_work_and_each_licence_with_its_text() {
    let works = [work("one", "MIT")];
    let groups = making::by_licence(&works, &has_text).unwrap();

    let source = making::source(&works, &groups, &|licence| format!("text!({licence:?})"));

    assert_eq!(
        source,
        "pub static WORKS: &[Work] = &[\n    \
         Work { name: \"one\", version: \"1.0.0\", authors: &[], licence: \"MIT\", notice: \"\" },\n\
         ];\n\n\
         pub static LICENCES: &[Licence] = &[\n    \
         Licence { id: \"MIT\", text: text!(\"MIT\"), works: &[0] },\n\
         ];\n"
    );
}

/// The works the player has under a licence, by name.
fn under(licence: &str) -> Vec<&'static str> {
    credits::LICENCES
        .iter()
        .find(|entry| entry.id == licence)
        .map(|entry| {
            entry
                .works
                .iter()
                .map(|place| credits::WORKS[*place].name)
                .collect()
        })
        .unwrap_or_default()
}

// nornheim: SOFT-147/AC6
#[test]
fn players_list_holds_the_toolkit_with_the_licence_expression_it_states() {
    let slint = credits::WORKS
        .iter()
        .find(|work| work.name == "slint")
        .expect("the player is built from slint");

    assert_eq!(
        slint.licence,
        "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0"
    );
}

// nornheim: SOFT-147/AC5
#[test]
fn players_list_has_the_toolkit_under_the_gpl_alone() {
    let with_slint: Vec<&str> = credits::LICENCES
        .iter()
        .filter(|entry| {
            entry
                .works
                .iter()
                .any(|place| credits::WORKS[*place].name == "slint")
        })
        .map(|entry| entry.id)
        .collect();

    assert_eq!(with_slint, ["GPL-3.0-only"]);
}

// nornheim: SOFT-147/AC4
#[test]
fn players_list_has_the_three_fonts_under_the_open_font_license() {
    assert_eq!(under("OFL-1.1"), ["IBM Plex Mono", "IBM Plex Sans", "Sora"]);
}

// nornheim: SOFT-147/AC4
#[test]
fn players_list_has_each_font_with_its_copyright_line() {
    let notices: Vec<&str> = credits::WORKS
        .iter()
        .filter(|work| work.licence == "OFL-1.1")
        .map(|work| work.notice)
        .collect();

    assert_eq!(
        notices,
        [
            "Copyright © 2017 IBM Corp. with Reserved Font Name \"Plex\"",
            "Copyright © 2017 IBM Corp. with Reserved Font Name \"Plex\"",
            "Copyright 2019 The Sora Project Authors (https://github.com/sora-xor/sora-font)",
        ]
    );
}

// nornheim: SOFT-147/AC7
#[test]
fn every_licence_of_the_players_list_starts_with_its_standard_text() {
    let starts: Vec<(&str, &str)> = credits::LICENCES
        .iter()
        .map(|entry| {
            (
                entry.id,
                entry
                    .text
                    .trim_start()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .trim(),
            )
        })
        .collect();

    assert_eq!(
        starts,
        [
            ("Apache-2.0", "Apache License"),
            ("Apache-2.0 WITH LLVM-exception", "Apache License"),
            ("BSD-2-Clause", "Copyright (c) <year> <owner>"),
            ("BSD-3-Clause", "Copyright (c) <year> <owner>."),
            (
                "BSL-1.0",
                "Boost Software License - Version 1.0 - August 17th, 2003"
            ),
            ("CC0-1.0", "Creative Commons Legal Code"),
            ("GPL-3.0-only", "GNU GENERAL PUBLIC LICENSE"),
            ("ISC", "ISC License"),
            ("MIT", "MIT License"),
            ("MPL-2.0", "Mozilla Public License Version 2.0"),
            ("OFL-1.1", "SIL OPEN FONT LICENSE"),
            ("Unicode-3.0", "UNICODE LICENSE V3"),
            ("Zlib", "zlib License"),
        ]
    );
}

// nornheim: SOFT-147/AC7
#[test]
fn licence_with_an_exception_has_the_exceptions_text_after_its_own() {
    let text = credits::LICENCES
        .iter()
        .find(|entry| entry.id == "Apache-2.0 WITH LLVM-exception")
        .expect("the player is built from crates under it")
        .text;

    let exception = text
        .find("---- LLVM Exceptions to the Apache 2.0 License ----")
        .expect("the exception's text is there");
    assert!(
        text.find("END OF TERMS AND CONDITIONS")
            .expect("the licence's text is there")
            < exception
    );
}

// nornheim: SOFT-149/AC8
#[test]
fn text_of_the_list_has_each_licence_with_its_works_and_then_its_text() {
    let works = [
        work("one", "MIT"),
        Work {
            notice: "Copyright 2019 Its makers".into(),
            ..work("A font", "MIT")
        },
    ];
    let groups = making::by_licence(&works, &has_text).unwrap();

    let text = making::as_text(&works, &groups, &|licence| {
        format!("The text of {licence}.\n")
    });

    assert_eq!(
        text,
        "Softaux Audio Player contains the works below, each under the licence it is\n\
         listed under. A work offered under a choice of licences is listed under each\n\
         the player takes it under.\n\
         \n\nMIT\n===\n\n\
         one 1.0.0\n\
         A font 1.0.0: Copyright 2019 Its makers\n\
         \nThe text of MIT.\n"
    );
}
