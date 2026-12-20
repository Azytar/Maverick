//! `maverick reload` and `maverick restart`, run as a separate process.
//!
//! The command finds the window manager through the X screen alone, so these
//! tests run the shipped binary the way a terminal or script does, and judge
//! the result by its exit status and by what the X server then shows.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use maverick_testkit::x11::release_wm_binary;
use maverick_testkit::{Deadline, Signal, X11Laboratory};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

const MISSING: &str = "no compatible Maverick running on this X screen";

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 3

[autostart]
commands = []
";

fn four_views() -> String {
    CONFIG.replace("view_count = 3", "view_count = 4")
}

fn run(laboratory: &X11Laboratory, arguments: &[&str]) -> TestResult<Output> {
    let mut command = Command::new(release_wm_binary()?);
    command.args(arguments).stdin(Stdio::null());
    laboratory.configure(&mut command);
    Ok(command.output()?)
}

fn accept(scenario: &Scenario, command: &str) -> TestResult<()> {
    let output = run(scenario.laboratory(), &[command])?;
    assert!(
        output.status.success(),
        "maverick {command} failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        scenario.diagnostics()
    );
    Ok(())
}

fn assert_refused(laboratory: &X11Laboratory) -> TestResult<()> {
    for command in ["reload", "restart"] {
        let output = run(laboratory, &[command])?;
        assert_eq!(output.status.code(), Some(1), "maverick {command}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim_end(),
            format!("maverick {command}: {MISSING}")
        );
    }
    Ok(())
}

fn views(scenario: &Scenario) -> TestResult<Option<u32>> {
    oracle::desktop_count(scenario.connection(), scenario.root())
}

