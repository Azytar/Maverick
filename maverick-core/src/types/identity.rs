/// Backend-agnostic window identifier used throughout the core domain model.
///
/// A plain `u32`, not an alias for x11rb's `Window`: the core must not name
/// any X11 protocol type. The X11 backend's `Window` is itself a u32 XID and
/// converts losslessly at the backend's edges (`as Window` / `as WindowId`);
/// another backend would map its own surface handles onto the same id space
/// instead. The frontier is strict — the core speaks `WindowId`, the backend
/// converts.
///
/// # Invariant
///
/// Ids are stable for the lifetime of a managed window: the backend must not
/// reuse an id after unmanaging, which X11 guarantees anyway because XIDs are
/// never recycled within a session. That is what lets `State::clients` use
/// the id as a key and lets focus stacks and deferred-focus slots reference
/// windows by id without stale-reference risk.
pub type WindowId = u32;

/// Stable logical identity of a **View**.
///
/// # Contract
///
/// A `ViewId` names a View and nothing else. It is deliberately *not*:
///
/// - a navigator position — View 7 may sit at position 0, 3 or 7, and moving it
///   does not change its id;
/// - an X11 window id — a View owns no window and creates none, so a `ViewId`
///   never reaches the wire as an XID and no XID is ever a `ViewId`;
/// - a layout tag — it survives `LayoutKind` changes untouched.
///
/// # Invariants
///
/// - **Monotonic and never reused.** `ViewNavigator::mint` hands out strictly
///   increasing values for the lifetime of a monitor and never repeats one, so a
///   deleted View's id can never name a later View. This is why membership can
///   be keyed by id: a stale `Client::workspace` is *detectable* instead of
///   silently re-pointing at whichever View inherited the old position.
/// - **Per-monitor scope.** Each monitor owns a `ViewNavigator` and therefore its
///   own id space, exactly as each monitor owns its own `Vec<Workspace>`. The
///   composite `(monitor, ViewId)` is a client's placement coordinate, the direct
///   analogue of the positional `(monitor, workspace index)` pair it replaces.
/// - **Callers mint through the navigator only.** [`ViewId::new`] exists so tests
///   and the bootstrap paths can state an id; nothing else may invent one, or
///   monotonicity (and therefore membership safety) stops holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(pub(super) u32);

impl ViewId {
    /// Wrap a raw id. Only for tests and bootstrap; see [`Self`].
    pub const fn new(raw: u32) -> Self {
        ViewId(raw)
    }
    /// The raw value. Only for diagnostics, tests and the config/IPC boundary.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for ViewId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "view#{}", self.0)
    }
}
