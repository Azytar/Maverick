//! One isolated X11 world for a scenario: server, window manager, connection.
//!
//! Every native family composes this instead of copying laboratory setup,
//! readiness waits and diagnostics. It is not a test framework: callers still
//! write plain `#[test]` functions and assert on oracle observations.
//!
//! Drop order is the field order below, and it is deliberate: the X11
//! connection closes first, then the window manager is terminated, then the
//! server. A client must never outlive the server it talks to.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{Atom, ConnectionExt as _, Window};

use super::client::{self, ClientSpec, TestResult};
use super::oracle::{self, StackSnapshot};
use super::{release_wm_binary, LaboratoryOptions, X11Laboratory};
use crate::{Deadline, ProcessGuard, WaitError};

/// Generous but bounded: an X11 server on a loaded machine is slow, not hung.
pub const WAIT_BUDGET: Duration = Duration::from_secs(10);

/// A running Xvfb, a managed Maverick and one connection observing both.
pub struct Scenario {
    connection: super::Connection,
    wm: ProcessGuard,
    laboratory: X11Laboratory,
    root: Window,
    config: PathBuf,
}

impl Scenario {
    /// Start a scenario with the workspace release binary and default geometry.
    pub fn start(config: &str) -> TestResult<Self> {
        Self::start_with(release_wm_binary()?, LaboratoryOptions::default(), config)
    }

    /// Start a scenario with an explicit binary and laboratory options.
    pub fn start_with(
        binary: PathBuf,
        options: LaboratoryOptions,
        config: &str,
    ) -> TestResult<Self> {
        Self::start_with_args(binary, options, config, &[])
    }

    /// Like [`start_with`](Self::start_with), with extra environment for the
    /// window manager (for example `MAVERICK_ACCOUNTING_PATH` when it was built
    /// with `work-accounting`).
    pub fn start_with_env(
        binary: PathBuf,
        options: LaboratoryOptions,
        config: &str,
        variables: &[(&str, &str)],
    ) -> TestResult<Self> {
        Self::start_full(binary, options, config, &[], variables)
    }

    /// Like [`start`](Self::start), with extra window-manager arguments.
    pub fn start_with_args(
        binary: PathBuf,
        options: LaboratoryOptions,
        config: &str,
        arguments: &[&str],
    ) -> TestResult<Self> {
        Self::start_full(binary, options, config, arguments, &[])
    }

    fn start_full(
        binary: PathBuf,
        options: LaboratoryOptions,
        config: &str,
        arguments: &[&str],
        variables: &[(&str, &str)],
    ) -> TestResult<Self> {
        let laboratory = X11Laboratory::start_with(options)?;
        let config_path = laboratory.environment().root().join("maverick.toml");
        fs::write(&config_path, config)?;
        let wm = laboratory.launch_wm_with(&binary, &config_path, arguments, variables)?;
        let connection = laboratory.connect()?;
        let root = connection.setup().roots[laboratory.screen()].root;
        let scenario = Self {
            connection,
            wm,
            laboratory,
            root,
            config: config_path,
        };
        scenario.wait(
            "window manager publishes its supporting check",
            |connection| {
                Ok(if oracle::wm_present(connection, root)? {
                    Some(())
                } else {
                    None
                })
            },
        )?;
        // The supporting check is published before the rest of the EWMH
        // setup. A caller's first snapshot must not see a half-initialised
        // desktop, so readiness includes the desktop properties too.
        scenario.wait("window manager publishes its desktops", |connection| {
            Ok(
                if oracle::current_desktop(connection, root)?.is_some()
                    && oracle::desktop_count(connection, root)?.is_some()
                {
                    Some(())
                } else {
                    None
                },
            )
        })?;
        Ok(scenario)
    }

    /// The configuration file this scenario launched with.
    pub fn config_path(&self) -> &Path {
        &self.config
    }

    /// Replace the configuration file the running instance reads on reload.
    ///
    /// The file is written before any reload request, so a reload either sees
    /// the complete new contents or (on a torn write) the old ones; callers
    /// that need atomicity should write a temporary file and rename it.
    pub fn write_config(&self, config: &str) -> TestResult<()> {
        fs::write(&self.config, config)?;
        Ok(())
    }

    /// The root's `_NET_SUPPORTING_WM_CHECK` window, when published.
    ///
    /// An XID can be reused after exec, so this alone cannot identify a restart.
    pub fn supporting_check(&self) -> TestResult<Option<Window>> {
        Ok(
            oracle::property_windows(&self.connection, self.root, b"_NET_SUPPORTING_WM_CHECK")?
                .into_iter()
                .next(),
        )
    }

