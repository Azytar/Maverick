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

    /// Unify stacking for a monitor's active workspace:
    ///
    /// 1. floats above tiled windows (base float layer);
    /// 2. the presentation overlay — in `Grid`, every fullscreen window; in any
    ///    layout a `FullscreenPolicy::True` fullscreen window (games: exclusive,
    ///    outside the ribbon) and a maximized window while focused —
    ///    most-recently-focused last → on top. In the `Column` layout an
    ///    ordinary fullscreen window is NOT an overlay (it scrolls with the
    ///    ribbon), so it is excluded here;
    ///
    /// A covering fullscreen tile in the `Column` ribbon also sits above docks.
    /// Its position is part of the same order as exclusive overlays, so leaving
    /// a covering tile cannot raise a dock above the destination's overlay.
    ///
    /// 3. the focused window if it is a *floating* dialog/popup ("peek"): it
    ///    rises above the presented window so a focused popup stays visible.
    ///    A focused *tiled* window never peeks: h/l still moves focus freely
    ///    underneath a fullscreen window exactly like it should;
    /// 4. floating popups/dialogs whose `WM_TRANSIENT_FOR` chain reaches a
    ///    presented window — always above that overlay.
    ///
    /// Fire-and-forget `StackMode::ABOVE`: arrange/focus paths must not block.
    ///
    /// To avoid a `raise()` storm while the camera moves (arrange runs on
    /// every monitor every frame), the desired bottom-to-top order is computed
    /// into `order` and compared with the cached `last_stack_order[mon_idx]`;
    /// `raise` is only re-issued when the order actually changed.
    pub(super) fn stack_overlay(&mut self, mon_idx: usize) {
        if self.engine.state.monitors[mon_idx].ws().overview {
            return;
        }
        let mon = &self.engine.state.monitors[mon_idx];
        let ws = mon.ws();

        // Include the tiled base in the canonical order: mapping a new tile
        // changes the real X stack even when the overlay list is unchanged.
        // Omitting it would let the cache skip reconciliation and leave the
        // newcomer above an exclusive fullscreen owner.
        let mut order: Vec<WindowId> = ws
            .columns
            .iter()
            .flat_map(|col| col.windows.iter().copied())
            .filter(|win| self.engine.state.clients.contains_key(win))
            .collect();

        self.float_stack_scratch.clear();
        self.float_stack_scratch.extend(
            ws.floats
                .iter()
                .copied()
                .filter(|win| self.engine.state.clients.contains_key(win))
                .map(|win| (0, win)),
        );
        for (&win, c) in &self.engine.state.clients {
            if c.monitor == mon_idx && c.workspace != ws.id && c.is_sticky() && c.is_float() {
                self.float_stack_scratch.push((0, win));
            }
        }
        append_float_stack_order(
            &mut self.float_stack_scratch,
            &self.engine.state.clients,
            &mon.focus_stack,
            &mut order,
        );

        // 2. Presentation overlay — only `FullscreenPolicy::True` exclusive
        // fullscreen (in any layout, already excluded from `fs_ctx`) and focused
        // maximized count. A normal fullscreen window is a ribbon participant.
        // Docks/bar of this monitor sit BETWEEN the float layer and the presented
        // overlays. They must live inside the canonical order — not stacked
        // opportunistically by map order or by one-off re-raises — or a bar that
        // mapped after a `FullscreenPolicy::True` fullscreen (or was re-raised by
        // a covering transition) stays painted ON TOP of it forever: the order
        // cache then sees an unchanged `order` and never re-raises the overlay
        // above it. With docks in the order, any dock map/unmap changes `order`,
        // the full sequence re-raises, and the invariant
        // "tiles < floats < docks < overlays" is re-asserted in one deterministic
        // pass. Sorted for hash-iteration stability.
        let mut dock_wins: Vec<Window> = self
            .docks
            .iter()
            .filter(|&(_, &dm)| dm == mon_idx)
            .map(|(&d, _)| d)
            .collect();
        dock_wins.sort_unstable();
        order.extend(dock_wins);

        // A covering ribbon fullscreen belongs in the cached order too.
        // Otherwise the next arrange replays the dock above it after the
        // one-off covering raise, even though focus has not changed.
        order.extend(self.engine.state.covering_fullscreen_window(mon_idx));

        let mut presented: Vec<WindowId> = ws
            .columns
            .iter()
            .flat_map(|c| c.windows.iter().copied())
            .chain(ws.floats.iter().copied())
            .filter(|win| {
                self.engine.state.clients.get(win).is_some_and(|c| {
                    (c.is_fullscreen() && c.is_true_fullscreen())
                        || ws.presented_maximize == Some(*win)
                })
            })
            .collect();
        presented.sort_by_key(|win| mon.focus_stack.iter().position(|&x| x == *win).unwrap_or(0));
        order.extend(presented.iter().copied());

        // 3. Peek: a focused *floating* window (dialog/popup) is raised above
        //    the overlay so the user sees where focus sits. Deliberately
        //    excludes tiled columns: h/l still moves focus underneath a
        //    fullscreen window exactly like it should (never blocked), but a
        //    plain tile must not visually climb above a fullscreen window just
        //    because it now has focus.
        if !presented.is_empty() {
            if let Some(fw) = mon.focused {
                if !presented.contains(&fw)
                    && self
                        .engine
                        .state
                        .clients
                        .get(&fw)
                        .is_some_and(Client::is_float)
                {
                    order.push(fw);
                }
            }
        }

        // 4. Owned popups of the overlay: a float whose transient-parent chain
        //    reaches a presented window must sit above it.
        for &win in &ws.floats {
            if self.transient_of(win, &presented) {
                order.push(win);
            }
        }

        // A window can be named twice: a `FullscreenPolicy::True` tile is both
        // in its column and in the presented overlay. A raise pass leaves the
        // *last* occurrence on top, so that is the effective order. Keep only
        // it, or the cache would claim a stack that the raises never produced
        // and a later diff would skip a raise that is still owed.
        keep_last_occurrence(&mut order);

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

/// Drop every occurrence of a window except its last one.
///
/// Raising a list that names a window twice leaves that window at the position
/// of its last raise, so the first entry has no effect on the final stack.
/// Removing it keeps the cached order equal to what the raises actually
/// produced.
fn keep_last_occurrence(order: &mut Vec<WindowId>) {
    let mut index = 0;
    while index < order.len() {
        if order[index + 1..].contains(&order[index]) {
            order.remove(index);
        } else {
            index += 1;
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

pub(super) fn append_float_stack_order(
    pending: &mut Vec<(usize, WindowId)>,
    clients: &std::collections::HashMap<WindowId, Client>,
    focus: &[WindowId],
    order: &mut Vec<WindowId>,
) {
    order.reserve(pending.len());
    for (rank, win) in pending.iter_mut() {
        *rank = focus.iter().position(|w| w == win).map_or(0, |i| i + 1);
    }
    pending.sort_unstable();
    while !pending.is_empty() {
        let next = pending
            .iter()
            .position(|(_, win)| {
                clients
                    .get(win)
                    .and_then(|c| c.transient_parent)
                    .is_none_or(|parent| !pending.iter().any(|&(_, win)| win == parent))
            })
            // Break client-controlled cycles deterministically.
            .unwrap_or(0);
        order.push(pending.remove(next).1);
    }
}

#[cfg(test)]
mod tests {
    use super::{keep_last_occurrence, settled_prefix};

    #[test]
    fn a_repeated_window_keeps_only_its_last_raise() {
        let mut order = vec![1, 2, 1];
        keep_last_occurrence(&mut order);
        assert_eq!(order, vec![2, 1]);
    }

    #[test]
    fn a_unique_order_is_unchanged() {
        let mut order = vec![3, 1, 2];
        keep_last_occurrence(&mut order);
        assert_eq!(order, vec![3, 1, 2]);
    }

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
