//! End-to-end contracts of the weighted vertical allocation inside `arrange`.

use maverick_core::config::LayoutConfig;
use maverick_core::layout::{arrange, Placements, RibbonScratch};
use maverick_core::types::{Client, Column, Monitor, Rect, SizeHints, State};

fn state(weights: &[f32], minima: &[u32]) -> State {
    let mut state = State::new();
    let mut mon = Monitor::new(Rect::new(0, 0, 800, 600), 1);
    let view = mon.ws().id;
    let mut col = Column::new(0.5);
    for (index, (&weight, &min)) in weights.iter().zip(minima).enumerate() {
        let win = index as u32 + 1;
        let mut client = Client::new(win, 0, view);
        client.set_row_weight(weight);
        if min > 0 {
            client.hints = SizeHints {
                min_h: min as i32,
                flags: SizeHints::P_MIN_SIZE,
                valid: true,
                ..SizeHints::default()
            };
        }
        state.clients.insert(win, client);
        col.windows.push(win);
    }
    mon.ws_mut().columns.push(col);
    mon.focused = Some(1);
    state.monitors.push(mon);
    state
}

fn cfg() -> LayoutConfig {
    LayoutConfig {
        border_w: 0,
        gaps_inner: 0,
        gaps_outer: 0,
        smart_gaps: false,
        ..LayoutConfig::default()
    }
}

fn heights(state: &State) -> Vec<u32> {
    let mut out = Placements::new();
    arrange(state, 0, &cfg(), &mut out, &mut RibbonScratch::default());
    out.iter().map(|p| p.1.h).collect()
}

#[test]
fn weighted_rows_share_the_column_budget() {
    let h = heights(&state(&[1.0, 2.0, 1.0], &[0, 0, 0]));
    assert_eq!(h.iter().sum::<u32>(), 600);
    assert!(h[1] > h[0], "{h:?}");
    assert!(h[1] > h[2], "{h:?}");
    assert_eq!(h[0], h[2], "{h:?}");
}

#[test]
fn uniform_rows_are_balanced_and_conserve_an_odd_budget() {
    let h = heights(&state(&[1.0, 1.0, 1.0], &[0, 0, 0]));
    assert_eq!(h.iter().sum::<u32>(), 600);
    let max = *h.iter().max().unwrap();
    let min = *h.iter().min().unwrap();
    assert!(max - min <= 1, "{h:?}");
}

#[test]
fn client_minimum_is_honoured_when_it_fits() {
    let h = heights(&state(&[1.0, 1.0, 1.0], &[0, 300, 0]));
    assert_eq!(h.iter().sum::<u32>(), 600);
    assert!(h[1] >= 300, "{h:?}");
}

#[test]
fn a_single_row_fills_the_column() {
    assert_eq!(heights(&state(&[3.0], &[0])), vec![600]);
}

#[test]
fn a_horizontal_camera_move_does_not_change_row_heights_or_offsets() {
    let mut state = state(&[1.0, 2.0, 1.0], &[0, 0, 0]);
    let mut out = Placements::new();
    arrange(&state, 0, &cfg(), &mut out, &mut RibbonScratch::default());
    let before: Vec<_> = out.iter().map(|p| (p.1.y, p.1.h)).collect();
    state.monitors[0].ws_mut().camera.position += 173.5;
    arrange(&state, 0, &cfg(), &mut out, &mut RibbonScratch::default());
    let after: Vec<_> = out.iter().map(|p| (p.1.y, p.1.h)).collect();
    assert_eq!(before, after);
}

#[test]
fn degenerate_weights_still_conserve_the_budget() {
    let h = heights(&state(&[f32::NAN, 0.0, -1.0], &[0, 0, 0]));
    assert_eq!(h.iter().sum::<u32>(), 600);
    assert!(h.iter().all(|&height| height > 0), "{h:?}");
}