    /// Press and release a keysym chord through XTEST on the observing client.
    pub fn chord(&self, keysyms: &[u32]) -> TestResult<()> {
        client::chord(&self.connection, keysyms)
    }

    /// One consistent snapshot of the session observable through EWMH.
    ///
    /// The snapshot spans several `GetProperty` requests, and the window
    /// manager may update those properties between them, so a single pass can
    /// observe a torn state (a client already in `_NET_CLIENT_LIST` but not yet
    /// in `_NET_CLIENT_LIST_STACKING`). Two consecutive identical reads are
    /// taken as evidence that the session was not changing while it was read;
    /// the wait is bounded and a session that never settles is a failure, not
    /// an arbitrary pick of one of the torn reads.
    pub fn session(&self) -> TestResult<oracle::SessionSnapshot> {
        let mut previous = None;
        Deadline::new(WAIT_BUDGET)
            .poll("EWMH session snapshot settles", || -> TestResult<_> {
                let next = oracle::session_snapshot(&self.connection, self.root)?;
                if previous.as_ref() == Some(&next) {
                    return Ok(Some(next));
                }
                previous = Some(next);
                Ok(None)
            })
            .map_err(|error| format!("{error}").into())
    }

    /// Restart through the bound `restart` action and wait for the replacement.
    ///
    /// The restart is a re-exec, so the PID is deliberately not a marker, and
    /// X resource IDs can be reused by the replacement connection. The
    /// instance's own readiness record is counted instead, then EWMH state is
    /// required to be republished before the caller snapshots the session.
    pub fn restart(&mut self, restart_chord: &[u32]) -> TestResult<()> {
        self.restart_by(|scenario| scenario.chord(restart_chord))
    }

    /// Like [`restart`](Self::restart), for a request that is not a key chord.
    pub fn restart_by(&mut self, request: impl FnOnce(&Self) -> TestResult<()>) -> TestResult<()> {
        let ready_before = self.wait_for_instance_after(0)?;
        request(self)?;
        self.wait_for_instance_after(ready_before)?;
        self.wait("replacement republishes EWMH state", |c| {
            Ok(oracle::current_desktop(c, self.root)?.map(|_| ()))
        })?;
        Ok(())
    }

    /// Desktop properties appear before the initial readiness record. Wait for
    /// that record before taking a baseline, or it can look like a restart.
    pub fn wait_for_instance_after(&self, previous: usize) -> TestResult<usize> {
        self.wait("window manager reports ready", |_| {
            let count = self.instances();
            Ok((count > previous).then_some(count))
        })
    }

    /// How many instances of the owned process have reported `maverick ready`.
    ///
    /// The logs are regular files inherited across `exec`, so the count grows
    /// once per instance and cannot be forged by the old process staying up.
    pub fn instances(&self) -> usize {
        self.wm
            .log_paths()
            .iter()
            .filter_map(|path| fs::read_to_string(path).ok())
            .map(|contents| contents.matches("maverick ready").count())
            .sum()
    }

    /// The observing connection (never the window manager's own).
    pub fn connection(&self) -> &super::Connection {
        &self.connection
    }

    /// The root window of the private screen.
    pub fn root(&self) -> Window {
        self.root
    }

    /// The owned window-manager process.
    pub fn wm(&self) -> &ProcessGuard {
        &self.wm
    }

    /// The owned process, when a scenario needs to terminate or inspect it.
    pub fn wm_mut(&mut self) -> &mut ProcessGuard {
        &mut self.wm
    }

    /// The laboratory, for its environment and display names.
    pub fn laboratory(&self) -> &X11Laboratory {
        &self.laboratory
    }

    /// Server, WM logs and private paths for a failing assertion.
    pub fn diagnostics(&self) -> String {
        format!(
            "{}\n--- wm ---\n{}",
            self.laboratory.diagnostics(),
            self.wm.diagnostics()
        )
    }

    /// Poll `probe` until it answers `Some`, with a bounded deadline.
    ///
    /// A timeout carries the full diagnostics, so a failure says which
    /// observable never appeared rather than only that a wait ended.
    pub fn wait<T>(
        &self,
        operation: &str,
        mut probe: impl FnMut(&super::Connection) -> TestResult<Option<T>>,
    ) -> TestResult<T> {
        let deadline = Deadline::new(WAIT_BUDGET);
        match deadline.poll(operation, || probe(&self.connection)) {
            Ok(value) => Ok(value),
            Err(WaitError::Timeout(timeout)) => {
                Err(format!("{timeout}\n{}", self.diagnostics()).into())
            }
            Err(WaitError::Probe(error)) => Err(error),
        }
    }

