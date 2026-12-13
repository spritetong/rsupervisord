// Copyright (c) 2026 Sprite Tong <spritetong@gmail.com>
// https://github.com/spritetong/rsupervisord
//
// Licensed under the Mozilla Public License 2.0.
// SPDX-License-Identifier: MPL-2.0

pub mod traits;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

pub use traits::{
    AsyncStream, PlatformBackend, PlatformIpcListener, PlatformProcessGuard, PlatformService,
    ProcessMetrics, ProcessTransportConfig, abs_path, norm_path,
};

/// Returns the native platform backend singleton.
pub fn native_platform() -> &'static dyn PlatformBackend {
    #[cfg(unix)]
    {
        &unix::UnixPlatformBackend
    }
    #[cfg(windows)]
    {
        &windows::WindowsPlatformBackend
    }
}

/// Best-effort alignment of the process working directory with the directory
/// containing the running executable.
///
/// Service managers do not start the daemon from the directory an operator
/// would expect: the Windows SCM uses `C:\Windows\System32`, and systemd system
/// units use `/`. Any **relative** path resolved before that is corrected —
/// most importantly a relative `-c/--config`, but also the CWD-based default
/// config search and relative paths in Python-compat (`path_translation: false`)
/// configs — would be anchored to the wrong directory. Call this as early as
/// possible in `main()` (before config path resolution) so the outcome is
/// independent of the CWD the service manager happens to pass in.
///
/// Foreground runs are unaffected: this is only invoked for `--service`, where
/// the launcher's CWD carries no user intent. Idempotent and infallible: if the
/// directory cannot be changed the CWD is left untouched and no error is
/// reported (the Windows service entry point repeats the call).
pub fn align_cwd_with_exe_dir() {
    let dir = crate::config::paths::exe_path()
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
                .filter(|p| !p.as_os_str().is_empty())
        });
    if let Some(dir) = dir {
        let _ = std::env::set_current_dir(dir);
    }
}

/// Asynchronously waits for an OS termination signal (Ctrl+C on Windows, SIGTERM or SIGINT on Unix).
pub async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!("Failed to register SIGTERM handler: {}", e);
                None
            }
        };
        let mut sigint = match signal(SignalKind::interrupt()) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!("Failed to register SIGINT handler: {}", e);
                None
            }
        };

        tokio::select! {
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                tracing::info!("Received SIGTERM, initiating graceful shutdown");
            }
            _ = async {
                if let Some(ref mut s) = sigint {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                tracing::info!("Received SIGINT (Ctrl+C), initiating graceful shutdown");
            }
        }
    }
    #[cfg(windows)]
    {
        windows::wait_for_windows_shutdown_signal().await;
    }
}

/// Creates a platform reload signal stream (SIGHUP on Unix).
#[cfg(unix)]
pub fn reload_signal_stream() -> Option<tokio::signal::unix::Signal> {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::error!("Failed to register SIGHUP reload signal: {}", e);
            None
        }
    }
}
