//! A durable witness for one save. Only the playback-gate owner may publish or retire it.
use papertoy_profile_store::{
    AudioMode, AudioRecipe, ConfirmedProfile, DisplayTarget, RenderPreferences, SavedProfile,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::PathBuf,
};

pub(crate) const NAME: &std::ffi::CStr = c".playback-recovery";
const MAGIC: &[u8; 8] = b"RPINT1\0\0";
const SIZE: usize = 73;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Intent {
    prior: Option<blake3::Hash>,
    candidate: blake3::Hash,
}

impl Intent {
    pub(crate) fn new(
        prior: Option<&SavedProfile>,
        candidate: &ConfirmedProfile,
    ) -> io::Result<Self> {
        let revision = prior
            .map_or(0, |p| p.revision)
            .checked_add(1)
            .ok_or_else(|| io::Error::other("profile revision exhausted"))?;
        Ok(Self {
            prior: prior.map(|p| identity(p.revision, &p.profile)),
            candidate: identity(revision, candidate),
        })
    }

    pub(crate) fn check(self, visible: Option<&SavedProfile>) -> io::Result<()> {
        let found = visible.map(|p| identity(p.revision, &p.profile));
        if found == self.prior || found == Some(self.candidate) {
            Ok(())
        } else {
            Err(io::Error::other(
                "Saved wallpaper is neither the previous record nor the attempted save. Playback remains blocked; restore a known matching profile before retrying",
            ))
        }
    }

    pub(crate) fn publish(self, dir: &File) -> io::Result<()> {
        let mut bytes = [0; SIZE];
        bytes[..8].copy_from_slice(MAGIC);
        if let Some(prior) = self.prior {
            bytes[8] = 1;
            bytes[9..41].copy_from_slice(prior.as_bytes());
        }
        bytes[41..].copy_from_slice(self.candidate.as_bytes());
        let parent = directory_path(dir);
        let mut stage = tempfile::NamedTempFile::with_prefix_in(".playback-recovery-", &parent)?;
        stage
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        stage.write_all(&bytes)?;
        stage.as_file().sync_all()?;
        stage.persist(parent.join(NAME.to_str().unwrap()))?;
        dir.sync_all()
    }

    pub(crate) fn retire(self, dir: &File) -> io::Result<()> {
        if read(dir)? == Some(self) {
            // Called only after a definite outcome. Failure to persist this
            // unlink can conservatively restore the witness after a crash.
            fs::remove_file(directory_path(dir).join(NAME.to_str().unwrap()))?;
        }
        Ok(())
    }
}

pub(crate) fn read(dir: &File) -> io::Result<Option<Intent>> {
    // SAFETY: dir and NAME remain live through openat. O_PATH inspects the
    // inode without opening an unsafe FIFO, device, or final symlink target.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            NAME.as_ptr(),
            libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(e)
        };
    }
    // SAFETY: openat transferred a new fd.
    let pin = unsafe { File::from_raw_fd(fd) };
    let meta = pin.metadata()?;
    let invalid = || {
        io::Error::other(
            "Playback recovery record is invalid or unreadable; playback remains blocked",
        )
    };
    // nlink may be zero if a draft-only reader raced an atomic replacement.
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o7777 != 0o600
        || meta.nlink() > 1
        || meta.len() != SIZE as u64
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(directory_path(&pin))?
        .take(SIZE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != SIZE || &bytes[..8] != MAGIC {
        return Err(invalid());
    }
    let prior = match bytes[8] {
        0 if bytes[9..41] == [0; 32] => None,
        1 => Some(blake3::Hash::from_bytes(bytes[9..41].try_into().unwrap())),
        _ => return Err(invalid()),
    };
    Ok(Some(Intent {
        prior,
        candidate: blake3::Hash::from_bytes(bytes[41..].try_into().unwrap()),
    }))
}

fn directory_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn identity(revision: i64, profile: &ConfirmedProfile) -> blake3::Hash {
    // Pin this version's identity independently of TOML formatting.
    // Exhaustive destructuring makes additions to the saved model explicit.
    let ConfirmedProfile {
        shader_path,
        shader_source,
        selected_output,
        brightness,
        audio,
        recipe,
        audio_controls,
        render,
        overrides,
    } = profile;
    let mut h = blake3::Hasher::new();
    h.update(b"RunePaper playback intent v1\0");
    h.update(&revision.to_le_bytes());
    text(&mut h, shader_path);
    text(&mut h, shader_source);
    match selected_output {
        DisplayTarget::All => {
            h.update(&[0]);
        }
        DisplayTarget::Named(name) => {
            h.update(&[1]);
            text(&mut h, name);
        }
    }
    h.update(&[
        *brightness,
        match audio {
            AudioMode::Off => 0,
            AudioMode::SystemPlayback => 1,
        },
        match recipe {
            AudioRecipe::ShaderOnly => 0,
            AudioRecipe::SoftGlow => 1,
        },
    ]);
    preferences(&mut h, *render);
    h.update(&(overrides.len() as u64).to_le_bytes());
    for (name, prefs) in overrides {
        text(&mut h, name);
        preferences(&mut h, *prefs);
    }
    // Keep existing v1 recovery witnesses valid for default controls.
    if *audio_controls != Default::default() {
        h.update(&[
            audio_controls.time_reactive as u8,
            audio_controls.visual_reactive as u8,
            audio_controls.recipe_strength_percent,
        ]);
        h.update(&audio_controls.time_strength_percent.to_le_bytes());
        h.update(&audio_controls.visual_strength_percent.to_le_bytes());
    }
    h.finalize()
}

fn text(h: &mut blake3::Hasher, value: &str) {
    h.update(&(value.len() as u64).to_le_bytes());
    h.update(value.as_bytes());
}

fn preferences(
    h: &mut blake3::Hasher,
    RenderPreferences {
        resolution,
        render_scale_percent,
        fps_cap,
    }: RenderPreferences,
) {
    if let Some([w, h_px]) = resolution {
        h.update(&[1]);
        h.update(&w.to_le_bytes());
        h.update(&h_px.to_le_bytes());
    } else if let Some(percent) = render_scale_percent {
        h.update(&[2, percent]);
    } else {
        h.update(&[0]);
    }
    if let Some(fps) = fps_cap {
        h.update(&[1]);
        h.update(&fps.to_le_bytes());
    } else {
        h.update(&[0]);
    }
}
