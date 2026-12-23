//! Reading documents from and writing them to disk.

use crate::buffer::Snapshot;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::SystemTime,
};

/// Identifies a version of a file, to notice changes made by other programs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

/// Files smaller than this are flushed to the disk before they replace the original.
const QUICK_TO_FLUSH: u64 = 32 << 20;

/// Saves are done one after the other.
static SAVING: Mutex<()> = Mutex::new(());

/// Saves `snapshot` at `path`, and calls `saved` as soon as the new file is in place.
///
/// The text goes to a temporary file that then replaces the original in one step, so a crash or a
/// full disk never leaves a half-written document behind. It also keeps the original readable for
/// as long as the document points into it.
///
/// Flushing a large file to the disk takes far longer than writing it. In that case the original
/// is kept under another name until the new file is safely on the disk, instead of making the user
/// wait for it. The function only returns after that.
pub fn save(snapshot: &Snapshot, path: &Path, saved: impl FnOnce(Option<Stamp>)) -> io::Result<()> {
    let _guard = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    // Write through symbolic links instead of replacing them.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let permissions = match fs::metadata(&path) {
        Ok(metadata) if metadata.permissions().readonly() => {
            return Err(io::Error::other("the file is read-only"));
        }
        Ok(metadata) => Some(metadata.permissions()),
        Err(_) => None,
    };

    let temporary = Temporary::beside(&path)?;
    snapshot.write_to(&temporary.file)?;
    if let Some(permissions) = permissions {
        temporary.file.set_permissions(permissions)?;
    }

    let backup = with_suffix(&temporary.path, ".old");
    let has_backup = snapshot.file_len() >= QUICK_TO_FLUSH && fs::hard_link(&path, &backup).is_ok();
    if !has_backup {
        temporary.file.sync_data()?;
    }
    if let Err(error) = temporary.replace(&path) {
        if has_backup {
            let _ = fs::remove_file(&backup);
        }
        return Err(error);
    }
    saved(Stamp::of(&path));
    if has_backup {
        temporary.file.sync_data().map_err(|error| {
            let message = format!("{error}. The previous version is in {}", backup.display());
            io::Error::other(message)
        })?;
        fs::remove_file(&backup)?;
    }
    Ok(())
}

/// Waits for a save that is still being flushed to the disk.
pub fn finish_saves() {
    drop(SAVING.lock());
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// A file that is deleted again unless it ends up replacing another.
struct Temporary {
    file: File,
    path: PathBuf,
}

impl Temporary {
    fn beside(target: &Path) -> io::Result<Self> {
        let name = target
            .file_name()
            .ok_or_else(|| io::Error::other("not a file name"))?;
        for attempt in 0.. {
            let path = sibling(target, name, attempt);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok(Self { file, path }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {}
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }

    fn replace(&self, target: &Path) -> io::Result<()> {
        let result = fs::rename(&self.path, target);
        // File systems without POSIX semantics (FAT, some network drives) refuse to replace a file
        // that is open, which the original is. They do allow moving it out of the way.
        #[cfg(windows)]
        let result = result.or_else(|error| {
            let old = with_suffix(&self.path, ".moved");
            fs::rename(target, &old).map_err(|_| error)?;
            fs::rename(&self.path, target).inspect_err(|_| {
                let _ = fs::rename(&old, target);
            })?;
            let _ = fs::remove_file(&old);
            Ok(())
        });
        result
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // Fails if the file has been moved to its final place, which is fine.
        let _ = fs::remove_file(&self.path);
    }
}

fn sibling(target: &Path, name: &std::ffi::OsStr, attempt: u32) -> PathBuf {
    let mut sibling = std::ffi::OsString::from(".");
    sibling.push(name);
    sibling.push(format!(".{}-{attempt}.tmp", std::process::id()));
    target.with_file_name(sibling)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;

    fn directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("notes-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn saves_over_the_open_file_repeatedly() {
        let directory = directory("resave");
        let path = directory.join("file.txt");
        // Large enough to not be read into memory.
        let mut expected = b"some line of text\n".repeat(2_000_000);
        fs::write(&path, &expected).unwrap();

        let mut buffer = Buffer::open(&path).unwrap();
        assert!(buffer.needs_newline_index());
        assert_eq!(buffer.line_of(buffer.len()), None);
        buffer.storage().clone().build_newline_index().unwrap();
        assert_eq!(buffer.line_of(buffer.len()), Some(2_000_000));

        for _ in 0..3 {
            buffer.replace(5_000_000..5_000_003, b"edit", false);
            expected.splice(5_000_000..5_000_003, *b"edit");
            let mut stamp = None;
            save(&buffer.snapshot(), &path, |new| stamp = new).unwrap();
            assert!(stamp.is_some() && stamp == Stamp::of(&path));
            assert!(fs::read(&path).unwrap() == expected);
        }
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        drop(buffer);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn keeps_the_byte_order_mark_and_invalid_text() {
        let directory = directory("bytes");
        let path = directory.join("file.txt");
        fs::write(&path, b"\xEF\xBB\xBFa\xFFb\r\n").unwrap();
        let mut buffer = Buffer::open(&path).unwrap();
        assert_eq!(buffer.len(), 5);
        buffer.replace(0..0, b"x", false);
        save(&buffer.snapshot(), &path, |_| ()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFxa\xFFb\r\n");
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keeps_permissions_and_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let directory = directory("links");
        let (path, link) = (directory.join("file"), directory.join("link"));
        fs::write(&path, "text").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&path, &link).unwrap();
        let mut buffer = Buffer::open(&link).unwrap();
        buffer.replace(0..0, b"more ", false);
        save(&buffer.snapshot(), &link, |_| ()).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"more text");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failure_leaves_the_original_alone() {
        let directory = directory("failure");
        let mut buffer = Buffer::default();
        buffer.replace(0..0, b"text", false);
        assert!(save(&buffer.snapshot(), &directory.join("missing/file"), |_| ()).is_err());
        assert!(save(&buffer.snapshot(), &directory, |_| ()).is_err());
        assert!(directory.is_dir());
        fs::remove_dir_all(directory).unwrap();
    }
}
