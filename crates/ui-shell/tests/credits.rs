//! The credits window: what it lists, opening a licence's text, and
//! working it from the keyboard.

mod common;

use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model, SharedString};
use softaux_playback_core::state::{
    Origin, PluginInfo, PluginKind, Plugins, Settings, State, Work,
};
use softaux_ui_shell::credits::{LICENCES, WORKS};
use softaux_ui_shell::ui;

use common::{Rig, playing, showing};

fn plugin(name: &str, license: Option<&str>, works: Vec<Work>) -> PluginInfo {
    PluginInfo {
        id: name.to_lowercase(),
        name: name.into(),
        version: "1.2.0".into(),
        kind: PluginKind::Decoder,
        origin: Origin::Bundled,
        author: None,
        description: None,
        license: license.map(Into::into),
        works,
        params: Vec::new(),
        presets: Vec::new(),
        extensions: Vec::new(),
        media_types: Vec::new(),
    }
}

fn work(name: &str, version: &str, licence: &str, authors: &[&str]) -> Work {
    Work {
        name: name.into(),
        version: version.into(),
        authors: authors.iter().map(|author| (*author).to_owned()).collect(),
        licence: licence.into(),
        ..Work::default()
    }
}

/// A player with two plugins: one with a licence and a credits file in its
/// package, one with neither.
fn with_plugins() -> State {
    State {
        plugins: Plugins {
            installed: vec![
                plugin(
                    "Opus",
                    Some("\nMozilla Public License Version 2.0\n\n1. Definitions"),
                    vec![
                        work("opuscule", "0.2.2", "MPL-2.0", &["Ada", "Bo"]),
                        work("Opus reference decoder", "", "BSD-3-Clause", &[]),
                    ],
                ),
                plugin("Bare", None, Vec::new()),
            ],
            ..Plugins::default()
        },
        ..playing()
    }
}

/// The credits window, opened as the Help menu's item opens it.
fn credits(rig: &Rig) -> ui::CreditsWindow {
    rig.shell
        .window()
        .global::<ui::Shell>()
        .invoke_show_credits();
    let window = rig.shell.credits_window().expect("the credits are open");
    window.window().set_size(slint::PhysicalSize::new(720, 640));
    window
}

fn rows(window: &ui::CreditsWindow) -> Vec<ui::CreditRow> {
    window
        .global::<ui::CreditsView>()
        .get_rows()
        .iter()
        .collect()
}

/// The rows as kind, title and detail.
fn lines(window: &ui::CreditsWindow) -> Vec<(ui::CreditKind, String, String)> {
    rows(window)
        .into_iter()
        .map(|row| (row.kind, row.title.into(), row.detail.into()))
        .collect()
}

fn press(window: &ui::CreditsWindow, key: impl Into<SharedString>) {
    let key = key.into();
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: key });
}

// nornheim: SOFT-149/AC1
#[test]
fn show_credits_opens_the_credits_window() {
    let rig = showing(playing());

    rig.shell
        .window()
        .global::<ui::Shell>()
        .invoke_show_credits();

    let window = rig.shell.credits_window().expect("the credits are open");
    assert!(window.window().is_visible());
}

// nornheim: SOFT-149/AC2
#[test]
fn first_entry_of_the_credits_is_the_player_with_its_licence_and_source() {
    let rig = showing(playing());

    let window = credits(&rig);

    assert_eq!(
        lines(&window)[0],
        (
            ui::CreditKind::Player,
            format!("Softaux Audio Player {}", env!("CARGO_PKG_VERSION")),
            "GPL-3.0-only · https://github.com/GeirGrusom/SoftauxAudioPlayer".to_owned(),
        )
    );
}

// nornheim: SOFT-149/AC3
#[test]
fn credits_have_a_heading_for_each_licence_in_the_players_list() {
    let rig = showing(playing());

    let window = credits(&rig);

    let headings: Vec<String> = lines(&window)
        .into_iter()
        .filter(|(kind, ..)| *kind == ui::CreditKind::Licence)
        .map(|(_, title, _)| title)
        .collect();
    let licences: Vec<&str> = LICENCES.iter().map(|licence| licence.id).collect();
    assert_eq!(headings, licences);
}

// nornheim: SOFT-149/AC3
#[test]
fn works_under_a_licence_heading_are_those_the_list_has_under_the_licence() {
    let rig = showing(playing());

    let window = credits(&rig);

    let lines = lines(&window);
    let heading = lines
        .iter()
        .position(|(kind, title, _)| *kind == ui::CreditKind::Licence && title == "OFL-1.1")
        .expect("the fonts' licence has a heading");
    let under: Vec<&str> = lines[heading + 1..]
        .iter()
        .take_while(|(kind, ..)| *kind == ui::CreditKind::Work)
        .map(|(_, title, _)| title.as_str())
        .collect();
    assert_eq!(under, ["IBM Plex Mono", "IBM Plex Sans", "Sora 2.1"]);
}

// nornheim: SOFT-149/AC3
#[test]
fn crate_in_the_credits_has_its_version_and_its_authors() {
    let rig = showing(playing());
    let slint = WORKS
        .iter()
        .find(|work| work.name == "slint")
        .expect("the player is built from slint");

    let window = credits(&rig);

    let shown = lines(&window)
        .into_iter()
        .find(|(_, title, _)| title.starts_with("slint "))
        .expect("slint is in the credits");
    assert_eq!(
        shown,
        (
            ui::CreditKind::Work,
            format!("slint {}", slint.version),
            slint.authors.join(", "),
        )
    );
}

