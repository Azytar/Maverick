//! The compiled default keymap, exercised through real key events.
//!
//! The scenario writes an empty configuration file, so every binding comes
//! from `compiled_config()`. Geometry is observed through X11; no action is
//! dispatched over IPC. These tests need Xvfb and a release binary.

use std::thread::sleep;
use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use x11rb::protocol::xproto::Window;

const SUPER_L: u32 = 0xffeb;
const CONTROL_L: u32 = 0xffe3;
const ALT_L: u32 = 0xffe9;
const SHIFT_L: u32 = 0xffe1;

const COLLAPSE: &[u32] = &[SUPER_L, CONTROL_L, b'c' as u32];
const CTRL_H: &[u32] = &[SUPER_L, CONTROL_L, b'h' as u32];
const CTRL_J: &[u32] = &[SUPER_L, CONTROL_L, b'j' as u32];
const CTRL_K: &[u32] = &[SUPER_L, CONTROL_L, b'k' as u32];
const CTRL_L: &[u32] = &[SUPER_L, CONTROL_L, b'l' as u32];
const RESET: &[u32] = &[SUPER_L, CONTROL_L, b'w' as u32];
const EQUALIZE: &[u32] = &[SUPER_L, CONTROL_L, b'e' as u32];
const CONSUME_LEFT: &[u32] = &[SUPER_L, ALT_L, b'h' as u32];
const EXPEL_RIGHT: &[u32] = &[SUPER_L, ALT_L, SHIFT_L, b'l' as u32];
// Transitional aliases for the previous bracket grammar.
const CONSUME_LEFT_ALIAS: &[u32] = &[SUPER_L, CONTROL_L, 0x5b];
const EXPEL_RIGHT_ALIAS: &[u32] = &[SUPER_L, ALT_L, 0x5d];

/// An empty config file is the compiled default in every field.
const DEFAULTS: &str = "";

fn activate(scenario: &Scenario, window: Window) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

fn geom(scenario: &Scenario, window: Window) -> TestResult<(i16, i16, u16, u16)> {
    let g = oracle::geometry(scenario.connection(), window)?;
    Ok((g.x, g.y, g.width, g.height))
}

fn height(scenario: &Scenario, window: Window) -> TestResult<u16> {
    Ok(geom(scenario, window)?.3)
}

fn width(scenario: &Scenario, window: Window) -> TestResult<u16> {
    Ok(geom(scenario, window)?.2)
}

fn x(scenario: &Scenario, window: Window) -> TestResult<i16> {
    Ok(geom(scenario, window)?.0)
}

