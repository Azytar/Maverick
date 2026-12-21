//! Pure stacking policy. The backend supplies monitor-local docks and the
//! covering ribbon tile, then applies the resulting bottom-to-top order.
use crate::types::{Client, State, WindowId};

/// Whether an independent float may cover a fullscreen application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatFullscreen {
    OnDemand,
    Always,
    Hidden,
}

/// Global stacking and focus policy for a monitor's active View.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FloatingConfig {
    pub above_tiles: bool,
    pub fullscreen: FloatFullscreen,
    pub remember_focus: bool,
}

impl Default for FloatingConfig {
    fn default() -> Self {
        Self {
            above_tiles: true,
            fullscreen: FloatFullscreen::OnDemand,
            remember_focus: true,
        }
    }
}

impl FloatingConfig {
    /// Window rules override only the fullscreen part of the policy.
    pub fn fullscreen_for(self, client: &Client) -> FloatFullscreen {
        match client.above_fullscreen {
            Some(true) => FloatFullscreen::Always,
            Some(false) => FloatFullscreen::Hidden,
            None => self.fullscreen,
        }
    }
}

impl State {
    /// A fullscreen can remain visible after a float takes focus, even when
    /// the owner also has maximize flags and no longer owns input.
    pub fn layer_fullscreen(&self, mi: usize) -> Option<WindowId> {
        let mon = self.monitors.get(mi)?;
        let ws = mon.ws();
        mon.focus_stack
            .iter()
            .rev()
            .copied()
            .find(|w| {
                self.clients.get(w).is_some_and(|c| {
                    c.monitor == mi && c.workspace == ws.id && c.is_fullscreen_overlay()
                })
            })
            .or_else(|| crate::layout::fs_ctx(&self.clients, ws, mon.screen).win)
    }

    /// Visibility belongs to the displayed View, including for sticky floats.
    /// Dialogs of visible tiles and fullscreens must remain actionable.
    pub fn float_parked(&self, win: WindowId) -> bool {
        self.clients.get(&win).is_some_and(|c| {
            c.is_float()
                && !c.is_fullscreen()
                && self
                    .monitors
                    .get(c.monitor)
                    .is_some_and(|m| m.ws().floats_hidden)
                && !self.dialog_of_tile(win)
        })
    }

    /// Includes nested dialogs and dialogs of a fullscreen float.
    pub fn dialog_of_tile(&self, win: WindowId) -> bool {
        let mut current = win;
        for _ in 0..MAX_TRANSIENT_DEPTH {
            let Some(parent) = self.clients.get(&current).and_then(|c| c.transient_parent) else {
                return false;
            };
            if self
                .clients
                .get(&parent)
                .is_some_and(|c| !c.is_float() || c.is_fullscreen())
            {
                return true;
            }
            current = parent;
        }
        false
    }
}

/// How many `transient_parent` links a single ownership question may follow.
///
/// `WM_TRANSIENT_FOR` is client-controlled and completely unvalidated by the X
/// server: a buggy (or hostile) client can point a window at itself, or two
/// windows at each other, producing a *cycle* in the ownership graph. The walk
/// below therefore has to be bounded — an unbounded one would hang the WM's
/// stacking pass forever. 4 is the depth real toolkits need (window → dialog →
/// sub-dialog → menu/tooltip); beyond that the chain is not a legitimate
/// popup-of-popup relation, and the cost of the check (O(depth) per float, per
/// restack) stays constant.
///
/// Exceeding the limit is *fail-safe*, never fail-open: the deep window is
/// simply not recognised as owned by the overlay, so it is not raised above it.
/// It keeps its own client entry, focus, geometry and workspace — nothing is
/// orphaned and no reference is dropped by the bound itself.
pub const MAX_TRANSIENT_DEPTH: usize = 4;

/// True when `win`'s `transient_parent` chain reaches any window in `roots`,
/// following at most [`MAX_TRANSIENT_DEPTH`] links.
///
/// Pure over the client map (no X11, no `&self`) so the depth/cycle behaviour is
/// unit-testable. A link that names a window which is no longer a client ends
/// the walk (returns false) instead of panicking — destroyed parents are always
/// treated as "no parent".
pub fn transient_chain_reaches(
    clients: &std::collections::HashMap<WindowId, Client>,
    win: WindowId,
    roots: &[WindowId],
) -> bool {
    let mut cur = clients.get(&win).and_then(|c| c.transient_parent);
    for _ in 0..MAX_TRANSIENT_DEPTH {
        let Some(p) = cur else {
            return false;
        };
        if roots.contains(&p) {
            return true;
        }
        cur = clients.get(&p).and_then(|c| c.transient_parent);
    }
    false
}

