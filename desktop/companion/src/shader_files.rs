//! Guarded edits to direct children of a caller-authorized Linux library root.
//!
//! A directory lock serializes our own mutations; other editors are not required
//! to honor it. Linux does not offer a rename that checks the source/target inode
//! and bytes as part of the syscall. An external writer can still change an
//! entry after our final check and before rename. Never publish over a conflict
//! we have already detected, and never replace any `.deleted` entry.
//! These operations do not promise that directory changes survive power loss.

use papertoy_profile_store::MAX_SHADER_SOURCE_BYTES as MAX;
use std::{
    ffi::{CString, OsStr, OsString},
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
};

const DELETED: &str = ".deleted";

/// The exact bytes read from one directory entry. Holding both descriptors
/// keeps their inode numbers from being recycled before a later mutation.
#[derive(Debug)]
pub struct Snapshot {
    root: File,
    name: OsString,
    file: File,
    bytes: Vec<u8>,
    writable: bool,
}

impl Snapshot {
    pub fn source(&self) -> io::Result<&str> {
        validate_source(&self.bytes)?;
        std::str::from_utf8(&self.bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// A cached UI hint. Every mutation checks the live descriptors again.
    pub fn writable(&self) -> bool {
        self.writable
    }
}

fn validate_source(bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > MAX || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected 1..1048576 bytes of plain GLSL without NUL.",
        ));
    }
    Ok(())
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn direct_name<'a>(root: &Path, path: &'a Path) -> io::Result<&'a OsStr> {
    if path.parent() == Some(root)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("glsl"))
        && let Some(name) = path.file_name()
    {
        return Ok(name);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "Expected a .glsl file directly inside its configured library folder.",
    ))
}

fn directory(path: &Path, flags: libc::c_int) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | flags)
        .open(path)
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn same_observation(a: &Metadata, b: &Metadata) -> bool {
    same_inode(a, b)
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

fn is_bundled(root: &Metadata) -> io::Result<bool> {
    let Some(examples) = option_env!("PAPERTOY_EXAMPLE_DIR") else {
        return Ok(false);
    };
    match fs::metadata(examples) {
        Ok(examples) => Ok(same_inode(root, &examples)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn check_writable(file: &File, metadata: &Metadata, extra: libc::c_int) -> io::Result<()> {
    // Check mode bits explicitly too: a privileged process must still respect
    // a file or directory marked read-only.
    if metadata.mode() & 0o222 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Read-only shader or folder.",
        ));
    }
    // SAFETY: file is an open descriptor, and the empty path refers to it.
    if unsafe {
        libc::faccessat(
            file.as_raw_fd(),
            c"".as_ptr(),
            libc::W_OK | extra,
            libc::AT_EMPTY_PATH | libc::AT_EACCESS,
        )
    } == -1
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn check_root(root: &File) -> io::Result<()> {
    let metadata = root.metadata()?;
    if is_bundled(&metadata)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Bundled shaders cannot be changed.",
        ));
    }
    check_writable(root, &metadata, libc::X_OK)
}

fn verify_root(path: &Path, pinned: &File) -> io::Result<()> {
    if !same_inode(
        &pinned.metadata()?,
        &fs::metadata(path).map_err(changed_entry)?,
    ) {
        return Err(conflict());
    }
    check_root(pinned)
}

fn check_replace_metadata(file: &File, metadata: &Metadata) -> io::Result<()> {
    // A fresh inode cannot keep a hardlink, special mode bits, or arbitrary
    // xattrs (including POSIX ACLs). Don't silently strip them.
    if metadata.nlink() > 1 || metadata.mode() & 0o7000 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Save cannot replace a hardlinked shader or preserve its special permissions.",
        ));
    }
    // SAFETY: file is a live descriptor. A zero-length query returns the size
    // of the attribute list and does not access the null buffer.
    let len = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0) };
    if len > 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Save cannot preserve the shader's extended attributes.",
        ));
    }
    if len == -1 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Unsupported {
            return Err(error);
        }
    }
    Ok(())
}

fn conflict() -> io::Error {
    io::Error::other("The shader or its library folder changed on disk. Reopen it and try again.")
}

fn changed_entry(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        conflict()
    } else {
        error
    }
}

