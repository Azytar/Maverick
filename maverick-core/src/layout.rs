//! Columnar layout engine (niri-style) — pure coordinate computation.
//!
//! Owns `RibbonScratch`/`RibbonGeom`, `FsCtx`, and the
//! `arrange`/`arrange_columns` projection. Geometry is
//! *computed*, never stored: `arrange` is a pure function of `State` + `Cfg`
//! with no I/O, no X11 and no wall-clock, which is what makes the layout
//! testable without a display.
//!
//! `ribbon_geom` is the single geometry source: the arrange loop, the camera
//! target (`ideal_scroll`) and the hit-test extents (`column_screen_extents`)
//! all read the same table, so camera and hit-test cannot drift.
//!
//! Normal placements configure clients. Overview placements describe images
//! of captured logical rectangles and must bypass the client reconciler.
//! Camera values are applied directly; geometry is never interpolated.
//!
//! Not owned here: the presentation overlay (`present::present_into` rewrites
//! placements after layout), the reconciler and `AppliedState`, and the X11
//! backend.

use std::collections::HashMap;

use crate::config::LayoutConfig;

// Kept at their historical paths for callers that name the layout policy
// constants directly; the domain config module is the authority.
use crate::config::ALPHA_MIN;
use crate::config::DEFAULT_OVERVIEW_SCALE;

use crate::types::{
    Client, LayoutKind, Monitor, Rect, RibbonAlignment, SizeHints, State, ViewportMode, WindowId,
    Workspace,
};

/// Scratch placements cleared on every call. Normal rectangles become
/// DesiredState; Overview rectangles describe images and never configure clients.
pub type Placements = Vec<(WindowId, Rect, u32)>; // (win, geom, border_w)

/// Reusable scratch for the per-monitor column projection.
///
/// `ribbon_geom` builds a per-column `(x, width)` table that the arrange loop
/// then reads back by column index. Building that table allocates a `Vec` every
/// call, and `arrange` runs once per monitor per reconcile — so the table is
/// owned here and reused across calls.
pub struct RibbonScratch {
    cols: Vec<(f32, f32)>,
}
impl Default for RibbonScratch {
    fn default() -> Self {
        Self {
            cols: Vec::with_capacity(32),
        }
    }
}

impl RibbonScratch {
    /// Hand the underlying buffer to `ribbon_geom_into`, keeping the lifetime
    /// simple: the geometry is returned by value, the columns stay alive here.
    pub(crate) fn ribbon_geom(
        &mut self,
        ws: &Workspace,
        cfg: &LayoutConfig,
        workarea: Rect,
        fs: &FsCtx,
    ) -> RibbonGeom<'_> {
        ribbon_geom_into(ws, cfg, workarea, fs, &mut self.cols)
    }
}

// `arrange` knows only logical layout geometry (the layout rect). The
// *maximized* presentation overlay is applied afterwards by
// `core::present::present_into`. Fullscreen is not a pinned always-on-top
// overlay: a non-exclusive fullscreen window becomes one column of the scrolling
// ribbon whose single tile measures `mon.screen`, so it scrolls with the camera
// and leaves the screen when focus moves to a neighbour. This is driven entirely
// by `FsCtx` — a derived descriptor (never stored) passed through
// `ribbon_geom`, `arrange_columns`, `ideal_scroll` and `column_screen_extents`
// so all four agree on where the fullscreen column sits.

/// Count the number of tiled (non-floating) windows on a workspace.
fn count_tiled(ws: &Workspace) -> usize {
    ws.columns.iter().map(|c| c.windows.len()).sum()
}

/// A derived descriptor of the fullscreen columns on a workspace, if any. It
/// is NEVER stored in `State` — it is recomputed at every call site that needs
/// ribbon geometry, so `ribbon_geom`, `ideal_scroll` and
/// `column_screen_extents` can share one consistent view of where the
/// fullscreen tiles live without violating the borrow checker (those helpers
/// receive `&Workspace`, not `&State`).
///
/// The fullscreen window of a column is the FIRST window in that column with
/// the `FULLSCREEN` flag. Several columns may be fullscreen at once (niri-style:
/// each is a screen-filling ribbon column you scroll between with h/l). In a
/// non-`Column` layout (no scroll ribbon to join) and in Overview (the
/// fullscreen tile is shown scaled, like any other tile) `cols`/`wins` are
/// empty and the windows fall back to their normal tile slots.
///
/// `win` is the *focused* fullscreen window (the fullscreen window of the
/// focused column, if that column is itself fullscreen) — used by the renderer's
/// "covering" stacking rule. It is `None` when focus is not on a fullscreen
/// column, so only the column you are actually looking at is raised above the
/// dock.
#[derive(Debug, Clone, Default)]
pub struct FsCtx {
    /// Indices of every column hosting a fullscreen (non-`True`) window.
    pub cols: Vec<usize>,
    /// The fullscreen window of each such column, parallel to `cols`.
    pub wins: Vec<WindowId>,
    /// The focused fullscreen window, if the focused column is a fullscreen one.
    pub win: Option<WindowId>,
    /// The full-screen box (`mon.screen`) the tiles should fill.
    pub screen: Rect,
}

/// Pure derivation of `FsCtx`. Returns empty `cols`/`wins` when the workspace is
/// not a `Column` layout or is in Overview (the fullscreen tiles are then just
/// normal, scaled, ribbon participants and never overlays).
///
/// Windows with `FullscreenPolicy::True` are excluded here — and *only* here,
/// so `ribbon_geom`, `ideal_scroll` and `column_screen_extents` can never
/// disagree about where the ribbon's fullscreen columns sit. Their fullscreen
/// is an exclusive overlay outside the ribbon (`core::present`), so as far as
/// the ribbon is concerned they are still in their ordinary tile.
pub fn fs_ctx(
    clients: &HashMap<WindowId, Client, impl std::hash::BuildHasher>,
    ws: &Workspace,
    screen: Rect,
) -> FsCtx {
    if ws.layout != LayoutKind::Column || ws.overview {
        return FsCtx::default();
    }
    let mut cols: Vec<usize> = Vec::new();
    let mut wins: Vec<WindowId> = Vec::new();
    for (ci, col) in ws.columns.iter().enumerate() {
        if let Some(&w) = col.windows.iter().find(|&&w| {
            clients
                .get(&w)
                .is_some_and(|c| c.is_fullscreen() && !c.is_true_fullscreen())
        }) {
            cols.push(ci);
            wins.push(w);
        }
    }
    // The focused fullscreen window: the fullscreen window of the focused
    // column, but only when that column is itself a fullscreen column.
    let win = ws
        .columns
        .get(ws.focus.column_idx)
        .and_then(|col| {
            col.windows.iter().find(|&&w| {
                clients
                    .get(&w)
                    .is_some_and(|c| c.is_fullscreen() && !c.is_true_fullscreen())
            })
        })
        .copied()
        .filter(|_| cols.contains(&ws.focus.column_idx));
    FsCtx {
        cols,
        wins,
        win,
        screen,
    }
}

/// Ceiling for user-configured gaps at the u32→i32 boundary
/// (see `effective_gaps`). Any value above this is already "all gap" on any
/// real display; the ordering of user intent below it is preserved.
pub const MAX_CFG_GAP: i32 = 1_000_000;

/// Resolve the effective inner/outer gaps for this workspace, applying
/// `smart_gaps` (collapse to 0 when exactly one tiled window).
///
/// This is also the u32→i32 representation boundary for user config: a raw
/// `gaps_outer` above `i32::MAX` would wrap negative here and drive the
/// workarea in the *wrong* direction. Clamping to [`MAX_CFG_GAP`] is not a
/// behavior change — beyond ~1M px a gap already exceeds any display — but it
/// keeps the numbers sane so the workarea-aware gap reduction in
/// `arrange_columns` can do its real job: preserve the user's intent (big gaps)
/// while guaranteeing valid geometry.
pub fn effective_gaps(ws: &Workspace, cfg: &LayoutConfig) -> (i32, i32) {
    if cfg.smart_gaps && count_tiled(ws) <= 1 && ws.floats.is_empty() {
        return (0, 0);
    }
    (
        cfg.gaps_inner.min(MAX_CFG_GAP as u32) as i32,
        cfg.gaps_outer.min(MAX_CFG_GAP as u32) as i32,
    )
}

