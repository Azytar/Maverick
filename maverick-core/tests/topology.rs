//! Exercise the same state transition the backend uses, without a display.

use maverick_core::topology::Output;
use maverick_core::types::restart::RestartState;
use maverick_core::{Client, Edge, FullscreenPolicy, PendingFocus, Rect, State, WinFlags};

fn output(id: u32, x: i32) -> Output {
    Output {
        id: Some(id),
        screen: Rect::new(x, 0, 800, 600),
    }
}

/// Each output owns a two-row column and a float on a dynamically added View.
fn session(outputs: &[Output]) -> State {
    let mut state = State::new();
    for (mi, output) in outputs.iter().enumerate() {
        let mut monitor = output.monitor(2);
        let view = monitor.create_view();
        monitor.goto_view(view);
        let tile = 3 * mi as u32 + 1;
        let ws = monitor.ws_mut();
        ws.add_tiled(tile, 0.6);
        ws.columns[0].weight = 0.7;
        ws.columns[0].windows.push(tile + 1);
        ws.floats.push(tile + 2);
        for win in tile..=tile + 2 {
            let mut client = Client::new(win, mi, view);
            client.geom = Rect::new(output.screen.x, 20, 240, 160);
            client.saved_geom = client.geom;
            if win == tile + 2 {
                client.flags.set(WinFlags::FLOAT);
            }
            state.clients.insert(win, client);
            monitor.focus_stack.push(win);
        }
        monitor.focused = Some(tile + 2);
        state.monitors.push(monitor);
    }
    state.sel_mon = outputs.len() - 1;
    state.check_invariants().unwrap();
    state
}

fn assert_complete(state: &State) {
    state.check_invariants().unwrap();
    let mut windows = Vec::new();
    for (mi, monitor) in state.monitors.iter().enumerate() {
        for &win in &monitor.focus_stack {
            assert_eq!(state.clients[&win].monitor, mi);
        }
        for view in &monitor.workspaces {
            for column in &view.columns {
                assert_eq!(column.weight, 0.7);
                assert_eq!(column.windows.len(), 2);
                windows.extend_from_slice(&column.windows);
            }
            windows.extend_from_slice(&view.floats);
        }
    }
    windows.sort_unstable();
    assert_eq!(
        windows,
        (1..=state.clients.len() as u32).collect::<Vec<_>>()
    );
}

#[test]
fn removing_slot_zero_never_reclassifies_the_surviving_monitor() {
    let a = output(11, 0);
    let b = output(22, 800);
    let mut state = session(&[a, b]);
    let active = state.monitors[1].ws().id;
    let mut change = state.reconcile_outputs(&[b], 2).unwrap();
    change.relocated.sort_unstable();
    assert_eq!(change.relocated, [1, 2, 3]);
    assert!(!change.restore_focus);
    let survivor = &state.monitors[0];
    assert_eq!(survivor.ws().id, active);
    assert_eq!(survivor.focused, Some(6));
    assert_eq!(survivor.ws().columns[0].windows, [4, 5]);
    assert_eq!(survivor.ws().floats, [6]);
    assert_eq!(survivor.workspaces[0].columns[0].windows, [1, 2]);
    assert_eq!(survivor.workspaces[0].floats, [3]);
    assert_complete(&state);
}

#[test]
fn a_deferred_focus_follows_its_owner_but_not_a_reused_slot() {
    let a = output(11, 0);
    let b = output(22, 800);
    let mut state = session(&[a, b]);
    let owner = state.clients.get_mut(&4).unwrap();
    owner.flags.set(WinFlags::FULLSCREEN);
    owner.fullscreen_policy = FullscreenPolicy::True;
    state.pending_focus = Some(PendingFocus {
        window: 5,
        owner: 4,
        monitor: 1,
        workspace: owner.workspace,
    });
    state.reconcile_outputs(&[b, a], 2).unwrap();
    assert_eq!(state.pending_focus.unwrap().monitor, 0);
    assert!(state.pending_focus_owner_presented());
    assert_complete(&state);
    assert!(state.reconcile_outputs(&[a], 2).unwrap().restore_focus);
    assert!(state.pending_focus.is_none());
    assert_complete(&state);
}

#[test]
fn anonymous_outputs_reserve_matches_before_resizes() {
    let mut a = output(11, 0);
    let mut b = output(22, 800);
    a.id = None;
    b.id = None;
    let mut state = session(&[a, b]);
    state.reconcile_outputs(&[b], 2).unwrap();
    assert_eq!(state.monitors[0].focused, Some(6));
    b.screen.w = 640;
    assert!(state
        .reconcile_outputs(&[b], 2)
        .unwrap()
        .relocated
        .is_empty());
    assert_complete(&state);
}

#[test]
fn duplicate_or_incomplete_notifications_do_not_erase_panel_reservations() {
    let a = output(11, 0);
    let mut state = session(&[a]);
    state.monitors[0].set_reserved_region(99, Edge::Top, 24);
    let mut invalid = a;
    invalid.screen.w = 0;
    for snapshot in [vec![a], vec![], vec![a, invalid]] {
        assert!(state.reconcile_outputs(&snapshot, 1).is_none());
    }
    assert_eq!(state.monitors[0].workarea, Rect::new(0, 24, 800, 576));
    assert_complete(&state);
}

