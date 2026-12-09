//! Spatial contracts for move, consume and expel.
//!
//! These pin the invariant the owner's evaluation exposed: topology edits move
//! windows between columns but never shave a column's width. A horizontal move
//! out of a multi-row column is an extraction at the configured width, not a
//! 50/50 split of the source.

use maverick_core::types::{Client, Column, Dir, Monitor, Rect, State, WindowId};

const COLUMN_WIDTH: f32 = 0.6;

fn state(columns: &[(&[WindowId], f32)]) -> State {
    let mut st = State::new();
    let mut mon = Monitor::new(Rect::new(0, 0, 1200, 800), 1);
    let view = mon.ws().id;
    for (wins, weight) in columns {
        let mut col = Column::new(*weight);
        for &win in *wins {
            st.clients.insert(win, Client::new(win, 0, view));
            col.windows.push(win);
        }
        mon.ws_mut().columns.push(col);
    }
    if let Some(first) = columns.first().and_then(|(wins, _)| wins.first()).copied() {
        mon.focused = Some(first);
        mon.ws_mut().focus.column_idx = 0;
        mon.ws_mut().columns[0].focused = 0;
    }
    st.monitors.push(mon);
    st
}

fn weights(st: &State) -> Vec<f32> {
    st.monitors[0]
        .ws()
        .columns
        .iter()
        .map(|c| c.weight)
        .collect()
}

fn clients(st: &State) -> Vec<WindowId> {
    let mut out: Vec<_> = st.clients.keys().copied().collect();
    out.sort_unstable();
    out
}

fn column_of(st: &State, win: WindowId) -> Option<usize> {
    st.monitors[0]
        .ws()
        .columns
        .iter()
        .position(|c| c.windows.contains(&win))
}

fn focus_window(st: &mut State, win: WindowId) {
    let (ci, ri) = st.monitors[0].ws().index_of_window(win).expect("placed");
    st.monitors[0].focused = Some(win);
    st.monitors[0].ws_mut().focus.column_idx = ci;
    st.monitors[0].ws_mut().columns[ci].focused = ri;
}

#[test]
fn vertical_move_reorders_without_touching_weights() {
    let mut st = state(&[(&[1, 2, 3], 0.7)]);
    st.clients.get_mut(&2).unwrap().set_row_weight(2.5);
    focus_window(&mut st, 2);

    assert!(st.apply_move_dir_for(2, Dir::Up, COLUMN_WIDTH));
    let ws = st.monitors[0].ws();
    assert_eq!(ws.columns[0].windows, vec![2, 1, 3]);
    assert_eq!(
        ws.columns[0].weight, 0.7,
        "reorder changed the column width"
    );
    assert_eq!(
        st.clients[&2].row_weight, 2.5,
        "reorder changed the row weight"
    );
    assert_eq!(ws.focused_win(), Some(2));

    // At the top there is no destination: no wrap, no implicit expel.
    let shape = ws.columns[0].windows.clone();
    assert!(!st.apply_move_dir_for(2, Dir::Up, COLUMN_WIDTH));
    assert_eq!(st.monitors[0].ws().columns[0].windows, shape);
    assert_eq!(st.monitors[0].ws().columns.len(), 1);

    // Same at the bottom.
    let last = *st.monitors[0].ws().columns[0].windows.last().unwrap();
    focus_window(&mut st, last);
    let shape = st.monitors[0].ws().columns[0].windows.clone();
    assert!(!st.apply_move_dir_for(last, Dir::Down, COLUMN_WIDTH));
    assert_eq!(st.monitors[0].ws().columns[0].windows, shape);
}

#[test]
fn horizontal_move_extracts_at_the_configured_width() {
    let mut st = state(&[(&[1, 2], 0.5), (&[3], 0.4)]);
    focus_window(&mut st, 1);
    let source = column_of(&st, 1).unwrap();

    assert!(st.apply_move_dir_for(1, Dir::Right, COLUMN_WIDTH));
    assert_eq!(st.monitors[0].ws().columns[source].weight, 0.5);
    let extracted = column_of(&st, 1).unwrap();
    assert_eq!(st.monitors[0].ws().columns[extracted].weight, COLUMN_WIDTH);

    // Extracting repeatedly must not shave the extracted column: once alone,
    // a horizontal move swaps whole columns instead of splitting.
    for _ in 0..100 {
        st.apply_move_dir_for(1, Dir::Right, COLUMN_WIDTH);
    }
    let width = st.monitors[0].ws().columns[column_of(&st, 1).unwrap()].weight;
    assert!(
        (width - COLUMN_WIDTH).abs() < 1e-6,
        "repeated moves drifted to {width}"
    );
}

