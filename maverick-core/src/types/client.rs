use super::*;

/// Bit-packed flags attached to every `Client`, controlling its layout and
/// presentation behaviour. Each bit is an independent policy, set/cleared by
/// the WM, window rules, and commands (`ToggleFloat`, `ToggleFullscreen`, …).
/// The meaning of every bit is documented on its constant below.
///
/// # Invariants
///
/// - Bits 0-2 and 5-8 are in use; bits 3-4 and bits >= 9 are reserved. The
///   gaps are deliberate: a reserved bit keeps every remaining constant on
///   the value its protocol names, so `_NET_WM_STATE` and ICCCM correspondence
///   is not disturbed by a removal. Bit 3 held the `WM_HINTS` input hint,
///   which is not a presentation policy but the client's own declaration
///   (`Client::wants_input`, the single authority for focus eligibility) and
///   so is not a flag; it joins bit 4 as reserved rather than shifting the
///   constants above it.
/// - `MAXIMIZED` is the union `MAXIMIZED_V | MAXIMIZED_H`, and `has()` tests
///   bit *overlap*, so `has(MAXIMIZED)` is already true when a single axis is
///   set. Callers must test both axes (`is_maximized_v() && is_maximized_h()`).
/// - A sticky window is treated as floating: it is excluded from the column
///   layout and shown on every workspace of its monitor.
#[derive(Debug, Clone, Copy, Default)]
pub struct WinFlags(pub(super) u16);
impl WinFlags {
    /// Window participates in `Workspace::floats` (`Client::geom` is authoritative).
    pub const FLOAT: u16 = 1 << 0;
    /// Window has requested fullscreen; how that request is *presented* is
    /// governed by `Client::fullscreen_policy`.
    pub const FULLSCREEN: u16 = 1 << 1;
    /// Urgent hint — visual border indicator that attention is needed.
    pub const URGENT: u16 = 1 << 2;
    /// Maximized *vertically* — `_NET_WM_STATE_MAXIMIZED_VERT`. The window's
    /// height (and y) come from the workarea; its width and x stay whatever the
    /// layout gave it. Kept as an axis of its own because EWMH treats the two as
    /// independent states and clients do request only one of them.
    pub const MAXIMIZED_V: u16 = 1 << 5;
    /// Maximized *horizontally* — `_NET_WM_STATE_MAXIMIZED_HORZ`.
    pub const MAXIMIZED_H: u16 = 1 << 8;
    /// Both axes at once — the "maximize" a user means when pressing Mod4+M.
    pub const MAXIMIZED: u16 = Self::MAXIMIZED_V | Self::MAXIMIZED_H;
    /// Sticky: a float that stays visible on every workspace of its monitor
    /// (never hidden by `hide_offscreen`). Set via a window rule.
    pub const STICKY: u16 = 1 << 6;
    /// Remembers that a window was floating before it entered fullscreen, so
    /// leaving fullscreen can return it to its float (and `saved_geom`) instead
    /// of dropping it back as a tiled column. Set by `ToggleFullscreen`.
    pub const FS_WAS_FLOAT: u16 = 1 << 7;
    /// Set bit(s) `f`.
    #[inline]
    pub fn set(&mut self, f: u16) {
        self.0 |= f;
    }
    /// Clear bit(s) `f`.
    #[inline]
    pub fn clear(&mut self, f: u16) {
        self.0 &= !f;
    }
    /// Toggle bit(s) `f`.
    #[inline]
    pub fn toggle(&mut self, f: u16) {
        self.0 ^= f;
    }
    /// True when any bit in `f` is set (bit-overlap test, not exact equality).
    #[inline]
    pub fn has(&self, f: u16) -> bool {
        self.0 & f != 0
    }
}

