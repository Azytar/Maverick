//! Process handles for foreground children in a single-threaded, auto-reaping WM.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::process::Command;

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use rustix::process::{getpid, pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

/// A direct child pinned by a Linux pidfd. Dropping it only closes the handle.
/// The descriptor becomes readable on exit even under `SA_NOCLDWAIT`.
pub struct ManagedChild(OwnedFd);

impl ManagedChild {
    /// Spawn on the WM thread, where no other child is launched concurrently.
    /// Refuse unsupported hosts before starting the program. A child that exits
    /// before capture can return a lookup error and needs no further cleanup.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        // Check pidfd support and procfs before launching a managed program.
        drop(pidfd_open(getpid(), PidfdFlags::empty())?);
        std::fs::metadata("/proc/self/status")?;
        let pid = Pid::from_child(&command.spawn()?);
        let fd = pidfd_open(pid, PidfdFlags::empty())?;

        // Auto-reaping permits PID reuse even between spawn and pidfd_open.
        // Verify parentage *after* pinning. Only the descriptor is ever signalled.
        let status = std::fs::read(format!("/proc/{}/status", pid.as_raw_pid()))?;
        let parent = format!("PPid:\t{}", std::process::id());
        let mut lines = status.split(|&b| b == b'\n');
        if !lines.any(|s| s == parent.as_bytes()) {
            return Err(io::Error::other("cannot verify direct child ownership"));
        }
        Ok(Self(fd))
    }

    /// Inspect readiness without collecting an exit status. On a poll error
    /// keep the handle so that a replacement cannot race a live process.
    pub fn exited(&self) -> bool {
        let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
        matches!(poll(&mut fds, Some(&Timespec::default())), Ok(1))
            && fds[0].revents().intersects(PollFlags::IN | PollFlags::HUP)
    }

    /// Ask this child to stop. Already exited children count as stopped.
    pub fn terminate(&self) -> io::Result<()> {
        self.signal(Signal::TERM)
    }

    /// Force this child to exit after its grace period has elapsed.
    pub fn kill(&self) -> io::Result<()> {
        self.signal(Signal::KILL)
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        match pidfd_send_signal(&self.0, signal) {
            Ok(()) | Err(Errno::SRCH) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

impl AsRawFd for ManagedChild {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
