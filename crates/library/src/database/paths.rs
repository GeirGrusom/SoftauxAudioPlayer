//! File names as the database keeps them: the bytes the operating system
//! gives, not text, since a name need not be valid Unicode.

use std::ffi::OsStr;
use std::path::Path;

/// A name as bytes.
#[cfg(unix)]
pub fn to_bytes(name: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().to_vec()
}

/// A name as bytes: its 16-bit units, the low byte of each first.
#[cfg(windows)]
pub fn to_bytes(name: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    name.encode_wide().flat_map(u16::to_le_bytes).collect()
}

/// A name as bytes, where the platform has no form of its own for one: as
/// text, with what is not Unicode replaced.
#[cfg(not(any(unix, windows)))]
pub fn to_bytes(name: &OsStr) -> Vec<u8> {
    name.to_string_lossy().into_owned().into_bytes()
}

/// A file's folder and its name in it, each as bytes. The database finds a
/// file by the two together, and the files of a folder by the first.
pub fn split(path: &Path) -> (Vec<u8>, Vec<u8>) {
    let folder = path.parent().map(Path::as_os_str).unwrap_or_default();
    let name = path.file_name().unwrap_or_default();
    (to_bytes(folder), to_bytes(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-80/AC2
    #[cfg(unix)]
    #[test]
    fn path_is_split_into_its_folder_and_its_name() {
        let (folder, name) = split(Path::new("/music/Homogenic/01 Hunter.flac"));

        assert_eq!(
            (folder.as_slice(), name.as_slice()),
            (&b"/music/Homogenic"[..], &b"01 Hunter.flac"[..])
        );
    }

    // nornheim: SOFT-80/AC2
    #[cfg(unix)]
    #[test]
    fn name_that_is_not_unicode_is_kept_byte_for_byte() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"caf\xe9.flac");

        assert_eq!(to_bytes(name), b"caf\xe9.flac");
    }
}
