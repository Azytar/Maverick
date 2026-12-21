//! Panel lifecycle, stacking and root-space reservations on a private X server.

use maverick_testkit::{
    client::{self, ClientSpec, TestResult},
    oracle,
    scenario::Scenario,
};
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{
        AtomEnum, ConnectionExt as _, CreateWindowAux, MapState, PropMode, Window, WindowClass,
    },
    wrapper::ConnectionExt as _,
};

fn start() -> TestResult<Scenario> {
    Scenario::start("[general]\nfocus_mouse=false\nwarp_cursor=false\n[autostart]\ncommands=[]\n")
}

fn set_top_strut(s: &Scenario, w: Window, x: u32, end: u32, depth: u32) -> TestResult<()> {
    s.connection()
        .change_property32(
            PropMode::REPLACE,
            w,
            s.atom(b"_NET_WM_STRUT_PARTIAL")?,
            AtomEnum::CARDINAL,
            &[0, 0, depth, 0, 0, 0, 0, 0, x, end, 0, 0],
        )?
        .check()?;
    Ok(())
}

fn panel(s: &Scenario, x: i16, y: i16, width: u16, depth: Option<u32>) -> TestResult<Window> {
    let c = s.connection();
    let w = c.generate_id()?;
    c.create_window(
        0,
        w,
        s.root(),
        x,
        y,
        width,
        24,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )?
    .check()?;
    c.change_property32(
        PropMode::REPLACE,
        w,
        s.atom(b"_NET_WM_WINDOW_TYPE")?,
        AtomEnum::ATOM,
        &[s.atom(b"_NET_WM_WINDOW_TYPE_DOCK")?],
    )?
    .check()?;
    if let Some(d) = depth {
        set_top_strut(s, w, x as u32, x as u32 + width as u32 - 1, d)?;
    }
    client::map(c, w)?;
    Ok(w)
}
// Wait for a WM-observed round trip after the property change.
fn expect_top(s: &Scenario, label: &str, depth: u32) -> TestResult<()> {
    s.switch_view(2)?;
    s.switch_view(1)?;
    let area = oracle::property_cardinals(s.connection(), s.root(), b"_NET_WORKAREA")?;
    assert_eq!(
        area.get(..4),
        Some([0, depth, 800, 600 - depth].as_slice()),
        "{label}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn side_by_side_panels_share_one_top_inset() -> TestResult<()> {
    let s = start()?;
    let a = panel(&s, 0, 0, 400, Some(24))?;
    expect_top(&s, "one half", 24)?;
    let b = panel(&s, 400, 0, 400, Some(24))?;
    expect_top(&s, "two halves", 24)?;
    client::destroy(s.connection(), a)?;
    expect_top(&s, "remaining half", 24)?;
    client::destroy(s.connection(), b)?;
    expect_top(&s, "none", 0)
}

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn stacked_panels_publish_absolute_depth() -> TestResult<()> {
    let s = start()?;
    panel(&s, 0, 0, 800, Some(24))?;
    panel(&s, 0, 24, 800, Some(48))?;
    expect_top(&s, "two stacked", 48)
}

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn panel_can_publish_its_first_strut_after_map() -> TestResult<()> {
    let s = start()?;
    let w = panel(&s, 0, 0, 800, None)?;
    expect_top(&s, "no strut at map", 0)?;
    assert_eq!(
        s.connection().get_window_attributes(w)?.reply()?.map_state,
        MapState::VIEWABLE
    );
    set_top_strut(&s, w, 0, 799, 24)?;
    expect_top(&s, "late strut 24", 24)?;
    client::unmap(s.connection(), w)?;
    expect_top(&s, "hidden late", 0)?;
    client::map(s.connection(), w)?;
    expect_top(&s, "remap late", 24)
}

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn unmapped_panel_cannot_reserve_space() -> TestResult<()> {
    let s = start()?;
    let w = panel(&s, 0, 0, 800, Some(24))?;
    expect_top(&s, "normal 24", 24)?;
    set_top_strut(&s, w, 0, 799, 36)?;
    expect_top(&s, "resize to 36", 36)?;
    set_top_strut(&s, w, 0, 799, 0)?;
    expect_top(&s, "clear", 0)?;
    set_top_strut(&s, w, 0, 799, 24)?;
    expect_top(&s, "restore", 24)?;
    client::unmap(s.connection(), w)?;
    expect_top(&s, "unmap", 0)?;
    set_top_strut(&s, w, 0, 799, 32)?;
    expect_top(&s, "change while unmapped", 0)?;
    assert_eq!(
        s.connection().get_window_attributes(w)?.reply()?.map_state,
        MapState::UNMAPPED
    );
    client::map(s.connection(), w)?;
    expect_top(&s, "remap", 32)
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

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn both_outputs_respect_a_spanning_panel() -> TestResult<()> {
    let s = Scenario::start(
        r#"[general]
focus_mouse=false
warp_cursor=false
[[keybindings]]
key="Mod4+Tab"
action="focus_mon:next"
"#,
    )?;
    s.switch_view(2)?;
    let a = s.create_managed(&ClientSpec {
        x: 40,
        y: 40,
        ..Default::default()
    })?;
    s.wait_focus(a)?;
    add_primary_output(&s)?;
    s.chord(&[0xffeb, 0xff09])?;
    s.wait("second monitor", |c| {
        Ok((oracle::current_desktop(c, s.root())? == Some(0)).then_some(()))
    })?;
    let b = s.create_managed(&ClientSpec {
        x: 820,
        y: 50,
        ..Default::default()
    })?;
    s.wait_focus(b)?;
    let pair = || -> TestResult<(i16, i16)> {
        let left = oracle::geometry(s.connection(), a)?;
        let right = oracle::geometry(s.connection(), b)?;
        assert!((0..800).contains(&left.x) && right.x >= 800);
        Ok((left.y, right.y))
    };
    let before = pair()?;
    let w = panel(&s, 0, 0, 1200, Some(24))?;
    s.switch_view(3)?;
    s.switch_view(1)?;
    s.wait_focus(b)?;
    let after = pair()?;
    set_top_strut(&s, w, 800, 1199, 24)?;
    s.switch_view(3)?;
    s.switch_view(1)?;
    s.wait_focus(b)?;
    let only_right = pair()?;
    assert_eq!(only_right, (before.0, before.1 + 24));
    assert_eq!(
        after,
        (before.0 + 24, before.1 + 24),
        "spanning both monitors"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb with RandR 1.5 and a release Maverick binary"]
fn fullscreen_covers_the_panel_and_restores_the_tile() -> TestResult<()> {
    let s = start()?;
    let c = s.connection();
    let w = s.create_managed(&ClientSpec::default())?;
    s.wait_focus(w)?;
    let a = panel(&s, 0, 0, 800, Some(24))?;
    expect_top(&s, "top 24", 24)?;
    let fs = s.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    for flag in [1, 0] {
        client::send_wm_state(c, s.root(), w, flag, fs, None)?;
        s.wait("fullscreen", |c| {
            Ok((oracle::state_atoms(c, w)?.contains(&fs) == (flag == 1)).then_some(()))
        })?;
        s.wait("fullscreen stacking and geometry", |c| {
            let g = oracle::geometry(c, w)?;
            let expected = if flag == 1 {
                g.y == 0 && g.height == 600
            } else {
                g.y >= 24
            };
            Ok((expected && s.snapshot()?.above(w, a) == Some(flag == 1)).then_some(()))
        })?;
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn partial_takes_precedence_until_deleted_and_invalid_lengths_fall_back() -> TestResult<()> {
    let s = start()?;
    let c = s.connection();
    let w = panel(&s, 0, 0, 800, Some(24))?;
    let legacy = s.atom(b"_NET_WM_STRUT")?;
    let partial = s.atom(b"_NET_WM_STRUT_PARTIAL")?;
    c.change_property32(
        PropMode::REPLACE,
        w,
        legacy,
        AtomEnum::CARDINAL,
        &[0, 0, 16, 0],
    )?
    .check()?;
    expect_top(&s, "partial wins", 24)?;
    set_top_strut(&s, w, 0, 799, 0)?;
    expect_top(&s, "zero partial wins", 0)?;
    c.delete_property(w, partial)?.check()?;
    expect_top(&s, "legacy fallback", 16)?;
    for size in [4, 11, 13] {
        c.change_property32(
            PropMode::REPLACE,
            w,
            partial,
            AtomEnum::CARDINAL,
            &vec![12; size],
        )?
        .check()?;
        expect_top(&s, "malformed partial", 16)?;
    }
    c.delete_property(w, legacy)?.check()?;
    expect_top(&s, "all cleared", 0)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn four_edges_bound_maximize_and_are_recomputed_after_restart() -> TestResult<()> {
    let mut s = Scenario::start(
        "[general]\nfocus_mouse=false\n[[keybindings]]\nkey=\"Mod4+F3\"\naction=\"restart\"\n",
    )?;
    let tile = s.create_managed(&ClientSpec::default())?;
    s.wait_focus(tile)?;
    let top = panel(&s, 0, 0, 800, Some(24))?;
    let other = panel(&s, 0, 576, 800, None)?;
    s.connection()
        .change_property32(
            PropMode::REPLACE,
            other,
            s.atom(b"_NET_WM_STRUT_PARTIAL")?,
            AtomEnum::CARDINAL,
            &[20, 10, 0, 24, 0, 599, 0, 599, 0, 0, 0, 799],
        )?
        .check()?;
    client::send_wm_state(
        s.connection(),
        s.root(),
        tile,
        1,
        s.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")?,
        Some(s.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")?),
    )?;
    let verify = |s: &Scenario, y: i16| {
        s.wait("maximized window and all workareas agree", |c| {
            let g = oracle::geometry(c, tile)?;
            let area = oracle::property_cardinals(c, s.root(), b"_NET_WORKAREA")?;
            let height = 576 - y as u16;
            Ok(((g.x, g.y, g.width, g.height) == (20, y, 770, height)
                && area
                    == [20, y as u32, 770, u32::from(height)]
                        .repeat(oracle::desktop_count(c, s.root())?.unwrap_or_default() as usize))
            .then_some(()))
        })
    };
    verify(&s, 24)?;
    s.restart(&[0xffeb, 0xffc0])?;
    s.wait_focus(tile)?;
    verify(&s, 24)?;
    client::destroy(s.connection(), top)?;
    verify(&s, 0)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn closing_a_panel_during_a_property_burst_does_not_leave_a_gap() -> TestResult<()> {
    let s = start()?;
    let c = s.connection();
    let tile = s.create_managed(&ClientSpec::default())?;
    let w = panel(&s, 0, 0, 800, Some(24))?;
    expect_top(&s, "initial panel", 24)?;
    let partial = s.atom(b"_NET_WM_STRUT_PARTIAL")?;
    for depth in 1..=32 {
        c.change_property32(
            PropMode::REPLACE,
            w,
            partial,
            AtomEnum::CARDINAL,
            &[0, 0, depth, 0, 0, 0, 0, 0, 0, 799, 0, 0],
        )?;
    }
    client::destroy(c, w)?;
    expect_top(&s, "panel exited", 0)?;
    s.wait_focus(tile)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn overview_follows_a_panel_resize_and_releases_the_old_surface() -> TestResult<()> {
    let s = Scenario::start(
        r#"
[general]
focus_mouse = false
[[keybindings]]
key = "Mod4+F4"
action = "toggle_overview"
repeat = false
"#,
    )?;
    let tile = s.create_managed(&ClientSpec::default())?;
    let dock = panel(&s, 0, 0, 800, Some(24))?;
    expect_top(&s, "initial panel", 24)?;
    let c = s.connection();
    let original = c.query_tree(s.root())?.reply()?.children;
    let overview = |y: i16| {
        s.wait("overview surface fits current workarea", |c| {
            for w in c.query_tree(s.root())?.reply()?.children {
                if original.contains(&w) {
                    continue;
                }
                // The previous surface can be destroyed between the two queries.
                if let Ok(g) = oracle::geometry(c, w) {
                    if (g.x, g.y, g.width, g.height) == (0, y, 800, 600 - y as u16)
                        && oracle::mapped(c, w)?
                    {
                        return Ok(Some(w));
                    }
                }
            }
            Ok(None)
        })
    };
    s.chord(&[0xffeb, 0xffc1])?;
    let old = overview(24)?;
    set_top_strut(&s, dock, 0, 799, 40)?;
    let current = overview(40)?;
    s.chord(&[0xffeb, 0xffc1])?;
    s.wait("overview surfaces gone and tile restored", |c| {
        let children = c.query_tree(s.root())?.reply()?.children;
        Ok((!children.contains(&old)
            && !children.contains(&current)
            && oracle::geometry(c, tile)?.y >= 40)
            .then_some(()))
    })?;
    s.wait_focus(tile)
}
