//! Only explicitly managed foreground children participate in reconciliation.
//! All other launches drop their child handle immediately, as before.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use maverick_sys::ManagedChild;

use crate::log;

const GRACE: Duration = Duration::from_secs(2);

fn detached(argv: &[String]) -> Option<Command> {
    let (bin, args) = argv.split_first()?;
    let mut command = Command::new(bin);
    // Inherited terminal descriptors can keep the login session alive.
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(command)
}

pub(super) fn spawn(argv: &[String], source: &str) {
    let Some(mut command) = detached(argv) else {
        return;
    };
    if let Err(error) = command.spawn() {
        log::error!("{source} '{}' failed: {error}", argv[0]);
    }
}

struct Stopping {
    child: ManagedChild,
    deadline: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Managed {
    running: BTreeMap<Vec<String>, ManagedChild>,
    stopping: Vec<Stopping>,
}

impl Managed {
    /// Keep exact argv matches, irrespective of list order. A second reload
    /// during shutdown replaces the desired list but never loses a live pidfd.
    pub(super) fn reconcile(&mut self, wanted: &[Vec<String>]) {
        let deadline = Instant::now() + GRACE;
        for (argv, child) in std::mem::take(&mut self.running) {
            if child.exited() {
                continue;
            }
            if wanted.contains(&argv) {
                self.running.insert(argv, child);
            } else {
                if let Err(error) = child.terminate() {
                    log::warn!("managed '{}': SIGTERM failed: {error}", argv[0]);
                }
                self.stopping.push(Stopping {
                    child,
                    deadline: Some(deadline),
                });
            }
        }
        self.advance(wanted);
    }

    /// Defer additions until retiring children release their resources. Only
    /// config changes and completion of an outstanding stop can start a child.
    fn advance(&mut self, wanted: &[Vec<String>]) {
        let now = Instant::now();
        self.stopping.retain_mut(|entry| {
            if entry.child.exited() {
                return false;
            }
            if entry.deadline.is_some_and(|at| now >= at) {
                entry.deadline = None;
                if let Err(error) = entry.child.kill() {
                    log::error!("managed: SIGKILL failed: {error}");
                }
            }
            true
        });
        if !self.stopping.is_empty() {
            return;
        }
        for argv in wanted {
            if self.running.contains_key(argv) {
                continue;
            }
            let Some(mut command) = detached(argv) else {
                continue;
            };
            match ManagedChild::spawn(&mut command) {
                Ok(child) => {
                    self.running.insert(argv.clone(), child);
                }
                Err(error) => log::error!("managed '{}' failed: {error}", argv[0]),
            }
        }
    }

    fn stopping_fds(&self) -> Vec<RawFd> {
        self.stopping.iter().map(|s| s.child.as_raw_fd()).collect()
    }

    fn deadline(&self) -> Option<Instant> {
        self.stopping.iter().filter_map(|s| s.deadline).min()
    }

    /// Fold pending exits into the normal X11 wait. No worker thread or
    /// periodic wakeup is needed, and the idle path keeps its single X fd.
    pub(super) fn wait_for_events(&self, x: RawFd, timeout: Option<Duration>) {
        if self.stopping.is_empty() {
            maverick_sys::wait_readable_fds_with_signals(&[x], timeout);
            return;
        }
        let mut fds = self.stopping_fds();
        fds.push(x);
        let stop = self
            .deadline()
            .map(|at| at.saturating_duration_since(Instant::now()));
        let timeout = timeout.into_iter().chain(stop).min();
        maverick_sys::wait_readable_fds_with_signals(&fds, timeout);
    }

    pub(super) fn on_wake(&mut self, wanted: &[Vec<String>]) {
        if !self.stopping.is_empty() {
            self.advance(wanted);
        }
    }

    /// Final teardown has no next event-loop turn. Share one bounded budget
    /// across all pidfds and never collect child status under SA_NOCLDWAIT.
    /// Refuse to re-exec if a child is still alive after escalation.
    pub(super) fn stop_all(&mut self) -> bool {
        self.reconcile(&[]);
        let limit = Instant::now() + GRACE + Duration::from_millis(250);
        while !self.stopping.is_empty() && Instant::now() < limit {
            let until = self.deadline().unwrap_or(limit).min(limit);
            let left = until.saturating_duration_since(Instant::now());
            maverick_sys::wait_readable_fds(&self.stopping_fds(), Some(left));
            self.advance(&[]);
        }
        self.stopping.is_empty()
    }
}
