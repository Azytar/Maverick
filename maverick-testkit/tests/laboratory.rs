//! The laboratory itself: an isolated server, a real handshake, and cleanup.
//!
//! Ignored by default so the offline suite never needs Xvfb; the X11 suite runs
//! it with `--ignored`.

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::X11Laboratory;
use x11rb::connection::Connection;

#[test]
#[ignore = "requires Xvfb"]
fn the_laboratory_hands_out_an_isolated_display() -> TestResult<()> {
    let laboratory = X11Laboratory::start()?;
    assert!(
        laboratory.display().starts_with(':'),
        "display was not a private X display: {}",
        laboratory.display()
    );
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;
    let window = client::create_client(&connection, root, &ClientSpec::default())?;
    assert!(oracle::mapped(&connection, window)?);
    let geometry = oracle::geometry(&connection, window)?;
    assert_eq!((geometry.width, geometry.height), (400, 300));
    Ok(())
}

#[test]
#[ignore = "requires Xvfb"]
fn two_laboratories_do_not_share_a_display() -> TestResult<()> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let first = X11Laboratory::start()?;
    let second = X11Laboratory::start()?;
    assert_ne!(first.display(), second.display());
    let first_connection = first.connect()?;
    let second_connection = second.connect()?;
    let first_root = first_connection.setup().roots[first.screen()].root;
    let second_root = second_connection.setup().roots[second.screen()].root;

    // A property written on one server must be invisible on the other. Root
    // window ids are per-server and coincidentally equal, so they are not the
    // isolation evidence.
    let first_marker = first_connection
        .intern_atom(false, b"MAVERICK_TEST_ISOLATION")?
        .reply()?
        .atom;
    let second_marker = second_connection
        .intern_atom(false, b"MAVERICK_TEST_ISOLATION")?
        .reply()?
        .atom;
    first_connection
        .change_property8(
            PropMode::REPLACE,
            first_root,
            first_marker,
            AtomEnum::STRING,
            b"first-server",
        )?
        .check()?;
    let observed = second_connection
        .get_property(false, second_root, second_marker, AtomEnum::STRING, 0, 16)?
        .reply()?;
    assert!(
        observed.value.is_empty(),
        "the second server saw a property written on the first"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb"]
fn concurrent_laboratories_are_independent() -> TestResult<()> {
    let workers: Vec<_> = (0..2)
        .map(|index| {
            std::thread::spawn(move || -> Result<String, String> {
                let run = || -> TestResult<String> {
                    let laboratory = X11Laboratory::start()?;
                    let connection = laboratory.connect()?;
                    let root = connection.setup().roots[laboratory.screen()].root;
                    let window = client::create_client(&connection, root, &ClientSpec::default())?;
                    assert!(oracle::mapped(&connection, window)?);
                    // Keep the laboratory alive until the observation is done.
                    Ok(format!("{index}:{}", laboratory.display()))
                };
                run().map_err(|error| error.to_string())
            })
        })
        .collect();
    let mut displays = Vec::new();
    for worker in workers {
        displays.push(worker.join().expect("worker panicked")?);
    }
    displays.sort();
    displays.dedup();
    assert_eq!(
        displays.len(),
        2,
        "laboratories shared a display: {displays:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb"]
fn dropping_a_laboratory_removes_its_server_and_socket() -> TestResult<()> {
    use std::path::Path;

    let laboratory = X11Laboratory::start()?;
    let display = laboratory.display().to_string();
    let number = display.trim_start_matches(':');
    let socket = format!("/tmp/.X11-unix/X{number}");
    assert!(Path::new(&socket).exists(), "Xvfb did not create {socket}");
    let connection = laboratory.connect()?;
    assert!(connection.setup().roots[laboratory.screen()].root != 0);
    drop(laboratory);
    // The server owned the socket; it must tear it down rather than leave a
    // stale endpoint behind. Poll because teardown is asynchronous.
    maverick_testkit::Deadline::new(std::time::Duration::from_secs(10))
        .poll("Xvfb removes its socket", || {
            Ok::<_, ()>((!Path::new(&socket).exists()).then_some(()))
        })
        .map_err(|error| format!("{error:?}"))?;
    Ok(())
}

/// A root property that names a destroyed window is stale, not a WM.
///
/// The property is not a resource of the client that set it, so it can outlive
/// both the window and the process. EWMH 1.4 §WM Attributes makes the child's
/// own property the proof of liveness; the numeric XID alone proves nothing,
/// because the server reuses ids.
#[test]
#[ignore = "requires Xvfb"]
fn a_stale_supporting_check_is_not_a_window_manager() -> TestResult<()> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let laboratory = X11Laboratory::start()?;
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;
    let check = connection
        .intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")?
        .reply()?
        .atom;

    // Nothing was ever created with this id.
    let stale = connection.generate_id()?;
    connection
        .change_property32(PropMode::REPLACE, root, check, AtomEnum::WINDOW, &[stale])?
        .check()?;
    assert!(
        !oracle::wm_present(&connection, root)?,
        "a root property naming a nonexistent window was reported as a WM"
    );

    // A live child that points at itself is a WM by the EWMH contract.
    let live = client::create_client(&connection, root, &ClientSpec::default())?;
    connection
        .change_property32(PropMode::REPLACE, root, check, AtomEnum::WINDOW, &[live])?
        .check()?;
    connection
        .change_property32(PropMode::REPLACE, live, check, AtomEnum::WINDOW, &[live])?
        .check()?;
    assert!(oracle::wm_present(&connection, root)?);

    // A live child that does not self-reference is not a WM.
    connection
        .change_property32(PropMode::REPLACE, live, check, AtomEnum::WINDOW, &[root])?
        .check()?;
    assert!(
        !oracle::wm_present(&connection, root)?,
        "a child without the self-reference was reported as a WM"
    );

    // Destroying the child makes the root property stale again, even though
    // the numeric value is unchanged.
    connection.destroy_window(live)?.check()?;
    connection
        .change_property32(PropMode::REPLACE, root, check, AtomEnum::WINDOW, &[live])?
        .check()?;
    assert!(
        !oracle::wm_present(&connection, root)?,
        "a destroyed check window was reported as a WM"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb"]
fn a_window_manager_that_exits_is_reported_as_missing() -> TestResult<()> {
    use maverick_testkit::scenario::Scenario;

    // `/bin/true` is a valid executable but never publishes a supporting WM
    // check, so readiness must time out with diagnostics instead of passing.
    let result = Scenario::start_with(
        std::path::PathBuf::from("/bin/true"),
        maverick_testkit::LaboratoryOptions::default(),
        "[general]\nfocus_mouse = false\n",
    );
    match result {
        Ok(_) => Err("a non-window-manager was accepted".into()),
        Err(error) => {
            let message = error.to_string();
            assert!(
                message.contains("supporting check"),
                "unexpected readiness error: {message}"
            );
            Ok(())
        }
    }
}