// nornheim: SOFT-149/AC3
#[test]
fn font_in_the_credits_has_its_copyright_line() {
    let rig = showing(playing());

    let window = credits(&rig);

    let sora = lines(&window)
        .into_iter()
        .find(|(_, title, _)| title == "Sora 2.1")
        .expect("Sora is in the credits");
    assert_eq!(
        sora.2,
        "Copyright 2019 The Sora Project Authors (https://github.com/sora-xor/sora-font)"
    );
}

// nornheim: SOFT-149/AC3
#[test]
fn show_text_of_a_licence_heading_opens_the_licences_text() {
    let rig = showing(playing());
    let window = credits(&rig);
    let mit = LICENCES
        .iter()
        .position(|licence| licence.id == "MIT")
        .expect("the player has works under MIT");

    window
        .global::<ui::CreditsView>()
        .invoke_open_text(i32::try_from(mit).unwrap());

    let view = window.global::<ui::CreditsView>();
    assert_eq!(
        (view.get_text_title().as_str(), view.get_text().as_str()),
        ("MIT", LICENCES[mit].text)
    );
}

// nornheim: SOFT-149/AC7
#[test]
fn plugin_without_a_credits_file_is_listed_by_its_name_and_its_own_licence() {
    let rig = showing(with_plugins());

    let window = credits(&rig);

    let plugins: Vec<(String, String)> = lines(&window)
        .into_iter()
        .filter(|(kind, ..)| *kind == ui::CreditKind::Plugin)
        .map(|(_, title, detail)| (title, detail))
        .collect();
    assert_eq!(
        plugins,
        [
            (
                "Opus 1.2.0".to_owned(),
                "Mozilla Public License Version 2.0".to_owned()
            ),
            ("Bare 1.2.0".to_owned(), String::new()),
        ]
    );
}

// nornheim: SOFT-149/AC7
#[test]
fn works_of_a_plugins_credits_file_follow_the_plugin_with_their_licences_and_authors() {
    let rig = showing(with_plugins());

    let window = credits(&rig);

    let under: Vec<(String, String)> = lines(&window)
        .into_iter()
        .skip_while(|(_, title, _)| title != "Opus 1.2.0")
        .skip(1)
        .take_while(|(kind, ..)| *kind == ui::CreditKind::Work)
        .map(|(_, title, detail)| (title, detail))
        .collect();
    assert_eq!(
        under,
        [
            ("opuscule 0.2.2".to_owned(), "MPL-2.0 · Ada, Bo".to_owned()),
            (
                "Opus reference decoder".to_owned(),
                "BSD-3-Clause".to_owned()
            ),
        ]
    );
}

// nornheim: SOFT-149/AC5
#[test]
fn page_down_scrolls_the_credits_by_a_page_less_one_row() {
    let rig = showing(playing());
    let window = credits(&rig);
    let before = window.global::<ui::CreditsView>().get_scroll();

    press(&window, Key::PageDown);

    let moved = before - window.global::<ui::CreditsView>().get_scroll();
    assert!(
        moved > 300.0 && moved < 640.0,
        "Page Down moved the list of a window 640 px high by {moved} px"
    );
}

// nornheim: SOFT-149/AC5
#[test]
fn down_arrow_scrolls_the_credits_by_one_row() {
    let rig = showing(playing());
    let window = credits(&rig);

    press(&window, Key::DownArrow);

    assert_eq!(window.global::<ui::CreditsView>().get_scroll(), -36.0);
}

// nornheim: SOFT-149/AC5
#[test]
fn home_brings_the_credits_back_to_their_start() {
    let rig = showing(playing());
    let window = credits(&rig);
    press(&window, Key::PageDown);

    press(&window, Key::Home);

    assert_eq!(window.global::<ui::CreditsView>().get_scroll(), 0.0);
}

// nornheim: SOFT-149/AC5
#[test]
fn escape_closes_the_credits_window() {
    let rig = showing(playing());
    let window = credits(&rig);

    press(&window, Key::Escape);

    assert_eq!(
        (
            window.window().is_visible(),
            rig.shell.credits_window().is_some()
        ),
        (false, false)
    );
}

// nornheim: SOFT-149/AC5
#[test]
fn escape_with_a_licences_text_open_goes_back_to_the_list() {
    let rig = showing(playing());
    let window = credits(&rig);
    window.global::<ui::CreditsView>().invoke_open_text(0);

    press(&window, Key::Escape);

    let view = window.global::<ui::CreditsView>();
    assert_eq!(
        (view.get_text_title().as_str(), window.window().is_visible()),
        ("", true)
    );
}

// nornheim: SOFT-149/AC1
#[test]
fn credits_window_opened_with_light_colours_chosen_has_light_colours() {
    let rig = showing(State {
        settings: Settings {
            ui: vec![("theme".into(), "light".into())],
        },
        ..playing()
    });
    rig.shell.window().show().unwrap();

    let window = credits(&rig);

    assert!(window.global::<ui::Tokens>().get_ice());
}