/// Merge the focused columns until every window shares one column.
fn one_column(scenario: &Scenario, windows: &[Window]) -> TestResult<()> {
    for remaining in (1..windows.len()).rev() {
        scenario.chord(COLLAPSE)?;
        // `collapse_column` is a discrete action and keeps the 60 ms duplicate
        // window; the next identical chord must arrive after it.
        sleep(Duration::from_millis(80));
        scenario.wait("two columns merge", |_| {
            let mut xs: Vec<i16> = windows
                .iter()
                .map(|&w| x(scenario, w))
                .collect::<Result<_, _>>()?;
            xs.sort_unstable();
            xs.dedup();
            Ok((xs.len() == remaining).then_some(()))
        })?;
    }
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn default_ctrl_h_and_l_resize_the_focused_column() -> TestResult<()> {
    let scenario = Scenario::start(DEFAULTS)?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, b)?;

    let before = width(&scenario, b)?;
    scenario.chord(CTRL_L)?;
    scenario.wait("Mod4+Ctrl+L grows the column", |_| {
        Ok((width(&scenario, b)? > before).then_some(()))
    })?;
    let grown = width(&scenario, b)?;
    scenario.chord(CTRL_H)?;
    scenario.wait("Mod4+Ctrl+H shrinks the column", |_| {
        Ok((width(&scenario, b)? < grown).then_some(()))
    })?;
    // The neighbour keeps its own width in the true-scroll model.
    assert_ne!(x(&scenario, a)?, x(&scenario, b)?);
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn default_ctrl_k_and_j_resize_the_focused_row() -> TestResult<()> {
    let scenario = Scenario::start(DEFAULTS)?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, c)?;
    one_column(&scenario, &[a, b, c])?;

    let before = height(&scenario, c)?;
    let x_before = x(&scenario, c)?;
    scenario.chord(CTRL_K)?;
    scenario.wait("Mod4+Ctrl+K grows the row", |_| {
        Ok((height(&scenario, c)? > before).then_some(()))
    })?;
    let grown = height(&scenario, c)?;
    scenario.chord(CTRL_J)?;
    scenario.wait("Mod4+Ctrl+J shrinks the row", |_| {
        Ok((height(&scenario, c)? < grown).then_some(()))
    })?;
    // Vertical resize must neither move the row nor change the focus.
    assert_eq!(x(&scenario, c)?, x_before);
    scenario.wait_focus(c)?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn consecutive_resize_presses_accumulate() -> TestResult<()> {
    let scenario = Scenario::start(DEFAULTS)?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    let c = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, c)?;
    one_column(&scenario, &[a, b, c])?;

    let base = height(&scenario, c)?;
    scenario.chord(CTRL_K)?;
    scenario.wait("one step applies", |_| {
        Ok((height(&scenario, c)? > base).then_some(()))
    })?;
    let one = height(&scenario, c)?;

    scenario.chord(RESET)?;
    scenario.wait("reset restores the row", |_| {
        Ok((height(&scenario, c)? == base).then_some(()))
    })?;

    // Two presses with no wait between them: the continuous action must not
    // suppress the second one as a duplicate.
    scenario.chord(CTRL_K)?;
    scenario.chord(CTRL_K)?;
    scenario.wait("both steps apply", |_| {
        Ok((height(&scenario, c)? > one).then_some(()))
    })?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn default_tile_and_row_commands_are_bound() -> TestResult<()> {
    let scenario = Scenario::start(DEFAULTS)?;
    let a = scenario.create_managed(&ClientSpec::default())?;
    let b = scenario.create_managed(&ClientSpec::default())?;
    activate(&scenario, b)?;

    scenario.chord(CONSUME_LEFT)?;
    scenario.wait("consume merges into the neighbour", |_| {
        Ok((x(&scenario, a)? == x(&scenario, b)?).then_some(()))
    })?;

    // Both windows now share a column, so the focused row has surplus.
    scenario.chord(CTRL_K)?;
    scenario.wait("the row grows", |_| {
        let h = [height(&scenario, a)?, height(&scenario, b)?];
        Ok((h[0] != h[1]).then_some(()))
    })?;
    scenario.chord(EQUALIZE)?;
    scenario.wait("equalize balances the rows", |_| {
        let h = [height(&scenario, a)?, height(&scenario, b)?];
        Ok((h[0].abs_diff(h[1]) <= 1).then_some(()))
    })?;
    // Reset is bound even when equalize already made the rows neutral.
    scenario.chord(RESET)?;
    scenario.round_trip()?;

    scenario.chord(EXPEL_RIGHT)?;
    scenario.wait("expel opens a new column", |_| {
        Ok((x(&scenario, b)? > x(&scenario, a)?).then_some(()))
    })?;

    // The bracket grammar remains a working alias.
    scenario.chord(CONSUME_LEFT_ALIAS)?;
    scenario.wait("the consume alias merges back", |_| {
        Ok((x(&scenario, a)? == x(&scenario, b)?).then_some(()))
    })?;
    scenario.chord(EXPEL_RIGHT_ALIAS)?;
    scenario.wait("the expel alias opens a column", |_| {
        Ok((x(&scenario, b)? > x(&scenario, a)?).then_some(()))
    })?;
    Ok(())
}
