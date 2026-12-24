// SPDX-License-Identifier: GPL-3.0-only
//! A private list of picker identities, independent of wallpaper recovery.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, hash_map::RandomState},
    fs::OpenOptions,
    hash::BuildHasher,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

const FILE: &str = "favorites.toml";
const MAX_ENTRIES: usize = 512;
const MAX_BYTES: usize = 256 * 1024;
const QUIT_FLUSH_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) struct SaveQueue<T = String> {
    writes: Sender<T>,
    finished: Receiver<()>,
    queued: bool,
}

pub(super) struct SaveWorker<T> {
    writes: Receiver<T>,
    finished: Sender<()>,
}

pub(super) fn save_channel<T>() -> (SaveQueue<T>, SaveWorker<T>) {
    let (send, receive) = mpsc::channel();
    let (finished, wait) = mpsc::channel();
    (
        SaveQueue {
            writes: send,
            finished: wait,
            queued: false,
        },
        SaveWorker {
            writes: receive,
            finished,
        },
    )
}

impl<T> SaveQueue<T> {
    pub fn send(&mut self, write: T) -> io::Result<()> {
        self.writes
            .send(write)
            .map_err(|_| io::Error::other("Save worker is unavailable"))?;
        self.queued = true;
        Ok(())
    }

    pub fn close(self) -> Option<Receiver<()>> {
        drop(self.writes);
        self.queued.then_some(self.finished)
    }
}

pub(super) fn flush_on_quit(completions: impl IntoIterator<Item = Receiver<()>>) {
    let deadline = std::time::Instant::now() + QUIT_FLUSH_TIMEOUT;
    for finished in completions {
        let _ =
            finished.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()));
    }
}

impl<T> SaveWorker<T> {
    pub fn run(
        self,
        mut save: impl FnMut(&T) -> io::Result<()>,
        mut report: impl FnMut(io::Result<()>),
    ) {
        let Self { writes, finished } = self;
        while let Ok(text) = writes.recv() {
            let latest = writes.try_iter().last().unwrap_or(text);
            report(save(&latest));
        }
        // Close only after the final save attempt has settled.
        drop(finished);
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Favorites {
    shaders: BTreeSet<String>,
    // Record the state the user saw and chose, not a toggle to replay against
    // a potentially different state on disk.
    #[serde(skip)]
    pending: Option<BTreeMap<String, bool>>,
}

pub(super) fn local(path: &Path) -> String {
    // Catalog admits only UTF-8 paths. Full paths distinguish watched folders
    // containing files with the same name.
    format!("local:{}", path.display())
}

pub(super) fn community(id: &str) -> String {
    format!("community:{id}")
}

impl Favorites {
    pub fn loading() -> Self {
        Self {
            pending: Some(BTreeMap::new()),
            ..Self::default()
        }
    }

    pub fn load(dir: &Path) -> Self {
        Self::read(dir).unwrap_or_default()
    }

    pub fn finish_load(&mut self, mut loaded: Self) -> io::Result<Option<String>> {
        let Some(pending) = self.pending.take() else {
            return Ok(None);
        };
        for (id, starred) in &pending {
            if *starred {
                loaded.shaders.insert(id.clone());
            } else {
                loaded.shaders.remove(id);
            }
        }
        // Even a failed write must not undo edits the picker already showed.
        *self = loaded;
        if pending.is_empty() {
            Ok(None)
        } else {
            self.encode().map(Some)
        }
    }

    fn read(dir: &Path) -> io::Result<Self> {
        crate::controller::prepare_private_dir(dir, false)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(FILE))?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut text = String::new();
        file.take(MAX_BYTES as u64 + 1).read_to_string(&mut text)?;
        if text.len() > MAX_BYTES {
            return Err(io::Error::other("Favorites file is too large"));
        }
        let data: Self = toml::from_str(&text).map_err(io::Error::other)?;
        if data.shaders.len() > MAX_ENTRIES {
            return Err(io::Error::other("too many Favorites"));
        }
        Ok(data)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.shaders.contains(id)
    }

    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.shaders.iter().map(String::as_str)
    }