/// Project `mon_idx`'s **active View** into `out`. Idempotent by contract: the
/// buffer is cleared and refilled, never appended to and never reallocated, so a
/// caller may run this once per monitor per frame over a reused buffer.
///
/// One projection per monitor per turn: the geometry every managed window
/// should have right now. There is no interpolated or "live" variant — the
/// ribbon scrolls by rewriting the camera and re-projecting, so this is always
/// the final geometry the WM writes to X.
///
/// # Contract
///
/// This is the Scroll (column-ribbon) layout's *only* entry point, and it
/// consumes exactly one View: the active one, resolved through that monitor's
/// `ViewNavigator`. It therefore knows nothing about the navigator's navigation,
/// `origin`, creation or removal, IPC, or keybindings, and it never mutates
/// View membership — it reads `columns` and `floats` and returns geometry.
/// Floating clients are excluded from tiled input because they live in `floats`
/// rather than in `columns`, which is the whole reason that split exists.
///
/// # Invariants
///
/// - Only the active View's tiled clients enter the projection; a client on an
///   inactive View is not in this View's `columns` and so cannot be placed here.
/// - A floating client is never placed by this function — `floats` is projected
///   from `Client::geom` elsewhere (`present_into`).
pub fn arrange(
    state: &State,
    mon_idx: usize,
    cfg: &LayoutConfig,
    out: &mut Placements,
    scratch: &mut RibbonScratch,
) {
    let Some(mon) = state.monitors.get(mon_idx) else {
        // Stale monitor index after hotplug: produce no placements instead
        // of panicking; the reconciler keeps the last applied frame.
        out.clear();
        return;
    };
    // The active View, resolved by identity through the navigator. `None` means the
    // monitor has no View at all (hotplug), which produces no placements.
    if mon.view_navigator.current().is_none() {
        out.clear();
        return;
    }
    // `out` is the WM's *shared* `desired` buffer. It must be cleared, not
    // appended to: a stale placement gets re-applied by `apply_geom` and
    // physically re-shows a window that `hide_offscreen` just moved off-screen
    // — a fullscreen window on the previously active View would reappear
    // covering the current one.
    out.clear();
    if mon.ws().overview {
        arrange_overview(state, mon_idx, cfg, out, scratch);
    } else {
        arrange_columns(state, mon, mon.ws(), cfg, out, scratch);
    }
}

/// Computes layout sizes for newly mapped clients without changing the viewport.
pub fn arrange_logical(
    state: &State,
    mi: usize,
    cfg: &LayoutConfig,
    out: &mut Placements,
    scratch: &mut RibbonScratch,
) {
    out.clear();
    let Some(mon) = state.monitors.get(mi) else {
        return;
    };
    // A normal projection is needed only on entry or when a new client joins.
    // Keep its alternate focus/zoom policy local rather than mutating the live View.
    let mut ws = mon.ws().clone();
    ws.overview = false;
    ws.overview_rects.clear();
    ws.viewport_mode = ViewportMode::Normal;
    ws.page_zoom = 1.0;
    arrange_columns(state, mon, &ws, cfg, out, scratch);
}

/// Projects client images; these placements must never configure the clients.
fn arrange_overview(
    state: &State,
    mi: usize,
    cfg: &LayoutConfig,
    out: &mut Placements,
    scratch: &mut RibbonScratch,
) {
    let mon = &state.monitors[mi];
    let ws = mon.ws();
    let mut logical = Vec::new();
    if ws
        .columns
        .iter()
        .flat_map(|c| &c.windows)
        .any(|win| !ws.overview_rects.contains_key(win))
    {
        arrange_logical(state, mi, cfg, &mut logical, scratch);
    }
    let g = scratch.ribbon_geom(ws, cfg, mon.workarea, &FsCtx::default());
    let project = |rect: Rect, border: u32, x: f32| {
        Rect::new(
            (g.wa.x as f32 + x * g.alpha + g.cx).round() as i32,
            (g.wa.y as f32 + (rect.y.saturating_sub(g.wa.y)) as f32 * g.alpha + g.cy).round()
                as i32,
            ((rect.w.saturating_add(border.saturating_mul(2))) as f32 * g.alpha)
                .round()
                .max(1.0) as u32,
            ((rect.h.saturating_add(border.saturating_mul(2))) as f32 * g.alpha)
                .round()
                .max(1.0) as u32,
        )
    };
    for (i, col) in ws.columns.iter().enumerate() {
        for &win in &col.windows {
            let Some(c) = state.clients.get(&win) else {
                continue;
            };
            let (rect, border) = ws
                .overview_rects
                .get(&win)
                .copied()
                .or_else(|| {
                    logical
                        .iter()
                        .find(|(w, _, _)| *w == win)
                        .map(|(_, r, b)| (*r, *b))
                })
                .unwrap_or((c.geom, c.border_w));
            out.push((
                win,
                project(rect, border, g.cols[i].0 - ws.camera.position),
                0,
            ));
        }
    }
    for (&win, c) in &state.clients {
        if c.monitor != mi || !c.is_float() || (c.workspace != ws.id && !c.is_sticky()) {
            continue;
        }
        // Floats own their logical geometry, including client-requested resizes.
        // Scaling their image must neither freeze nor rewrite that authority.
        out.push((
            win,
            project(c.geom, c.border_w, c.geom.x.saturating_sub(g.wa.x) as f32),
            0,
        ));
    }
}

// Each column sits at a fixed x position (derived from the sum of prior column
// widths + gaps). Windows within a column split vertically into uniformly-sized
// rows: focus never changes a window's geometry (no reflow on Up/Down
// navigation), it is marked with border/color only.

/// The column-ribbon geometry every consumer derives its numbers from. The
/// renderer (`arrange_columns`), the camera target (`ideal_scroll`) and
/// `column_screen_extents` all read this one table, so they cannot drift.
pub struct RibbonGeom<'a> {
    /// Workarea inset by `gaps_outer` on all four edges.
    pub wa: Rect,
    /// The scale the world table below is projected at: the enlargement factor
    /// of the viewport zoom, the stored entry scale of Overview, or `1.0`. See
    /// [`view_alpha`]. It is read from the View, not derived from the table:
    /// the Overview scale was fixed when the mode was entered and must not
    /// follow the ribbon's width afterwards.
    pub alpha: f32,
    /// `wa.w * (1 - alpha) / 2` — horizontal zoom-around offset.
    pub cx: f32,
    /// `wa.h * (1 - alpha) / 2` — vertical zoom-around offset.
    pub cy: f32,
    /// Effective inner gap (after `smart_gaps`).
    pub gap: f32,
    /// `(world_x, world_w)` of each column, including the accordion boost.
    /// Borrowed from the caller's `RibbonScratch` so the per-frame path
    /// allocates neither this table nor the Vec behind it.
    pub cols: &'a [(f32, f32)],
    /// Total ribbon width in world px (0 if no columns).
    pub total_w: f32,
}

/// Owned sibling of [`RibbonGeom`] (columns held by value, not borrowed). Only
/// the convenience `ribbon_geom` wrapper produces it; the per-frame path uses
/// the borrowed form so no `Vec` is ever allocated.
pub struct RibbonGeomOwned {
    pub wa: Rect,
    pub alpha: f32,
    pub cx: f32,
    pub cols: Vec<(f32, f32)>,
    pub total_w: f32,
}

/// Convenience wrapper: builds its own scratch. Callers on the per-frame path
/// should use `RibbonScratch::ribbon_geom` with a reused buffer instead.
pub fn ribbon_geom(
    ws: &Workspace,
    cfg: &LayoutConfig,
    workarea: Rect,
    fs: &FsCtx,
) -> RibbonGeomOwned {
    let mut scratch = RibbonScratch::default();
    let g = ribbon_geom_into(ws, cfg, workarea, fs, &mut scratch.cols);
    RibbonGeomOwned {
        wa: g.wa,
        alpha: g.alpha,
        cx: g.cx,
        cols: g.cols.to_vec(),
        total_w: g.total_w,
    }
}

