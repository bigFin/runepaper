//! Offline recovery of the two active wallpaper records, without interpreting either one.
#[cfg(test)]
mod tests;
use crate::{playback_gate::PlaybackGate, recovery};
use std::{
    ffi::{CStr, CString, OsString},
    fs::{File, OpenOptions, Permissions, TryLockError},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Component, Path, PathBuf},
};

const HELP: &str = "Usage: papertoy-recover-wallpaper --profile-dir ABSOLUTE_DIR --confirm-offline\n\
Archive the active wallpaper profile and recovery record, then clear only those two entries.\n\
Before confirming: disable automatic starts, quit every current or legacy controller for this profile on every display, and wait for managed renderers, recorders and profile writers to exit. Keep them stopped until this command finishes. The locks detect cooperating activity, not idle or legacy controllers. This command never starts playback.";
const STAGING: &str = ".wallpaper-archive-staging-";
const ARCHIVE: &str = "wallpaper-archive-";
const WALLPAPER: &CStr = c"launcher.toml";

pub(crate) fn run(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let Some(path) = options(args)? else {
        println!("{HELP}");
        return Ok(());
    };
    match reset(&path, |_| Ok(()))? {
        Some(archive) => println!(
            "Archived wallpaper records at {}. The active wallpaper slot is empty; nothing was started.",
            archive.display()
        ),
        None => println!("No active wallpaper or recovery record to archive; nothing was started."),
    }
    Ok(())
}

fn options(mut args: impl Iterator<Item = OsString>) -> io::Result<Option<PathBuf>> {
    let mut path = None;
    let mut confirmed = false;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, HELP);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--profile-dir") if path.is_none() => {
                path = Some(PathBuf::from(args.next().ok_or_else(invalid)?))
            }
            Some("--confirm-offline") if !confirmed => confirmed = true,
            _ => return Err(invalid()),
        }
    }
    if !confirmed {
        return Err(invalid());
    }
    path.filter(|p| p.is_absolute())
        .map(Some)
        .ok_or_else(invalid)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    BeforePublish,
    ArchivePublished,
    ArchiveDurable,
    WallpaperUnlinked,
    WallpaperAbsenceDurable,
    WitnessUnlinked,
}

fn reset(
    path: &Path,
    mut checkpoint: impl FnMut(Phase) -> io::Result<()>,
) -> io::Result<Option<PathBuf>> {
    let gate = PlaybackGate::acquire_in(open_profile(path)?).map_err(|e| {
        io::Error::other(format!(
            "Cannot take the playback gate; keep controllers stopped and try again: {e}"
        ))
    })?;
    let dir = gate.directory();
    let _store = StoreLock::acquire(dir)?;
    let wallpaper = Source::open(dir, WALLPAPER)?;
    let witness = Source::open(dir, recovery::NAME)?;
    if wallpaper.is_none() && witness.is_none() {
        return Ok(None);
    }

    let temp = tempfile::Builder::new()
        .prefix(STAGING)
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(fd_path(dir))?;
    let stage_name = temp.path().file_name().unwrap().to_str().unwrap();
    let stage_key = CString::new(stage_name)?;
    let archive_key = CString::new(format!(
        "{ARCHIVE}{}",
        stage_name.strip_prefix(STAGING).unwrap()
    ))?;
    let stage = open_at(dir, &stage_key, libc::O_RDONLY | libc::O_DIRECTORY)?;
    stage.set_permissions(Permissions::from_mode(0o700))?;
    if let Some(source) = &wallpaper {
        source.copy_into(&stage, WALLPAPER)?;
    }
    if let Some(source) = &witness {
        source.copy_into(&stage, recovery::NAME)?;
    }
    checkpoint(Phase::BeforePublish)?;
    unchanged(dir, WALLPAPER, wallpaper.as_ref())?;
    unchanged(dir, recovery::NAME, witness.as_ref())?;
    stage.sync_all()?;
    publish(dir, &stage_key, &archive_key)?;
    let _ = temp.keep(); // The staging name no longer exists; never delete the published archive.
    let archive = path.join(archive_key.to_str().unwrap());
    checkpoint(Phase::ArchivePublished)
        .and_then(|()| dir.sync_all())
        .map_err(|e| {
            io::Error::other(format!(
                "Could not sync the archive at {}; active files were not removed: {e}",
                archive.display()
            ))
        })?;

    (|| {
        checkpoint(Phase::ArchiveDurable)?;
        // Check both entries before removing either. This detects a change
        // during copying, but is not a substitute for operator quiescence.
        unchanged(dir, WALLPAPER, wallpaper.as_ref())?;
        unchanged(dir, recovery::NAME, witness.as_ref())?;
        if wallpaper.is_some() { unlink(dir, WALLPAPER)?; }
        checkpoint(Phase::WallpaperUnlinked)?;
        // Never remove the witness unless wallpaper absence is already durable.
        dir.sync_all()?;
        checkpoint(Phase::WallpaperAbsenceDurable)?;
        unchanged(dir, WALLPAPER, None)?;
        unchanged(dir, recovery::NAME, witness.as_ref())?;
        if witness.is_some() { unlink(dir, recovery::NAME)?; }
        checkpoint(Phase::WitnessUnlinked)?;
        dir.sync_all()
    })().map_err(|e| io::Error::other(format!("Saved archive at {}. Reset did not finish; keep the profile offline and inspect it before retrying: {e}", archive.display())))?;
    Ok(Some(archive))
}

