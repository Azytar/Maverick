//! Column weight bounds must also be physical width bounds.
//!
//! `GrowColumn` stores a fraction of the usable ribbon width. These tests
//! project the arranged client after the bound is reached, so a passing
//! `weight == 1.0` cannot hide a frame that is still narrower than the ribbon.

use maverick_core::commands::{Command, GrowColumn};
use maverick_core::config::{DomainConfig, LayoutConfig};
use maverick_core::layout::{arrange, effective_gaps, inset_workarea, Placements, RibbonScratch};
use maverick_core::types::{Client, Focus, Monitor, Rect, State};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    w: 1000,
    h: 600,
};

fn base() -> LayoutConfig {
    LayoutConfig {
        border_w: 0,
        gaps_inner: 4,
        gaps_outer: 8,
        smart_gaps: false,
        column_width: 0.5,
        accordion_boost: 0.0,
        overview_min_scale: 0.25,
        overview_scale: 0.76,
        stillpoint: false,
        ..LayoutConfig::default()
    }
}

/// `cols` columns of equal weight, focused on the last one.
fn state_with(cols: u32) -> State {
    let mut state = State::new();
    state.monitors.push(Monitor::new(SCREEN, 1));
    let view = state.monitors[0].workspaces[0].id;
    for win in 1..=cols {
        state.add_client(Client::new(win, 0, view));
        state.monitors[0].workspaces[0].add_tiled(win, 0.5);
    }
    for column in &mut state.monitors[0].workspaces[0].columns {
        column.weight = 0.5;
    }
    let ws = &mut state.monitors[0].workspaces[0];
    ws.focus = Focus {
        column_idx: cols as usize - 1,
    };
    state.monitors[0].focused = Some(cols);
    state
}

/// Outer frame (content plus both borders) of `win` in the arranged layout.
fn outer_width(state: &State, cfg: &LayoutConfig, win: u32) -> u32 {
    let mut placements = Placements::new();
    arrange(
        state,
        0,
        cfg,
        &mut placements,
        &mut RibbonScratch::default(),
    );
    let (_, geom, border) = placements
        .iter()
        .find(|(id, _, _)| *id == win)
        .expect("grown window is placed");
    geom.w + 2 * border
}

#[test]
fn maximum_weight_reaches_the_usable_ribbon_width() {
    let variants = [
        base(),
        LayoutConfig {
            gaps_inner: 0,
            gaps_outer: 0,
            ..base()
        },
        LayoutConfig {
            border_w: 2,
            ..base()
        },
        LayoutConfig {
            accordion_boost: 0.1,
            ..base()
        },
        LayoutConfig {
            smart_gaps: true,
            ..base()
        },
    ];
    for cfg in variants {
        let domain = DomainConfig { layout: cfg };
        for cols in 1..=3u32 {
            let mut state = state_with(cols);
            for _ in 0..100 {
                GrowColumn(500).execute(&mut state, &domain);
            }
            let weight = state.monitors[0].workspaces[0].columns[cols as usize - 1].weight;
            assert_eq!(weight, 1.0, "cols={cols} cfg={cfg:?}");

            let (_, gap_outer) = effective_gaps(&state.monitors[0].workspaces[0], &cfg);
            let usable = inset_workarea(state.monitors[0].workarea, gap_outer).w;
            assert_eq!(
                outer_width(&state, &cfg, cols),
                usable,
                "cols={cols} cfg={cfg:?}"
            );

            let saturated = GrowColumn(500).execute(&mut state, &domain);
            assert!(
                saturated.effects.is_empty(),
                "growth at the bound emitted {:?} (cols={cols} cfg={cfg:?})",
                saturated.effects
            );
        }
    }
}

#[test]
fn minimum_weight_saturates_and_can_grow_back() {
    let cfg = base();
    let domain = DomainConfig { layout: cfg };
    let mut state = state_with(1);
    for _ in 0..100 {
        GrowColumn(-500).execute(&mut state, &domain);
    }
    assert_eq!(state.monitors[0].workspaces[0].columns[0].weight, 0.05);

    let saturated = GrowColumn(-500).execute(&mut state, &domain);
    assert!(
        saturated.effects.is_empty(),
        "shrink at the floor emitted effects"
    );

    let grown = GrowColumn(500).execute(&mut state, &domain);
    assert!(!grown.effects.is_empty(), "growth from the floor must work");
}