/// The validated Overview scale pair `(target, floor)`, enforcing the
/// invariant `ALPHA_MIN <= floor <= target <= 1.0`.
///
/// This is the single place the pair rule lives: the config parser
/// (`userconfig::apply_general`) diagnoses a contradictory file and normalizes
/// it toward this same outcome, while a `Cfg` assembled in code — which never
/// crossed the parser — is normalized here, silently. Either way an invalid
/// combination (`overview_min_scale` above `overview_scale`) can never cancel
/// the reduction the target asked for: the floor is pulled down to the target
/// instead of the entry clamping up to the floor. A valid `1.0 / 1.0` pair
/// still yields `(1.0, 1.0)` — the explicit way to ask for no reduction.
pub fn sanitized_overview_scales(cfg: &LayoutConfig) -> (f32, f32) {
    let target = sanitize_overview_target(cfg.overview_scale);
    let floor = if cfg.overview_min_scale.is_finite() {
        cfg.overview_min_scale.clamp(ALPHA_MIN, 1.0)
    } else {
        ALPHA_MIN
    };
    (target, floor.min(target))
}

/// The scale an Overview session is entered at, for a focused tile of
/// `focused_world_w` px against `workarea_w` px of gap-inset workarea.
///
/// Overview is a *viewport*, and on a window manager without a compositor a
/// viewport is written into `ConfigureWindow` — there is nothing else that
/// could render a client at another size (`docs/architecture.md`, "There is no
/// compositor"). So the entry scale has to be a real, visible reduction: a mode
/// that entered at `1.0` would flip a flag, move a camera, and leave the
/// desktop pixel-identical, which is exactly what Overview must not do.
///
/// The rule therefore starts from [`DEFAULT_OVERVIEW_SCALE`] (configurable as
/// `Cfg::overview_scale`) and only ever moves it *down*:
///
/// ```text
/// target                       ->  Cfg::overview_scale        the design point
/// target, if the tile fits     ->  the tile fits at `target`, use it unchanged
/// workarea / focused           ->  the tile does not: just enough for that one
/// below that                  ->  `Cfg::overview_min_scale`, and the camera
///                                  scrolls the remainder
/// ```
///
/// The pair itself is validated by [`sanitized_overview_scales`]: a floor
/// configured above the target is contradictory (it would widen the entry
/// back toward the settled view the target asked to leave) and normalizes to
/// the target. Only an explicit `1.0 / 1.0` pair enters at full size.
///
/// Two things the rule deliberately does not do:
///
/// - It never *raises* the scale to `1.0`. A focused tile that already fits at
///   full size still enters reduced: the point of the mode is a reduced,
///   navigable ribbon, not "recentre the settled view".
/// - It never reads the *ribbon*. The scale of one tile cannot depend on how
///   many of them there are, or opening a twentieth window would shrink the
///   nineteen already on screen.
///
/// Whatever the entry returns is stored on the View once
/// ([`overview_entry_scale_for`]) and read back verbatim ([`view_alpha`]), and
/// the layout's own geometry — column weights, the world ribbon, a float's
/// `Client::geom` — is never written by any of it.
///
/// # Inputs
///
/// `focused_world_w` is the focused column's logical frame width before the
/// camera scale, captured on entry or derived from the initial layout, and
/// `workarea_w` the gap-inset workarea width. Both come from the same table
/// `ribbon_geom_into` builds; see [`overview_entry_scale_for`].
pub fn overview_entry_scale(cfg: &LayoutConfig, workarea_w: u32, focused_world_w: f32) -> f32 {
    // The target is the point of the mode, so a value that cannot be used at
    // all falls back to the design point rather than to the settled view: an
    // Overview that silently entered at `1.0` would be invisible.
    let (target, floor) = sanitized_overview_scales(cfg);
    let mut scale = target;
    // The fit rule is the only thing allowed below the target, and it needs a
    // measurable tile: a non-finite or non-positive width describes nothing a
    // division can use, and projecting "to fit it" would be a guess.
    if focused_world_w.is_finite() && focused_world_w > 0.0 && workarea_w > 0 {
        let fit = workarea_w as f32 / focused_world_w;
        if fit.is_finite() && fit < scale {
            scale = fit;
        }
    }
    // The floor is the validated one from `sanitized_overview_scales` (a NaN
    // floor reads as the structural minimum, and a floor above the target
    // normalizes to it), so `clamp` never sees a NaN bound and a contradictory
    // configuration cannot widen the entry back to the settled view.
    // Clamp in one place, to the same `[ALPHA_MIN, 1.0]` the read-back enforces
    // (`sanitize_overview_scale`), so what the entry stores is exactly what the
    // projection uses and a scale the fit rule drove below the floor is not
    // silently widened again by `view_alpha`.
    scale.clamp(floor, 1.0)
}

/// The configured Overview entry scale, made safe to project at.
///
/// A non-finite or non-positive value — a hand-edited config crossing the
/// parser, or a `Cfg` assembled in code — reads as [`DEFAULT_OVERVIEW_SCALE`]
/// rather than as the settled view, and anything outside `[ALPHA_MIN, 1.0]` is
/// clamped into it. A user who really wants full-size tiles can ask for `1.0`
/// explicitly; a broken value cannot ask for it by accident.
fn sanitize_overview_target(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(ALPHA_MIN, 1.0)
    } else {
        DEFAULT_OVERVIEW_SCALE
    }
}

/// Compute the entry scale for `ws` from its own focused column.
///
/// Measures the captured logical frame of the focused column, so fitting
/// changes the camera scale rather than the application's viewport. With no
/// captured rectangle, the column weight supplies the initial layout width.
/// Empty Views use the configured scale. This function performs no X11 work.
pub fn overview_entry_scale_for(
    ws: &Workspace,
    cfg: &LayoutConfig,
    workarea: Rect,
    fs: &FsCtx,
) -> f32 {
    // Same inset as `ribbon_geom_into`: the tile is fitted into the area the
    // projection anchors geometry to, not the area that area was derived from.
    // `gaps_outer` is user config crossing the u32→i32 boundary, so it takes
    // the same ceiling and the same clamp that keeps the inset inside the
    // workarea.
    let gap_outer = (cfg.gaps_outer.min(MAX_CFG_GAP as u32) as i32)
        .min(workarea.w as i32 / 2)
        .min(workarea.h as i32 / 2)
        .max(0);
    let wa_w = workarea.w.saturating_sub((2 * gap_outer) as u32);
    let usable_w = wa_w as f32;
    let i = ws.focus.column_idx.min(ws.columns.len().saturating_sub(1));
    let world_w = match ws.columns.get(i) {
        None => 0.0,
        Some(_) if fs.cols.contains(&i) => fs.screen.w as f32,
        Some(col) => col
            .windows
            .iter()
            .filter_map(|win| ws.overview_rects.get(win))
            .map(|(rect, border)| rect.w.saturating_add(border.saturating_mul(2)) as f32)
            .reduce(f32::max)
            .unwrap_or(col.weight.min(1.0) * usable_w),
    };
    overview_entry_scale(cfg, wa_w, world_w)
}

/// The scale this View projects at.
///
/// Three cases, never multiplied:
///
/// - `viewport_mode == Zoomed` — the *enlargement* axis, for close inspection
///   of one column. Reads `page_zoom`, which the user drives directly.
/// - `overview` — the *stored entry* scale, fixed when the mode was entered
///   ([`overview_entry_scale_for`]) and read back verbatim here, sanitized to
///   `[ALPHA_MIN, 1.0]`. Navigation pans the camera; it never writes this.
/// - neither — the settled view, at exactly `1.0`.
///
/// Keeping the two zoom axes as alternatives rather than a product is what lets
/// `ViewportZoom` and `ToggleOverview` enforce their mutual exclusion as a
/// total: whichever was entered last owns the scalar and the other axis is
/// cleared. Reading the Overview scale from the View — instead of deriving it
/// from the ribbon on every pass — is what keeps navigation from shrinking the
/// workspace: a column added, closed or resized while Overview is on changes
/// the scrollable content, and the camera follows, but the scale stays where
/// the entry put it.
///
/// There is no upper clamp. An enlargement past the workarea is legitimate —
/// the ribbon scrolls — so only the lower bound is enforced, and once. A
/// stored scale that is non-finite or non-positive (a poisoned session
/// restore, since nothing else can write one) reads as the configured entry
/// scale, not as the settled view: the mode is on, so it must still look like
/// Overview.
pub fn view_alpha(ws: &Workspace, cfg: &LayoutConfig, _workarea_w: u32, _world_w: f32) -> f32 {
    if ws.viewport_mode == ViewportMode::Zoomed {
        ws.page_zoom.max(ALPHA_MIN)
    } else if ws.overview {
        sanitize_overview_scale(
            ws.overview_scale,
            sanitize_overview_target(cfg.overview_scale),
        )
    } else {
        1.0
    }
}

