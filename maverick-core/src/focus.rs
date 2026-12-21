//! Focus policy shared by commands, application requests and X11 recovery.
//! Use logical membership here. The server can still have the old rectangles
//! while a View switch is being committed.
use crate::stacking::transient_chain_reaches;
use crate::types::{Client, State, WindowId};
use crate::Effect;

/// A direct selection may recall a float over fullscreen. An application
/// request may only activate the owner or its own direct dialog.
#[derive(Clone, Copy)]
pub enum FocusReason {
    Selection,
    Map,
    Activation,
}

/// A blocked map may be deferred. An invisible client must never be queued.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FocusDecision {
    Allow,
    Hidden,
    BlockedBy(WindowId),
}

impl State {
    /// Is the client on the displayed View of this output, including sticky guests?
    pub fn visible_on(&self, mi: usize, win: WindowId) -> bool {
        let Some(ws) = self.monitors.get(mi).and_then(|m| m.try_ws()) else {
            return false;
        };
        self.clients.get(&win).is_some_and(|c| {
            c.monitor == mi
                && (c.workspace == ws.id || (c.is_sticky() && c.is_float()))
                && !(ws.floats_hidden && self.float_parked(win))
        })
    }

    /// Resolve a request against the actual destination, never the caller's
    /// previously selected View. Keyboard and pointer selections may change monitors.
    pub fn focus_decision(&self, win: WindowId, reason: FocusReason) -> FocusDecision {
        let Some(c) = self.clients.get(&win) else {
            return FocusDecision::Hidden;
        };
        let mi = c.monitor;
        if !self.visible_on(mi, win) {
            return FocusDecision::Hidden;
        }
        if matches!(reason, FocusReason::Selection) {
            return FocusDecision::Allow;
        }
        if let Some(owner) = self.presented_overlay_owner(mi) {
            let owned = match reason {
                FocusReason::Map => transient_chain_reaches(&self.clients, win, &[owner]),
                FocusReason::Activation => c.transient_parent == Some(owner),
                FocusReason::Selection => true,
            };
            if owner != win
                && !owned
                && self.overlay_presented_in(mi, self.monitors[mi].ws().id, owner)
            {
                return FocusDecision::BlockedBy(owner);
            }
        }
        FocusDecision::Allow
    }

    /// Removing an unrelated client has no focus effect. Snapshot an owner's
    /// deferral before removal clears it. A background monitor repairs only
    /// its own selection, never the keyboard on the selected output.
    pub fn withdraw(&mut self, win: WindowId) -> Option<(Client, Option<Effect>)> {
        let mi = self.clients.get(&win)?.monitor;
        let selected = self.monitors.get(mi).and_then(|m| m.focused);
        let pending = self
            .pending_focus
            .filter(|p| p.owner == win && p.monitor == mi);
        let client = self.remove_client(win)?;
        let Some(mon) = self.monitors.get(mi) else {
            return Some((client, None));
        };
        if selected != Some(win) && selected.is_none_or(|w| self.visible_on(mi, w)) {
            return Some((client, None));
        }
        let next = pending
            .filter(|p| p.workspace == mon.ws().id && self.visible_on(mi, p.window))
            .map(|p| p.window)
            .or_else(|| self.best_focus(mi));
        if let Some(w) = next {
            crate::commands::focus_logical_on(self, mi, w);
        } else {
            self.monitors[mi].focused = None;
            self.sync_presented_maximize(mi);
        }
        Some((
            client,
            (mi == self.sel_mon).then_some(Effect::FocusWindow(next)),
        ))
    }
}
