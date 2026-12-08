//! Control-socket behaviour over the real Unix socket.
//!
//! The socket is reached through the private `XDG_RUNTIME_DIR` of the scenario's
//! laboratory, never through the developer's session. Receipts are checked as
//! receipts; the X11 effect is checked separately through the oracle.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use maverick_testkit::client::{ClientSpec, TestResult};
use maverick_testkit::scenario::Scenario;
use maverick_testkit::x11::release_wm_binary;
use maverick_testkit::Deadline;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false

[autostart]
commands = []
";

const READ_TIMEOUT: Duration = Duration::from_secs(10);

fn profile_is_control(binary: &Path) -> TestResult<()> {
    let output = Command::new(binary).arg("--build-profile").output()?;
    let profile = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if profile == "control" {
        Ok(())
    } else {
        Err(format!(
            "{} reports profile {profile:?}; build it with --features control-ipc",
            binary.display()
        )
        .into())
    }
}

fn session_id() -> String {
    format!(
        "native-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
    )
}

fn read_line(reader: &mut BufReader<UnixStream>) -> TestResult<String> {
    let mut line = String::new();
    let read = reader.read_line(&mut line)?;
    if read == 0 {
        return Err("control socket closed before a reply".into());
    }
    Ok(line.trim_end().to_string())
}

fn send(stream: &mut UnixStream, text: &str) -> TestResult<()> {
    stream.write_all(text.as_bytes())?;
    stream.flush()?;
    Ok(())
}

/// Errors that mean "the socket is between generations", not a broken test.
///
/// During a restart the old instance closes its socket and the replacement
/// binds a new one; a connection made in that window can be refused, reset, or
/// accepted and then closed before a reply. The caller's deadline still bounds
/// the retries, and the generation check decides success.
fn is_transient(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::BrokenPipe
    )
}

fn connect_once(socket: &Path) -> std::io::Result<(UnixStream, BufReader<UnixStream>)> {
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    let writer = stream.try_clone()?;
    Ok((writer, BufReader::new(stream)))
}

fn connect(socket: &Path) -> TestResult<(UnixStream, BufReader<UnixStream>)> {
    Deadline::new(Duration::from_secs(10))
        .poll("control socket accepts a connection", || {
            match connect_once(socket) {
                Ok(pair) => Ok(Some(pair)),
                // Restart deliberately closes and rebinds the socket; those
                // errors mean "not yet", and the deadline still bounds them.
                Err(error) if is_transient(&error) => Ok(None),
                Err(error) => Err(error),
            }
        })
        .map_err(|error| format!("{error:?}").into())
}

/// One `identify` exchange on a fresh connection.
///
/// Unlike the main [`connect`] path this returns the raw IO error, so the
/// restart wait can distinguish a socket being rebound from a real failure.
fn identify_once(socket: &Path) -> std::io::Result<String> {
    let (mut writer, mut reader) = connect_once(socket)?;
    writer.write_all(b"identify\n")?;
    writer.flush()?;
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "control socket closed before identify",
        ));
    }
    Ok(line.trim_end().to_string())
}

