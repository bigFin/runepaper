// SPDX-License-Identifier: GPL-3.0-only
//! Shared bounded reads and locked atomic updates for local preference files.
use papertoy_profile_store::MAX_DOCUMENT_BYTES;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

pub(crate) trait Preferences:
    Default + Clone + PartialEq + Serialize + DeserializeOwned
{
    const FILENAME: &'static str;
    fn validate(&self) -> io::Result<()>;
}

#[derive(Default)]
pub(crate) struct PreferenceStore<T> {
    dir: PathBuf,
    pub(crate) prefs: T,
    error: Option<String>,
}

pub(crate) fn read<T: Preferences>(path: &Path) -> io::Result<T> {
    // Never follow a link or block on a FIFO, even if the entry changed after
    // opening the profile directory.
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut text = String::new();
    file.take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(io::Error::other("file exceeds 8 MiB"));
    }
    let doc: T = toml::from_str(&text).map_err(io::Error::other)?;
    doc.validate()?;
    Ok(doc)
}

impl<T: Preferences> PreferenceStore<T> {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(T::FILENAME);
        let result = match crate::controller::prepare_private_dir(dir, false) {
            Ok(()) => read(&path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(e),
        };
        let (prefs, error) = match result {
            Ok(prefs) => (prefs, None),
            Err(e) => (
                T::default(),
                Some(format!(
                    "Cannot load {}: {e}. Fix the preferences file and restart PaperToy.",
                    path.display()
                )),
            ),
        };
        Self {
            dir: dir.into(),
            prefs,
            error,
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn save(&mut self, edit: impl FnOnce(&mut T)) -> Result<(), String> {
        if let Some(err) = &self.error {
            return Err(err.clone());
        }
        let mut next = self.prefs.clone();
        edit(&mut next);
        let path = self.dir.join(T::FILENAME);
        let mut replaced = false;
        let result = (|| -> io::Result<()> {
            crate::controller::private_dir(&self.dir)?;
            let directory = File::open(&self.dir)?;
            // Use the same write lock as the launcher. Never overwrite another
            // controller's changes or a now-unsupported document.
            directory.try_lock().map_err(io::Error::from)?;
            let result = (|| {
                if read::<T>(&path)? != self.prefs {
                    return Err(io::Error::other(
                        "preferences changed outside this window; restart PaperToy to reload them",
                    ));
                }
                if next == self.prefs {
                    return Ok(());
                }
                let text = toml::to_string(&next).map_err(io::Error::other)?;
                if text.len() > MAX_DOCUMENT_BYTES {
                    return Err(io::Error::other("document exceeds 8 MiB"));
                }
                let mut staging =
                    tempfile::NamedTempFile::with_prefix_in(".preferences-", &self.dir)?;
                staging.write_all(text.as_bytes())?;
                staging.as_file().sync_all()?;
                staging.persist(&path)?;
                replaced = true;
                directory.sync_all()
            })();
            // A renderer fork can briefly inherit the descriptor, so closing
            // this copy alone does not necessarily release the lock.
            let _ = directory.unlock();
            result
        })();
        match result {
            Ok(()) => {
                self.prefs = next;
                Ok(())
            }
            Err(e) if replaced => {
                let message = format!(
                    "Replaced {}, but could not sync its directory: {e}. Restart PaperToy to reload the visible file.",
                    path.display()
                );
                self.error = Some(message.clone());
                Err(message)
            }
            Err(e) => Err(format!(
                "Cannot save {}: {e}. No replacement made.",
                path.display()
            )),
        }
    }
}
