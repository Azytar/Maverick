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
fn a_media_symbol_can_be_bound_on_reload_at_an_arbitrary_keycode() -> TestResult<()> {
    use x11rb::protocol::xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;

    let scenario = Scenario::start(&four_views())?;
    let conn = scenario.connection();
    let code = client::keycode_for_keysym(conn, u32::from(b'x'))?;
    // Change only the test server. No assumption about the presence or
    // position of an actual microphone key in the host's keyboard map.
    conn.change_keyboard_mapping(1, code, 1, &[0x1008ffb2])?
        .check()?;
    assert!(client::can_grab_key(conn, scenario.root(), code, 0)?);
    scenario.write_config(
        r#"
[general]
inherit_keybindings = true
view_count = 3
[[keybindings]]
key = "XF86AudioMicMute"
action = "view:3"
repeat = false
"#,
    )?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 3)?;
    // MappingNotify and the reload can arrive in either order. Probe with
    // the actual key while the server finishes installing the new grabs.
    scenario.wait("the remapped microphone key selects View 3", |conn| {
        if scenario.desktop()? == Some(2) {
            return Ok(Some(()));
        }
        for event in [KEY_PRESS_EVENT, KEY_RELEASE_EVENT] {
            conn.xtest_fake_input(event, code, 0, x11rb::NONE, 0, 0, 0)?
                .check()?;
        }
        Ok(None)
    })?;
    assert!(!client::can_grab_key(conn, scenario.root(), code, 0)?);
    scenario.write_config(&four_views())?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    assert!(client::can_grab_key(conn, scenario.root(), code, 0)?);
    Ok(())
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
    let original = direct_children(pid)?;
    assert_eq!(original.len(), 1);

    let updated = config.replace("view_count = 3", "view_count = 4");
    scenario.write_config(&updated)?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    assert_eq!(direct_children(pid)?, original);

    for _ in 0..10 {
        scenario.restart_by(|scenario| accept(scenario, "restart"))?;
        assert_eq!(direct_children(pid)?, original);
    }

    restart_without_layout(&mut scenario, &config)?;
    wait_views(&scenario, 3)?;
    scenario.switch_view(2)?;
    assert_eq!(direct_children(pid)?, original);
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

// Some Linux kernels omit /proc/<pid>/task/<pid>/children. Match the
// exact PPid field in that case, just as ManagedChild does for ownership.
fn direct_children(pid: u32) -> TestResult<Vec<u32>> {
    match fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
        Ok(list) => {
            return Ok(list
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<_, _>>()?)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }

    let parent = format!("PPid:\t{pid}");
    let mut children = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Ok(child) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let status = match fs::read(entry.path().join("status")) {
            Ok(status) => status,
            // Processes can exit between enumeration and observation.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if status
            .split(|&b| b == b'\n')
            .any(|line| line == parent.as_bytes())
        {
            children.push(child);
        }
    }
    fs::metadata(format!("/proc/{pid}"))?;
    Ok(children)
}

// Read only this WM's direct children. Multiple instances of the same binary
// have distinct arguments, so killing by executable name would fail the test.
fn sleep_pids(scenario: &Scenario, seconds: &[u32]) -> TestResult<Vec<u32>> {
    let pid = scenario.wm().id();
    scenario.wait("exact set of foreground children", |_| {
        let list = direct_children(pid)?;
        if list.len() != seconds.len() {
            return Ok(None);
        }
        let mut result = vec![0; seconds.len()];
        for child in list {
            let Ok(cmd) = fs::read(format!("/proc/{child}/cmdline")) else {
                return Ok(None);
            };
            let matches = |n: &u32| cmd == format!("sleep\0{n}\0").as_bytes();
            let Some(slot) = seconds.iter().position(matches) else {
                return Ok(None);
            };
            result[slot] = child;
        }
        Ok((!result.contains(&0)).then_some(result))
    })
}

