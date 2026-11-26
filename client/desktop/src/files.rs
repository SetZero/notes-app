//! The FileStore port: one file per blob in the user's data directory.
//!
//! Blob names contain "/" ("block/<uuid>", "blob/<hash>", "upload/<hash>",
//! "meta"), so each name is encoded into a single file name: lower-case
//! letters, digits, "-" and "_" stay, every other byte becomes "%XX".
//! Upper-case letters are escaped too, because Windows does not tell file
//! names apart by case. The encoding keeps prefixes (the encoded prefix of
//! a name is the prefix of the encoded name), so listing by prefix is a
//! directory scan. "." never appears in an encoded name, which leaves
//! ".tmp-…" free for the files being written.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use notes_core::hal::HalError;

pub struct Files {
    dir: PathBuf,
}

fn error(context: &str, error: std::io::Error) -> HalError {
    HalError(format!("{context}: {error}"))
}

fn keeps(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
}

pub fn encode(name: &str) -> String {
    let mut encoded = String::with_capacity(name.len());
    for &byte in name.as_bytes() {
        if keeps(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// `None` for a file name that [`encode`] does not produce.
pub fn decode(file_name: &str) -> Option<String> {
    let bytes = file_name.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = file_name.get(i + 1..i + 3)?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            if keeps(byte) || hex.bytes().any(|b| b.is_ascii_lowercase()) {
                return None;
            }
            decoded.push(byte);
            i += 3;
        } else if keeps(bytes[i]) {
            decoded.push(bytes[i]);
            i += 1;
        } else {
            return None;
        }
    }
    String::from_utf8(decoded).ok()
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Files {
    /// Creates `dir` if needed.
    pub fn open(dir: PathBuf) -> Result<Self, HalError> {
        fs::create_dir_all(&dir).map_err(|e| error("creating the data directory", e))?;
        Ok(Self { dir })
    }

    #[cfg(test)]
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(encode(name))
    }

    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        match fs::read(self.path(name)) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(error("reading a file", e)),
        }
    }

    /// Writes a temporary file and renames it over the old one, so a crash
    /// leaves either the old or the new content, never half of it.
    pub fn write(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        let target = self.path(name);
        let temp = self.dir.join(format!(
            "{}.tmp-{}-{}",
            encode(name),
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| {
            let mut file = fs::File::create(&temp)?;
            file.write_all(data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &target)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&temp);
            return Err(error("writing a file", e));
        }
        Ok(())
    }

    pub fn remove(&self, name: &str) -> Result<(), HalError> {
        match fs::remove_file(self.path(name)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(error("removing a file", e)),
        }
    }

    pub fn list(&self, prefix: &str) -> Result<Vec<String>, HalError> {
        let prefix = encode(prefix);
        let mut names = Vec::new();
        let entries =
            fs::read_dir(&self.dir).map_err(|e| error("listing the data directory", e))?;
        for entry in entries {
            let entry = entry.map_err(|e| error("listing the data directory", e))?;
            let Ok(file_name) = entry.file_name().into_string() else {
                continue;
            };
            // Temporary files and anything else not written here are skipped.
            if !file_name.starts_with(&prefix) {
                continue;
            }
            if let Some(name) = decode(&file_name) {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty directory under the system's temporary directory.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "notes-desktop-test-{test}-{}-{}",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn names_round_trip_through_file_names() {
        for name in [
            "meta",
            "block/0a1b2c3d-0000-4000-8000-00000000abcd",
            "blob/Ab+/=",
            "upload/ünïcode",
            "a.b..c",
            "%41",
            "",
        ] {
            let encoded = encode(name);
            assert!(
                encoded
                    .bytes()
                    .all(|b| keeps(b) || b == b'%' || b.is_ascii_uppercase() || b.is_ascii_digit()),
                "{encoded}"
            );
            assert!(!encoded.contains(['/', '.', '\\']));
            assert_eq!(decode(&encoded).as_deref(), Some(name));
        }
        assert_eq!(encode("block/ab"), "block%2Fab");
        assert_eq!(encode("A"), "%41");
    }

    #[test]
    fn foreign_file_names_are_not_decoded() {
        assert_eq!(decode("meta.tmp-1-2"), None);
        assert_eq!(decode("Meta"), None);
        assert_eq!(decode("%6d"), None);
        assert_eq!(decode("%2"), None);
    }

    #[test]
    fn files_round_trip() {
        let temp = TempDir::new("round-trip");
        let files = Files::open(temp.0.clone()).unwrap();
        assert_eq!(files.read("block/x").unwrap(), None);
        files.write("block/x", b"one").unwrap();
        assert_eq!(files.read("block/x").unwrap().as_deref(), Some(&b"one"[..]));
        files.write("block/x", b"two, longer").unwrap();
        assert_eq!(
            files.read("block/x").unwrap().as_deref(),
            Some(&b"two, longer"[..])
        );
        files.write("upload/h", b"").unwrap();
        assert_eq!(files.read("upload/h").unwrap().as_deref(), Some(&b""[..]));
        files.remove("block/x").unwrap();
        assert_eq!(files.read("block/x").unwrap(), None);
        // Removing what is not there is fine.
        files.remove("block/x").unwrap();
        // No temporary files are left behind.
        let leftovers: Vec<_> = fs::read_dir(files.dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn listing_is_by_prefix() {
        let temp = TempDir::new("list");
        let files = Files::open(temp.0.clone()).unwrap();
        for name in [
            "meta",
            "block/b",
            "block/a",
            "blob/AB",
            "blob/ab",
            "blocks",
            "upload/AB",
        ] {
            files.write(name, name.as_bytes()).unwrap();
        }
        // Something that is not ours, and a write that never finished.
        fs::write(files.dir().join("desktop.ini"), b"").unwrap();
        fs::write(files.dir().join("block%2Fc.tmp-1-1"), b"").unwrap();

        assert_eq!(files.list("block/").unwrap(), ["block/a", "block/b"]);
        assert_eq!(files.list("blob/").unwrap(), ["blob/AB", "blob/ab"]);
        assert_eq!(files.list("upload/").unwrap(), ["upload/AB"]);
        assert_eq!(
            files.list("block").unwrap(),
            ["block/a", "block/b", "blocks"]
        );
        assert_eq!(files.list("nothing/").unwrap(), Vec::<String>::new());
        assert_eq!(
            files.list("").unwrap(),
            [
                "blob/AB",
                "blob/ab",
                "block/a",
                "block/b",
                "blocks",
                "meta",
                "upload/AB"
            ]
        );
        // Upper and lower case stay apart even where the file system does not.
        assert_eq!(
            files.read("blob/AB").unwrap().as_deref(),
            Some(&b"blob/AB"[..])
        );
        assert_eq!(
            files.read("blob/ab").unwrap().as_deref(),
            Some(&b"blob/ab"[..])
        );
    }
}
