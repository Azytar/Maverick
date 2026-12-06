//! Floating, transient, dock and presentation-state behaviour.
//!
//! Windows are real X11 clients; observations come from `QueryTree`,
//! `GetGeometry`, `GetWindowAttributes` and root/window properties.

use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::Window;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
honor_initial_state = true

[autostart]
commands = []
";

fn client_at(scenario: &Scenario, x: i16, y: i16) -> TestResult<Window> {
    scenario.create_managed(&ClientSpec {
        x,
        y,
        width: 400,
        height: 300,
        ..ClientSpec::default()
    })
}

fn geometry(scenario: &Scenario, window: Window) -> TestResult<(i16, i16, u16, u16)> {
    let reply = oracle::geometry(scenario.connection(), window)?;
    Ok((reply.x, reply.y, reply.width, reply.height))
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_transient_stays_above_its_parent_and_an_unrelated_tile() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let parent = client_at(&scenario, 40, 40)?;
    let dialog = scenario.create_managed(&ClientSpec {
        x: 60,
        y: 60,
        transient_for: Some(parent),
        ..ClientSpec::default()
    })?;
    client::send_active_window(scenario.connection(), scenario.root(), parent)?;
    scenario.wait_active(parent)?;
    let snapshot = scenario.snapshot()?;
    assert_eq!(
        snapshot.above(dialog, parent),
        Some(true),
        "the transient is not above its focused parent"
    );

    let unrelated = client_at(&scenario, 80, 80)?;
    client::send_active_window(scenario.connection(), scenario.root(), unrelated)?;
    scenario.wait_active(unrelated)?;
    let snapshot = scenario.snapshot()?;
    assert!(snapshot.managed.contains(&unrelated));
    assert_eq!(
        snapshot.above(dialog, parent),
        Some(true),
        "focusing an unrelated tile detached the transient from its parent"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_dock_strut_shrinks_the_workarea_and_tiling() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let window = client_at(&scenario, 40, 40)?;
    let dock = client::create_dock(scenario.connection(), scenario.root(), 800, 24)?;

    scenario.wait("the strut reaches _NET_WORKAREA", |connection| {
        let workarea = oracle::property_cardinals(connection, scenario.root(), b"_NET_WORKAREA")?;
        Ok(
            if workarea.get(1).copied() == Some(24) && workarea.get(3).copied() == Some(576) {
                Some(())
            } else {
                None
            },
        )
    })?;
    scenario.wait("the tile respects the workarea", |connection| {
        let reply = oracle::geometry(connection, window)?;
        Ok(
            if reply.y >= 24 && i32::from(reply.y) + i32::from(reply.height) <= 600 {
                Some(())
            } else {
                None
            },
        )
    })?;

    client::destroy(scenario.connection(), dock)?;
    scenario.wait("the workarea returns after dock removal", |connection| {
        let workarea = oracle::property_cardinals(connection, scenario.root(), b"_NET_WORKAREA")?;
        Ok(
            if workarea.get(1).copied() == Some(0) && workarea.get(3).copied() == Some(600) {
                Some(())
            } else {
                None
            },
        )
    })?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn maximize_and_fullscreen_are_presented_then_restored() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;
    let normal = geometry(&scenario, window)?;
    assert!(
        normal.2 < 800 && normal.3 < 600,
        "the tile already filled the screen"
    );

    let vert = scenario.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")?;
    let horz = scenario.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")?;
    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;

    client::send_wm_state(connection, scenario.root(), window, 1, vert, Some(horz))?;
    scenario.wait("maximize covers the screen", |connection| {
        let reply = oracle::geometry(connection, window)?;
        Ok(
            if (reply.x, reply.y, reply.width, reply.height) == (0, 0, 800, 600) {
                Some(())
            } else {
                None
            },
        )
    })?;

    client::send_wm_state(connection, scenario.root(), window, 1, fullscreen, None)?;
    scenario.wait("fullscreen is published", |connection| {
        Ok(
            if oracle::state_atoms(connection, window)?.contains(&fullscreen) {
                Some(())
            } else {
                None
            },
        )
    })?;
    assert_eq!(geometry(&scenario, window)?, (0, 0, 800, 600));

    // Leaving fullscreen returns to the maximized presentation, not to a
    // half-applied mix.
    client::send_wm_state(connection, scenario.root(), window, 0, fullscreen, None)?;
    scenario.wait("fullscreen leaves but maximize remains", |connection| {
        let states = oracle::state_atoms(connection, window)?;
        Ok(
            if !states.contains(&fullscreen) && states.contains(&vert) && states.contains(&horz) {
                Some(())
            } else {
                None
            },
        )
    })?;

    for state in [vert, horz] {
        client::send_wm_state(connection, scenario.root(), window, 0, state, None)?;
    }
    scenario.wait("the original tile geometry returns", |connection| {
        let reply = oracle::geometry(connection, window)?;
        Ok(
            if (reply.x, reply.y, reply.width, reply.height)
                == (normal.0, normal.1, normal.2, normal.3)
            {
                Some(())
            } else {
                None
            },
        )
    })?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_configure_request_does_not_move_a_tiled_sibling() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let first = client_at(&scenario, 40, 40)?;
    let second = client_at(&scenario, 80, 80)?;
    let sibling_before = geometry(&scenario, second)?;

    client::configure(scenario.connection(), first, 300, 200, 120, 90)?;
    // The WM may honour or override the request for the target, but a sibling's
    // geometry must not depend on it.
    scenario.round_trip()?;
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(geometry(&scenario, second)?, sibling_before);
    assert!(oracle::mapped(scenario.connection(), first)?);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn unmap_and_remap_returns_the_client_to_management() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;

    client::unmap(connection, window)?;
    scenario.wait_unmanaged(window)?;
    client::map(connection, window)?;
    scenario.wait_managed(window)?;
    assert!(oracle::mapped(connection, window)?);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn destroying_a_floating_client_leaves_tiles_intact() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let tile = client_at(&scenario, 40, 40)?;
    let dialog = scenario.create_managed(&ClientSpec {
        x: 60,
        y: 60,
        transient_for: Some(tile),
        ..ClientSpec::default()
    })?;
    let before = geometry(&scenario, tile)?;
    client::destroy(scenario.connection(), dialog)?;
    scenario.wait_unmanaged(dialog)?;
    scenario.wait("the tile geometry is unchanged", |connection| {
        let reply = oracle::geometry(connection, tile)?;
        Ok(if (reply.x, reply.y, reply.width, reply.height) == before {
            Some(())
        } else {
            None
        })
    })?;
    Ok(())
}
