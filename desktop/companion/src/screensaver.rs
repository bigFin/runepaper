//! Screensaver launch admission and the per-profile playback switch.
use crate::quiet::{self, open_profile};
use papertoy_profile_store::{MAX_IDENTIFIER_BYTES, MAX_SHADER_SOURCE_BYTES, RenderPreferences};
use std::{
    collections::BTreeSet,
    ffi::{CString, OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStringExt,
            fs::{FileExt, MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::Command,
};

pub const SNAPSHOT: &str = "screensaver.glsl";
pub(crate) const ENABLED_FILENAME: &str = "screensaver-enabled";
const SOURCE_KEY: &std::ffi::CStr = c"user.papertoy.library-path-v1";
const ON: &[u8] = b"on\n";
const OFF: &[u8] = b"off\n";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScreensaverState {
    #[default]
    Enabled,
    Disabled,
    Unavailable,
}

impl ScreensaverState {
    pub fn is_enabled(self) -> bool {
        self == Self::Enabled
    }

    pub fn toggle_label(self) -> &'static str {
        match self {
            Self::Disabled => "Enable screensaver",
            Self::Enabled | Self::Unavailable => "Disable screensaver",
        }
    }
}

pub(crate) fn enabled_in(dir: Option<&File>) -> io::Result<bool> {
    let Some(dir) = dir else { return Ok(true) };
    let name = CString::new(ENABLED_FILENAME).unwrap();
    // SAFETY: the owned directory FD and name live through this call.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY,
        )
    };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::NotFound {
            Ok(true)
        } else {
            Err(e)
        };
    }
    // SAFETY: openat succeeded and transferred ownership of the new FD.
    let file = unsafe { File::from_raw_fd(fd) };
    let stat = file.metadata()?;
    // An atomic replacement can unlink this inode after openat.
    if !stat.is_file()
        || stat.uid() != unsafe { libc::geteuid() }
        || stat.mode() & 0o077 != 0
        || stat.nlink() > 1
        || !(3..=4).contains(&stat.len())
    {
        return Err(io::Error::other(
            "screensaver state is not a private state file",
        ));
    }
    let mut bytes = Vec::with_capacity(5);
    file.take(5).read_to_end(&mut bytes)?;
    match bytes.as_slice() {
        ON => Ok(true),
        OFF => Ok(false),
        _ => Err(io::Error::other("invalid screensaver state")),
    }
}

pub(crate) fn enabled(path: &Path) -> io::Result<bool> {
    enabled_in(open_profile(path)?.as_ref())
}

pub(crate) fn set_enabled(path: &Path, enabled: bool) -> io::Result<()> {
    let dir = if let Some(dir) = open_profile(path)? {
        dir
    } else if enabled {
        return Ok(());
    } else {
        let path = quiet::profile_path(path);
        crate::controller::private_dir(&path)?;
        open_profile(&path)?.ok_or_else(|| io::Error::other("profile directory disappeared"))?
    };
    if enabled_in(Some(&dir))? == enabled {
        return Ok(());
    }
    // Stage and publish in the validated directory inode, not a reopened path.
    let parent = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let mut staged = tempfile::NamedTempFile::with_prefix_in(".screensaver-enabled-", &parent)?;
    staged.write_all(if enabled { ON } else { OFF })?;
    staged.as_file().sync_all()?;
    staged.persist(parent.join(ENABLED_FILENAME))?;
    dir.sync_all()
}

/// Stamp the path used by the Library onto the same staged inode as the GLSL.
/// If the filesystem does not support user attributes, the bytes can still be
/// published and will launch with the Screensaver mode defaults.
pub fn stamp(file: &File, path: &Path) -> io::Result<bool> {
    let Some(key) = crate::render_preferences::source_key(path) else {
        return Ok(false);
    };
    let bytes = key.as_bytes();
    // SAFETY: the owned FD and borrowed path bytes outlive this synchronous call.
    let rc = unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            SOURCE_KEY.as_ptr(),
            bytes.as_ptr().cast(),
            bytes.len(),
            0,
        )
    };
    if rc == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EOPNOTSUPP | libc::ENOSYS) => Ok(false),
        _ => Err(error),
    }
}