/// The single sanitizer for the stored Overview scale: `[ALPHA_MIN, 1.0]`,
/// with a non-finite or non-positive value falling back to `fallback` — the
/// configured entry scale — rather than to the settled view.
fn sanitize_overview_scale(scale: f32, fallback: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(ALPHA_MIN, 1.0)
    } else {
        fallback.clamp(ALPHA_MIN, 1.0)
    }
}

/// Inset all edges without allowing an oversized gap to move the area outside
/// the monitor. Resizing and projection must use the same column width basis.
pub fn inset_workarea(workarea: Rect, gap_outer: i32) -> Rect {
    let gap_outer = gap_outer
        .min(workarea.w as i32 / 2)
        .min(workarea.h as i32 / 2)
        .max(0);
    Rect::new(
        workarea.x + gap_outer,
        workarea.y + gap_outer,
        workarea.w.saturating_sub((2 * gap_outer) as u32),
        workarea.h.saturating_sub((2 * gap_outer) as u32),
    )
}

/// Like [`ribbon_geom`] but writes the per-column table into `cols` (a reused
/// buffer supplied by the caller) and borrows it back, so the per-frame
/// projection allocates nothing. `cols` is cleared first, so a buffer grown to
/// the column count on one monitor is reused (never re-grown) on every other.
pub(crate) fn ribbon_geom_into<'s>(
    ws: &Workspace,
    cfg: &LayoutConfig,
    workarea: Rect,
    fs: &FsCtx,
    cols: &'s mut Vec<(f32, f32)>,
) -> RibbonGeom<'s> {
    let (gap, gap_outer) = effective_gaps(ws, cfg);
    let wa = inset_workarea(workarea, gap_outer);

    let gap_f = gap as f32;
    // Each column's width is a fraction of the FULL workarea width, *independent
    // of how many columns exist*: adding a column must not shrink the others.
    // The ribbon simply grows and the camera scrolls (niri-style).
    let usable_w = wa.w as f32;

    // Per-column accordion boost: the focused column is worth 1.0 and every
    // other column 0.0, so changing focus widens the focused column on the next
    // projection. Overview uses captured frame widths instead, so changing
    // its selection cannot resize applications or reflow their images.
    let total_boost = cfg.accordion_boost.clamp(0.0, 0.9);
    let focus_i = ws.focus.column_idx;

    // The world table comes first because it carries no view state, and the
    // view scale is read from the View itself (`view_alpha` below): Overview
    // fixed it on entry, so the tiles, the camera target and the hit-test
    // extents are all computed against the same stored scale no matter what
    // changed the ribbon since the mode was entered.
    cols.clear();
    let mut x: f32 = 0.0;
    for (i, c) in ws.columns.iter().enumerate() {
        let boost = if ws.overview || i != focus_i {
            0.0
        } else {
            1.0
        };
        // A fullscreen column in the scrolling ribbon is exactly `mon.screen`
        // wide — already at maximum width — so the accordion boost does not
        // apply and its world width is independent of the workarea width.
        let snapshot_w = if ws.overview {
            c.windows
                .iter()
                .filter_map(|win| ws.overview_rects.get(win))
                .map(|(rect, border)| rect.w.saturating_add(border.saturating_mul(2)) as f32)
                .reduce(f32::max)
        } else {
            None
        };
        let w = if let Some(width) = snapshot_w {
            width
        } else if fs.cols.contains(&i) {
            fs.screen.w as f32
        } else {
            let boosted = (c.weight + total_boost * boost).min(1.0);
            boosted * usable_w
        };
        cols.push((x, w));
        x += w + gap_f;
    }
    let total_w = (x - gap_f).max(0.0);

    // Read once, from the View. In Overview this is the stored entry scale,
    // so the tiles, the camera target (`ideal_scroll`/`overview_scroll`) and
    // the hit-test extents are all computed against the same scale whatever
    // changed the ribbon since the mode was entered.
    let alpha = view_alpha(ws, cfg, wa.w, total_w);
    let cx = (wa.w as f32 * (1.0 - alpha)) / 2.0;
    let cy = (wa.h as f32 * (1.0 - alpha)) / 2.0;

    RibbonGeom {
        wa,
        alpha,
        cx,
        cy,
        gap: gap_f,
        cols: &cols[..],
        total_w,
    }
}

/// Ceiling for the user-configured border width at the u32→i32 boundary
/// (see `effective_border_w`). Same rationale as [`MAX_CFG_GAP`]: any value
/// above this already covers any real display, and `2 * MAX_CFG_BORDER` is
/// `2_000_000`, so the frame reserved on both sides of a row is far inside
/// `i32`.
pub const MAX_CFG_BORDER: i32 = 1_000_000;

/// The border width the projection may reserve around a tiled window, resolved
/// from a `Cfg::border_w` the caller is free to set without validating it (the
/// config file does).
///
/// This is the u32→i32 representation boundary for user config: a raw
/// `border_w` above `i32::MAX` wraps negative here and would *add* the frame to
/// a row instead of reserving it, and one above `i32::MAX / 2` overflows the
/// `2 * bw` the frame costs. Clamping to [`MAX_CFG_BORDER`] is not a behavior
/// change — past ~1M px a border already exceeds any display, where the `.max(1)`
/// protocol floor already dominates — but it keeps the frame arithmetic exact
/// and every emitted rectangle a valid one. The clamped value is also the one
/// reported in [`Placements`], so a window is always configured with the border
/// its geometry was computed from.
fn effective_border_w(cfg: &LayoutConfig) -> u32 {
    cfg.border_w.min(MAX_CFG_BORDER as u32)
}