#[test]
#[ignore = "requires Xvfb and a control-ipc release Maverick binary"]
fn control_socket_answers_limits_restarts_and_shuts_down() -> TestResult<()> {
    let binary = release_wm_binary()?;
    profile_is_control(&binary)?;
    let session = session_id();
    let mut scenario = Scenario::start_with_args(
        binary,
        maverick_testkit::LaboratoryOptions::default(),
        CONFIG,
        &["--session-id", &session],
    )?;

    let socket = scenario
        .laboratory()
        .environment()
        .runtime()
        .join("maverick")
        .join(&session)
        .join("control.sock");
    Deadline::new(Duration::from_secs(10))
        .poll("control socket is created", || {
            Ok::<_, ()>(socket.exists().then_some(()))
        })
        .map_err(|error| format!("{error:?}"))?;

    let (mut writer, mut reader) = connect(&socket)?;

    send(&mut writer, "ping\n")?;
    let pong = read_line(&mut reader)?;
    assert!(pong.starts_with("pong"), "unexpected ping reply: {pong}");

    send(&mut writer, "identify\n")?;
    let identity = read_line(&mut reader)?;
    assert!(
        identity.contains(&session),
        "identity lost the session id: {identity}"
    );
    assert!(
        identity.contains("wm_generation"),
        "identity has no process generation: {identity}"
    );

    // The WM answers queries from live X11 state, and a client it manages is
    // visible in that answer.
    let window = scenario.create_managed(&ClientSpec::default())?;
    send(&mut writer, "query tree\n")?;
    let tree = read_line(&mut reader)?;
    assert!(tree.contains("monitors"), "unexpected query reply: {tree}");

    // A malformed command is refused without killing the connection.
    send(&mut writer, "definitely-not-a-command\n")?;
    let error = read_line(&mut reader)?;
    assert!(
        error.starts_with("error"),
        "malformed input was accepted: {error}"
    );
    send(&mut writer, "ping\n")?;
    assert!(read_line(&mut reader)?.starts_with("pong"));

    // An over-long unterminated line is bounded rather than buffered forever.
    send(&mut writer, &"a".repeat(70_000))?;
    send(&mut writer, "\n")?;
    let error = read_line(&mut reader)?;
    assert!(
        error.starts_with("error"),
        "oversized line was accepted: {error}"
    );

    // The server must still be usable after the refusal; reconnect so the
    // check does not depend on whether that connection was kept.
    drop(reader);
    drop(writer);
    let (mut writer, mut reader) = connect(&socket)?;
    send(&mut writer, "ping\n")?;
    assert!(read_line(&mut reader)?.starts_with("pong"));

    assert!(scenario.snapshot()?.managed.contains(&window));

    // Restart keeps the session and the X11 client, but starts a new process
    // generation. The handoff is checked through the same socket path.
    let before_restart = identity;
    send(&mut writer, "restart\n")?;
    let receipt = read_line(&mut reader)?;
    assert!(receipt.starts_with("ok"), "restart was refused: {receipt}");
    drop(reader);
    drop(writer);
    // `restart` is acknowledged when enqueued, not when the re-exec has
    // finished, so the generation is waited for rather than assumed.
    let after_restart = Deadline::new(Duration::from_secs(15))
        .poll(
            "restart publishes a new generation",
            || -> TestResult<Option<String>> {
                let identity = match identify_once(&socket) {
                    Ok(identity) => identity,
                    Err(error) if is_transient(&error) => return Ok(None),
                    Err(error) => return Err(error.into()),
                };
                if identity == before_restart {
                    Ok(None)
                } else {
                    Ok(Some(identity))
                }
            },
        )
        .map_err(|error| format!("{error:?}"))?;
    assert!(
        after_restart.contains(&session),
        "restart changed the session id"
    );
    let (mut writer, mut reader) = connect(&socket)?;
    scenario.wait_managed(window)?;
    assert!(scenario.snapshot()?.managed.contains(&window));
    assert!(maverick_testkit::oracle::mapped(
        scenario.connection(),
        window
    )?);

    send(&mut writer, "quit\n")?;
    let receipt = read_line(&mut reader)?;
    assert!(receipt.starts_with("ok"), "quit was refused: {receipt}");
    drop(reader);
    drop(writer);

    let status = scenario
        .wm_mut()
        .wait_until(Deadline::new(Duration::from_secs(10)))?;
    assert!(status.is_some(), "the WM did not exit after quit");
    Deadline::new(Duration::from_secs(10))
        .poll("control socket is removed", || {
            Ok::<_, ()>((!socket.exists()).then_some(()))
        })
        .map_err(|error| format!("{error:?}"))?;
    Ok(())
}

