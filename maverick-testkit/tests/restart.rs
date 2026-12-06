//! Restart and reload contracts on a live X server.
//!
//! A restart is a re-exec, so continuity of the PID says nothing: these tests
//! observe the replacement instance through the X server and compare the
//! session it republishes with the one captured before the handoff. Every
//! window here is a real top-level client owned by the scenario; the oracle
//! reads only server state and root properties.

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::Window;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 3
gaps_outer = 8
gaps_inner = 4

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

[[keybindings]]
key = \"Mod4+Shift+r\"
action = \"restart\"

[[keybindings]]
key = \"Mod4+Control+r\"
action = \"reload\"
";

const SUPER_L: u32 = 0xffeb;
const SHIFT_L: u32 = 0xffe1;
const CONTROL_L: u32 = 0xffe3;
const RESTART: &[u32] = &[SUPER_L, SHIFT_L, b'r' as u32];
const RELOAD: &[u32] = &[SUPER_L, CONTROL_L, b'r' as u32];

fn client_at(scenario: &Scenario, x: i16, y: i16) -> TestResult<Window> {
    scenario.create_managed(&ClientSpec {
        x,
        y,
        width: 400,
        height: 300,
        ..ClientSpec::default()
    })
}

/// Restart and settle focus before the caller snapshots the session.
fn restart_and_settle(scenario: &mut Scenario, before: &oracle::SessionSnapshot) -> TestResult<()> {
    scenario.restart(RESTART)?;
    assert!(
        scenario.supporting_check()?.is_some(),
        "the replacement did not republish _NET_SUPPORTING_WM_CHECK"
    );
    if let Some(active) = before.active {
        scenario.wait_active(active)?;
    }
    if before.clients.contains(&before.focus) {
        scenario.wait_focus(before.focus)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn restart_preserves_membership_views_stacking_and_focus() -> TestResult<()> {
    let mut scenario = Scenario::start(CONFIG)?;
    let first = client_at(&scenario, 40, 40)?;
    let second = client_at(&scenario, 60, 60)?;

    // A client created while View 2 is selected must return to View 2, not to
    // whichever View happens to be current after the handoff.
    scenario.switch_view(2)?;
    let on_view_two = client_at(&scenario, 80, 80)?;
    scenario.switch_view(1)?;

    client::send_active_window(scenario.connection(), scenario.root(), second)?;
    scenario.wait_active(second)?;
    let before = scenario.session()?;

    restart_and_settle(&mut scenario, &before)?;
    let after = scenario.session()?;

    assert_eq!(
        before.differences(&after),
        Vec::<String>::new(),
        "restart changed observable session state\n{}",
        scenario.diagnostics()
    );
    for window in [first, second, on_view_two] {
        assert!(oracle::exists(scenario.connection(), window)?);
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn restart_preserves_fullscreen_and_floating_geometry() -> TestResult<()> {
    let mut scenario = Scenario::start(CONFIG)?;
    let tiled = client_at(&scenario, 40, 40)?;
    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(
        scenario.connection(),
        scenario.root(),
        tiled,
        1,
        fullscreen,
        None,
    )?;
    scenario.wait("fullscreen geometry is applied", |connection| {
        let geometry = oracle::geometry(connection, tiled)?;
        Ok(
            if (geometry.x, geometry.y, geometry.width, geometry.height) == (0, 0, 800, 600) {
                Some(())
            } else {
                None
            },
        )
    })?;

    let dialog = scenario.create_managed(&ClientSpec {
        x: 120,
        y: 90,
        width: 260,
        height: 140,
        transient_for: Some(tiled),
        ..ClientSpec::default()
    })?;
    let dialog_geometry = oracle::geometry(scenario.connection(), dialog)?;
    let before = scenario.session()?;

    restart_and_settle(&mut scenario, &before)?;
    let after = scenario.session()?;

    assert_eq!(
        before.differences(&after),
        Vec::<String>::new(),
        "restart changed fullscreen or floating presentation\n{}",
        scenario.diagnostics()
    );
    assert!(oracle::state_atoms(scenario.connection(), tiled)?.contains(&fullscreen));
    let restored = oracle::geometry(scenario.connection(), dialog)?;
    assert_eq!(
        (restored.x, restored.y, restored.width, restored.height),
        (
            dialog_geometry.x,
            dialog_geometry.y,
            dialog_geometry.width,
            dialog_geometry.height
        )
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn repeated_restart_is_stable() -> TestResult<()> {
    let mut scenario = Scenario::start(CONFIG)?;
    let window = client_at(&scenario, 40, 40)?;
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    let first = scenario.session()?;

    for attempt in 0..3 {
        restart_and_settle(&mut scenario, &first)?;
        let now = scenario.session()?;
        assert_eq!(
            first.differences(&now),
            Vec::<String>::new(),
            "restart {attempt} changed the session\n{}",
            scenario.diagnostics()
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn reload_applies_a_valid_config_and_rejects_an_invalid_one() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let _window = client_at(&scenario, 40, 40)?;
    assert_eq!(scenario.desktop()?, Some(0));

    let four_views = CONFIG.replace("view_count = 3", "view_count = 4");
    scenario.write_config(&four_views)?;
    scenario.chord(RELOAD)?;
    scenario.wait("reload applies the new View count", |connection| {
        Ok(
            if oracle::property_cardinals(connection, scenario.root(), b"_NET_NUMBER_OF_DESKTOPS")?
                .into_iter()
                .next()
                == Some(4)
            {
                Some(())
            } else {
                None
            },
        )
    })?;

    // An unparseable file must be rejected without disturbing the live
    // session, and the instance must keep answering afterwards.
    scenario.write_config("this is not toml [[[")?;
    scenario.chord(RELOAD)?;
    scenario.round_trip()?;
    assert_eq!(scenario.desktop()?, Some(0));
    assert_eq!(
        oracle::property_cardinals(
            scenario.connection(),
            scenario.root(),
            b"_NET_NUMBER_OF_DESKTOPS"
        )?
        .into_iter()
        .next(),
        Some(4),
        "a rejected reload changed the View count"
    );
    scenario.chord(&[SUPER_L, b'2' as u32])?;
    scenario.wait(
        "the WM still serves actions after a rejected reload",
        |connection| {
            Ok(
                if oracle::current_desktop(connection, scenario.root())? == Some(1) {
                    Some(())
                } else {
                    None
                },
            )
        },
    )?;
    Ok(())
}
