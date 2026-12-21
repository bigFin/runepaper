use super::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
};

const KNOWN: &[u8] = b"version = 1\nrevision = 7\n[last_confirmed]\nshader_path = '/missing/seed.glsl'\nshader_source = 'seed'\nselected_output = 'test-output'\naudio = 'system-playback'\n";

fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn key(name: &CStr) -> &str {
    name.to_str().unwrap()
}

fn archives(profile: &Path) -> Vec<PathBuf> {
    fs::read_dir(profile)
        .unwrap()
        .map(|x| x.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(ARCHIVE)
        })
        .collect()
}

fn offline_args(args: &[&str]) -> io::Result<Option<PathBuf>> {
    options(args.iter().map(OsString::from))
}

#[test]
fn command_requires_an_explicit_profile_and_offline_confirmation() {
    for args in [
        &[][..],
        &["--profile-dir", "/somewhere"],
        &["--confirm-offline"],
        &["--profile-dir", "relative", "--confirm-offline"],
        &[
            "--profile-dir",
            "/somewhere",
            "--confirm-offline",
            "--tray-only",
        ],
        &[
            "--profile-dir",
            "/one",
            "--profile-dir",
            "/two",
            "--confirm-offline",
        ],
    ] {
        assert!(offline_args(args).is_err());
    }
    assert_eq!(offline_args(&["--help"]).unwrap(), None);
    assert_eq!(
        offline_args(&["--confirm-offline", "--profile-dir", "/somewhere"]).unwrap(),
        Some("/somewhere".into())
    );
}

#[test]
fn archives_exact_malformed_bytes_privately_without_touching_neighbors_or_older_archives() {
    let tmp = private_tempdir();
    let dir = tmp.path();
    drop(PlaybackGate::acquire(dir).unwrap());
    let id = |path: &Path| {
        let m = path.metadata().unwrap();
        (m.dev(), m.ino())
    };
    let dir_id = id(dir);
    let stable = dir.join(".playback-transaction.lock");
    let gate_id = id(&stable);
    let neighbors = [
        ("quiet-mode", b"on\n".as_slice()),
        ("screensaver.glsl", b"screen"),
        ("library.glsl", b"authoring"),
    ];
    for (name, content) in neighbors {
        fs::write(dir.join(name), content).unwrap();
    }
    let old = dir.join("wallpaper-archive-older");
    fs::create_dir(&old).unwrap();
    fs::write(old.join(key(WALLPAPER)), b"older copy").unwrap();

    let mut paths = Vec::new();
    for content in [b"\xffversion = [\0".as_slice(), KNOWN] {
        let witness = b"\0bad-witness\xff";
        fs::write(dir.join(papertoy_profile_store::PROFILE_FILENAME), content).unwrap();
        fs::write(dir.join(key(recovery::NAME)), witness).unwrap();
        let archive = reset(dir, |_| Ok(())).unwrap().unwrap();
        assert_eq!(archive.metadata().unwrap().mode() & 0o7777, 0o700);
        for (name, bytes) in [(WALLPAPER, content), (recovery::NAME, witness)] {
            assert!(!dir.join(key(name)).exists());
            assert_eq!(fs::read(archive.join(key(name))).unwrap(), bytes);
            assert_eq!(
                archive.join(key(name)).metadata().unwrap().mode() & 0o7777,
                0o600
            );
        }
        paths.push(archive);
    }
    assert_ne!(paths[0], paths[1]);
    assert_eq!(archives(dir).len(), 3);
    assert_eq!(fs::read(old.join(key(WALLPAPER))).unwrap(), b"older copy");
    assert_eq!(dir_id, id(dir));
    assert_eq!(gate_id, id(&stable));
    for (name, bytes) in neighbors {
        assert_eq!(fs::read(dir.join(name)).unwrap(), bytes);
    }
}

#[test]
fn missing_records_are_not_invented_and_missing_profiles_are_not_created() {
    let tmp = private_tempdir();
    let dir = tmp.path();
    let missing = dir.join("missing");
    assert!(reset(&missing, |_| Ok(())).is_err());
    assert!(!missing.exists());
    assert_eq!(reset(dir, |_| Ok(())).unwrap(), None);
    assert!(archives(dir).is_empty());
    for (present, absent) in [(WALLPAPER, recovery::NAME), (recovery::NAME, WALLPAPER)] {
        fs::write(dir.join(key(present)), b"one entry").unwrap();
        let archive = reset(dir, |_| Ok(())).unwrap().unwrap();
        assert_eq!(fs::read(archive.join(key(present))).unwrap(), b"one entry");
        assert!(!archive.join(key(absent)).exists());
        assert!(!dir.join(key(present)).exists());
    }
}

