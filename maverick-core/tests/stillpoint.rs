//! STILLPOINT camera-policy contracts.
//!
//! These pin the *policy*: a focus change to an already visible column keeps
//! the camera exactly, an invisible one moves it by the least amount, and the
//! move is never larger than what Scroll's centering would do. They do not
//! claim any X11 or performance result; the native campaign is separate.

use maverick_core::config::LayoutConfig;
use maverick_core::layout::{
    arrange, ideal_scroll, stillpoint_scroll, FsCtx, Placements, RibbonScratch,
};
use maverick_core::types::{Client, Monitor, Rect, State, WindowId};

const SCREEN_W: u32 = 800;
const SCREEN_H: u32 = 600;
const COLUMNS: usize = 10;
const WEIGHT: f32 = 0.2;

fn config(stillpoint: bool) -> LayoutConfig {
    LayoutConfig {
        border_w: 0,
        gaps_inner: 0,
        gaps_outer: 0,
        smart_gaps: false,
        column_width: WEIGHT,
        accordion_boost: 0.0,
        overview_min_scale: 0.25,
        overview_scale: 0.76,
        stillpoint,
        ..LayoutConfig::default()
    }
}

/// Ten equal columns: the ribbon (1600 px) is twice the viewport, so the
/// camera has real room to move and the bounds do not mask the policy.
fn workspace() -> State {
    let mut st = State::new();
    st.monitors.push(Monitor::new(
        Rect {
            x: 0,
            y: 0,
            w: SCREEN_W,
            h: SCREEN_H,
        },
        1,
    ));
    let view = st.monitors[0].workspaces[0].id;
    let mon = &mut st.monitors[0];
    assert!(mon.view_navigator.goto(&mon.workspaces, view));
    for n in 1..=COLUMNS as WindowId {
        st.add_client(Client::new(n, 0, view));
        st.monitors[0].workspaces[0].add_tiled(n, WEIGHT);
    }
    // The first column is created at full width by `add_tiled`; give every
    // column the same weight so the ribbon is uniform and twice the viewport.
    for column in &mut st.monitors[0].workspaces[0].columns {
        column.weight = WEIGHT;
    }
    st
}

fn workarea(st: &State) -> Rect {
    st.monitors[0].workarea
}

fn focus(st: &mut State, column: usize) {
    st.monitors[0].workspaces[0].focus.column_idx = column;
}

fn set_camera(st: &mut State, position: f32) {
    st.monitors[0].workspaces[0].camera.snap(position);
}

fn still(st: &State) -> f32 {
    let cfg = config(true);
    stillpoint_scroll(
        &st.monitors[0].workspaces[0],
        &cfg,
        workarea(st),
        FsCtx::default(),
    )
}

fn ideal(st: &State) -> f32 {
    let cfg = config(false);
    ideal_scroll(
        &st.monitors[0].workspaces[0],
        &cfg,
        workarea(st),
        FsCtx::default(),
    )
}

#[test]
fn focusing_a_visible_column_does_not_move_the_camera() {
    let mut st = workspace();
    set_camera(&mut st, 0.0);
    // Column 3 spans 480..640, entirely inside the 800 px viewport.
    focus(&mut st, 3);
    assert_eq!(still(&st), 0.0);
    // Scroll would center it; that is the policy difference under test.
    assert_eq!(ideal(&st), 160.0);
}

#[test]
fn an_invisible_column_moves_the_camera_by_the_minimum() {
    let mut st = workspace();
    set_camera(&mut st, 0.0);
    // Column 6 spans 960..1120. The nearest visible camera puts its right
    // edge on the viewport's right edge: 960 + 160 - 800 = 320.
    focus(&mut st, 6);
    assert_eq!(still(&st), 320.0);
    // Centering needs 640, i.e. 320 px more travel for the same focus.
    assert_eq!(ideal(&st), 640.0);
}

#[test]
fn a_partially_visible_column_is_completed_not_recentered() {
    let mut st = workspace();
    // Column 5 spans 800..960: its left edge is exactly on the boundary, so
    // the minimal correction is one full column width.
    set_camera(&mut st, 100.0);
    focus(&mut st, 5);
    assert_eq!(still(&st), 160.0);
    // The policy is now satisfied and idempotent.
    let settled = still(&st);
    set_camera(&mut st, settled);
    assert_eq!(still(&st), settled);
}

#[test]
fn stillpoint_never_travels_further_than_centering() {
    for start in [0.0_f32, 37.5, 160.0, 400.0, 777.0, 900.0] {
        for column in 0..COLUMNS {
            let mut st = workspace();
            set_camera(&mut st, start);
            focus(&mut st, column);
            let a = still(&st);
            let b = ideal(&st);
            assert!(
                (a - start).abs() <= (b - start).abs() + 1e-4,
                "policy {a} from {start} travels further than centering {b} (column {column})"
            );
            // Satisfied after the move, and a second application is a no-op.
            set_camera(&mut st, a);
            assert_eq!(still(&st), a);
        }
    }
}

#[test]
fn focusing_a_visible_column_materializes_the_same_geometry() {
    let mut st = workspace();
    set_camera(&mut st, 0.0);
    let cfg = config(true);
    let mut before = Placements::new();
    let mut after = Placements::new();
    let mut scratch = RibbonScratch::default();
    arrange(&st, 0, &cfg, &mut before, &mut scratch);
    focus(&mut st, 3);
    let settled = still(&st);
    st.monitors[0].workspaces[0].camera.snap(settled);
    arrange(&st, 0, &cfg, &mut after, &mut scratch);
    assert_eq!(
        before, after,
        "a visible focus change must not move any client"
    );
}

#[test]
fn alternating_between_two_visible_columns_is_immobile() {
    let mut st = workspace();
    set_camera(&mut st, 0.0);
    // Columns 3 (480..640) and 4 (640..800) are both fully visible.
    for round in 0..4 {
        focus(&mut st, 3 + round % 2);
        assert_eq!(still(&st), 0.0, "STILLPOINT moved on a visible ping-pong");
        assert!(
            ideal(&st) > 0.0,
            "Scroll is expected to re-center, otherwise the workload is not eligible"
        );
    }
}

#[test]
fn stillpoint_is_off_by_default() {
    assert!(!LayoutConfig::default().stillpoint);
}
