//! Spatial semantics over real X11: topology edits must not shrink tiles.
//!
//! The owner reproduced a progressive width loss by alternating
//! `consume_window:left` with a move. The pre-fix horizontal extraction split a
//! multi-row column 50/50 on every chain step (measured 470 -> 235 px), so the
//! assertions here are about observed client widths, not action receipts.

use std::thread::sleep;
use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::Window;

const SUPER_L: u32 = 0xffeb;
const ALT_L: u32 = 0xffe9;
const SHIFT_L: u32 = 0xffe1;

const CONSUME_LEFT: &[u32] = &[SUPER_L, ALT_L, b'h' as u32];
const MOVE_UP: &[u32] = &[SUPER_L, SHIFT_L, b'k' as u32];
const MOVE_RIGHT: &[u32] = &[SUPER_L, SHIFT_L, b'l' as u32];

const DEFAULTS: &str = "";

fn activate(scenario: &Scenario, window: Window) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

fn widths(scenario: &Scenario, windows: &[Window]) -> TestResult<Vec<u16>> {
    windows
        .iter()
        .map(|&w| Ok(oracle::geometry(scenario.connection(), w)?.width))
        .collect()
}

/// Wait a bounded quiet window, then read the server. The WM drains the
/// injected events asynchronously, so a round trip alone does not order a
/// snapshot after them; this is a settle, not a synchronization primitive.
fn settle(scenario: &Scenario) -> TestResult<()> {
    scenario.round_trip()?;
    sleep(Duration::from_millis(120));
    scenario.round_trip()?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn owner_sequence_never_shrinks_tiles() -> TestResult<()> {
    let scenario = Scenario::start(DEFAULTS)?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, c)?;
    let windows = [a, b, c];
    let floor = widths(&scenario, &windows)?.into_iter().min().unwrap();

    for cycle in 0..20 {
        scenario.chord(CONSUME_LEFT)?;
        settle(&scenario)?;
        scenario.chord(MOVE_UP)?;
        settle(&scenario)?;
        let now = widths(&scenario, &windows)?;
        let min = now.iter().copied().min().unwrap();
        assert!(
            min + 1 >= floor,
            "cycle {cycle}: width shrank below {floor}: {now:?}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn extracting_a_tile_does_not_halve_widths() -> TestResult<()> {
    let scenario = Scenario::start(DEFAULTS)?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, c)?;
    let windows = [a, b, c];

    // Gather all three into one column so a horizontal move extracts a tile.
    scenario.chord(CONSUME_LEFT)?;
    settle(&scenario)?;
    scenario.chord(CONSUME_LEFT)?;
    settle(&scenario)?;
    let floor = widths(&scenario, &windows)?.into_iter().min().unwrap();

    for cycle in 0..20 {
        scenario.chord(MOVE_RIGHT)?;
        settle(&scenario)?;
        let now = widths(&scenario, &windows)?;
        let min = now.iter().copied().min().unwrap();
        // The old 50/50 split dropped this below the floor on the first step.
        assert!(
            min + 1 >= floor,
            "cycle {cycle}: extraction shrank a tile below {floor}: {now:?}"
        );
    }
    Ok(())
}