/// The View list is stable while focus changes. Sticky guests have no slot
/// here, so order those by XID and include each only on its own monitor.
pub fn view_floats(state: &State, mi: usize) -> Vec<WindowId> {
    let Some(mon) = state.monitors.get(mi) else {
        return Vec::new();
    };
    let ws = mon.ws();
    let mut out: Vec<_> = ws
        .floats
        .iter()
        .copied()
        .filter(|w| state.clients.contains_key(w))
        .collect();
    let local = out.len();
    out.extend(state.clients.iter().filter_map(|(&w, c)| {
        (c.monitor == mi && c.workspace != ws.id && c.is_sticky() && c.is_float()).then_some(w)
    }));
    out[local..].sort_unstable();
    out
}

/// Lay out the stack once. Moving a parent into a higher layer carries its
/// transient children with it, including nested dialogs in reverse MRU order.
pub fn stack_order(
    state: &State,
    mi: usize,
    cfg: FloatingConfig,
    docks: &[WindowId],
    covering: Option<WindowId>,
    scratch: &mut Vec<(usize, WindowId)>,
) -> Vec<WindowId> {
    let Some(mon) = state.monitors.get(mi) else {
        return Vec::new();
    };
    let ws = mon.ws();
    let tiles = ws
        .columns
        .iter()
        .flat_map(|col| col.windows.iter().copied())
        .filter(|w| state.clients.contains_key(w));
    let mut floats = view_floats(state, mi);
    scratch.clear();
    scratch.extend(
        floats
            .drain(..)
            .filter(|&w| !state.float_parked(w))
            .map(|w| (0, w)),
    );
    append_float_stack_order(scratch, &state.clients, &mon.focus_stack, &mut floats);
    let mut presented: Vec<_> = tiles
        .clone()
        .chain(floats.iter().copied())
        .filter(|w| state.clients[w].is_fullscreen_overlay() || ws.presented_maximize == Some(*w))
        .collect();
    presented.sort_by_key(|w| {
        mon.focus_stack
            .iter()
            .position(|x| x == w)
            .map_or(0, |i| i + 1)
    });
    let mut order = Vec::new();
    if !cfg.above_tiles {
        order.extend(
            floats.iter().copied().filter(|&w| {
                Some(w) != mon.focused && state.clients[&w].transient_parent.is_none()
            }),
        );
    }
    order.extend(tiles);
    order.extend(floats.iter().copied().filter(|&w| {
        cfg.above_tiles || Some(w) == mon.focused || state.clients[&w].transient_parent.is_some()
    }));
    order.extend_from_slice(docks);
    order.extend(covering);
    order.extend_from_slice(&presented);
    if covering.is_some() || !presented.is_empty() {
        presented.extend(covering);
        let fullscreen =
            covering.is_some() || presented.iter().any(|w| state.clients[w].is_fullscreen());
        let mut raised = Vec::new();
        let mut dialogs = Vec::new();
        for w in floats {
            if presented.contains(&w) {
                continue;
            }
            let c = &state.clients[&w];
            if transient_chain_reaches(&state.clients, w, &presented) {
                dialogs.push(w);
                continue;
            }
            let policy = if fullscreen {
                cfg.fullscreen_for(c)
            } else {
                FloatFullscreen::OnDemand
            };
            let above = match policy {
                FloatFullscreen::Always => true,
                FloatFullscreen::OnDemand => mon.focused == Some(w),
                FloatFullscreen::Hidden => false,
            };
            if above || c.transient_parent.is_some_and(|p| raised.contains(&p)) {
                raised.push(w);
            }
        }
        order.extend(raised);
        order.extend(dialogs);
        keep_last_occurrence(&mut order);
    }
    order
}

/// Drop every occurrence of a window except its last one.
///
/// Raising a list that names a window twice leaves that window at the position
/// of its last raise, so the first entry has no effect on the final stack.
/// Removing it keeps the cached order equal to what the raises actually
/// produced.
fn keep_last_occurrence(order: &mut Vec<WindowId>) {
    let mut seen = std::collections::HashSet::with_capacity(order.len());
    order.reverse();
    order.retain(|&w| seen.insert(w));
    order.reverse();
}

