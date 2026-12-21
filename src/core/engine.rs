//! Convert each action to a domain command and return its ordered effects.
//! Pending focus is reconciled once, before the backend sees the effects.

use crate::config::Cfg;
use crate::core::commands::{
    CenterFocusedColumn, CollapseColumn, Command, ConsumeWindow, CreateView, EqualizeRows,
    ExpelWindow, FloatingLayer, FocusDirection, FocusMonitor, FocusWindow, GrowColumn,
    GrowColumnForWindow, KillWindow, MoveResize, MoveToWorkspace, MoveWindow, MoveWindowToMonitor,
    MoveWindowToWorkspace, NewColumn, NextView, OverviewEnter, OverviewNav, PageSnap, PreviousView,
    Quit, Reload, RemoveView, ResetRowHeight, ResizeRow, Restart, RestoreLayout, SetFullscreen,
    Spawn, ToggleFloat, ToggleFullscreen, ToggleMaximize, ToggleOverview, ViewWorkspace,
};
use crate::core::effect::Effect;
use crate::types::*;

pub struct Engine {
    pub state: State,
    pub cfg: Cfg,
}

impl Engine {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            state: State::new(),
            cfg,
        }
    }

    /// Keep the command's order, including restack before arrange. If an overlay
    /// disappeared, append the deferred focus unless the command chose a target.
    pub fn execute(&mut self, mut cmd: impl Command) -> Vec<Effect> {
        crate::work::bump(crate::work::Work::Commands);
        let mut effects = cmd.execute(&mut self.state, &self.cfg.domain()).effects;
        if let Some(w) =
            crate::core::commands::reconcile_pending_focus_after_transition(&mut self.state)
        {
            // FocusWindow(None) still needs the reconciled target to reach X11.
            if !effects
                .iter()
                .any(|e| matches!(e, Effect::FocusWindow(Some(_))))
            {
                effects.push(Effect::FocusWindow(Some(w)));
            }
        }
        #[cfg(debug_assertions)]
        self.state.assert_invariants();
        effects
    }

    // A stale selection must not redirect a shortcut to a different monitor.
    // State::mon() clamps the index, so use the exact selection here.
    fn on_focused<C: Command>(&mut self, command: impl FnOnce(WindowId) -> C) -> Vec<Effect> {
        match self
            .state
            .monitors
            .get(self.state.sel_mon)
            .and_then(|m| m.focused)
        {
            Some(win) => self.execute(command(win)),
            None => Vec::new(),
        }
    }

    /// Key bindings and X11 requests share the same command implementations.
    pub fn dispatch(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::CenterFocusedColumn => self.execute(CenterFocusedColumn),
            Action::FocusDir(dir) => self.execute(FocusDirection(dir)),
            Action::MoveDir(dir) => self.on_focused(|w| MoveWindow(w, dir)),
            Action::View(ws_idx) => self.execute(ViewWorkspace(ws_idx)),
            Action::ViewNext => self.execute(NextView),
            Action::ViewPrev => self.execute(PreviousView),
            Action::ViewCreate => self.execute(CreateView),
            Action::ViewRemove(pos) => self.execute(RemoveView(pos)),
            Action::MoveToWs(ws_idx) => self.execute(MoveToWorkspace(ws_idx)),
            Action::MoveWindowToView(win, ws_idx) => {
                self.execute(MoveWindowToWorkspace(win, ws_idx))
            }
            Action::GrowCol(px) => self.execute(GrowColumn(px)),
            Action::GrowColPct(pct) => {
                // Percentage steps track the selected monitor's current workarea.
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
            Action::MoveMon(dir) => self.on_focused(|w| MoveWindowToMonitor(w, dir)),
            Action::Kill => self.on_focused(KillWindow),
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
            Action::FocusLayer => self.execute(FloatingLayer::Switch(self.cfg.floating)),
            Action::CycleFloat(d) => self.execute(FloatingLayer::Cycle(d, self.cfg.floating)),
            Action::ToggleFloatVisibility => self.execute(FloatingLayer::ToggleVisibility),
            Action::ToggleFloat => self.execute(ToggleFloat(None)),
            Action::RestoreLayout => self.execute(RestoreLayout(None)),
            Action::ToggleFullscreen => self.on_focused(|w| ToggleFullscreen(Some(w))),
            Action::ToggleMaximize => self.on_focused(|w| ToggleMaximize(Some(w))),
            Action::ToggleOverview => self.execute(ToggleOverview),
            Action::OverviewNav(dir) => self.execute(OverviewNav(dir)),
            Action::OverviewEnter => self.execute(OverviewEnter),
            Action::PageSnap(dir) => self.execute(PageSnap(dir)),
        }
    }
}