fn with_managed(views: u32, managed: &str) -> String {
    format!(
        "[general]\nview_count = {views}\n[autostart]\n\
         commands = [[\"sleep\", \"120\"]]\nmanaged = {managed}\n"
    )
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn managed_reloads_diff_argv_and_restart_replaces_only_managed_children() -> TestResult<()> {
    let config = with_managed(3, r#"[["sleep", "121"], ["sleep", "122"]]"#);
    let mut scenario = Scenario::start(&config)?;
    let original = sleep_pids(&scenario, &[120, 121, 122])?;

    let reordered = with_managed(4, r#"[["sleep", "122"], ["sleep", "121"]]"#);
    scenario.write_config(&reordered)?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    assert_eq!(sleep_pids(&scenario, &[120, 121, 122])?, original);

    scenario.write_config(&with_managed(3, "true"))?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 3)?;
    assert_eq!(sleep_pids(&scenario, &[120, 121, 122])?, original);

    let changed = reordered.replace("122", "123");
    scenario.write_config(&changed)?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    let updated = sleep_pids(&scenario, &[120, 121, 123])?;
    assert_eq!(updated[..2], original[..2]);
    assert_ne!(updated[2], original[2]);

    restart_without_layout(&mut scenario, &changed)?;
    let restarted = sleep_pids(&scenario, &[120, 121, 123])?;
    assert_eq!(restarted[0], original[0]);
    assert_ne!(restarted[1], updated[1]);
    assert_ne!(restarted[2], updated[2]);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn managed_removal_and_shutdown_stop_only_owned_children() -> TestResult<()> {
    let config = format!("{CONFIG}managed = [[\"sleep\", \"121\"]]\n");
    let mut scenario = Scenario::start(&config)?;
    let first = sleep_pids(&scenario, &[121])?;
    scenario.write_config(&format!("{}managed = []\n", four_views()))?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    sleep_pids(&scenario, &[])?;

    scenario.write_config(&config)?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 3)?;
    let second = sleep_pids(&scenario, &[121])?;
    assert_ne!(first, second);
    scenario.wm().signal(Signal::TERM)?;
    let status = scenario
        .wm_mut()
        .wait_until(Deadline::new(Duration::from_secs(5)))?
        .ok_or("Maverick did not shut down")?;
    assert!(status.success());
    let child = std::path::PathBuf::from(format!("/proc/{}", second[0]));
    scenario.wait("managed child exits with Maverick", |_| {
        Ok((!child.exists()).then_some(()))
    })?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_slow_stop_keeps_serving_x11_and_uses_the_latest_reload() -> TestResult<()> {
    use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags};

    let config = with_managed(3, r#"[["sleep", "121"]]"#);
    let scenario = Scenario::start(&config)?;
    let original = sleep_pids(&scenario, &[120, 121])?;
    let child = Pid::from_raw(original[1] as i32).ok_or("invalid child PID")?;
    let handle = pidfd_open(child, PidfdFlags::empty())?;
    pidfd_send_signal(&handle, Signal::STOP)?;
    let status = format!("/proc/{}/status", original[1]);
    scenario.wait("child is stopped", |_| {
        let state = fs::read_to_string(&status)?;
        Ok(state.contains("State:\tT").then_some(()))
    })?;

    // A stopped child cannot handle SIGTERM. The WM must apply the next
    // reload while that child still exists, before escalating on its deadline.
    scenario.write_config(&with_managed(4, r#"[["sleep", "122"]]"#))?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    scenario.write_config(&with_managed(3, r#"[["sleep", "123"]]"#))?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 3)?;
    assert_eq!(sleep_pids(&scenario, &[120, 121])?, original);
    let final_pids = sleep_pids(&scenario, &[120, 123])?;
    assert_eq!(final_pids[0], original[0]);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_managed_child_that_exits_is_retried_on_explicit_reload() -> TestResult<()> {
    use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags};

    let managed = r#"[["sleep", "121"]]"#;
    let scenario = Scenario::start(&with_managed(3, managed))?;
    let original = sleep_pids(&scenario, &[120, 121])?;
    let child = Pid::from_raw(original[1] as i32).ok_or("invalid child PID")?;
    let handle = pidfd_open(child, PidfdFlags::empty())?;
    pidfd_send_signal(&handle, Signal::TERM)?;
    scenario.switch_view(2)?;
    assert_eq!(sleep_pids(&scenario, &[120])?, &original[..1]);

    scenario.write_config(&with_managed(4, managed))?;
    accept(&scenario, "reload")?;
    wait_views(&scenario, 4)?;
    let updated = sleep_pids(&scenario, &[120, 121])?;
    assert_eq!(updated[0], original[0]);
    assert_ne!(updated[1], original[1]);
    Ok(())
}

fn ignored_signals(scenario: &Scenario) -> TestResult<String> {
    let status = fs::read_to_string(format!("/proc/{}/status", scenario.wm().id()))?;
    Ok(status
        .lines()
        .find(|line| line.starts_with("SigIgn:"))
        .ok_or("missing SigIgn in procfs")?
        .to_owned())
}

/// Use a disposable executable so the kernel itself rejects exec, without
/// fault injection or permission changes to the installed window manager.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn restart_rollback_keeps_ownership_input_and_managed_programs() -> TestResult<()> {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir()?;
    let exe = dir.path().join("maverick");
    fs::copy(release_wm_binary()?, &exe)?;
    let config = with_managed(3, r#"[["sleep", "121"]]"#);
    let mut scenario = Scenario::start_with(exe.clone(), Default::default(), &config)?;
    let window = scenario.create_managed(&ClientSpec::default())?;
    scenario.wait_active(window)?;
    let original = sleep_pids(&scenario, &[120, 121])?;
    let before = scenario.session()?;
    let check = scenario.supporting_check()?;
    let signals = ignored_signals(&scenario)?;
    let permissions = fs::metadata(&exe)?.permissions();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600))?;
    accept(&scenario, "restart")?;
    scenario.wait("kernel rejects exec", |_| {
        Ok(scenario
            .wm()
            .diagnostics()
            .contains("restart exec failed")
            .then_some(()))
    })?;
    fs::set_permissions(&exe, permissions)?;

    // A stale supporting-check property alone cannot prove ownership.
    assert!(
        scenario.wm_mut().try_wait()?.is_none(),
        "exec error killed the WM"
    );
    assert!(oracle::wm_present(scenario.connection(), scenario.root())?);
    assert_eq!(scenario.supporting_check()?, check);
    assert_eq!(ignored_signals(&scenario)?, signals);
    assert_eq!(scenario.instances(), 1);
    assert!(before.differences(&scenario.session()?).is_empty());
    let recovered = sleep_pids(&scenario, &[120, 121])?;
    assert_eq!(original[0], recovered[0]);
    assert!(oracle::property_cardinals(
        scenario.connection(),
        scenario.root(),
        b"_MAVERICK_RESTART"
    )?
    .is_empty());

    scenario.chord(&[0xffeb, u32::from(b'2')])?;
    scenario.wait("passive grabs still select View 2", |_| {
        Ok((scenario.desktop()? == Some(1)).then_some(()))
    })?;
    scenario.switch_view(1)?;
    scenario.create_managed(&ClientSpec::default())?;
    accept(&scenario, "reload")?;
    scenario.restart_by(|s| accept(s, "restart"))?;
    let restarted = sleep_pids(&scenario, &[120, 121])?;
    assert_eq!(original[0], restarted[0]);
    assert_ne!(recovered[1], restarted[1]);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn restart_rollback_survives_unlinked_executable() -> TestResult<()> {
    let dir = tempfile::tempdir()?;
    let exe = dir.path().join("maverick");
    fs::copy(release_wm_binary()?, &exe)?;
    let mut scenario = Scenario::start_with(exe.clone(), Default::default(), CONFIG)?;
    let window = scenario.create_managed(&ClientSpec::default())?;
    scenario.wait_active(window)?;
    fs::remove_file(&exe)?;
    scenario.restart_by(|s| accept(s, "restart"))?;
    scenario.wait_active(window)?;
    scenario.create_managed(&ClientSpec::default())?;
    Ok(())
}

/// Run the same workload in CI and longer local campaigns. Use a managed
/// child only so even a long campaign leaves no ordinary sleep behind.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn restart_stress_preserves_focus_fullscreen_and_descriptor_count() -> TestResult<()> {
    let cycles = match std::env::var("MAVERICK_STRESS_CYCLES") {
        Ok(value) => value.parse::<usize>()?,
        Err(std::env::VarError::NotPresent) => 5,
        Err(error) => return Err(error.into()),
    };
    if !(1..=10_000).contains(&cycles) {
        return Err("MAVERICK_STRESS_CYCLES must be in 1..=10000".into());
    }
    let config = format!("{CONFIG}managed = [[\"sleep\", \"3600\"]]\n");
    let mut scenario = Scenario::start(&config)?;
    let anchor = scenario.create_managed(&ClientSpec::default())?;
    scenario.wait_focus(anchor)?;
    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    let fds = format!("/proc/{}/fd", scenario.wm().id());
    let mut child = sleep_pids(&scenario, &[3600])?;
    let baseline = fs::read_dir(&fds)?.count();

    for cycle in 0..cycles {
        let other = scenario.create_managed(&ClientSpec::default())?;
        scenario.wait_focus(other)?;
        client::send_active_window(scenario.connection(), scenario.root(), anchor)?;
        scenario.wait_focus(anchor)?;
        client::send_wm_state(
            scenario.connection(),
            scenario.root(),
            anchor,
            1,
            fullscreen,
            None,
        )?;
        scenario.wait("enter fullscreen", |c| {
            Ok(oracle::state_atoms(c, anchor)?
                .contains(&fullscreen)
                .then_some(()))
        })?;

        let views = 4 - (cycle % 2) as u32;
        scenario
            .write_config(&config.replace("view_count = 3", &format!("view_count = {views}")))?;
        accept(&scenario, "reload")?;
        wait_views(&scenario, views)?;
        assert_eq!(sleep_pids(&scenario, &[3600])?, child, "reload {cycle}");
        let before = scenario.session()?;
        scenario.restart_by(|s| accept(s, "restart"))?;
        scenario.wait_active(anchor)?;
        scenario.wait_focus(anchor)?;
        let differences = before.differences(&scenario.session()?);
        assert!(differences.is_empty(), "restart {cycle}: {differences:?}");
        assert!(oracle::state_atoms(scenario.connection(), anchor)?.contains(&fullscreen));
        let next = sleep_pids(&scenario, &[3600])?;
        assert_ne!(child, next, "restart {cycle}");
        child = next;
        assert_eq!(fs::read_dir(&fds)?.count(), baseline, "restart {cycle}");

        client::send_wm_state(
            scenario.connection(),
            scenario.root(),
            anchor,
            0,
            fullscreen,
            None,
        )?;
        scenario.wait("leave fullscreen", |c| {
            Ok((!oracle::state_atoms(c, anchor)?.contains(&fullscreen)).then_some(()))
        })?;
        client::destroy(scenario.connection(), other)?;
        scenario.wait_unmanaged(other)?;
        scenario.wait_focus(anchor)?;
    }
    assert_eq!(scenario.instances(), cycles + 1);
    eprintln!("{cycles} reload/restart cycles completed with {baseline} open descriptors");
    Ok(())
}