    /// Round trip through the server: everything sent before is processed.
    pub fn round_trip(&self) -> TestResult<()> {
        client::round_trip(&self.connection)
    }

    /// Intern an atom on the observing connection.
    pub fn atom(&self, name: &[u8]) -> TestResult<Atom> {
        client::atom(&self.connection, name)
    }

    /// Create a client window, optionally mapping it.
    pub fn create(&self, spec: &ClientSpec) -> TestResult<Window> {
        client::create_client(&self.connection, self.root, spec)
    }

    /// Create a client and wait until the window manager has adopted it.
    pub fn create_managed(&self, spec: &ClientSpec) -> TestResult<Window> {
        let window = self.create(spec)?;
        self.wait_managed(window)?;
        Ok(window)
    }

    /// Wait until `window` appears in `_NET_CLIENT_LIST`.
    pub fn wait_managed(&self, window: Window) -> TestResult<()> {
        self.wait("window is managed", |connection| {
            Ok(
                if oracle::property_windows(connection, self.root, b"_NET_CLIENT_LIST")?
                    .contains(&window)
                {
                    Some(())
                } else {
                    None
                },
            )
        })
    }

    /// Wait until `window` leaves `_NET_CLIENT_LIST`.
    pub fn wait_unmanaged(&self, window: Window) -> TestResult<()> {
        self.wait("window leaves the managed list", |connection| {
            Ok(
                if oracle::property_windows(connection, self.root, b"_NET_CLIENT_LIST")?
                    .contains(&window)
                {
                    None
                } else {
                    Some(())
                },
            )
        })
    }

    /// One consistent snapshot of stacking, focus and published state.
    pub fn snapshot(&self) -> TestResult<StackSnapshot> {
        oracle::snapshot(&self.connection, self.root, None)
    }

    /// `_NET_ACTIVE_WINDOW`, when published.
    pub fn active(&self) -> TestResult<Option<Window>> {
        Ok(
            oracle::property_windows(&self.connection, self.root, b"_NET_ACTIVE_WINDOW")?
                .into_iter()
                .next(),
        )
    }

    /// Real server focus from `GetInputFocus`.
    pub fn focus(&self) -> TestResult<Window> {
        Ok(self.connection.get_input_focus()?.reply()?.focus)
    }

    /// `_NET_CURRENT_DESKTOP`.
    pub fn desktop(&self) -> TestResult<Option<u32>> {
        oracle::current_desktop(&self.connection, self.root)
    }

    /// Wait until `window` is the published active window.
    pub fn wait_active(&self, window: Window) -> TestResult<()> {
        self.wait("window becomes active", |connection| {
            Ok(
                if oracle::property_windows(connection, self.root, b"_NET_ACTIVE_WINDOW")?
                    .into_iter()
                    .next()
                    == Some(window)
                {
                    Some(())
                } else {
                    None
                },
            )
        })
    }

    /// Wait until `window` is the real X input focus.
    pub fn wait_focus(&self, window: Window) -> TestResult<()> {
        self.wait("window receives X input focus", |connection| {
            Ok(if connection.get_input_focus()?.reply()?.focus == window {
                Some(())
            } else {
                None
            })
        })
    }

    /// Ask for `number` (1-based) through `_NET_CURRENT_DESKTOP`.
    pub fn switch_view(&self, number: u8) -> TestResult<()> {
        let message = x11rb::protocol::xproto::ClientMessageEvent::new(
            32,
            self.root,
            self.atom(b"_NET_CURRENT_DESKTOP")?,
            [u32::from(number) - 1, 0, 0, 0, 0],
        );
        self.connection
            .send_event(
                false,
                self.root,
                x11rb::protocol::xproto::EventMask::SUBSTRUCTURE_REDIRECT
                    | x11rb::protocol::xproto::EventMask::SUBSTRUCTURE_NOTIFY,
                message,
            )?
            .check()?;
        self.round_trip()?;
        self.wait("view is selected", |connection| {
            Ok(
                if oracle::current_desktop(connection, self.root)? == Some(u32::from(number) - 1) {
                    Some(())
                } else {
                    None
                },
            )
        })
    }
}

/// A missing Xvfb is an environment failure, not a skipped test.
pub fn require_xvfb() -> io::Result<()> {
    let available = std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|directory| directory.join("Xvfb").is_file())
        })
        .unwrap_or(false);
    if available {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Xvfb is not installed or not in PATH",
        ))
    }
}