struct StoreLock<'a>(&'a File);

impl<'a> StoreLock<'a> {
    fn acquire(dir: &'a File) -> io::Result<Self> {
        dir.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => io::Error::other(
                "The profile store is busy; keep controllers stopped and try again",
            ),
            TryLockError::Error(e) => e,
        })?;
        Ok(Self(dir))
    }
}

impl Drop for StoreLock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn open_profile(path: &Path) -> io::Result<File> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) || parts.clone().next().is_none() {
        return Err(io::Error::other(
            "Choose an existing absolute private profile directory",
        ));
    }
    let mut dir = File::open("/")?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(io::Error::other(
                "The profile path must not contain parent traversal",
            ));
        };
        dir = open_at(
            &dir,
            &CString::new(name.as_bytes())?,
            libc::O_RDONLY | libc::O_DIRECTORY,
        )?;
    }
    crate::controller::validate_profile_directory(&dir.metadata()?)?;
    Ok(dir)
}

fn open_at(dir: &File, name: &CStr, flags: i32) -> io::Result<File> {
    // SAFETY: the directory fd and the C string remain live through openat.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    }
    // SAFETY: a successful openat transferred an owned fd.
    else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    identity: (u64, u64),
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

struct Source {
    pin: File,
    stamp: Stamp,
}

impl Source {
    fn open(dir: &File, name: &CStr) -> io::Result<Option<Self>> {
        let pin = match open_at(dir, name, libc::O_PATH) {
            Ok(pin) => pin,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let m = pin.metadata()?;
        // SAFETY: geteuid has no preconditions. The pinned inode is inspected
        // without opening a FIFO, link, device, or directory for reading.
        if !m.is_file()
            || m.uid() != unsafe { libc::geteuid() }
            || m.nlink() != 1
            || m.mode() & 0o7022 != 0
        {
            return Err(io::Error::other(format!(
                "Unsafe {name:?}: expected a user-owned regular file with one link and no group or public write access"
            )));
        }
        Ok(Some(Self {
            pin,
            stamp: Stamp {
                identity: (m.dev(), m.ino()),
                len: m.len(),
                modified: (m.mtime(), m.mtime_nsec()),
                changed: (m.ctime(), m.ctime_nsec()),
            },
        }))
    }

    fn copy_into(&self, dest: &File, name: &CStr) -> io::Result<()> {
        let mut src = File::open(fd_path(&self.pin))?.take(self.stamp.len.saturating_add(1));
        let mut dst = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(fd_path(dest).join(name.to_str().unwrap()))?;
        dst.set_permissions(Permissions::from_mode(0o600))?;
        if io::copy(&mut src, &mut dst)? != self.stamp.len {
            return Err(io::Error::other(format!(
                "{name:?} changed while being archived"
            )));
        }
        dst.sync_all()
    }
}

fn unchanged(dir: &File, name: &CStr, original: Option<&Source>) -> io::Result<()> {
    let current = Source::open(dir, name)?;
    if current.as_ref().map(|s| &s.stamp) == original.map(|s| &s.stamp) {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{name:?} changed; keep the profile offline"
        )))
    }
}

fn publish(dir: &File, stage: &CStr, archive: &CStr) -> io::Result<()> {
    // SAFETY: both names and the owning directory fd remain live through renameat2.
    let result = unsafe {
        libc::renameat2(
            dir.as_raw_fd(),
            stage.as_ptr(),
            dir.as_raw_fd(),
            archive.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn unlink(dir: &File, name: &CStr) -> io::Result<()> {
    // SAFETY: dir and name remain live through unlinkat. The final name is not followed.
    let result = unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