/// ICCCM `WM_NORMAL_HINTS` size constraints for one window.
///
/// Fields are the raw hints as reported by the client; `valid` says whether any
/// hint was actually set. The layout clamps tiled geometry against them.
#[derive(Debug, Clone, Copy, Default)]
pub struct SizeHints {
    /// Base width for increment calculations.
    pub base_w: i32,
    /// Base height for increment calculations.
    pub base_h: i32,
    /// Width increment.
    pub inc_w: i32,
    /// Height increment.
    pub inc_h: i32,
    /// Maximum width (0 = unconstrained).
    pub max_w: i32,
    /// Maximum height (0 = unconstrained).
    pub max_h: i32,
    /// Minimum width.
    pub min_w: i32,
    /// Minimum height.
    pub min_h: i32,
    /// Minimum aspect ratio (`w/h`).
    pub min_aspect: f32,
    /// Maximum aspect ratio (`w/h`).
    pub max_aspect: f32,
    /// Raw `XSizeHints.flags` word. Not a constraint: it says which fields are
    /// *defined* and which authority the client claims over its own geometry
    /// ([`SizeHints::claims_position`]). Kept raw so the parser stays a pure
    /// transcription of the wire format (ICCCM 4.1.2.3).
    pub flags: u32,
    /// True when at least one hint field is meaningful.
    pub valid: bool,
}

impl SizeHints {
    // `XSizeHints.flags` bits (ICCCM 4.1.2.3 / `X11/Xutil.h`). They are the wire
    // contract of `WM_NORMAL_HINTS`; the parser and every reader below share
    // these constants so a bit test can never drift from the word it indexes.
    /// The *user* asked for this position.
    pub const U_S_POSITION: u32 = 1 << 0;
    /// The *user* asked for this size.
    pub const U_S_SIZE: u32 = 1 << 1;
    /// The *program* asked for this position.
    pub const P_POSITION: u32 = 1 << 2;
    /// The *program* asked for this size.
    pub const P_SIZE: u32 = 1 << 3;
    /// `min_w`/`min_h` are defined.
    pub const P_MIN_SIZE: u32 = 1 << 4;
    /// `max_w`/`max_h` are defined.
    pub const P_MAX_SIZE: u32 = 1 << 5;
    /// `inc_w`/`inc_h` are defined.
    pub const P_RESIZE_INC: u32 = 1 << 6;
    /// `min_aspect`/`max_aspect` are defined.
    pub const P_ASPECT: u32 = 1 << 7;
    /// `base_w`/`base_h` are defined.
    pub const P_BASE_SIZE: u32 = 1 << 8;
    /// The gravity word (index 17) is defined. Not modelled: the WM always
    /// places windows with a `NorthWest` gravity.
    pub const P_WIN_GRAVITY: u32 = 1 << 9;

    /// True when the client claims authority over its own *position*
    /// (`USPosition`/`PPosition`). ICCCM 4.1.2.3: the window manager should
    /// place such a window where the client asked instead of inventing a
    /// position — re-centering it is a visible teleport on map.
    #[inline]
    pub fn claims_position(&self) -> bool {
        self.valid && self.flags & (Self::U_S_POSITION | Self::P_POSITION) != 0
    }
}

/// What Maverick does with a window's fullscreen requests.
///
/// Fullscreen *state* ("is it fullscreen right now?") is `WinFlags::FULLSCREEN`;
/// policy is the separate question of what the WM does when a window asks, and
/// it is set once from a window rule and never toggled at runtime. Keeping the
/// two apart is what lets a browser's client-side F11 be refused while the
/// user's own `Mod4+F` still works on the very same window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FullscreenPolicy {
    /// Fullscreen behaves like everywhere else: the window becomes a
    /// screen-wide column of the scrolling ribbon — an ordinary ribbon tile, not
    /// an overlay.
    #[default]
    Normal,
    /// Refuse fullscreen requests that come *from the client* (an EWMH
    /// `_NET_WM_STATE_FULLSCREEN` client message — which is what a browser's
    /// F11 sends). The user's own `Mod4+F` still works and still produces a
    /// normal tiled fullscreen: this rejects the app's opinion, not the user's.
    ///
    /// This is the runtime counterpart of `Rule::ignore_initial_state`, which
    /// only ever fires once, at map time.
    Deny,
    /// Real, exclusive fullscreen: the window leaves the ribbon entirely and is
    /// presented as an overlay covering `mon.screen` in *any* layout, with
    /// `_NET_WM_BYPASS_COMPOSITOR` asking the compositor to step aside. This is
    /// the mode for games and video players that own their own vsync — Maverick
    /// does not touch their frame pacing, it just gets out of the way.
    True,
}