/// Project one View's tiled columns into `out`.
///
/// Takes the View **explicitly** rather than resolving the active one itself: the
/// caller decides which View is being laid out (see [`arrange`]), and that keeps
/// the layout unable to reach the navigation policy even if it wanted to. Floats
/// are absent from `ws.columns` by construction, which is how the
/// "floating ∉ tiled input" invariant holds structurally rather than by a filter.
///
/// It also takes the whole `State`, because the ribbon's geometry is a function of
/// the clients as well as of the View: a fullscreen column's descriptor is derived
/// from `State::clients` (see [`fs_ctx`]) rather than stored on the View.
pub fn arrange_columns(
    state: &State,
    mon: &Monitor,
    ws: &Workspace,
    cfg: &LayoutConfig,
    out: &mut Placements,
    scratch: &mut RibbonScratch,
) {
    let full_wa = mon.workarea;
    let bw = effective_border_w(cfg);

    // Derived fullscreen descriptor — the single source of truth for where the
    // fullscreen tile lives in the ribbon. It is computed here (not stored) so
    // `ribbon_geom` and the camera target can share it without a `&State` borrow.
    let fs = fs_ctx(&state.clients, ws, mon.screen);

    // Single source of truth: the ribbon geometry this monitor's windows are
    // placed from.
    let g = scratch.ribbon_geom(ws, cfg, full_wa, &fs);
    let wa = g.wa;

    // The camera offset is the geometry: whatever it holds is what X is told.
    let cam = ws.camera.position;

    for (col_idx, col) in ws.columns.iter().enumerate() {
        // A fullscreen column in the scrolling ribbon is a single screen-filling
        // tile that scrolls with the camera. Emit one placement for its window
        // and hide the column's siblings while the fullscreen is active.
        if fs.cols.contains(&col_idx) {
            let (world_x, _col_w_world) = g.cols[col_idx];
            if let Some(win) = col
                .windows
                .iter()
                .find(|&&w| {
                    state
                        .clients
                        .get(&w)
                        .is_some_and(|c| c.is_fullscreen() && !c.is_true_fullscreen())
                })
                .copied()
            {
                let screen = fs.screen;
                let alpha = g.alpha;
                let cx = g.cx;
                let screen_col_x = (wa.x as f32 + (world_x - cam) * alpha + cx).round() as i32;
                // Scale the full-screen box around its own vertical centre so
                // that at `alpha == 1` it is exactly `mon.screen`.
                let screen_y =
                    (screen.y as f32 + screen.h as f32 * (1.0 - alpha) / 2.0).round() as i32;
                let screen_w = (screen.w as f32 * alpha).max(1.0) as u32;
                let screen_h = (screen.h as f32 * alpha).max(1.0) as u32;
                if state.clients.contains_key(&win) {
                    out.push((
                        win,
                        Rect::new(screen_col_x, screen_y, screen_w, screen_h),
                        0,
                    ));
                }
            }
            continue;
        }
        let (world_x, col_w_world) = g.cols[col_idx];
        let n = col.windows.len();
        if n == 0 {
            continue;
        }

        let alpha = g.alpha;
        let cx = g.cx;
        let cy = g.cy;
        let gap_f = g.gap;

        // In X11, ConfigureWindow's x/y already mark the outer (border-
        // inclusive) top-left corner, and width/height are content-only —
        // so bw is subtracted from the content width here. The `.max(1.0)`
        // floor is the protocol minimum: a `ConfigureWindow` with width or
        // height 0 is `BadValue` and the server silently drops the request,
        // leaving `Applied` ahead of reality.
        let inner_w = ((col_w_world * alpha) - 2.0 * bw as f32).max(1.0) as u32;
        // Only the (n-1) gaps *between* rows are reserved; top/bottom edges
        // sit flush with `wa`. Vertical also scales by `alpha` in Overview.
        // The pure allocator reserves borders and one interior pixel per row,
        // compresses the gap if needed, honours client minima when they fit
        // and shares the surplus by `Client::row_weight`. It is allocation-free
        // and yields heights whose sum plus gaps equals `wa.h` (plus an
        // explicit overflow when even the hard floors cannot fit).
        let gap_v = gap_f.max(0.0).round().min(u32::MAX as f32) as u32;
        let mut rows = crate::rows::allocate_row_heights(n, wa.h, gap_v, bw, |ri| {
            let client = state.clients.get(&col.windows[ri]);
            let min_height = client.map_or(1, |c| {
                if c.hints.valid && c.hints.flags & SizeHints::P_MIN_SIZE != 0 {
                    c.hints.min_h.max(1) as u32
                } else {
                    1
                }
            });
            crate::rows::RowSpec::new(client.map_or(1.0, |c| c.effective_row_weight()), min_height)
        });
        // When even the hard floors (one interior pixel plus borders per row)
        // cannot fit, no allocation can keep the stack inside the workarea.
        // The allocator still reports that overflow; the projection degrades to
        // the historical one-pixel stride so a window never escapes by more
        // than one pixel per row. This is a documented impossibility policy,
        // not a hidden success: `RowAllocation::overflow` remains the truth.
        let infeasible = rows.overflow() > 0;
        let gap_f_v = if infeasible { 0.0 } else { rows.gap() as f32 };
        // Degradation policy when even the hard floors do not fit: every row
        // keeps one interior pixel and starts at a uniform `wa.h / n` stride.
        // The allocator's `overflow` remains the truth about the missing
        // pixels; this only chooses where the unavoidable overlap lands. The
        // stride can round a late origin onto the workarea's bottom edge, so
        // each origin is clamped to the last row that keeps its 1 px tile
        // inside the area. Rows overlap; none escapes.
        let infeasible_stride = wa.h as f32 / n as f32;
        let last_row_y = wa.bottom().saturating_sub(1).max(wa.y);
        let mut row_top = wa.y as f32;

        // Map world coords (workarea px, pre-camera, pre-zoom) into screen
        // coords: scale by `alpha` around the workarea center (cx/cy), then
        // subtract the camera scroll. At alpha = 1 this is exactly the
        // original niri-style mapping.
        //
        // Round here, at the integer X11 boundary, and nowhere earlier: world
        // coords stay fractional through layout so a fractional camera offset
        // does not accumulate per-column rounding error across the gap
        // sequence and make adjacent columns drift apart mid-scroll.
        let screen_col_x = (wa.x as f32 + (world_x - cam) * alpha + cx).round() as i32;

        for &win in col.windows.iter() {
            if !state.clients.contains_key(&win) {
                continue;
            }

            let row_h_world = if infeasible {
                let _ = rows.next();
                1.0
            } else {
                rows.next().unwrap_or(1) as f32
            };
            let row_y_world = row_top;
            row_top += if infeasible {
                infeasible_stride
            } else {
                row_h_world + gap_f_v
            };
            let screen_h = (row_h_world * alpha).max(1.0) as u32;
            let projected_y =
                (wa.y as f32 + (row_y_world - wa.y as f32) * alpha + cy).round() as i32;
            let screen_y = if infeasible {
                projected_y.clamp(wa.y, last_row_y)
            } else {
                projected_y
            };

            let geom = Rect::new(
                screen_col_x,
                screen_y,
                inner_w,
                (screen_h as i32 - 2 * bw as i32).max(1) as u32,
            );
            out.push((win, geom, bw));
        }
    }

    // Floating windows keep their existing geometry, normalized to the
    // workarea.
    //
    // Single authority for floats (see `normalize_float_geom`): arrange is a
    // pure projection — it never mutates `client.geom` — and normalizes with
    // the same idempotent function that drag / `ConfigureRequest` /
    // `MoveResize` use. A float that has not moved therefore has a `Desired`
    // bit-for-bit equal to its `Applied`, and the reconciler emits no spurious
    // `ConfigureWindow`.
    //
    // Exception — `float_client_authority`: the WM adopted the client's rect
    // verbatim (it is the `ConfigureRequest` sink). Re-normalizing it here
    // would rewrite what was promised and reopen the ping-pong (client re-asks
    // → WM re-writes: the "float that jumps on its own"). While the seal
    // lives, the projection is the adopted rect with only protocol-level
    // sanity applied. The seal is cleared when the WM decides again (drag,
    // rules, `ToggleFloat`, workarea/monitor change — `settle_float_in_workarea`).
    for &win in &ws.floats {
        let client = match state.clients.get(&win) {
            Some(c) => c,
            None => continue,
        };
        let bw = client.border_w;
        let g = if client.float_client_authority {
            adopt_client_float_geometry(client.geom)
        } else {
            normalize_float_geom(client.geom, client.hints, full_wa, bw)
        };
        // The client's own border width, so a `Rule::border_w` override takes
        // effect for floating windows.
        out.push((win, g, bw));
    }
}

// Camera/hit-test helpers, all reading the same `ribbon_geom` table.

/// Horizontal extents (in SCREEN space) of each column, using the exact same
/// projection as `arrange_columns`, so a hit-test agrees with what is drawn
/// rather than with a stale world-space estimate. Test-only for now: the
/// Mod4+wheel step no longer hit-tests the column under the pointer.
#[cfg(feature = "test-support")]
pub fn column_screen_extents(
    ws: &Workspace,
    cfg: &LayoutConfig,
    workarea: Rect,
    fs: &FsCtx,
) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let mut scratch = RibbonScratch::default();
    column_screen_extents_into(ws, cfg, workarea, fs, &mut out, &mut scratch);
    out
}

/// Allocation-free variant. Test-only since the wheel stopped hit-testing the
/// column under the pointer; it pins the extents to `arrange`'s placement.
#[cfg(feature = "test-support")]
pub fn column_screen_extents_into(
    ws: &Workspace,
    cfg: &LayoutConfig,
    workarea: Rect,
    fs: &FsCtx,
    out: &mut Vec<(f32, f32)>,
    scratch: &mut RibbonScratch,
) {
    let g = ribbon_geom_into(ws, cfg, workarea, fs, &mut scratch.cols);
    out.clear();
    out.extend(g.cols.iter().enumerate().map(|(i, &(x, w))| {
        // Match `arrange_columns`' geometry exactly: the right edge is the
        // *inner* (border-exclusive) width, so the hit-test extent agrees
        // with the `client.geom` X11 hit-tests against (invariant A). A
        // fullscreen column is drawn with border 0, so it contributes no
        // border to subtract; tiled columns reserve [`effective_border_w`].
        let bw = if ws.overview || fs.cols.contains(&i) {
            0.0
        } else {
            effective_border_w(cfg) as f32
        };
        let l = g.wa.x as f32 + (x - ws.camera.position) * g.alpha + g.cx;
        let inner_w = (w * g.alpha - 2.0 * bw).max(1.0);
        (l, l + inner_w)
    }));
}

