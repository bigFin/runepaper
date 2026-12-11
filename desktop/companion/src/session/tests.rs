use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;

#[test]
fn same_display_forwards_without_stealing_and_sessions_are_independent() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    for d in [&a, &b] {
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).unwrap()
    }
    let display = OsStr::new("wayland-1");
    let primary = claim(a.path(), display, true).unwrap().unwrap();
    // No listener thread exists yet: a duplicate login must not send an activation.
    assert!(claim(a.path(), display, false).unwrap().is_none());
    let other_display = claim(a.path(), OsStr::new("wayland-2"), true)
        .unwrap()
        .unwrap();
    let other_runtime = claim(b.path(), display, true).unwrap().unwrap();
    let (tx, rx) = mpsc::channel();
    // Bound the server to one forwarded request in the test; production serves until process exit.
    let listener = primary.listener.try_clone().unwrap();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut token = Vec::new();
        s.read_to_end(&mut token).unwrap();
        tx.send(()).unwrap();
        s.write_all(&[1]).unwrap();
    });
    assert!(
        claim(a.path(), a.path().join(display).as_os_str(), true)
            .unwrap()
            .is_none()
    );
    rx.recv_timeout(TIMEOUT).unwrap();
    server.join().unwrap();
    drop((other_runtime, other_display, primary));
    assert!(claim(a.path(), display, true).unwrap().is_some());
}
#[test]
fn rejects_runtime_exposed_to_other_users() {
    let d = tempfile::tempdir().unwrap();
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(claim(d.path(), OsStr::new("wayland-0"), true).is_err());
    assert!(is_active(d.path(), OsStr::new("wayland-0")).is_err());
}

#[test]
fn is_active_tracks_controller_lifetime_without_creating_files_or_waking_socket() {
    let runtime = tempfile::tempdir().unwrap();
    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let display = OsStr::new("wayland-1");
    let other = OsStr::new("wayland-2");

    // Absent lock returns false without creating any file.
    assert!(!is_active(runtime.path(), display).unwrap());
    assert_eq!(fs::read_dir(runtime.path()).unwrap().count(), 0);

    let primary = claim(runtime.path(), display, true).unwrap().unwrap();
    assert!(is_active(runtime.path(), display).unwrap());
    assert!(is_active(runtime.path(), runtime.path().join(display).as_os_str()).unwrap());
    assert!(!is_active(runtime.path(), other).unwrap());

    // Probing must not connect to the activation socket.
    primary.listener.set_nonblocking(true).unwrap();
    assert_eq!(
        primary.listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    // Dropping the controller releases the OFD lock immediately even though the .lock file remains.
    drop(primary);
    assert!(!is_active(runtime.path(), display).unwrap());
}

#[test]
fn rejects_fifo_runtime_and_nonregular_lock_without_blocking() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let root = tempfile::tempdir().unwrap();
    let fifo_runtime = root.path().join("fifo-runtime");
    let c_fifo_runtime = CString::new(fifo_runtime.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo_runtime.as_ptr(), 0o600) }, 0);
    assert!(claim(&fifo_runtime, OsStr::new("wayland-1"), true).is_err());
    assert!(is_active(&fifo_runtime, OsStr::new("wayland-1")).is_err());

    let runtime = root.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let display = OsStr::new("wayland-1");
    let (_fd, _dir, stem) = runtime_stem(&runtime, display).unwrap();
    let lock_fifo = runtime.join(format!("{stem}.lock"));
    let c_lock_fifo = CString::new(lock_fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_lock_fifo.as_ptr(), 0o600) }, 0);
    assert!(claim(&runtime, display, true).is_err());
    assert!(is_active(&runtime, display).is_err());
}
