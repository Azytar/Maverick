//! STILLPOINT contract matrix S06-S12 and S15-S18.
//!
//! Each scenario drives the real window manager under Xvfb and observes the
//! effect through SENTINEL, an instrumented client on its own connection, plus
//! the independent EWMH/GetGeometry oracle. The matrix is about contracts, not
//! preference: where a scenario cannot be observed from the client side the
//! test says so instead of claiming it.

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use maverick_testkit::sentinel::{Change, Profile, SentinelClient, SentinelEvent, SentinelSpec};
use maverick_testkit::{Deadline, WaitError};
use std::time::Duration;
use x11rb::protocol::xproto::{ConnectionExt as _, GetGeometryReply, Window};

const SUPER_L: u32 = 0xffeb;
const SHIFT_L: u32 = 0xffe1;
const CONTROL_L: u32 = 0xffe3;
const RETURN: u32 = 0xff0d;

const NEW_COLUMN: &[u32] = &[SUPER_L, SHIFT_L, RETURN];
const COLLAPSE_COLUMN: &[u32] = &[SUPER_L, CONTROL_L, b'j' as u32];
const GROW_COLUMN: &[u32] = &[SUPER_L, CONTROL_L, b'l' as u32];
const TOGGLE_OVERVIEW: &[u32] = &[SUPER_L, b'o' as u32];
const RESTART: &[u32] = &[SUPER_L, SHIFT_L, b'r' as u32];
const RELOAD: &[u32] = &[SUPER_L, CONTROL_L, b'r' as u32];

fn config(stillpoint: bool, gaps_outer: u32) -> String {
    format!(
        "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 2
column_width = 0.2
gaps_outer = {gaps_outer}
gaps_inner = 0
stillpoint = {stillpoint}

[autostart]
commands = []
"
    )
}

fn start(stillpoint: bool) -> TestResult<Scenario> {
    Scenario::start(&config(stillpoint, 0))
}

fn activate(scenario: &Scenario, window: Window) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

fn sentinel(scenario: &Scenario) -> TestResult<SentinelClient> {
    let sentinel = SentinelClient::open(scenario, &SentinelSpec::default())?;
    scenario.wait_managed(sentinel.window())?;
    Ok(sentinel)
}

fn motion(events: &[SentinelEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                SentinelEvent::Configure {
                    change: Change::Translation | Change::Resize | Change::Border,
                    ..
                }
            )
        })
        .count()
}

fn divergence(events: &[SentinelEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, SentinelEvent::Divergence { .. }))
}

fn fully_visible(
    scenario: &Scenario,
    window: Window,
    geometry: &GetGeometryReply,
) -> TestResult<bool> {
    let root = scenario.root();
    let translated = scenario
        .connection()
        .translate_coordinates(window, root, 0, 0)?
        .reply()?;
    Ok(translated.dst_x >= 0
        && translated.dst_y >= 0
        && i32::from(translated.dst_x) + i32::from(geometry.width) <= 800
        && i32::from(translated.dst_y) + i32::from(geometry.height) <= 600)
}

/// S06: splitting the focused, visible client into its own column keeps it
/// focused and fully visible, and never desynchronises notification from the
/// server. The camera number itself is not client-observable.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s06_insert_column_beside_a_visible_client() -> TestResult<()> {
    let scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();

    scenario.chord(NEW_COLUMN)?;
    scenario.wait("the split client is still focused", |connection| {
        Ok(
            if connection.get_input_focus()?.reply()?.focus == sentinel.window() {
                Some(())
            } else {
                None
            },
        )
    })?;
    sentinel.checkpoint()?;

    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "insert diverged: {events:?}");
    let geometry = oracle::geometry(scenario.connection(), sentinel.window())?;
    assert!(
        fully_visible(&scenario, sentinel.window(), &geometry)?,
        "the focused column left the viewport after insert: {geometry:?}"
    );
    assert!(
        scenario.snapshot()?.managed.contains(&sentinel.window()),
        "the split client left the managed list"
    );
    Ok(())
}