#[test]
fn consume_preserves_survivors_and_loses_no_client() {
    let mut st = state(&[(&[1], 0.7), (&[2, 3], 0.3), (&[4], 0.6)]);
    focus_window(&mut st, 4);
    let before = clients(&st);

    assert!(st.monitors[0].ws_mut().consume_window(4, Dir::Left));
    assert_eq!(weights(&st), vec![0.7, 0.3], "a survivor was re-weighted");
    assert_eq!(clients(&st), before);
    assert!(st.monitors[0]
        .ws()
        .columns
        .iter()
        .all(|c| !c.windows.is_empty()));
    assert_eq!(st.monitors[0].ws().columns[1].windows, vec![2, 4, 3]);
}

#[test]
fn expel_never_reduces_the_source_width() {
    let mut st = state(&[(&[1, 2, 3], 0.35), (&[4], 0.5)]);
    focus_window(&mut st, 2);
    for round in 0..200 {
        let source = column_of(&st, 2).unwrap();
        let before = st.monitors[0].ws().columns[source].weight;
        assert!(
            st.monitors[0]
                .ws_mut()
                .expel_window(2, Dir::Right, COLUMN_WIDTH),
            "round {round}"
        );
        assert_eq!(
            st.monitors[0].ws().columns[source].weight,
            before,
            "round {round}: expel shaved the source"
        );
        let extracted = column_of(&st, 2).unwrap();
        assert_eq!(st.monitors[0].ws().columns[extracted].weight, COLUMN_WIDTH);
        // Put it back so the next round expels from a multi-row column again.
        assert!(st.monitors[0].ws_mut().consume_window(2, Dir::Left));
    }
}

/// Deterministic stream for the long sequences (no external dependency).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound
    }
}

fn multiset(st: &State) -> Vec<u32> {
    let mut out: Vec<u32> = weights(st).iter().map(|w| w.to_bits()).collect();
    out.sort_unstable();
    out
}

#[test]
fn long_topology_sequences_do_not_drift() {
    for ops in [20usize, 100, 1000] {
        let mut st = state(&[
            (&[1, 2], 0.25),
            (&[3], 0.8),
            (&[4, 5, 6], 0.5),
            (&[7], 0.35),
        ]);
        let before_clients = clients(&st);
        let row_weights: Vec<(WindowId, f32)> = st
            .clients
            .values()
            .map(|c| (c.window, c.row_weight))
            .collect();
        let mut rng = Lcg(0x5EED_1234);

        for step in 0..ops {
            let wins: Vec<WindowId> = st.clients.keys().copied().collect();
            let win = wins[rng.next(wins.len())];
            if column_of(&st, win).is_none() {
                continue;
            }
            focus_window(&mut st, win);
            let before = multiset(&st);
            let op = rng.next(5);
            match op {
                0 => {
                    let dir = if rng.next(2) == 0 {
                        Dir::Left
                    } else {
                        Dir::Right
                    };
                    st.monitors[0].ws_mut().consume_window(win, dir);
                }
                1 => {
                    let dir = if rng.next(2) == 0 {
                        Dir::Left
                    } else {
                        Dir::Right
                    };
                    st.monitors[0].ws_mut().expel_window(win, dir, COLUMN_WIDTH);
                }
                2 => {
                    let dir = [Dir::Up, Dir::Down][rng.next(2)];
                    st.apply_move_dir_for(win, dir, COLUMN_WIDTH);
                }
                3 => {
                    let dir = [Dir::Left, Dir::Right][rng.next(2)];
                    st.apply_move_dir_for(win, dir, COLUMN_WIDTH);
                }
                _ => {
                    let dir = [Dir::Up, Dir::Down, Dir::Left, Dir::Right][rng.next(4)];
                    st.apply_move_dir(dir, COLUMN_WIDTH);
                }
            }

            assert!(
                st.check_invariants().is_ok(),
                "ops={ops} step={step}: {:?}",
                st.check_invariants()
            );
            assert_eq!(clients(&st), before_clients, "ops={ops} step={step}");
            assert!(
                st.monitors[0]
                    .ws()
                    .columns
                    .iter()
                    .all(|c| !c.windows.is_empty()),
                "ops={ops} step={step}: empty column"
            );
            for (win, weight) in &row_weights {
                assert_eq!(st.clients[win].row_weight, *weight, "ops={ops} step={step}");
            }
            // No operation here may introduce a width nobody asked for: every
            // surviving column either keeps a weight it had or the new column
            // gets the configured one. The old 50/50 split added `src/2`, which
            // this rejects.
            let after = multiset(&st);
            let allowed = COLUMN_WIDTH.to_bits();
            for w in &after {
                assert!(
                    before.contains(w) || *w == allowed,
                    "ops={ops} step={step}: new width {}",
                    f32::from_bits(*w)
                );
            }
        }
    }
}
