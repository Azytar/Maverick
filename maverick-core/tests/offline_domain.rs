//! Offline domain execution: state transitions, layout and presentation run
//! without an X server, an application config or a command dispatcher.
//!
//! These exercise the real public API (`State`, `Workspace`, `Monitor`,
//! `layout::arrange`, `present::present_into`) rather than a parallel model, so
//! the pure domain path is demonstrated by consumers, not asserted by name.

use maverick_core::commands::{
    Command, FocusDirection, GrowColumn, SetLayout, ToggleFloat, ToggleFullscreen,
};
use maverick_core::config::{DomainConfig, LayoutConfig};
use maverick_core::desired::DesiredState;
use maverick_core::layout::{arrange, Placements, RibbonScratch};
use maverick_core::present::present_into;
use maverick_core::types::{
    Client, Dir, Focus, LayoutKind, Monitor, Rect, State, WinFlags, WindowId,
};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    w: 1000,
    h: 600,
};

fn config() -> LayoutConfig {
    LayoutConfig {
        border_w: 0,
        gaps_inner: 0,
        gaps_outer: 0,
        smart_gaps: false,
        column_width: 0.5,
        accordion_boost: 0.0,
        overview_min_scale: 0.25,
        overview_scale: 0.76,
        stillpoint: false,
        ..LayoutConfig::default()
    }
}

fn state() -> State {
    let mut state = State::new();
    state.monitors.push(Monitor::new(SCREEN, 1));
    state
}

fn add_tiled(state: &mut State, win: WindowId) {
    let view = state.monitors[0].workspaces[0].id;
    state.add_client(Client::new(win, 0, view));
    state.monitors[0].workspaces[0].add_tiled(win, 0.5);
}

fn arrange_state(state: &State) -> Placements {
    let mut out = Placements::new();
    arrange(state, 0, &config(), &mut out, &mut RibbonScratch::default());
    out
}

fn check(state: &State) {
    if let Err(errors) = state.check_invariants() {
        panic!("invariant violation: {errors:?}");
    }
}

#[test]
fn a_full_offline_session_keeps_the_domain_consistent() {
    let mut state = state();
    check(&state);

    // 1-3. Monitor/views exist, clients are inserted and become columns.
    add_tiled(&mut state, 1);
    add_tiled(&mut state, 2);
    add_tiled(&mut state, 3);
    check(&state);
    assert_eq!(state.monitors[0].workspaces[0].columns.len(), 3);

    let placed = arrange_state(&state);
    assert_eq!(placed.len(), 3);

    // 4. Focus moves to the middle column.
    state.monitors[0].workspaces[0].focus = Focus { column_idx: 1 };
    state.monitors[0].focused = Some(2);
    check(&state);

    // 5. Camera translation shifts the projection by exactly the offset at
    // alpha = 1.0 and zero outer gap.
    let before = arrange_state(&state);
    state.monitors[0].workspaces[0].camera.snap(120.0);
    let after = arrange_state(&state);
    assert_eq!(after[0].1.x, before[0].1.x - 120);

    // 6. A second View is created and selected; only its members project.
    let second = state.monitors[0].create_view();
    assert!(state.monitors[0].goto_view(second));
    state.add_client(Client::new(4, 0, second));
    state.monitors[0].workspaces[1].add_tiled(4, 0.5);
    check(&state);
    let placed = arrange_state(&state);
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].0, 4);

    // Back to the first View for the remaining transitions.
    let first = state.monitors[0].workspaces[0].id;
    assert!(state.monitors[0].goto_view(first));

    // 7. Reordering columns reorders the projection.
    let order: Vec<WindowId> = arrange_state(&state).iter().map(|p| p.0).collect();
    state.monitors[0].workspaces[0].columns.swap(0, 2);
    let reordered: Vec<WindowId> = arrange_state(&state).iter().map(|p| p.0).collect();
    assert_eq!(reordered, vec![order[2], order[1], order[0]]);

    // 8. A width change is reflected in the next projection.
    state.monitors[0].workspaces[0].columns[0].weight = 0.25;
    let placed = arrange_state(&state);
    assert_eq!(placed[0].1.w, 250);

    // 9. Floating removes a window from the tiled ribbon; it is projected
    // from its own geometry instead of a column width.
    state
        .clients
        .get_mut(&3)
        .unwrap()
        .flags
        .set(WinFlags::FLOAT);
    state.clients.get_mut(&3).unwrap().geom = Rect::new(10, 20, 300, 200);
    state.monitors[0].workspaces[0].remove_window(3);
    state.monitors[0].workspaces[0].floats.push(3);
    check(&state);
    let float = arrange_state(&state)
        .into_iter()
        .find(|p| p.0 == 3)
        .expect("float projected");
    assert_eq!(float.1, Rect::new(10, 20, 300, 200));

    // 10. Fullscreen makes the focused column span the screen in the ribbon.
    state.monitors[0].workspaces[0].focus = Focus { column_idx: 0 };
    state
        .clients
        .get_mut(&1)
        .unwrap()
        .flags
        .set(WinFlags::FULLSCREEN);
    let placed = arrange_state(&state);
    let full = placed.iter().find(|p| p.0 == 1).expect("fullscreen placed");
    assert_eq!(full.1.w, SCREEN.w);

    // 11. Removing clients shrinks the projection and keeps invariants.
    state.remove_client(2);
    check(&state);
    let remaining = arrange_state(&state);
    assert!(!remaining.iter().any(|p| p.0 == 2));
    assert!(remaining.iter().any(|p| p.0 == 1));
    assert!(remaining.iter().any(|p| p.0 == 3));

    // 12. Presentation produces the pure desired snapshot.
    let mut placed = arrange_state(&state);
    present_into(&state, &state.monitors[0], &mut placed);
    let desired = DesiredState::from_placements(&placed);
    assert_eq!(desired.len(), placed.len());
    for window in desired.iter() {
        assert!(window.rect.w >= 1 && window.rect.h >= 1);
    }
}

