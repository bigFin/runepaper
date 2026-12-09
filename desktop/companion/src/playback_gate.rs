//! Serialize playback transactions between cooperating controllers, not running wallpapers.
use std::{
    fs::{File, OpenOptions, Permissions, TryLockError},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::Path,
};

const NAME: &std::ffi::CStr = c".playback-transaction.lock";

pub(crate) struct PlaybackGate {
    lock: File,
    directory: File,
}

impl PlaybackGate {
    pub(crate) fn acquire(path: &Path) -> io::Result<Self> {
        let dir = match crate::quiet::open_profile(path)? {
            Some(dir) => dir,
            None => {
                crate::controller::private_dir(&crate::quiet::profile_path(path))?;
                crate::quiet::open_profile(path)?
                    .ok_or_else(|| io::Error::other("profile directory disappeared"))?
            }
        };
        Self::acquire_in(dir)
    }

    /// Use an already pinned, validated private profile directory.
    pub(crate) fn acquire_in(dir: File) -> io::Result<Self> {
        let file = match open_entry(&dir, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL) {
            Ok(file) => {
                // A restrictive umask may have removed owner permissions.
                if file.metadata()?.mode() & 0o7777 != 0o600 {
                    file.set_permissions(Permissions::from_mode(0o600))?;
                }
                file
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                // Inspect without opening an untrusted FIFO, device, or link.
                // Reopen the checked inode, not a second lookup by its name.
                let pinned = open_entry(&dir, libc::O_PATH)?;
                private_identity(&pinned)?;
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?
            }
            Err(e) => return Err(e),
        };
        let identity = private_identity(&file)?;
        file.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
            TryLockError::Error(e) => e,
        })?;
        let gate = Self {
            lock: file,
            directory: dir,
        };
        // Verify the locked inode is still the named entry. Cooperating clients
        // always reuse it, even when unlocked; they never unlink or replace it.
        if private_identity(&open_entry(&gate.directory, libc::O_PATH)?)? != identity {
            return Err(io::Error::other("playback lock file was replaced"));
        }
        Ok(gate)
    }

    pub(crate) fn directory(&self) -> &File {
        &self.directory
    }
}

impl Drop for PlaybackGate {
    fn drop(&mut self) {
        // A concurrent fork may temporarily have inherited the fd before exec.
        let _ = self.lock.unlock();
    }
}

fn open_entry(dir: &File, flags: i32) -> io::Result<File> {
    // SAFETY: dir and NAME are valid through openat; a successful call returns an owned fd.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            NAME.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600 as libc::mode_t,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: openat returned a new fd.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn private_identity(file: &File) -> io::Result<(u64, u64)> {
    let stat = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if !stat.is_file()
        || stat.uid() != unsafe { libc::geteuid() }
        || stat.mode() & 0o7777 != 0o600
        || stat.nlink() != 1
    {
        return Err(io::Error::other(
            "playback lock is not a private regular file",
        ));
    }
    Ok((stat.dev(), stat.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn gate_is_per_profile_and_keeps_the_same_private_inode() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let first = PlaybackGate::acquire(&profile).unwrap();
        let lockfile = profile.join(NAME.to_str().unwrap());
        let initial = lockfile.symlink_metadata().unwrap();
        assert_eq!(initial.mode() & 0o7777, 0o600);
        assert_eq!(initial.nlink(), 1);
        assert!(
            matches!(PlaybackGate::acquire(&profile), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
        let _other = PlaybackGate::acquire(&tmp.path().join("other")).unwrap();

        // An ordinary store writer also locks the directory, not this file.
        let dir = File::open(&profile).unwrap();
        dir.try_lock().unwrap();
        drop(first);
        let _again = PlaybackGate::acquire(&profile).unwrap();
        let current = lockfile.symlink_metadata().unwrap();
        assert_eq!(
            (initial.dev(), initial.ino()),
            (current.dev(), current.ino())
        );
        assert!(
            !profile
                .join(papertoy_profile_store::PROFILE_FILENAME)
                .exists()
        );
    }

    #[test]
    fn unsafe_entries_are_rejected_without_modifying_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        crate::controller::private_dir(&profile).unwrap();
        let alias = tmp.path().join("alias");
        symlink(&profile, &alias).unwrap();
        for path in [&alias, &alias.join("."), &alias.join("")] {
            assert!(PlaybackGate::acquire(path).is_err());
        }

        let entry = profile.join(NAME.to_str().unwrap());
        let target = tmp.path().join("keep");
        symlink(&target, &entry).unwrap();
        assert!(PlaybackGate::acquire(&profile).is_err() && !target.exists());
        fs::write(&target, b"untouched").unwrap();
        fs::set_permissions(&target, Permissions::from_mode(0o600)).unwrap();
        assert!(PlaybackGate::acquire(&profile).is_err());
        assert_eq!(fs::read_link(&entry).unwrap(), target);
        fs::remove_file(&entry).unwrap();

        fs::hard_link(&target, &entry).unwrap();
        assert!(PlaybackGate::acquire(&profile).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"untouched");
        fs::remove_file(&entry).unwrap();

        fs::write(&entry, b"").unwrap();
        fs::set_permissions(&entry, Permissions::from_mode(0o640)).unwrap();
        assert!(PlaybackGate::acquire(&profile).is_err());
        fs::remove_file(&entry).unwrap();
        fs::create_dir(&entry).unwrap();
        assert!(PlaybackGate::acquire(&profile).is_err() && entry.is_dir());
    }
}
