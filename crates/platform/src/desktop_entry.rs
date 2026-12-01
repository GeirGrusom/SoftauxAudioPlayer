//! The desktop entry: the file that tells a Linux desktop the player exists
//! and which kinds of file it opens.
//!
//! The kinds depend on the decoder plugins that are installed, so the player
//! writes the entry itself, for the user, and writes it again when they
//! change.

use std::io;
use std::path::{Path, PathBuf};

/// The name the player goes by where a short one is needed: its desktop
/// entry, its icon, its socket, its name on the message bus.
pub const APP_ID: &str = "softaux-player";

/// The name shown to people.
pub const APP_TITLE: &str = "Softaux Audio Player";

/// The text of a desktop entry for an application that plays audio files.
/// `mime_types` may hold a type more than once and in any order.
pub fn render(name: &str, executable: &Path, icon: &str, mime_types: &[String]) -> String {
    let mut types: Vec<&str> = mime_types.iter().map(String::as_str).collect();
    types.sort_unstable();
    types.dedup();
    let types: String = types.iter().map(|kind| format!("{kind};")).collect();
    // Quoted as the desktop entry specification asks: in double quotes, with
    // the characters that are special inside them escaped.
    let mut quoted = String::new();
    for character in executable.to_string_lossy().chars() {
        if matches!(character, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Exec=\"{quoted}\" %F\n\
         Icon={icon}\n\
         Categories=AudioVideo;Audio;Player;\n\
         MimeType={types}\n"
    )
}

/// The directory a user's own desktop entries are in.
pub fn applications_directory() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(set("HOME")?).join(".local/share")))
        .map(|data| data.join("applications"))
}

/// Writes a desktop entry, unless the file already holds this text. Returns
/// whether it was written.
pub fn install(directory: &Path, file_name: &str, text: &str) -> io::Result<bool> {
    let path = directory.join(file_name);
    if std::fs::read_to_string(&path).is_ok_and(|current| current == text) {
        return Ok(false);
    }
    std::fs::create_dir_all(directory)?;
    // Written under another name and renamed, so that the desktop never
    // reads half an entry.
    let partial = directory.join(format!(".{file_name}.partial"));
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, &path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|kind| (*kind).to_owned()).collect()
    }

    fn line<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
        entry.lines().find_map(|line| line.strip_prefix(key))
    }

    // nornheim: SOFT-23/AC4
    #[test]
    fn entry_lists_the_media_types_once_each_in_order() {
        let entry = render(
            "Softaux Audio Player",
            Path::new("/usr/bin/softaux-player"),
            "softaux-player",
            &types(&["audio/mpeg", "audio/flac", "audio/mpeg"]),
        );

        assert_eq!(line(&entry, "MimeType="), Some("audio/flac;audio/mpeg;"));
    }

    // nornheim: SOFT-23/AC4
    #[test]
    fn entry_starts_the_executable_with_the_files_to_open() {
        let entry = render(
            "Softaux Audio Player",
            Path::new("/opt/My Apps/softaux-player"),
            "softaux-player",
            &[],
        );

        assert_eq!(
            line(&entry, "Exec="),
            Some("\"/opt/My Apps/softaux-player\" %F")
        );
    }

    // nornheim: SOFT-23/AC4
    #[test]
    fn installed_entry_holds_the_text() {
        let directory = TempDir::new().unwrap();

        install(directory.path(), "player.desktop", "[Desktop Entry]\n").unwrap();

        assert_eq!(
            std::fs::read_to_string(directory.path().join("player.desktop")).unwrap(),
            "[Desktop Entry]\n"
        );
    }

    // nornheim: SOFT-23
    #[test]
    fn installing_the_text_the_file_already_holds_reports_nothing_written() {
        let directory = TempDir::new().unwrap();
        install(directory.path(), "player.desktop", "[Desktop Entry]\n").unwrap();

        let written = install(directory.path(), "player.desktop", "[Desktop Entry]\n");

        assert_eq!(written.ok(), Some(false));
    }

    // nornheim: SOFT-23
    #[test]
    fn installing_another_text_replaces_the_files_contents() {
        let directory = TempDir::new().unwrap();
        install(directory.path(), "player.desktop", "old").unwrap();

        install(directory.path(), "player.desktop", "new").unwrap();

        assert_eq!(
            std::fs::read_to_string(directory.path().join("player.desktop")).unwrap(),
            "new"
        );
    }
}
