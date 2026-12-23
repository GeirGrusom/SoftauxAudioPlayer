//! UI Shell: the player's window. It shows Playback Core's state and sends
//! commands; it holds no state of its own beyond what it needs to draw.
//!
//! Design: "UI Shell Design" in Nornheim Architect.

pub mod credits;
pub mod panel;
pub mod shell;
pub mod view;

/// The window and its parts, generated from the Slint markup in `ui/`.
pub mod ui {
    #![allow(clippy::all, reason = "generated code")]
    slint::include_modules!();
}