/// The presentation mode a window was in immediately before it entered
/// fullscreen. Decides what "leave fullscreen" must restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    /// A free-floating window laid out from `client.geom`.
    Float,
    /// A tiled column of the ribbon.
    Tiled,
    /// A maximized (workarea-filling) overlay window.
    Maximized,
}

/// Exact pre-fullscreen state, captured once on enter and applied verbatim on
/// leave.
///
/// A single `Client::saved_geom` cannot serve this role: both the maximize and
/// the fullscreen path write it, so maximizing a window *while* it is
/// fullscreen clobbers the saved pre-fullscreen rect. Capturing the mode
/// together with the rect keeps the two stores independent and lets the
/// transition be restored instead of reconstructed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FullscreenSnapshot {
    /// Mode immediately before entering fullscreen.
    pub prior: WindowMode,
    /// Geometry immediately before entering fullscreen.
    pub rect: Rect,
    /// Fullscreen policy immediately before entering fullscreen. Entering via
    /// `ToggleFullscreen` promotes to `True` (exclusive overlay, per the
    /// Column-only design); leaving restores this so a `Deny`/`True` rule is
    /// never clobbered by one toggle cycle.
    pub policy: FullscreenPolicy,
}

/// One managed window. Holds WM-authoritative geometry, flags, and placement.
///
/// # Ownership
///
/// - `geom` is WM-authoritative for floating windows and is the projected
///   result of `arrange_columns` for tiled windows; `saved_geom` is the
///   pre-float/pre-fullscreen persistence store. `monitor`/`workspace` must
///   agree with the workspace the window is placed in (validated by
///   `State::check_invariants`).
/// - The backend owns X11 window creation/mapping and mirrors `WM_NAME`,
///   `WM_CLASS`, `WM_TRANSIENT_FOR`, `_NET_WM_WINDOW_TYPE`, and size hints into
///   these fields; the core never touches X11 directly.
///
/// # Invariants
///
/// - `geom.w >= 1 && geom.h >= 1` after arrangement.
/// - `monitor < State::monitors.len()`, `workspace < Monitor::workspaces.len()`.
#[derive(Debug, Clone)]
pub struct Client {
    /// Backend-agnostic window identifier.
    pub window: WindowId,
    /// `WM_NAME` / `_NET_WM_NAME`.
    pub name: String,
    /// `WM_CLASS` class.
    pub class: String,
    /// `WM_CLASS` instance.
    pub instance: String,
    /// WM-authoritative geometry (floats: client/rule-defined; tiled: projected by layout).
    pub geom: Rect,
    /// Saved geometry for restore after float/fullscreen/maximize transitions.
    pub saved_geom: Rect,
    /// Current border width in px.
    pub border_w: u32,
    /// Previous border width (restored after fullscreen/maximize).
    pub old_border_w: u32,
    /// Window opacity as 0.0-1.0, from the best matching rule. Written to the
    /// X11 property `_NET_WM_WINDOW_OPACITY` at manage/rearrange time. `None`
    /// means "use the global default" (fully opaque).
    pub opacity: Option<f32>,
    /// Bit-packed window flags (`FLOAT`, `FULLSCREEN`, `STICKY`, …).
    pub flags: WinFlags,
    /// ICCCM size hints.
    pub hints: SizeHints,
    /// Index of the monitor this window lives on.
    pub monitor: usize,
    /// The **View** this window belongs to, by stable logical identity.
    ///
    /// This is the authoritative membership field: `(monitor, workspace)` is the
    /// composite placement coordinate, and it must agree with the View that
    /// actually references `window` in its `columns`/`floats` (checked by
    /// `State::check_invariants`).
    ///
    /// It is a [`ViewId`], not a navigator position, so removing a View cannot
    /// silently re-point a client at whichever View inherited its slot. It is
    /// orthogonal to `flags`' `FLOAT` bit and to `geom`: floating and geometry are
    /// client properties that a View change must preserve, not touch.
    pub workspace: ViewId,
    /// The window this one is transient for (`WM_TRANSIENT_FOR`), when it was a
    /// known client at manage time. Used by the renderer to keep popups/dialogs
    /// of a fullscreen or maximized window above the presentation overlay.
    pub transient_parent: Option<WindowId>,
    /// `_NET_WM_WINDOW_TYPE` values this window declared, as lowercase atom
    /// names (`"dialog"`, `"utility"`, `"toolbar"`, …). Used by window rules.
    pub window_types: Vec<String>,
    /// Observability-only mirror of the last *desired* rect this client was
    /// arranged to. Written by the render reconcile path; NEVER read for
    /// layout, focus, or overlay decisions.
    pub last_desired: Option<Rect>,
    /// Observability-only mirror of the last *real* geometry the client reported
    /// back via `ConfigureNotify` (X11 Real). Written by the events convergence
    /// path; NEVER read for layout, focus, or overlay decisions.
    pub last_reported: Option<Rect>,
    /// True when the client wants input focus — the ICCCM `WM_HINTS` `input`
    /// field (ICCCM 4.1.2.4), re-read on every rewrite of that property.
    ///
    /// This is the single authority on the input hint: a cached mirror of
    /// it cannot be kept honest, because ICCCM 4.1.2 requires the WM to
    /// "retain no memory of the old value" of a client property, while a
    /// flag word can only be OR-ed in and never taken back out.
    ///
    /// `false` is the client's request that the WM not set the X input focus
    /// on its top-level window — the *No Input* and *Globally Active* models
    /// of ICCCM 4.1.7. A Globally Active client may receive WM_TAKE_FOCUS and
    /// become the logical selection while taking X focus itself. A No Input
    /// client without that protocol is ineligible for a focus offer.
    /// ICCCM constrains the *X input focus* and leaves "the method by which
    /// the user commands the window manager to set the focus to a window"
    /// to the window manager. Where a window is
    /// already the focus target when it makes the request — a client that
    /// rewrites the property under the focus it holds — the reconcile path
    /// applies the other half of the rule and points the X input focus at
    /// `PointerRoot`, offering `WM_TAKE_FOCUS` when supported.
    ///
    /// `true` is also the documented WM default for a client that sends no
    /// `WM_HINTS` at all, or sends one with `InputHint` clear (ICCCM 4.1.2.4:
    /// "Window managers are free to assume convenient values for all fields
    /// of the `WM_HINTS` property if a window is mapped without one"), so it
    /// is a statement about what the WM will do, not proof the client asked.
    pub wants_input: bool,
    /// True when the WM has hidden the window (offscreen/minimized).
    pub wm_hidden: bool,
    /// Forces the next `apply_geom` to re-emit its `ConfigureWindow` even when
    /// the computed rect equals `geom`.
    ///
    /// `apply_geom` skips windows whose geometry did not change, which is what
    /// keeps `arrange` cheap. But a *state* transition (entering or leaving
    /// fullscreen/maximized) can produce the very same rect while the window
    /// still has to be reconfigured — the border width changed, or the client
    /// resized itself behind our back. This flag states that requirement without
    /// having to lie about `geom`; `apply_geom` clears it.
    pub geometry_dirty: bool,
    /// Fullscreen transition snapshot: the exact mode and rect the window had
    /// *before* it entered fullscreen, captured by
    /// `apply_fullscreen_topology` and applied verbatim when it leaves. Kept
    /// apart from the shared `saved_geom` so a maximize cannot overwrite it
    /// (see `FullscreenSnapshot`). `None` when the window is not in a
    /// fullscreen transition.
    pub fs_snapshot: Option<FullscreenSnapshot>,
    /// What to do when this window asks for fullscreen. Comes from a window
    /// rule (`deny_fullscreen` / `true_fullscreen`) and never changes at
    /// runtime — it is policy, not state, so it deliberately lives here rather
    /// than as another `WinFlags` bit.
    pub fullscreen_policy: FullscreenPolicy,
    /// Client process id from `_NET_WM_PID`, captured at manage time. `None`
    /// when the client never set it (not all toolkit setups do). Never used for
    /// any WM decision — it is the window → process link that lets external
    /// tools tie a window to `/proc/<pid>`, so it is read-only observability
    /// like `last_desired`/`last_reported`.
    pub pid: Option<u32>,
    /// True while the float's geometry was last claimed by the *client* (a
    /// `ConfigureRequest` this WM adopted verbatim).
    ///
    /// This is the seal that closes the two-authorities loop: the WM adopted
    /// the client's rect bit-for-bit (the only answer that terminates the
    /// conversation), so the next `arrange` must project that same rect back
    /// instead of re-normalizing it (snap to hints + workarea clamp), which
    /// would rewrite it and restart the fight — the client re-requests, the WM
    /// re-writes, and the window "jumps around by itself". While the seal is
    /// set, the float projection is the adopted rect with only protocol-level
    /// sanity applied (`adopt_client_float_geometry`).
    ///
    /// The seal is CLEARED whenever the WM itself decides the geometry again
    /// (drag/resize, placement rules, `ToggleFloat`, a workarea or monitor
    /// change — everywhere `normalize_float_geom` runs, see
    /// `layout::settle_float_in_workarea`): the WM re-asserts a rect *it*
    /// invented, which by construction is already the fixed point of the
    /// client's own hint grid, so no bounce can come from reclaiming it.
    pub float_client_authority: bool,
    /// Preferred share of its column's surplus vertical space, relative to the
    /// other rows in the same column. Only the ratio matters; weights need not
    /// sum to one. Kept on the client so a temporary float/fullscreen/maximize
    /// transition does not lose it when the window returns to the tiled stack.
    ///
    /// Always finite and positive: [`Client::set_row_weight`] repairs invalid
    /// input, and the layout treats a poisoned value as `1.0`.
    pub row_weight: f32,
}

