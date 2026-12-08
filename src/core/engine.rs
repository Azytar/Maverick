//! Central mutation entry point — the only writer of `State`/`Cfg`.
//!
//! What owns: `Engine` (`State` + `Cfg` + `EventBus`), and the wiring that maps
//! a wire `Action` into typed `Command`s via `dispatch`.
//!
//! Exposes: `Engine::new`, `subscribe`/`notify`, `query`,
//! `execute` (single command), `execute_batch` (coalesced transaction), and
//! `dispatch` (canonical wire → command adapter).
//!
//! Leaves to others: all X11/GL side-effects (owned by `Backend::execute` over
//! `Effect`s), layout projection (`layout::arrange`), presentation overlays
//! (`present::present_into`), and the `AppliedState`/reconciler diff.
//!
//! Invariants: every mutation funnels through `execute`/`execute_batch`, which
//! publish exactly one `Event` stream and append a centralized `pending_focus`
//! safety net (`reconcile_pending_focus_after_transition`) before the debug-only
//! `assert_invariants`. Batches coalesce effects/events into a single publish.

use crate::config::Cfg;
use crate::core::commands::{
    CollapseColumn, Command, ConsumeWindow, CreateView, EqualizeRows, ExpelWindow, FocusDirection,
    FocusMonitor, FocusWindow, GrowColumn, GrowColumnForWindow, KillWindow, MoveResize,
    MoveToWorkspace, MoveWindow, MoveWindowToMonitor, MoveWindowToWorkspace, NewColumn, NextView,
    OverviewEnter, OverviewNav, PageSnap, PreviousView, Quit, Reload, RemoveView, ResetRowHeight,
    ResizeRow, Restart, RestoreLayout, ReturnToOriginView, SetFullscreen, SetLayout, Spawn,
    ToggleFloat, ToggleFullscreen, ToggleMaximize, ToggleOverview, ViewWorkspace, ViewportZoom,
};
use crate::core::effect::Effect;
use crate::core::event::{Event, EventBus, EventHandler};
use crate::types::*;

/// Central state machine: owns `State` + `Cfg` and is the sole path that
/// mutates them. Backends observe via `Effect`s; bars/tests via `EventBus`.
pub struct Engine {
    pub state: State,
    pub cfg: Cfg,
    bus: EventBus,
}