#[test]
fn restart_keeps_live_output_identities_without_changing_the_wire_format() {
    let outputs = [output(11, 0), output(22, 800)];
    let mut state = session(&outputs);
    let words = RestartState::encode(&state).unwrap();
    let saved = RestartState::decode(&words).unwrap();
    assert!(saved.compatible(&state.monitors));
    saved.apply(&mut state, 0.6);
    assert!(!state.outputs_changed(&outputs));
    assert_eq!(RestartState::encode(&state).unwrap(), words);
    assert_complete(&state);
}

#[test]
fn all_ordered_subsets_of_four_outputs_keep_every_window_exactly_once() {
    fn enumerate(prefix: &mut Vec<Output>, cases: &mut Vec<Vec<Output>>) {
        for id in 1..=4 {
            if prefix.iter().any(|o| o.id == Some(id)) {
                continue;
            }
            prefix.push(output(id, prefix.len() as i32 * 800));
            cases.push(prefix.clone());
            enumerate(prefix, cases);
            prefix.pop();
        }
    }
    let mut cases = Vec::new();
    enumerate(&mut Vec::new(), &mut cases);
    assert_eq!(cases.len(), 64);
    for before in &cases {
        for after in &cases {
            for width in [640, 800, 1920] {
                let mut state = session(before);
                let mut outputs = after.clone();
                for (mi, out) in outputs.iter_mut().enumerate() {
                    out.screen = Rect::new((mi as i32 - 1) * width, 0, width as u32, 720);
                }
                state.reconcile_outputs(&outputs, 2);
                for (old, o) in before.iter().enumerate() {
                    let first = old as u32 * 3 + 1;
                    if let Some(new) = outputs.iter().position(|next| next.id == o.id) {
                        assert_eq!(state.clients[&first].monitor, new);
                        assert_eq!(
                            state.monitors[new].ws().columns[0].windows,
                            [first, first + 1]
                        );
                        assert_eq!(state.monitors[new].focused, Some(first + 2));
                        if old + 1 == before.len() {
                            assert_eq!(state.sel_mon, new);
                        }
                    }
                }
                assert_complete(&state);
                assert!(state.reconcile_outputs(&outputs, 2).is_none());
            }
        }
    }
}

#[test]
fn every_view_count_transition_preserves_placement_and_selection() {
    for initial in 1..=9 {
        for active in 0..initial {
            for target in 1..=9 {
                check_view_transition(initial, active, target);
            }
        }
    }
}

fn check_view_transition(initial: usize, active: usize, target: usize) {
    let mut state = State::new();
    let mut mon = output(1, 0).monitor(initial);
    let ids = mon.workspaces.iter().map(|v| v.id).collect::<Vec<_>>();
    let width = |i: usize| 0.5 + i as f32 / 20.0;
    let geom = |i: usize| Rect::new(20 * i as i32, 15, 220, 120);
    for (i, view) in mon.workspaces.iter_mut().enumerate() {
        let first = 3 * i as u32 + 1;
        view.add_tiled(first, 1.0);
        // Model a user resize after the first column defaults to full width.
        view.columns[0].weight = width(i);
        view.columns[0].windows.push(first + 1);
        view.columns[0].focused = 1;
        view.floats.push(first + 2);
        for w in first..=first + 2 {
            let mut client = Client::new(w, 0, view.id);
            client.geom = geom(i);
            if w == first + 2 {
                client.flags.set(WinFlags::FLOAT);
            } else if w == first + 1 {
                client.set_row_weight(2.0 + i as f32);
            }
            state.add_client(client);
        }
    }
    mon.goto_view(ids[active]);
    let selected = 3 * active as u32 + 2;
    mon.focused = Some(selected);
    mon.focus_stack.push(selected);
    state.monitors.push(mon);
    state.check_invariants().unwrap();
    state.resize_views(target);
    state.check_invariants().unwrap();
    let mon = &state.monitors[0];
    assert_eq!(mon.workspaces.len(), target);
    assert_eq!(mon.active_index(), active.min(target - 1));
    assert_eq!(mon.focused, Some(selected));
    assert_eq!(mon.ws().focused_win(), Some(selected));
    for (i, &id) in ids.iter().enumerate() {
        let dest = i.min(target - 1);
        let view = &mon.workspaces[dest];
        assert_eq!(view.id, ids[dest]);
        let first = 3 * i as u32 + 1;
        let col = &view.columns[i - dest];
        assert_eq!(col.windows, [first, first + 1]);
        assert_eq!(col.focused, 1);
        assert_eq!(col.weight, width(i));
        assert_eq!(
            state.clients[&(first + 1)].effective_row_weight(),
            2.0 + i as f32
        );
        assert_eq!(view.floats[i - dest], first + 2);
        assert_eq!(state.clients[&(first + 2)].geom, geom(i));
        if i >= target {
            assert!(mon.view_index(id).is_none());
        }
    }
    for view in mon.workspaces.iter().skip(initial) {
        assert!(view.columns.is_empty() && view.floats.is_empty());
        assert!(!ids.contains(&view.id));
    }
}
