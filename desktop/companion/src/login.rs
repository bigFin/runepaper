//! XDG tray opt-in and explicit migration of exact legacy login entries.
use std::{
    env, fs, io,
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const ENTRY: &str = "io.github.bigFin.PapertoyDesktop.desktop";
const TRAY_MARKER: &str = "papertoy-desktop/start-in-tray-managed";
const LEGACY_HEADER: &str = "[Desktop Entry]\nType=Application\nName=Restore Papertoy wallpaper\nTerminal=false\nStartupNotify=false\nX-Papertoy-Managed=true\n";
const TRAY_HEADER: &str = "[Desktop Entry]\nType=Application\nName=Start Papertoy in the tray\nTerminal=false\nStartupNotify=false\nX-Papertoy-Managed=true\n";
pub const MANAGED_TRAY_NOTICE: &str =
    "Your configuration manages startup. Papertoy starts in the tray without restoring wallpaper.";

#[derive(Default)]
pub struct Login {
    file: PathBuf,
    launcher: Option<PathBuf>,
    entry: Entry,
    pub managed_tray: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Entry {
    #[default]
    Absent,
    Legacy(PathBuf, String),
    Tray(String),
    Custom {
        invokes_desktop: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Migrate,
    Enable,
    Disable,
}

impl Change {
    pub fn label(self) -> &'static str {
        match self {
            Self::Migrate => "Change legacy login entry to tray-only",
            Self::Enable => "Enable tray login",
            Self::Disable => "Disable tray login",
        }
    }
}

// Keep the profile symlink spelling in Exec; its store target changes on upgrade.
// Verify it reaches the launcher named in the installed package's desktop entry.
fn launcher(roots: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    roots
        .filter(|root| root.is_absolute() && !root.starts_with("/nix/store"))
        .find_map(|share| {
            let stable = share.parent()?.join("bin/papertoy-desktop");
            let meta = fs::metadata(&stable).ok()?;
            if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                return None;
            }
            let entry = fs::read_to_string(share.join("applications").join(ENTRY)).ok()?;
            let exe = Path::new(entry.lines().find_map(|l| l.strip_prefix("Exec="))?);
            (exe.is_absolute() && fs::canonicalize(exe).ok()? == fs::canonicalize(&stable).ok()?)
                .then_some(stable)
        })
}
fn contents(exe: &Path, legacy: bool) -> io::Result<String> {
    let s = exe
        .to_str()
        .filter(|s| !s.chars().any(|c| c.is_control() || "\"\\$`%".contains(c)))
        .ok_or_else(|| io::Error::other("Unsupported character in package launcher path"))?;
    let (header, flag) = if legacy {
        (LEGACY_HEADER, "--background")
    } else {
        (TRAY_HEADER, "--tray-only")
    };
    Ok(format!("{header}Exec=\"{s}\" {flag}\n"))
}
impl Login {
    pub fn discover(config: PathBuf, data: PathBuf) -> io::Result<Self> {
        // This is per user and deliberately independent of --profile-dir.
        let managed_tray = config.join(TRAY_MARKER).try_exists()?;
        let dirs = env::var_os("XDG_DATA_DIRS")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let file = config.join("autostart").join(ENTRY);
        Ok(Self {
            entry: Self::entry(&file),
            file,
            launcher: launcher(std::iter::once(data).chain(env::split_paths(&dirs))),
            managed_tray,
        })
    }
    fn entry(path: &Path) -> Entry {
        let unmanaged = || Entry::Custom {
            invokes_desktop: true,
        };
        // Never follow a link or block waiting on an unrelated FIFO. Check
        // the file we actually opened and bound the read if it grows.
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Entry::Absent,
            Err(_) => return unmanaged(),
        };
        if !file
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() < 8192)
        {
            return unmanaged();
        }
        let mut s = String::new();
        if !file
            .take(8192)
            .read_to_string(&mut s)
            .is_ok_and(|n| n < 8192)
        {
            return unmanaged();
        }
        for (header, suffix, legacy) in [
            (LEGACY_HEADER, "\" --background\n", true),
            (TRAY_HEADER, "\" --tray-only\n", false),
        ] {
            if let Some(exe) = s
                .strip_prefix(header)
                .and_then(|s| s.strip_prefix("Exec=\""))
                .and_then(|s| s.strip_suffix(suffix))
                .map(Path::new)
                && exe.is_absolute()
                && exe.ends_with("bin/papertoy-desktop")
                && contents(exe, legacy).is_ok_and(|expected| expected == s)
            {
                return if legacy {
                    Entry::Legacy(exe.to_owned(), s)
                } else {
                    Entry::Tray(s)
                };
            }
        }
        Entry::Custom {
            invokes_desktop: s.lines().any(|line| {
                let line = line.trim_start();
                (line.starts_with("Exec=") || line.starts_with("TryExec="))
                    && (line.contains("papertoy-desktop")
                        || line.contains("papertoy-companion")
                        || line.contains(ENTRY.trim_end_matches(".desktop")))
            }),
        }
    }
    pub fn action(&self) -> Option<Change> {
        match self.entry {
            Entry::Legacy(..) => Some(Change::Migrate),
            Entry::Tray(..) if !self.managed_tray => Some(Change::Disable),
            Entry::Absent if !self.managed_tray => Some(Change::Enable),
            _ => None,
        }
    }
    pub fn notice(&self) -> Option<&'static str> {
        match self.entry {
            Entry::Custom {
                invokes_desktop: true,
            } => Some(
                "Existing login entry was left unchanged. Review it: an older Papertoy launcher can still restore wallpaper at sign-in.",
            ),
            Entry::Custom {
                invokes_desktop: false,
            } => Some(
                "Existing custom login entry was left unchanged. Review its command before switching packages.",
            ),
            Entry::Legacy(..) => Some(
                "The legacy login entry was left unchanged. RunePaper does not restore wallpaper from it. Change it to tray-only to keep older packages from restoring wallpaper.",
            ),
            _ => None,
        }
    }
    pub fn change(&mut self, action: Change) -> io::Result<&'static str> {
        // An external edit between opening Settings and clicking must not
        // switch the action (for example, from migration to removal).
        let observed = Self::entry(&self.file);
        if self.entry != observed || self.action() != Some(action) {
            self.entry = observed;
            return Err(io::Error::other(
                "Login entry changed; inspect it before editing",
            ));
        }
        let (exe, legacy) = match (observed, action) {
            (Entry::Tray(..), Change::Disable) => {
                fs::remove_file(&self.file)?;
                self.entry = Entry::Absent;
                return Ok("Tray login disabled. The current wallpaper is unchanged.");
            }
            (Entry::Legacy(exe, old), Change::Migrate) => (exe, Some(old)),
            (Entry::Absent, Change::Enable) => (
                self.launcher.clone().ok_or_else(|| io::Error::other("Install the desktop package in a profile and expose its share directory in XDG_DATA_DIRS first"))?,
                None,
            ),
            _ => return Err(io::Error::other("Login entry changed; inspect it before editing")),
        };
        let bytes = contents(&exe, false)?;
        let dir = self
            .file
            .parent()
            .ok_or_else(|| io::Error::other("No autostart directory"))?;
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes.as_bytes())?;
        tmp.as_file().sync_all()?;
        if let Some(old) = legacy {
            if !matches!(Self::entry(&self.file), Entry::Legacy(_, current) if current == old) {
                return Err(io::Error::other(
                    "Login entry changed; inspect it before editing",
                ));
            }
            tmp.persist(&self.file)?;
            self.entry = Entry::Tray(bytes);
            return Ok("Login entry changed to tray-only. The current wallpaper is unchanged.");
        }
        tmp.persist_noclobber(&self.file).map_err(|e| {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                io::Error::other(format!(
                    "Existing login entry left unchanged: {}",
                    self.file.display()
                ))
            } else {
                e.error
            }
        })?;
        self.entry = Entry::Tray(bytes);
        Ok("Tray login enabled. Wallpaper will not start at sign-in.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixtures live under the build's own output directory, not tempdir():
    // that keeps them inside a path this checkout resolves normally on every
    // platform the desktop tests run on, and each test gets a fresh copy.
    fn tmp(name: &str) -> PathBuf {
        let dir = Path::new(env!("OUT_DIR")).join("login-tests").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn executable(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
    }

    fn entry(share: &Path, exec: &str) {
        fs::create_dir_all(share.join("applications")).unwrap();
        fs::write(
            share.join("applications").join(ENTRY),
            format!("[Desktop Entry]\nType=Application\nName=Papertoy Settings\nExec={exec}\n"),
        )
        .unwrap();
    }

    // Fabric joins the package into a profile and rewrites the desktop entry to
    // the profile wrapper. Lookup accepts that wrapper and keeps the stable
    // profile spelling in Exec, because the store target changes on upgrade.
    #[test]
    fn accepts_profile_share_sibling_bin_and_writes_stable_exec() {
        let dir = tmp("profile");
        executable(&dir.join("store/real-package/bin/papertoy-desktop"));
        let profile = dir.join("profile");
        std::os::unix::fs::symlink(dir.join("store/real-package"), &profile).unwrap();
        let root = profile.join("share");
        let launcher_path = profile.join("bin/papertoy-desktop");
        entry(&root, launcher_path.to_str().unwrap());
        assert_eq!(launcher(std::iter::once(root)), Some(launcher_path.clone()));
        assert_eq!(
            contents(&launcher_path, false).unwrap(),
            format!(
                "{TRAY_HEADER}Exec=\"{}\" --tray-only\n",
                launcher_path.display()
            ),
            "Exec must keep the stable profile path so upgrades do not break it"
        );
    }

    // The installed entry can name a symlink chain that reaches the launcher
    // through a different spelling than the sibling `bin` path. Lookup must
    // compare resolved paths, and return the stable sibling spelling.
    #[test]
    fn accepts_exec_canonicalized_through_symlinks() {
        let dir = tmp("symlinks");
        let root = dir.join("share");
        let real = dir.join("store/real-package/bin");
        executable(&real.join("papertoy-desktop"));
        std::os::unix::fs::symlink(&real, dir.join("bin")).unwrap();
        // A per-file link, so this fails if either side is compared as text
        // instead of resolved, and if a store upgrade replaces the file.
        let installed = dir.join("installed");
        fs::create_dir_all(&installed).unwrap();
        std::os::unix::fs::symlink(
            dir.join("bin/papertoy-desktop"),
            installed.join("papertoy-desktop"),
        )
        .unwrap();
        entry(&root, &installed.join("papertoy-desktop").to_string_lossy());
        assert_eq!(
            launcher(std::iter::once(root)),
            Some(dir.join("bin/papertoy-desktop"))
        );
    }

    #[test]
    fn rejects_absent_share_root_or_entry() {
        let dir = tmp("absent");
        let root = dir.join("share");
        let stable = dir.join("bin/papertoy-desktop");
        executable(&stable);
        fs::create_dir_all(&root).unwrap();
        assert_eq!(launcher(std::iter::once(root.clone())), None, "no entry");
        assert_eq!(
            launcher(std::iter::once(dir.join("missing/share"))),
            None,
            "share root absent"
        );
        entry(&root, stable.to_str().unwrap());
        assert_eq!(launcher(std::iter::once(root)), Some(stable));
    }

    #[test]
    fn rejects_mismatched_entry_relative_or_store_roots() {
        let dir = tmp("mismatch");
        let root = dir.join("share");
        let stable = dir.join("bin/papertoy-desktop");
        executable(&stable);
        let other = dir.join("other/bin/papertoy-desktop");
        executable(&other);
        // Run from this test's directory, so the relative spellings below
        // resolve here; rejecting them then shows the absolute-path rule.
        env::set_current_dir(&dir).unwrap();
        fs::create_dir_all("share").unwrap();
        fs::create_dir_all("bin").unwrap();
        for exec in [
            other.to_str().unwrap(),
            "papertoy-desktop",
            "./bin/papertoy-desktop",
            "/nix/store/00-real-package/bin/papertoy-desktop",
            "",
        ] {
            entry(&root, exec);
            assert_eq!(
                launcher(std::iter::once(root.clone())),
                None,
                "Exec={exec:?}"
            );
        }
        // A launcher spelled through a relative path: its own text still
        // matches what `contents` would write, so only the absolute-path rule
        // rejects it.
        entry(&root, "bin/papertoy-desktop");
        assert_eq!(
            launcher(std::iter::once(root.clone())),
            None,
            "relative Exec"
        );
        entry(&root, stable.to_str().unwrap());
        assert_eq!(
            launcher(std::iter::once(root.clone())),
            Some(stable.clone()),
            "control: a valid entry passes"
        );
        assert_eq!(
            launcher(std::iter::once(PathBuf::from("share"))),
            None,
            "relative root, even with a valid entry in it"
        );
        assert_eq!(
            launcher(std::iter::once(PathBuf::from(
                "/nix/store/00-package/share"
            ))),
            None,
            "store roots change on upgrade"
        );
    }

    #[test]
    fn rejects_launcher_that_is_not_an_executable_file() {
        let dir = tmp("mode");
        let root = dir.join("share");
        let stable = dir.join("bin/papertoy-desktop");
        executable(&stable);
        entry(&root, stable.to_str().unwrap());
        assert_eq!(
            launcher(std::iter::once(root.clone())),
            Some(stable.clone())
        );
        fs::set_permissions(&stable, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            launcher(std::iter::once(root.clone())),
            None,
            "not executable"
        );
        fs::remove_file(&stable).unwrap();
        fs::create_dir(&stable).unwrap();
        assert_eq!(launcher(std::iter::once(root)), None, "directory, not file");

        // A profile's `bin` is a link to the package, so the launcher reached
        // through it is a link too; the mode that counts is the file's own.
        let dir = tmp("mode-link");
        let root = dir.join("share");
        executable(&dir.join("store/package/bin/papertoy-desktop"));
        std::os::unix::fs::symlink(dir.join("store/package/bin"), dir.join("bin")).unwrap();
        let linked = dir.join("bin/papertoy-desktop");
        entry(&root, linked.to_str().unwrap());
        assert_eq!(
            launcher(std::iter::once(root.clone())),
            Some(linked.clone())
        );
        let real = dir.join("store/package/bin/papertoy-desktop");
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            launcher(std::iter::once(root)),
            None,
            "the target behind a link must be executable too"
        );
    }

    // XDG_DATA_DIRS can list several roots. One that has no usable entry must
    // not hide a later root that does.
    #[test]
    fn skips_unusable_roots_and_retries_a_later_match() {
        let dir = tmp("roots");
        let empty = dir.join("empty/share");
        fs::create_dir_all(&empty).unwrap();
        let stale = dir.join("stale/share");
        executable(&dir.join("stale/bin/papertoy-desktop"));
        entry(&stale, "/nix/store/00-old/bin/papertoy-desktop");
        let good = dir.join("good/share");
        let good_launcher = dir.join("good/bin/papertoy-desktop");
        executable(&good_launcher);
        entry(&good, good_launcher.to_str().unwrap());
        assert_eq!(
            launcher(vec![empty, stale, good].into_iter()),
            Some(good_launcher)
        );
    }

    #[test]
    fn managed_autostart_contents_must_match_the_stable_scheme() {
        let dir = tmp("managed");
        let file = dir.join("autostart").join(ENTRY);
        // Keep the fixture root out of the long Exec below, or it repeats
        // itself along with the padding.
        let link = dir.join("m");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let exe = link.join("bin/papertoy-desktop");
        let good = contents(&exe, true).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        // At 8192 bytes the file is over the cap; one byte less is under it.
        // Both are still a valid entry as text, so the cap is the only thing
        // that can tell them apart.
        let entry_of = |len: usize| {
            contents(
                &dir.join(" ".repeat(len - good.len() + 1))
                    .join("bin/papertoy-desktop"),
                true,
            )
            .unwrap()
        };
        let write = |s: &str| {
            fs::write(&file, s).unwrap();
            matches!(Login::entry(&file), Entry::Legacy(..))
        };
        assert_eq!(entry_of(8191).len(), 8191);
        assert!(write(&entry_of(8191)), "under the cap");
        assert_eq!(entry_of(8192).len(), 8192);
        assert!(!write(&entry_of(8192)), "at the cap");
        assert!(write(&good), "canonical stable entry");
        for bad in [
            good.replace(" --background\n", "\n"),
            good.replace("Terminal=false", "Terminal=true"),
            good.replace("Exec=\"", "Exec="),
            good.replace("X-Papertoy-Managed=true\n", ""),
            format!("{good}Exec=/tmp/other\n"),
            // Long, but under the cap: rejected for its text, not its size.
            format!("{good}{}", "x".repeat(8191 - good.len())),
            "# custom\n".into(),
        ] {
            assert!(!write(&bad), "rejected variant {bad:?}");
        }
        // An entry filed here that names a launcher through a relative path:
        // its own text still matches what `contents` would write for that
        // path, so only the absolute-path rule rejects it.
        assert!(!write(
            &contents(Path::new("bin/papertoy-desktop"), true).unwrap()
        ));
        assert!(!write(
            &contents(Path::new("/other/unrelated"), true).unwrap()
        ));

        // Control: an entry that names another absolute launcher is still
        // managed, so the loop above is not rejecting because of the fixture.
        let control = contents(&dir.join("other/bin/papertoy-desktop"), true).unwrap();
        assert!(write(&control), "control: another absolute launcher passes");
        fs::write(&file, &good).unwrap();
        let link = dir.join("link.desktop");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(
            matches!(Login::entry(&link), Entry::Custom { .. }),
            "symlinked entries are refused"
        );
        assert_eq!(Login::entry(&dir.join("missing.desktop")), Entry::Absent);
    }

    #[test]
    fn never_overwrites_other_entries_or_removes_hand_edits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("autostart").join(ENTRY);
        let mut login = Login {
            file: file.clone(),
            launcher: Some("/test profile/bin/papertoy-desktop".into()),
            ..Login::default()
        };
        login.change(Change::Enable).unwrap();
        assert_eq!(login.action(), Some(Change::Disable));
        let custom = "[Desktop Entry]\nExec=/other/bin/papertoy-desktop --background\n";
        fs::write(&file, custom).unwrap();
        assert!(login.change(Change::Disable).is_err());
        assert!(login.change(Change::Enable).is_err());
        assert!(login.change(Change::Migrate).is_err());
        assert!(login.notice().unwrap().contains("can still restore"));
        assert_eq!(fs::read_to_string(&file).unwrap(), custom);
        assert!(contents(Path::new("/test/%u/bin/papertoy-desktop"), false).is_err());
    }

    #[test]
    fn legacy_migration_is_explicit_and_preserves_the_launcher_path() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let data = dir.path().join("data");
        let file = config.join("autostart").join(ENTRY);
        let marker = config.join(TRAY_MARKER);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let launcher = Path::new("/test profile/bin/papertoy-desktop");
        let existing = contents(launcher, true).unwrap();
        fs::write(&file, &existing).unwrap();
        fs::write(&marker, "").unwrap();

        let mut policy = Login::discover(config.clone(), data.clone()).unwrap();
        assert!(policy.managed_tray);
        assert_eq!(policy.action(), Some(Change::Migrate));
        assert_eq!(fs::read_to_string(&file).unwrap(), existing);
        policy.change(Change::Migrate).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            contents(launcher, false).unwrap()
        );
        assert_eq!(policy.action(), None);
        assert!(policy.change(Change::Disable).is_err());

        fs::remove_file(marker).unwrap();
        let mut policy = Login::discover(config, data).unwrap();
        assert!(!policy.managed_tray);
        assert_eq!(policy.action(), Some(Change::Disable));
        policy.change(Change::Disable).unwrap();
        assert!(!file.exists());
    }
}
