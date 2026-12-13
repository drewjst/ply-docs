//! Same-directory replacement for rendered docs, the lock, and static exports.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces `root/relative` in a single rename. The parent must already
/// exist and resolve inside `root`. A link at the destination is replaced
/// itself, so a checkout cannot redirect a write through that link.
///
/// On Unix, keep the read, write and execute bits of regular files. New
/// files use the process umask. A replacement for a link starts private.
///
/// # Errors
///
/// Returns an error if the parent is outside the root or the file cannot
/// be written or replaced.
pub fn write_atomic(root: &Path, relative: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = relative.file_name().ok_or(ErrorKind::InvalidInput)?;
    let root = root.canonicalize()?;
    let parent = root
        .join(relative.parent().ok_or(ErrorKind::InvalidInput)?)
        .canonicalize()?;
    if !parent.starts_with(&root) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "destination is outside the output root",
        ));
    }
    let destination = parent.join(name);
    let existing = match fs::symlink_metadata(&destination) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = create_temp(&destination, existing.is_some(), &NEXT)?;
    let written = file.write_all(bytes).and_then(|()| {
        if let Some(meta) = existing.filter(|m| m.is_file()) {
            let permissions = meta.permissions();
            // Never transfer setuid or setgid to a new file with new contents.
            #[cfg(unix)]
            let permissions = fs::Permissions::from_mode(permissions.mode() & 0o777);
            file.set_permissions(permissions)?;
        }
        Ok(())
    });
    drop(file);
    let result = written.and_then(|()| fs::rename(&tmp, destination));
    if result.is_err() {
        // Only clean up a path we created, never a collision.
        let _ = fs::remove_file(tmp);
    }
    result
}

// A previous process may have left a file behind. Bound the attempts so
// a directory full of collisions cannot hold up a command indefinitely.
fn create_temp(destination: &Path, private: bool, next: &AtomicU64) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // Keep a private document private even while the copy is incomplete.
    if private {
        #[cfg(unix)]
        options.mode(0o600);
    }
    for _ in 0..128 {
        let seq = next.fetch_add(1, Ordering::Relaxed);
        let tmp = destination.with_file_name(format!(".ply-{}-{seq}.tmp", std::process::id()));
        if tmp == destination {
            continue;
        }
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "no free temporary file name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ply-write-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_collision_neither_follows_nor_removes_an_existing_link() {
        use std::os::unix::fs::symlink;

        let dir = directory("collision");
        let link = dir.join(format!(".ply-{}-0.tmp", std::process::id()));
        let other = dir.join("other");
        fs::write(&other, "keep").unwrap();
        symlink(&other, &link).unwrap();
        let (tmp, mut file) = create_temp(&dir.join("doc.md"), true, &AtomicU64::new(0)).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        file.write_all(b"new").unwrap();
        drop(file);
        assert_ne!(tmp, link);
        assert_eq!(fs::read_link(link).unwrap(), other);
        assert_eq!(fs::read_to_string(other).unwrap(), "keep");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_rename_leaves_no_copy_of_the_document() {
        let dir = directory("failure");
        fs::create_dir(dir.join("taken")).unwrap();
        assert!(write_atomic(&dir, Path::new("taken"), b"private").is_err());
        assert!(dir.join("taken").is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn concurrent_writers_leave_one_complete_file() {
        let dir = directory("concurrent");
        let ready = std::sync::Barrier::new(8);
        let path = Path::new("doc.md");
        std::thread::scope(|scope| {
            for byte in 0..8 {
                let (dir, ready) = (&dir, &ready);
                scope.spawn(move || {
                    let bytes = vec![byte; 65536];
                    ready.wait();
                    write_atomic(dir, path, &bytes).unwrap();
                });
            }
        });
        let bytes = fs::read(dir.join(path)).unwrap();
        assert_eq!(bytes.len(), 65536);
        assert!(bytes.iter().all(|b| *b == bytes[0]));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
