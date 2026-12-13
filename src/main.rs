// Copyright (c) 2026 Sprite Tong <spritetong@gmail.com>
// https://github.com/spritetong/rsupervisord
//
// Licensed under the Mozilla Public License 2.0.
// SPDX-License-Identifier: MPL-2.0

use clap::Parser;
use mimalloc::MiMalloc;
use rsupervisord::daemon::{load_config, set_daemon_args};
use rsupervisord::{DaemonArgs, build_tokio_runtime, run_daemon};

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

fn main() -> anyhow::Result<()> {
    // Capture exe_path from argv[0] before any CLI argument parsing.
    let exe = rsupervisord::config::paths::exe_path();

    let mut args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--no-color") {
        rsupervisord::logging::set_no_color(true);
    }

    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or_default();

    if stem.to_ascii_lowercase().ends_with("ctl") {
        // Binary renamed/symlinked as *ctl: dispatch to the shared CLI entry.
        return rsupervisord::cli::run();
    }

    if args.len() > 1 && args[1] == "ctl" {
        // "supervisord ctl ..." is an alias of supervisorctl; strip the token
        // and render usage/help as "<bin> ctl".
        let bin_name = format!(
            "{} ctl",
            exe.file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| "supervisord".to_string())
        );
        args.remove(1);
        return rsupervisord::cli::run_from(args, Some(&bin_name));
    }

    let daemon_args = DaemonArgs::parse_from(args);
    set_daemon_args(&daemon_args);

    if daemon_args.no_color {
        rsupervisord::logging::set_no_color(true);
    }

    // Service lifecycle: `supervisord service <install|uninstall|start|stop|restart>`
    if let Some(rsupervisord::daemon::DaemonAction::Service { op }) = &daemon_args.action {
        return rsupervisord::service::run_service_op(*op, daemon_args.config.as_deref());
    }

    // Service managers start the daemon from an arbitrary CWD (the Windows SCM
    // uses C:\Windows\System32, systemd system units use "/"), so align it with
    // the binary *before* resolving the config path: otherwise a relative
    // `-c config.yaml` (and the CWD-based default config search) is anchored to
    // the service manager's directory rather than to the install directory.
    // `service install` returns above, so an interactive install still resolves
    // `-c` against the shell's CWD and stores an absolute path.
    if daemon_args.service {
        rsupervisord::platform::align_cwd_with_exe_dir();
    }

    let cmd_name = rsupervisord::config::paths::get_cmd_name();
    let config_path =
        rsupervisord::config::paths::resolve_config_path(&cmd_name, daemon_args.config.as_deref())?;

    // System service invocation via --service (e.g. Windows SCM dispatcher)
    if daemon_args.service {
        return rsupervisord::service::run_service(daemon_args, config_path, cmd_name);
    }

    let config = load_config(&config_path, Some(&daemon_args)).ok();

    if let Some(ref c) = config {
        if c.is_daemon_no_color() {
            rsupervisord::logging::set_no_color(true);
        }
        let main_log_rotator = c.logging.build_main_rotator();
        let _ = rsupervisord::daemon::init_tracing(c, main_log_rotator);
    }

    let worker_threads = config
        .as_ref()
        .and_then(|c| c.worker_threads)
        .or(daemon_args.worker_threads)
        .map(|w| w as u32);

    let rt = build_tokio_runtime(worker_threads)?;
    rt.block_on(run_daemon(daemon_args, config_path, None))
}