impl Engine {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            state: State::new(),
            cfg,
            bus: EventBus::new(),
        }
    }

    /// Subscribe a handler to domain events. This is the seam where bars,
    /// the IPC hub, hooks, and tests observe what changed — without knowing
    /// which command caused it.
    pub fn subscribe(&mut self, handler: Box<dyn EventHandler>) {
        self.bus.subscribe(handler);
    }

    /// Publish a domain event that did NOT originate from a `Command` — e.g. a
    /// pointer-driven focus change, or a window entering/leaving the managed set
    /// from the backend's own X11 handling. Subscribers then see exactly one
    /// event stream no matter who caused the transition: commands announce
    /// their own events through `execute`, the backend announces the rest here.
    pub fn notify(&mut self, ev: Event) {
        self.bus.publish(&ev);
    }

    /// Read-only public view of the WM for external consumers (bars, hooks,
    /// tests). Never write through this — write via `execute(Command)`.
    pub fn query(&self) -> crate::core::capability::Query<'_> {
        crate::core::capability::Query::new(&self.state)
    }

    /// Execute a single command: applies it to `State`/`Cfg`, publishes its
    /// domain event, and returns the effects for the backend. A single user
    /// gesture maps to one command, so one state publish here is correct.
    ///
    /// The returned list is the complete, ordered script for this command, and
    /// the backend drains it in sequence (`Backend::execute`). The order is part
    /// of the contract, not an implementation detail:
    ///
    ///   * the command's own state-changing effects first, in the order its
    ///     domain logic decided (e.g. `MarkRestack` before the `ArrangeMonitor`
    ///     that consumes it);
    ///   * then the safety net's `FocusWindow`, which is itself
    ///     state-changing — the sink writes `sel_mon`, `mon.focused` and
    ///     `presented_maximize` when it applies it;
    ///   * then exactly one `PublishIpcState`, last.
    ///
    /// `PublishIpcState` publishes "the state represented by all effects
    /// generated for this command": the backend reads `state_json(&state, &cfg)`
    /// at the moment it drains the effect (`WindowManager::publish_state`), so a
    /// publish placed before the remaining effects would hand every observer a
    /// snapshot of an intermediate focus or workspace state that the very same
    /// command is about to replace. It is emitted only when this command
    /// generated at least one effect: a command that was absorbed outright
    /// changed nothing there is to publish, and `publish_state` is in any case
    /// opportunistic — it drops a snapshot identical to the last one it sent.
    ///
    /// Safety net: before returning, resolves any `pending_focus` whose overlay
    /// owner is no longer presented via `reconcile_pending_focus_after_transition`
    /// (appending `FocusWindow` if no such effect already exists), then checks
    /// `assert_invariants` in debug.
    pub fn execute(&mut self, mut cmd: impl Command) -> Vec<Effect> {
        crate::work::bump(crate::work::Work::Commands);
        let domain = self.cfg.domain();
        let report = cmd.execute(&mut self.state, &domain);
        if let Some(ev) = &report.event {
            self.bus.publish(ev);
        }
        let mut effects = report.effects;
        // Centralized safety net: resolve any `pending_focus` whose overlay owner
        // is no longer presented, right before the debug-only invariant check,
        // so no transition can leave a transient violation behind.
        if let Some(w) =
            crate::core::commands::reconcile_pending_focus_after_transition(&mut self.state)
        {
            // Match only `Some`: a command that already emitted
            // `FocusWindow(None)` (e.g. `ViewWorkspace` with no focus target)
            // must NOT suppress the reconciled `Some(w)` — otherwise the
            // logical focus the safety net just installed never reaches X.
            if !effects
                .iter()
                .any(|e| matches!(e, Effect::FocusWindow(Some(_))))
            {
                effects.push(Effect::FocusWindow(Some(w)));
            }
        }
        // Ensure sync IPC subscribers get a fresh snapshot of the state this
        // command's effects just produced. Appended last, and only for a command
        // that actually produced something — see the contract above.
        #[cfg(any(feature = "control-ipc", test))]
        if !effects.is_empty() && !effects.iter().any(|e| matches!(e, Effect::PublishIpcState)) {
            effects.push(Effect::PublishIpcState);
        }
        #[cfg(debug_assertions)]
        self.state.assert_invariants();
        effects
    }

    /// Execute a batch of commands as ONE transaction. This is the answer to
    /// "macro publishes 50 times": N commands here coalesce into a single
    /// state publish, no matter how many mutate state or fire events.
    ///
    /// The effect ordering is the one [`Self::execute`] documents: every
    /// command's effects in order, then the safety net's `FocusWindow`, then
    /// exactly one `PublishIpcState` last. A transaction that mutated nothing —
    /// no effects, no events, no deferral resolved — publishes nothing at all.
    ///
    /// Safety net: same `pending_focus` reconciliation as `execute` — after all
    /// commands have run and events have been published, any orphaned
    /// `pending_focus` (owner no longer presented) is resolved and a
    /// `FocusWindow` appended if needed, before `assert_invariants`.
    pub fn execute_batch(
        &mut self,
        commands: impl IntoIterator<Item = Box<dyn Command>>,
    ) -> Vec<Effect> {
        let mut all = Vec::new();
        let mut events = Vec::new();
        for mut cmd in commands {
            crate::work::bump(crate::work::Work::Commands);
            let domain = self.cfg.domain();
            let report = cmd.execute(&mut self.state, &domain);
            if let Some(event) = report.event {
                events.push(event);
            }
            if !report.effects.is_empty() {
                all.extend(report.effects);
            }
        }
        // Publish domain events after all commands ran, so observers see a
        // coherent final state rather than intermediate snapshots.
        for ev in &events {
            self.bus.publish(ev);
        }
        // Same centralized safety net as `execute`, run once for the whole
        // transaction: an intermediate step of the batch may legitimately have
        // left the overlay owner unpresented, so only the end state matters.
        if let Some(w) =
            crate::core::commands::reconcile_pending_focus_after_transition(&mut self.state)
        {
            // Same `Some`-only rule as `execute` (see above).
            if !all
                .iter()
                .any(|e| matches!(e, Effect::FocusWindow(Some(_))))
            {
                all.push(Effect::FocusWindow(Some(w)));
                // The safety net installed a focus that no other effect in this
                // transaction carries, so it is what "something changed" now
                // means: a transaction that fired no event and emitted no effects
                // of its own is still dirty, and its publish is what carries that
                // focus to observers.
            }
        }
        // A transaction that changed nothing publishes nothing; otherwise the
        // single publish is appended last, so it carries the state of every
        // effect above.
        #[cfg(any(feature = "control-ipc", test))]
        if (!all.is_empty() || !events.is_empty())
            && !all.iter().any(|e| matches!(e, Effect::PublishIpcState))
        {
            all.push(Effect::PublishIpcState);
        }
        #[cfg(debug_assertions)]
        self.state.assert_invariants();
        all
    }

    /// Canonical wire adapter: converts the serializable `Action` vocabulary
    /// (keymap, `maverickctl dispatch`, TOML) into typed commands. This is the
    /// single place that maps a wire action to a command — there is no second
    /// imperative path. Domain logic lives in the commands; the adapter only
    /// resolves the focused window when an action needs one.
    pub fn dispatch(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::SetLayout(lk) => self.execute(SetLayout(lk)),
            Action::FocusDir(dir) => self.execute(FocusDirection(dir)),
            Action::MoveDir(dir) => match self
                .state
                .monitors
                .get(self.state.sel_mon)
                .and_then(|m| m.focused)
            {
                Some(w) => self.execute(MoveWindow(w, dir)),
                None => vec![],
            },
            Action::View(ws_idx) => self.execute(ViewWorkspace(ws_idx)),
            Action::ViewNext => self.execute(NextView),
            Action::ViewPrev => self.execute(PreviousView),
            Action::ViewReturn => self.execute(ReturnToOriginView),
            Action::ViewCreate => self.execute(CreateView),
            Action::ViewRemove(pos) => self.execute(RemoveView(pos)),
            Action::MoveToWs(ws_idx) => self.execute(MoveToWorkspace(ws_idx)),
            Action::MoveWindowToView(win, ws_idx) => {
                self.execute(MoveWindowToWorkspace(win, ws_idx))
            }
            Action::GrowCol(px) => self.execute(GrowColumn(px)),
            Action::GrowColPct(pct) => {
                // Resolved here, against the live workarea, rather than by the
                // caller: the percentage is a statement about *this* monitor,
                // and a tool that had to know the workarea to convert it would
                // be duplicating a layout decision outside the layout.
                let workarea_w = self
                    .state
                    .monitors
                    .get(self.state.sel_mon)
                    .map_or(0, |m| m.workarea.w);
                self.execute(GrowColumn((pct / 100.0 * workarea_w as f32) as i32))
            }
            Action::ConsumeWindow(dir) => self.execute(ConsumeWindow(dir)),
            Action::ExpelWindow(dir) => self.execute(ExpelWindow(dir)),
            Action::ResizeRow(pct) => self.execute(ResizeRow(pct)),
            Action::ResetRowHeight => self.execute(ResetRowHeight),
            Action::EqualizeRows => self.execute(EqualizeRows),
            Action::NewColumn => self.execute(NewColumn),
            Action::CollapseColumn => self.execute(CollapseColumn),
            Action::FocusMon(dir) => self.execute(FocusMonitor(dir)),
            Action::MoveMon(dir) => {
                let mi = self.state.sel_mon;
                if mi >= self.state.monitors.len() {
                    return vec![];
                }
                let win = match self.state.monitors.get(mi).and_then(|m| m.focused) {
                    Some(w) => w,
                    None => return vec![],
                };
                self.execute(MoveWindowToMonitor(win, dir))
            }
            Action::Kill => {
                let mi = self.state.sel_mon;
                if let Some(w) = self.state.monitors.get(mi).and_then(|m| m.focused) {
                    self.execute(KillWindow(w))
                } else {
                    vec![]
                }
            }
            // Window-targeted actions. Each names the window instead of
            // resolving the focused one, and each is the *same* command the
            // keybinding uses — only the target differs. That is the whole
            // point: a tool and a keypress cannot reach different code, so
            // there is no second implementation of "float a window" to keep
            // in step.
            Action::FocusWindow(win) => self.execute(FocusWindow(Some(win))),
            Action::MoveWindow(dir, win) => self.execute(MoveWindow(win, dir)),
            Action::CloseWindow(win) => self.execute(KillWindow(win)),
            Action::ToggleFloatWindow(win) => self.execute(ToggleFloat(Some(win))),
            Action::ToggleFullscreenWindow(win) => self.execute(ToggleFullscreen(Some(win))),
            Action::SetFullscreenWindow(win, on) => self.execute(SetFullscreen(win, on)),
            Action::GrowColumnWindow(win, delta) => self.execute(GrowColumnForWindow(win, delta)),
            Action::SetWindowGeometry(win, geometry) => {
                if self
                    .state
                    .clients
                    .get(&win)
                    .is_some_and(|client| client.is_float())
                {
                    self.execute(MoveResize(win, geometry))
                } else {
                    vec![]
                }
            }
            Action::Spawn(cmd) => self.execute(Spawn(cmd)),
            Action::Quit => self.execute(Quit),
            Action::Restart => self.execute(Restart),
            Action::Reload => self.execute(Reload),
            Action::ToggleFloat => self.execute(ToggleFloat(None)),
            Action::RestoreLayout => self.execute(RestoreLayout(None)),
            Action::ToggleFullscreen => {
                let mi = self.state.sel_mon;
                if let Some(win) = self.state.monitors.get(mi).and_then(|m| m.focused) {
                    self.execute(ToggleFullscreen(Some(win)))
                } else {
                    vec![]
                }
            }
            Action::ToggleMaximize => {
                let mi = self.state.sel_mon;
                if let Some(win) = self.state.monitors.get(mi).and_then(|m| m.focused) {
                    self.execute(ToggleMaximize(Some(win)))
                } else {
                    vec![]
                }
            }
            Action::ToggleOverview => self.execute(ToggleOverview),
            Action::OverviewNav(dir) => self.execute(OverviewNav(dir)),
            Action::OverviewEnter => self.execute(OverviewEnter),
            Action::ViewportZoom(delta) => self.execute(ViewportZoom(delta)),
            Action::PageSnap(dir) => self.execute(PageSnap(dir)),
        }
    }
}
