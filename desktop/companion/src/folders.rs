//! Library preferences are not part of the confirmed wallpaper profile.
use crate::{Settings, catalog::Command, file_browser};
use rune::{
    AppHandle, El, FileDialogOptions, LiveRegion, ScrollSpec, Tx, col, row, text,
    tok::{space, type_},
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    version: u32,
    roots: Vec<PathBuf>,
}

#[derive(Default)]
pub struct Folders {
    path: PathBuf,
    extra: Vec<PathBuf>,
    load_error: Option<String>,
    pub epoch: u64,
    pub open: bool,
    input: rune::TextEdit,
    notice: String,
    file_browser: file_browser::Browser,
    file_browser_handle: Option<AppHandle<Settings>>,
}
fn valid(path: &Path) -> bool {
    path.is_absolute()
        && path.to_str().is_some_and(|s| !s.contains('\0'))
        && !path.components().any(|c| c == Component::ParentDir)
}

const STORE: &str = "/nix/store";

fn packaged_examples(path: &Path, store: &Path) -> bool {
    let store_name = path.parent() == Some(store)
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix("-examples"))
            .is_some_and(|hash| {
                hash.len() == 32
                    && hash
                        .bytes()
                        .all(|b| b"0123456789abcdfghijklmnpqrsvwxyz".contains(&b))
            });
    if !store_name {
        return false;
    }
    if matches!(path.try_exists(), Ok(false)) {
        return true;
    }
    // nix/desktop.nix pins these exact bytes by SHA-256.
    let bundled = include_bytes!("../examples/Tidelines.glsl");
    let tide = path.join("Tidelines.glsl");
    tide.metadata().is_ok_and(|meta| {
        meta.is_file()
            && (path.join("Pipes.glsl").is_file()
                || (meta.len() == bundled.len() as u64
                    && fs::read(tide).is_ok_and(|bytes| bytes.as_slice() == bundled)))
    })
}