/// Camera offset presenting a ribbon shorter than the viewport.
///
/// `spare` is the world-space width left after scaling, and the alignment
/// decides how much of it goes before the ribbon. `Center` reproduces the
/// historical `(total_w - visible_w) / 2.0` centering exactly at every scale,
/// so this is a policy split of an existing branch, not a new camera model.
///
/// # Preconditions
///
/// `alpha` is finite and positive: [`view_alpha`] returns either `1.0` or a
/// value in `[ALPHA_MIN, ..]`, so the division is total for every caller.
pub(crate) fn short_ribbon_scroll(
    cfg: &LayoutConfig,
    total_w: f32,
    visible_w: f32,
    alpha: f32,
) -> f32 {
    let spare = (visible_w - total_w * alpha).max(0.0);
    let offset = match cfg.ribbon_alignment {
        RibbonAlignment::Left => 0.0,
        RibbonAlignment::Center => spare / 2.0,
        RibbonAlignment::Right => spare,
    };
    ((visible_w * (1.0 - alpha) / 2.0) - offset) / alpha
}

/// Compute the ideal scroll so the focused column is fully visible (niri-style
/// centering). Takes the explicit workspace and its real `workarea`, so it
/// always targets the workspace the caller intends (not `mon.ws()`, which may
/// be a different, active one).
pub fn ideal_scroll(ws: &Workspace, cfg: &LayoutConfig, workarea: Rect, fs: FsCtx) -> f32 {
    let g = ribbon_geom(ws, cfg, workarea, &fs);
    if g.cols.is_empty() {
        return 0.0;
    }
    let i = ws.focus.column_idx.min(g.cols.len() - 1);
    let (x, w) = g.cols[i];
    let waw = g.wa.w as f32;

    let cam_min = g.cx / g.alpha;
    let cam_max = g.total_w - (waw - g.cx) / g.alpha;

    if fs.cols.contains(&i) && ws.layout == LayoutKind::Column {
        // The focused column is the fullscreen one: align its left edge exactly
        // to `screen.x` instead of centering it in the workarea. Centering would
        // leave a residual offset of `strut_left/2` with asymmetric struts (a
        // side dock), because the column is `screen.w` wide (taller than the
        // workarea) and lives in world space measured from `wa.x`, not `screen.x`.
        let cam = x + (g.wa.x as f32 + g.cx - fs.screen.x as f32) / g.alpha;
        if cam_max <= cam_min {
            short_ribbon_scroll(cfg, g.total_w, waw, g.alpha)
        } else {
            cam.clamp(cam_min, cam_max)
        }
    } else {
        let want = x + w / 2.0 - waw / 2.0;

        // Zoom-aware clamp: the left screen edge maps to world `cam - cx/alpha`,
        // and the visible world span is `waw/alpha`. When the whole ribbon fits
        // inside that span, center it (also fixes Overview for free).
        if cam_max <= cam_min {
            short_ribbon_scroll(cfg, g.total_w, waw, g.alpha)
        } else {
            want.clamp(cam_min, cam_max)
        }
    }
}

/// The Overview pan policy: keep the camera where it is when the focused
/// column is already fully visible, otherwise fall back to [`ideal_scroll`].
///
/// This is what makes Overview navigation a *viewport* move rather than a
/// re-centering on every step. `ideal_scroll` unconditionally centers the
/// focused column, so using it for every navigation would scroll the ribbon
/// even when the selection was already on screen — every step would move, and
/// a pointer selection (click/hover) of a visible tile would shove the very
/// tile the user just pointed at. The scale is never touched here: it was
/// fixed on entry and is read by the projection, not by the camera.
///
/// The visibility test runs against the projection that will actually be
/// drawn — the same `ribbon_geom` table `arrange_columns` reads, at the stored
/// Overview scale and the current camera — so "visible" means visible on
/// screen, not visible in world space. A column wider than the workarea can
/// never be fully visible; the fallback centers it, which still overlaps it.
///
/// Pure over `(&Workspace, &LayoutConfig, Rect, FsCtx)`: no X11, writes nothing. The
/// caller retargets the camera with the answer.
pub fn overview_scroll(ws: &Workspace, cfg: &LayoutConfig, workarea: Rect, fs: FsCtx) -> f32 {
    let g = ribbon_geom(ws, cfg, workarea, &fs);
    if g.cols.is_empty() {
        return ws.camera.position;
    }
    let i = ws.focus.column_idx.min(g.cols.len() - 1);
    let (x, w) = g.cols[i];
    // Screen-space edges of the focused tile, exactly as `arrange_columns`
    // draws them: the left edge from the camera mapping, the right edge from
    // the inner (border-exclusive) width the tile is configured with.
    let bw = if ws.overview || fs.cols.contains(&i) {
        0.0
    } else {
        effective_border_w(cfg) as f32
    };
    let l = g.wa.x as f32 + (x - ws.camera.position) * g.alpha + g.cx;
    let r = l + (w * g.alpha - 2.0 * bw).max(1.0);
    let vl = g.wa.x as f32;
    let vr = g.wa.right() as f32;
    // 1 px of slack absorbs the projection's own rounding: without it a tile
    // that `arrange_columns` rounded exactly onto the edge would read as
    // outside and every selection would recenter by a pixel.
    if l >= vl - 1.0 && r <= vr + 1.0 {
        ws.camera.position
    } else {
        ideal_scroll(ws, cfg, workarea, fs)
    }
}

/// STILLPOINT: minimum-displacement camera policy (experimental).
///
/// The camera is kept exactly where it is whenever the focused column's inner
/// rectangle is already fully visible. Otherwise it moves by the smallest
/// amount that brings the column into view, never re-centering a column that
/// was already visible. This is a *policy* change relative to [`ideal_scroll`],
/// not a transparent optimization: Scroll always centers the focused column,
/// so it materializes geometry on a focus change between visible columns while
/// STILLPOINT does not.
///
/// Fullscreen columns and Overview keep their existing policies: a fullscreen
/// game is aligned by [`ideal_scroll`] and an Overview viewport is panned by
/// [`overview_scroll`]. When the whole ribbon fits the viewport the camera is
/// also left to [`ideal_scroll`], so a stale camera cannot strand content
/// after a structural shrink.
///
/// Pure over `(&Workspace, &LayoutConfig, Rect, FsCtx)`: reads geometry, writes
/// nothing.
pub fn stillpoint_scroll(ws: &Workspace, cfg: &LayoutConfig, workarea: Rect, fs: FsCtx) -> f32 {
    let g = ribbon_geom(ws, cfg, workarea, &fs);
    if g.cols.is_empty() {
        return ws.camera.position;
    }
    let i = ws.focus.column_idx.min(g.cols.len() - 1);
    if (fs.cols.contains(&i) && ws.layout == LayoutKind::Column) || ws.overview {
        return ideal_scroll(ws, cfg, workarea, fs);
    }
    let waw = g.wa.w as f32;
    let cam_min = g.cx / g.alpha;
    let cam_max = g.total_w - (waw - g.cx) / g.alpha;
    // The whole ribbon fits: centering is harmless and matches the baseline's
    // post-mutation invariant, so do not preserve an arbitrary stale camera.
    if cam_max <= cam_min {
        return ideal_scroll(ws, cfg, workarea, fs);
    }

    let (x, w) = g.cols[i];
    // Exactly the inner extent `arrange_columns` draws (border-exclusive).
    let bw = effective_border_w(cfg) as f32;
    let inner = (w * g.alpha - 2.0 * bw).max(1.0);

    // Screen mapping for this projection: sx = wa.x + (wx - cam) * alpha + cx.
    // Requiring the tile to stay inside [wa.x, wa.x + wa.w] gives a camera
    // interval; its two endpoints are the same pair whether the tile is
    // narrower (fully visible) or wider (cover the viewport) than the screen.
    let edge = x + g.cx / g.alpha;
    let far = edge + (inner - waw) / g.alpha;
    let (lo, hi) = if edge <= far {
        (edge, far)
    } else {
        (far, edge)
    };

    let current = ws.camera.position;
    if lo <= current && current <= hi {
        return current;
    }
    // Materialize the minimal move, but never scroll past the ribbon's own
    // bounds when those leave any room. An empty intersection means the tile
    // cannot be satisfied inside the bounds; fall back to the baseline policy.
    let lo_b = lo.max(cam_min);
    let hi_b = hi.min(cam_max);
    if lo_b <= hi_b {
        current.clamp(lo_b, hi_b)
    } else {
        ideal_scroll(ws, cfg, workarea, fs)
    }
}