fn source_key(file: &File) -> Option<PathBuf> {
    let mut bytes = [0; MAX_IDENTIFIER_BYTES];
    // SAFETY: the destination has the length provided; the FD stays owned by the caller.
    let n = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            SOURCE_KEY.as_ptr(),
            bytes.as_mut_ptr().cast(),
            bytes.len(),
        )
    };
    let bytes = bytes.get(..usize::try_from(n).ok()?)?;
    let path = PathBuf::from(OsString::from_vec(bytes.to_vec()));
    (path.is_absolute() && !bytes.contains(&0)).then_some(path)
}

// Keep a single atomic selection. Inspect the pinned inode, not its legacy
// filename or optional Library provenance.
fn is_bundle(file: &File) -> io::Result<bool> {
    let mut magic = [0; 8];
    if file.metadata()?.len() < 8 {
        return Ok(false);
    }
    file.read_exact_at(&mut magic, 0)?;
    Ok(crate::bundle::is_bundle(&magic))
}
fn open_shader(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let stat = file.metadata()?;
    if !stat.is_file()
        || stat.len() == 0
        || stat.len() > crate::bundle::MAX as u64
        || (stat.len() > MAX_SHADER_SOURCE_BYTES as u64 && !is_bundle(&file)?)
    {
        return Err(io::Error::other(
            "expected a regular, nonempty shader (1 MiB GLSL or 80 MiB bundle)",
        ));
    }
    Ok(file)
}

fn selection(dir: Option<&File>, fallback: &Path) -> io::Result<(File, Option<PathBuf>)> {
    let Some(dir) = dir else {
        return Ok((open_shader(fallback)?, None));
    };
    let path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(SNAPSHOT);
    match open_shader(&path) {
        Ok(file) => {
            let key = source_key(&file);
            Ok((file, key))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((open_shader(fallback)?, None)),
        Err(e) => Err(e),
    }
}

// The existing snapshot is the single atomic selection slot. A NUL prefix
// cannot be valid GLSL or a PT bundle. No second file can become stale.
const PIPES_MAGIC: &[u8] = b"\0RPIPES1\n";
pub fn save_pipes(dir: &Path, engine: &papertoy_profile_store::Engine) -> Result<String, String> {
    save_pipes_with_sync(dir, engine, File::sync_all)
}
fn save_pipes_with_sync(
    dir: &Path,
    engine: &papertoy_profile_store::Engine,
    sync_directory: impl FnOnce(&File) -> io::Result<()>,
) -> Result<String, String> {
    let dest = dir.join(SNAPSHOT);
    let prepare_and_publish = || -> io::Result<File> {
        crate::pipes::style(engine)?;
        crate::controller::private_dir(dir)?;
        let directory = File::open(dir)?;
        if dest.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::other("Invalid screensaver destination"));
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(PIPES_MAGIC)?;
        serde_json::to_writer(&mut tmp, engine)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&dest)?;
        Ok(directory)
    };
    let directory = prepare_and_publish()
        .map_err(|e| format!("Cannot save 3D Pipes screensaver: {e}. No replacement made."))?;
    sync_directory(&directory).map_err(|e| format!("Screensaver replaced at {}, but syncing its directory failed: {e}. The save might not survive a restart.", dest.display()))?;
    Ok("Saved 3D Pipes as screensaver.".into())
}
fn pipes_selection(file: &File) -> io::Result<Option<papertoy_profile_store::Engine>> {
    let mut magic = [0; PIPES_MAGIC.len()];
    if file.read_at(&mut magic, 0)? != magic.len() || magic != PIPES_MAGIC {
        return Ok(None);
    }
    let mut data = Vec::new();
    file.take(4097).read_to_end(&mut data)?;
    if data.len() > 4096 {
        return Err(io::Error::other("Oversized screensaver selection"));
    }
    let engine = serde_json::from_slice(
        data.strip_prefix(PIPES_MAGIC)
            .ok_or_else(|| io::Error::other("Screensaver selection changed"))?,
    )?;
    crate::pipes::style(&engine)?;
    Ok(Some(engine))
}
struct NativeLaunch {
    commands: Vec<Command>,
    baseline: quiet::Snapshot,
}
// Each engine accepts one connector. Keep the pinned Quiet inode alive in
// Prepared while supervising the whole group, including after an On/Off cycle.
fn run_native(path: &Path, launch: NativeLaunch) -> io::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn stop(_: i32) {
        STOP.store(true, Ordering::Relaxed);
    }
    // This is the standalone launcher, before starting any threads.
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        if unsafe { libc::signal(sig, stop as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    let allowed = || -> io::Result<bool> {
        Ok(!STOP.load(Ordering::Relaxed)
            && quiet::snapshot(path)? == launch.baseline
            && enabled(path)?)
    };
    let mut children = Vec::new();
    for cmd in launch.commands {
        if !allowed()? {
            return Ok(());
        }
        children.push(crate::pipes::spawn(cmd)?);
    }
    while allowed()? {
        for child in &mut children {
            if let Some(status) = child.0.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "3D Pipes screensaver exited: {status}"
                    )))
                };
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

