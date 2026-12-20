//! Binary entry — process lifecycle, CLI, and handover to the X backend.
//!
//! # Invariants
//!
//! `--check-config` never starts the backend: it loads the TOML, dumps
//! diagnostics, prints a summary, and exits 0/1. Signal handlers are installed
//! after `detach_from_terminal` and before the X connection is opened, so
//! `SIGTERM`/`SIGINT`/`SIGQUIT`/`SIGCONT`/`SIGPIPE` disposition is defined for
//! the whole session. `SIGCHLD` is set to auto-reaping at the same moment,
//! which is what keeps autostarted clients from becoming zombies — and which
//! also means nothing in this process may wait on a child, so the image
//! decoders' external fallback reads its converter's output instead of asking
//! for a status. If any of those installs is refused, `uninstalled_report` says
//! which guarantee was lost rather than leaving the process to imply it has
//! all of them.
//! The original argv is captured verbatim (minus `argv[0]`) because `restart`
//! re-execs with exactly those arguments, so a `--config` override can never be
//! silently downgraded to the XDG default.
mod backend;
mod config;
pub mod core;
mod fault;
mod log;
mod types;
mod userconfig;
mod work;

use std::process;

// Keep --version stable for scripts. The stamp is supplied by the build,
// never inferred from the caller's current directory or environment.
fn build_revision(stamp: Option<&str>) -> &str {
    stamp
        .filter(|value| {
            let hash = value.strip_suffix("-dirty").unwrap_or(value);
            matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .unwrap_or("unknown")
}

fn print_build_info() {
    println!("maverick {}", env!("CARGO_PKG_VERSION"));
    println!(
        "revision={}",
        build_revision(option_env!("MAVERICK_BUILD_REVISION"))
    );
    println!("target={}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let features = [
        ("work-accounting", cfg!(feature = "work-accounting")),
        ("input-trace", cfg!(feature = "input-trace")),
        ("window-trace", cfg!(feature = "window-trace")),
        ("fault-injection", cfg!(feature = "fault-injection")),
    ];
    let enabled: Vec<_> = features
        .into_iter()
        .filter_map(|(name, on)| on.then_some(name))
        .collect();
    println!(
        "features={}",
        if enabled.is_empty() {
            "none".into()
        } else {
            enabled.join(",")
        }
    );
}

fn install_signals() {
    let mut dispositions = maverick_sys::Signal::new().ignore(libc::SIGPIPE);
    for &sig in STOP_SIGNALS {
        dispositions = dispositions.on_sigterm(sig);
    }
    let uninstalled = dispositions.on_sigcont(libc::SIGCONT).install();
    // A disposition that did not install is a window manager that is missing
    // one of the guarantees it is about to depend on, so say which one rather
    // than that "a handler" is missing: they are not interchangeable, and the
    // user who reads this line needs to know whether the window manager can be
    // stopped or whether its clients will be left as zombies. See
    // `uninstalled_report`.
    if let Some(report) = uninstalled_report(&uninstalled) {
        log::warn!("{report}");
    }
}

fn main() {
    let launch_args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(command @ ("reload" | "restart")) = launch_args.first().map(String::as_str) {
        if launch_args.len() != 1 {
            eprintln!("usage: maverick {command}");
            process::exit(2);
        }
        if let Err(err) = backend::x11::request_lifecycle(command) {
            eprintln!("maverick {command}: {err}");
            process::exit(1);
        }
        return;
    }
    if launch_args.first().is_some_and(|arg| arg == "--build-info") {
        if launch_args.len() != 1 {
            eprintln!("usage: maverick --build-info");
            process::exit(2);
        }
        print_build_info();
        return;
    }
    let startup = backend::x11::Startup::detect();
    if startup == backend::x11::Startup::Restart {
        fault::inject(fault::FaultPoint::AfterX11Release);
    }
    log::init();

    // Parse args in any order. Unknown arguments abort before any state is
    // created, so a typo cannot leave a half-initialised session behind.
    // Logging flags, applied after `log::init` (which reads the environment)
    // and before anything is created, so a debug session's very first line is
    // already at the level that was asked for.
    let mut debug = false;
    let mut log_level: Option<String> = None;
    let mut replace = false;
    let mut show_help = false;
    let mut show_version = false;
    let mut config_path: Option<String> = None;
    // `--check-config` with an optional path argument. `Some(Some(p))` means the
    // flag was given with an explicit path; `Some(None)` means the flag was
    // given bare (use the configured/default path); `None` means the flag was
    // not passed at all.
    let mut check_config: Option<Option<String>> = None;
    let mut bad_arg: Option<String> = None;

    let mut args = launch_args.iter().cloned().peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "-v" | "--version" => show_version = true,
            "-h" | "--help" => show_help = true,
            "--replace" | "-r" => replace = true,
            "--config" => {
                if let Some(p) = args.next() {
                    config_path = Some(p)
                } else {
                    bad_arg = Some("--config requires a value".into());
                    break;
                }
            }
            "--check-config" => {
                // Optional path: consume the next token only if it is not a
                // flag. Both `--flag` and `-f` count as flags, otherwise
                // `--check-config -v` would validate a file named `-v`.
                let path = match args.peek() {
                    Some(next) if !next.starts_with('-') => args.next(),
                    _ => None,
                };
                check_config = Some(path);
            }
            "--debug" => debug = true,
            "--log-level" => {
                if let Some(l) = args.next() {
                    if log::is_known_level(&l) {
                        log_level = Some(l)
                    } else {
                        bad_arg = Some(format!(
                            "--log-level '{l}' is not a level (off|error|warn|info|debug|trace)"
                        ));
                        break;
                    }
                } else {
                    bad_arg = Some("--log-level requires a value".into());
                    break;
                }
            }
            unknown => {
                bad_arg = Some(format!("unknown argument: {unknown}"));
                break;
            }
        }
    }

    if let Some(msg) = bad_arg {
        eprintln!("maverick: {msg}");
        process::exit(1);
    }

    // Applied here, after the environment was read and validated but before the
    // first log line: a session started with `--debug` must not lose its first
    // few lines to the level it was asked to raise. `--log-level` wins over
    // `--debug` so the two do not have to be ordered relative to each other.
    if debug {
        log::set_level("debug");
    }
    if let Some(level) = &log_level {
        log::set_level(level);
    }

    // `--check-config` exits 0 when the file parses with no warnings and no
    // errors, 1 otherwise. Config is never fatal at runtime, but a CI or lint
    // gate still needs a non-zero status to act on it.
    if let Some(check) = check_config {
        let path: std::path::PathBuf = match check {
            Some(p) => std::path::PathBuf::from(p),
            None => config_path
                .clone()
                .map(std::path::PathBuf::from)
                .or_else(crate::userconfig::config_path)
                .unwrap_or_else(|| {
                    eprintln!("maverick: --check-config: no config file found");
                    process::exit(1);
                }),
        };
        let (cfg, diag) = crate::userconfig::load_from_path(&path);
        crate::userconfig::dump_diagnostics(&path, &diag);
        println!(
            "maverick: config check {}: {} warning(s), {} error(s), {} keybind(s)",
            path.display(),
            diag.warnings.len(),
            diag.errors.len(),
            cfg.keybinds.len()
        );
        if diag.is_clean() {
            println!("maverick: config OK");
            process::exit(0);
        } else {
            process::exit(1);
        }
    }

    if show_version {
        println!("maverick {}", env!("CARGO_PKG_VERSION"));
        process::exit(0);
    }
    if show_help {
        println!("Usage: maverick [--replace] [--debug] [--log-level <level>] [--config <path>] [--check-config [path]] [-v] [-h]");
        println!("       maverick reload | restart");
        println!("  reload               Request config reload on the current X display");
        println!("  restart              Request restart with the current layout and arguments");
        println!("  --replace            Replace an already-running WM (adopts your windows)");
        println!("  --debug              Log at debug level (same as MAVERICK_LOG=debug)");
        println!("  --log-level <level>  off|error|warn|info|debug|trace (overrides --debug)");
        println!("  --config <path>      Load the config TOML from <path> instead of");
        println!("                        $XDG_CONFIG_HOME/maverick/config.toml");
        println!("  --check-config [path] Validate the config TOML and exit (0 = clean,");
        println!("                        1 = warnings/errors). Starts no WM.");
        println!("      --build-info     Print version, source revision, target and features");
        println!("  -v, --version        Print version and exit");
        println!("  -h, --help           Show this help");
        println!();
        println!("Configuration: a config.toml is read from $XDG_CONFIG_HOME/maverick/");
        println!("(or the path given to --config). When no file exists, compiled-in");
        println!("defaults are used. Start from .xinitrc: exec maverick");
        process::exit(0);
    }

    log::info!("maverick v{} starting", env!("CARGO_PKG_VERSION"));
    maverick_sys::detach_from_terminal();
    install_signals();

    let cfg = config::load_config(config_path.as_deref().map(std::path::Path::new));
    log::info!(
        "config: {} tags, {} keybinds, {} rules, {} autostart, {} managed",
        cfg.tag_names.len(),
        cfg.keybinds.len(),
        cfg.rules.len(),
        cfg.autostart.len(),
        cfg.managed.len(),
    );

    match backend::x11::WindowManager::new(
        cfg,
        replace,
        config_path.clone().map(std::path::PathBuf::from),
        launch_args,
        startup,
    ) {
        Ok(mut manager) => {
            // `running` starts out `false` (State::new), so the loop would
            // otherwise exit before servicing a single X11 event.
            manager.engine.state.running = true;
            match manager.run() {
                Ok(()) => {
                    // A loop that returns with `running` still set means the X
                    // connection died. That is the reason for the shutdown, not
                    // a reason to skip one: the X half is the only part that
                    // needs a server, and the record of this session has to be
                    // corrected whether or not one is left to talk to.
                    let why = if manager.engine.state.running {
                        log::warn!("maverick: X server disconnected — exiting");
                        backend::x11::ShutdownReason::XConnectionLost
                    } else {
                        log::info!("maverick exiting cleanly");
                        backend::x11::ShutdownReason::Clean
                    };
                    if let Err(e) = manager.shutdown(why) {
                        log::warn!("shutdown error: {e}");
                    }
                }
                Err(e) => {
                    log::error!("fatal error in event loop: {e}");
                    let _ = manager.cleanup();
                    process::exit(1);
                }
            }
        }
        Err(e) => {
            eprintln!("maverick: failed to initialise: {e}");
            process::exit(1);
        }
    }
}