    pub fn toggle(
        &mut self,
        id: String,
        save: impl FnOnce(String) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut next = Self {
            shaders: self.shaders.clone(),
            pending: None,
        };
        let starred = !next.shaders.remove(&id);
        if starred {
            next.shaders.insert(id.clone());
        }
        if let Some(pending) = &mut self.pending {
            next.encode()?;
            pending.insert(id, starred);
            self.shaders = next.shaders;
            return Ok(());
        }
        if let Err(error) = next.encode().and_then(save) {
            // A failed merge may exceed a limit; permit removals to get back
            // under it without discarding the merged in-memory choices.
            if !starred && self.encode().is_err() {
                *self = next;
            }
            return Err(error);
        }
        *self = next;
        Ok(())
    }

    fn encode(&self) -> io::Result<String> {
        if self.shaders.len() > MAX_ENTRIES {
            return Err(io::Error::other("Favorites is full (512 shaders)"));
        }
        let text = toml::to_string(self).map_err(io::Error::other)?;
        if text.len() > MAX_BYTES {
            return Err(io::Error::other("Favorites file would be too large"));
        }
        Ok(text)
    }

    #[cfg(test)]
    pub fn toggle_on_disk(&mut self, dir: &Path, id: String) -> io::Result<()> {
        self.toggle(id, |text| Self::save(dir, &text))
    }

    pub fn save(dir: &Path, text: &str) -> io::Result<()> {
        crate::controller::private_dir(dir)?;
        let mut temp = tempfile::NamedTempFile::with_prefix_in(".favorites-", dir)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(dir.join(FILE))?;
        Ok(())
    }
}