#[test]
fn interrupted_reset_keeps_an_unchanged_conflict_or_empty_slot_with_exact_archive() {
    for phase in [
        Phase::BeforePublish,
        Phase::ArchivePublished,
        Phase::ArchiveDurable,
        Phase::WallpaperUnlinked,
        Phase::WallpaperAbsenceDurable,
        Phase::WitnessUnlinked,
    ] {
        let tmp = private_tempdir();
        let dir = tmp.path();
        let disk = dir.join(key(WALLPAPER));
        let active = dir.join(key(recovery::NAME));
        fs::write(&disk, KNOWN).unwrap();
        let prior = papertoy_profile_store::load(dir).unwrap().unwrap();
        let mut attempted = prior.profile.single().unwrap().clone();
        let papertoy_profile_store::Engine::PaperToy {
            content: papertoy_profile_store::PaperToyContent::Glsl { shader_source, .. },
            ..
        } = &mut attempted.engine
        else {
            panic!()
        };
        *shader_source = "attempted".into();
        let gate = PlaybackGate::acquire(dir).unwrap();
        let witness = recovery::Intent::new(Some(&prior), &attempted).unwrap();
        witness.publish(gate.directory()).unwrap();
        drop(gate);
        let witness_bytes = fs::read(&active).unwrap();
        let third = std::str::from_utf8(KNOWN)
            .unwrap()
            .replace("'seed'", "'unproven'");
        fs::write(&disk, &third).unwrap();
        let mut reached = Vec::new();
        let e = reset(dir, |p| {
            reached.push(p);
            if p == phase {
                Err(io::Error::other("injected interruption"))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert!(e.to_string().contains("injected interruption"));
        assert_eq!(reached.last(), Some(&phase));
        if phase == Phase::BeforePublish {
            assert!(archives(dir).is_empty());
        } else {
            let found = archives(dir);
            assert_eq!(found.len(), 1, "{phase:?}");
            assert_eq!(
                fs::read(found[0].join(key(WALLPAPER))).unwrap(),
                third.as_bytes()
            );
            assert_eq!(
                fs::read(found[0].join(key(recovery::NAME))).unwrap(),
                witness_bytes
            );
        }
        if matches!(
            phase,
            Phase::BeforePublish | Phase::ArchivePublished | Phase::ArchiveDurable
        ) {
            assert_eq!(fs::read(&disk).unwrap(), third.as_bytes());
        } else {
            assert!(!disk.exists());
        }
        if phase == Phase::WitnessUnlinked {
            assert!(!active.exists());
        } else {
            assert_eq!(fs::read(&active).unwrap(), witness_bytes);
            let visible = papertoy_profile_store::load(dir).unwrap();
            assert!(
                witness.check(visible.as_ref()).is_err(),
                "partial reset must not admit unproven playback"
            );
        }
        eprintln!(
            "Injected {phase:?}: originals unchanged or exact archive preserved; no unproven active record admitted"
        );
    }
}

#[test]
fn refuses_both_locks_before_archiving() {
    let tmp = private_tempdir();
    let dir = tmp.path();
    fs::write(dir.join(key(WALLPAPER)), KNOWN).unwrap();
    let gate = PlaybackGate::acquire(dir).unwrap();
    assert!(
        reset(dir, |_| Ok(()))
            .unwrap_err()
            .to_string()
            .contains("playback gate")
    );
    drop(gate);
    let store = File::open(dir).unwrap();
    store.try_lock().unwrap();
    assert!(
        reset(dir, |_| Ok(()))
            .unwrap_err()
            .to_string()
            .contains("profile store is busy")
    );
    store.unlock().unwrap();
    assert_eq!(fs::read(dir.join(key(WALLPAPER))).unwrap(), KNOWN);
    assert!(archives(dir).is_empty());
    assert!(reset(dir, |_| Ok(())).unwrap().is_some());
}

#[test]
fn rejects_links_in_profile_path_and_in_both_active_entries() {
    let tmp = private_tempdir();
    let base = tmp.path();
    let dir = base.join("profile");
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let alias = base.join("alias");
    symlink(&dir, &alias).unwrap();
    symlink(base, base.join("parent-alias")).unwrap();
    let target = base.join("keep");
    fs::write(&target, b"do not move or truncate").unwrap();
    for path in [
        &alias,
        &base.join("parent-alias/profile"),
        &dir.join("../profile"),
    ] {
        assert!(reset(path, |_| Ok(())).is_err());
    }
    for name in [WALLPAPER, recovery::NAME] {
        let active = dir.join(key(name));
        let other = dir.join(key(if name == WALLPAPER {
            recovery::NAME
        } else {
            WALLPAPER
        }));
        fs::write(&other, b"safe sibling").unwrap();
        symlink(&target, &active).unwrap();
        assert!(reset(&dir, |_| Ok(())).is_err());
        assert_eq!(fs::read_link(&active).unwrap(), target);
        fs::remove_file(&active).unwrap();
        symlink(base.join("missing"), &active).unwrap();
        assert!(reset(&dir, |_| Ok(())).is_err());
        fs::remove_file(&active).unwrap();
        fs::hard_link(&target, &active).unwrap();
        assert!(reset(&dir, |_| Ok(())).is_err());
        assert!(active.exists());
        fs::remove_file(&active).unwrap();
        fs::create_dir(&active).unwrap();
        assert!(reset(&dir, |_| Ok(())).is_err());
        fs::remove_dir(&active).unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"safe sibling");
        fs::remove_file(other).unwrap();
    }
    assert!(archives(&dir).is_empty());
    assert_eq!(fs::read(target).unwrap(), b"do not move or truncate");
}

#[test]
fn publication_never_replaces_an_existing_archive_and_changed_sources_are_not_deleted() {
    let tmp = private_tempdir();
    let path = tmp.path();
    let dir = File::open(path).unwrap();
    fs::create_dir(path.join("staging")).unwrap();
    fs::create_dir(path.join("existing")).unwrap();
    assert_eq!(
        publish(&dir, c"staging", c"existing").unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(path.join("staging").is_dir() && path.join("existing").is_dir());

    let disk = path.join(key(WALLPAPER));
    fs::write(&disk, KNOWN).unwrap();
    let err = reset(path, |phase| {
        if phase == Phase::ArchiveDurable {
            fs::write(&disk, b"changed by an uncooperative fixture")?;
        }
        Ok(())
    })
    .unwrap_err();
    assert!(err.to_string().contains("changed"));
    assert_eq!(
        fs::read(disk).unwrap(),
        b"changed by an uncooperative fixture"
    );
    let roots = archives(path);
    assert_eq!(roots.len(), 1);
    assert_eq!(fs::read(roots[0].join(key(WALLPAPER))).unwrap(), KNOWN);
}
