//! Native lifecycle scenarios: WM shutdown and client death.
//!
//! Ignored by default; the X11/lifecycle suite runs them against an isolated
//! Xvfb and a release Maverick binary.

use std::fs;
use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::x11::release_wm_binary;
use maverick_testkit::{Deadline, WaitError, X11Laboratory};
use x11rb::connection::Connection;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false

[autostart]
commands = []
";

fn wait(what: &str, mut probe: impl FnMut() -> Result<Option<()>, String>) -> Result<(), String> {
    let deadline = Deadline::new(Duration::from_secs(10));
    match deadline.poll(what, &mut probe) {
        Ok(()) => Ok(()),
        Err(WaitError::Timeout(timeout)) => Err(timeout.to_string()),
        Err(WaitError::Probe(error)) => Err(error),
    }
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn the_wm_exits_within_the_deadline_when_terminated() -> TestResult<()> {
    let binary = release_wm_binary()?;
    let laboratory = X11Laboratory::start()?;
    let config = laboratory.environment().root().join("maverick.toml");
    fs::write(&config, CONFIG)?;
    let mut wm = laboratory.launch_wm(&binary, &config)?;
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;

    wait("WM startup", || {
        match oracle::wm_present(&connection, root) {
            Ok(true) => Ok(Some(())),
            Ok(false) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    })
    .map_err(|error| format!("{error}\n{}", wm.diagnostics()))?;

    wm.terminate(Deadline::new(Duration::from_secs(5)))?;
    assert!(
        wm.status().is_some(),
        "terminate returned without an exit status"
    );

    // The WM's supporting window must be gone, not merely unpublished.
    for window in oracle::property_windows(&connection, root, b"_NET_SUPPORTING_WM_CHECK")? {
        assert!(
            !oracle::exists(&connection, window)?,
            "the WM left supporting window {window:#x} behind"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_destroyed_client_leaves_the_managed_list() -> TestResult<()> {
    let binary = release_wm_binary()?;
    let laboratory = X11Laboratory::start()?;
    let config = laboratory.environment().root().join("maverick.toml");
    fs::write(&config, CONFIG)?;
    let wm = laboratory.launch_wm(&binary, &config)?;
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;

    wait("WM startup", || {
        match oracle::wm_present(&connection, root) {
            Ok(true) => Ok(Some(())),
            Ok(false) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    })
    .map_err(|error| format!("{error}\n{}", wm.diagnostics()))?;

    let window = client::create_client(&connection, root, &ClientSpec::default())?;
    wait("client is managed", || {
        match oracle::property_windows(&connection, root, b"_NET_CLIENT_LIST") {
            Ok(list) if list.contains(&window) => Ok(Some(())),
            Ok(_) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    })
    .map_err(|error| format!("{error}\n{}", wm.diagnostics()))?;

    client::destroy(&connection, window)?;
    wait(
        "client death is observed",
        || match oracle::property_windows(&connection, root, b"_NET_CLIENT_LIST") {
            Ok(list) if list.is_empty() => Ok(Some(())),
            Ok(_) => Ok(None),
            Err(error) => Err(error.to_string()),
        },
    )
    .map_err(|error| format!("{error}\n{}", wm.diagnostics()))?;
    Ok(())
}