fn bounded_read(file: &File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn read_entry(
    root: &File,
    name: &OsStr,
    expected: Option<&Snapshot>,
    check: impl FnOnce(&File, &Metadata) -> io::Result<()>,
) -> io::Result<(File, Vec<u8>)> {
    let entry = fd_path(root).join(name);
    // Inspect a pinned entry without opening a device, FIFO or symlink for I/O.
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(&entry)
        .map_err(|e| {
            if expected.is_some() {
                changed_entry(e)
            } else {
                e
            }
        })?;
    let before = handle.metadata()?;
    if let Some(expected) = expected {
        if !same_inode(&before, &expected.file.metadata()?)
            || !before.is_file()
            || before.len() != expected.bytes.len() as u64
        {
            return Err(conflict());
        }
    } else {
        if !before.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The shader must be a regular file, not a symlink.",
            ));
        }
        if before.len() > MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The shader exceeds the 1 MiB source limit.",
            ));
        }
    }
    let file = File::open(fd_path(&handle))?;
    let bytes = bounded_read(&file)?;
    if bytes.len() as u64 != before.len()
        || expected.is_some_and(|snapshot| bytes != snapshot.bytes)
    {
        return Err(conflict());
    }
    check(&file, &before)?;
    if !same_observation(
        &before,
        &fs::symlink_metadata(&entry).map_err(changed_entry)?,
    ) {
        return Err(conflict());
    }
    Ok((file, bytes))
}

/// Read any bounded regular shader as a witness, including files whose contents
/// the editor cannot display. `source()` validates the text separately.
pub fn read(root: &Path, path: &Path) -> io::Result<Snapshot> {
    let name = direct_name(root, path)?.to_owned();
    // Follow a configured root symlink once, then operate on the open directory.
    let root = directory(root, 0)?;
    let (file, bytes) = read_entry(&root, &name, None, |_, _| Ok(()))?;
    let writable = check_root(&root).is_ok() && check_writable(&file, &file.metadata()?, 0).is_ok();
    Ok(Snapshot {
        root,
        name,
        file,
        bytes,
        writable,
    })
}

struct LockedRoot(File);

