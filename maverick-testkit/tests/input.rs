//! Input, focus and window-hints behaviour on a live X server.
//!
//! Every check observes the server (real focus, `_NET_ACTIVE_WINDOW`, geometry,
//! `_NET_WM_STATE`) rather than asking Maverick to describe itself. The XTEST
//! cases are kept separate from the EWMH cases: they exercise different routes
//! and are not substitutes for each other.

use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::{ConnectionExt as _, Window};

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
honor_initial_state = true

[autostart]
commands = []

[[keybindings]]
key = \"Mod4+1\"
action = \"view:1\"

[[keybindings]]
key = \"Mod4+2\"
action = \"view:2\"

[[keybindings]]
key = \"Mod4+3\"
action = \"view:3\"
";

const SUPER_L: u32 = 0xffeb;
const MOD4: u16 = 0x40;

fn client_at(scenario: &Scenario, x: i16, y: i16) -> TestResult<Window> {
    scenario.create_managed(&ClientSpec {
        x,
        y,
        width: 400,
        height: 300,
        ..ClientSpec::default()
    })
}

fn request_focus(scenario: &Scenario, window: Window) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)
}

fn focused(scenario: &Scenario, window: Window) -> TestResult<bool> {
    Ok(scenario.active()? == Some(window) && scenario.focus()? == window)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn input_false_is_never_focused_and_true_restores_eligibility() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;
    let peer = client_at(&scenario, 60, 60)?;

    // Request focus on the peer first so a refusal is observable as "unchanged".
    request_focus(&scenario, peer)?;
    scenario.wait_active(peer)?;

    client::declare_input(connection, window, Some(false))?;
    request_focus(&scenario, window)?;
    // Give the WM a real chance to (wrongly) focus it before asserting.
    scenario.round_trip()?;
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !focused(&scenario, window)?,
        "an input=False window received focus"
    );
    assert!(focused(&scenario, peer)?, "the refusal disturbed the peer");

    // The same client, re-declaring True, must become focusable: eligibility is
    // re-derived, not latched from the first declaration.
    client::declare_input(connection, window, Some(true))?;
    request_focus(&scenario, window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn missing_or_withdrawn_input_hints_use_the_default() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;

    // Hints present without the InputHint bit: ICCCM's focusable default.
    client::declare_input(connection, window, None)?;
    request_focus(&scenario, window)?;
    scenario.wait_active(window)?;

    // The whole property removed is the same default.
    let peer = client_at(&scenario, 80, 80)?;
    request_focus(&scenario, peer)?;
    scenario.wait_active(peer)?;
    client::delete_wm_hints(connection, window)?;
    request_focus(&scenario, window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn destroying_the_focused_window_reconciles_focus() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let survivor = client_at(&scenario, 40, 40)?;
    let doomed = client_at(&scenario, 80, 80)?;
    request_focus(&scenario, doomed)?;
    scenario.wait_active(doomed)?;

    client::destroy(scenario.connection(), doomed)?;
    scenario.wait_unmanaged(doomed)?;
    scenario.wait_active(survivor)?;
    scenario.wait_focus(survivor)?;
    assert!(oracle::exists(scenario.connection(), survivor)?);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_window_destroyed_during_activation_does_not_wedge_the_wm() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let survivor = client_at(&scenario, 40, 40)?;
    let transient = client_at(&scenario, 80, 80)?;
    // Submit activation and destroy without waiting for the observation to settle.
    request_focus(&scenario, transient)?;
    client::destroy(scenario.connection(), transient)?;
    scenario.wait_unmanaged(transient)?;
    scenario.wait("the WM keeps serving requests", |connection| {
        Ok(if oracle::wm_present(connection, scenario.root())? {
            Some(())
        } else {
            None
        })
    })?;
    assert!(oracle::exists(scenario.connection(), survivor)?);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn xtest_chords_reach_the_installed_passive_grabs() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;

    let two = client::keycode_for_keysym(connection, u32::from(b'2'))?;
    assert!(
        !client::can_grab_key(connection, scenario.root(), two, MOD4)?,
        "the WM does not own the Mod4+2 passive grab"
    );

    client::chord(connection, &[SUPER_L, u32::from(b'2')])?;
    scenario.wait("XTEST selects view 2", |connection| {
        Ok(
            if oracle::current_desktop(connection, scenario.root())? == Some(1) {
                Some(())
            } else {
                None
            },
        )
    })?;
    client::chord(connection, &[SUPER_L, u32::from(b'1')])?;
    scenario.wait("XTEST selects view 1", |connection| {
        Ok(
            if oracle::current_desktop(connection, scenario.root())? == Some(0) {
                Some(())
            } else {
                None
            },
        )
    })?;

    // XTEST must not leave a modifier logically held.
    assert_eq!(client::modifier_mask(connection, scenario.root())?, 0);
    assert!(oracle::mapped(connection, window)?);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn xtest_after_fullscreen_keeps_reaching_the_wm() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;
    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(connection, scenario.root(), window, 1, fullscreen, None)?;
    scenario.wait("fullscreen geometry is applied", |connection| {
        let geometry = oracle::geometry(connection, window)?;
        Ok(
            if (geometry.x, geometry.y, geometry.width, geometry.height) == (0, 0, 800, 600) {
                Some(())
            } else {
                None
            },
        )
    })?;

    client::chord(connection, &[SUPER_L, u32::from(b'2')])?;
    scenario.wait("XTEST selects view 2 while fullscreen", |connection| {
        Ok(
            if oracle::current_desktop(connection, scenario.root())? == Some(1) {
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
fn a_client_cannot_steal_focus_from_a_fullscreen_peer() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let owner = client_at(&scenario, 40, 40)?;
    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    request_focus(&scenario, owner)?;
    scenario.wait_active(owner)?;
    client::send_wm_state(connection, scenario.root(), owner, 1, fullscreen, None)?;
    scenario.wait("owner is fullscreen", |connection| {
        Ok(
            if oracle::state_atoms(connection, owner)?.contains(&fullscreen) {
                Some(())
            } else {
                None
            },
        )
    })?;

    let unrelated = client_at(&scenario, 80, 80)?;
    // A direct focus request from an unrelated top-level must not take the
    // selection away from the fullscreen owner.
    client::set_input_focus(connection, unrelated)?;
    scenario.round_trip()?;
    scenario.wait(
        "the WM repairs focus to the fullscreen owner",
        |connection| {
            Ok(if connection.get_input_focus()?.reply()?.focus == owner {
                Some(())
            } else {
                None
            })
        },
    )?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_transient_is_focused_with_its_parent() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let parent = client_at(&scenario, 40, 40)?;
    let dialog = scenario.create_managed(&ClientSpec {
        x: 60,
        y: 60,
        transient_for: Some(parent),
        ..ClientSpec::default()
    })?;
    request_focus(&scenario, dialog)?;
    scenario.wait_active(dialog)?;

    // Focusing the parent keeps the transient above it.
    request_focus(&scenario, parent)?;
    scenario.wait_active(parent)?;
    scenario.wait("the transient stays above its parent", |connection| {
        let snapshot = oracle::snapshot(connection, scenario.root(), None)?;
        Ok(if snapshot.above(dialog, parent) == Some(true) {
            Some(())
        } else {
            None
        })
    })?;
    Ok(())
}

/// The root atom helper is exercised so the test file fails loudly if the atom
/// name ever changes on the product side.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn ewmh_atoms_are_published() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let _client = client_at(&scenario, 40, 40)?;
    let supported =
        oracle::property_atoms(scenario.connection(), scenario.root(), b"_NET_SUPPORTED")?;
    for name in [
        &b"_NET_SUPPORTING_WM_CHECK"[..],
        &b"_NET_CLIENT_LIST"[..],
        &b"_NET_CURRENT_DESKTOP"[..],
        &b"_NET_NUMBER_OF_DESKTOPS"[..],
        &b"_NET_ACTIVE_WINDOW"[..],
        &b"_NET_WM_STATE"[..],
        &b"_NET_WM_STATE_FULLSCREEN"[..],
    ] {
        let atom = client::atom(scenario.connection(), name)?;
        assert!(
            supported.contains(&atom),
            "{} is not declared in _NET_SUPPORTED",
            String::from_utf8_lossy(name)
        );
    }
    Ok(())
}

/// Drain this connection's queued events and answer whether a
/// `WM_PROTOCOLS` client message for `protocol` was among them.
///
/// Other events are discarded: these scenarios observe focus through the
/// server's root properties, not through their own event stream.
fn protocol_offer(
    connection: &maverick_testkit::Connection,
    wm_protocols: u32,
    protocol: u32,
) -> TestResult<bool> {
    for event in client::drain_events(connection)? {
        if let x11rb::protocol::Event::ClientMessage(message) = event {
            if message.type_ == wm_protocols && message.data.as_data32()[0] == protocol {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// A `WM_TAKE_FOCUS` declared after the window is already managed must reach
/// the focus path: the cache is invalidated by `PropertyNotify`, not frozen at
/// map time.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn wm_take_focus_declared_after_map_is_offered() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;
    let wm_protocols = scenario.atom(b"WM_PROTOCOLS")?;
    let take_focus = scenario.atom(b"WM_TAKE_FOCUS")?;

    client::set_wm_protocols(connection, window, &[b"WM_TAKE_FOCUS"])?;
    request_focus(&scenario, window)?;
    scenario.wait_active(window)?;
    scenario.wait("WM_TAKE_FOCUS offer", |connection| {
        Ok(protocol_offer(connection, wm_protocols, take_focus)?.then_some(()))
    })?;
    Ok(())
}

/// The same for `WM_DELETE_WINDOW`: a close request must be cooperative once
/// the client declares the protocol after mapping, and must leave the window
/// alive (a `KillClient` fallback would not).
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn wm_delete_window_declared_after_map_is_used_for_close() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;
    let wm_protocols = scenario.atom(b"WM_PROTOCOLS")?;
    let delete = scenario.atom(b"WM_DELETE_WINDOW")?;

    client::set_wm_protocols(connection, window, &[b"WM_DELETE_WINDOW"])?;
    client::send_close_window(connection, scenario.root(), window)?;
    scenario.wait("WM_DELETE_WINDOW request", |connection| {
        Ok(protocol_offer(connection, wm_protocols, delete)?.then_some(()))
    })?;
    assert!(
        oracle::exists(connection, window)?,
        "a cooperative close destroyed the client"
    );
    Ok(())
}

/// Withdrawing `WM_TAKE_FOCUS` must stop offers. The focus request itself is
/// observed through `_NET_ACTIVE_WINDOW` first, so the negative result is read
/// after the path certainly ran; the short settle is the only timing
/// assumption and it is on the absence, not on a success.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn withdrawn_wm_take_focus_is_not_offered() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let connection = scenario.connection();
    let window = client_at(&scenario, 40, 40)?;
    let wm_protocols = scenario.atom(b"WM_PROTOCOLS")?;
    let take_focus = scenario.atom(b"WM_TAKE_FOCUS")?;

    client::set_wm_protocols(connection, window, &[b"WM_TAKE_FOCUS"])?;
    request_focus(&scenario, window)?;
    scenario.wait_active(window)?;
    scenario.wait("initial WM_TAKE_FOCUS offer", |connection| {
        Ok(protocol_offer(connection, wm_protocols, take_focus)?.then_some(()))
    })?;

    client::set_wm_protocols(connection, window, &[])?;
    scenario.round_trip()?;
    request_focus(&scenario, window)?;
    scenario.wait_active(window)?;
    scenario.round_trip()?;
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !protocol_offer(connection, wm_protocols, take_focus)?,
        "a withdrawn WM_TAKE_FOCUS was still offered"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_held_key_repeats_only_when_requested_and_release_rearms_it() -> TestResult<()> {
    use x11rb::protocol::xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;

    // Observe a harmless View change. Switch back externally during the hold
    // so a repeated action is visible even though view:2 is idempotent.
    let scenario = Scenario::start(
        r#"
[general]
inherit_keybindings = true
[[keybindings]]
key = "a"
action = "view:2"
repeat = true
[[keybindings]]
key = "b"
action = "view:2"
repeat = false
"#,
    )?;
    let connection = scenario.connection();
    let wait_second = || {
        scenario.wait("shortcut selects View 2", |_| {
            Ok((scenario.desktop()? == Some(1)).then_some(()))
        })
    };
    for (key, repeats) in [(b'a', true), (b'b', false)] {
        let sym = u32::from(key);
        let code = client::keycode_for_keysym(connection, sym)?;
        scenario.switch_view(1)?;
        connection
            .xtest_fake_input(KEY_PRESS_EVENT, code, 0, x11rb::NONE, 0, 0, 0)?
            .check()?;
        wait_second()?;
        scenario.switch_view(1)?;
        if repeats {
            wait_second()?;
        } else {
            std::thread::sleep(Duration::from_millis(1200));
            assert_eq!(scenario.desktop()?, Some(0), "the held key fired twice");
        }
        connection
            .xtest_fake_input(KEY_RELEASE_EVENT, code, 0, x11rb::NONE, 0, 0, 0)?
            .check()?;
        if !repeats {
            scenario.chord(&[sym])?;
            wait_second()?;
        }
    }
    Ok(())
}
