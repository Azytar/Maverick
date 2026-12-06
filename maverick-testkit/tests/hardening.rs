//! Negative and lifecycle coverage for the process and environment fixtures.
//!
//! These are offline: no X server is involved. They test the properties the X11
//! families rely on rather than a happy path only.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use maverick_testkit::{Deadline, ProcessGuard};

/// The direct children of `pid`, from procfs.
fn children(pid: u32) -> Vec<u32> {
    let path = format!("/proc/{pid}/task/{pid}/children");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|value| value.parse().ok())
        .collect()
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn descendants_in_the_owned_group_are_terminated() {
    let mut command = Command::new("sh");
    command.args(["-c", "sleep 30 & wait"]);
    let mut guard = ProcessGuard::spawn("shell-with-child", &mut command).unwrap();
    let shell = guard.id();
    let deadline = Deadline::new(Duration::from_secs(5));
    let child = deadline
        .poll("shell forks its child", || {
            Ok::<_, ()>(children(shell).into_iter().next())
        })
        .unwrap();
    assert!(alive(child), "descendant {child} did not start");

    guard
        .terminate(Deadline::new(Duration::from_secs(2)))
        .unwrap();

    // The group signal reaches the descendant too, but it may be reaped by
    // init a moment later; poll instead of assuming an instant disappearance.
    Deadline::new(Duration::from_secs(5))
        .poll("descendant is gone", || {
            Ok::<_, ()>((!alive(child)).then_some(()))
        })
        .unwrap();
}

#[test]
fn a_chatty_child_cannot_block_on_an_undrained_log() {
    let logs = tempfile::tempdir().unwrap();
    let mut command = Command::new("sh");
    // Far more than a pipe buffer (64 KiB) so a pipe-based capture would hang.
    command.args([
        "-c",
        "i=0; while [ $i -lt 4000 ]; do echo line-$i; i=$((i+1)); done",
    ]);
    let mut guard = ProcessGuard::spawn_logged("chatty", &mut command, logs.path()).unwrap();
    let status = guard
        .wait_until(Deadline::new(Duration::from_secs(10)))
        .unwrap();
    assert!(status.is_some_and(|status| status.success()));
    let captured = std::fs::read_to_string(
        guard
            .log_paths()
            .iter()
            .find(|path| path.to_string_lossy().contains("stdout"))
            .unwrap(),
    )
    .unwrap();
    assert!(
        captured.contains("line-3999"),
        "the log was truncated early"
    );
    let diagnostics = guard.diagnostics();
    assert!(diagnostics.len() < 32 * 1024, "diagnostics are not bounded");
}

#[test]
fn a_wait_that_expires_does_not_reap_or_lie() {
    let mut command = Command::new("sleep");
    command.arg("30");
    let mut guard = ProcessGuard::spawn("slow", &mut command).unwrap();
    let started = Instant::now();
    assert_eq!(
        guard
            .wait_until(Deadline::new(Duration::from_millis(100)))
            .unwrap(),
        None
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(
        guard.status().is_none(),
        "a timeout reported an exit status"
    );
    assert!(alive(guard.id()), "the child vanished without being reaped");
}

#[test]
fn an_exited_child_is_reported_consistently() {
    let mut command = Command::new("true");
    let mut guard = ProcessGuard::spawn("true", &mut command).unwrap();
    let first = guard
        .wait_until(Deadline::new(Duration::from_secs(5)))
        .unwrap()
        .expect("true exited");
    assert!(first.success());
    assert_eq!(guard.status(), Some(first));
    // A second wait observes the cached status rather than failing on a
    // already-reaped child.
    assert_eq!(
        guard
            .wait_until(Deadline::new(Duration::from_secs(1)))
            .unwrap(),
        Some(first)
    );
}

#[test]
fn an_unstartable_program_is_an_error_not_a_guard() {
    let mut command = Command::new("/nonexistent/maverick-test-program");
    assert!(ProcessGuard::spawn("missing", &mut command).is_err());
}
