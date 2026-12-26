// SPDX-License-Identifier: GPL-3.0-only
//! Named, private wallpaper snapshots. Only the controller applies them.
use papertoy_profile_store::WallpaperProfile;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use unicode_casefold::UnicodeCaseFold;

const FILE: &str = "scenes.toml";
const MAX_SCENES: usize = 64;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scene {
    pub name: String,
    pub wallpaper: WallpaperProfile,
}

impl Scene {
    /// Read the stored assignment without applying it or opening its library source.
    pub(super) fn export_engine(
        &self,
        output: Option<&str>,
    ) -> Option<&papertoy_profile_store::Engine> {
        match &self.wallpaper {
            WallpaperProfile::Independent { assignments, .. } => {
                let assignment = match output {
                    Some(output) => assignments.get(output)?,
                    None if assignments.len() == 1 => assignments.values().next()?,
                    None => return None,
                };
                Some(&assignment.engine)
            }
            _ => Some(&self.wallpaper.single()?.engine),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    scenes: Vec<Scene>,
}

#[derive(Clone, Default)]
pub(super) struct Scenes {
    scenes: BTreeMap<String, Scene>,
    pending: Option<BTreeMap<String, Option<Scene>>>,
}

pub(super) enum SceneWrite {
    Snapshot(String),
    MergePending(BTreeMap<String, Option<Scene>>),
}

pub(super) fn run_worker(
    dir: &Path,
    worker: crate::favorites::SaveWorker<SceneWrite>,
    load: impl FnOnce() -> Scenes,
    loaded: impl FnOnce(&Scenes),
    report: impl FnMut(io::Result<()>),
) {
    let initial = load();
    loaded(&initial);
    worker.run(
        |write| match write {
            SceneWrite::Snapshot(text) => Scenes::save(dir, text),
            SceneWrite::MergePending(pending) => {
                let mut merged = initial.clone();
                merged.merge(pending);
                Scenes::save(dir, &merged.encode()?)
            }
        },
        report,
    );
}

fn scene_name(name: &str) -> io::Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(io::Error::other(
            "Use a scene name of 1–64 characters without control characters.",
        ));
    }
    Ok(name)
}

fn name_key(name: &str) -> String {
    name.case_fold().collect()
}

impl Scenes {
    pub fn loading() -> Self {
        Self {
            pending: Some(BTreeMap::new()),
            ..Self::default()
        }
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&String, &Scene)> {
        self.scenes.iter()
    }

    pub fn is_loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn get(&self, key: &str) -> Option<&Scene> {
        self.scenes.get(key)
    }

    pub fn load(dir: &Path) -> Self {
        Self::read(dir).unwrap_or_default()
    }