/// Append peers by focus recency, keeping transients above their parents.
pub fn append_float_stack_order(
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
    use super::*;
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

    use crate::types::{Monitor, Rect, WinFlags};

    fn fixture() -> State {
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 800, 600), 2));
        for w in 1..=3 {
            let ws = state.monitors[0].ws_mut();
            let mut c = Client::new(w, 0, ws.id);
            if w == 1 {
                ws.add_tiled(w, 0.6);
            } else {
                c.flags.set(WinFlags::FLOAT);
                ws.floats.push(w);
            }
            state.add_client(c);
        }
        state.monitors[0].focus_stack = vec![3, 2, 1];
        state.monitors[0].focused = Some(1);
        state
    }

    fn order(s: &State, policy: FloatingConfig, owner: Option<WindowId>) -> Vec<WindowId> {
        stack_order(s, 0, policy, &[999], owner, &mut vec![])
    }

    #[test]
    fn one_hundred_maps_keep_the_float_layer_below_the_dock() {
        let mut s = fixture();
        for w in 4..104 {
            let ws = s.monitors[0].ws_mut();
            ws.add_tiled(w, 0.6);
            let client = Client::new(w, 0, ws.id);
            s.add_client(client);
            let actual = order(&s, FloatingConfig::default(), None);
            assert_eq!(actual.len(), w as usize + 1);
            assert!(actual.ends_with(&[3, 2, 999]));
        }
    }

    #[test]
    fn fullscreen_policy_and_explicit_rules_leave_owned_dialogs_on_top() {
        let mut s = fixture();
        let mut cfg = FloatingConfig::default();
        assert_eq!(order(&s, cfg, Some(1)), [3, 2, 999, 1]);
        s.monitors[0].focused = Some(2);
        assert_eq!(order(&s, cfg, Some(1)), [3, 999, 1, 2]);
        cfg.fullscreen = FloatFullscreen::Hidden;
        assert_eq!(order(&s, cfg, Some(1)), [3, 2, 999, 1]);
        s.clients.get_mut(&2).unwrap().above_fullscreen = Some(true);
        assert_eq!(order(&s, cfg, Some(1)), [3, 999, 1, 2]);
        cfg.fullscreen = FloatFullscreen::Always;
        assert_eq!(order(&s, cfg, Some(1)), [999, 1, 3, 2]);
        s.clients.get_mut(&3).unwrap().above_fullscreen = Some(false);
        assert_eq!(order(&s, cfg, Some(1)), [3, 999, 1, 2]);
        s.clients.get_mut(&3).unwrap().transient_parent = Some(1);
        assert_eq!(order(&s, cfg, Some(1)), [999, 1, 2, 3]);
        s.clients.get_mut(&2).unwrap().transient_parent = Some(3);
        s.monitors[0].ws_mut().floats_hidden = true;
        assert_eq!(order(&s, cfg, Some(1)), [999, 1, 3, 2]);
    }

    #[test]
    fn sticky_membership_and_parking_follow_the_displayed_view() {
        let mut s = fixture();
        let cfg = FloatingConfig {
            above_tiles: false,
            ..Default::default()
        };
        assert_eq!(order(&s, cfg, None), [3, 2, 1, 999]);
        s.clients.get_mut(&2).unwrap().flags.set(WinFlags::STICKY);
        s.monitors[0].ws_mut().floats_hidden = true;
        assert_eq!(order(&s, cfg, None), [1, 999]);
        s.monitors[0].next_view();
        assert_eq!(order(&s, cfg, None), [2, 999]);
        s.monitors[0].previous_view();
        assert_eq!(order(&s, cfg, None), [1, 999]);
    }

    #[test]
    fn layer_navigation_uses_history_only_on_entry_and_wraps_in_stable_order() {
        use crate::commands::{Command, FloatingLayer};
        use crate::types::Dir;
        use crate::{DomainConfig, Effect};
        let mut s = fixture();
        let mut client = Client::new(4, 0, s.monitors[0].ws().id);
        client.flags.set(WinFlags::FLOAT);
        s.add_client(client);
        s.monitors[0].ws_mut().floats.push(4);
        s.monitors[0].focus_stack = vec![4, 2, 3, 1];
        let policy = FloatingConfig::default();
        let mut select = |mut command: FloatingLayer, expected| {
            let result = command.execute(&mut s, &DomainConfig::default());
            assert!(
                matches!(result.effects.as_slice(), [Effect::FocusWindow(Some(w))] if *w == expected)
            );
            crate::commands::focus_logical_on(&mut s, 0, expected);
        };
        select(FloatingLayer::Switch(policy), 3);
        select(FloatingLayer::Cycle(Dir::Next, policy), 4);
        select(FloatingLayer::Cycle(Dir::Next, policy), 2);
        select(FloatingLayer::Cycle(Dir::Prev, policy), 4);
        select(FloatingLayer::Switch(policy), 1);
        select(
            FloatingLayer::Switch(FloatingConfig {
                remember_focus: false,
                ..policy
            }),
            2,
        );
    }
}
