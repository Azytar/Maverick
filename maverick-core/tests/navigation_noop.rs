//! Navigation transitions that change nothing must produce nothing.
//!
//! These drive the real `FocusDirection`/`GrowColumn` commands against a
//! `State`, with no X server, and assert on the returned effects and event: the
//! command layer is where "this transition is ineffective" is known.

use maverick_core::commands::{Command, FocusDirection, GrowColumn};
use maverick_core::config::{DomainConfig, LayoutConfig};
use maverick_core::effect::Effect;
use maverick_core::layout::{arrange, inset_workarea, Placements, RibbonScratch};
use maverick_core::types::{Client, Dir, Focus, Monitor, Rect, State};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    w: 1000,
    h: 600,
};

fn config() -> LayoutConfig {
    LayoutConfig {
        border_w: 0,
        gaps_inner: 4,
        gaps_outer: 8,
        smart_gaps: false,
        column_width: 0.5,
        accordion_boost: 0.0,
        overview_zoom_min: 0.25,
        overview_scale: 0.76,
        stillpoint: false,
    }
}

fn state() -> State {
    let mut state = State::new();
    state.monitors.push(Monitor::new(SCREEN, 1));
    state
}

fn add_tiled(state: &mut State, win: u32, weight: f32) {
    let view = state.monitors[0].workspaces[0].id;
    state.add_client(Client::new(win, 0, view));
    state.monitors[0].workspaces[0].add_tiled(win, weight);
}

fn focus_window(state: &mut State, win: u32) {
    let ws = &mut state.monitors[0].workspaces[0];
    let (ci, ri) = ws.index_of_window(win).expect("window is tiled");
    ws.focus = Focus { column_idx: ci };
    ws.columns[ci].focused = ri;
    state.monitors[0].focused = Some(win);
}

/// One column is the whole ribbon: both horizontal directions land on the
/// column that already has focus. No unfocus, no arrange, no focus event.
#[test]
fn horizontal_navigation_in_a_single_column_is_a_noop() {
    let mut state = state();
    add_tiled(&mut state, 1, 1.0);
    focus_window(&mut state, 1);
    let cfg = DomainConfig::default();

    for dir in [Dir::Left, Dir::Right] {
        let report = FocusDirection(dir).execute(&mut state, &cfg);
        assert!(
            report.effects.is_empty(),
            "{dir:?} emitted {:?}",
            report.effects
        );
        assert!(report.event.is_none(), "{dir:?} emitted {:?}", report.event);
    }
}

/// Horizontal navigation carries the row over, so with one column and several
/// rows it still selects the same window.
#[test]
fn horizontal_navigation_keeps_the_row_in_a_single_column() {
    let mut state = state();
    add_tiled(&mut state, 1, 1.0);
    add_tiled(&mut state, 2, 1.0);
    state.monitors[0].workspaces[0].columns[0].windows.push(2);
    state.monitors[0].workspaces[0].columns.remove(1);
    focus_window(&mut state, 2);
    let cfg = DomainConfig::default();

    let report = FocusDirection(Dir::Right).execute(&mut state, &cfg);
    assert!(report.effects.is_empty(), "emitted {:?}", report.effects);
    assert!(report.event.is_none(), "emitted {:?}", report.event);
    assert_eq!(state.monitors[0].workspaces[0].columns[0].focused, 1);
}

/// A camera left displaced by another command is the one thing a no-op
/// navigation still owes: the arrange that settles it, and no focus event.
#[test]
fn a_displaced_camera_is_settled_without_a_focus_event() {
    let mut state = state();
    add_tiled(&mut state, 1, 1.0);
    focus_window(&mut state, 1);
    state.monitors[0].workspaces[0].camera.snap(120.0);
    let cfg = DomainConfig::default();

    let report = FocusDirection(Dir::Right).execute(&mut state, &cfg);
    assert_eq!(report.effects.len(), 1, "emitted {:?}", report.effects);
    assert!(matches!(report.effects[0], Effect::ArrangeMonitor(0)));
    assert!(report.event.is_none(), "emitted {:?}", report.event);
    assert_eq!(state.monitors[0].workspaces[0].camera.position, 0.0);
}

/// Circular navigation across columns is a real transition and keeps its
/// unfocus/focus/arrange sequence and its event.
#[test]
fn circular_navigation_between_columns_is_preserved() {
    let mut state = state();
    add_tiled(&mut state, 1, 0.5);
    add_tiled(&mut state, 2, 0.5);
    focus_window(&mut state, 1);
    let cfg = DomainConfig::default();

    let report = FocusDirection(Dir::Left).execute(&mut state, &cfg);
    assert_eq!(state.monitors[0].workspaces[0].focus.column_idx, 1);
    assert!(report
        .effects
        .iter()
        .any(|e| matches!(e, Effect::ArrangeMonitor(0))));
    assert!(
        report.event.is_some(),
        "circular navigation must announce focus"
    );
}

/// Cycling the focus stack with a single window repeats the same focus.
#[test]
fn next_and_prev_with_one_window_are_noops() {
    let mut state = state();
    add_tiled(&mut state, 1, 1.0);
    focus_window(&mut state, 1);
    state.monitors[0].focus_stack.push(1);
    let cfg = DomainConfig::default();

    for dir in [Dir::Next, Dir::Prev] {
        let report = FocusDirection(dir).execute(&mut state, &cfg);
        assert!(
            report.effects.is_empty(),
            "{dir:?} emitted {:?}",
            report.effects
        );
        assert!(report.event.is_none(), "{dir:?} emitted {:?}", report.event);
    }
}

/// A stale column cursor is repaired even when the navigation itself lands on
/// the focused window.
#[test]
fn an_out_of_range_focus_slot_is_repaired() {
    let mut state = state();
    add_tiled(&mut state, 1, 1.0);
    focus_window(&mut state, 1);
    state.monitors[0].workspaces[0].focus = Focus { column_idx: 7 };
    let cfg = DomainConfig::default();

    let report = FocusDirection(Dir::Right).execute(&mut state, &cfg);
    assert_eq!(state.monitors[0].workspaces[0].focus.column_idx, 0);
    assert!(report.event.is_none(), "emitted {:?}", report.event);
}

/// At the weight bound the column's outer frame is exactly the usable ribbon
/// width, and further growth or shrinkage at the bound emits nothing.
#[test]
fn a_column_at_maximum_weight_fills_the_usable_width_and_saturates() {
    let mut state = state();
    add_tiled(&mut state, 1, 0.5);
    focus_window(&mut state, 1);
    let cfg = DomainConfig::default();

    for _ in 0..100 {
        GrowColumn(500).execute(&mut state, &cfg);
    }
    let weight = state.monitors[0].workspaces[0].columns[0].weight;
    assert_eq!(weight, 1.0);

    let (_, gap_outer) =
        maverick_core::layout::effective_gaps(&state.monitors[0].workspaces[0], &config());
    let usable = inset_workarea(state.monitors[0].workarea, gap_outer).w;
    let mut placements = Placements::new();
    arrange(
        &state,
        0,
        &config(),
        &mut placements,
        &mut RibbonScratch::default(),
    );
    let (_, geom, border) = placements.iter().find(|(id, _, _)| *id == 1).unwrap();
    assert_eq!(
        geom.w + 2 * border,
        usable,
        "outer frame {geom:?} border {border}"
    );

    let grow = GrowColumn(500).execute(&mut state, &cfg);
    assert!(grow.effects.is_empty());
    let shrink = GrowColumn(-500).execute(&mut state, &cfg);
    assert!(
        !shrink.effects.is_empty(),
        "shrinking from the bound must work"
    );
}