    fn read(dir: &Path) -> io::Result<Self> {
        crate::controller::prepare_private_dir(dir, false)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(FILE))?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("Not a regular file."));
        }
        let mut text = String::new();
        file.take(MAX_FILE_BYTES as u64 + 1)
            .read_to_string(&mut text)?;
        if text.len() > MAX_FILE_BYTES {
            return Err(io::Error::other("Scenes file is too large."));
        }
        let doc: Document = toml::from_str(&text).map_err(io::Error::other)?;
        if doc.scenes.len() > MAX_SCENES {
            return Err(io::Error::other("Too many scenes."));
        }
        let mut data = Self::default();
        for scene in doc.scenes {
            let name = scene_name(&scene.name)?;
            scene.wallpaper.validate().map_err(io::Error::other)?;
            if name != scene.name || data.scenes.insert(name_key(name), scene).is_some() {
                return Err(io::Error::other("Invalid or duplicate scene name."));
            }
        }
        Ok(data)
    }

    pub fn finish_load(&mut self, mut loaded: Self) -> io::Result<Option<String>> {
        let Some(pending) = self.pending.take() else {
            return Ok(None);
        };
        let edited = !pending.is_empty();
        loaded.merge(&pending);
        // Never discard pre-load edits or unseen entries if the merge exceeds
        // the limit. The user can remove entries until it fits on disk.
        *self = loaded;
        if edited {
            self.encode().map(Some)
        } else {
            Ok(None)
        }
    }

    fn merge(&mut self, pending: &BTreeMap<String, Option<Scene>>) {
        for (key, edit) in pending {
            Self::change(&mut self.scenes, key.clone(), edit.clone());
        }
    }

    pub fn pending_on_quit(&mut self) -> Option<SceneWrite> {
        self.pending
            .take()
            .filter(|edits| !edits.is_empty())
            .map(SceneWrite::MergePending)
    }

    pub fn insert(
        &mut self,
        name: &str,
        wallpaper: WallpaperProfile,
        save: impl FnOnce(String) -> io::Result<()>,
    ) -> io::Result<()> {
        let name = scene_name(name)?;
        let key = name_key(name);
        if self.scenes.contains_key(&key) {
            return Err(io::Error::other("A scene with that name already exists."));
        }
        wallpaper.validate().map_err(io::Error::other)?;
        self.edit(
            key,
            Some(Scene {
                name: name.into(),
                wallpaper,
            }),
            save,
        )
    }

    pub fn remove(
        &mut self,
        key: &str,
        save: impl FnOnce(String) -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.scenes.contains_key(key) {
            return Ok(());
        }
        self.edit(key.into(), None, save)
    }

    fn change(scenes: &mut BTreeMap<String, Scene>, key: String, edit: Option<Scene>) {
        match edit {
            Some(scene) => {
                scenes.insert(key, scene);
            }
            None => {
                scenes.remove(&key);
            }
        }
    }

    fn edit(
        &mut self,
        key: String,
        edit: Option<Scene>,
        save: impl FnOnce(String) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut next = Self {
            scenes: self.scenes.clone(),
            pending: None,
        };
        Self::change(&mut next.scenes, key.clone(), edit.clone());
        let encoded = next.encode();
        if let Some(pending) = &mut self.pending {
            encoded?;
            if pending.len() >= MAX_SCENES && !pending.contains_key(&key) {
                return Err(io::Error::other(
                    "Wait for Scenes to finish loading before making more edits.",
                ));
            }
            pending.insert(key, edit);
            self.scenes = next.scenes;
        } else {
            let result = encoded.and_then(save);
            if result.is_ok() || (edit.is_none() && self.encode().is_err()) {
                *self = next;
            }
            result?;
        }
        Ok(())
    }

    fn encode(&self) -> io::Result<String> {
        if self.scenes.len() > MAX_SCENES {
            return Err(io::Error::other("Scenes is full (64 scenes)."));
        }
        #[derive(Serialize)]
        struct Snapshot<'a> {
            scenes: Vec<&'a Scene>,
        }
        let text = toml::to_string(&Snapshot {
            scenes: self.scenes.values().collect(),
        })
        .map_err(io::Error::other)?;
        if text.len() > MAX_FILE_BYTES {
            return Err(io::Error::other("Scenes file would exceed 2 MiB."));
        }
        Ok(text)
    }

    pub fn save(dir: &Path, text: &str) -> io::Result<()> {
        crate::controller::private_dir(dir)?;
        let mut temp = tempfile::NamedTempFile::with_prefix_in(".scenes-", dir)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(dir.join(FILE))?;
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use papertoy_profile_store::{
        Assignment, AudioMode, AudioRecipe, AudioSettings, ConfirmedProfile, DisplayTarget,
        DropBlend, DropMirror, DropPreset, DropSettings, Engine, PaperToyContent, PipesJoints,
        PipesTheme, RenderPreferences,
    };
    use std::{fs, os::unix::fs::PermissionsExt, sync::mpsc, time::Duration};

    pub(crate) fn shader() -> ConfirmedProfile {
        ConfirmedProfile {
            selected_output: DisplayTarget::All,
            render: RenderPreferences {
                fps_cap: Some(49),
                ..Default::default()
            },
            overrides: Default::default(),
            engine: Engine::PaperToy {
                content: PaperToyContent::Glsl {
                    shader_path: "/missing/雪.glsl".into(),
                    shader_source:
                        "// snapshot\nvoid mainImage(out vec4 c, in vec2 p) {c=vec4(1);}".into(),
                },
                brightness: 84,
                audio: AudioSettings {
                    mode: AudioMode::SystemPlayback,
                    recipe: AudioRecipe::ShaderOnly,
                    controls: Default::default(),
                    audio_app: None,
                    beat_clock: Default::default(),
                },
            },
        }
    }

    fn directory() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn paperx_scene_and_existing_glsl_scene_round_trip_together() {
        let dir = directory();
        let path = dir.path();
        let glsl: WallpaperProfile = shader().into();
        let mut rotating = crate::paperx::fixture("bsod");
        let papertoy_profile_store::Engine::PaperX { settings } = &mut rotating.engine else {
            unreachable!()
        };
        settings.rotation = papertoy_profile_store::PaperXRotation::BeatBars {
            bars: 4,
            port: 41921,
        };
        settings.category = papertoy_profile_store::PaperXCategory::Only2d;
        settings.excluded_hacks = vec!["xmatrix".into()];
        let paperx: WallpaperProfile = rotating.into();
        let old_scene = |wallpaper| Scene {
            name: "Before round 4".into(),
            wallpaper,
        };
        let old = toml::to_string(&Document {
            scenes: vec![old_scene(glsl.clone())],
        })
        .unwrap();
        Scenes::save(path, &old).unwrap();
        assert_eq!(
            Scenes::read(path)
                .unwrap()
                .get("before round 4")
                .unwrap()
                .wallpaper,
            glsl
        );
        let both = toml::to_string(&Document {
            scenes: vec![
                old_scene(glsl.clone()),
                Scene {
                    name: "Matrix".into(),
                    wallpaper: paperx.clone(),
                },
            ],
        })
        .unwrap();
        Scenes::save(path, &both).unwrap();
        let result = Scenes::read(path).unwrap();
        assert_eq!(result.get("before round 4").unwrap().wallpaper, glsl);
        assert_eq!(result.get("matrix").unwrap().wallpaper, paperx);
    }

    #[test]
    fn exact_snapshot_round_trips_all_policies_and_engines_without_touching_launcher() {
        let dir = directory();
        let dir = dir.path();
        let protected = ["launcher.toml", "favorites.toml", ".playback-recovery"];
        for file in protected {
            fs::write(dir.join(file), file).unwrap();
        }
        let mut data = Scenes::default();
        let shared = shader().into();
        let legacy = ConfirmedProfile {
            selected_output: DisplayTarget::Named("DP-1".into()),
            ..shader()
        }
        .into();
        let independent = WallpaperProfile::Independent {
            assignments: BTreeMap::from([
                (
                    "DP-1".into(),
                    Assignment {
                        render: shader().render,
                        engine: shader().engine,
                    },
                ),
                (
                    "DP-2".into(),
                    Assignment {
                        render: Default::default(),
                        engine: Engine::Drop {
                            settings: DropSettings {
                                preset: DropPreset::Mashup {
                                    seed: u64::MAX,
                                    dir: None,
                                },
                                deck_b: Some("/my/deck-b.milk".into()),
                                blend_mode: DropBlend::BeatCrossfade,
                                mirror: DropMirror::Quad,
                                hue_shift: 26.5.try_into().unwrap(),
                                ..Default::default()
                            },
                        },
                    },
                ),
                (
                    "DP-3".into(),
                    Assignment {
                        render: Default::default(),
                        engine: Engine::Pipes {
                            theme: PipesTheme::Dracula,
                            joints: PipesJoints::Gear,
                            seed: Some(u64::MAX),
                            speed: Some(2.5.try_into().unwrap()),
                            pipe_count: Some(6),
                            camera: Default::default(),
                            finish: Default::default(),
                            wireframe: false,
                            glow: true,
                            pulse: 1.5.try_into().unwrap(),
                            camera_speed: 1.5.try_into().unwrap(),
                            radius: 1.25.try_into().unwrap(),
                            audio: Default::default(),
                            audio_app: None,
                            beat_clock: Default::default(),
                        },
                    },
                ),
                (
                    "DP-4".into(),
                    Assignment {
                        render: Default::default(),
                        engine: Engine::Drop {
                            settings: DropSettings {
                                cycle: papertoy_profile_store::DropCycle::Bars(4),
                                beat_clock: papertoy_profile_store::BeatClockSettings {
                                    enabled: true,
                                    port: 41925,
                                },
                                ..Default::default()
                            },
                        },
                    },
                ),
                (
                    "DP-5".into(),
                    Assignment {
                        render: Default::default(),
                        engine: Engine::PaperX {
                            settings: papertoy_profile_store::PaperXSettings {
                                transition_ms: 350,
                                rotation: papertoy_profile_store::PaperXRotation::IntervalSeconds(
                                    15,
                                ),
                                ..Default::default()
                            },
                        },
                    },
                ),
            ]),
            overrides: BTreeMap::from([(
                "DP-1".into(),
                RenderPreferences {
                    fps_cap: Some(32),
                    ..Default::default()
                },
            )]),
        };
        for (name, snapshot) in [
            ("Shared", shared),
            ("Legacy", legacy),
            ("Independent", independent),
        ] {
            data.insert(name, snapshot.clone(), |text| Scenes::save(dir, &text))
                .unwrap();
            assert_eq!(
                Scenes::load(dir).get(&name_key(name)).unwrap().wallpaper,
                snapshot
            );
        }
        assert_eq!(
            fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for file in protected {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), file);
        }
    }

    #[test]
    fn delayed_load_merges_visible_edits_without_writing_early() {
        let dir = directory();
        let path = dir.path().to_owned();
        let mut disk = Scenes::default();
        for name in ["Keep", "Last edit wins", "Delete"] {
            disk.insert(name, shader().into(), |text| Scenes::save(&path, &text))
                .unwrap();
        }
        let (release, gate) = mpsc::channel();
        let reading = std::thread::spawn(move || {
            gate.recv().unwrap();
            Scenes::load(&path)
        });
        let mut draft = Scenes::loading();
        let new = ConfirmedProfile {
            render: Default::default(),
            ..shader()
        };
        for name in ["New", "Last Edit Wins", "Delete"] {
            draft
                .insert(name, new.clone().into(), |_| panic!("wrote before loading"))
                .unwrap();
        }
        draft
            .remove("delete", |_| panic!("wrote before loading"))
            .unwrap();
        release.send(()).unwrap();
        let merged = draft.finish_load(reading.join().unwrap()).unwrap().unwrap();
        Scenes::save(dir.path(), &merged).unwrap();
        let reopened = Scenes::load(dir.path());
        assert_eq!(
            reopened
                .entries()
                .map(|(_, s)| s.name.as_str())
                .collect::<Vec<_>>(),
            ["Keep", "Last Edit Wins", "New"]
        );
        assert_eq!(
            reopened.get("last edit wins").unwrap().wallpaper,
            WallpaperProfile::from(new)
        );
    }

    #[test]
    fn atomic_replace_and_failed_rename_keep_the_previous_snapshot() {
        let dir = directory();
        let dir = dir.path();
        let mut data = Scenes::default();
        let path = dir.join(FILE);
        data.insert("Old", shader().into(), |text| Scenes::save(dir, &text))
            .unwrap();
        let before = fs::read_to_string(&path).unwrap();
        let mut old = fs::File::open(&path).unwrap();
        data.insert("New", shader().into(), |text| Scenes::save(dir, &text))
            .unwrap();
        let mut old_text = String::new();
        old.read_to_string(&mut old_text).unwrap();
        assert_eq!(old_text, before);
        assert_ne!(fs::read_to_string(&path).unwrap(), before);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(data.remove("old", |text| Scenes::save(dir, &text)).is_err());
        assert!(data.get("old").is_some());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn count_size_validation_and_unicode_dedup_are_enforced_on_read_and_edit() {
        let dir = directory();
        let path = dir.path().join(FILE);
        let mut data = Scenes::default();
        data.insert("  Straße  ", shader().into(), |_| Ok(()))
            .unwrap();
        assert_eq!(data.get("strasse").unwrap().name, "Straße");
        for duplicate in ["straße", "STRASSE"] {
            assert!(data.insert(duplicate, shader().into(), |_| Ok(())).is_err());
        }
        for invalid in [" \u{2003} ".into(), "雪".repeat(65), "two\nlines".into()] {
            assert!(data.insert(&invalid, shader().into(), |_| Ok(())).is_err());
        }
        data.insert(&"雪".repeat(64), shader().into(), |_| Ok(()))
            .unwrap();
        for i in 2..MAX_SCENES {
            data.insert(&i.to_string(), shader().into(), |_| Ok(()))
                .unwrap();
        }
        assert!(data.insert("Extra", shader().into(), |_| Ok(())).is_err());
        let valid = data.encode().unwrap();
        fs::write(&path, &valid).unwrap();
        assert_eq!(Scenes::load(dir.path()).entries().len(), MAX_SCENES);
        for invalid in [
            " ".repeat(MAX_FILE_BYTES + 1),
            format!("{valid}{}", valid.replace("Straße", "STRASSE")),
            valid.replacen("brightness = 84", "brightness = 255", 1),
            valid.replacen("Straße", " padded ", 1),
        ] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(Scenes::load(dir.path()).entries().len(), 0);
        }
        let mut large = shader();
        let Engine::PaperToy {
            content: PaperToyContent::Glsl { shader_source, .. },
            ..
        } = &mut large.engine
        else {
            unreachable!()
        };
        *shader_source = "x".repeat(papertoy_profile_store::MAX_SHADER_SOURCE_BYTES);
        let mut large_scenes = Scenes::default();
        large_scenes
            .insert("one", large.clone().into(), |_| Ok(()))
            .unwrap();
        assert!(
            large_scenes
                .insert("two", large.into(), |_| panic!("oversize write"))
                .is_err()
        );
        let mut duplicates = Document {
            scenes: vec![data.get("strasse").unwrap().clone(); 2],
        };
        duplicates.scenes[1].name = "STRASSE".into();
        fs::write(&path, toml::to_string(&duplicates).unwrap()).unwrap();
        assert_eq!(Scenes::load(dir.path()).entries().len(), 0);
        duplicates.scenes = (0..=MAX_SCENES)
            .map(|i| Scene {
                name: i.to_string(),
                wallpaper: shader().into(),
            })
            .collect();
        fs::write(&path, toml::to_string(&duplicates).unwrap()).unwrap();
        assert_eq!(Scenes::load(dir.path()).entries().len(), 0);
    }

    #[test]
    fn corrupt_file_can_recover_but_regular_file_check_does_not_block_on_fifo_or_follow_links() {
        use std::{
            ffi::CString,
            os::unix::{ffi::OsStrExt, fs::symlink},
        };
        let dir = directory();
        let path = dir.path().join(FILE);
        let target = dir.path().join("unrelated");
        fs::write(&target, "scenes = []").unwrap();
        symlink(&target, &path).unwrap();
        assert!(Scenes::read(dir.path()).is_err());
        fs::remove_file(&path).unwrap();
        let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is nul-terminated and lives through the syscall.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (send, receive) = mpsc::channel();
        let reading = dir.path().to_owned();
        std::thread::spawn(move || send.send(Scenes::read(&reading).is_err()).unwrap());
        assert!(receive.recv_timeout(Duration::from_secs(2)).unwrap());
        fs::remove_file(&path).unwrap();
        fs::write(&path, "scenes = [").unwrap();
        let mut draft = Scenes::loading();
        assert!(
            draft
                .finish_load(Scenes::load(dir.path()))
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "scenes = [");
        draft
            .insert("Recovered", shader().into(), |text| {
                Scenes::save(dir.path(), &text)
            })
            .unwrap();
        assert!(Scenes::load(dir.path()).get("recovered").is_some());
    }
}