struct Options {
    pipes: Option<PathBuf>,
    renderer: PathBuf,
    dir: PathBuf,
    fallback: PathBuf,
    outputs: BTreeSet<String>,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> io::Result<Option<Options>> {
    let mut pipes = None;
    let (mut renderer, mut dir, mut fallback, mut outputs) = (None, None, None, BTreeSet::new());
    while let Some(key) = args.next() {
        if key == "--help" || key == "-h" {
            // The installed wrapper always supplies --renderer before any
            // user arguments, including --help.
            if dir.is_none() && fallback.is_none() && outputs.is_empty() && args.next().is_none() {
                return Ok(None);
            }
            return Err(io::Error::other(
                "--help cannot be combined with launch arguments",
            ));
        }
        let value = args
            .next()
            .ok_or_else(|| io::Error::other("missing argument value"))?;
        match key.to_str() {
            Some("--output") => {
                let value = value
                    .into_string()
                    .ok()
                    .filter(|v| {
                        !v.is_empty()
                            && v.len() <= MAX_IDENTIFIER_BYTES
                            && v.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    })
                    .ok_or_else(|| io::Error::other("expected a literal Wayland connector name"))?;
                if !outputs.insert(value) {
                    return Err(io::Error::other("duplicate screensaver output"));
                }
            }
            Some("--pipes-engine" | "--renderer" | "--profile-dir" | "--fallback") => {
                let path = PathBuf::from(value);
                if !path.is_absolute() {
                    return Err(io::Error::other("expected an absolute path"));
                }
                let slot = match key.to_str() {
                    Some("--renderer") => &mut renderer,
                    Some("--pipes-engine") => &mut pipes,
                    Some("--profile-dir") => &mut dir,
                    _ => &mut fallback,
                };
                if slot.replace(path).is_some() {
                    return Err(io::Error::other("duplicate screensaver argument"));
                }
            }
            _ => return Err(io::Error::other("unknown screensaver argument")),
        }
    }
    if outputs.is_empty() {
        return Err(io::Error::other("pass at least one --output NAME"));
    }
    Ok(Some(Options {
        pipes,
        renderer: renderer.ok_or_else(|| io::Error::other("missing --renderer"))?,
        dir: dir.ok_or_else(|| io::Error::other("missing --profile-dir"))?,
        fallback: fallback.ok_or_else(|| io::Error::other("missing --fallback"))?,
        outputs,
    }))
}

fn renderer_args(
    outputs: BTreeSet<String>,
    render: RenderPreferences,
    shader: &OsStr,
) -> Vec<OsString> {
    let mut args = vec!["--screensaver".into(), "--no-audio".into()];
    args.extend(
        crate::wire::render_args(render)
            .into_iter()
            .map(OsString::from),
    );
    for connector in outputs {
        args.extend([
            "--output".into(),
            format!("id={connector},layer=overlay").into(),
        ]);
    }
    args.push(shader.to_owned());
    args
}

struct Prepared {
    native: Option<NativeLaunch>,
    renderer: PathBuf,
    quiet_profile: PathBuf,
    file: File,
    quiet_file: Option<File>,
    args: Vec<OsString>,
}

fn prepare(
    opts: Options,
    runtime: Option<OsString>,
    display: Option<OsString>,
) -> io::Result<Option<Prepared>> {
    let runtime = PathBuf::from(runtime.ok_or_else(|| io::Error::other("no XDG_RUNTIME_DIR"))?);
    let display = display.ok_or_else(|| io::Error::other("no WAYLAND_DISPLAY"))?;
    if !crate::session::is_active(&runtime, &display)? {
        return Ok(None);
    }
    let dir = open_profile(&opts.dir)?;
    let (quiet_snapshot, quiet_file) = quiet::snapshot_in(dir.as_ref())?;
    if quiet_snapshot.enabled {
        return Ok(None);
    }
    if !enabled_in(dir.as_ref())? {
        return Ok(None);
    }
    let (file, key) = selection(dir.as_ref(), &opts.fallback)?;
    let defaults = crate::render_preferences::Mode::SCREENSAVER_DEFAULT.defaults;
    let render = dir.as_ref().map_or(defaults, |dir| {
        crate::render_preferences::screensaver_from_dir(dir, key.as_deref()).unwrap_or_else(
            |error| {
                eprintln!("PaperToy screensaver: Cannot read render preferences: {error}. Using built-in screensaver defaults.");
                defaults
            },
        )
    });
    if let Some(engine) = pipes_selection(&file)? {
        let bin = opts
            .pipes
            .ok_or_else(|| io::Error::other("Missing --pipes-engine"))?;
        let mut commands = Vec::new();
        for output in opts.outputs {
            let profile = papertoy_profile_store::ConfirmedProfile {
                engine: engine.clone(),
                selected_output: papertoy_profile_store::DisplayTarget::Named(output),
                render: RenderPreferences {
                    fps_cap: render.fps_cap,
                    ..Default::default()
                },
                overrides: Default::default(),
            };
            let mut cmd = Command::new(&bin);
            cmd.arg("--screensaver").args(crate::pipes::args(&profile)?);
            commands.push(cmd);
        }
        return Ok(Some(Prepared {
            native: Some(NativeLaunch {
                commands,
                baseline: quiet_snapshot,
            }),
            renderer: bin,
            quiet_profile: opts.dir,
            file,
            quiet_file,
            args: Vec::new(),
        }));
    }
    let shader = format!("/proc/self/fd/{}", file.as_raw_fd());
    let mut args = renderer_args(opts.outputs, render, OsStr::new(&shader));
    if is_bundle(&file)? {
        args.insert(args.len() - 1, "--bundle".into());
    }
    Ok(Some(Prepared {
        native: None,
        renderer: opts.renderer,
        quiet_profile: quiet::profile_path(&opts.dir),
        file,
        quiet_file,
        args,
    }))
}

pub fn launch(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let Some(opts) = parse(args)? else {
        println!(
            "papertoy-screensaver [--pipes-engine PATH] --profile-dir DIR --fallback SHADER --output NAME [--output NAME ...]\n\
             Starts a silent overlay only when RunePaper is open on this display, without starting the tray. Your idle manager controls when it runs."
        );
        return Ok(());
    };
    let Some(prepared) = prepare(
        opts,
        std::env::var_os("XDG_RUNTIME_DIR"),
        std::env::var_os("WAYLAND_DISPLAY"),
    )?
    else {
        return Ok(());
    };
    if let Some(native) = prepared.native {
        return run_native(&prepared.quiet_profile, native);
    }
    let fd = prepared.file.as_raw_fd();
    let quiet_fd = prepared.quiet_file.as_ref().map(AsRawFd::as_raw_fd);
    let mut cmd = Command::new(prepared.renderer);
    cmd.env_remove("PAPERTOY_MANAGED")
        // Keep checking the configured path even if it didn't exist at
        // launch. The original OFF inode cannot be recycled while held open.
        .arg("--internal-quiet-profile")
        .arg(prepared.quiet_profile)
        .arg("--internal-quiet-baseline")
        .arg(quiet_fd.map_or_else(|| "absent".into(), |fd| fd.to_string()))
        .args(prepared.args);
    // SAFETY: fcntl is async-signal-safe and both read-only FDs remain
    // owned across exec. No filename lookup can race the selected shader.
    unsafe {
        cmd.pre_exec(move || {
            for fd in [Some(fd), quiet_fd].into_iter().flatten() {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Err(cmd.exec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::{
            ffi::OsStrExt,
            fs::{PermissionsExt, symlink},
        },
    };

    #[test]
    fn enabled_defaults_without_writes_and_persists_private_transitions() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("nested/profile");
        assert!(enabled(&profile).unwrap());
        set_enabled(&profile, true).unwrap();
        assert_eq!(root.path().read_dir().unwrap().count(), 0);

        crate::controller::private_dir(&profile).unwrap();
        assert!(enabled(&profile).unwrap());
        set_enabled(&profile, true).unwrap();
        assert_eq!(profile.read_dir().unwrap().count(), 0);
        fs::remove_dir(&profile).unwrap();

        let marker = profile.join(ENABLED_FILENAME);
        for (value, bytes) in [(false, OFF), (true, ON)] {
            set_enabled(&profile, value).unwrap();
            assert_eq!(profile.metadata().unwrap().mode() & 0o777, 0o700);
            let stat = marker.metadata().unwrap();
            assert_eq!(stat.mode() & 0o777, 0o600);
            assert_eq!(fs::read(&marker).unwrap(), bytes);
            assert_eq!(enabled(&profile).unwrap(), value);
            set_enabled(&profile, value).unwrap();
            assert_eq!(marker.metadata().unwrap().ino(), stat.ino());
            assert_eq!(profile.read_dir().unwrap().count(), 1);
        }
    }

    #[test]
    fn unsafe_state_cannot_be_read_or_replaced() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        crate::controller::private_dir(&profile).unwrap();
        let rejects = |path: &Path| {
            assert!(enabled(path).is_err());
            assert!(set_enabled(path, true).is_err());
            assert!(set_enabled(path, false).is_err());
        };
        let alias = root.path().join("alias");
        symlink(&profile, &alias).unwrap();
        rejects(&alias);
        rejects(&alias.join("."));
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o755)).unwrap();
        rejects(&profile);
        assert_eq!(profile.read_dir().unwrap().count(), 0);
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o700)).unwrap();

