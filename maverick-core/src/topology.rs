//! Reconcile a complete snapshot of live outputs against the previous order.
//! Output identity, monitor position in a vector and View identity are distinct.

use crate::{Monitor, Rect, State, WindowId};

/// One active output, in backend enumeration order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output {
    /// Stable for the lifetime of the output, when available.
    pub id: Option<u32>,
    /// Full rectangle before dock reservations.
    pub screen: Rect,
}

impl Output {
    /// Build an empty monitor. Surviving monitors keep their own dynamic Views.
    pub fn monitor(self, views: usize) -> Monitor {
        let mut monitor = Monitor::new(self.screen, views);
        monitor.output_id = self.id;
        monitor
    }
}

/// Changes the backend must publish after replacing the monitor vector.
#[derive(Debug)]
pub struct TopologyChange {
    /// Windows from removed monitors, now on the first View of the fallback.
    pub relocated: Vec<WindowId>,
    /// The backend must restore focus on the new active View.
    pub restore_focus: bool,
}

/// Each output can claim at most one previous monitor. Match known identities
/// first. For anonymous monitors, reserve exact matches before pairing resizes.
fn assignments(old: &[Monitor], outputs: &[Output]) -> Vec<Option<usize>> {
    let mut mapping = vec![None; old.len()];
    let mut used = vec![false; outputs.len()];
    for exact in [true, false] {
        for (i, monitor) in old.iter().enumerate() {
            if mapping[i].is_some() {
                continue;
            }
            let next = outputs.iter().enumerate().position(|(j, output)| {
                !used[j]
                    && monitor.output_id == output.id
                    && (!exact || monitor.screen == output.screen)
            });
            if let Some(j) = next {
                mapping[i] = Some(j);
                used[j] = true;
            }
        }
    }
    mapping
}

impl State {
    /// Ignore incomplete snapshots and duplicate notifications. Workareas are
    /// derived from panel reservations and never identify a physical output.
    pub fn outputs_changed(&self, outputs: &[Output]) -> bool {
        !outputs.is_empty()
            && outputs.iter().all(|o| o.screen.w != 0 && o.screen.h != 0)
            && (outputs.len() != self.monitors.len()
                || outputs
                    .iter()
                    .zip(&self.monitors)
                    .any(|(o, m)| o.id != m.output_id || o.screen != m.screen))
    }

    /// Install a complete topology. Preserve each surviving monitor wholesale,
    /// including dynamic Views, row weights, focus history and camera state.
    /// For a removed output, append its columns and floats in layout order to
    /// the first View of the first surviving monitor (or the first new one).
    /// Returns `None` for an unchanged or incomplete snapshot.
    pub fn reconcile_outputs(
        &mut self,
        outputs: &[Output],
        views: usize,
    ) -> Option<TopologyChange> {
        if !self.outputs_changed(outputs) {
            return None;
        }

        let mapping = assignments(&self.monitors, outputs);
        let destination = mapping.iter().flatten().next().copied().unwrap_or(0);
        let surviving = |old: usize| mapping.get(old).copied().flatten();
        let selection = surviving(self.sel_mon);
        let mut slots: Vec<Option<Monitor>> = vec![None; outputs.len()];
        let mut removed = Vec::new();
        for (old, mut monitor) in std::mem::take(&mut self.monitors).into_iter().enumerate() {
            if let Some(new) = surviving(old) {
                monitor.screen = outputs[new].screen;
                monitor.recalc_geometry();
                slots[new] = Some(monitor);
            } else {
                removed.push(monitor);
            }
        }
        self.monitors = slots
            .into_iter()
            .zip(outputs)
            .map(|(slot, output)| slot.unwrap_or_else(|| output.monitor(views)))
            .collect();
        self.sel_mon = selection.unwrap_or(destination);

        // Read each client's OLD index exactly once. A new index can also
        // name an unrelated removed output in the old index space.
        let target = &mut self.monitors[destination];
        let needs_focus = target.focused.is_none() && destination == self.sel_mon;
        let view = &mut target.workspaces[0];
        let mut relocated = Vec::new();
        for (&win, client) in &mut self.clients {
            if let Some(new) = surviving(client.monitor) {
                client.monitor = new;
            } else {
                client.monitor = destination;
                client.workspace = view.id;
                relocated.push(win);
            }
        }
        if !removed.is_empty() {
            // Preserve the surviving monitor's MRU priority. Moving columns
            // directly also keeps rows together and avoids hash-order focus.
            let mut history = Vec::new();
            for monitor in removed {
                history.extend(monitor.focus_stack);
                for source in monitor.workspaces {
                    view.columns.extend(source.columns);
                    view.floats.extend(source.floats);
                }
            }
            history.append(&mut target.focus_stack);
            // A focus history may also mention a client previously moved
            // between outputs. Keep only its most recent occurrence.
            let mut seen = std::collections::HashSet::new();
            target.focus_stack = history
                .into_iter()
                .rev()
                .filter(|w| {
                    self.clients
                        .get(w)
                        .is_some_and(|c| c.monitor == destination)
                        && seen.insert(*w)
                })
                .collect();
            target.focus_stack.reverse();
            if target.focused.is_none() {
                let candidate = self
                    .best_focus(destination)
                    .or_else(|| self.monitors[destination].ws().floats.last().copied());
                self.monitors[destination].focused = candidate;
                self.sync_presented_maximize(destination);
            }
        }

        // A deferred request belongs to the original overlay and View. A new
        // monitor with a coincidentally equal View number cannot inherit it.
        self.pending_focus = self.pending_focus.and_then(|mut pending| {
            pending.monitor = surviving(pending.monitor)?;
            Some(pending)
        });
        if self.pending_focus.is_some() && !self.pending_focus_owner_presented() {
            self.pending_focus = None;
        }

        Some(TopologyChange {
            relocated,
            restore_focus: selection.is_none() || needs_focus,
        })
    }
}
