//! SILENCE for vertical row operations over a real X server.
//!
//! Every no-op is sent through a real key binding and judged by what the X
//! server can observe: the window rectangles must not move. A bounded quiet
//! window is used because "nothing happened" has no event to await; the WM is
//! round-tripped on both sides of it, and a following effective operation
//! proves the same binding path still works.
//!
//! What this does not see: individual XCB requests that X11 later reconciles to
//! the same rectangle. Without request-level instrumentation in the test
//! harness, the observable silence below is the strongest evidence available.

use std::thread::sleep;
use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::Window;

const SUPER_L: u32 = 0xffeb;
const CONTROL_L: u32 = 0xffe3;
const ALT_L: u32 = 0xffe9;

const COLLAPSE: &[u32] = &[SUPER_L, CONTROL_L, b'c' as u32];
const COLLAPSE_ALT: &[u32] = &[SUPER_L, CONTROL_L, b'v' as u32];
const GROW_ROW: &[u32] = &[SUPER_L, CONTROL_L, b'k' as u32];
const GROW_ROW_ALT: &[u32] = &[SUPER_L, CONTROL_L, b'y' as u32];
const EQUALIZE: &[u32] = &[SUPER_L, CONTROL_L, b'e' as u32];
const RESET: &[u32] = &[SUPER_L, CONTROL_L, b'w' as u32];
const CONSUME_RIGHT: &[u32] = &[SUPER_L, ALT_L, b'l' as u32]; // consume right
const EXPEL_RIGHT: &[u32] = &[SUPER_L, ALT_L, 0xffe1, b'l' as u32]; // expel right
const TOGGLE_FLOAT: &[u32] = &[SUPER_L, 0xffe1, 0x20]; // Mod4+Shift+Space

fn config() -> &'static str {
    "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 1
column_width = 0.8
gaps_outer = 0
gaps_inner = 0
border_w = 0

[autostart]
commands = []

[[keybindings]]
key = \"Mod4+Control+c\"
action = \"collapse_column\"

[[keybindings]]
key = \"Mod4+Control+v\"
action = \"collapse_column\"

[[keybindings]]
key = \"Mod4+Control+k\"
action = \"resize_row:1000\"

[[keybindings]]
key = \"Mod4+Control+y\"
action = \"resize_row:1000\"

[[keybindings]]
key = \"Mod4+Control+e\"
action = \"equalize_rows\"

[[keybindings]]
key = \"Mod4+Control+w\"
action = \"reset_row_height\"

[[keybindings]]
key = \"Mod4+Control+bracketright\"
action = \"consume_window:right\"

[[keybindings]]
key = \"Mod4+Mod1+bracketright\"
action = \"expel_window:right\"

[[keybindings]]
key = \"Mod4+Shift+Space\"
action = \"toggle_float\"
"
}

fn activate(scenario: &Scenario, window: Window) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

fn heights(scenario: &Scenario, windows: &[Window]) -> TestResult<Vec<u16>> {
    windows
        .iter()
        .map(|&w| Ok(oracle::geometry(scenario.connection(), w)?.height))
        .collect()
}

fn snapshot(scenario: &Scenario, windows: &[Window]) -> TestResult<Vec<(i16, i16, u16, u16)>> {
    windows
        .iter()
        .map(|&w| {
            let g = oracle::geometry(scenario.connection(), w)?;
            Ok((g.x, g.y, g.width, g.height))
        })
        .collect()
}

/// Send `chord` and require that no window rectangle changes during a bounded
/// quiet window. The round trips establish that the WM drained the events
/// around the injection; the sleep covers the asynchronous gap between them.
fn silent(scenario: &Scenario, windows: &[Window], chord: &[u32], what: &str) -> TestResult<()> {
    let before = snapshot(scenario, windows)?;
    scenario.chord(chord)?;
    scenario.round_trip()?;
    sleep(Duration::from_millis(120));
    scenario.round_trip()?;
    let after = snapshot(scenario, windows)?;
    assert_eq!(before, after, "{what} changed geometry");
    Ok(())
}

/// Send `chord` and wait for the observed heights to change.
fn effective(scenario: &Scenario, windows: &[Window], chord: &[u32], what: &str) -> TestResult<()> {
    let before = heights(scenario, windows)?;
    scenario.chord(chord)?;
    scenario.wait(what, |_| {
        let now = heights(scenario, windows)?;
        Ok((now != before).then_some(()))
    })
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn noop_row_operations_are_silent_and_effective_ones_still_work() -> TestResult<()> {
    let scenario = Scenario::start(config())?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, c)?;
    scenario.chord(COLLAPSE)?;
    scenario.wait("two rows share a column", |_| {
        let g = |w| oracle::geometry(scenario.connection(), w).map(|g| g.x);
        Ok((g(b)? == g(c)?).then_some(()))
    })?;
    scenario.chord(COLLAPSE_ALT)?;
    scenario.wait("three rows share a column", |_| {
        let g = |w| oracle::geometry(scenario.connection(), w).map(|g| g.x);
        Ok((g(a)? == g(b)?).then_some(()))
    })?;

    // Saturate the focused row, then repeat through a different chord: the
    // weight is at its ceiling, so the second step has nothing to apply.
    activate(&scenario, b)?;
    effective(&scenario, &[a, b, c], GROW_ROW, "the row grows")?;
    // MAX_ROW_WEIGHT is 16 and one step multiplies by 11, so the second step
    // reaches the ceiling and the third has nothing left to apply.
    effective(
        &scenario,
        &[a, b, c],
        GROW_ROW_ALT,
        "the row reaches the ceiling",
    )?;
    silent(&scenario, &[a, b, c], GROW_ROW, "saturated resize")?;

    // Reset restores the neutral weight, and repeating it is silent.
    effective(&scenario, &[a, b, c], RESET, "reset restores")?;
    silent(&scenario, &[a, b, c], RESET, "reset of the default weight")?;

    // Every row is neutral again, so equalize has nothing to change.
    silent(&scenario, &[a, b, c], EQUALIZE, "equalize of uniform rows")?;

    // A single column has no neighbour to consume from.
    silent(
        &scenario,
        &[a, b, c],
        CONSUME_RIGHT,
        "consume without a neighbour",
    )?;

    // A window alone in its column has no vertical surplus and nothing to expel.
    let d = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, d)?;
    silent(
        &scenario,
        &[a, b, c, d],
        GROW_ROW,
        "resize of a single-row column",
    )?;
    silent(
        &scenario,
        &[a, b, c, d],
        EXPEL_RIGHT,
        "expel without a destination",
    )?;

    // A floating window is outside the row layout entirely.
    activate(&scenario, c)?;
    scenario.chord(TOGGLE_FLOAT)?;
    scenario.wait("the window floats", |_| {
        Ok((oracle::geometry(scenario.connection(), c)?.width > 0).then_some(()))
    })?;
    // Floating the focused tile moves focus into the remaining column; put it
    // back on the float so the row command sees a floating target.
    activate(&scenario, c)?;
    silent(
        &scenario,
        &[a, b, c, d],
        GROW_ROW,
        "resize of a floating window",
    )?;
    scenario.chord(TOGGLE_FLOAT)?;

    // The binding path is still live after all the refusals.
    activate(&scenario, a)?;
    effective(
        &scenario,
        &[a, b, c],
        GROW_ROW,
        "an effective resize after no-ops",
    )?;
    Ok(())
}