impl Folders {
    pub fn load(dir: &Path, pinned: &Path) -> Self {
        let path = dir.join("library.toml");
        let result = (|| -> Result<Vec<PathBuf>, String> {
            let raw = match fs::read_to_string(&path) {
                Ok(raw) => raw,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
                Err(e) => return Err(e.to_string()),
            };
            let prefs: Preferences = toml::from_str(&raw).map_err(|e| e.to_string())?;
            if prefs.version != 1 {
                return Err(format!("Unsupported library version {}", prefs.version));
            }
            let mut roots = Vec::new();
            for p in prefs.roots {
                if !valid(&p) {
                    return Err("Expected absolute folder paths without '..'".into());
                }
                if p != pinned && !roots.contains(&p) {
                    roots.push(p);
                }
            }
            Ok(roots)
        })();
        let (extra, load_error) = match result {
            Ok(roots) => (roots, None),
            Err(e) => (
                vec![],
                Some(format!(
                    "Cannot load {}: {e}. Fix the preferences and restart to edit folders.",
                    path.display()
                )),
            ),
        };
        Self {
            path,
            extra,
            load_error,
            ..Default::default()
        }
    }
    fn roots(&self, pinned: Option<&Path>) -> Vec<PathBuf> {
        pinned
            .into_iter()
            .map(Path::to_owned)
            .chain(self.extra.iter().cloned())
            .collect()
    }
    pub fn catalog_roots(&self, pinned: Option<&Path>) -> Vec<PathBuf> {
        self.catalog_roots_in(pinned, Path::new(STORE))
    }
    fn catalog_roots_in(&self, pinned: Option<&Path>, store: &Path) -> Vec<PathBuf> {
        let mut roots = self.roots(pinned);
        if let Some(dir) = crate::catalog::EXAMPLES.map(Path::new)
            && dir.is_dir()
        {
            // Filter only the scan, not the saved folders or the pinned root.
            roots.retain(|root| {
                Some(root.as_path()) == pinned || (root != dir && !packaged_examples(root, store))
            });
            if pinned != Some(dir) {
                roots.push(dir.to_owned());
            }
        }
        roots
    }
    pub fn watched_parent<'a>(&'a self, pinned: &'a Path, shader: &Path) -> Option<&'a Path> {
        let parent = shader.parent()?;
        std::iter::once(pinned)
            .chain(self.extra.iter().map(PathBuf::as_path))
            .find(|root| *root == parent)
    }
    fn file_browser_folder<'a>(&'a self, pinned: &'a Path, selected: Option<&Path>) -> &'a Path {
        selected
            .and_then(|shader| self.watched_parent(pinned, shader))
            .unwrap_or(pinned)
    }
    pub fn set_file_browser_handle(&mut self, handle: AppHandle<Settings>) {
        self.file_browser_handle = Some(handle);
    }
    pub(crate) fn opener_handle(&self) -> Option<AppHandle<Settings>> {
        self.file_browser_handle.clone()
    }
    pub fn file_browser_notice(&self) -> &str {
        &self.file_browser.notice
    }
    fn save(&mut self, roots: Vec<PathBuf>) -> Result<(), String> {
        if let Some(err) = &self.load_error {
            return Err(err.clone());
        }
        let dir = self
            .path
            .parent()
            .ok_or("No library preferences directory")?;
        let raw = toml::to_string(&Preferences {
            version: 1,
            roots: roots.clone(),
        })
        .map_err(|e| e.to_string())?;
        (|| -> io::Result<()> {
            crate::controller::private_dir(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(raw.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist(&self.path)?;
            Ok(())
        })()
        .map_err(|e| format!("Cannot save {}: {e}", self.path.display()))?;
        self.extra = roots;
        self.epoch += 1;
        Ok(())
    }
}
pub fn open_in_file_browser(s: &mut Settings, _: &mut Tx) {
    let Some(ui) = s.folders.file_browser_handle.clone() else {
        s.folders.file_browser.notice = "The file browser opener is not ready. Try again.".into();
        return;
    };
    let folder = s
        .folders
        .file_browser_folder(&s.library, s.selected().map(PathBuf::as_path))
        .to_owned();
    s.folders.file_browser.open(folder, move |notice| {
        ui.update(move |s, _| s.folders.file_browser.finish(notice));
    });
}
fn update(s: &mut Settings, roots: Vec<PathBuf>, success: &str) {
    match s.folders.save(roots) {
        Ok(()) => {
            s.reset_preview();
            s.folders.notice = success.into();
            s.folders.input = Default::default();
            s.catalog_command(Command::Roots(
                s.folders.epoch,
                s.folders.catalog_roots(Some(&s.library)),
            ));
        }
        Err(e) => s.folders.notice = e,
    }
}
fn add(s: &mut Settings, path: PathBuf) {
    if !valid(&path) {
        s.folders.notice = "Enter an absolute folder path starting with /, without '..'.".into();
        return;
    }
    if path == s.library
        || s.folders.extra.contains(&path)
        || crate::catalog::EXAMPLES.map(Path::new).is_some_and(|dir| {
            dir.is_dir() && (path == dir || packaged_examples(&path, Path::new(STORE)))
        })
    {
        s.folders.notice = "This folder is already in the library.".into();
        return;
    }
    let mut roots = s.folders.extra.clone();
    roots.push(path);
    update(s, roots, "Folder added.");
}
fn choose(s: &mut Settings, tx: &mut Tx) {
    s.folders.notice.clear();
    tx.open_folder(
        FileDialogOptions {
            title: "Add shader folder".into(),
            directory: Some(s.library.clone()),
            ..Default::default()
        },
        |s: &mut Settings, answer, tx| match answer {
            Ok(Some(path)) => add(s, path),
            Ok(None) => (),
            Err(_) => {
                s.folders.notice =
                    "The folder chooser is unavailable. Enter the absolute folder path below."
                        .into();
                tx.focus("folder-path", true);
            }
        },
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn upgraded_catalog_replaces_old_store_roots_without_editing_preferences() {
        let Some(package) = crate::catalog::EXAMPLES.map(PathBuf::from) else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let pinned = tmp.path().join("personal");
        let user = tmp.path().join("foo-examples");
        let lookalike = tmp.path().join("00000000000000000000000000000000-examples");
        // The first path is the old Pipes + Tidelines package. Its presence
        // in the store must not affect the result, just like the missing one.
        let old = PathBuf::from("/nix/store/bxhhbd3dm00hbgzd0r3v8lkcj7m1g5qg-examples");
        let collected = PathBuf::from("/nix/store/00000000000000000000000000000000-examples");
        let extra = vec![
            old,
            package.clone(),
            user.clone(),
            collected,
            lookalike.clone(),
        ];
        let raw = toml::to_string(&Preferences {
            version: 1,
            roots: extra.clone(),
        })
        .unwrap();
        let file = tmp.path().join("library.toml");
        fs::write(&file, &raw).unwrap();
        let folders = Folders::load(tmp.path(), &pinned);
        assert_eq!(
            folders.catalog_roots(Some(&pinned)),
            [pinned, user, lookalike, package]
        );
        assert_eq!(folders.extra, extra);
        assert_eq!(fs::read_to_string(file).unwrap(), raw);
    }

    #[test]
    fn store_filter_requires_an_exact_nix_hash_and_suffix() {
        for path in [
            "/nix/store/foo-examples",
            "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-examples",
            "/nix/store/00000000000000000000000000000000-other",
        ] {
            assert!(!packaged_examples(Path::new(path), Path::new(STORE)));
        }
    }

    #[test]
    fn unrelated_store_examples_stay_visible_until_identified_as_legacy() {
        let store = tempfile::tempdir().unwrap();
        let root = store
            .path()
            .join("00000000000000000000000000000000-examples");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Other.glsl"), "other").unwrap();
        let folders = Folders {
            extra: vec![root.clone()],
            ..Default::default()
        };
        let visible = || folders.catalog_roots_in(None, store.path()).contains(&root);
        assert!(visible());
        let tide = root.join("Tidelines.glsl");
        let mut bytes = include_bytes!("../examples/Tidelines.glsl").to_vec();
        bytes[0] ^= 1;
        fs::write(&tide, &bytes).unwrap();
        assert!(visible());
        let active = crate::catalog::EXAMPLES.is_some_and(|dir| Path::new(dir).is_dir());
        fs::write(root.join("Pipes.glsl"), "pipes").unwrap();
        assert_eq!(visible(), !active);
        fs::remove_file(root.join("Pipes.glsl")).unwrap();
        bytes[0] ^= 1;
        fs::write(tide, bytes).unwrap();
        assert_eq!(visible(), !active);
    }

    #[test]
    fn package_is_appended_once_and_never_saved_as_a_user_folder() {
        let Some(package) = crate::catalog::EXAMPLES.map(PathBuf::from) else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("personal");
        let extra = tmp.path().join("extra");
        let mut s = Settings {
            library: root.clone(),
            folders: Folders::load(&tmp.path().join("config"), &root),
            ..Default::default()
        };
        assert_eq!(s.folders.catalog_roots(None), [package.clone()]);
        assert_eq!(s.folders.catalog_roots(Some(&package)), [package.clone()]);
        add(&mut s, package.clone());
        assert!(!s.folders.path.exists());
        add(&mut s, extra.clone());
        assert_eq!(
            s.folders.catalog_roots(Some(&root)),
            [root.clone(), extra.clone(), package.clone()]
        );
        assert_eq!(s.folders.extra, [extra.clone()]);
        let raw = fs::read_to_string(&s.folders.path).unwrap();
        assert_eq!(toml::from_str::<Preferences>(&raw).unwrap().roots, [extra]);
        // A legacy manual opt-in must not duplicate the package during a scan.
        s.folders.extra = vec![package.clone()];
        assert_eq!(s.folders.catalog_roots(Some(&root)), [root, package]);
    }

    #[test]
    fn file_browser_uses_configured_parent_even_after_shader_disappears() {
        let tmp = tempfile::tempdir().unwrap();
        let pinned = tmp.path().join("pinned");
        let added = tmp.path().join("added");
        fs::create_dir(&added).unwrap();
        let shader = added.join("a.glsl");
        fs::write(&shader, "").unwrap();
        let mut folders = Folders {
            extra: vec![added.clone()],
            ..Default::default()
        };
        assert_eq!(folders.file_browser_folder(&pinned, Some(&shader)), added);
        fs::remove_file(&shader).unwrap();
        assert_eq!(folders.file_browser_folder(&pinned, Some(&shader)), added);
        assert_eq!(folders.file_browser_folder(&pinned, None), pinned);
        assert_eq!(
            folders.file_browser_folder(&pinned, Some(&pinned.join("a.glsl"))),
            pinned
        );
        folders.extra.clear();
        assert_eq!(folders.file_browser_folder(&pinned, Some(&shader)), pinned);
        assert!(!pinned.exists());
    }

    #[test]
    fn first_folder_save_creates_a_private_profile_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config/papertoy");
        let pinned = tmp.path().join("shaders");
        let extra = tmp.path().join("extra");
        let mut folders = Folders::load(&dir, &pinned);
        folders.save(vec![extra.clone()]).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
        assert!(papertoy_profile_store::load(&dir).unwrap().is_none());
        assert_eq!(
            Folders::load(&dir, &pinned).roots(Some(&pinned)),
            [pinned, extra]
        );
    }

    #[test]
    fn folder_save_does_not_write_to_or_chmod_a_nonprivate_profile_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("papertoy");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let mut folders = Folders::load(&dir, Path::new("/default"));
        let error = folders.save(vec![PathBuf::from("/extra")]).unwrap_err();
        assert!(error.contains("private user-owned directory"));
        assert!(!dir.join("library.toml").exists());
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn edits_replace_preferences_atomically_and_only_notify_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        let root = tmp.path().join("pinned");
        let (tx, rx) = std::sync::mpsc::channel();
        let (renderer, jobs) = std::sync::mpsc::sync_channel(2);
        let mut s = Settings {
            folders: Folders::load(&dir, &root),
            library: root.clone(),
            catalog_worker: Some(tx),
            worker: Some(renderer),
            ..Default::default()
        };
        let extra = tmp.path().join("extra");
        add(&mut s, root.clone());
        add(&mut s, PathBuf::from("relative"));
        assert!(!s.folders.path.exists() && rx.try_recv().is_err());
        add(&mut s, extra.clone());
        assert!(
            matches!(rx.try_recv(), Ok(Command::Roots(1, paths)) if paths == s.folders.catalog_roots(Some(&root)))
        );
        let mut old = fs::File::open(&s.folders.path).unwrap();
        update(&mut s, vec![], "Removed");
        let mut original = String::new();
        old.read_to_string(&mut original).unwrap();
        assert_eq!(
            toml::from_str::<Preferences>(&original).unwrap().roots,
            [extra]
        );
        assert!(
            matches!(rx.try_recv(), Ok(Command::Roots(2, paths)) if paths == s.folders.catalog_roots(Some(&root)))
        );
        assert_eq!(Folders::load(&dir, &root).roots(Some(&root)), [root]);
        assert!(jobs.try_recv().is_err() && !dir.join("launcher.toml").exists());
        let stale = crate::catalog::Listing {
            epoch: 1,
            files: vec!["/removed/Cyan.glsl".into()],
            ..Default::default()
        };
        assert!(!s.refresh(std::sync::Arc::new(stale)) && s.draft.is_none());
    }
    #[test]
    fn invalid_preferences_are_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        crate::controller::private_dir(&dir).unwrap();
        for raw in [
            "broken",
            "version = 2\nroots = []",
            "version = 1\nroots = ['relative']",
        ] {
            let path = dir.join("library.toml");
            fs::write(&path, raw).unwrap();
            let mut folders = Folders::load(&dir, Path::new("/default"));
            assert!(folders.load_error.is_some() && folders.save(vec![]).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), raw);
        }
    }
}
fn action(label: &str) -> Button {
    Button::new(label)
        .control_size(ControlSize::Large)
        .variant(ButtonVariant::Neutral)
}
pub fn view(s: &Settings, k: &Kit, gutter: f32) -> El {
    let body = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    let locked = s.folders.load_error.is_some();
    let back = if s.page == crate::settings::Page::AppSettings {
        "Back to App Settings"
    } else {
        "Back to library"
    };
    let mut page = col().w_full().px(gutter).py(space::S3).gap(space::S3)
        .child(action(back).on_press_tx(close).build(k).key("folders-back").press_on_return())
        .child(text("Manage folders").role("heading").font(type_::TITLE).color(k.c.text_base))
        .child(body("The library shows .glsl and .ptbundle files directly inside these folders. Removing a folder only stops watching it; no files are deleted."));
    for (i, root) in s.folders.roots(Some(&s.library)).into_iter().enumerate() {
        let status = if s.listing.unavailable.contains(&root) {
            "Unavailable — will retry"
        } else if s.listing.epoch != s.folders.epoch || !s.listing.scanned {
            "Checking…"
        } else {
            "Watching"
        };
        let mut folder = col()
            .gap(space::S1)
            .child(body(&format!(
                "{} · {status}",
                if i == 0 {
                    "Default folder (pinned)"
                } else {
                    "Added folder"
                }
            )))
            .child(body(&root.display().to_string()));
        if i != 0 {
            let label = format!("Remove folder: {}", root.display());
            folder = folder.child(
                action("Remove folder")
                    .disabled(locked)
                    .on_press_tx(move |s: &mut Settings, tx| {
                        let mut roots = s.folders.extra.clone();
                        roots.retain(|p| p != &root);
                        update(s, roots, "Folder removed. Files are unchanged.");
                        tx.focus("choose-folder", true);
                    })
                    .build(k)
                    .label(&label)
                    .key(label)
                    .press_on_return(),
            );
        }
        page = page.child(folder);
    }
    if crate::catalog::EXAMPLES.is_some_and(|dir| Path::new(dir).is_dir()) {
        page = page.child(body("Bundled shaders · included with RunePaper").key("bundled-shaders"));
    }
    page = page
        .child(
            action("Choose folder…")
                .disabled(locked)
                .on_press_tx(choose)
                .build(k)
                .key("choose-folder")
                .press_on_return(),
        )
        .child(body("Or enter an absolute folder path"))
        .child(
            TextInput::new(&s.folders.input)
                .label("Absolute folder path")
                .placeholder("/home/you/Shaders")
                .on_edit(|s: &mut Settings| &mut s.folders.input)
                .build(k)
                .key("folder-path")
                .w_full(),
        )
        .child(
            row().child(
                action("Add folder")
                    .disabled(locked)
                    .on_press(|s: &mut Settings| add(s, PathBuf::from(&s.folders.input.text)))
                    .build(k)
                    .key("add-folder")
                    .press_on_return(),
            ),
        )
        .child(
            body(s.folders.load_error.as_deref().unwrap_or(&s.folders.notice))
                .key("folder-notice")
                .live_region(LiveRegion::Polite),
        );
    col()
        .key("folders-page")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(
            col()
                .grow(1.)
                .min_h(0.)
                .scroll(ScrollSpec::default())
                .child(page),
        )
}
pub(super) fn close(s: &mut Settings, tx: &mut rune::Tx) {
    s.folders.open = false;
    s.sync_editor(false);
    s.sync_live_preview();
    tx.focus("Manage folders", true);
}
