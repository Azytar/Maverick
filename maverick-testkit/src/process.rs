//! One owned child process, its process group, and its reaping.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::Duration;

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use rustix::process::{
    kill_process, kill_process_group, pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal,
};

use crate::Deadline;

/// The tail of a log kept in diagnostics, so a runaway child cannot make a
/// failure message unbounded.
const DIAGNOSTIC_TAIL: u64 = 16 * 1024;

/// A spawned child whose lifetime is owned by this guard.
///
/// The child is placed in its own process group (`pgid == pid`). Termination is
/// therefore scoped to processes this guard started: there is no `pkill`,
/// `killall` or name-based search anywhere in the suite.
///
/// PID reuse protection: the child is never reaped until termination is
/// decided, so its PID (and process-group ID) cannot be recycled while the guard
/// signals it. Where the kernel supports `pidfd_open`, signals go through that
/// descriptor, which names the process incarnation rather than a number.
pub struct ProcessGuard {
    child: Child,
    pid: Pid,
    pidfd: Option<rustix::fd::OwnedFd>,
    label: String,
    log_paths: Vec<PathBuf>,
    status: Option<ExitStatus>,
}

impl ProcessGuard {
    /// Spawn `command`, owning the child and its new process group.
    ///
    /// The caller owns stdio configuration. Prefer [`spawn_logged`](Self::spawn_logged)
    /// unless a pipe is needed for a readiness protocol: a pipe that nobody
    /// drains can block the child once the kernel buffer fills.
    pub fn spawn(label: impl Into<String>, command: &mut Command) -> io::Result<Self> {
        command.process_group(0);
        let child = command.spawn()?;
        let pid = Pid::from_child(&child);
        // A pidfd is an optimization for identity-safe signalling; older
        // kernels without it still get the unreaped-zombie guarantee.
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).ok();
        Ok(Self {
            child,
            pid,
            pidfd,
            label: label.into(),
            log_paths: Vec::new(),
            status: None,
        })
    }

    /// Spawn with stdout and stderr redirected to regular files in `log_dir`.
    ///
    /// Regular files have no pipe buffer, so a chatty child can never block on
    /// an undrained log. The files are the diagnostic capture.
    pub fn spawn_logged(
        label: impl Into<String>,
        command: &mut Command,
        log_dir: &Path,
    ) -> io::Result<Self> {
        let label = label.into();
        std::fs::create_dir_all(log_dir)?;
        let stdout_path = log_dir.join(format!("{label}.stdout.log"));
        let stderr_path = log_dir.join(format!("{label}.stderr.log"));
        command
            .stdout(Stdio::from(File::create(&stdout_path)?))
            .stderr(Stdio::from(File::create(&stderr_path)?));
        let mut guard = Self::spawn(label, command)?;
        guard.log_paths = vec![stdout_path, stderr_path];
        Ok(guard)
    }

    /// The child's PID.
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// The label used in diagnostics.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Log files captured by [`spawn_logged`](Self::spawn_logged).
    pub fn log_paths(&self) -> &[PathBuf] {
        &self.log_paths
    }

    /// Take the child's stdout, for a protocol such as Xvfb's `-displayfd`.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// The exit status if the child has already been observed.
    pub fn status(&self) -> Option<ExitStatus> {
        self.status
    }

    /// Observe the child without blocking.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        let status = self.child.try_wait()?;
        self.status = status;
        Ok(status)
    }

    /// Send `signal` to this child incarnation.
    pub fn signal(&self, signal: Signal) -> io::Result<()> {
        match &self.pidfd {
            Some(pidfd) => pidfd_send_signal(pidfd, signal).map_err(Into::into),
            None => kill_process(self.pid, signal).map_err(Into::into),
        }
    }

    /// Wait for exit until `deadline`, reaping the child if it exits.
    pub fn wait_until(&mut self, deadline: Deadline) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        loop {
            if let Some(status) = self.child.try_wait()? {
                self.status = Some(status);
                return Ok(Some(status));
            }
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return Ok(None);
            }
            if self.pidfd.is_some() {
                // The pidfd becomes readable exactly when the child exits, so
                // there is no reason to sleep and guess.
                if !self.wait_pidfd(remaining)? {
                    return Ok(None);
                }
            } else {
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
        }
    }

    /// Poll the pidfd for child exit. Returns false on timeout.
    fn wait_pidfd(&self, budget: Duration) -> io::Result<bool> {
        let Some(pidfd) = &self.pidfd else {
            return Ok(false);
        };
        let deadline = Deadline::new(budget);
        loop {
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return Ok(false);
            }
            let timeout = Timespec {
                tv_sec: remaining.as_secs().min(i64::MAX as u64) as i64,
                tv_nsec: i64::from(remaining.subsec_nanos()),
            };
            let mut descriptors = [PollFd::new(pidfd, PollFlags::IN)];
            match poll(&mut descriptors, Some(&timeout)) {
                Ok(0) => return Ok(false),
                Ok(_) => return Ok(true),
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Ask the process group to stop, escalating to `SIGKILL` at `deadline`.
    ///
    /// The group is signalled before the leader is reaped, so its ID cannot
    /// have been recycled. Returns the leader's exit status.
    pub fn terminate(&mut self, deadline: Deadline) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        if let Some(status) = self.child.try_wait()? {
            self.status = Some(status);
            return Ok(status);
        }

        let _ = kill_process_group(self.pid, Signal::TERM);
        let exited = if self.pidfd.is_some() {
            self.wait_pidfd(deadline.remaining())?
        } else {
            match self.wait_until(deadline)? {
                Some(status) => {
                    self.status = Some(status);
                    return Ok(status);
                }
                None => false,
            }
        };

        if exited {
            // Clean up group members that outlived the leader while the group
            // ID is still allocated, then reap the leader.
            let _ = kill_process_group(self.pid, Signal::KILL);
            let status = self.child.wait()?;
            self.status = Some(status);
            return Ok(status);
        }

        let _ = kill_process_group(self.pid, Signal::KILL);
        match self.wait_until(Deadline::new(Duration::from_secs(5)))? {
            Some(status) => Ok(status),
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{} (pid {}) survived SIGKILL", self.label, self.pid),
            )),
        }
    }

    /// Bounded log tails and exit state for a failing assertion.
    pub fn diagnostics(&self) -> String {
        let mut report = format!(
            "process '{}' pid {}: {}\n",
            self.label,
            self.pid,
            self.status.map_or_else(
                || "not yet reaped".to_string(),
                |status| format!("{status}")
            )
        );
        for path in &self.log_paths {
            report.push_str(&format!("--- {} ---\n", path.display()));
            report.push_str(&tail(path, DIAGNOSTIC_TAIL));
            if !report.ends_with('\n') {
                report.push('\n');
            }
        }
        report
    }
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if self.status.is_some() {
            return;
        }
        if let Err(error) = self.terminate(Deadline::new(Duration::from_secs(2))) {
            eprintln!(
                "maverick-testkit: could not terminate {}: {error}",
                self.label
            );
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.status = self.child.try_wait().ok().flatten();
        }
    }
}

fn tail(path: &Path, limit: u64) -> String {
    let result = (|| -> io::Result<String> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(limit)))?;
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    })();
    result.unwrap_or_else(|error| format!("<unavailable: {error}>\n"))
}

#[cfg(test)]
mod tests {
    use super::ProcessGuard;
    use crate::Deadline;
    use rustix::process::Signal;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn dropping_the_guard_reaps_the_child() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let guard = ProcessGuard::spawn("sleep", &mut command).unwrap();
        let pid = guard.id();
        let started = Instant::now();
        drop(guard);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "drop blocked for {:?}",
            started.elapsed()
        );
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "child {pid} survived the guard (zombie or running)"
        );
    }

    #[test]
    fn termination_escalates_past_an_unresponsive_child() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let mut guard = ProcessGuard::spawn("stopped-sleep", &mut command).unwrap();
        // A stopped process cannot act on SIGTERM, so only the SIGKILL
        // escalation can end this wait.
        guard.signal(Signal::STOP).unwrap();
        let started = Instant::now();
        let status = guard
            .terminate(Deadline::new(Duration::from_millis(100)))
            .unwrap();
        assert!(!status.success());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