#[test]
fn views_are_geometrically_independent() {
    let mut state = state();
    add_tiled(&mut state, 1);
    state.monitors[0].workspaces[0].layout = LayoutKind::Column;

    let second = state.monitors[0].create_view();
    state.add_client(Client::new(2, 0, second));
    state.monitors[0].workspaces[1].add_tiled(2, 0.5);
    state.monitors[0].workspaces[1].columns[0].weight = 0.25;

    let first = state.monitors[0].workspaces[0].id;
    state.monitors[0].goto_view(first);
    let first_rect = arrange_state(&state)[0].1;

    state.monitors[0].goto_view(second);
    let second_rect = arrange_state(&state)[0].1;

    assert_ne!(first_rect.w, second_rect.w);
    state.monitors[0].goto_view(first);
    assert_eq!(arrange_state(&state)[0].1, first_rect);
}

#[test]
fn empty_and_stale_monitors_project_nothing_instead_of_panicking() {
    let mut state = State::new();
    let mut out = Placements::new();
    arrange(
        &state,
        7,
        &config(),
        &mut out,
        &mut RibbonScratch::default(),
    );
    assert!(out.is_empty());

    state.monitors.push(Monitor::new(SCREEN, 1));
    state.monitors[0].workspaces.clear();
    state.monitors[0].view_navigator = Default::default();
    arrange(
        &state,
        0,
        &config(),
        &mut out,
        &mut RibbonScratch::default(),
    );
    assert!(out.is_empty());
}

#[test]
fn command_transitions_run_offline_through_the_domain_api() {
    let cfg = DomainConfig::default();
    let mut state = state();
    add_tiled(&mut state, 1);
    add_tiled(&mut state, 2);
    add_tiled(&mut state, 3);
    state.monitors[0].focused = Some(3);
    check(&state);

    // Focus navigation is a pure state transition.
    let _ = FocusDirection(Dir::Left).execute(&mut state, &cfg);
    assert_eq!(state.monitors[0].workspaces[0].focus.column_idx, 1);
    check(&state);

    // Layout commands rewrite structural state, not X11.
    let _ = SetLayout(LayoutKind::Column).execute(&mut state, &cfg);
    let _ = GrowColumn(1).execute(&mut state, &cfg);
    check(&state);

    // Float and fullscreen are described as state plus Effects; the domain
    // never performs the external operation itself.
    let focused = state.monitors[0].focused;
    let _ = ToggleFloat(focused).execute(&mut state, &cfg);
    check(&state);
    let _ = ToggleFullscreen(focused).execute(&mut state, &cfg);
    check(&state);

    let placements = arrange_state(&state);
    assert!(!placements.is_empty());
}