fn wait_views(scenario: &Scenario, expected: u32) -> TestResult<()> {
    scenario.wait("the View count changes", |connection| {
        let count = oracle::desktop_count(connection, scenario.root())?;
        Ok((count == Some(expected)).then_some(()))
    })
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn reload_from_another_process_applies_the_new_config() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    scenario.write_config(&four_views())?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn every_restart_from_another_process_reaches_the_new_instance() -> TestResult<()> {
    let mut scenario = Scenario::start(CONFIG)?;
    let window = scenario.create_managed(&ClientSpec::default())?;
    scenario.wait_active(window)?;
    let before = scenario.session()?;

    // Each request must find the instance the previous one produced.
    for _ in 0..3 {
        scenario.restart_by(|scenario| accept(scenario, "restart"))?;
        scenario.wait_active(window)?;
        assert_eq!(
            before.differences(&scenario.session()?),
            Vec::<String>::new()
        );
    }
    Ok(())
}

// Pause the new image at its config read, after exec and before it opens X.
// This lets us remove the actual handoff without racing either WM instance.
fn restart_without_layout(scenario: &mut Scenario, config: &str) -> TestResult<()> {
    use rustix::fs::{mkfifoat, open, Mode, OFlags, CWD};

    fs::remove_file(scenario.config_path())?;
    mkfifoat(CWD, scenario.config_path(), Mode::RUSR | Mode::WUSR)?;
    scenario.restart_by(|scenario| {
        accept(scenario, "restart")?;
        let flags = OFlags::WRONLY | OFlags::NONBLOCK;
        let mut writer = scenario.wait("replacement opens the config FIFO", |_| {
            let result = open(scenario.config_path(), flags, Mode::empty());
            match result {
                Ok(fd) => Ok(Some(fs::File::from(fd))),
                Err(rustix::io::Errno::NXIO) => Ok(None),
                Err(error) => Err(error.into()),
            }
        })?;
        let conn = scenario.connection();
        let root = scenario.root();
        let saved = oracle::property_cardinals(conn, root, b"_MAVERICK_RESTART")?;
        assert_eq!(saved.first().copied(), Some(scenario.wm().id()));
        let atom = scenario.atom(b"_MAVERICK_RESTART")?;
        conn.delete_property(root, atom)?.check()?;
        writer.write_all(config.as_bytes())?;
        Ok(())
    })
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn autostart_runs_once_across_reload_and_restart_even_without_a_layout() -> TestResult<()> {
    // The laboratory owns the whole process group, including this long-lived
    // child. Compare its identity as well as the count to catch kill-and-respawn.
    let config = CONFIG.replace("commands = []", r#"commands = [["sleep", "120"]]"#);
    let mut scenario = Scenario::start(&config)?;
    scenario.wait_for_instance_after(0)?;
    let pid = scenario.wm().id();
    let children = format!("/proc/{pid}/task/{pid}/children");
    let original = fs::read_to_string(&children)?;
    assert_eq!(original.split_whitespace().count(), 1);

    let updated = config.replace("view_count = 3", "view_count = 4");
    scenario.write_config(&updated)?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    assert_eq!(fs::read_to_string(&children)?, original);

    for _ in 0..10 {
        scenario.restart_by(|scenario| accept(scenario, "restart"))?;
        assert_eq!(fs::read_to_string(&children)?, original);
    }

    restart_without_layout(&mut scenario, &config)?;
    wait_views(&scenario, 3)?;
    scenario.switch_view(2)?;
    assert_eq!(fs::read_to_string(children)?, original);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_screen_without_a_window_manager_refuses_the_request() -> TestResult<()> {
    assert_refused(&X11Laboratory::start()?)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_killed_window_manager_is_reported_as_absent() -> TestResult<()> {
    let mut scenario = Scenario::start(CONFIG)?;
    scenario.wm_mut().signal(Signal::KILL)?;
    scenario
        .wm_mut()
        .wait_until(Deadline::new(Duration::from_secs(5)))?
        .ok_or("the killed window manager did not exit")?;
    // The root property outlives the window it names.
    let check = scenario
        .supporting_check()?
        .ok_or("expected a stale _NET_SUPPORTING_WM_CHECK")?;
    scenario.wait("the server drops the dead client", |connection| {
        Ok((!oracle::exists(connection, check)?).then_some(()))
    })?;
    assert_refused(scenario.laboratory())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn another_window_manager_is_never_messaged() -> TestResult<()> {
    let laboratory = X11Laboratory::start()?;
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;
    let foreign = client::create_client(&connection, root, &ClientSpec::default())?;
    let check = client::atom(&connection, b"_NET_SUPPORTING_WM_CHECK")?;
    // The atom survives on a server where Maverick ran earlier.
    let marker = client::atom(&connection, b"_MAVERICK_LIFECYCLE_V1")?;
    for window in [root, foreign] {
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                check,
                AtomEnum::WINDOW,
                &[foreign],
            )?
            .check()?;
    }
    client::drain_events(&connection)?;

    assert_refused(&laboratory)?;

    // Names alone are insufficient. The marker must be exactly one WINDOW
    // pointing back to the supporting window.
    for (kind, ids) in [
        (AtomEnum::WINDOW, &[root][..]),
        (AtomEnum::WINDOW, &[foreign, foreign]),
        (AtomEnum::CARDINAL, &[foreign]),
    ] {
        connection
            .change_property32(PropMode::REPLACE, foreign, marker, kind, ids)?
            .check()?;
        assert_refused(&laboratory)?;
    }

    client::round_trip(&connection)?;
    let received = client::drain_events(&connection)?;
    assert!(
        !received
            .iter()
            .any(|e| matches!(e, Event::ClientMessage(_))),
        "a foreign window manager received a request: {received:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn the_root_cannot_be_its_own_check_window() -> TestResult<()> {
    let laboratory = X11Laboratory::start()?;
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;
    for name in [
        b"_NET_SUPPORTING_WM_CHECK".as_slice(),
        b"_MAVERICK_LIFECYCLE_V1",
    ] {
        let atom = client::atom(&connection, name)?;
        connection
            .change_property32(PropMode::REPLACE, root, atom, AtomEnum::WINDOW, &[root])?
            .check()?;
    }
    assert_refused(&laboratory)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn malformed_requests_are_ignored() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let wm = scenario.supporting_check()?.ok_or("no supporting check")?;
    let request = scenario.atom(b"_MAVERICK_LIFECYCLE_V1")?;
    let instances = scenario.wait_for_instance_after(0)?;
    scenario.write_config(&four_views())?;

    // Deliver each event to the WM, including one naming the wrong window.
    for (format, target, data) in [
        (32, wm, [0; 5]),
        (32, wm, [3, 0, 0, 0, 0]),
        (32, wm, [1, 1, 0, 0, 0]),
        (32, wm, [2, 0, 0, 0, 1]),
        (8, wm, [1, 0, 0, 0, 0]),
        (16, wm, [2, 0, 0, 0, 0]),
        (32, scenario.root(), [1, 0, 0, 0, 0]),
    ] {
        let event = ClientMessageEvent::new(format, target, request, data);
        connection
            .send_event(false, wm, EventMask::NO_EVENT, event)?
            .check()?;
    }
    // Handled after the messages above, so they have been seen by now.
    scenario.switch_view(2)?;

    assert_eq!(views(&scenario)?, Some(3));
    assert_eq!(scenario.instances(), instances);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_request_stays_on_its_own_display() -> TestResult<()> {
    let target = Scenario::start(CONFIG)?;
    let bystander = Scenario::start(CONFIG)?;
    target.write_config(&four_views())?;
    bystander.write_config(&four_views())?;

    accept(&target, "reload")?;
    wait_views(&target, 4)?;

    bystander.switch_view(2)?;
    assert_eq!(views(&bystander)?, Some(3));
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn extra_arguments_are_a_usage_error_and_send_nothing() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    scenario.write_config(&four_views())?;
    let output = run(scenario.laboratory(), &["reload", "now"])?;
    assert_eq!(output.status.code(), Some(2));
    scenario.switch_view(2)?;
    assert_eq!(views(&scenario)?, Some(3));
    Ok(())
}
