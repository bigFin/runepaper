// SPDX-License-Identifier: GPL-3.0-only
//! Validate an immutable copy of a native window drop off the UI thread.
use crate::{editor, validator};
use std::{
    ffi::CString,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Glsl,
    Milk,
    Milk2,
}

pub struct Work {
    pub path: PathBuf,
    pub presets: PathBuf,
    pub paperdrop: Option<PathBuf>,
}

pub enum Import {
    Glsl(PathBuf, Vec<u8>),
    Milk(PathBuf, bool),
}

fn kind(path: &Path) -> Result<Kind, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !path.is_absolute() {
        return Err("Drop a local file with an absolute path.".into());
    }
    match ext.as_str() {
        "glsl" | "frag" => Ok(Kind::Glsl),
        "milk" => Ok(Kind::Milk),
        "milk2" => Ok(Kind::Milk2),
        _ => Err("Drop one .milk, .milk2, .glsl or .frag file.".into()),
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let path =
        CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    const NO_SYMLINKS: u64 = 0x04; // Linux openat2 RESOLVE_NO_SYMLINKS
    let how = OpenHow {
        flags: (libc::O_PATH | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: NO_SYMLINKS,
    };
    // SAFETY: path is NUL-terminated; the kernel copies the initialized open_how.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            path.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat2 returns a new owned descriptor.
    let pinned = unsafe { File::from_raw_fd(fd as _) };
    let meta = pinned.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let max = validator::MAX_SOURCE as u64;
    if meta.len() > max {
        return Err(io::Error::other("file exceeds 1 MiB"));
    }
    // Opening O_PATH does not open a device or start a FIFO reader. Reopen
    // the checked regular inode, not the caller's replaceable path.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::other("file exceeds 1 MiB"));
    }
    Ok(bytes)
}

fn check(kind: Kind, bytes: &[u8]) -> Result<(), String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Expected UTF-8 text.")?
        .trim_start_matches('\u{feff}');
    if text.trim().is_empty() || text.contains('\0') {
        return Err("Expected nonempty text without NUL bytes.".into());
    }
    if kind == Kind::Glsl {
        return Ok(());
    }
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    let section = |lines: &[&str]| {
        lines.iter().any(|l| l.eq_ignore_ascii_case("[preset00]"))
            && lines.iter().any(|l| {
                !l.starts_with(['/', ';', '#'])
                    && l.split_once('=')
                        .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
            })
    };
    let valid = if kind == Kind::Milk2 {
        let mut marker = lines
            .iter()
            .filter(|l| l.starts_with("[PRESET") && !l.eq_ignore_ascii_case("[preset00]"));
        marker.by_ref().copied().eq([
            "[PRESET1_BEGIN]",
            "[PRESET1_END]",
            "[PRESET2_BEGIN]",
            "[PRESET2_END]",
        ]) && [
            ("[PRESET1_BEGIN]", "[PRESET1_END]"),
            ("[PRESET2_BEGIN]", "[PRESET2_END]"),
        ]
        .into_iter()
        .all(|(begin, end)| {
            let start = lines.iter().position(|&line| line == begin).unwrap();
            let stop = lines.iter().position(|&line| line == end).unwrap();
            section(&lines[start + 1..stop])
        })
    } else {
        !lines.iter().any(|line| line.starts_with("[PRESET1_BEGIN]")) && section(&lines)
    };
    if valid {
        Ok(())
    } else {
        Err("Content does not match the MilkDrop preset format for this extension.".into())
    }
}

impl Work {
    pub fn run(self, helper: Option<&Path>, stop: &AtomicBool) -> Result<Import, String> {
        let kind = kind(&self.path)?;
        let bytes = read(&self.path).map_err(|e| {
            format!(
                "Cannot read dropped file: {e}. Use a regular file, not a symlink or special file."
            )
        })?;
        check(kind, &bytes)?;
        if kind == Kind::Glsl {
            validator::validate_import(
                helper.ok_or("GLSL drop validation needs the packaged sandbox.")?,
                &bytes,
                stop,
            )?;
            return Ok(Import::Glsl(self.path, bytes));
        }
        let bin = self.paperdrop.as_deref().ok_or(crate::drop::MISSING)?;
        let milk2 = kind == Kind::Milk2;
        let ext = if milk2 { "milk2" } else { "milk" };
        let mut staging = tempfile::Builder::new()
            .suffix(&format!(".{ext}"))
            .tempfile()
            .map_err(|e| e.to_string())?;
        staging.write_all(&bytes).map_err(|e| e.to_string())?;
        validator::validate_drop_import(bin, staging.path(), milk2, stop)?;
        let stem = self
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("preset");
        let stem: String = stem
            .chars()
            .take(44)
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let digest = blake3::hash(&bytes);
        let filename = format!("{stem}-{}.{ext}", &digest.to_hex()[..16]);
        let output = self.presets.join(&filename);
        let published = editor::publish_import(&self.presets, &filename, &bytes, || {
            if stop.load(Ordering::Acquire) {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(())
            }
        });
        match published {
            Ok(()) => (),
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && read(&output).is_ok_and(|v| v == bytes) =>
            {
                ()
            }
            Err(e) => return Err(format!("Cannot store dropped preset: {e}")),
        }
        Ok(Import::Milk(output, milk2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn drops_refuse_links_directories_fifos_and_over_limit_before_the_parser() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("a.FRAG");
        let bytes = b"void mainImage(out vec4 c,in vec2 p){c=vec4(1.);}";
        fs::write(&file, bytes).unwrap();
        assert_eq!(kind(&file).unwrap(), Kind::Glsl);
        assert_eq!(read(&file).unwrap(), bytes);
        let link = root.join("link.glsl");
        symlink(&file, &link).unwrap();
        assert!(read(&link).is_err());
        let parent_link = root.join("alias");
        symlink(root, &parent_link).unwrap();
        assert!(read(&parent_link.join("a.FRAG")).is_err());
        let folder = root.join("folder.milk");
        fs::create_dir(&folder).unwrap();
        assert!(read(&folder).is_err());
        let fifo = root.join("block.milk2");
        let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(read(&fifo).is_err());
        let content = fs::File::create(&file).unwrap();
        content.set_len(validator::MAX_SOURCE as u64 + 1).unwrap();
        assert!(read(&file).is_err());
        assert!(kind(Path::new("relative.glsl")).is_err());
        assert!(kind(&root.join("a.exe")).is_err());
    }

    #[test]
    fn validates_content_for_each_drop_format() {
        const PRESET: &str = "[preset00]\r\nfDecay=0.95\r\n";
        let double = format!(
            "blending_progress=0.3\n[PRESET1_BEGIN]\n{PRESET}[PRESET1_END]\n[PRESET2_BEGIN]\n{PRESET}[PRESET2_END]\n"
        );
        assert!(check(Kind::Glsl, b"void mainImage() {}").is_ok());
        assert!(check(Kind::Glsl, b"GLSL\0").is_err());
        assert!(check(Kind::Glsl, &[0xff]).is_err());
        assert!(check(Kind::Milk, PRESET.as_bytes()).is_ok());
        assert!(check(Kind::Milk2, double.as_bytes()).is_ok());
        assert!(check(Kind::Milk, double.as_bytes()).is_err());
        assert!(check(Kind::Milk2, PRESET.as_bytes()).is_err());
        assert!(
            check(
                Kind::Milk2,
                double.replace("[PRESET1_END]", "[PRESET2_END]").as_bytes()
            )
            .is_err()
        );
        assert!(check(Kind::Milk, b"garbage").is_err());
    }
}