impl Client {
    /// Create a client for `win` placed on `(mon, view)` with default
    /// geometry/flags.
    pub fn new(win: WindowId, mon: usize, view: ViewId) -> Self {
        Self {
            window: win,
            name: String::new(),
            class: String::new(),
            instance: String::new(),
            geom: Rect::default(),
            saved_geom: Rect::default(),
            border_w: 2,
            old_border_w: 2,
            opacity: None,
            flags: WinFlags::default(),
            hints: SizeHints::default(),
            monitor: mon,
            workspace: view,
            transient_parent: None,
            window_types: Vec::new(),
            last_desired: None,
            last_reported: None,
            wants_input: true,
            wm_hidden: false,
            geometry_dirty: false,
            fs_snapshot: None,
            fullscreen_policy: FullscreenPolicy::Normal,
            pid: None,
            float_client_authority: false,
            row_weight: 1.0,
        }
    }

    /// Smallest row weight the layout accepts. Zero or negative would drop a
    /// row out of the weighted share entirely, so it is repaired instead.
    pub const MIN_ROW_WEIGHT: f32 = 0.05;
    /// Largest row weight. A practical bound, not a protocol limit: it keeps a
    /// single row from starving its siblings and makes "resize saturated" a
    /// state the no-op contract can observe.
    pub const MAX_ROW_WEIGHT: f32 = 16.0;