// Detaching and signal setup live in `maverick-sys`, the only place in the
// project that touches libc FFI. See `detach_from_terminal` and `Signal` there.

/// Every signal that must mean "shut down cleanly", not merely "stop existing".
///
/// The set is a named fact rather than a chain threaded through `main` so that
/// a test can pin it: a signal that reaches this list acquires a handler, and a
/// signal missing from it is left on its inherited default, which for every
/// signal here means the process dies without running `cleanup()`. All of them
/// share one route — [`maverick_sys::Signal::on_sigterm`] records the quit flag,
/// and the event loop turns that flag into the same `begin_shutdown` that
/// `Mod4+Shift+Q` uses. The list is a superset of
/// "the signals a user might reasonably type", and that is the point: a signal
/// nobody registered is a signal whose cleanup silently does not happen.
///
/// * `SIGTERM` — the ordinary stop, and the one every other entry is a
///   variation of.
/// * `SIGINT` — a non-interactive shell sets `SIGINT` to `SIG_IGN` in any job
///   it starts with `&`, and an ignored disposition survives `exec`, so
///   without a handler of our own a backgrounded Maverick could not be stopped
///   with `Ctrl-C` at all, one that was stopped ran none of its cleanup, and
///   every autostarted client inherited a `SIGINT` it can never act on.
/// * `SIGQUIT` — the same hole and the next key a user reaches for (`Ctrl-\`),
///   so leaving it out made the entry above half a fix.
/// * `SIGHUP` — the terminal going away, which for a `startx` launch is the
///   session ending. A display-manager launch is not sent `SIGHUP`, so the only
///   source of one is a terminal that went away, and that is precisely a
///   shutdown. Unhandled it kept the default terminate action, which skips cleanup.
const STOP_SIGNALS: &[libc::c_int] = &[libc::SIGTERM, libc::SIGINT, libc::SIGQUIT, libc::SIGHUP];

