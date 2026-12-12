// SPDX-License-Identifier: GPL-3.0-only
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
};

pub fn valid(key: &str) -> bool {
    (1..=256).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn open(dir: &Path, create: bool) -> io::Result<(File, PathBuf)> {
    crate::controller::prepare_private_dir(dir, create)?;
    let fd = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(dir)?;
    crate::controller::validate_profile_directory(&fd.metadata()?)?;
    let path = PathBuf::from(format!("/proc/self/fd/{}/shadertoy.key", fd.as_raw_fd()));
    Ok((fd, path))
}

fn check(meta: fs::Metadata) -> io::Result<()> {
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o777 != 0o600
        || meta.nlink() != 1
    {
        return Err(io::Error::other("Expected a private 0600 key file"));
    }
    Ok(())
}
pub fn load(dir: &Path) -> io::Result<Option<String>> {
    let read = || {
        let (_fd, path) = open(dir, false)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        check(file.metadata()?)?;
        let mut key = String::new();
        file.take(257).read_to_string(&mut key)?;
        if !valid(&key) {
            return Err(io::Error::other("Invalid remembered key"));
        }
        Ok(Some(key))
    };
    match read() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        r => r,
    }
}

pub fn store(dir: &Path, key: Option<&str>) -> io::Result<()> {
    if key.is_some_and(|k| !valid(k)) {
        return Err(io::Error::other("Invalid key"));
    }
    let (fd, path) = match open(dir, key.is_some()) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && key.is_none() => return Ok(()),
        r => r?,
    };
    fd.try_lock().map_err(io::Error::from)?;
    let result = publish(&fd, path, key);
    // A concurrent renderer fork may briefly share this open file description.
    let _ = fd.unlock();
    result
}

fn publish(fd: &File, path: PathBuf, key: Option<&str>) -> io::Result<()> {
    match fs::symlink_metadata(&path) {
        Ok(meta) => check(meta)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if key.is_none() {
                return Ok(());
            }
        }
        Err(e) => return Err(e),
    }
    if let Some(key) = key {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(key.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(&path)?;
    } else {
        fs::remove_file(path)?
    }
    fd.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_atomic_replacement_and_forget() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("profile");
        let path = dir.join("shadertoy.key");
        assert_eq!(load(&dir).unwrap(), None);
        store(&dir, Some("first")).unwrap();
        let old = File::open(&path).unwrap();
        assert_eq!(old.metadata().unwrap().mode() & 0o777, 0o600);
        store(&dir, Some("second")).unwrap();
        assert_ne!(
            old.metadata().unwrap().ino(),
            path.metadata().unwrap().ino()
        );
        assert_eq!(load(&dir).unwrap().as_deref(), Some("second"));
        store(&dir, None).unwrap();
        assert!(!path.exists());
        std::os::unix::fs::symlink("/dev/null", &path).unwrap();
        assert!(load(&dir).is_err());
        assert!(store(&dir, None).is_err());
        assert!(
            !store(&dir, Some("secret"))
                .unwrap_err()
                .to_string()
                .contains("secret")
        );
    }
}
