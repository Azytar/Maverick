use super::*;

/// A deferred focus request created while an overlay (fullscreen/maximize owner)
/// is presented. It carries the *context* it was created under: the exact
/// `monitor`/`workspace` it belongs to and the `owner` overlay that created it.
/// Keying on that context is what keeps a deferred window from being orphaned
/// when the overlay is torn down on a non-active workspace or a non-selected
/// monitor — a live overlay that did not create the deferral cannot consume one
/// it does not own. There is at most one deferral at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingFocus {
    /// The window that should receive focus once the overlay is dismissed.
    pub window: WindowId,
    /// The overlay that created this deferral (its presented owner at creation).
    pub owner: WindowId,
    /// The monitor the deferral is bound to.
    pub monitor: usize,
    /// The View the deferral is bound to, by stable identity so the
    /// presentation context cannot drift when carousel positions shift.
    pub workspace: ViewId,
}

/// Global WM state — the single source of truth for placement, focus, and
/// reservations. Owns all `Client`s and `Monitor`s; the backend only reads it.
///
/// # Ownership
///
/// Core owns `State`. Mutations flow through the invariant-checked command
/// pipeline; the backend mirrors X11 state into `clients`/`monitors`.
///
/// # Invariants
///
/// See [`State::check_invariants`] and the crate-level invariant list.
#[derive(Debug)]
pub struct State {
    /// All managed clients keyed by `WindowId`.
    pub clients: HashMap<WindowId, Client>,
    /// Monitors / outputs in backend order.
    pub monitors: Vec<Monitor>,
    /// Selected monitor index.
    pub sel_mon: usize,
    /// False when the WM should exit.
    pub running: bool,
    /// Status text for the bar.
    pub status: String,
    /// The window the X server currently reports as having the input focus
    /// (`GetInputFocus`), mirrored from `FocusIn`/`FocusOut` events. This is the
    /// in-memory truth of the *real* X focus, distinct from `mon.focused` (the
    /// WM's logical intent) and the painted border (visual). `reconcile_focus`
    /// keeps all three in lock-step; without it an external `XSetInputFocus`
    /// (popup/dialog/Wine) silently desyncs logical vs real focus.
    ///
    /// The mirror names a *managed* client or nothing: every writer filters the
    /// server's answer through `clients`, so an XID the WM does not manage (a
    /// child window, an override-redirect popup) is recorded as `None` rather
    /// than stored — see `State::check_invariants` #10.
    pub x11_input_focus: Option<WindowId>,
    /// Deferred focus request with explicit context (see `PendingFocus`). This is
    /// the single global slot; the deferral names the exact `monitor`/`workspace`
    /// it belongs to and the `owner` overlay that created it, so it is never
    /// orphaned when the overlay tears down on a non-active workspace or a
    /// non-selected monitor. `None` when there is nothing pending.
    pub pending_focus: Option<PendingFocus>,
    /// Transient windows that mapped before their `WM_TRANSIENT_FOR` parent
    /// was managed. Each entry is the child's id; its desired parent is already
    /// stored on `Client::transient_parent`. Once the parent shows up,
    /// `relink_pending_transients` (x11/backend) moves the child onto the
    /// parent's monitor/workspace and re-floats it, instead of leaving the
    /// popup stranded on whatever monitor happened to be focused at map time.
    pub pending_transients: Vec<WindowId>,
}