/// Normalize a floating rect **the WM decided** (initial placement, rules,
/// drag/resize, `ToggleFloat`, monitor change) against `SizeHints` +
/// workarea, idempotently (`f(f(x)) == f(x)`).
///
/// Canonical order: `snap_float_to_hints` -> `clamp_float_geom` ->
/// `settle_to_grid`. The middle clamp guarantees the grid can never push the
/// rect outside the workarea, and the final settle never grows the clamped
/// size, so the answer lands on the grid the client itself declares — or, where
/// no grid point fits under the clamp, on the size the client's own correction
/// asks for. Either way the answer is the fixed point of the *whole*
/// composition, not only of its last step: there is nothing left for the next
/// normalize to correct (a float that does not move generates no spurious
/// `ConfigureWindow`).
///
/// # Authority: never apply this to a rect the client asked for
///
/// This function *rewrites* the rect it is given. That is correct when the rect
/// is a WM choice (nobody else will claim it) and is exactly the error that
/// produces the ping-pong when applied to a client request: the client asks
/// again and the WM rewrites again, forever. For a rect arriving from
/// `ConfigureRequest` (the client is the authority) use
/// [`adopt_client_float_geometry`].
///
/// Pure over `(Rect, SizeHints, Rect, u32)`: no X11, no `&State`.
pub fn normalize_float_geom(g: Rect, hints: SizeHints, wa: Rect, border_w: u32) -> Rect {
    settle_to_grid(
        clamp_float_geom(snap_float_to_hints(g, hints), wa, border_w),
        hints,
    )
}

/// Re-settle a float as a fixed point of the WM's normalization against the
/// workarea of `mi` — the single helper for "the float acquired a new context":
/// `ToggleFloat`, workspace/monitor change, de-promotion from fullscreen, a
/// `WM_NORMAL_HINTS` refresh.
///
/// Why it exists: a float inserted into a workarea other than the one that
/// shaped its rect arrives with a `geom` that is NOT a fixed point of the
/// projection (the new context's hint grid, the new workarea clamp). Without
/// re-settling it, the first `arrange` corrects it — a visible jump *after* the
/// change — and if the client then claims its rect, the ping-pong returns.
/// Normalizing once here, at the moment the context is acquired, leaves the
/// first arrange nothing to correct: one configure, zero jumps.
///
/// Also clears the `float_client_authority` seal: the WM is deciding again (the
/// rect it settles is a WM choice, already on the client's grid). Idempotent by
/// construction, since `normalize_float_geom` is.
///
/// Pure over `&mut State`: no X11, no `&mut Cfg`.
pub fn settle_float_in_workarea(state: &mut State, mi: usize, win: WindowId) {
    let Some(c) = state.clients.get_mut(&win) else {
        return;
    };
    if !c.is_float() {
        return;
    }
    let Some(mon) = state.monitors.get(mi) else {
        return;
    };
    let (geom, hints, bw, wa) = (c.geom, c.hints, c.border_w, mon.workarea);
    let settled = normalize_float_geom(geom, hints, wa, bw);
    let Some(c) = state.clients.get_mut(&win) else {
        return;
    };
    c.geom = settled;
    c.saved_geom = settled;
    c.float_client_authority = false;
}

/// Adopt the floating rect **the client asked for**: the client is the
/// authority and the WM only keeps what X can no longer represent.
///
/// This is the *compliant* half of the float policy, and the reason a float is
/// stable: `f(x) == x` for every representable rect, so the client's
/// correction function (the `ConfigureRequest`/`XResizeWindow` a toolkit
/// re-sends when it believes its geometry was not honoured) has its fixed
/// point on the *first* request. A WM that rewrites the request (snaps to the
/// grid, clamps to the workarea) creates the loop: client asks for A, WM answers
/// B, client asks for A again … — the float "dances" and the WM burns CPU.
///
/// Only the values the protocol cannot express are sanitized:
/// * `w`/`h` into `1..=u16::MAX` (a `ConfigureWindow` with 0 is `BadValue`, and
///   the server drops the request, leaving `Applied` ahead of reality);
/// * `x`/`y` into the `i16` range that `ConfigureNotify` transports.
///
/// No snap to hints, no workarea clamp, no settle: none of those can improve a
/// rect the client chose, and any of them can make it worse. The *position* may
/// legitimately land partly outside the workarea (a strut-inset workarea is
/// invisible to a client that centres itself on the screen); the WM guarantees
/// reachability instead, by placing new floats inside
/// (`normalize_float_geom`) and by reclaiming the full workarea when it changes
/// (`reposition_floats`).
///
/// Pure over `Rect`: no X11, no `&State`.
pub fn adopt_client_float_geometry(g: Rect) -> Rect {
    let clamp_i16 = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    Rect::new(
        clamp_i16(g.x),
        clamp_i16(g.y),
        g.w.clamp(1, u32::from(u16::MAX)),
        g.h.clamp(1, u32::from(u16::MAX)),
    )
}

/// Clip a floating rect to the workarea, reserving the `2 * border_w` frame.
///
/// Size before position, idempotent, never degenerate (`w`/`h >= 1`). The
/// backend re-exports it as a thin adapter (`render::clamp_float_to_workarea`)
/// so the float policy is not forked in two places.
///
/// Pure over `(Rect, Rect, u32)`: no X11, no `&State`.
pub fn clamp_float_geom(mut g: Rect, wa: Rect, border_w: u32) -> Rect {
    let frame = i64::from(border_w) * 2;
    let max_w = (i64::from(wa.w) - frame).clamp(1, i64::from(u16::MAX)) as u32;
    let max_h = (i64::from(wa.h) - frame).clamp(1, i64::from(u16::MAX)) as u32;
    g.w = g.w.clamp(1, max_w);
    g.h = g.h.clamp(1, max_h);
    let max_x = (i64::from(wa.x) + i64::from(wa.w) - i64::from(g.w) - frame).max(i64::from(wa.x));
    let max_y = (i64::from(wa.y) + i64::from(wa.h) - i64::from(g.h) - frame).max(i64::from(wa.y));
    g.x = g.x.clamp(
        wa.x,
        max_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    );
    g.y = g.y.clamp(
        wa.y,
        max_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    );
    g
}

