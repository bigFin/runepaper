// SPDX-License-Identifier: GPL-3.0-only
//! Immutable Linux bundle snapshots. Provenance is never opened.
use crate::{BundleRef, MAX_BUNDLE_BYTES};
use std::{
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("invalid bundle snapshot: {0}")]
    Invalid(&'static str),
    #[error("bundle snapshot I/O failed: {0}")]
    Io(#[from] io::Error),
}

fn pinned(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
fn directory(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}
fn bundles(profile_dir: &Path, create: bool) -> Result<File, SnapshotError> {
    let root = directory(profile_dir)?;
    let path = pinned(&root).join("bundles");
    if create {
        match DirBuilder::new().mode(0o700).create(&path) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => root.sync_all()?,
        }
    }
    let dir = directory(&path)?;
    let meta = dir.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if meta.mode() & 0o7777 != 0o700 || meta.uid() != unsafe { libc::geteuid() } {
        return Err(SnapshotError::Invalid(
            "expected a private, owned 0700 bundles directory",
        ));
    }
    Ok(dir)
}
fn path(dir: &File, expected: &BundleRef) -> PathBuf {
    pinned(dir).join(format!("{}.ptbundle", expected.blake3))
}

pub fn install_bundle(profile_dir: &Path, bytes: &[u8]) -> Result<BundleRef, SnapshotError> {
    if !(1..=MAX_BUNDLE_BYTES).contains(&(bytes.len() as u64)) {
        return Err(SnapshotError::Invalid(
            "bundle size must be between 1 byte and 80 MiB",
        ));
    }
    let expected = BundleRef {
        blake3: blake3::hash(bytes).to_hex().to_string(),
        bytes: bytes.len() as u64,
    };
    let dir = bundles(profile_dir, true)?;
    let target = path(&dir, &expected);
    if fs::symlink_metadata(&target).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        let mut stage = NamedTempFile::with_prefix_in(".bundle-", pinned(&dir))?;
        stage
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        stage.write_all(bytes)?;
        #[cfg(feature = "test-hooks")]
        crate::test_hooks::run_before_replace(&std::path::absolute(profile_dir)?.join("bundles"))?;
        stage.as_file().sync_all()?;
        // Never replace a corrupt entry or a concurrent installer's winner.
        match stage.persist_noclobber(&target) {
            Ok(published) => {
                // The hard-link fallback can leave the staging name behind.
                // Do not report success for an inode that restore would reject.
                check_metadata(&published, &expected)?;
                dir.sync_all()?;
                return Ok(expected);
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.error.into()),
        }
    }
    read_verified(&dir, &expected)?;
    dir.sync_all()?;
    Ok(expected)
}

fn check_metadata(file: &File, expected: &BundleRef) -> Result<(), SnapshotError> {
    let meta = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_file()
        || meta.mode() & 0o7777 != 0o600
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
    {
        return Err(SnapshotError::Invalid(
            "expected a private, owned 0600 regular file, not a link",
        ));
    }
    if meta.len() != expected.bytes {
        return Err(SnapshotError::Invalid("byte length mismatch"));
    }
    Ok(())
}

fn read_verified(dir: &File, expected: &BundleRef) -> Result<Vec<u8>, SnapshotError> {
    // Inspect the inode before opening it for data (never open devices or FIFOs).
    let pin = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path(dir, expected))?;
    check_metadata(&pin, expected)?;
    let mut bytes = Vec::with_capacity(expected.bytes as usize);
    File::open(pinned(&pin))?
        .take(expected.bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != expected.bytes
        || blake3::hash(&bytes).to_hex().as_str() != expected.blake3
    {
        return Err(SnapshotError::Invalid(
            "BLAKE3 digest or byte length mismatch",
        ));
    }
    Ok(bytes)
}

pub fn load_bundle(profile_dir: &Path, expected: &BundleRef) -> Result<Vec<u8>, SnapshotError> {
    expected.validate().map_err(SnapshotError::Invalid)?;
    read_verified(&bundles(profile_dir, false)?, expected)
}
pub fn verify_bundle(profile_dir: &Path, expected: &BundleRef) -> Result<(), SnapshotError> {
    load_bundle(profile_dir, expected).map(drop)
}