impl State {
    /// Create an empty state (no monitors/clients).
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
            monitors: Vec::new(),
            sel_mon: 0,
            running: false,
            status: String::new(),
            pending_transients: Vec::new(),
            x11_input_focus: None,
            pending_focus: None,
        }
    }

    /// Selected monitor (clamped), if any.
    pub fn mon(&self) -> Option<&Monitor> {
        let i = self.sel_mon.min(self.monitors.len().checked_sub(1)?);
        self.monitors.get(i)
    }
    /// Selected monitor mutably (clamped), if any.
    pub fn mon_mut(&mut self) -> Option<&mut Monitor> {
        let i = self.sel_mon.min(self.monitors.len().checked_sub(1)?);
        self.monitors.get_mut(i)
    }

    /// Recompute [`Workspace::presented_maximize`] for the active workspace of
    /// `mon_idx`. The maximize overlay is owned by exactly the monitor's focused
    /// window when that window is maximized on either axis
    /// (`is_maximized_v() || is_maximized_h()`) and sits on the active
    /// workspace. This is the *single* writer that turns `Monitor::focused` plus
    /// the client's maximize flags into the explicit `presented_maximize` field,
    /// so no read site has to infer the maximize-overlay owner from
    /// `mon.focused`.
    pub fn sync_presented_maximize(&mut self, mon_idx: usize) {
        if mon_idx >= self.monitors.len() {
            return;
        }
        // Compared by `ViewId`, so the resolve is exact even if the carousel
        // moved between reading `current` and using it — and a client on a
        // removed View can never match.
        let active = self.monitors[mon_idx].carousel.current();
        let owner = self.monitors[mon_idx].focused.filter(|&w| {
            self.clients.get(&w).is_some_and(|c| {
                Some(c.workspace) == active && (c.is_maximized_v() || c.is_maximized_h())
            })
        });
        // A maximize overlay is only ever presented on the ACTIVE View (see
        // `core::present` and `presented_overlay_owner`, which only read the
        // active View). Clear any stale `presented_maximize` entry on the OTHER
        // Views of this monitor, so a window un-maximized on a non-active View
        // cannot leave a dangling maximize-overlay owner that trips invariant #9
        // when that View is later activated.
        for ws in self.monitors[mon_idx].workspaces.iter_mut() {
            ws.presented_maximize = if Some(ws.id) == active { owner } else { None };
        }
    }

    /// Pick the best window to focus on `mon_idx`'s active workspace. Pure (no X11).
    ///
    /// Order of preference:
    ///   1. a presentation-overlay window on the workspace, most recently focused
    ///      first — so closing a tile in *peek* mode returns focus to the overlay
    ///      the user is looking at rather than to an invisible tile underneath.
    ///      The candidate set is exactly [`State::presented_overlay_owner`]: a
    ///      fullscreen window counts only under `FullscreenPolicy::True` (in the
    ///      column ribbon a fullscreen window is an ordinary scrolling tile), and
    ///      a maximized window only while it is already the monitor's focused
    ///      window. Without that restriction a background maximized window would
    ///      grab focus on `ViewWorkspace`/`MoveToWorkspace`/`FocusMonitor` and,
    ///      since `present` shows whatever is focused, blow itself up over the
    ///      workarea;
    ///   2. the column-focused window;
    ///   3. the most recently focused window in the focus stack.
    pub fn best_focus(&self, mon_idx: usize) -> Option<WindowId> {
        // A pending overlay owns the focus: the window currently presented as the
        // overlay (fullscreen owner, or the focused maximized window) is what the
        // user is looking at, so it is the best focus. Delegating to
        // `presented_overlay_owner` keeps one canonical definition of overlay
        // ownership instead of a second, weaker re-derivation here.
        if let Some(o) = self.presented_overlay_owner(mon_idx) {
            return Some(o);
        }
        let mon = self.monitors.get(mon_idx)?;
        let ws = mon.ws();
        let col_win = ws.focused_win();
        let from_stack = mon
            .focus_stack
            .iter()
            .rev()
            .find(|&&w| self.clients.get(&w).is_some_and(|c| c.workspace == ws.id))
            .copied();
        col_win.or(from_stack)
    }

    /// The canonical definition of "which window currently OWNS the presented
    /// overlay" on `mon_idx`'s active workspace. Returns `None` when there is no
    /// real overlay. A window is a real overlay only when:
    ///   1. it is fullscreen under `FullscreenPolicy::True` — a fullscreen window
    ///      with the default policy is just a ribbon tile and is explicitly NOT
    ///      an overlay; OR
    ///   2. it is the *focused* maximized window (`presented_maximize` owner).
    ///
    /// This MUST stay equivalent to `core::present`, `render::stack_overlay` and
    /// `best_focus`.
    ///
    /// IMPORTANT: this is **NOT** the same as "covering fullscreen" used by
    /// pointer hit-testing. A `Column`-layout fullscreen is *covering* (it paints
    /// a ribbon tile over the screen) but is **not** returned here — and a
    /// `presented_maximize` window **is** returned here but is **not**
    /// `is_fullscreen()` at all. Use the covering predicate
    /// (`StateExt::covering_fullscreen_window`, defined in the `maverick` crate
    /// because it needs the layout) for that, and never substitute
    /// `Client::is_fullscreen()` for either: it is true for both concepts and
    /// would silently merge them.
    pub fn presented_overlay_owner(&self, mon_idx: usize) -> Option<WindowId> {
        let view = self.monitors.get(mon_idx)?.carousel.current()?;
        self.presented_overlay_owner_in(mon_idx, view)
    }

    /// The canonical overlay *owner* on an EXPLICIT View `view` of
    /// `mon_idx`. Shared by [`State::presented_overlay_owner`] (which passes the
    /// monitor's active workspace) and the core EWMH `_NET_ACTIVE_WINDOW` policy
    /// (which must test the *requesting* window's own (monitor, workspace), not
    /// necessarily the active one).
    ///
    /// Ownership is deliberately *monitor*-scoped: both candidate sources,
    /// `Monitor::focus_stack` and `Workspace::presented_maximize`, belong to
    /// `mon_idx`, so neither (nor this helper) consults `Client::monitor`. A
    /// monitor's focus slot is a logical pointer the X sink writes on the monitor
    /// the user is looking at, so it can legitimately name a window placed
    /// elsewhere; the commands that would splice such a window into the wrong
    /// tree guard on that case individually (`NewColumn`, `ToggleFloat`,
    /// `MoveToWorkspace`), and `remove_client` sweeps every monitor's slots.
    ///
    /// Naming the owner is deliberately *narrower* than asking whether an overlay
    /// is still painted (see [`State::pending_focus_owner_presented`]): a
    /// fullscreen window that is not the monitor's most recent focus is still
    /// presented by `core::present` but does not own focus or stacking. The two
    /// questions differ, so the two predicates differ.
    pub fn presented_overlay_owner_in(&self, mon_idx: usize, view: ViewId) -> Option<WindowId> {
        let mon = self.monitors.get(mon_idx)?;
        let ws = mon.workspaces.iter().find(|w| w.id == view)?;
        // A window that is *both* fullscreen and maximized is owned exclusively
        // through the maximize branch below (so it agrees with
        // `presented_maximize`); the fullscreen branch only matches a *purely*
        // fullscreen window. Without this guard the two branches could name
        // different windows and break the overlay-owner /
        // `presented_maximize` agreement that `check_invariants` enforces.
        // `core::present` still presents *every* fullscreen window regardless of
        // focus; this helper only names the one that owns the overlay for
        // focus/stacking decisions.
        let fs_overlay = mon.focus_stack.iter().rev().find(|&&w| {
            self.clients.get(&w).is_some_and(|c| {
                c.workspace == view
                    && c.is_fullscreen()
                    && !c.is_maximized()
                    && c.is_true_fullscreen()
            })
        });
        if let Some(&w) = fs_overlay {
            return Some(w);
        }
        if let Some(w) = ws.presented_maximize {
            if self
                .clients
                .get(&w)
                .is_some_and(|c| c.workspace == view && (c.is_maximized_v() || c.is_maximized_h()))
            {
                return Some(w);
            }
        }
        None
    }

    /// True iff `win` is presented as an overlay on `mon_idx`'s EXPLICIT
    /// workspace `ws_idx` — the single definition of "an overlay is still up in
    /// this context".
    ///
    /// Three conditions, one per coordinate space:
    ///   1. `win` is placed in that monitor (`Client::monitor`) and on that
    ///      workspace (`Client::workspace`). `core::present` only paints windows
    ///      in the placements it is handed, which are one monitor's workspace, so
    ///      an owner that has been moved to another monitor is no longer painted
    ///      there — and the context a deferred focus request is keyed on is the
    ///      overlay's presentation context, so leaving it dismisses the overlay.
    ///   2. `win` is an *exclusive* fullscreen window
    ///      ([`Client::is_fullscreen_overlay`]). A `FullscreenPolicy::Normal`
    ///      fullscreen window is an ordinary ribbon tile and is never an overlay.
    ///   3. OR `win` is maximized on some axis and holds the monitor's focus. A
    ///      maximize overlay is presented exactly while it is the focused window
    ///      (see [`State::sync_presented_maximize`]), so a focus move off a
    ///      maximized window takes its overlay down with it.
    ///
    /// A window that is BOTH fullscreen and maximized is deliberately accepted
    /// through condition 2 rather than routed exclusively through the maximize
    /// branch the way [`State::presented_overlay_owner_in`] does. The two
    /// predicates answer different questions and are meant to differ: naming the
    /// overlay *owner* must yield exactly one window and must agree with
    /// `presented_maximize`, whereas this asks about one specific window still
    /// being painted. `core::present` paints such a window through its
    /// fullscreen branch, so for the purpose of "may the keyboard move yet?" it
    /// is up.
    ///
    /// Used by `State::pending_focus_owner_presented` (the deferral-lifetime
    /// test) and by `decide_manage_focus` (the only creator of a deferral), so
    /// a deferral can never be born behind an overlay that its own lifetime test
    /// already rejects.
    pub fn overlay_presented_in(&self, mon_idx: usize, view: ViewId, win: WindowId) -> bool {
        // A View that no longer exists (removed, or a monitor gone on hotplug)
        // leaves nothing to be presented: the context is gone for good. Keyed on
        // `ViewId`, so a later View that inherits the old carousel *position*
        // does not silently adopt this deferral's context.
        let focused = self.monitors.get(mon_idx).and_then(|m| m.focused);
        self.monitors
            .get(mon_idx)
            .and_then(|m| m.workspaces.iter().find(|w| w.id == view))
            .is_some_and(|_ws| {
                self.clients.get(&win).is_some_and(|c| {
                    c.monitor == mon_idx
                        && c.workspace == view
                        && (c.is_fullscreen_overlay()
                            || ((c.is_maximized_v() || c.is_maximized_h()) && focused == Some(win)))
                })
            })
    }

    /// True iff `self.pending_focus` (if set) names an owner whose overlay is
    /// still presented on the deferral's (monitor, workspace) — the crate
    /// invariant E, verbatim: "that owner is still a presented overlay on the
    /// deferral's own `monitor`/`workspace`".
    ///
    /// The lifetime question is "has the overlay this deferral waits behind been
    /// torn down?", and only [`State::overlay_presented_in`] answers that;
    /// `pending_focus.monitor`/`workspace` are the *presentation context* the
    /// deferral was created under, not the owner's address, which is why an owner
    /// that is merely *hidden* — the user switched workspace, or is looking at
    /// another monitor — keeps the deferral alive while an owner that left the
    /// context entirely loses it.
    ///
    /// Single definition, used by `check_invariants` #8c and by
    /// `reconcile_pending_focus_after_transition`, so the checker and the
    /// resolver can never disagree about a deferral's lifetime.
    pub fn pending_focus_owner_presented(&self) -> bool {
        let pf = match self.pending_focus {
            Some(p) => p,
            None => return false,
        };
        self.overlay_presented_in(pf.monitor, pf.workspace, pf.owner)
    }

    /// Monitor index containing `(x, y)`, or `sel_mon` if outside all screens.
    pub fn mon_at(&self, x: i32, y: i32) -> usize {
        for (i, m) in self.monitors.iter().enumerate() {
            if m.screen.contains(x, y) {
                return i;
            }
        }
        self.sel_mon
    }

    /// Insert a client into `self.clients` (does not place it in a workspace).
    pub fn add_client(&mut self, c: Client) {
        let win = c.window;
        self.clients.insert(win, c);
    }

    /// Re-home every client on `mi`'s View `from` onto View `to`, keeping each
    /// window's tiled/floating distinction and its floating geometry intact.
    ///
    /// Returns the windows that moved. Used when a View is destroyed by a
    /// `n_tags` shrink (`reconcile_workspaces`) — which drops trailing Views and
    /// therefore drops the placements inside them, leaving the clients known but
    /// unplaced. Rewriting only `Client::workspace` would make a client name a
    /// View that never references it, which is the exact desync invariant #5
    /// exists to reject.
    ///
    /// A float stays a float and keeps `Client::geom` verbatim: a View change is a
    /// membership change, and floating state and geometry are client properties
    /// that must survive it.
    pub fn rehome_clients(&mut self, mi: usize, from: ViewId, to: ViewId) -> Vec<WindowId> {
        let Some(from_i) = self.monitors.get(mi).and_then(|m| m.view_index(from)) else {
            return Vec::new();
        };
        let Some(to_i) = self.monitors.get(mi).and_then(|m| m.view_index(to)) else {
            return Vec::new();
        };
        if from_i == to_i {
            return Vec::new();
        }
        // Snapshot first: the destination insert and the source removal both borrow
        // the monitor, so the clients have to be enumerated before either mutates.
        let moving: Vec<(WindowId, bool)> = self.monitors[mi].workspaces[from_i]
            .columns
            .iter()
            .flat_map(|c| c.windows.iter().copied())
            .map(|w| (w, false))
            .chain(
                self.monitors[mi].workspaces[from_i]
                    .floats
                    .iter()
                    .copied()
                    .map(|w| (w, true)),
            )
            .collect();
        let mut moved = Vec::with_capacity(moving.len());
        for (win, is_float) in moving {
            self.monitors[mi].workspaces[from_i].remove_window(win);
            if is_float {
                self.monitors[mi].workspaces[to_i].floats.push(win);
            } else {
                self.monitors[mi].workspaces[to_i].add_tiled(win, 1.0);
            }
            if let Some(c) = self.clients.get_mut(&win) {
                c.workspace = to;
            }
            moved.push(win);
        }
        // The source just lost columns; drop the ones that emptied so no View is
        // left holding an empty column (which would project a zero-width column).
        self.monitors[mi].workspaces[from_i].cleanup_empty_columns();
        moved
    }

    /// Remove the View at `pos` on monitor `mi`, re-homing its clients onto
    /// `fallback` (or onto whichever View `Carousel::detach` selects) first.
    ///
    /// This is the *safe* removal: it is the only path that may destroy a
    /// populated View, and it guarantees the surviving state is internally
    /// consistent — `current`/`origin` name existing Views and every client is
    /// still placed exactly once. `Monitor::remove_view_at` remains available for
    /// the empty case.
    ///
    /// Returns the removed View's id, or `None` when `pos` names no View.
    pub fn remove_view(&mut self, mi: usize, pos: usize) -> Option<ViewId> {
        let removed = self
            .monitors
            .get(mi)
            .and_then(|m| m.workspaces.get(pos))
            .map(|w| w.id)?;
        // The successor the carousel will land on: same position after removal if
        // there is one, else the new tail. Computed *before* the removal so the
        // re-home target is already valid when it runs.
        let fallback = self.monitors[mi]
            .workspaces
            .get(pos + 1)
            .or_else(|| {
                pos.checked_sub(1)
                    .and_then(|_| self.monitors[mi].workspaces.last())
            })
            .map(|w| w.id);
        if let Some(to) = fallback {
            if to != removed {
                self.rehome_clients(mi, removed, to);
            }
        }
        self.monitors[mi].remove_view_at(pos)
    }

    /// Remove `win` from `clients` and all placement/overlay/focus structures.
    /// Returns the removed client, if any.
    pub fn remove_client(&mut self, win: WindowId) -> Option<Client> {
        let c = self.clients.remove(&win)?;
        // Drop every transient reference to the window that just died, so the
        // ownership graph never names a client that is gone:
        //
        //   * a surviving child whose `transient_parent` was `win` is re-parented
        //     to `None` — it becomes a plain float instead of a popup owned by a
        //     ghost. Readers (`render::transient_of`, `decide_manage_focus`,
        //     `relink_pending_transients`) already treat an unknown parent as "no
        //     parent", so behaviour is unchanged; what changes is that the stale
        //     id can no longer be resurrected by X11 *XID reuse* — a brand-new,
        //     unrelated window that happens to get the recycled id would
        //     otherwise inherit these orphans as its popups (raised above its
        //     overlay, relinked onto its monitor/workspace).
        //   * `win` itself (and any child it just orphaned) is dropped from the
        //     deferred-transient queue; that queue is only drained on the next
        //     `manage()`, so without this a destroyed child stayed referenced
        //     there indefinitely.
        for other in self.clients.values_mut() {
            if other.transient_parent == Some(win) {
                other.transient_parent = None;
            }
        }
        let clients = &self.clients;
        self.pending_transients
            .retain(|w| clients.get(w).is_some_and(|c| c.transient_parent.is_some()));
        if let Some(pf) = self.pending_focus {
            if pf.window == win || pf.owner == win {
                self.pending_focus = None;
            }
        }
        // Drop the X focus mirror when — and only when — it names the window
        // that just left `clients`. The mirror holds a managed client or
        // `None` (every writer filters the server's answer through `clients`,
        // and invariant 10 rejects anything else), so the removal of `win` from
        // `clients` above is exactly what invalidates `Some(win)` and nothing
        // else: a mirror naming a different client is still a live window and
        // must keep being reported as the real X focus, while an unmanaged XID
        // — an override-redirect popup the WM never owned focus bookkeeping for
        // — cannot legitimately be stored here in the first place. Leaving the
        // stale id behind is not cosmetic either: X11 recycles window ids, so a
        // brand-new unrelated client that lands on the recycled id would be
        // reported as the X focus and dragged into `reconcile_focus`'s
        // focus-repair path.
        if self.x11_input_focus == Some(win) {
            self.x11_input_focus = None;
        }
        if self.monitors.is_empty() {
            return Some(c);
        }
        // Clear any stale `presented_maximize` references to this window across
        // *every* monitor/workspace, not just the one the client currently
        // points at. A window that was moved away (MoveWindowToMonitor /
        // MoveToWorkspace) may still be named as the maximize-overlay owner on a
        // former monitor/workspace, and a dangling entry breaks the
        // `presented_maximize` invariant as soon as the window is destroyed.
        //
        // The focus slots get the same sweep for the same reason. A focus slot is
        // a *logical* pointer and is not required to agree with `Client::monitor`
        // at all times, so a monitor other than the one the window died on can
        // still be naming it: `check_invariants` requires every `focus_stack`
        // entry to be a known client, and a monitor whose logical focus names a
        // destroyed window hands the next focus query an id that can be recycled
        // by X11 onto an unrelated client. A test fixture that wants a stale
        // logical focus can still install one directly.
        for mon in &mut self.monitors {
            for ws in &mut mon.workspaces {
                if ws.presented_maximize == Some(win) {
                    ws.presented_maximize = None;
                }
            }
            mon.focus_stack.retain(|&w| w != win);
            if mon.focused == Some(win) {
                mon.focused = mon.focus_stack.last().copied();
            }
        }
        // c.monitor may be stale after hotplug (fewer monitors than before).
        // Clamp to avoid panic index out-of-bounds.
        let mon_i = c.monitor.min(self.monitors.len().saturating_sub(1));
        let mon = &mut self.monitors[mon_i];
        // Located by the client's own `ViewId`. A stale `c.workspace` (a View
        // removed by a shrink) resolves to `None` and the tree is left alone
        // rather than indexed by a dead id.
        if let Some(ws_i) = mon.view_index(c.workspace) {
            mon.workspaces[ws_i].remove_window(win);
            // Keep the workspace focus pointer (column + row) in lock-step with
            // the logical focus (`mon.focused`). `remove_window` only shifts and
            // clamps the column index relative to the surviving tree; it does not
            // know which window is logically focused. Re-deriving the pointer from
            // `mon.focused` here is the single source of truth for "what is
            // focused": without it, dropping a column before the focused one left
            // `ws.focus.column_idx` on a different column, so the camera
            // (`ideal_scroll` reads `focus.column_idx`) centred the wrong column
            // and `best_focus`/`focused_win` returned a neighbour — focus would
            // depend on which window happened to be visible at close time.
            if let Some(fw) = mon.focused {
                if let Some((ci, ri)) = mon.workspaces[ws_i].index_of_window(fw) {
                    mon.workspaces[ws_i].focus.column_idx = ci;
                    mon.workspaces[ws_i].columns[ci].focused = ri;
                }
            }
        }
        Some(c)
    }

    /// Pure workspace rearrangement for `MoveDir` — no X11 calls. The caller
    /// follows up with arrange/focus. Returns `false` when there was nothing to
    /// do (float, empty workspace, boundary no-op).
    pub fn apply_move_dir(&mut self, dir: Dir) -> bool {
        if self.monitors.is_empty() {
            return false;
        }
        let mi = self.sel_mon.min(self.monitors.len().saturating_sub(1));
        let ws_i = match self.monitors.get(mi) {
            Some(m) => m.active_index(),
            None => return false,
        };
        let focused = match self.monitors[mi].focused {
            Some(w) => w,
            None => return false,
        };
        self.apply_move_dir_in(mi, ws_i, focused, dir)
    }

    /// Apply a move in `dir` to one specific window, wherever it lives.
    ///
    /// The targeted counterpart of [`Self::apply_move_dir`], and the reason it
    /// is not just a parameter on that one: the monitor, the workspace and the
    /// column a window sits in are three different things when it is not the
    /// focused one. The focused path resolves all three from `sel_mon` and
    /// `active_ws`; a window the caller named has to be looked up in the tree
    /// it is actually tiled in, or the move lands on a column that does not
    /// contain it.
    pub fn apply_move_dir_for(&mut self, win: WindowId, dir: Dir) -> bool {
        let Some(client) = self.clients.get(&win) else {
            return false;
        };
        if client.is_float() {
            return false;
        }
        let mi = client.monitor;
        // Resolved through the *client's own* `ViewId`, never through
        // `active_ws`: the focused slot is written on the monitor the user is
        // looking at and can name a window placed elsewhere, so addressing a
        // View by position would move the window against the wrong tree.
        let Some(ws_i) = self
            .monitors
            .get(mi)
            .and_then(|m| m.view_index(client.workspace))
        else {
            return false;
        };
        // A float is not in the column tree, so it has no column to move
        // between; `apply_move_dir_in` refuses it too, but checking here keeps
        // the reason in the one place that knows what the tree looks like.
        if client.is_float() {
            return false;
        }
        let tiled = self.monitors[mi].workspaces[ws_i]
            .columns
            .iter()
            .any(|c| c.windows.contains(&win));
        if !tiled {
            return false;
        }
        self.apply_move_dir_in(mi, ws_i, win, dir)
    }

    /// The body of a directional move, with the monitor, the workspace and the
    /// window all supplied by the caller.
    ///
    /// `mi`/`ws_i`/`target` are the resolved location of the window being
    /// moved: `sel_mon` + `active_ws` + the focused window for the keybinding
    /// path, and the client's own monitor/workspace for the targeted one.
    fn apply_move_dir_in(&mut self, mi: usize, ws_i: usize, target: WindowId, dir: Dir) -> bool {
        if self.monitors.is_empty() || mi >= self.monitors.len() {
            return false;
        }
        if self.clients.get(&target).is_some_and(Client::is_float) {
            return false;
        }

        // The column the window is in, found by search: for the focused path
        // that is the focus slot, for a targeted one it can be anywhere.
        let (ci, n_cols, col_len) = {
            let ws = &self.monitors[mi].workspaces[ws_i];
            let ci = ws
                .columns
                .iter()
                .position(|c| c.windows.contains(&target))
                .unwrap_or(ws.focus.column_idx);
            (
                ci,
                ws.columns.len(),
                ws.columns.get(ci).map_or(0, |c| c.windows.len()),
            )
        };
        // A window that is in no column (a float, or a nameable slot that was
        // never placed) must not be moved against whatever sits at `ci`.
        if ci >= n_cols
            || !self.monitors[mi].workspaces[ws_i]
                .columns
                .get(ci)
                .is_some_and(|c| c.windows.contains(&target))
        {
            return false;
        }

        // Horizontal `MoveDir` on a column has two distinct meanings: a
        // single-window column is *swapped* with its neighbour (the window stays
        // put, the ribbon order changes), while a multi-window column is *split*
        // — the target window is extracted into a new column beside it.
        match dir {
            Dir::Left | Dir::Right => {
                if col_len <= 1 {
                    let ws = &mut self.monitors[mi].workspaces[ws_i];
                    match dir {
                        Dir::Left if ci > 0 => {
                            ws.columns.swap(ci, ci - 1);
                            ws.focus.column_idx = ci - 1;
                        }
                        Dir::Right if ci + 1 < n_cols => {
                            ws.columns.swap(ci, ci + 1);
                            ws.focus.column_idx = ci + 1;
                        }
                        _ => return false,
                    }
                } else {
                    let ws = &mut self.monitors[mi].workspaces[ws_i];
                    // No `Cfg` is reachable from here, so the split is fixed at an
                    // even half/half; the caller can re-tune with grow/shrink.
                    let ratio = 0.5;
                    let src_w = ws.columns[ci].weight;
                    ws.remove_window(target); // column keeps `src_w` (still non-empty)
                    let index_in_ws = if dir == Dir::Left { ci } else { ci + 1 };
                    let insert_pos = index_in_ws.min(ws.columns.len());
                    // Spring-split the source column: it keeps `ratio` of its
                    // weight, the extracted window takes the rest. Both halves
                    // are re-clamped into the documented band, because a split is
                    // a *derived* write like any other and the band binds every
                    // stored column — halving a column already at the 0.05
                    // minimum would otherwise store 0.025 on both halves, and
                    // the `check_invariants` that runs after the next command
                    // would abort a debug build. The clamp belongs here rather
                    // than in `repair_degenerate_column_widths`, whose repair is deliberately a
                    // no-op on a healthy weight: 0.025 is a healthy positive
                    // number as far as it is concerned, so it would pass through
                    // untouched. A chain of splits can only ever push a column
                    // down to the floor, never below it.
                    ws.columns[insert_pos.min(ci)].weight = band_weight(src_w * ratio);
                    let mut new_col = Column::new(band_weight(src_w * (1.0 - ratio)));
                    new_col.windows.push(target);
                    new_col.focused = 0;
                    ws.columns.insert(insert_pos, new_col);
                    ws.focus.column_idx = insert_pos;
                    ws.repair_degenerate_column_widths();
                }
            }
            Dir::Up | Dir::Down => {
                let ws = &mut self.monitors[mi].workspaces[ws_i];
                if let Some(col) = ws.columns.get_mut(ci) {
                    let n = col.windows.len();
                    if n < 2 {
                        return false;
                    }
                    // Start from where the *named* window is, not from the
                    // column's focus slot: for a targeted move those can differ,
                    // and rotating from the wrong one moves a different window.
                    let ri = col.windows.iter().position(|w| *w == target).unwrap_or(0);
                    let new_ri = if dir == Dir::Up {
                        (ri + n - 1) % n
                    } else {
                        (ri + 1) % n
                    };
                    col.windows.swap(ri, new_ri);
                    col.focused = new_ri;
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    /// Check the structural invariants of the whole `State`: every window lives
    /// in exactly one place, indices are in range, focus is valid, cameras carry
    /// no NaN, column weights are in bounds, … Returns `Ok(())` when clean, or
    /// `Err(violations)` listing *every* broken invariant (never just the first).
    ///
    /// Single source of truth shared by:
    ///   * `State::assert_invariants`, which `Engine::execute` /
    ///     `execute_batch` call in debug builds only, and
    ///   * the fixed-seed chaos harness
    ///     (`property_invariants_hold_under_chaos`), which checks after every
    ///     step in every profile.
    ///
    /// Deliberately cheap and side-effect free — no X11, no cloning of the client
    /// map — so running it on every transition is affordable. The numbered
    /// comments below label each check; the gaps are deliberate so that existing
    /// cross-references to a number keep pointing at the same check.
    pub fn check_invariants(&self) -> Result<(), Vec<String>> {
        let mut v = Vec::new();

        // 1. Carousel pointers are valid, and `ViewId`s are unique per monitor.
        //
        //    `current`/`origin` must name an existing View whenever any View
        //    exists — that is what makes `return_to_origin()` total and stops a
        //    removed View's id from silently resolving to nothing. The empty state
        //    is the one legal `None` pair.
        for (mi, mon) in self.monitors.iter().enumerate() {
            let n = mon.workspaces.len();
            match (mon.carousel.current(), mon.carousel.origin()) {
                (None, None) if n == 0 => {}
                (None, None) => v.push(format!(
                    "monitor {mi}: carousel has no current/origin View but {n} exist"
                )),
                (c, o) => {
                    if let Some(c) = c.filter(|id| mon.view_index(*id).is_none()) {
                        v.push(format!(
                            "monitor {mi}: carousel current {c} names no existing View"
                        ));
                    }
                    if let Some(o) = o.filter(|id| mon.view_index(*id).is_none()) {
                        v.push(format!(
                            "monitor {mi}: carousel origin {o} names no existing View"
                        ));
                    }
                }
            }
            // 1b. View identity is unique within the monitor. Two Views sharing an
            //     id would make `Client::workspace` ambiguous, so this is what
            //     keeps "one client, one View" decidable.
            let mut ids = std::collections::HashSet::new();
            for ws in &mon.workspaces {
                if !ids.insert(ws.id) {
                    v.push(format!("monitor {mi}: duplicate View id {}", ws.id));
                }
            }
            // 2. Cameras carry no NaN / infinity: a poisoned camera would write
            //    a NaN rect straight into a ConfigureWindow.
            if !mon
                .workspaces
                .iter()
                .all(|ws| ws.camera.position.is_finite())
            {
                v.push(format!("monitor {mi}: camera has NaN/inf position"));
            }
            for (ws_i, ws) in mon.workspaces.iter().enumerate() {
                // 3. Focus column/row pointers in range.
                if !ws.columns.is_empty() && ws.focus.column_idx >= ws.columns.len() {
                    v.push(format!(
                        "monitor {mi} ws {ws_i}: focus.column_idx {} >= {} columns",
                        ws.focus.column_idx,
                        ws.columns.len()
                    ));
                }
                for (ci, col) in ws.columns.iter().enumerate() {
                    if !col.windows.is_empty() && col.focused >= col.windows.len() {
                        v.push(format!(
                            "monitor {mi} ws {ws_i} : column {ci}: focused {} >= {} windows",
                            col.focused,
                            col.windows.len()
                        ));
                    }
                }
            }
        }

        // 4. Every window referenced in a tiling/float lives in `clients`, and
        //    no window is referenced more than once across the whole tree.
        let mut seen: std::collections::HashMap<WindowId, (usize, usize)> =
            std::collections::HashMap::new();
        for (mi, mon) in self.monitors.iter().enumerate() {
            for (ws_i, ws) in mon.workspaces.iter().enumerate() {
                for (place, win) in ws
                    .columns
                    .iter()
                    .flat_map(|c| c.windows.iter().copied())
                    .map(|w| ("column", w))
                    .chain(ws.floats.iter().copied().map(|w| ("float", w)))
                {
                    if !self.clients.contains_key(&win) {
                        v.push(format!(
                            "monitor {mi} ws {ws_i}: {place} window {win} not in clients"
                        ));
                        continue;
                    }
                    if let Some(prev) = seen.insert(win, (mi, ws_i)) {
                        v.push(format!(
                            "window {win} referenced twice: at ({}, {}) and ({}, {})",
                            prev.0, prev.1, mi, ws_i
                        ));
                    }
                }
            }
        }

        // 5. Every client *placed in the tree* must be stored at the
        //    (monitor, workspace) its fields claim. A window whose
        //    `monitor`/`workspace` disagree with where it is tiled is a desync
        //    between the logical model and the placement tree. (Orphan clients
        //    that are not yet placed — legitimate in test scaffolding and
        //    during manage — are intentionally NOT required to be in the tree.)
        for (&win, c) in &self.clients {
            if c.monitor >= self.monitors.len() {
                v.push(format!(
                    "client {win}: monitor {} out of range ({})",
                    c.monitor,
                    self.monitors.len()
                ));
                continue;
            }
            let mon = &self.monitors[c.monitor];
            // Membership is by `ViewId`, so the check is "does this View exist on
            // this monitor", not "is the index in range" — a removed View's id is
            // detectable precisely because ids are never reused.
            let Some(ws_i) = mon.view_index(c.workspace) else {
                v.push(format!(
                    "client {win}: view {} does not exist on monitor {} ({} views)",
                    c.workspace,
                    c.monitor,
                    mon.workspaces.len()
                ));
                continue;
            };
            if let Some((pm, pw)) = seen.get(&win).copied() {
                if (pm, pw) != (c.monitor, ws_i) {
                    v.push(format!(
                        "client {win}: stored at ({}, {}) but tiled at ({}, {})",
                        c.monitor, c.workspace, pm, pw
                    ));
                }
            }
            // NOTE: geometry positivity and "the focused window must be on its
            // active workspace" are deliberately NOT asserted here — they hold
            // only *after* an arrange/placement pass, and valid intermediate
            // states (and unit-test fixtures) legitimately carry a default rect
            // or a transient logical focus. Those are runtime concerns, not
            // structural invariants.
        }

        // 8. Focus stack references only real clients.
        for (mi, mon) in self.monitors.iter().enumerate() {
            for &w in &mon.focus_stack {
                if !self.clients.contains_key(&w) {
                    v.push(format!(
                        "monitor {mi}: focus_stack references unknown window {w}"
                    ));
                }
            }
            // 8b. focus_stack has no duplicates.
            let mut seen_f = std::collections::HashSet::new();
            let mut dup = false;
            for &w in &mon.focus_stack {
                if !seen_f.insert(w) {
                    dup = true;
                }
            }
            if dup {
                v.push(format!("monitor {mi}: focus_stack has duplicate entries"));
            }
            // 8c. The global `pending_focus` slot names a live client and its owner
            // is still a presented overlay on the SAME monitor/workspace the
            // deferral was created for. The overlay need not be on the *active*
            // workspace — switching workspaces only hides it, it does not dismiss
            // it, so the deferral legitimately survives a workspace switch and is
            // only consumed or dropped when the overlay is torn down. Requiring
            // the owner to still be presented is what stops a deferred window
            // from being orphaned. The lifetime test itself is
            // `State::pending_focus_owner_presented`, shared with
            // `reconcile_pending_focus_after_transition`.
            if let Some(pf) = self.pending_focus {
                if !self.clients.contains_key(&pf.window) {
                    v.push(format!(
                        "pending_focus window {} is not a known client",
                        pf.window
                    ));
                } else if !self.clients.contains_key(&pf.owner) {
                    v.push(format!(
                        "pending_focus owner {} is not a known client",
                        pf.owner
                    ));
                } else if !self.pending_focus_owner_presented() {
                    v.push(format!(
                        "pending_focus owner {} is not a presented overlay on monitor {} workspace {}",
                        pf.owner, pf.monitor, pf.workspace
                    ));
                }
            }
            // 9b. overlay owner (maximize branch) matches presented_maximize.
            if let Some(w) = self.presented_overlay_owner(mi) {
                if self.clients.get(&w).is_some_and(Client::is_maximized)
                    && mon.ws().presented_maximize != Some(w)
                {
                    v.push(format!(
                        "monitor {mi}: overlay owner / presented_maximize mismatch"
                    ));
                }
            }
            // NOTE: the logically-focused window is NOT required to be in
            // `focus_stack` here — unit-test fixtures and transient focus
            // retargets legitimately set `mon.focused` before/without updating
            // the stack, and the production focus path keeps them in sync. The
            // dangling-reference check above (stack must name real clients) is
            // the part that catches real corruption.
            // 9. `presented_maximize`, if set, names a real maximized client on the
            //    active workspace. "Maximized" here means *either* axis, matching
            //    the field's own contract: `sync_presented_maximize`,
            //    `presented_overlay_owner_in` and `pending_focus_owner_presented`
            //    all derive the owner with `is_maximized_v() || is_maximized_h()`.
            //    A per-axis maximize is a legal EWMH state — `_NET_WM_STATE`
            //    sets `MAXIMIZED_VERT` and `MAXIMIZED_HORZ` independently and the
            //    X11 sink deliberately does not promote one to the other — so
            //    checking both axes here rejected states the rest of the model
            //    produces on purpose.
            let active = mon.carousel.current();
            let pm = mon.ws().presented_maximize;
            if let Some(w) = pm {
                match self.clients.get(&w) {
                    None => v.push(format!(
                        "monitor {mi}: presented_maximize {w} not in clients"
                    )),
                    Some(c) if !(c.is_maximized_v() || c.is_maximized_h()) => v.push(format!(
                        "monitor {mi}: presented_maximize {w} is not maximized"
                    )),
                    Some(c) if Some(c.workspace) != active => v.push(format!(
                        "monitor {mi}: presented_maximize {w} on wrong view"
                    )),
                    _ => {}
                }
            }
        }

        // 10. X input focus mirrors a real client.
        if let Some(w) = self.x11_input_focus {
            if !self.clients.contains_key(&w) {
                v.push(format!("x11_input_focus {w} is not a known client"));
            }
        }

        // 11. Column weight bounds. The upper bound is 1.0, not 0.95: `GrowColumn`
        //     must be able to fill the whole workarea, and any ceiling below 1.0
        //     would make a full-width second column impossible. The 1e-6 slack
        //     absorbs float drift from the weight arithmetic.
        let in_band = (MIN_COLUMN_WEIGHT - 1e-6)..=(MAX_COLUMN_WEIGHT + 1e-6);
        for (mi, mon) in self.monitors.iter().enumerate() {
            for (ws_i, ws) in mon.workspaces.iter().enumerate() {
                for (ci, col) in ws.columns.iter().enumerate() {
                    if !in_band.contains(&col.weight) {
                        v.push(format!(
                            "monitor {mi} ws {ws_i} col {ci}: weight {} fuera de [0.05, 1.0]",
                            col.weight
                        ));
                    }
                    if !col.weight.is_finite() {
                        v.push(format!("monitor {mi} ws {ws_i} col {ci}: weight no finito"));
                    }
                }
            }
        }

        // 12. Float geometry is deliberately NOT a structural invariant here: it is
        //     validated by the clamp inside `arrange`
        //     (`render::clamp_is_idempotent`), and fixtures legitimately hold
        //     temporary 0x0 or oversize rects before the first arrange pass.

        if v.is_empty() {
            Ok(())
        } else {
            Err(v)
        }
    }

    /// `#[cfg(debug_assertions)]` only — panic on the first broken invariant.
    /// Called by `Engine::execute` / `execute_batch` so a bad transition blows up
    /// immediately in debug builds instead of corrupting the model silently.
    #[cfg(debug_assertions)]
    pub fn assert_invariants(&self) {
        if let Err(violations) = self.check_invariants() {
            panic!(
                "State invariant violation:\n  - {}",
                violations.join("\n  - ")
            );
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}
