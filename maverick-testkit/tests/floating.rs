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

fn add_primary_output(scenario: &Scenario) -> TestResult<u32> {
    use x11rb::protocol::randr::{ConnectionExt as _, MonitorInfo};
    let conn = scenario.connection();
    let root = scenario.root();
    let name = scenario.atom(b"MAVERICK_TEST_MONITOR")?;
    conn.randr_set_monitor(
        root,
        MonitorInfo {
            name,
            primary: true,
            automatic: false,
            x: 800,
            y: 0,
            width: 400,
            height: 600,
            width_in_millimeters: 100,
            height_in_millimeters: 150,
            outputs: Vec::new(),
        },
    )?
    .check()?;
    let monitors = conn.randr_get_monitors(root, true)?.reply()?.monitors;
    assert_eq!(monitors.len(), 2, "{monitors:?}");
    assert_eq!(monitors[0].name, name);
    scenario.wait("virtual desktop expands", |c| {
        Ok(
            (oracle::property_cardinals(c, root, b"_NET_DESKTOP_GEOMETRY")?.first() == Some(&1200))
                .then_some(()),
        )
    })?;
    Ok(name)
}

/// A primary logical monitor is enumerated ahead of the existing output.
/// Removing it shifts the survivor back to slot zero while its View stays put.
#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn randr_removal_keeps_the_surviving_view_and_dock() -> TestResult<()> {
    use x11rb::protocol::randr::ConnectionExt as _;

    let mut scenario = Scenario::start(&format!(
        "{CONFIG}\n[[keybindings]]\nkey = \"Mod4+Shift+r\"\naction = \"restart\"\n"
    ))?;
    let conn = scenario.connection();
    let root = scenario.root();
    let dock = client::create_dock(conn, root, 800, 24)?;
    scenario.switch_view(2)?;
    let win = client_at(&scenario, 50, 50)?;
    scenario.wait_focus(win)?;
    scenario.wait("panel reserves the top edge", |c| {
        Ok(
            (oracle::property_cardinals(c, root, b"_NET_WORKAREA")?.get(1) == Some(&24))
                .then_some(()),
        )
    })?;
    let before = geometry(&scenario, win)?;
    let name = add_primary_output(&scenario)?;
    let wait_width = |width| {
        scenario.wait("virtual desktop width", |c| {
            Ok(
                (oracle::property_cardinals(c, root, b"_NET_DESKTOP_GEOMETRY")?.first()
                    == Some(&width))
                .then_some(()),
            )
        })
    };
    assert_eq!(scenario.desktop()?, Some(1));
    conn.randr_delete_monitor(root, name)?.check()?;
    wait_width(800)?;
    scenario.wait_focus(win)?;
    assert_eq!(scenario.desktop()?, Some(1));
    assert_eq!(
        oracle::property_cardinals(conn, win, b"_NET_WM_DESKTOP")?,
        [1]
    );
    assert_eq!(geometry(&scenario, win)?, before);
    client::destroy(conn, dock)?;
    scenario.wait("dock removal frees the surviving output", |c| {
        Ok(
            (oracle::property_cardinals(c, root, b"_NET_WORKAREA")?.get(1) == Some(&0))
                .then_some(()),
        )
    })?;
    // A duplicated client can look correct on View 2. A restart forces the
    // handoff decoder to validate the entire tree, including hidden Views.
    let saved = scenario.session()?;
    scenario.restart(&[0xffeb, 0xffe1, u32::from(b'r')])?;
    scenario.wait_focus(win)?;
    let differences = saved.differences(&scenario.session()?);
    assert!(differences.is_empty(), "{differences:?}");
    scenario.switch_view(1)?;
    scenario.switch_view(2)?;
    scenario.wait_focus(win)?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn focus_and_move_publish_the_selected_monitors_live_view() -> TestResult<()> {
    let config = format!(
        r#"{CONFIG}
[[keybindings]]
key = "Mod4+Tab"
action = "focus_mon:next"
[[keybindings]]
key = "Mod4+Shift+Tab"
action = "move_mon:next"
"#
    );
    let scenario = Scenario::start(&config)?;
    scenario.switch_view(2)?;
    let first = client_at(&scenario, 40, 40)?;
    scenario.wait_focus(first)?;
    add_primary_output(&scenario)?;
    // The newly selected output starts empty on View 1.
    scenario.chord(&[0xffeb, 0xff09])?;
    scenario.wait("pager follows the empty output", |c| {
        Ok((oracle::current_desktop(c, scenario.root())? == Some(0)).then_some(()))
    })?;
    scenario.switch_view(3)?;
    let win = client_at(&scenario, 820, 50)?;
    scenario.wait_focus(win)?;
    scenario.chord(&[0xffeb, 0xffe1, 0xff09])?;
    scenario.wait(
        "moved client appears on View 3 of the original monitor",
        |c| {
            let geom = oracle::geometry(c, win)?;
            Ok((geom.x >= 0
                && geom.x < 800
                && oracle::window_desktop(c, win)? == Some(2)
                && oracle::current_desktop(c, scenario.root())? == Some(2)
                && oracle::mapped(c, win)?)
            .then_some(()))
        },
    )?;
    scenario.wait_focus(win)?;
    scenario.switch_view(2)?;
    scenario.wait_focus(first)?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_owned_dialog_survives_fullscreen() -> TestResult<()> {
    let s = Scenario::start(CONFIG)?;
    let owner = client_at(&s, 40, 40)?;
    s.wait_focus(owner)?;
    let fs = s.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(s.connection(), s.root(), owner, 1, fs, None)?;
    s.wait("owner enters fullscreen", |c| {
        Ok(oracle::state_atoms(c, owner)?.contains(&fs).then_some(()))
    })?;
    let dialog = s.create_managed(&ClientSpec {
        transient_for: Some(owner),
        ..ClientSpec::default()
    })?;
    s.wait_focus(dialog)?;
    s.wait("focused dialog above its fullscreen owner", |_| {
        Ok((s.snapshot()?.above(dialog, owner) == Some(true)).then_some(()))
    })?;
    assert!(oracle::state_atoms(s.connection(), owner)?.contains(&fs));
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_existing_float_recalled_over_fullscreen() -> TestResult<()> {
    let s = Scenario::start(CONFIG)?;
    let float = client_at(&s, 40, 40)?;
    s.wait_focus(float)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    let owner = client_at(&s, 80, 80)?;
    s.wait_focus(owner)?;
    let fs = s.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(s.connection(), s.root(), owner, 1, fs, None)?;
    s.wait("owner covers float", |c| {
        Ok((oracle::state_atoms(c, owner)?.contains(&fs)
            && s.snapshot()?.above(owner, float) == Some(true))
        .then_some(()))
    })?;
    let before = geometry(&s, owner)?;
    client::send_active_window(s.connection(), s.root(), float)?;
    s.chord(&[0xffeb, 0x20])?;
    s.wait_focus(float)?;
    s.wait("focused float must be visible", |_| {
        Ok((s.snapshot()?.above(float, owner) == Some(true)).then_some(()))
    })?;
    assert!(oracle::state_atoms(s.connection(), owner)?.contains(&fs));
    assert_eq!(geometry(&s, owner)?, before);
    s.chord(&[0xffeb, 0x20])?;
    s.wait_focus(owner)?;
    s.wait("return to intact fullscreen", |_| {
        Ok((s.snapshot()?.above(owner, float) == Some(true)).then_some(()))
    })?;
    assert_eq!(geometry(&s, owner)?, before);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_cycles_parks_and_survives_restart() -> TestResult<()> {
    let mut s = Scenario::start(CONFIG)?;
    let first = client_at(&s, 40, 40)?;
    s.wait_focus(first)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    let second = client_at(&s, 80, 80)?;
    s.wait_focus(second)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    let tile = client_at(&s, 120, 120)?;
    s.wait_focus(tile)?;
    let original = geometry(&s, second)?;
    s.chord(&[0xffeb, 0x20])?;
    s.wait_focus(second)?;
    s.chord(&[0xffeb, 0xffe3, 0xff09])?;
    s.wait_focus(first)?;
    s.chord(&[0xffeb, 0xffe3, 0xffe1, 0xff09])?;
    s.wait_focus(second)?;
    s.chord(&[0xffeb, 0xffe3, 0x20])?;
    s.wait_focus(tile)?;
    s.wait("both floats parked", |c| {
        Ok((oracle::geometry(c, first)?.x < 0 && oracle::geometry(c, second)?.x < 0).then_some(()))
    })?;
    s.switch_view(2)?;
    let other = client_at(&s, 10, 10)?;
    s.wait_focus(other)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    s.switch_view(1)?;
    s.wait_focus(tile)?;
    s.restart(&[0xffeb, 0xffe1, u32::from(b'r')])?;
    s.wait_focus(tile)?;
    assert!(geometry(&s, second)?.0 < 0);
    s.chord(&[0xffeb, 0x20])?;
    s.wait_focus(second)?;
    s.wait("exact floating rectangle restored", |_| {
        Ok((geometry(&s, second)? == original).then_some(()))
    })?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_overview_cycles_overlapping_previews_and_respects_parking() -> TestResult<()> {
    const SUPER: u32 = 0xffeb;
    const CTRL: u32 = 0xffe3;
    const SHIFT: u32 = 0xffe1;
    const SPACE: u32 = 0x20;
    const TAB: u32 = 0xff09;
    const RED: u32 = 0xff0000;
    const BLUE: u32 = 0x0000ff;
    const WHITE: u32 = 0xffffff;
    let s = Scenario::start(CONFIG)?;
    // Each client starts as the sole tile, so both floats cover the centre.
    let add_float = |background| -> TestResult<Window> {
        let w = s.create_managed(&ClientSpec {
            background,
            ..ClientSpec::default()
        })?;
        s.wait_focus(w)?;
        s.chord(&[SUPER, SHIFT, SPACE])?;
        Ok(w)
    };
    let red = add_float(RED)?;
    let blue = add_float(BLUE)?;
    let tile = client_at(&s, 0, 0)?;
    s.wait_focus(tile)?;
    let original = [geometry(&s, red)?, geometry(&s, blue)?];
    let preview = |color| {
        s.wait("Overview shows the expected client at the overlap", |c| {
            // The black margin distinguishes the scaled images from normal windows.
            Ok((client::pixel(c, s.root(), 400, 40)? == 0
                && client::pixel(c, s.root(), 400, 300)? == color)
                .then_some(()))
        })
    };
    s.chord(&[SUPER, CTRL, SPACE])?;
    s.wait("floats parked before entering Overview", |_| {
        Ok((geometry(&s, red)?.0 < 0 && geometry(&s, blue)?.0 < 0).then_some(()))
    })?;
    s.chord(&[SUPER, u32::from(b'o')])?;
    preview(WHITE)?;
    s.chord(&[SUPER, SPACE])?;
    s.wait_focus(blue)?;
    preview(BLUE)?;
    s.chord(&[SUPER, CTRL, TAB])?;
    s.wait_focus(red)?;
    preview(RED)?;
    s.chord(&[SUPER, CTRL, SHIFT, TAB])?;
    s.wait_focus(blue)?;
    preview(BLUE)?;
    s.chord(&[SUPER, CTRL, SPACE])?;
    s.wait_focus(tile)?;
    preview(WHITE)?;
    s.chord(&[SUPER, u32::from(b'e')])?;
    s.wait("tile visible after leaving Overview", |c| {
        Ok((client::pixel(c, s.root(), 400, 40)? == WHITE).then_some(()))
    })?;
    assert!(geometry(&s, red)?.0 < 0 && geometry(&s, blue)?.0 < 0);
    s.chord(&[SUPER, CTRL, SPACE])?;
    s.wait("both floats return to their original rectangles", |_| {
        Ok(([geometry(&s, red)?, geometry(&s, blue)?] == original).then_some(()))
    })
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_repairs_external_stack_drift() -> TestResult<()> {
    use x11rb::protocol::xproto::{
        ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, StackMode,
    };
    let s = Scenario::start(CONFIG)?;
    let float = client_at(&s, 40, 40)?;
    s.wait_focus(float)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    let tile = client_at(&s, 80, 80)?;
    s.wait_focus(tile)?;
    s.wait("tile below float", |_| {
        Ok((s.snapshot()?.above(float, tile) == Some(true)).then_some(()))
    })?;
    // Force the server to restack a managed window behind the WM's back.
    // No new focus, arrangement or client event should be needed to recover.
    let c = s.connection();
    c.change_window_attributes(tile, &ChangeWindowAttributesAux::new().override_redirect(1))?
        .check()?;
    c.configure_window(
        tile,
        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
    )?
    .check()?;
    c.change_window_attributes(tile, &ChangeWindowAttributesAux::new().override_redirect(0))?
        .check()?;
    s.wait("actual and published order repaired", |_| {
        let snapshot = s.snapshot()?;
        Ok((snapshot.above(float, tile) == Some(true) && snapshot.consistent()).then_some(()))
    })?;
    assert_eq!(s.focus()?, tile);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_pinned_click_then_reload_preserves_fullscreen() -> TestResult<()> {
    use x11rb::protocol::xproto::{ConnectionExt as _, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;
    let base = format!("{CONFIG}\n[floating]\nfullscreen = \"hidden\"\n");
    let s = Scenario::start(&format!(
        "{base}\n[[rules]]\nclass = \"stage11\"\nabove_fullscreen = true\n"
    ))?;
    let float = client_at(&s, 30, 30)?;
    s.wait_focus(float)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    let owner = client_at(&s, 80, 80)?;
    s.wait_focus(owner)?;
    let c = s.connection();
    let fs = s.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(c, s.root(), owner, 1, fs, None)?;
    s.wait("pinned above fullscreen", |_| {
        Ok((oracle::state_atoms(c, owner)?.contains(&fs)
            && s.snapshot()?.above(float, owner) == Some(true))
        .then_some(()))
    })?;
    c.warp_pointer(x11rb::NONE, float, 0, 0, 0, 0, 15, 15)?
        .check()?;
    for event in [BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT] {
        c.xtest_fake_input(event, 1, 0, x11rb::NONE, 0, 0, 0)?
            .check()?;
    }
    s.wait_focus(float)?;
    assert!(oracle::state_atoms(c, owner)?.contains(&fs));
    s.write_config(&base)?;
    s.chord(&[0xffeb, 0xffe3, u32::from(b'r')])?;
    s.wait_focus(owner)?;
    s.wait("rule removed and fullscreen remains", |_| {
        Ok((oracle::state_atoms(c, owner)?.contains(&fs)
            && s.snapshot()?.above(owner, float) == Some(true))
        .then_some(()))
    })?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn float_layer_survives_one_hundred_real_maps() -> TestResult<()> {
    let s = Scenario::start(CONFIG)?;
    let float = client_at(&s, 40, 40)?;
    s.wait_focus(float)?;
    s.chord(&[0xffeb, 0xffe1, 0x20])?;
    for _ in 0..100 {
        let tile = client_at(&s, 80, 80)?;
        s.wait_focus(tile)?;
        s.wait("new tile below float in both stacks", |_| {
            let snapshot = s.snapshot()?;
            Ok((snapshot.above(float, tile) == Some(true) && snapshot.consistent()).then_some(()))
        })?;
    }
    s.chord(&[0xffeb, 0x20])?;
    s.wait_focus(float)?;
    Ok(())
}

mod view_sync {
    use super::*;

    const KEYS: &str = r#"
[[keybindings]]
key = "Mod4+F1"
action = "view_remove:1"
[[keybindings]]
key = "Mod4+F2"
action = "reload"
repeat = false
[[keybindings]]
key = "Mod4+F3"
action = "restart"
[[keybindings]]
key = "Mod4+F5"
action = "collapse_column"
"#;
    fn config(count: usize) -> String {
        format!(
            "{}{KEYS}",
            CONFIG.replace("[general]", &format!("[general]\nview_count = {count}"))
        )
    }

    fn desktops(s: &Scenario, w: Window, n: u32, expected: u32) -> TestResult<()> {
        s.wait("desktop count, active index and client index agree", |c| {
            Ok((oracle::desktop_count(c, s.root())? == Some(n)
                && oracle::current_desktop(c, s.root())? == Some(expected)
                && oracle::window_desktop(c, w)? == Some(expected))
            .then_some(()))
        })
    }

    #[test]
    #[ignore = "requires Xvfb and a release Maverick binary"]
    fn removal_reindexes_visible_and_background_clients_before_restart() -> TestResult<()> {
        let mut s = Scenario::start(&config(3))?;
        s.switch_view(2)?;
        let other = client_at(&s, 20, 20)?;
        s.switch_view(3)?;
        let w = client_at(&s, 40, 40)?;
        s.wait_focus(w)?;
        s.chord(&[0xffeb, 0xffbe])?;
        desktops(&s, w, 2, 1)?;
        s.wait("the inactive client was reindexed too", |c| {
            Ok((oracle::window_desktop(c, other)? == Some(0)).then_some(()))
        })?;
        s.restart(&[0xffeb, 0xffc0])?;
        desktops(&s, w, 2, 1)?;
        s.wait_focus(w)
    }

    #[test]
    #[ignore = "requires Xvfb and a release Maverick binary"]
    fn reload_shrinks_three_views_without_splitting_rows() -> TestResult<()> {
        let mut s = Scenario::start(&config(3))?;
        s.switch_view(3)?;
        let a = client_at(&s, 20, 20)?;
        let b = client_at(&s, 40, 40)?;
        s.wait_focus(b)?;
        s.chord(&[0xffeb, 0xffc2])?;
        s.wait("two rows", |c| {
            Ok((oracle::geometry(c, a)?.x == oracle::geometry(c, b)?.x).then_some(()))
        })?;
        let before = [geometry(&s, a)?, geometry(&s, b)?];
        s.write_config(&config(1))?;
        s.chord(&[0xffeb, 0xffbf])?;
        desktops(&s, b, 1, 0)?;
        desktops(&s, a, 1, 0)?;
        s.wait_focus(b)?;
        s.wait("both rows retain their rectangles", |_| {
            Ok(([geometry(&s, a)?, geometry(&s, b)?] == before).then_some(()))
        })?;
        s.restart(&[0xffeb, 0xffc0])?;
        s.wait_focus(b)?;
        assert_eq!([geometry(&s, a)?, geometry(&s, b)?], before);
        Ok(())
    }

    #[test]
    #[ignore = "requires Xvfb and a release Maverick binary"]
    fn repeated_view_merges_and_restarts_keep_the_selected_client() -> TestResult<()> {
        let mut s = Scenario::start(&config(3))?;
        let resident = client_at(&s, 10, 10)?;
        s.wait_focus(resident)?;
        for _ in 0..12 {
            s.switch_view(3)?;
            let moved = client_at(&s, 40, 40)?;
            s.wait_focus(moved)?;
            desktops(&s, moved, 3, 2)?;
            s.write_config(&config(1))?;
            s.chord(&[0xffeb, 0xffbf])?;
            desktops(&s, moved, 1, 0)?;
            s.wait_focus(moved)?;
            s.restart(&[0xffeb, 0xffc0])?;
            desktops(&s, moved, 1, 0)?;
            desktops(&s, resident, 1, 0)?;
            s.wait_focus(moved)?;
            client::destroy(s.connection(), moved)?;
            s.wait_unmanaged(moved)?;
            s.wait_focus(resident)?;
            s.write_config(&config(3))?;
            s.chord(&[0xffeb, 0xffbf])?;
            desktops(&s, resident, 3, 0)?;
            s.wait_focus(resident)?;
        }
        Ok(())
    }
}