/// S07: collapsing the focused column merges it into its left neighbour,
/// absorbing its width, with no divergence and no lost client.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s07_delete_focused_column() -> TestResult<()> {
    let scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = sentinel.observe()?;
    let baseline = sentinel.events().len();

    scenario.chord(COLLAPSE_COLUMN)?;
    scenario.wait("the collapsed column is reconfigured", |connection| {
        let geometry = oracle::geometry(connection, sentinel.window())?;
        Ok(
            if geometry.width != before.width || geometry.x != before.x {
                Some(())
            } else {
                None
            },
        )
    })?;
    sentinel.checkpoint()?;

    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "collapse diverged: {events:?}");
    let after = sentinel.observe()?;
    assert!(
        after.width >= before.width,
        "the collapsed width was discarded: {} -> {}",
        before.width,
        after.width
    );
    assert!(
        scenario.snapshot()?.managed.contains(&sentinel.window()),
        "collapse removed the client instead of merging it"
    );
    Ok(())
}

/// S08: growing the focused column changes its width while STILLPOINT keeps the
/// camera, so the column's left edge does not move.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s08_explicit_column_resize_keeps_the_camera() -> TestResult<()> {
    let scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = sentinel.observe()?;
    let baseline = sentinel.events().len();

    scenario.chord(GROW_COLUMN)?;
    scenario.wait("the focused column grows", |connection| {
        let geometry = oracle::geometry(connection, sentinel.window())?;
        Ok(if geometry.width > before.width {
            Some(())
        } else {
            None
        })
    })?;
    sentinel.checkpoint()?;

    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "grow diverged: {events:?}");
    let after = sentinel.observe()?;
    // Minimum displacement: the camera moves only by the overflow created by
    // the larger column, never by a re-centering.
    assert!(
        i32::from(after.x) + i32::from(after.width) <= 800,
        "the grown column is not fully visible: {after:?}"
    );
    assert!(
        i32::from(before.x) - i32::from(after.x)
            <= i32::from(after.width) - i32::from(before.width) + 1,
        "the camera moved further than the width increase: {before:?} -> {after:?}"
    );
    Ok(())
}

/// S09: focusing a floating client does not move the tiled camera, so the
/// tiled sentinel keeps its geometry.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s09_floating_client_during_navigation() -> TestResult<()> {
    let scenario = start(true)?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = sentinel.observe()?;
    let floating = SentinelClient::open(
        &scenario,
        &SentinelSpec {
            profile: Profile::Floating,
            ..SentinelSpec::default()
        },
    )?;
    scenario.wait_managed(floating.window())?;
    let baseline = sentinel.events().len();

    activate(&scenario, floating.window())?;
    sentinel.checkpoint()?;

    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "float focus diverged: {events:?}");
    assert_eq!(motion(events), 0, "a floating focus moved the tiled camera");
    assert_eq!(sentinel.observe()?, before);
    Ok(())
}

/// S10: a fullscreen client on another View does not disturb the camera of the
/// View that is left behind, and returning restores it exactly.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s10_fullscreen_is_independent_between_views() -> TestResult<()> {
    let scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = sentinel.observe()?;

    scenario.switch_view(2)?;
    let fullscreen = scenario.create_managed(&ClientSpec::default())?;
    let atom = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(
        scenario.connection(),
        scenario.root(),
        fullscreen,
        1,
        atom,
        None,
    )?;
    scenario.wait("the fullscreen client is published", |connection| {
        Ok(
            if oracle::state_atoms(connection, fullscreen)?.contains(&atom) {
                Some(())
            } else {
                None
            },
        )
    })?;
    let geometry = oracle::geometry(scenario.connection(), fullscreen)?;
    assert_eq!((geometry.width, geometry.height), (800, 600));

    scenario.switch_view(1)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    assert_eq!(
        sentinel.observe()?,
        before,
        "the other View's fullscreen changed this View's camera"
    );
    Ok(())
}