/// Describe the signal dispositions that did not install, naming the guarantee
/// each one is holding up.
///
/// `Signal::install` reports the signals whose `sigaction` was refused and
/// nothing else — it cannot know what the caller was going to depend on. The
/// consequences are not interchangeable, and a report that lumps them together
/// is worse than no report: a window manager that ignored `SIGPIPE` did not
/// become unkillable, and a reader told otherwise learns to distrust the next
/// one. So the classification lives here, with the window manager's own
/// lifecycle, rather than in the FFI crate.
///
/// `None` means every disposition installed, which is the only state in which
/// this process may claim a signal-controlled lifecycle at all. Partial
/// installation is not rolled back — there is nothing to roll back to, since
/// the inherited dispositions were never read — so the claim is narrowed to
/// what did install, and the gap is reported rather than described away.
fn uninstalled_report(uninstalled: &[libc::c_int]) -> Option<String> {
    if uninstalled.is_empty() {
        return None;
    }

    // What each disposition is holding up, if it fails to install. A missed
    // stop signal skips cleanup. A missed `SIGCHLD`
    // turns every autostarted client into a zombie for the life of the process,
    // because nothing in the window manager waits. A signal nobody configured —
    // refused as an invalid number, say — has no consequence this crate can
    // name, and must not be reported as if it had one.
    let consequence = |sig: libc::c_int| -> Option<&'static str> {
        Some(match sig {
            libc::SIGHUP | libc::SIGTERM | libc::SIGINT | libc::SIGQUIT => {
                "the window manager cannot be stopped by signal and will not run its cleanup"
            }
            libc::SIGCONT => "keyboard grabs are not restored after a suspend",
            libc::SIGCHLD => "autostarted children are not auto-reaped and stay as zombies",
            libc::SIGPIPE => "a client disconnecting mid-write can terminate the window manager",
            _ => return None,
        })
    };

    let mut names: Vec<&str> = Vec::with_capacity(uninstalled.len());
    let mut consequences: Vec<&str> = Vec::new();
    for &sig in uninstalled {
        names.push(signal_name(sig).unwrap_or("an unrecognised signal"));
        consequences.extend(consequence(sig));
    }
    // The three stop signals share one consequence, so a report naming all of
    // them must not repeat it once per signal.
    names.sort_unstable();
    names.dedup();
    consequences.sort_unstable();
    consequences.dedup();

    let mut report = format!("could not install a disposition for {}", names.join(", "));
    if consequences.is_empty() {
        report.push_str("; no window-manager guarantee is known to be lost");
    } else {
        report.push_str(": ");
        report.push_str(&consequences.join("; "));
    }
    Some(report)
}

