//! How the player presents itself to the desktop it runs on.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::thread::{self, JoinHandle};

use softaux_platform::desktop_entry;
use softaux_platform::media_integration::Identity;
use softaux_playback_core::state::{Change, PluginKind, State};

/// The name the player goes by where a short one is needed: its desktop
/// entry, its socket, its name on the message bus.
pub const APP_ID: &str = "softaux-player";

/// The name shown to people.
pub const APP_TITLE: &str = "Softaux Audio Player";

/// The media types the player can open: those of the decoders that are
/// installed and enabled.
pub fn mime_types(state: &State) -> Vec<String> {
    let enabled = |id: &str| {
        state
            .decoders
            .iter()
            .find(|decoder| decoder.plugin == id)
            .is_none_or(|decoder| decoder.enabled)
    };
    let mut types: Vec<String> = state
        .plugins
        .installed
        .iter()
        .filter(|plugin| plugin.kind == PluginKind::Decoder && enabled(&plugin.id))
        .flat_map(|plugin| plugin.media_types.iter().cloned())
        .collect();
    types.sort();
    types.dedup();
    types
}

pub fn identity(mime_types: Vec<String>) -> Identity {
    Identity {
        // A bus name is made of letters and digits.
        name: APP_ID.replace('-', ""),
        title: APP_TITLE.to_owned(),
        desktop_entry: APP_ID.to_owned(),
        mime_types,
    }
}

/// Keeps the user's desktop entry for the player in step with the decoders:
/// it is written when the media types the player opens change. Runs until
/// the control thread ends.
pub fn keep_entry(
    changes: Receiver<Change>,
    directory: PathBuf,
    executable: PathBuf,
) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name("desktop-entry".into())
        .spawn(move || {
            let mut state = State::default();
            let mut written = None;
            for change in changes {
                let relevant = matches!(
                    change,
                    Change::Everything(_) | Change::Plugins(_) | Change::Decoders(_)
                );
                state.apply(&change);
                if !relevant {
                    continue;
                }
                let types = mime_types(&state);
                if written.as_ref() != Some(&types) {
                    let text = desktop_entry::render(APP_TITLE, &executable, APP_ID, &types);
                    // A desktop entry that cannot be written costs the file
                    // manager's "open with", not playback.
                    let _ = desktop_entry::install(&directory, &format!("{APP_ID}.desktop"), &text);
                    written = Some(types);
                }
            }
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use softaux_playback_core::state::{DecoderConfig, Origin, PluginInfo, Plugins};

    use super::*;

    fn plugin(id: &str, kind: PluginKind, media_types: &[&str]) -> PluginInfo {
        PluginInfo {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind,
            origin: Origin::Bundled,
            author: None,
            description: None,
            license: None,
            params: Vec::new(),
            presets: Vec::new(),
            extensions: Vec::new(),
            media_types: media_types.iter().map(|kind| (*kind).to_owned()).collect(),
        }
    }

    fn state() -> State {
        let decoder = |plugin: &str, enabled| DecoderConfig {
            plugin: plugin.into(),
            enabled,
            params: Vec::new(),
        };
        State {
            plugins: Plugins {
                installed: vec![
                    plugin("mp3", PluginKind::Decoder, &["audio/mpeg", "audio/mp3"]),
                    plugin("flac", PluginKind::Decoder, &["audio/flac"]),
                    plugin("opus", PluginKind::Decoder, &["audio/ogg"]),
                    plugin("eq", PluginKind::Dsp, &["audio/x-not-a-decoder"]),
                ],
                rejected: Vec::new(),
            },
            decoders: vec![
                decoder("mp3", true),
                decoder("flac", true),
                decoder("opus", false),
            ],
            ..State::default()
        }
    }

    #[test]
    fn media_types_are_those_of_the_enabled_decoders_in_order() {
        assert_eq!(
            mime_types(&state()),
            ["audio/flac", "audio/mp3", "audio/mpeg"]
        );
    }

    #[test]
    fn desktop_entry_is_written_with_the_media_types_of_the_state_received() {
        let directory = tempfile::TempDir::new().unwrap();
        let (changes_in, changes) = std::sync::mpsc::channel();
        let keeper = keep_entry(
            changes,
            directory.path().to_owned(),
            PathBuf::from("/usr/bin/softaux-player"),
        )
        .unwrap();

        changes_in
            .send(Change::Everything(Box::new(state())))
            .unwrap();
        drop(changes_in);
        keeper.join().unwrap();

        let entry =
            std::fs::read_to_string(directory.path().join("softaux-player.desktop")).unwrap();
        assert_eq!(
            entry.lines().find(|line| line.starts_with("MimeType=")),
            Some("MimeType=audio/flac;audio/mp3;audio/mpeg;")
        );
    }
}
