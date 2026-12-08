//! Weighted row actions through real key bindings.
//!
//! Sequential steps use distinct chords and wait for the observable result
//! before the next one: a repeated identical chord is rate-limited for
//! discrete actions, and an action that has not been arranged yet cannot be
//! distinguished from one that was suppressed.

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::Window;

const SUPER_L: u32 = 0xffeb;
const CONTROL_L: u32 = 0xffe3;

const COLLAPSE: &[u32] = &[SUPER_L, CONTROL_L, b'c' as u32];
const COLLAPSE_ALT: &[u32] = &[SUPER_L, CONTROL_L, b'v' as u32];
const GROW_ROW: &[u32] = &[SUPER_L, CONTROL_L, b'k' as u32];
const GROW_ROW_ALT: &[u32] = &[SUPER_L, CONTROL_L, b'y' as u32];
const SHRINK_ROW: &[u32] = &[SUPER_L, CONTROL_L, b'u' as u32];
const EQUALIZE: &[u32] = &[SUPER_L, CONTROL_L, b'e' as u32];
const RESET: &[u32] = &[SUPER_L, CONTROL_L, b'r' as u32];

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
action = \"resize_row:10\"

[[keybindings]]
key = \"Mod4+Control+y\"
action = \"resize_row:10\"

[[keybindings]]
key = \"Mod4+Control+u\"
action = \"resize_row:-10\"

[[keybindings]]
key = \"Mod4+Control+e\"
action = \"equalize_rows\"

[[keybindings]]
key = \"Mod4+Control+r\"
action = \"reset_row_height\"
"
}

fn activate(scenario: &Scenario, window: Window) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

fn height(scenario: &Scenario, window: Window) -> TestResult<u16> {
    Ok(oracle::geometry(scenario.connection(), window)?.height)
}

fn x(scenario: &Scenario, window: Window) -> TestResult<i16> {
    Ok(oracle::geometry(scenario.connection(), window)?.x)
}

fn three_rows(scenario: &Scenario) -> TestResult<[Window; 3]> {
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;
    activate(scenario, c)?;
    // The third window's column is focused after `add_tiled`. Wait for each
    // merge before sending the next chord: the WM drains asynchronously.
    scenario.chord(COLLAPSE)?;
    scenario.wait("two rows share a column", |_| {
        Ok((x(scenario, b)? == x(scenario, c)?).then_some(()))
    })?;
    scenario.chord(COLLAPSE_ALT)?;
    scenario.wait("three rows share a column", |_| {
        Ok((x(scenario, a)? == x(scenario, b)?).then_some(()))
    })?;
    Ok([a, b, c])
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn bound_row_keys_resize_equalize_and_reset() -> TestResult<()> {
    let scenario = Scenario::start(config())?;
    let [a, b, c] = three_rows(&scenario)?;

    let before: Vec<u16> = [a, b, c]
        .iter()
        .map(|&w| height(&scenario, w))
        .collect::<Result<_, _>>()?;
    let total: u32 = before.iter().map(|&h| u32::from(h)).sum();
    let max = before.iter().copied().max().unwrap();
    let x_before = x(&scenario, a)?;

    scenario.chord(GROW_ROW)?;
    scenario.wait("the focused row grows from the keyboard", |_| {
        let heights: Vec<u16> = [a, b, c]
            .iter()
            .map(|&w| height(&scenario, w))
            .collect::<Result<_, _>>()?;
        Ok((heights.iter().copied().max().unwrap() > max).then_some(()))
    })?;
    let grown: Vec<u16> = [a, b, c]
        .iter()
        .map(|&w| height(&scenario, w))
        .collect::<Result<_, _>>()?;
    let grown_max = grown.iter().copied().max().unwrap();
    assert_eq!(
        grown.iter().map(|&h| u32::from(h)).sum::<u32>(),
        total,
        "keyboard resize changed the column budget"
    );
    assert_eq!(
        x(&scenario, a)?,
        x_before,
        "keyboard resize moved the camera"
    );

    scenario.chord(SHRINK_ROW)?;
    scenario.wait("the focused row shrinks back", |_| {
        let heights: Vec<u16> = [a, b, c]
            .iter()
            .map(|&w| height(&scenario, w))
            .collect::<Result<_, _>>()?;
        Ok((heights.iter().copied().max().unwrap() < grown_max).then_some(()))
    })?;

    scenario.chord(EQUALIZE)?;
    scenario.wait("equalize balances from the keyboard", |_| {
        let heights: Vec<u16> = [a, b, c]
            .iter()
            .map(|&w| height(&scenario, w))
            .collect::<Result<_, _>>()?;
        let max = heights.iter().copied().max().unwrap();
        let min = heights.iter().copied().min().unwrap();
        Ok((max - min <= 1).then_some(()))
    })?;

    scenario.chord(GROW_ROW_ALT)?;
    scenario.wait("a row grows again", |_| {
        let heights: Vec<u16> = [a, b, c]
            .iter()
            .map(|&w| height(&scenario, w))
            .collect::<Result<_, _>>()?;
        let max = heights.iter().copied().max().unwrap();
        let min = heights.iter().copied().min().unwrap();
        Ok((max - min > 1).then_some(()))
    })?;
    scenario.chord(RESET)?;
    scenario.wait("reset restores from the keyboard", |_| {
        let heights: Vec<u16> = [a, b, c]
            .iter()
            .map(|&w| height(&scenario, w))
            .collect::<Result<_, _>>()?;
        let max = heights.iter().copied().max().unwrap();
        let min = heights.iter().copied().min().unwrap();
        Ok((max - min <= 1).then_some(()))
    })?;
    Ok(())
}
