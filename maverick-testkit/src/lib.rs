//! Private test infrastructure for Maverick.
//!
//! This crate owns the processes, environment and X11 server a test starts. It
//! is a workspace member but `publish = false`, and nothing in the shipped
//! window manager depends on it: only tests and the `xtask` developer entry
//! point use it.
//!
//! The pieces are deliberately small and composable:
//!
//! * [`ProcessGuard`] owns one spawned child, its process group and a `pidfd`
//!   where the kernel provides one, and reaps it on drop.
//! * [`PrivateEnvironment`] builds a private HOME/XDG tree and applies it to a
//!   command instead of mutating this process's environment.
//! * [`Deadline`] bounds every wait with a monotonic budget and reports timeouts
//!   with the operation that did not complete.
//! * [`X11Laboratory`] starts an isolated Xvfb on a private display with
//!   `-noreset`, a private cookie, no TCP listener, and a real X11 handshake as
//!   readiness.
//!
//! The X11 client and oracle helpers live in [`client`] and [`oracle`]. The
//! oracle observes only the X server (query tree, geometry, focus, properties);
//! it never asks the window manager to explain itself.

#![forbid(unsafe_code)]

mod deadline;
mod environment;
pub mod fault;
mod process;
pub mod x11;

pub use deadline::{Deadline, Timeout, WaitError};
pub use environment::PrivateEnvironment;
pub use process::ProcessGuard;
pub use rustix::process::Signal;
pub use x11::{client, oracle, scenario, sentinel, Connection, LaboratoryOptions, X11Laboratory};