/// Weighted row actions through the control socket, checked against X11
/// geometry: the column budget is conserved, a resize is vertical only, and
/// equalize/reset return to the balanced partition.
#[test]
#[ignore = "requires Xvfb and a control-profile release binary"]
fn row_actions_over_control_conserve_the_column_budget() -> TestResult<()> {
    use maverick_testkit::oracle;

    let binary = release_wm_binary()?;
    profile_is_control(&binary)?;
    let session = session_id();
    let scenario = Scenario::start_with_args(
        binary,
        maverick_testkit::LaboratoryOptions::default(),
        CONFIG,
        &["--session-id", &session],
    )?;
    let socket = scenario
        .laboratory()
        .environment()
        .runtime()
        .join("maverick")
        .join(&session)
        .join("control.sock");
    Deadline::new(Duration::from_secs(10))
        .poll("control socket is created", || {
            Ok::<_, ()>(socket.exists().then_some(()))
        })
        .map_err(|error| format!("{error:?}"))?;
    let (mut writer, mut reader) = connect(&socket)?;

    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;

    let geom = |window| -> TestResult<(i16, i16, u16, u16)> {
        let g = oracle::geometry(scenario.connection(), window)?;
        Ok((g.x, g.y, g.width, g.height))
    };
    let rows = |windows: [u32; 3]| -> TestResult<[(i16, i16, u16, u16); 3]> {
        Ok([geom(windows[0])?, geom(windows[1])?, geom(windows[2])?])
    };
    let balanced = |windows: [u32; 3]| -> TestResult<bool> {
        let g = rows(windows)?;
        let max = g.iter().map(|r| r.3).max().unwrap();
        let min = g.iter().map(|r| r.3).min().unwrap();
        Ok(max - min <= 1)
    };

    // The WM drains asynchronously: wait for each observable merge instead of
    // assuming a round trip means the queued command has run.
    send(&mut writer, "dispatch collapse_column\n")?;
    assert!(read_line(&mut reader)?.starts_with("ok"));
    scenario.wait("two rows share a column", |_| {
        Ok((geom(b)?.0 == geom(c)?.0).then_some(()))
    })?;
    send(&mut writer, "dispatch collapse_column\n")?;
    assert!(read_line(&mut reader)?.starts_with("ok"));
    scenario.wait("three rows share a column", |_| {
        Ok((geom(a)?.0 == geom(b)?.0).then_some(()))
    })?;

    let before = rows([a, b, c])?;
    let total: u32 = before.iter().map(|g| u32::from(g.3)).sum();
    let max = before.iter().map(|g| g.3).max().unwrap();
    assert!(
        balanced([a, b, c])?,
        "uniform rows are not balanced: {before:?}"
    );

    send(&mut writer, "dispatch resize_row:10\n")?;
    assert!(read_line(&mut reader)?.starts_with("ok"));
    scenario.wait("the focused row grows", |_| {
        Ok((rows([a, b, c])?.iter().map(|g| g.3).max().unwrap() > max).then_some(()))
    })?;
    let grown = rows([a, b, c])?;
    assert_eq!(
        grown.iter().map(|g| u32::from(g.3)).sum::<u32>(),
        total,
        "a row resize changed the column budget: {grown:?}"
    );
    for (old, new) in before.iter().zip(&grown) {
        assert_eq!(
            old.0, new.0,
            "a vertical resize moved the camera: {old:?} -> {new:?}"
        );
    }

    send(&mut writer, "dispatch equalize_rows\n")?;
    assert!(read_line(&mut reader)?.starts_with("ok"));
    scenario.wait("equalize balances every row", |_| {
        Ok(balanced([a, b, c])?.then_some(()))
    })?;

    send(&mut writer, "dispatch resize_row:20\n")?;
    assert!(read_line(&mut reader)?.starts_with("ok"));
    scenario.wait("a row grows again", |_| {
        Ok((!balanced([a, b, c])?).then_some(()))
    })?;
    send(&mut writer, "dispatch reset_row_height\n")?;
    assert!(read_line(&mut reader)?.starts_with("ok"));
    scenario.wait("reset restores the neutral weight", |_| {
        Ok(balanced([a, b, c])?.then_some(()))
    })?;
    Ok(())
}