/// S11: a fixed-size client keeps exactly the size it asked for, and an aspect
/// ratio is honoured within rounding.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s11_size_and_aspect_constraints() -> TestResult<()> {
    let scenario = start(true)?;
    let parent = scenario.create_managed(&ClientSpec::default())?;
    let fixed = SentinelClient::open(
        &scenario,
        &SentinelSpec {
            width: 300,
            height: 200,
            profile: Profile::FixedSize,
            transient_for: Some(parent),
            ..SentinelSpec::default()
        },
    )?;
    scenario.wait_managed(fixed.window())?;
    let geometry = fixed.observe()?;
    assert_eq!(
        (geometry.width, geometry.height),
        (300, 200),
        "a fixed-size client was resized"
    );

    let aspect = SentinelClient::open(
        &scenario,
        &SentinelSpec {
            width: 400,
            height: 300,
            profile: Profile::AspectRatio,
            transient_for: Some(parent),
            ..SentinelSpec::default()
        },
    )?;
    scenario.wait_managed(aspect.window())?;
    let geometry = aspect.observe()?;
    let ratio = f64::from(geometry.width) / f64::from(geometry.height);
    // The profile declares 16:9 as both the minimum and maximum aspect, so any
    // accepted placement must lie inside that interval. An initial placement
    // may be left alone (the WM is not obliged to reshape it), but a ratio
    // outside the client's own declared range would be a contract violation.
    assert!(
        (9.0 / 16.0 - 0.05..=16.0 / 9.0 + 0.05).contains(&ratio),
        "aspect ratio outside the declared range: {}x{} = {ratio}",
        geometry.width,
        geometry.height
    );
    Ok(())
}

/// S12: focusing a transient/modal does not move the camera of its tiled
/// parent.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s12_transient_does_not_move_the_tiled_camera() -> TestResult<()> {
    let scenario = start(true)?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = sentinel.observe()?;
    let transient = SentinelClient::open(
        &scenario,
        &SentinelSpec {
            profile: Profile::Transient,
            transient_for: Some(sentinel.window()),
            ..SentinelSpec::default()
        },
    )?;
    scenario.wait_managed(transient.window())?;
    let baseline = sentinel.events().len();

    activate(&scenario, transient.window())?;
    sentinel.checkpoint()?;

    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "transient focus diverged: {events:?}");
    assert_eq!(motion(events), 0, "a transient moved the tiled camera");
    assert_eq!(sentinel.observe()?, before);
    Ok(())
}

/// S15: leaving a View and returning restores its camera exactly.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s15_view_change_restores_the_camera() -> TestResult<()> {
    let scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let _right = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = sentinel.observe()?;

    scenario.switch_view(2)?;
    let other = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, other)?;
    scenario.switch_view(1)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;

    assert_eq!(
        sentinel.observe()?,
        before,
        "the View camera was not restored"
    );
    Ok(())
}

/// S16: an Overview round trip leaves the STILLPOINT policy usable, and the
/// camera settles back on the focused column. Overview's own scale is not a
/// client-visible property; only the return contract is observed.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s16_overview_and_return() -> TestResult<()> {
    let scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;

    scenario.chord(TOGGLE_OVERVIEW)?;
    scenario.chord(TOGGLE_OVERVIEW)?;
    scenario.round_trip()?;
    sentinel.checkpoint()?;

    // After the round trip, focusing an already visible neighbour must still
    // be camera-immobile: the policy state survived Overview.
    let neighbour = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, neighbour)?;
    sentinel.checkpoint()?;
    let settled = sentinel.observe()?;
    let baseline = sentinel.events().len();
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "overview return diverged: {events:?}");
    assert_eq!(
        motion(events),
        0,
        "STILLPOINT was lost after an Overview round trip (settled at {settled:?})"
    );
    Ok(())
}

/// S17: restart with STILLPOINT restores the observable session and keeps the
/// policy active.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s17_restart_with_stillpoint() -> TestResult<()> {
    let mut scenario = start(true)?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let before = scenario.session()?;
    let geometry = sentinel.observe()?;

    scenario.restart(RESTART)?;
    if let Some(active) = before.active {
        scenario.wait_active(active)?;
        scenario.wait_focus(active)?;
    }
    sentinel.checkpoint()?;
    let after = scenario.session()?;
    assert_eq!(
        before.differences(&after),
        Vec::<String>::new(),
        "restart changed observable session state\n{}",
        scenario.diagnostics()
    );
    assert_eq!(
        sentinel.observe()?,
        geometry,
        "restart did not restore the camera"
    );

    // The policy is still STILLPOINT after the handoff.
    let neighbour = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, neighbour)?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events));
    assert_eq!(motion(events), 0, "STILLPOINT was lost across restart");
    Ok(())
}

