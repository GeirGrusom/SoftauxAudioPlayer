//! The design's tokens as the window has them, against the values the
//! design system gives, and what is read on what.

mod common;

use slint::{Color, ComponentHandle};
use softaux_ui_shell::ui;

use common::empty;

/// A colour as the design system writes it: `rrggbb`.
fn hex(colour: Color) -> String {
    format!(
        "{:02x}{:02x}{:02x}",
        colour.red(),
        colour.green(),
        colour.blue()
    )
}

/// Every colour token the design document names, by the design system's
/// name, as the window has it.
fn colours(tokens: &ui::Tokens<'_>) -> Vec<(&'static str, String)> {
    [
        ("abyss", tokens.get_abyss()),
        ("surface", tokens.get_surface()),
        ("surface-sunken", tokens.get_surface_sunken()),
        ("raised-top", tokens.get_raised_top()),
        ("raised-bottom", tokens.get_raised_bottom()),
        ("edge", tokens.get_edge()),
        ("line", tokens.get_line()),
        ("line-strong", tokens.get_line_strong()),
        ("bevel-shade", tokens.get_bevel_shade()),
        ("bevel-light", tokens.get_bevel_light()),
        ("ink", tokens.get_ink()),
        ("ink-muted", tokens.get_ink_muted()),
        ("tide", tokens.get_tide()),
        ("tide-top", tokens.get_tide_top()),
        ("tide-edge", tokens.get_tide_edge()),
        ("on-tide", tokens.get_on_tide()),
        ("foam", tokens.get_foam()),
        ("glacier", tokens.get_glacier()),
        ("focus", tokens.get_focus()),
        ("skeleton", tokens.get_skeleton()),
        ("skeleton-sheen", tokens.get_skeleton_sheen()),
        ("success", tokens.get_success()),
        ("warning", tokens.get_warning()),
        ("danger", tokens.get_danger()),
        ("danger-edge", tokens.get_danger_edge()),
        ("on-danger", tokens.get_on_danger()),
    ]
    .map(|(name, colour)| (name, hex(colour)))
    .to_vec()
}

/// The same, as a list of the design system's values gives them.
fn listed(values: [(&'static str, &str); 26]) -> Vec<(&'static str, String)> {
    values
        .map(|(name, value)| (name, value.to_owned()))
        .to_vec()
}

/// How bright a colour is to the eye, from nothing to one, as the Web
/// Content Accessibility Guidelines work it out.
fn luminance(colour: Color) -> f64 {
    let part = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * part(colour.red()) + 0.7152 * part(colour.green()) + 0.0722 * part(colour.blue())
}

/// The contrast of two colours, from 1 to 21.
fn contrast(one: Color, other: Color) -> f64 {
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// The grounds text is read on, and the two colours of text, with the
/// least contrast any text has on any ground.
fn least_contrast_of_text(tokens: &ui::Tokens<'_>) -> (String, f64) {
    let grounds = [
        ("abyss", tokens.get_abyss()),
        ("surface", tokens.get_surface()),
        ("surface-sunken", tokens.get_surface_sunken()),
        ("raised-top", tokens.get_raised_top()),
        ("raised-bottom", tokens.get_raised_bottom()),
    ];
    let texts = [
        ("ink", tokens.get_ink()),
        ("ink-muted", tokens.get_ink_muted()),
    ];
    grounds
        .iter()
        .flat_map(|(ground, under)| {
            texts
                .iter()
                .map(move |(text, over)| (format!("{text} on {ground}"), contrast(*over, *under)))
        })
        .min_by(|one, other| one.1.total_cmp(&other.1))
        .expect("there are grounds and texts")
}

// nornheim: SOFT-141/AC1
#[test]
fn deep_theme_gives_each_colour_token_the_value_the_design_system_gives_it() {
    let rig = empty();
    let tokens = rig.shell.window().global::<ui::Tokens>();

    tokens.set_ice(false);

    assert_eq!(
        colours(&tokens),
        listed([
            ("abyss", "06121f"),
            ("surface", "0c1e30"),
            ("surface-sunken", "040d17"),
            ("raised-top", "1e4467"),
            ("raised-bottom", "143049"),
            ("edge", "030b14"),
            ("line", "1c3a55"),
            ("line-strong", "4f7fa6"),
            ("bevel-shade", "030b14"),
            ("bevel-light", "4f7fa6"),
            ("ink", "e8f4fb"),
            ("ink-muted", "9fbdd3"),
            ("tide", "2bb0e6"),
            ("tide-top", "5cc8f2"),
            ("tide-edge", "0b5f86"),
            ("on-tide", "031623"),
            ("foam", "123b59"),
            ("glacier", "63e0d2"),
            ("focus", "9ae6ff"),
            ("skeleton", "16324a"),
            ("skeleton-sheen", "34638a"),
            ("success", "41d1b5"),
            ("warning", "f0c04f"),
            ("danger", "ff8d78"),
            ("danger-edge", "8f3524"),
            ("on-danger", "2a0a04"),
        ])
    );
}

// nornheim: SOFT-141/AC1
#[test]
fn ice_theme_gives_each_colour_token_the_value_the_design_system_gives_it() {
    let rig = empty();
    let tokens = rig.shell.window().global::<ui::Tokens>();

    tokens.set_ice(true);

    assert_eq!(
        colours(&tokens),
        listed([
            ("abyss", "e4eef6"),
            ("surface", "f6fafd"),
            ("surface-sunken", "dbe7f0"),
            ("raised-top", "ffffff"),
            ("raised-bottom", "e6eff6"),
            ("edge", "a9bfd0"),
            ("line", "cfdde8"),
            ("line-strong", "64839c"),
            ("bevel-shade", "64839c"),
            ("bevel-light", "ffffff"),
            ("ink", "0b2236"),
            ("ink-muted", "46627b"),
            ("tide", "0c6ea6"),
            ("tide-top", "1079b3"),
            ("tide-edge", "063f61"),
            ("on-tide", "ffffff"),
            ("foam", "d5e9f5"),
            ("glacier", "0a7d78"),
            ("focus", "0a5a8a"),
            ("skeleton", "bfd1df"),
            ("skeleton-sheen", "e9f1f8"),
            ("success", "076c61"),
            ("warning", "855700"),
            ("danger", "b5391f"),
            ("danger-edge", "6e1f0e"),
            ("on-danger", "ffffff"),
        ])
    );
}

// nornheim: SOFT-141/AC2
#[test]
fn text_in_the_deep_theme_has_a_contrast_of_four_and_a_half_on_every_ground() {
    let rig = empty();
    let tokens = rig.shell.window().global::<ui::Tokens>();

    tokens.set_ice(false);

    let (pair, least) = least_contrast_of_text(&tokens);
    assert!(least >= 4.5, "{pair} has a contrast of {least:.2}");
}

// nornheim: SOFT-141/AC2
#[test]
fn text_in_the_ice_theme_has_a_contrast_of_four_and_a_half_on_every_ground() {
    let rig = empty();
    let tokens = rig.shell.window().global::<ui::Tokens>();

    tokens.set_ice(true);

    let (pair, least) = least_contrast_of_text(&tokens);
    assert!(least >= 4.5, "{pair} has a contrast of {least:.2}");
}