impl std::ops::Deref for LockedRoot {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for LockedRoot {
    fn drop(&mut self) {
        // Explicitly unlock before close: another thread may have forked
        // between opening and dropping this descriptor, but not exec'd yet.
        // SAFETY: this guard owns the open, locked file description.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn lock_root(root: &Path, path: &Path, expected: &Snapshot) -> io::Result<LockedRoot> {
    if direct_name(root, path)? != expected.name {
        return Err(conflict());
    }
    let root = directory(root, 0).map_err(changed_entry)?;
    if !same_inode(&root.metadata()?, &expected.root.metadata()?) {
        return Err(conflict());
    }
    check_root(&root)?;
    // SAFETY: root is an open directory descriptor.
    if unsafe { libc::flock(root.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(LockedRoot(root))
}

/// Stage, sync and atomically replace an unchanged shader. Return the witness
/// of our own staged inode so another Save cannot adopt intervening disk edits.
pub fn save(root: &Path, path: &Path, expected: &Snapshot, source: &str) -> io::Result<Snapshot> {
    validate_source(source.as_bytes())?;
    let locked = lock_root(root, path, expected)?;
    // A known conflict must not put any draft bytes into the watched folder,
    // even temporarily. Check again immediately before publishing.
    read_entry(&locked, &expected.name, Some(expected), |_, _| {
        verify_root(root, &locked)
    })?;
    let original = expected.file.metadata()?;
    check_writable(&expected.file, &original, 0)?;
    check_replace_metadata(&expected.file, &original)?;
    // Reuse the unlocked witness descriptor, not the flock-owning descriptor
    // (a dup would keep the lock past this call). Do all fallible work before rename.
    let witness_root = expected.root.try_clone()?;
    let mut staged = tempfile::NamedTempFile::new_in(fd_path(&locked))?;
    staged.write_all(source.as_bytes())?;
    let mode = original.mode() & 0o777;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    staged.as_file().sync_all()?;
    let staged_meta = staged.as_file().metadata()?;
    check_writable(staged.as_file(), &staged_meta, 0)?;
    check_replace_metadata(staged.as_file(), &staged_meta)?;
    if staged_meta.uid() != original.uid() || staged_meta.gid() != original.gid() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Save cannot preserve the shader's owner or group.",
        ));
    }
    let name = expected.name.clone();
    let bytes = source.as_bytes().to_vec();
    let target = fd_path(&locked).join(&name);
    read_entry(&locked, &name, Some(expected), |file, metadata| {
        check_writable(file, metadata, 0)?;
        check_replace_metadata(file, metadata)?;
        if metadata.mode() & 0o777 != mode
            || metadata.uid() != original.uid()
            || metadata.gid() != original.gid()
        {
            return Err(conflict());
        }
        verify_root(root, &locked)?;
        if !same_observation(
            &staged_meta,
            &fs::symlink_metadata(staged.path()).map_err(changed_entry)?,
        ) {
            return Err(conflict());
        }
        Ok(())
    })?;
    let file = staged.persist(target).map_err(|error| error.error)?;
    Ok(Snapshot {
        root: witness_root,
        name,
        file,
        bytes,
        writable: true,
    })
}

fn deleted_directory(root: &File) -> io::Result<File> {
    let path = fd_path(root).join(DELETED);
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    directory(&path, libc::O_NOFOLLOW)
}

fn collision_name(name: &OsStr, number: u32, limit: usize) -> OsString {
    let stem = Path::new(name).file_stem().unwrap().as_bytes();
    let suffix = format!(" ({number}).glsl");
    let mut len = stem.len().min(limit.saturating_sub(suffix.len()));
    if let Ok(text) = std::str::from_utf8(stem) {
        while !text.is_char_boundary(len) {
            len -= 1;
        }
    }
    let mut name = stem[..len].to_vec();
    name.extend_from_slice(suffix.as_bytes());
    OsString::from_vec(name)
}

/// Move an unchanged shader to its root's `.deleted` for manual recovery.
/// Try the original filename first, then a suffix before `.glsl` on collision.
pub fn move_to_deleted(root: &Path, path: &Path, expected: &Snapshot) -> io::Result<PathBuf> {
    let locked = lock_root(root, path, expected)?;
    let writable = |file: &File, metadata: &Metadata| check_writable(file, metadata, 0);
    read_entry(&locked, &expected.name, Some(expected), writable)?;
    verify_root(root, &locked)?;
    let deleted = deleted_directory(&locked)?;
    let deleted_path = fd_path(&deleted);
    // SAFETY: deleted is an open descriptor for the destination directory.
    let limit = unsafe { libc::fpathconf(deleted.as_raw_fd(), libc::_PC_NAME_MAX) };
    let limit = usize::try_from(limit)
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(255);
    let original = CString::new(expected.name.as_bytes())?;
    for number in 0..=1000 {
        let name = if number == 0 {
            expected.name.clone()
        } else {
            collision_name(&expected.name, number, limit)
        };
        if number != 0 {
            // Skip occupied suffixes before rereading the source. The syscall
            // handles races as well as any collision at the original name.
            match fs::symlink_metadata(deleted_path.join(&name)) {
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        let candidate = CString::new(name.as_bytes())?;
        read_entry(&locked, &expected.name, Some(expected), |file, metadata| {
            writable(file, metadata)?;
            verify_root(root, &locked)?;
            let deleted_meta = deleted.metadata()?;
            if !same_inode(
                &deleted_meta,
                &fs::symlink_metadata(fd_path(&locked).join(DELETED)).map_err(changed_entry)?,
            ) {
                return Err(conflict());
            }
            check_writable(&deleted, &deleted_meta, libc::X_OK)
        })?;
        // SAFETY: both live descriptors pin directories and both names are
        // single, NUL-terminated path components. Do not fall back to rename
        // on filesystems that do not support RENAME_NOREPLACE.
        if unsafe {
            libc::renameat2(
                locked.as_raw_fd(),
                original.as_ptr(),
                deleted.as_raw_fd(),
                candidate.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } == 0
        {
            return Ok(root.join(DELETED).join(name));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(changed_entry(error));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No free recovery filename after 1001 attempts.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn shader() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Shader.glsl");
        fs::write(&path, "original").unwrap();
        (root, path)
    }

    #[test]
    fn save_replaces_atomically_and_returns_the_new_witness() {
        let (root, path) = shader();
        let root = root.path();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let initial = read(root, &path).unwrap();
        let saved = save(root, &path, &initial, "edited").unwrap();
        assert_eq!(saved.source().unwrap(), "edited");
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        assert!(!same_inode(
            &initial.file.metadata().unwrap(),
            &saved.file.metadata().unwrap(),
        ));
        assert!(save(root, &path, &initial, "stale").is_err());
        save(root, &path, &saved, "edited again").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited again");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }

    #[test]
    fn opens_saves_and_moves_a_writable_uppercase_glsl_file() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let path = root.join("Example.GLSL");
        fs::write(&path, "original").unwrap();
        let initial = read(root, &path).unwrap();
        assert!(initial.writable());
        assert_eq!(initial.source().unwrap(), "original");
        let saved = save(root, &path, &initial, "edited").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited");
        let recovery = move_to_deleted(root, &path, &saved).unwrap();
        assert_eq!(recovery, root.join(".deleted/Example.GLSL"));
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(recovery).unwrap(), "edited");
    }

    #[test]
    fn releasing_the_guard_unlocks_even_if_a_spawn_inherited_the_descriptor() {
        let (root, path) = shader();
        let root = root.path();
        let snapshot = read(root, &path).unwrap();
        let locked = lock_root(root, &path, &snapshot).unwrap();
        let inherited = locked.try_clone().unwrap();
        assert_eq!(
            lock_root(root, &path, &snapshot).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(locked);
        let fresh = lock_root(root, &path, &snapshot).unwrap();
        drop(inherited);
        drop(fresh);
    }

    #[test]
    fn save_and_move_refuse_an_external_edit_or_even_a_same_bytes_replacement() {
        let (root, path) = shader();
        let root = root.path();
        let initial = read(root, &path).unwrap();
        fs::write(&path, "external").unwrap(); // Same length, same inode.
        assert!(save(root, &path, &initial, "our edit").is_err());
        assert!(move_to_deleted(root, &path, &initial).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);

        let reopened = read(root, &path).unwrap();
        let replacement = root.join("replacement");
        fs::write(&replacement, "external").unwrap();
        fs::rename(&replacement, &path).unwrap(); // Same bytes, different inode.
        assert!(save(root, &path, &reopened, "our edit").is_err());
        assert!(move_to_deleted(root, &path, &reopened).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);

        let latest = read(root, &path).unwrap();
        save(root, &path, &latest, "our edit").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "our edit");
    }

    #[test]
    fn a_move_skips_collisions_and_the_result_can_be_restored() {
        let (root, path) = shader();
        let root = root.path();
        let deleted = root.join(DELETED);
        fs::create_dir(&deleted).unwrap();
        fs::write(deleted.join("Shader.glsl"), "older version").unwrap();
        let dangling = deleted.join("Shader (1).glsl");
        symlink("../missing", &dangling).unwrap();
        let initial = read(root, &path).unwrap();
        let recovery = move_to_deleted(root, &path, &initial).unwrap();
        assert_eq!(recovery, deleted.join("Shader (2).glsl"));
        assert_eq!(
            fs::read_to_string(deleted.join("Shader.glsl")).unwrap(),
            "older version",
        );
        assert_eq!(fs::read_link(dangling).unwrap(), Path::new("../missing"));
        assert!(!path.exists());
        assert!(same_inode(
            &fs::metadata(&recovery).unwrap(),
            &initial.file.metadata().unwrap(),
        ));
        fs::rename(recovery, &path).unwrap();
        assert_eq!(read(root, &path).unwrap().source().unwrap(), "original");
    }

    #[test]
    fn rejects_shader_symlink_fifo_and_deleted_symlink_without_touching_targets() {
        let (root, path) = shader();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        fs::write(&target, "original").unwrap();
        let root = root.path();
        let initial = read(root, &path).unwrap();
        symlink(outside.path(), root.join(DELETED)).unwrap();
        assert!(move_to_deleted(root, &path, &initial).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        assert!(read(root, &path).is_err());
        assert!(save(root, &path, &initial, "edited").is_err());
        assert!(move_to_deleted(root, &path, &initial).is_err());
        assert_eq!(fs::read_link(&path).unwrap(), target);
        assert_eq!(fs::read_to_string(target).unwrap(), "original");

        fs::remove_file(&path).unwrap();
        let fifo = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: fifo is a NUL-terminated path in our temporary directory.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(read(root, &path).is_err());
    }

    #[test]
    fn configured_root_can_be_a_symlink_but_cannot_redirect_an_open_witness() {
        let (first, first_shader) = shader();
        let (second, second_shader) = shader();
        let temp = tempfile::tempdir().unwrap();
        let alias = temp.path().join("configured");
        let alias_shader = alias.join("Shader.glsl");
        symlink(first.path(), &alias).unwrap();
        let initial = read(&alias, &alias_shader).unwrap();
        let saved = save(&alias, &alias_shader, &initial, "first").unwrap();
        let pinned = lock_root(&alias, &alias_shader, &saved).unwrap();
        assert_eq!(
            save(&alias, &alias_shader, &saved, "blocked")
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock,
        );
        fs::remove_file(&alias).unwrap();
        symlink(second.path(), &alias).unwrap();
        assert_eq!(
            read_entry(&pinned, &saved.name, Some(&saved), |_, _| Ok(()))
                .unwrap()
                .1,
            b"first",
        );
        assert!(verify_root(&alias, &pinned).is_err());
        drop(pinned);
        assert!(save(&alias, &alias_shader, &saved, "wrong root").is_err());
        assert!(move_to_deleted(&alias, &alias_shader, &saved).is_err());
        assert_eq!(fs::read_to_string(&first_shader).unwrap(), "first");
        assert_eq!(fs::read_to_string(second_shader).unwrap(), "original");
        assert!(!first.path().join(DELETED).exists());
        assert!(!second.path().join(DELETED).exists());

        let new = read(&alias, &alias_shader).unwrap();
        let recovery = move_to_deleted(&alias, &alias_shader, &new).unwrap();
        assert_eq!(recovery, alias.join(".deleted/Shader.glsl"));
        assert_eq!(fs::read_to_string(recovery).unwrap(), "original");
    }

    #[test]
    fn bundled_directory_identity_blocks_mutation_through_an_alias() {
        let Some(bundled) = option_env!("PAPERTOY_EXAMPLE_DIR") else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let alias = temp.path().join("alias");
        symlink(bundled, &alias).unwrap();
        let shader = alias.join("Tidelines.glsl");
        let snapshot = read(&alias, &shader).unwrap();
        assert!(!snapshot.writable());
        let save_error = save(&alias, &shader, &snapshot, "new").unwrap_err();
        let move_error = move_to_deleted(&alias, &shader, &snapshot).unwrap_err();
        for error in [save_error, move_error] {
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("Bundled"));
        }
    }

    #[test]
    fn a_renamed_root_is_not_confused_with_a_replacement_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let relocated = temp.path().join("relocated");
        fs::create_dir(&root).unwrap();
        let shader = root.join("Shader.glsl");
        fs::write(&shader, "original").unwrap();
        let snapshot = read(&root, &shader).unwrap();
        let pinned = lock_root(&root, &shader, &snapshot).unwrap();
        fs::rename(&root, &relocated).unwrap();
        fs::create_dir(&root).unwrap();
        // Even a hardlink to the same inode is not the selected directory entry.
        fs::hard_link(relocated.join("Shader.glsl"), &shader).unwrap();
        assert!(verify_root(&root, &pinned).is_err());
        drop(pinned);
        assert!(save(&root, &shader, &snapshot, "new").is_err());
        assert!(move_to_deleted(&root, &shader, &snapshot).is_err());
        assert_eq!(fs::read_to_string(&shader).unwrap(), "original");
        assert!(!root.join(DELETED).exists());
        assert!(!relocated.join(DELETED).exists());
    }

    #[test]
    fn read_only_changes_are_checked_again_at_mutation() {
        let (root, path) = shader();
        let root = root.path();
        let snapshot = read(root, &path).unwrap();
        assert!(snapshot.writable());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(snapshot.writable()); // Cached from when the editor opened.
        assert!(!read(root, &path).unwrap().writable());
        assert_eq!(
            save(root, &path, &snapshot, "new").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied,
        );
        assert_eq!(
            move_to_deleted(root, &path, &snapshot).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied,
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(root, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!read(root, &path).unwrap().writable());
        assert!(save(root, &path, &snapshot, "new").is_err());
        assert!(move_to_deleted(root, &path, &snapshot).is_err());
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        save(root, &path, &snapshot, "new").unwrap();
    }

    #[test]
    fn save_refuses_to_strip_hardlinks_or_extended_attributes() {
        let (root, path) = shader();
        let root = root.path();
        let snapshot = read(root, &path).unwrap();
        let peer = root.join("other");
        fs::hard_link(&path, &peer).unwrap();
        assert_eq!(
            save(root, &path, &snapshot, "new").unwrap_err().kind(),
            io::ErrorKind::Unsupported,
        );
        let restored = move_to_deleted(root, &path, &snapshot).unwrap();
        assert!(same_inode(
            &fs::metadata(&restored).unwrap(),
            &fs::metadata(&peer).unwrap(),
        ));
        fs::rename(restored, &path).unwrap();
        fs::remove_file(peer).unwrap();
        // SAFETY: fd is live, the attribute name is NUL-terminated, and b"x"
        // supplies exactly one byte.
        let result = unsafe {
            libc::fsetxattr(
                snapshot.file.as_raw_fd(),
                c"user.papertoy-test".as_ptr(),
                b"x".as_ptr().cast(),
                1,
                0,
            )
        };
        if result == -1 && io::Error::last_os_error().kind() == io::ErrorKind::Unsupported {
            eprintln!("Skipping xattr assertion on a filesystem without extended attributes.");
            return;
        }
        assert_eq!(result, 0, "{}", io::Error::last_os_error());
        assert_eq!(
            save(root, &path, &snapshot, "new").unwrap_err().kind(),
            io::ErrorKind::Unsupported,
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        let restored = move_to_deleted(root, &path, &snapshot).unwrap();
        assert_eq!(fs::read_to_string(restored).unwrap(), "original");
        // SAFETY: size query against the still-open moved inode.
        assert_eq!(
            unsafe {
                libc::fgetxattr(
                    snapshot.file.as_raw_fd(),
                    c"user.papertoy-test".as_ptr(),
                    std::ptr::null_mut(),
                    0,
                )
            },
            1,
        );
    }

    #[test]
    fn enforces_source_bounds_and_direct_child_scope() {
        let (root, path) = shader();
        let root = root.path();
        let stale = read(root, &path).unwrap();
        fs::write(&path, [0xff]).unwrap();
        let readback = read(root, &path).unwrap();
        assert!(readback.source().is_err());
        let recovery = move_to_deleted(root, &path, &readback).unwrap();
        assert_eq!(fs::read(recovery).unwrap(), [0xff]);

        fs::write(&path, vec![b'x'; MAX + 1]).unwrap();
        assert!(read(root, &path).is_err());
        assert!(save(root, &path, &stale, "unrelated").is_err());
        assert_eq!(fs::metadata(&path).unwrap().len(), (MAX + 1) as u64);
        fs::write(&path, vec![b'x'; MAX]).unwrap();
        let at_limit = read(root, &path).unwrap();
        assert_eq!(at_limit.source().unwrap().len(), MAX);
        assert!(save(root, &path, &at_limit, "").is_err());
        assert!(save(root, &path, &at_limit, "a\0b").is_err());
        assert!(save(root, &path, &at_limit, &"x".repeat(MAX + 1)).is_err());

        let sibling = root.join("../Shader.glsl");
        assert_eq!(
            read(root, &sibling).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let nested = root.join("child/Shader.glsl");
        assert_eq!(
            read(root, &nested).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX as u64);
    }

    #[test]
    fn suffixing_a_long_utf8_name_keeps_the_extension_and_a_valid_name() {
        let (root, sample) = shader();
        let root = root.path();
        let path = root.join(format!("{}a.glsl", "é".repeat(124)));
        fs::rename(sample, &path).unwrap();
        let initial = read(root, &path).unwrap();
        let first = move_to_deleted(root, &path, &initial).unwrap();
        fs::copy(&first, &path).unwrap();
        let duplicate = read(root, &path).unwrap();
        let second = move_to_deleted(root, &path, &duplicate).unwrap();
        let filename = second.file_name().unwrap().to_str().unwrap();
        assert!(filename.len() <= 255);
        assert!(filename.ends_with(" (1).glsl"));
        assert_eq!(fs::read(second).unwrap(), b"original");
    }
}