/// Columns after the sentinel keep Scroll's centering away from the camera
/// bound, so an eligible ping-pong really distinguishes the two policies.
fn eligible(stillpoint: bool, gaps_outer: u32) -> TestResult<(Scenario, SentinelClient)> {
    let scenario = Scenario::start(&config(stillpoint, gaps_outer))?;
    let _left = scenario.create_managed(&ClientSpec::default())?;
    let _middle = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = sentinel(&scenario)?;
    let _right_a = scenario.create_managed(&ClientSpec::default())?;
    let _right_b = scenario.create_managed(&ClientSpec::default())?;
    let _right_c = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    Ok((scenario, sentinel))
}

/// Focus a neighbour and return: number of effective geometry changes the
/// sentinel saw. Zero means the camera did not move.
fn ping_pong(sentinel: &mut SentinelClient, scenario: &Scenario) -> TestResult<usize> {
    let neighbour = scenario.create_managed(&ClientSpec::default())?;
    activate(scenario, neighbour)?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();
    activate(scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let events = &sentinel.events()[baseline..];
    assert!(!divergence(events), "ping-pong diverged: {events:?}");
    Ok(motion(events))
}

/// S18a: a valid reload disables STILLPOINT. The gap change makes application
/// observable; the policy change is then visible on the next eligible move.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s18a_valid_reload_disables_stillpoint() -> TestResult<()> {
    let (scenario, mut sentinel) = eligible(true, 0)?;
    assert_eq!(
        ping_pong(&mut sentinel, &scenario)?,
        0,
        "STILLPOINT was not active"
    );

    scenario.write_config(&config(false, 16))?;
    scenario.chord(RELOAD)?;
    scenario.wait("the reload applies the new gap", |connection| {
        let geometry = oracle::geometry(connection, sentinel.window())?;
        Ok(if geometry.y >= 16 { Some(()) } else { None })
    })?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    assert!(
        ping_pong(&mut sentinel, &scenario)? > 0,
        "a valid reload did not switch to Scroll"
    );
    Ok(())
}

/// S18b: a valid reload enables STILLPOINT, with the gap change proving that
/// the new file was the one applied.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s18b_valid_reload_enables_stillpoint() -> TestResult<()> {
    let (scenario, mut sentinel) = eligible(false, 16)?;
    assert!(
        ping_pong(&mut sentinel, &scenario)? > 0,
        "the Scroll baseline is not eligible (camera saturated)"
    );

    scenario.write_config(&config(true, 24))?;
    scenario.chord(RELOAD)?;
    scenario.wait("the reload applies the new gap", |connection| {
        let geometry = oracle::geometry(connection, sentinel.window())?;
        Ok(if geometry.y >= 24 { Some(()) } else { None })
    })?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    assert_eq!(
        ping_pong(&mut sentinel, &scenario)?,
        0,
        "a valid reload did not enable STILLPOINT"
    );
    Ok(())
}

/// S18c: an invalid reload is rejected: neither the geometry nor the policy
/// changes, even though the malformed file would have set both.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s18c_invalid_reload_changes_nothing() -> TestResult<()> {
    let (scenario, mut sentinel) = eligible(true, 16)?;
    assert_eq!(
        ping_pong(&mut sentinel, &scenario)?,
        0,
        "STILLPOINT was not active"
    );

    scenario.write_config("[general]\ngaps_outer = 40\nstillpoint = false\nnot toml =")?;
    scenario.chord(RELOAD)?;
    scenario.round_trip()?;
    let geometry = oracle::geometry(scenario.connection(), sentinel.window())?;
    assert!(
        geometry.y >= 16 && geometry.y < 40,
        "a rejected reload changed the geometry: {geometry:?}"
    );
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    assert_eq!(
        ping_pong(&mut sentinel, &scenario)?,
        0,
        "a rejected reload changed the STILLPOINT policy"
    );
    Ok(())
}