    /// Set the preferred vertical share, repairing non-finite or non-positive
    /// input and clamping to `[MIN_ROW_WEIGHT, MAX_ROW_WEIGHT]`.
    pub fn set_row_weight(&mut self, weight: f32) {
        self.row_weight = if weight.is_finite() && weight > 0.0 {
            weight.clamp(Self::MIN_ROW_WEIGHT, Self::MAX_ROW_WEIGHT)
        } else {
            1.0
        };
    }

    /// The weight the layout may use: the stored preference when valid, else
    /// the neutral default.
    pub fn effective_row_weight(&self) -> f32 {
        if self.row_weight.is_finite() && self.row_weight > 0.0 {
            self.row_weight
        } else {
            1.0
        }
    }

    /// True when the window is currently floating (`WinFlags::FLOAT`).
    #[inline]
    pub fn is_float(&self) -> bool {
        self.flags.has(WinFlags::FLOAT)
    }
    /// True when the window is fullscreen (`WinFlags::FULLSCREEN`).
    #[inline]
    pub fn is_fullscreen(&self) -> bool {
        self.flags.has(WinFlags::FULLSCREEN)
    }
    /// True when the window is maximized on both axes (workarea overlay).
    #[inline]
    pub fn is_maximized(&self) -> bool {
        // Both axes must be on. `WinFlags::MAXIMIZED` is the union of the two
        // axis bits, and `has()` tests bit *overlap*, so `has(MAXIMIZED)` would
        // be true for a single axis. A window is only "maximized" (filling the
        // workarea as an overlay) when V *and* H are both set.
        self.is_maximized_v() && self.is_maximized_h()
    }
    /// Maximized on the vertical axis (`_NET_WM_STATE_MAXIMIZED_VERT`).
    #[inline]
    pub fn is_maximized_v(&self) -> bool {
        self.flags.has(WinFlags::MAXIMIZED_V)
    }
    /// Maximized on the horizontal axis (`_NET_WM_STATE_MAXIMIZED_HORZ`).
    #[inline]
    pub fn is_maximized_h(&self) -> bool {
        self.flags.has(WinFlags::MAXIMIZED_H)
    }
    /// True when the window is sticky (visible on every workspace of its monitor).
    #[inline]
    pub fn is_sticky(&self) -> bool {
        self.flags.has(WinFlags::STICKY)
    }
    /// True when this window's fullscreen is the exclusive, out-of-ribbon kind
    /// (policy `True`) — the one that covers `mon.screen` in every layout.
    #[inline]
    pub fn is_true_fullscreen(&self) -> bool {
        self.fullscreen_policy == FullscreenPolicy::True
    }
    /// True when the window is fullscreen *and* uses the exclusive overlay mode.
    /// This is the condition `core::present`, `stack_overlay` and `best_focus`
    /// share so the three never disagree about who is on top.
    #[inline]
    pub fn is_fullscreen_overlay(&self) -> bool {
        self.is_fullscreen() && self.is_true_fullscreen()
    }
    /// True when the client's own fullscreen requests must be refused.
    #[inline]
    pub fn denies_fullscreen(&self) -> bool {
        self.fullscreen_policy == FullscreenPolicy::Deny
    }
}

// Reservation is modelled in two layers: `ReservedRegion` is the individual,
// trackable reservation (one per dock or bar, tagged with its owner so it can
// be dropped exactly when that window disappears), and `ReservedArea` is the
// per-edge total collapsed from the regions. The layout only ever sees the
// resulting `workarea` (screen − ReservedArea) and never needs to know *what*
// reserved the space — which is what keeps this backend-agnostic: on X11 the
// regions come from each external dock's `_NET_WM_STRUT[_PARTIAL]`, and a
// layer-shell exclusive zone would fill the same structure.

/// Which screen edge a reservation pushes in from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}