/// Snap a floating window's requested size to its `WM_NORMAL_HINTS`
/// (minimum / maximum / base / increment). Pure over `(Rect, SizeHints)` —
/// no X11, no `&self` — so the drag-resize path and the client
/// `ConfigureRequest` path share one interpretation and can never disagree.
///
/// Why this exists: a hint-respecting toolkit (Qt, Xt, …) corrects any size
/// that violates its own hints with an immediate follow-up `ConfigureRequest`.
/// Answering a client resize with a hint-violating size therefore guarantees a
/// corrective bounce on *every* update — for a progress/download dialog that
/// resizes itself dozens of times per second (e.g. `PrismLauncher`'s resource
/// download window) the window visibly jumps bigger/smaller on each bounce.
/// Snapping first makes the WM's answer something the toolkit accepts, so a
/// resize storm terminates in exactly one configure per distinct size.
///
/// Order matters: the 1 px protocol floor, min/max clamp, increment round-snap
/// (nearest multiple of `(size - base)`, the rounding the drag path uses), then
/// min/max clamp again as the final word. Hard `[min, max]` bounds win over
/// the increment grid because a toolkit always accepts its own min/max, so
/// the result is a fixed point of the client's correction function even when
/// the hints themselves are not increment-aligned (pathological).
///
/// `!valid` (or all-zero) hints mean "no constraint" and return `g`
/// unchanged, so clients without hints keep pass-through semantics. Position
/// is never touched — only `w`/`h`.
///
/// Note: the result may still need a workarea clamp afterwards (see
/// `normalize_float_request` in `backend::x11::render`): the screen is a
/// harder constraint than the hints, and the workarea clamp wins when both
/// cannot be satisfied at once.
pub fn snap_float_to_hints(g: Rect, h: SizeHints) -> Rect {
    if !h.valid {
        return g;
    }
    // The 1 px protocol floor (`ConfigureWindow` of 0 is `BadValue`, and the
    // server drops the request) is applied on *both* sides of the increment
    // round, and that is not redundant: flooring only afterwards lets the round
    // choose a grid line for a size of 0, and the 1 px the floor then leaves is
    // *off* the client's grid, so the next normalize rounds it again and the
    // float grows a whole increment one arrange late. Flooring first makes the
    // round answer for a size X can actually represent.
    let mut w = (g.w as i32).max(1);
    let mut hh = (g.h as i32).max(1);
    if h.min_w > 0 {
        w = w.max(h.min_w);
    }
    if h.min_h > 0 {
        hh = hh.max(h.min_h);
    }
    if h.max_w > 0 {
        w = w.min(h.max_w);
    }
    if h.max_h > 0 {
        hh = hh.min(h.max_h);
    }
    if h.inc_w > 0 {
        let base = h.base_w.max(0);
        // i64 math: hostile hints (`base = i32::MIN`) overflow `w - base`
        // in i32 (panic debug / wrap release) before the `.max(0)`.
        let n = (((w as i64 - base as i64).max(0) + h.inc_w as i64 / 2) / h.inc_w as i64)
            .min(i32::MAX as i64) as i32;
        w = base.saturating_add(n.saturating_mul(h.inc_w));
    }
    if h.inc_h > 0 {
        let base = h.base_h.max(0);
        let n = (((hh as i64 - base as i64).max(0) + h.inc_h as i64 / 2) / h.inc_h as i64)
            .min(i32::MAX as i64) as i32;
        hh = base.saturating_add(n.saturating_mul(h.inc_h));
    }
    // Final word: hard bounds (a client always accepts its own min/max).
    if h.min_w > 0 {
        w = w.max(h.min_w);
    }
    if h.min_h > 0 {
        hh = hh.max(h.min_h);
    }
    if h.max_w > 0 {
        w = w.min(h.max_w);
    }
    if h.max_h > 0 {
        hh = hh.min(h.max_h);
    }
    Rect::new(g.x, g.y, w.max(1) as u32, hh.max(1) as u32)
}

/// Floor a (workarea-clamped) size onto the increment grid without ever
/// growing it: the workarea clamp wins over the grid. A grid point is adopted
/// only when it still satisfies `min`; otherwise no grid point fits
/// `[min, clamped]` (unsatisfiable constraints the client must yield on,
/// documented in `snap_float_to_hints`) and the size kept is the one the
/// client's own correction of it asks for — the only size the grid, the hard
/// bounds and the clamp hold at the same time.
///
/// # Why the fallback is not the clamped size
///
/// A workarea clamp can leave a size between two grid lines, and a client may
/// put its `min` above the lower grid line (`base = 12`, `inc = 11`,
/// `min = 113`, a workarea that hosts 116 px). Keeping such a size verbatim
/// looks like the safe choice — it is inside the workarea — but it is not a
/// fixed point of the projection: the *next* call's `snap_float_to_hints` rounds
/// it down onto the grid and the minimum pulls it back up, so the float moved a
/// second time (`116 -> 113 -> 113`) and one arrange per float emitted a
/// `ConfigureWindow` for a window that had not changed. The snap is idempotent,
/// so *its* answer is a size the next snap keeps; and since the settle only
/// shrinks, adopting it can never break the workarea containment the clamp
/// established.
///
/// `g` must be workarea-clamped ([`clamp_float_geom`]) for that containment to
/// carry over to the result.
pub fn settle_to_grid(mut g: Rect, h: SizeHints) -> Rect {
    if !h.valid {
        return g;
    }
    if h.inc_w > 0 {
        let base = h.base_w.max(0);
        let w = g.w as i32;
        if w >= base {
            let floored = base.saturating_add(
                ((w as i64 - base as i64) / h.inc_w as i64 * h.inc_w as i64).min(i32::MAX as i64)
                    as i32,
            );
            if h.min_w <= 0 || floored >= h.min_w {
                g.w = floored.max(1) as u32;
            }
        }
    }
    if h.inc_h > 0 {
        let base = h.base_h.max(0);
        let hgt = g.h as i32;
        if hgt >= base {
            let floored = base.saturating_add(
                ((hgt as i64 - base as i64) / h.inc_h as i64 * h.inc_h as i64).min(i32::MAX as i64)
                    as i32,
            );
            if h.min_h <= 0 || floored >= h.min_h {
                g.h = floored.max(1) as u32;
            }
        }
    }
    // The last word on agreement, shared with the snap the next call runs: a
    // hint-respecting toolkit accepts exactly this size without re-asserting
    // it, so adopting it (never growing past it, never past the workarea clamp
    // either) is what leaves the projection with nothing to correct. On the
    // healthy path it is a no-op — a size already on the grid the client
    // declared is its own correction.
    let corrected = snap_float_to_hints(g, h);
    g.w = g.w.min(corrected.w);
    g.h = g.h.min(corrected.h);
    g
}

/// Parse the body of a `WM_NORMAL_HINTS` property (the 18 `long`s of
/// `XSizeHints`) into `SizeHints`. Pure over the wire words so map-time
/// parsing and `PropertyNotify` refresh share one interpretation.
///
/// # Wire layout (ICCCM 4.1.2.3)
///
/// The property is the C `XSizeHints` structure serialized as CARD32s, so the
/// indices below are a *contract*, not a choice:
///
/// ```text
/// 0 flags        1 x          2 y          3 width     4 height
/// 5 min_w        6 min_h      7 max_w      8 max_h
/// 9 inc_w       10 inc_h     11 min_asp_x 12 min_asp_y
/// 13 max_asp_x  14 max_asp_y 15 base_w    16 base_h     17 win_gravity
/// ```
///
/// Every field is read from the index that `Xlib` itself uses (verified against
/// `XGetWMNormalHints`): a single-word slip silently feeds the float policy
/// garbage — a resize increment read out of the aspect slot is 0 (no snapping
/// at all), and a maximum read out of `min_aspect` clamps a 1:1-aspect client
/// to a few pixels, which the client then fights with a `ConfigureRequest` on
/// every frame.
///
/// Returns `None` when the body is short (< 18 words) — the caller keeps the
/// previous hints instead of installing a half-parsed constraint set.
pub fn parse_wm_normal_hints(v: &[u32]) -> Option<SizeHints> {
    if v.len() < 18 {
        return None;
    }
    let mut h = SizeHints::default();
    let f = v[0];
    if f & SizeHints::P_MIN_SIZE != 0 {
        h.min_w = v[5] as i32;
        h.min_h = v[6] as i32;
    }
    if f & SizeHints::P_MAX_SIZE != 0 {
        h.max_w = v[7] as i32;
        h.max_h = v[8] as i32;
    }
    if f & SizeHints::P_RESIZE_INC != 0 {
        h.inc_w = v[9] as i32;
        h.inc_h = v[10] as i32;
    }
    if f & SizeHints::P_ASPECT != 0 {
        // Each aspect ratio is `x / y`; a zero denominator is meaningless, so
        // it is neutralised to 1.
        h.min_aspect = v[11] as f32 / (v[12].max(1)) as f32;
        h.max_aspect = v[13] as f32 / (v[14].max(1)) as f32;
    }
    if f & SizeHints::P_BASE_SIZE != 0 {
        h.base_w = v[15] as i32;
        h.base_h = v[16] as i32;
    }
    h.flags = f;
    h.valid = true;
    Some(h)
}

/// True when the hints pin the window to exactly one size (`min == max` on
/// both axes). Such a window is always floated at manage time.
pub fn fixed_size_hints(h: &SizeHints) -> bool {
    h.valid && h.max_w > 0 && h.max_h > 0 && h.max_w == h.min_w && h.max_h == h.min_h
}