        let marker = profile.join(ENABLED_FILENAME);
        let target = root.path().join("target");
        symlink(&target, &marker).unwrap();
        rejects(&profile);
        assert!(!target.exists());
        fs::write(&target, ON).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        rejects(&profile);
        assert_eq!(fs::read_link(&marker).unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), ON);
        fs::remove_file(&marker).unwrap();

        fs::hard_link(&target, &marker).unwrap();
        rejects(&profile);
        assert_eq!(
            marker.metadata().unwrap().ino(),
            target.metadata().unwrap().ino()
        );
        fs::remove_file(&marker).unwrap();
        let name = CString::new(marker.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is NUL terminated and lives through the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        rejects(&profile);
        fs::remove_file(&marker).unwrap();

        fs::write(&marker, ON).unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
        rejects(&profile);
        assert_eq!(marker.metadata().unwrap().mode() & 0o777, 0o644);
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
        for bytes in [b"yes".as_slice(), b"on\nignored", b"on", b"OFF\n"] {
            fs::write(&marker, bytes).unwrap();
            rejects(&profile);
            assert_eq!(fs::read(&marker).unwrap(), bytes);
        }
        fs::remove_file(&marker).unwrap();
        assert!(enabled(&profile).unwrap());
    }

    #[test]
    fn selection_pins_bytes_and_key_even_when_replaced_with_identical_bytes() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profile");
        crate::controller::private_dir(&dir).unwrap();
        let shader = dir.join(SNAPSHOT);
        let fallback = root.path().join("fallback.glsl");
        fs::write(&fallback, "fallback").unwrap();
        let profile = open_profile(&dir).unwrap();
        assert_eq!(selection(profile.as_ref(), &fallback).unwrap().1, None);
        let publish = |key: &str| {
            let staged = tempfile::NamedTempFile::new_in(&dir).unwrap();
            fs::write(staged.path(), "same bytes").unwrap();
            let stamped = stamp(staged.as_file(), Path::new(key)).unwrap();
            staged.persist(&shader).unwrap();
            stamped.then(|| PathBuf::from(key))
        };
        let first = publish("/a/Shader.glsl");
        let (mut opened, key) = selection(profile.as_ref(), &fallback).unwrap();
        assert_eq!(key, first);
        let second = publish("/b/Shader.glsl");
        assert_eq!(selection(profile.as_ref(), &fallback).unwrap().1, second);
        assert_eq!(source_key(&opened), first);
        let mut readback = String::new();
        opened.read_to_string(&mut readback).unwrap();
        assert_eq!(readback, "same bytes");
        fs::remove_file(&shader).unwrap();
        symlink(dir.join("missing"), &shader).unwrap();
        assert!(selection(profile.as_ref(), &fallback).is_err());
    }

    #[test]
    fn relative_and_native_screensaver_arguments() {
        for (percent, expected) in [(75, Some("0.75")), (50, Some("0.5")), (100, None)] {
            let args = renderer_args(
                ["HEADLESS-1".into()].into(),
                RenderPreferences {
                    render_scale_percent: Some(percent),
                    fps_cap: Some(30),
                    resolution: None,
                },
                OsStr::new("shader.glsl"),
            );
            let mut want = vec!["--screensaver", "--no-audio"];
            if let Some(value) = expected {
                want.extend(["--render-scale", value]);
            }
            want.extend([
                "--frame-rate",
                "30",
                "--output",
                "id=HEADLESS-1,layer=overlay",
                "shader.glsl",
            ]);
            assert_eq!(args, want);
        }
    }

    #[test]
    fn renderer_arguments_are_literal_silent_and_output_scoped() {
        let args = renderer_args(
            ["DP-7".into(), "DP-8".into()].into(),
            RenderPreferences {
                render_scale_percent: None,
                resolution: Some([1280, 720]),
                fps_cap: Some(17),
            },
            OsStr::new("/proc/self/fd/11"),
        );
        assert_eq!(
            args,
            [
                "--screensaver",
                "--no-audio",
                "--resolution",
                "1280x720",
                "--frame-rate",
                "17",
                "--output",
                "id=DP-7,layer=overlay",
                "--output",
                "id=DP-8,layer=overlay",
                "/proc/self/fd/11"
            ]
        );
        for invalid in ["", "OUT,layer=background", "OUT=a", "OUT\n"] {
            assert!(parse(["--output".into(), OsString::from(invalid)].into_iter()).is_err());
        }
        assert!(
            parse(
                ["--renderer", "/package/bin/papertoy", "--help"]
                    .map(OsString::from)
                    .into_iter()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn a_replaced_profile_path_does_not_mix_modes_and_shader() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("profile");
        crate::controller::private_dir(&path).unwrap();
        fs::write(path.join(SNAPSHOT), "original").unwrap();
        let mut prefs = crate::render_preferences::Store::load(&path);
        prefs
            .save_screensaver(crate::render_preferences::Mode {
                policy: crate::render_preferences::Policy::Override,
                defaults: RenderPreferences {
                    render_scale_percent: None,
                    fps_cap: Some(12),
                    resolution: None,
                },
            })
            .unwrap();
        let profile = open_profile(&path).unwrap();
        fs::rename(&path, root.path().join("moved")).unwrap();
        crate::controller::private_dir(&path).unwrap();
        fs::write(path.join(SNAPSHOT), "replacement").unwrap();
        let (mut file, key) = selection(profile.as_ref(), &path.join("fallback")).unwrap();
        let mut shader = String::new();
        file.read_to_string(&mut shader).unwrap();
        assert_eq!(shader, "original");
        assert_eq!(
            crate::render_preferences::screensaver_from_dir(
                profile.as_ref().unwrap(),
                key.as_deref()
            )
            .unwrap()
            .fps_cap,
            Some(12)
        );
    }

    #[test]
    fn prepare_skips_when_no_controller_is_open_and_fails_closed_without_session_env() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("runtime");
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let profile = root.path().join("profile");
        let fallback = root.path().join("fallback.glsl");
        fs::write(&fallback, "void mainImage() {}").unwrap();
        let renderer = root.path().join("papertoy-renderer");
        let make_opts = || {
            parse(
                [
                    OsString::from("--renderer"),
                    renderer.as_os_str().to_owned(),
                    OsString::from("--profile-dir"),
                    profile.as_os_str().to_owned(),
                    OsString::from("--fallback"),
                    fallback.as_os_str().to_owned(),
                    OsString::from("--output"),
                    OsString::from("DP-1"),
                ]
                .into_iter(),
            )
            .unwrap()
            .unwrap()
        };

        // Missing session env fails closed.
        assert!(prepare(make_opts(), None, Some(OsString::from("wayland-1"))).is_err());
        assert!(prepare(make_opts(), Some(runtime.as_os_str().to_owned()), None).is_err());

        // No active controller: skips cleanly without creating files or profile dirs.
        assert!(
            prepare(
                make_opts(),
                Some(runtime.as_os_str().to_owned()),
                Some(OsString::from("wayland-1")),
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(fs::read_dir(&runtime).unwrap().count(), 0);
        assert!(!profile.exists());

        // Active controller on the display: prepares the overlay launch.
        let primary = crate::session::claim(&runtime, OsStr::new("wayland-1"), true)
            .unwrap()
            .unwrap();
        let attempt = || {
            prepare(
                make_opts(),
                Some(runtime.as_os_str().to_owned()),
                Some(OsString::from("wayland-1")),
            )
        };
        let prepared = attempt()
            .unwrap()
            .expect("screensaver should launch while controller is open");
        assert_eq!(prepared.renderer, renderer);
        assert!(prepared.args.iter().any(|a| a == "id=DP-1,layer=overlay"));

        assert!(!profile.exists());
        quiet::set_enabled(&profile, true).unwrap();
        assert!(attempt().unwrap().is_none(), "Quiet overrides Enabled");
        set_enabled(&profile, false).unwrap();
        quiet::set_enabled(&profile, false).unwrap();
        assert!(
            attempt().unwrap().is_none(),
            "Quiet Off does not override Disabled"
        );
        set_enabled(&profile, true).unwrap();
        let mut audio = crate::audio_preferences::Store::load(&profile);
        audio
            .save_global(crate::audio_preferences::Global {
                audio: papertoy_profile_store::AudioMode::Microphone,
                recipe: papertoy_profile_store::AudioRecipe::SoftGlow,
                ..Default::default()
            })
            .unwrap();
        audio
            .save_item(
                &fallback,
                crate::audio_preferences::Override {
                    audio: Some(papertoy_profile_store::AudioMode::SystemAndMicrophone),
                    time_reactive: Some(true),
                    visual_reactive: Some(true),
                    recipe_strength_percent: Some(45),
                    ..Default::default()
                },
            )
            .unwrap();
        let snapshot = File::create(profile.join(SNAPSHOT)).unwrap();
        fs::write(profile.join(SNAPSHOT), "test").unwrap();
        stamp(&snapshot, &fallback).unwrap();
        let silent = attempt().unwrap().unwrap();
        assert_eq!(
            silent
                .args
                .iter()
                .filter(|arg| arg.to_string_lossy().contains("audio"))
                .collect::<Vec<_>>(),
            [OsStr::new("--no-audio")]
        );

        fs::write(profile.join(SNAPSHOT), crate::bundle::fixture()).unwrap();
        let bundle = attempt().unwrap().unwrap();
        assert_eq!(bundle.args[bundle.args.len() - 2], "--bundle");
        assert!(bundle.args.iter().any(|a| a == "--no-audio"));
        assert!(!bundle.args.iter().any(|a| a == "--audio-reactive"));
        let marker = profile.join(ENABLED_FILENAME);
        fs::write(&marker, b"bad\n").unwrap();
        assert!(attempt().is_err());
        fs::remove_file(&marker).unwrap();
        let target = root.path().join("target");
        fs::write(&target, ON).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, &marker).unwrap();
        assert!(attempt().is_err());
        assert_eq!(fs::read(&target).unwrap(), ON);
        fs::remove_file(&marker).unwrap();
        assert!(
            attempt().unwrap().is_some(),
            "removing invalid state recovers default"
        );

        // Once the controller exits, screensaver skips cleanly again.
        drop(primary);
        assert!(attempt().unwrap().is_none());
    }
}

#[test]
fn native_selection_respects_independent_switch_and_quiet() {
    let root = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.path().join("profile");
    let display = OsStr::new("wayland-test");
    let _primary = crate::session::claim(root.path(), display, true)
        .unwrap()
        .unwrap();
    save_pipes(&dir, &crate::pipes::fixture().engine).unwrap();
    let attempt = || {
        prepare(
            Options {
                renderer: "/paper".into(),
                pipes: Some("/pipes".into()),
                dir: dir.clone(),
                fallback: "/missing".into(),
                outputs: BTreeSet::from(["DP-1".into(), "DP-2".into()]),
            },
            Some(root.path().into()),
            Some(display.into()),
        )
        .unwrap()
    };
    let native = attempt().unwrap().native.unwrap();
    assert_eq!(native.commands.len(), 2);
    for (command, target) in native.commands.iter().zip(["DP-1", "DP-2"]) {
        assert_eq!(command.get_program(), "/pipes");
        let args = command
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            &args[..9],
            [
                "--screensaver",
                "--theme",
                "jade",
                "--joints",
                "mixed",
                "--seed",
                "18446744073709551615",
                "--output",
                target
            ]
        );
        assert!(!args.iter().any(|a| a.contains("audio")));
    }
    set_enabled(&dir, false).unwrap();
    assert!(attempt().is_none());
    set_enabled(&dir, true).unwrap();
    quiet::set_enabled(&dir, true).unwrap();
    assert!(attempt().is_none());
    quiet::set_enabled(&dir, false).unwrap();
    assert!(attempt().is_some());
}

#[test]
fn pipes_directory_sync_failure_reports_published_selection() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("profile");
    crate::controller::private_dir(&dir).unwrap();
    let path = dir.join(SNAPSHOT);
    std::fs::write(&path, "old shader").unwrap();
    let engine = crate::pipes::fixture().engine;
    let error = save_pipes_with_sync(&dir, &engine, |directory| {
        assert!(directory.metadata()?.is_dir());
        assert_eq!(
            pipes_selection(&File::open(&path)?)?.as_ref(),
            Some(&engine)
        );
        Err(io::Error::other("injected directory sync failure"))
    })
    .unwrap_err();
    assert!(
        error.contains("Screensaver replaced")
            && error.contains("might not survive a restart")
            && error.contains("injected directory sync failure"),
        "{error}"
    );
    assert_eq!(
        pipes_selection(&File::open(path).unwrap()).unwrap(),
        Some(engine)
    );
}