/// Shuffle only the visible candidates. A singleton different from the
/// current shader is useful too; an unchanged selection needs no new preview.
pub(super) fn shuffle<T>(
    items: impl Iterator<Item = T>,
    current: impl Fn(&T) -> bool,
) -> Option<T> {
    let candidates: Vec<_> = items.filter(|item| !current(item)).collect();
    if candidates.is_empty() {
        return None;
    }
    let entropy = RandomState::new().hash_one("shader shuffle");
    let index = ((u128::from(entropy) * candidates.len() as u128) >> 64) as usize;
    candidates.into_iter().nth(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn private_tempdir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn delayed_disk_read_merges_explicit_stars_and_unstars() {
        let dir = private_tempdir();
        let mut disk = Favorites::default();
        for id in ["keep", "also-star", "unstar"] {
            disk.toggle_on_disk(dir.path(), community(id)).unwrap();
        }
        let path = dir.path().to_owned();
        let (release, gate) = std::sync::mpsc::channel();
        let reading = std::thread::spawn(move || {
            gate.recv().unwrap();
            Favorites::load(&path)
        });
        let mut draft = Favorites::loading();
        for id in ["new", "also-star", "unstar", "unstar", "cancel", "cancel"] {
            draft
                .toggle(community(id), |_| panic!("wrote before loading"))
                .unwrap();
        }
        assert!(draft.contains("community:new") && !draft.contains("community:unstar"));
        assert!(Favorites::load(dir.path()).contains("community:unstar"));
        release.send(()).unwrap();
        let merged = draft.finish_load(reading.join().unwrap()).unwrap().unwrap();
        Favorites::save(dir.path(), &merged).unwrap();
        let expected = ["keep", "also-star", "new"]
            .into_iter()
            .map(community)
            .collect();
        assert_eq!(draft.shaders, expected);
        assert_eq!(Favorites::load(dir.path()).shaders, expected);
    }

    fn recover_async_input(input: &str) {
        let dir = private_tempdir();
        let path = dir.path().join(FILE);
        fs::write(&path, input).unwrap();
        let mut draft = Favorites::loading();
        assert!(
            draft
                .finish_load(Favorites::load(dir.path()))
                .unwrap()
                .is_none()
        );
        assert!(draft.shaders.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), input);
        let mut draft = Favorites::loading();
        draft
            .toggle(community("new"), |_| panic!("wrote before loading"))
            .unwrap();
        let merged = draft
            .finish_load(Favorites::load(dir.path()))
            .unwrap()
            .unwrap();
        Favorites::save(dir.path(), &merged).unwrap();
        assert!(Favorites::load(dir.path()).contains("community:new"));
    }

    #[test]
    fn invalid_toml_does_not_clobber_edits_or_rewrite_on_read() {
        recover_async_input("shaders = [");
    }

    #[test]
    fn oversized_toml_does_not_clobber_edits_or_rewrite_on_read() {
        recover_async_input(&format!(
            "shaders = ['community:old']\n#{}",
            "x".repeat(MAX_BYTES)
        ));
    }

    #[test]
    fn persists_separate_identities_without_touching_launcher() {
        let dir = private_tempdir();
        let profile = dir.path().join("profile");
        let mut data = Favorites::load(&profile);
        assert!(!profile.exists());
        let a = local(Path::new("/watch one/雪\nJade.glsl"));
        let b = local(Path::new("/watch two/雪\nJade.glsl"));
        let c = community("Jade");
        data.toggle_on_disk(&profile, a.clone()).unwrap();
        let launcher = profile.join("launcher.toml");
        fs::write(&launcher, b"launcher and recovery hashes").unwrap();
        data.toggle_on_disk(&profile, c.clone()).unwrap();
        let mut loaded = Favorites::load(&profile);
        assert!(loaded.contains(&a) && loaded.contains(&c) && !loaded.contains(&b));
        loaded.toggle_on_disk(&profile, a.clone()).unwrap();
        assert!(!Favorites::load(&profile).contains(&a));
        assert_eq!(fs::read(launcher).unwrap(), b"launcher and recovery hashes");
        assert_eq!(
            fs::metadata(profile.join(FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn atomically_replaces_file_and_keeps_state_on_rename_failure() {
        let dir = private_tempdir();
        let path = dir.path().join(FILE);
        let mut data = Favorites::default();
        let a = community("A");
        let b = community("B");
        data.toggle_on_disk(dir.path(), a.clone()).unwrap();
        let before = fs::read(&path).unwrap();
        let mut old_reader = fs::File::open(&path).unwrap();
        data.toggle_on_disk(dir.path(), b.clone()).unwrap();
        let mut old_bytes = vec![];
        old_reader.read_to_end(&mut old_bytes).unwrap();
        assert_eq!(old_bytes, before);
        assert_ne!(fs::read(&path).unwrap(), before);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(Favorites::load(dir.path()).shaders.is_empty());
        assert!(data.toggle_on_disk(dir.path(), a.clone()).is_err());
        assert!(data.contains(&a) && data.contains(&b));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn bounds_reads_and_writes_and_recovers_from_invalid_files() {
        let dir = private_tempdir();
        let path = dir.path().join(FILE);
        let mut data = Favorites {
            shaders: (0..MAX_ENTRIES)
                .map(|i| community(&i.to_string()))
                .collect(),
            ..Favorites::default()
        };
        let text = toml::to_string(&data).unwrap();
        fs::write(&path, &text).unwrap();
        assert_eq!(Favorites::load(dir.path()).shaders.len(), MAX_ENTRIES);
        assert!(data.toggle_on_disk(dir.path(), community("extra")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        data.shaders.insert(community("extra"));
        for invalid in [
            toml::to_string(&data).unwrap(),
            " ".repeat(MAX_BYTES + 1),
            "bad".into(),
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(Favorites::load(dir.path()).shaders.is_empty());
        }
        let mut recovered = Favorites::load(dir.path());
        assert!(
            recovered
                .toggle_on_disk(dir.path(), "x".repeat(MAX_BYTES))
                .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "bad");
        recovered
            .toggle_on_disk(dir.path(), community("valid"))
            .unwrap();
        assert!(Favorites::load(dir.path()).contains("community:valid"));
    }

    #[test]
    fn shuffle_excludes_current_and_handles_zero_or_one_alternatives() {
        assert_eq!(shuffle(std::iter::empty::<i32>(), |n| *n == 1), None);
        assert_eq!(shuffle([1].into_iter(), |n| *n == 1), None);
        assert_eq!(shuffle([1, 2].into_iter(), |n| *n == 1), Some(2));
        assert_eq!(shuffle([4].into_iter(), |n| *n == 1), Some(4));
        for current in 1..=4 {
            let next = shuffle(1..=4, |n| *n == current).unwrap();
            assert!((1..=4).contains(&next) && next != current);
        }
    }
}
