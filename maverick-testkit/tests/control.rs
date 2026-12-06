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

fn connect(socket: &Path) -> TestResult<(UnixStream, BufReader<UnixStream>)> {
    let stream = Deadline::new(Duration::from_secs(10))
        .poll("control socket accepts a connection", || {
            Ok::<_, std::io::Error>(match UnixStream::connect(socket) {
                Ok(stream) => Some(stream),
                Err(_) => None,
            })
        })
        .map_err(|error| format!("{error:?}"))?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    let writer = stream.try_clone()?;
    Ok((writer, BufReader::new(stream)))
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
                let (mut probe_writer, mut probe_reader) = connect(&socket)?;
                send(&mut probe_writer, "identify\n")?;
                let identity = read_line(&mut probe_reader)?;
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