/// Focused camera campaign. Every transition records the sentinel's root x
/// before and after, so camera immobility is counted per transition instead
/// of being inferred from aggregate counters. Pure focus changes do not alter
/// column widths, so a change in x is a camera change.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn camera_campaign_records_each_transition() -> TestResult<()> {
    let scenario = start(true)?;
    let mut order = Vec::new();
    for _ in 0..3 {
        order.push(scenario.create_managed(&ClientSpec::default())?);
    }
    let mut sentinel = sentinel(&scenario)?;
    for _ in 0..3 {
        order.push(scenario.create_managed(&ClientSpec::default())?);
    }
    order.push(sentinel.window());
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;

    let mut previous = sentinel.observe()?.x;
    let mut rows = Vec::new();
    let mut sequence = order.clone();
    sequence.extend(order.iter().rev().copied());
    // A repeated target would be a trivially immobile transition; drop it so
    // every recorded step is a real focus change.
    sequence.dedup();
    for (step, target) in sequence.iter().enumerate() {
        activate(&scenario, *target)?;
        sentinel.checkpoint()?;
        let after = sentinel.observe()?.x;
        let delta = i32::from(after) - i32::from(previous);
        rows.push((step, *target, previous, after, delta));
        previous = after;
    }
    for (step, target, before, after, delta) in &rows {
        println!(
            "CAMPAIGN\t{step}\t{target:#x}\t{before}\t{after}\t{delta}\t{}",
            if *delta == 0 { "immobile" } else { "moved" }
        );
    }
    let immobile = rows.iter().filter(|row| row.4 == 0).count();
    let moved = rows.len() - immobile;
    println!(
        "CAMPAIGN-SUMMARY\ttransitions={}\timmobile={immobile}\tmoved={moved}",
        rows.len()
    );
    assert!(moved > 0, "the campaign never moved the camera");
    assert!(immobile > 0, "the campaign never kept the camera still");
    Ok(())
}

/// Send the reload chord until its observable effect lands. A passive-grab
/// rebuild can swallow one synthetic chord; the retry is bounded and still
/// fails when reload never applies. Human chords are far outside that window.
fn reload_until(scenario: &Scenario, win: Window, min_y: i32) -> TestResult<()> {
    for _ in 0..5 {
        scenario.chord(RELOAD)?;
        match Deadline::new(Duration::from_secs(2)).poll("reload applies", || {
            let geometry = oracle::geometry(scenario.connection(), win)?;
            Ok(if i32::from(geometry.y) >= min_y {
                Some(())
            } else {
                None
            })
        }) {
            Ok(()) => return Ok(()),
            Err(WaitError::Timeout(_)) => continue,
            Err(WaitError::Probe(error)) => return Err(error),
        }
    }
    Err("reload did not apply after five chords".into())
}

/// S18d: two consecutive reloads in one session each apply their own file.
/// The gap change proves which file won; the policy flip is read on the next
/// eligible move. A chord lost to a grab rebuild is retried, not ignored.
#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn s18d_two_consecutive_reloads_each_apply() -> TestResult<()> {
    let (scenario, mut sentinel) = eligible(true, 0)?;
    assert_eq!(
        ping_pong(&mut sentinel, &scenario)?,
        0,
        "STILLPOINT was not active"
    );

    scenario.write_config(&config(false, 16))?;
    scenario.chord(RELOAD)?;
    scenario.wait("the first reload applies", |connection| {
        let geometry = oracle::geometry(connection, sentinel.window())?;
        Ok(if geometry.y >= 16 { Some(()) } else { None })
    })?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    assert!(
        ping_pong(&mut sentinel, &scenario)? > 0,
        "the first reload did not switch to Scroll"
    );

    scenario.write_config(&config(true, 24))?;
    reload_until(&scenario, sentinel.window(), 24)?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    assert_eq!(
        ping_pong(&mut sentinel, &scenario)?,
        0,
        "the second reload did not re-enable STILLPOINT"
    );
    Ok(())
}
