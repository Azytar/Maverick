//! Short-ribbon alignment contracts.
//!
//! Alignment is a property of the *parking position* only: it splits the
//! existing "whole ribbon fits" branch of `ideal_scroll`, so a long ribbon must
//! be bit-identical under every alignment, and `Center` must reproduce the
//! historical centering exactly. STILLPOINT delegates to `ideal_scroll` when
//! the ribbon fits, so it inherits the same answer rather than defining a
//! second camera policy.

use maverick_core::config::LayoutConfig;
use maverick_core::layout::{ideal_scroll, ribbon_geom, stillpoint_scroll, FsCtx};
use maverick_core::types::{Client, Monitor, Rect, RibbonAlignment, State, WindowId};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    w: 800,
    h: 600,
};

fn config(alignment: RibbonAlignment, stillpoint: bool) -> LayoutConfig {
    LayoutConfig {
        gaps_inner: 0,
        gaps_outer: 0,
        stillpoint,
        ribbon_alignment: alignment,
        ..LayoutConfig::default()
    }
}

/// `columns` equal columns of `weight`: a ribbon of `columns * weight * 800`.
fn state(columns: usize, weight: f32) -> State {
    let mut st = State::new();
    st.monitors.push(Monitor::new(SCREEN, 1));
    let view = st.monitors[0].workspaces[0].id;
    for n in 1..=columns as WindowId {
        st.add_client(Client::new(n, 0, view));
        st.monitors[0].workspaces[0].add_tiled(n, weight);
    }
    for column in &mut st.monitors[0].workspaces[0].columns {
        column.weight = weight;
    }
    st
}

fn scroll(st: &State, cfg: &LayoutConfig) -> f32 {
    ideal_scroll(
        &st.monitors[0].workspaces[0],
        cfg,
        st.monitors[0].workarea,
        FsCtx::default(),
    )
}

#[test]
fn a_short_ribbon_parks_at_the_requested_edge() {
    // Two columns at 0.25 each: 400 world px inside an 800 px viewport.
    let st = state(2, 0.25);
    assert_eq!(scroll(&st, &config(RibbonAlignment::Left, false)), 0.0);
    assert_eq!(scroll(&st, &config(RibbonAlignment::Center, false)), -200.0);
    assert_eq!(scroll(&st, &config(RibbonAlignment::Right, false)), -400.0);
}

#[test]
fn centering_is_the_historical_default() {
    let st = state(2, 0.25);
    let cfg = LayoutConfig::default();
    assert_eq!(cfg.ribbon_alignment, RibbonAlignment::Center);
    // The historical short-ribbon camera was exactly `(total_w - wa.w) / 2`.
    let g = ribbon_geom(
        &st.monitors[0].workspaces[0],
        &cfg,
        st.monitors[0].workarea,
        &FsCtx::default(),
    );
    assert_eq!(scroll(&st, &cfg), (g.total_w - g.wa.w as f32) / 2.0);
}

#[test]
fn a_long_ribbon_ignores_alignment() {
    // Ten columns at 0.2 each: 1600 px, twice the viewport, so the camera has
    // real bounds and the alignment branch is not taken.
    let st = state(10, 0.2);
    let center = scroll(&st, &config(RibbonAlignment::Center, false));
    assert_eq!(scroll(&st, &config(RibbonAlignment::Left, false)), center);
    assert_eq!(scroll(&st, &config(RibbonAlignment::Right, false)), center);
}

#[test]
fn stillpoint_inherits_alignment_when_the_ribbon_fits() {
    for alignment in [
        RibbonAlignment::Left,
        RibbonAlignment::Center,
        RibbonAlignment::Right,
    ] {
        let st = state(2, 0.25);
        let cfg = config(alignment, true);
        let expected = scroll(&st, &cfg);
        let actual = stillpoint_scroll(
            &st.monitors[0].workspaces[0],
            &cfg,
            st.monitors[0].workarea,
            FsCtx::default(),
        );
        assert_eq!(actual, expected, "{alignment:?}");
    }
}