/// `SIGTERM` and friends, or the number itself when it names nothing this
/// crate knows. Never panics and never allocates for the known cases, because
/// this runs on the startup path where a message that cannot be rendered is
/// worse than a message that is merely terse.
fn signal_name(sig: libc::c_int) -> Option<&'static str> {
    Some(match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGABRT => "SIGABRT",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGCHLD => "SIGCHLD",
        libc::SIGCONT => "SIGCONT",
        libc::SIGSTOP => "SIGSTOP",
        libc::SIGTSTP => "SIGTSTP",
        libc::SIGTTIN => "SIGTTIN",
        libc::SIGTTOU => "SIGTTOU",
        libc::SIGWINCH => "SIGWINCH",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn build_revision_admits_only_full_git_ids_and_tracked_edits() {
        for len in [40, 64] {
            let id = "a".repeat(len);
            let dirty = format!("{id}-dirty");
            for valid in [&id, &dirty] {
                assert_eq!(super::build_revision(Some(valid)), valid);
            }
        }
        for invalid in [
            None,
            Some(""),
            Some("main"),
            Some("abc1234"),
            Some(&"x".repeat(40)),
        ] {
            assert_eq!(super::build_revision(invalid), "unknown");
        }
    }

    use super::{signal_name, uninstalled_report, STOP_SIGNALS};

    /// The only state in which the process may claim a signal-controlled
    /// lifecycle at all.
    #[test]
    fn a_complete_install_reports_nothing() {
        assert_eq!(uninstalled_report(&[]), None);
    }

    /// SIGCHLD is the disposition that silently changes child reaping, and its
    /// consequence is not the one a missing stop signal has. Reporting them
    /// alike is what made the previous single message unreadable.
    #[test]
    fn a_missed_sigchld_names_reaping_and_not_stoppability() {
        let report = uninstalled_report(&[libc::SIGCHLD]).expect("a report");
        assert!(report.contains("SIGCHLD"), "{report}");
        assert!(report.contains("zombies"), "{report}");
        assert!(
            !report.contains("cannot be stopped"),
            "SIGCHLD has nothing to do with stoppability: {report}"
        );
    }

    #[test]
    fn a_missed_stop_signal_names_stoppability() {
        let report = uninstalled_report(&[libc::SIGTERM]).expect("a report");
        assert!(report.contains("SIGTERM"), "{report}");
        assert!(report.contains("cannot be stopped"), "{report}");
    }

    /// Every one of them at once: each consequence must appear, and the report
    /// must not stop at the first.
    #[test]
    fn a_partial_install_reports_every_lost_guarantee() {
        let report =
            uninstalled_report(&[libc::SIGTERM, libc::SIGINT, libc::SIGQUIT, libc::SIGCHLD])
                .expect("a report");
        for expected in ["SIGINT", "SIGQUIT", "SIGTERM", "SIGCHLD"] {
            assert!(
                report.contains(expected),
                "{expected} missing from {report}"
            );
        }
        assert!(report.contains("cannot be stopped"), "{report}");
        assert!(report.contains("zombies"), "{report}");
    }

    /// `SIGHUP` must shut the window manager down rather than kill it.
    ///
    /// It is the terminal going away, which under a `startx` launch is the user
    /// ending the session.
    ///
    /// This names `SIGHUP` on its own instead of comparing the whole constant
    /// against a list spelled out again here. A list comparison is vacuous: any
    /// edit that removes an entry can remove the matching entry from the
    /// expectation in the same breath, and the test keeps passing while the
    /// behaviour it was written for regresses. A single named signal has no
    /// such second copy to lose.
    #[test]
    fn a_terminal_hangup_shuts_the_window_manager_down() {
        assert!(
            STOP_SIGNALS.contains(&libc::SIGHUP),
            "SIGHUP must be a stop signal: without a handler it keeps the default \
             terminate action, which skips cleanup()"
        );
    }

    /// A duplicate entry would install the same disposition twice and make the
    /// refusal report name a signal the user cannot act on twice.
    #[test]
    fn the_stop_signals_are_distinct() {
        let mut seen = STOP_SIGNALS.to_vec();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(before, seen.len(), "STOP_SIGNALS lists a signal twice");
    }

    /// Every stop signal must also be one this crate can name in a report. A
    /// refusal the user cannot read is a refusal they cannot act on, and the
    /// two lists are maintained separately, so the coupling is asserted rather
    /// than assumed.
    #[test]
    fn every_stop_signal_can_be_named_in_a_refusal_report() {
        for &sig in STOP_SIGNALS {
            assert!(
                signal_name(sig).is_some(),
                "signal {sig} shuts the window manager down but has no name, so \
                 a refused install of it would be reported as unrecognised"
            );
            assert!(
                uninstalled_report(&[sig])
                    .expect("a stop signal always loses a guarantee")
                    .contains("cannot be stopped"),
                "signal {sig} shuts down but its refusal is not reported as \
                 costing the stop guarantee"
            );
        }
    }

    /// A signal this crate does not configure has no consequence it can name.
    /// Guessing one would be a lie in a message whose whole purpose is to be
    /// trusted.
    #[test]
    fn an_unconfigured_signal_reports_no_consequence() {
        let report = uninstalled_report(&[-1]).expect("a report");
        assert!(report.contains("an unrecognised signal"), "{report}");
        assert!(
            report.contains("no window-manager guarantee is known to be lost"),
            "{report}"
        );
    }

    /// Raw signal numbers are not a message. The whole point of reporting is
    /// that someone can act on it.
    #[test]
    fn every_reported_signal_is_named() {
        let report =
            uninstalled_report(&[libc::SIGPIPE, libc::SIGCONT, libc::SIGUSR1]).expect("a report");
        for expected in ["SIGPIPE", "SIGCONT", "SIGUSR1"] {
            assert!(
                report.contains(expected),
                "{expected} missing from {report}"
            );
        }
    }

    /// Every disposition this window manager installs has a consequence it can
    /// name, and losing any one of them must say so. Naming the signal is not
    /// enough: a report that lists `SIGCONT` without saying what stops working
    /// leaves the reader to guess, which is the failure mode this function
    /// exists to remove.
    #[test]
    fn every_installed_disposition_reports_its_consequence() {
        for (sig, consequence) in [
            (
                libc::SIGTERM,
                "the window manager cannot be stopped by signal",
            ),
            (libc::SIGCONT, "keyboard grabs are not restored"),
            (libc::SIGCHLD, "autostarted children are not auto-reaped"),
            (
                libc::SIGPIPE,
                "a client disconnecting mid-write can terminate the window manager",
            ),
        ] {
            let report = uninstalled_report(&[sig]).expect("a report");
            assert!(
                report.contains(consequence),
                "losing signal {sig} must report that {consequence:?}; got {report}"
            );
            assert!(
                !report.contains("no window-manager guarantee is known to be lost"),
                "signal {sig} does cost a known guarantee, so the report must not \
                 claim otherwise: {report}"
            );
        }
    }
}
