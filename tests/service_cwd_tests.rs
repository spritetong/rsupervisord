// Copyright (c) 2026 Sprite Tong <spritetong@gmail.com>
// https://github.com/rsupervisord/rsupervisord
//
// Licensed under the Mozilla Public License 2.0.
// SPDX-License-Identifier: MPL-2.0

//! Working-directory alignment used by the `--service` startup path.
//!
//! Kept in its own test binary: `align_cwd_with_exe_dir` mutates the
//! process-wide working directory, so it must not race with tests in other
//! files that resolve relative paths against the CWD. Tests in this file are
//! additionally serialized through [`cwd_lock`].

fn cwd_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn test_align_cwd_with_exe_dir_switches_to_binary_dir() {
    let _guard = cwd_lock();
    let original = std::env::current_dir().expect("read original cwd");
    let temp = tempfile::tempdir().expect("create tempdir");

    std::env::set_current_dir(temp.path()).expect("chdir to tempdir");
    assert_eq!(
        std::env::current_dir().unwrap(),
        temp.path(),
        "precondition: cwd is the tempdir"
    );

    rsupervisord::platform::align_cwd_with_exe_dir();

    let aligned = std::env::current_dir().expect("read aligned cwd");
    let exe_dir = std::env::current_exe()
        .expect("current_exe")
        .parent()
        .expect("exe parent")
        .to_path_buf();

    // Restore before asserting so a failure cannot leak the changed CWD.
    let _ = std::env::set_current_dir(&original);

    assert_eq!(
        aligned, exe_dir,
        "cwd must be realigned to the directory containing the executable"
    );
}

/// Regression guard for the service launch path (Windows SCM uses
/// `C:\Windows\System32`, systemd system units use `/`): a relative `-c` must
/// resolve against the executable directory once the CWD has been aligned,
/// instead of against the inherited service-manager CWD.
#[test]
fn test_relative_config_path_resolves_against_exe_dir_after_alignment() {
    use std::path::Path;

    let _guard = cwd_lock();
    let original = std::env::current_dir().expect("read original cwd");
    let temp = tempfile::tempdir().expect("create tempdir");
    std::env::set_current_dir(temp.path()).expect("chdir to tempdir");

    rsupervisord::platform::align_cwd_with_exe_dir();
    let resolved = rsupervisord::config::paths::resolve_config_path(
        "supervisord",
        Some(Path::new("relative.yaml")),
    )
    .expect("resolve config path");
    let _ = std::env::set_current_dir(&original);

    let exe_dir = std::env::current_exe()
        .expect("current_exe")
        .parent()
        .expect("exe parent")
        .to_path_buf();

    assert_eq!(
        resolved,
        rsupervisord::platform::norm_path(&exe_dir.join("relative.yaml")),
        "relative -c must be anchored to the executable directory"
    );
    assert!(
        !resolved.starts_with(temp.path()),
        "relative -c must not stay anchored to the inherited cwd"
    );
}

/// Foreground runs must keep resolving a relative `-c` against the caller's
/// CWD: alignment is only applied on the `--service` path.
#[test]
fn test_foreground_relative_config_path_stays_anchored_to_cwd() {
    use std::path::Path;

    let _guard = cwd_lock();
    let original = std::env::current_dir().expect("read original cwd");
    let temp = tempfile::tempdir().expect("create tempdir");
    std::env::set_current_dir(temp.path()).expect("chdir to tempdir");

    // No alignment call: mirrors the foreground path in `main()`.
    let resolved = rsupervisord::config::paths::resolve_config_path(
        "supervisord",
        Some(Path::new("relative.yaml")),
    )
    .expect("resolve config path");
    let cwd_now = std::env::current_dir().expect("read cwd");
    let _ = std::env::set_current_dir(&original);

    assert_eq!(
        resolved,
        rsupervisord::platform::norm_path(&cwd_now.join("relative.yaml")),
        "foreground runs must keep the shell's cwd as the anchor"
    );
}
