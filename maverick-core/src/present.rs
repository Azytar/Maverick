//! Presentation overlay — turns layout geometry into final X geometry.
//!
//! `present_into` is the single place that rewrites `layout::arrange`'s
//! `layout_rect` into the `rendered_rect` the reconciler applies to X11 — in
//! place. Coordinate computation (`layout::arrange` + `ribbon_geom`), the
//! reconciler diff against `AppliedState`, and the backend
//! `ConfigureWindow`/restack calls all live elsewhere.
//!
//! Invariants: `fullscreen > maximized` — fullscreen (checked via
//! `is_fullscreen_overlay`) covers `mon.screen` with border 0 and wins if both
//! flags are set; otherwise the maximized window (`presented_maximize`) fills
//! `mon.workarea` with border 0, per-axis (vert/horz independently) via
//! `maximized_rect`. In `LayoutKind::Column` a tiled fullscreen is a ribbon
//! participant, not a pinned overlay (see `layout::FsCtx`); exclusive
//! `FullscreenPolicy::True` is always an overlay. Tiles underneath are still
//! computed unchanged, so exiting the overlay restores the workspace exactly.
//!
//! "Presented" means the rect the reconciler writes. It does not promise *when*
//! the server has processed it, nor anything about stacking relative to the
//! dock or other overlays.

use crate::layout::Placements;
use crate::types::{Monitor, Rect, State};

/// Rewrite `placements` in place, applying the presentation overlay for `mon`.
/// Precedence is `fullscreen > maximized`: `is_fullscreen_overlay()` rewrites
/// to `mon.screen` (border 0) and wins if both flags are set; otherwise
/// `presented_maximize` rewrites via `maximized_rect` (per-axis, workarea,
/// border 0). The stacking order among presented windows is decided by the
/// backend's `stack_overlay`, not here.
pub fn present_into(state: &State, mon: &Monitor, placements: &mut Placements) {
    for entry in placements.iter_mut() {
        let win = entry.0;
        let tile = entry.1;
        let Some(client) = state.clients.get(&win) else {
            continue;
        };
        // (target rect, target border). Fullscreen wins over maximized.
        let present_rect: Option<(Rect, u32)> = if client.is_fullscreen_overlay() {
            // A fullscreen window is a *participant of the scrolling ribbon*
            // (laid out by `core::layout`), not a pinned overlay, so it only
            // presents as an overlay in a non-`Column` layout, which has no
            // ribbon for it to join.
            //
            // The exception is `FullscreenPolicy::True` (games): that fullscreen
            // is exclusive by definition, covers the screen in *any* layout, and
            // is excluded from `fs_ctx` so it never joins the ribbon at all.
            Some((mon.screen, 0))
        } else if mon.ws().presented_maximize == Some(win) {
            // Per-axis maximize: `maximized_rect` only stretches the axes that
            // are actually on (a vertical-only maximize fills the workarea's
            // height but keeps its tile width), so `_NET_WM_STATE_MAXIMIZED_VERT`
            // no longer silently promotes to a full maximize.
            Some((maximized_rect(tile, mon.workarea, client), 0))
        } else {
            None
        };
        if let Some((rect, bw)) = present_rect {
            entry.1 = rect;
            entry.2 = bw;
        }
    }
}

/// [`present_into`] as a statement, for tests.
#[cfg(test)]
pub fn present(state: &State, mon: &Monitor, placements: &mut Placements) {
    present_into(state, mon, placements);
}

/// The workarea, clipped to the axes the client actually maximized on.
///
/// EWMH models vertical and horizontal maximization as two independent states,
/// so `_NET_WM_STATE_MAXIMIZED_VERT` alone must only stretch y/h — the
/// x/width stay at whatever the layout gave the tile. Collapsing both into one
/// "fill the workarea" rect (what a single `MAXIMIZED` flag forced) turned
/// every vertical maximize into a full one.
fn maximized_rect(tile: Rect, workarea: Rect, client: &crate::types::Client) -> Rect {
    let (x, w) = if client.is_maximized_h() {
        (workarea.x, workarea.w)
    } else {
        (tile.x, tile.w)
    };
    let (y, h) = if client.is_maximized_v() {
        (workarea.y, workarea.h)
    } else {
        (tile.y, tile.h)
    };
    Rect::new(x, y, w, h)
}
