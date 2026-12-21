//! Z-order: the per-monitor stack Maverick wants, and the raises that apply it.
//!
//! `arrange` owns geometry; this module owns the order windows sit in after it.
//! The order is a pure function of `State` (tiles, floats, docks, presented
//! overlays, focus history), and `last_stack_order` is only a request cache: it
//! suppresses re-raising an unchanged order, never a layout decision.
//!
//! Ownership: `WindowManager` owns the cache and scratch buffers; this module
//! reads `State` and writes X11 stacking requests. It never writes geometry and
//! never mutates the client model.

use super::*;
use crate::types::StateExt;

impl WindowManager {
    /// Raise `win` above all its siblings (`TopLevel`). Fire-and-forget: called
    /// from arrange/focus paths where a synchronous RTT per window is not
    /// acceptable.
    fn raise(&self, win: Window) {
        let _ = self
            .conn
            .configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    }

    /// Reuse the EWMH observation. A vanished client invalidates this sample,
    /// so let unmanage recompute membership instead of raising stale XIDs.
    pub(super) fn repair_stack(&self, observed: &[Window]) -> bool {
        let mut changed = false;
        for (&mi, wanted) in &self.last_stack_order {
            if self
                .engine
                .state
                .monitors
                .get(mi)
                .is_none_or(|m| m.ws().overview)
            {
                continue;
            }
            let settled = settled_prefix(wanted, observed);
            let suffix = &wanted[settled..];
            if suffix.is_empty() || !suffix.iter().all(|w| observed.contains(w)) {
                continue;
            }
            for &w in suffix {
                self.raise(w);
            }
            crate::work::bump(crate::work::Work::StackingUpdates);
            changed = true;
        }
        changed
    }

    /// Compare the core's bottom-to-top order with our last submitted order.
    pub(super) fn stack_overlay(&mut self, mon_idx: usize) {
        if self.engine.state.monitors[mon_idx].ws().overview {
            return;
        }
        let mut dock_wins: Vec<Window> = self
            .docks
            .iter()
            .filter(|&(_, &dm)| dm == mon_idx)
            .map(|(&d, _)| d)
            .collect();
        dock_wins.sort_unstable();
        let order = maverick_core::stacking::stack_order(
            &self.engine.state,
            mon_idx,
            self.engine.cfg.floating,
            &dock_wins,
            self.engine.state.covering_fullscreen_window(mon_idx),
            &mut self.float_stack_scratch,
        );

        if self
            .last_stack_order
            .get(&mon_idx)
            .is_none_or(|prev| *prev != order)
        {
            // Only the suffix that cannot already be a subsequence of the
            // applied order has to be raised. A raise moves a window to the
            // top, so the untouched prefix keeps its relative order below the
            // raised ones and the final managed order is exactly `order`.
            // Mapping one tile used to re-raise every managed window because
            // the order changed; appending one column now costs one raise.
            let settled = self
                .last_stack_order
                .get(&mon_idx)
                .map_or(0, |prev| settled_prefix(&order, prev));
            for &win in &order[settled..] {
                self.raise(win);
            }
            crate::work::bump(crate::work::Work::StackingUpdates);
            self.last_stack_order.insert(mon_idx, order);
            self.stacking_dirty = true;
        }
    }
}

/// Length of the longest prefix of `order` that is already a subsequence of
/// `previous` (the last applied bottom-to-top order).
///
/// `previous` may name windows that are gone; the check is only about relative
/// order, so extra entries are skipped. The remaining suffix is what a raise
/// pass must move to the top, in order.
fn settled_prefix(order: &[WindowId], previous: &[WindowId]) -> usize {
    let mut cursor = previous.iter();
    let mut settled = 0;
    for &win in order {
        if cursor.any(|&candidate| candidate == win) {
            settled += 1;
        } else {
            break;
        }
    }
    settled
}

#[cfg(test)]
mod tests {
    use super::settled_prefix;

    #[test]
    fn appending_one_window_raises_only_that_window() {
        assert_eq!(settled_prefix(&[1, 2, 3], &[1, 2]), 2);
    }

    #[test]
    fn a_reordering_keeps_the_longest_matching_prefix() {
        // `2` is reachable in order after skipping `1`, so it can stay; `1`
        // comes after it in the desired order and cannot.
        assert_eq!(settled_prefix(&[2, 1, 3], &[1, 2, 3]), 1);
    }

    #[test]
    fn removing_windows_raises_nothing() {
        // `previous` still names the gone `3`; the surviving order is intact.
        assert_eq!(settled_prefix(&[1, 2], &[1, 2, 3]), 2);
    }

    #[test]
    fn an_empty_or_unrelated_previous_order_raises_everything() {
        assert_eq!(settled_prefix(&[1, 2], &[]), 0);
        assert_eq!(settled_prefix(&[1, 2], &[3, 4]), 0);
    }

    #[test]
    fn a_new_window_below_existing_overlays_raises_the_tail() {
        // tiles `1`, `2`, a float `3` and an overlay `4`; a new tile `5` joins
        // below the float and the overlay, so those must be re-raised after it.
        assert_eq!(settled_prefix(&[1, 2, 5, 3, 4], &[1, 2, 3, 4]), 2);
    }
}
