//! Dock strut → workarea reservation.
//!
//! Reads `_NET_WM_STRUT_PARTIAL` (preferred, 12 CARDINAL) or `_NET_WM_STRUT`
//! (fallback, 4 CARDINAL) from dock windows and reserves the corresponding
//! screen regions. Reserved regions shrink the workarea used for tiled layout.
//!
//! # Protocol semantics
//!
//! Both properties start with `[left, right, top, bottom]`; `_PARTIAL` appends a
//! start/end span per edge along the perpendicular axis. One dock may reserve
//! several edges at once, so every non-zero edge is read — collapsing them
//! would drop a panel that reserves both `top` and `left`. All regions are
//! summed into a single `ReservedArea` (saturating add per edge), so two docks
//! on the same edge both take effect.
//!
//! # Monitor assignment
//!
//! `strut_monitor` attributes a dock by a point inside its reserved span
//! (the strut's perpendicular midpoint combined with the window centre), which
//! is what makes a partial-edge dock land on the monitor that actually shows
//! it. Failing that it falls back to the window-geometry centre, then to
//! monitor 0.
//!
//! # Camera retarget
//!
//! When a dock is added or removed the workarea changes, so `retarget_cameras`
//! recomputes `ideal_scroll` for every workspace of the affected monitor and
//! re-targets (does not snap) the camera: the scroll position eases into the
//! new workarea instead of teleporting.
//!
//! # Invariants
//!
//! - A dock's previous reservation is replaced, never accumulated.
//! - `retarget_cameras` runs *before* `arrange`, so the geometry `arrange`
//!   writes comes from the new camera target and not the stale one.
//! - `arrange` + `update_workarea` run after every strut change, so the layout
//!   and the published EWMH properties stay consistent with the dock.

use super::*;
use crate::core::layout::fs_ctx;

/// The span follows the four thicknesses, with one pair per edge in
/// left/right/top/bottom order. Compute in u64 before narrowing CARDINALs.
fn strut_monitor(monitors: &[Monitor], values: &[u32], center: (i32, i32)) -> usize {
    let containing = |(x, y)| monitors.iter().position(|m| m.screen.contains(x, y));
    if let Some(spans) = values.get(4..12) {
        for (edge, pair) in spans.chunks_exact(2).enumerate() {
            if values[edge] == 0 || pair[1] < pair[0] {
                continue;
            }
            let mid = (u64::from(pair[0]) + u64::from(pair[1])) / 2;
            let Ok(mid) = i32::try_from(mid) else {
                continue;
            };
            let point = if edge < 2 {
                (center.0, mid)
            } else {
                (mid, center.1)
            };
            if let Some(index) = containing(point) {
                return index;
            }
        }
    }
    containing(center).unwrap_or(0)
}

struct DockReservation {
    monitor: usize,
    edges: Vec<(Edge, u32)>,
}

impl WindowManager {
    /// Use a single snapshot of the strut for both thickness and attribution.
    fn read_strut(&self, win: Window) -> Option<DockReservation> {
        for (atom, size) in [
            (self.atoms.net_wm_strut_partial, 12),
            (self.atoms.net_wm_strut, 4),
        ] {
            let reply = self
                .conn
                .get_property(false, win, atom, AtomEnum::CARDINAL, 0, size)
                .ok()?
                .reply()
                .ok()?;
            if reply.type_ != u32::from(AtomEnum::CARDINAL) {
                continue;
            }
            let values: Vec<_> = reply.value32()?.collect();
            if values.len() < 4 {
                continue;
            }
            let edges = strut_edge(&values)?;
            let monitors = &self.engine.state.monitors;
            let monitor = if monitors.len() > 1 {
                let geom = self.conn.get_geometry(win).ok()?.reply().ok()?;
                let center = (
                    i32::from(geom.x) + i32::from(geom.width) / 2,
                    i32::from(geom.y) + i32::from(geom.height) / 2,
                );
                strut_monitor(monitors, &values, center)
            } else {
                0
            };
            return Some(DockReservation { monitor, edges });
        }
        None
    }

    /// The cached indices refer to the previous topology. Re-evaluate live
    /// docks before projecting any output, including docks on removed screens.
    pub(super) fn refresh_dock_reservations(&mut self) {
        let previous = std::mem::take(&mut self.docks);
        for monitor in &mut self.engine.state.monitors {
            monitor
                .reserved_regions
                .retain(|r| !previous.contains_key(&r.owner));
            monitor.recalc_geometry();
        }
        for win in previous.into_keys() {
            if let Some(dock) = self.read_strut(win) {
                self.engine.state.monitors[dock.monitor].set_reserved_regions(win, &dock.edges);
                self.docks.insert(win, dock.monitor);
            }
        }
    }

    /// Recompute each of `mon_idx`'s workspaces' camera target against the
    /// current workarea, using `target` (not `snap`) so the correction eases in
    /// through the normal camera path.
    ///
    /// Called after a strut change resizes the workarea. Without it the camera
    /// keeps its old pixel target while the ribbon re-lays-out at the new width,
    /// so the focused column drifts out of alignment and stays there until some
    /// later focus/grow command happens to call `ideal_scroll` itself — at
    /// which point the camera covers the whole accumulated gap in a single
    /// jump, which reads as a sudden bounce rather than a stale target.
    pub(super) fn retarget_cameras(&mut self, mon_idx: usize) {
        if mon_idx >= self.engine.state.monitors.len() {
            return;
        }
        // Split borrow of `State` so `clients` (for the fullscreen descriptor)
        // and `monitors` (the camera targets) can be read and written together.
        let State {
            clients, monitors, ..
        } = &mut self.engine.state;
        let screen = monitors[mon_idx].screen;
        let wa = monitors[mon_idx].workarea;
        let cfg = &self.engine.cfg;
        for ws in &mut monitors[mon_idx].workspaces {
            let fs = fs_ctx(clients, ws, screen);
            ws.camera
                .set_offset(ideal_scroll(ws, &cfg.layout(), wa, fs));
        }
    }

    /// Read `win`'s strut and, if it reserves space, register/refresh a
    /// `ReservedRegion` for it and re-arrange affected monitors.
    pub(super) fn apply_dock_strut(
        &mut self,
        win: Window,
    ) -> Result<(), Box<dyn std::error::Error>> {
        match self.read_strut(win) {
            Some(DockReservation { monitor: mi, edges }) => {
                if self.engine.state.monitors.is_empty() {
                    return Ok(());
                }
                self.engine.state.monitors[mi].set_reserved_regions(win, &edges);
                if let Some(old) = self.docks.insert(win, mi) {
                    if old != mi {
                        self.engine.state.monitors[old].remove_reserved_region(win);
                        self.retarget_cameras(old);
                        self.arrange(old)?;
                    }
                } else {
                    // Newly tracked dock: watch for later strut / destroy changes.
                    let _ = self.conn.change_window_attributes(
                        win,
                        &ChangeWindowAttributesAux::new()
                            .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
                    );
                }
                // Retarget the camera *before* projecting, so `arrange` writes
                // `client.geom` from the new (post-strut) scroll target — not the
                // stale one. Otherwise the dock change leaves geometry on the old
                // target until the next unrelated arrange (invariant: every
                // camera mutation must precede the projection).
                self.retarget_cameras(mi);
                self.arrange(mi)?;
                self.update_workarea()?;
            }
            _ => {
                // No (longer any) strut — drop a previous reservation if present.
                self.remove_dock(win)?;
            }
        }
        Ok(())
    }

    /// Remove any reservation owned by a dock window (on destroy/unmap or when
    /// its strut is cleared). Re-arranges the affected monitor.
    pub(super) fn remove_dock(&mut self, win: Window) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(mi) = self.docks.remove(&win) {
            if mi < self.engine.state.monitors.len() {
                self.engine.state.monitors[mi].remove_reserved_region(win);
                // Same ordering rule as `apply_dock_strut`: retarget before
                // projecting so the settled geometry follows the new target.
                self.retarget_cameras(mi);
                self.arrange(mi)?;
                self.update_workarea()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn right_and_bottom_use_their_own_spans_and_large_cardinals_do_not_wrap() {
        let monitors = [
            Monitor::new(Rect::new(0, 0, 800, 600), 1),
            Monitor::new(Rect::new(800, 0, 800, 600), 1),
            Monitor::new(Rect::new(0, 600, 800, 600), 1),
        ];
        let mut values = [0; 12];
        values[3] = 20;
        values[10..12].copy_from_slice(&[810, 1200]);
        assert_eq!(strut_monitor(&monitors, &values, (10, 50)), 1);
        values[3] = 0;
        values[1] = 10;
        values[6..8].copy_from_slice(&[610, 1100]);
        assert_eq!(strut_monitor(&monitors, &values, (10, 50)), 2);
        values[6..8].copy_from_slice(&[u32::MAX - 1, u32::MAX]);
        assert_eq!(strut_monitor(&monitors, &values, (850, 50)), 1);
    }

    // The reservation pipeline is the one place where a value the window manager
    // never authored reaches geometry the layout then presents:
    //
    //     _NET_WM_STRUT[_PARTIAL] CARDINALs -> strut_edge -> ReservedRegion[]
    //         -> ReservedArea -> Monitor::workarea -> every tiled rect
    //
    // Any window may publish those CARDINALs, so every field is drawn from the
    // full X11 range here. The guards only matter for values no honest dock
    // sends (a wrapped sum, a coordinate pushed past the screen), so a strategy
    // that only produced plausible panel sizes would test nothing.

    /// A monitor's screen geometry as a backend reports it. The origin spans
    /// the full signed range — a virtual desktop genuinely places an output at
    /// a negative or extreme `x`/`y` — while the extent is a `RandR` 16-bit
    /// dimension: an output wider than that cannot be described by the protocol
    /// at all, so it is not part of the hostile domain. The untrusted input here
    /// is the dock's strut, not the screen it is subtracted from.
    fn arb_screen() -> impl Strategy<Value = Rect> {
        (any::<i32>(), any::<i32>(), 0u32..=65_535, 0u32..=65_535)
            .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
    }

    /// One dock's strut: the `[left, right, top, bottom]` prefix both
    /// `_NET_WM_STRUT` and `_NET_WM_STRUT_PARTIAL` start with.
    type Strut = [u32; 4];

    fn arb_strut() -> impl Strategy<Value = Strut> {
        prop::array::uniform4(any::<u32>())
    }

    /// The workarea contract every reservation must leave behind: inside the
    /// screen it is subtracted from, never larger than it, and never inverted.
    /// A zero extent is *not* a failure — a strut that covers the whole screen
    /// legitimately leaves no usable area, and the arrangement pass is what
    /// clamps what it presents.
    fn assert_workarea_inside_screen(m: &Monitor, what: &str) {
        let screen = m.screen;
        let wa = m.workarea;
        assert!(
            wa.x >= screen.x && wa.y >= screen.y,
            "{what}: workarea {wa:?} starts outside screen {screen:?}"
        );
        assert!(
            wa.w <= screen.w && wa.h <= screen.h,
            "{what}: workarea {wa:?} is larger than screen {screen:?}"
        );
        assert!(
            wa.right() <= screen.right() && wa.bottom() <= screen.bottom(),
            "{what}: workarea {wa:?} runs past screen {screen:?}"
        );
        assert!(
            wa.right() >= wa.x && wa.bottom() >= wa.y,
            "{what}: workarea {wa:?} is inverted"
        );
    }

    proptest! {
        /// The headline boundary: whatever CARDINALs a dock publishes, the
        /// workarea the layout is handed stays a valid geometry anchored inside
        /// the screen it is derived from. A workarea pushed outside its screen
        /// is not a cosmetic problem — every tiled rect is computed from it, so
        /// windows land off the desktop (or on another monitor's area), and an
        /// unbounded sum wraps into a huge `w` that no client can be configured
        /// with.
        ///
        /// Docks are applied one after another because that is the real
        /// lifecycle: a second dock lands on a monitor whose workarea has
        /// already been narrowed by the first, and its struts must be bounded
        /// against that state too.
        #[test]
        fn hostile_struts_never_escape_the_monitor(
            screen in arb_screen(),
            docks in prop::collection::vec(arb_strut(), 0..=4),
        ) {
            let mut m = Monitor::new(screen, 1);
            for (i, strut) in docks.iter().enumerate() {
                // The exact path `apply_dock_strut` walks: the property's
                // CARDINALs through the shared parse, into the reservation list.
                if let Some(regions) = strut_edge(strut) {
                    m.set_reserved_regions(0x2000 + i as WindowId, &regions);
                }
                assert_workarea_inside_screen(&m, &format!("screen {screen:?} + docks {docks:?}"));
            }
        }

        /// A dock may reserve several edges at once, and every one of them must
        /// survive: dropping an edge silently lets a panel overlap the tiles it
        /// was reserving space for, with nothing in the layout to notice. So the
        /// parse is total — one entry per non-zero edge, carrying that edge's own
        /// thickness — and "nothing reserved" is signalled, not an empty list.
        #[test]
        fn every_nonzero_strut_edge_reaches_the_reservation(
            strut in arb_strut(),
        ) {
            let (left, right, top, bottom) = (strut[0], strut[1], strut[2], strut[3]);
            let edges = strut_edge(&strut);
            let expected = [
                (Edge::Top, top),
                (Edge::Bottom, bottom),
                (Edge::Left, left),
                (Edge::Right, right),
            ];
            if left == 0 && right == 0 && top == 0 && bottom == 0 {
                prop_assert!(
                    edges.is_none(),
                    "an all-zero strut must reserve nothing, got {:?}",
                    edges
                );
                return Ok(());
            }
            let edges = edges.expect("a non-zero strut must reserve at least one edge");
            prop_assert_eq!(
                edges.len(),
                expected.iter().filter(|(_, t)| *t > 0).count(),
                "one entry per reserved edge, no extras: {:?}",
                edges
            );
            for (edge, thickness) in expected {
                if thickness > 0 {
                    prop_assert!(
                        edges.contains(&(edge, thickness)),
                        "{:?} strut of {} was dropped: {:?}",
                        edge,
                        thickness,
                        edges
                    );
                } else {
                    prop_assert!(
                        !edges.iter().any(|(e, _)| *e == edge),
                        "{:?} reserved a zero thickness: {:?}",
                        edge,
                        edges
                    );
                }
            }
        }

        /// A dock's reservation is *replaced*, never accumulated: a dock that
        /// changes its strut (or is re-read with the same values) must not
        /// slowly eat the screen, and a dock that goes away must give the whole
        /// screen back. Forgetting a dock nobody tracked is not an error — the
        /// unmanage path races map and destroy events.
        #[test]
        fn a_docks_reservation_is_replaced_and_fully_released(
            screen in arb_screen(),
            first in arb_strut(),
            second in arb_strut(),
            other in arb_strut(),
        ) {
            let mut m = Monitor::new(screen, 1);
            let owner: WindowId = 0x3000;
            let other_owner: WindowId = 0x3001;

            let a = strut_edge(&first);
            let b = strut_edge(&second);
            let o = strut_edge(&other);
            let Some(a) = a else { return Ok(()) };
            m.set_reserved_regions(owner, &a);
            let after_first = m.workarea;

            // Re-read of the same strut (property change, rescan) and a
            // genuine change of strut: neither may stack on the previous one.
            m.set_reserved_regions(owner, &a);
            prop_assert_eq!(m.workarea, after_first, "a re-read strut was accumulated");
            if let Some(b) = &b {
                m.set_reserved_regions(owner, b);
                assert_workarea_inside_screen(&m, "replaced reservation");
            }

            // Another dock stacks with this one; the collapsed totals are the
            // saturating per-edge sum, so no sum can wrap round into a
            // *smaller* reservation than the docks asked for.
            if let Some(o) = &o {
                m.set_reserved_regions(other_owner, o);
                // The owner's live reservation is the replacement, not both.
                let live: Vec<(Edge, u32)> = match &b {
                    Some(b) => b.clone(),
                    None => a.clone(),
                };
                let all = live.iter().chain(o.iter());
                for (edge, total) in [
                    (Edge::Top, m.reserved.top),
                    (Edge::Bottom, m.reserved.bottom),
                    (Edge::Left, m.reserved.left),
                    (Edge::Right, m.reserved.right),
                ] {
                    let sum = all
                        .clone()
                        .filter(|(e, _)| *e == edge)
                        .fold(0u32, |acc, (_, t)| acc.saturating_add(*t));
                    prop_assert_eq!(
                        total,
                        sum,
                        "{:?} collapsed to {}, expected {}",
                        edge,
                        total,
                        sum
                    );
                }
            }

            // Both docks leave: the screen is handed back in full.
            m.remove_reserved_region(owner);
            m.remove_reserved_region(other_owner);
            prop_assert!(
                !m.remove_reserved_region(0xDEAD),
                "forgetting an untracked dock must report nothing removed"
            );
            prop_assert_eq!(m.workarea, screen, "a departed dock kept screen space");
            prop_assert!(m.reserved.is_empty());
            prop_assert!(m.reserved_regions.is_empty());
        }

        /// Docks can only ever take space away: the workarea never grows while
        /// reservations accumulate, no matter how hostile the values are. A
        /// growing workarea would be a wrapped sum — a dock asking for
        /// `u32::MAX` pixels reserving *less* than one asking for 1.
        #[test]
        fn accumulating_docks_never_grow_the_workarea(
            screen in arb_screen(),
            docks in prop::collection::vec(arb_strut(), 0..=5),
        ) {
            let mut m = Monitor::new(screen, 1);
            let mut previous = m.workarea.area();
            for (i, strut) in docks.iter().enumerate() {
                if let Some(regions) = strut_edge(strut) {
                    m.set_reserved_regions(0x4000 + i as WindowId, &regions);
                }
                let now = m.workarea.area();
                prop_assert!(
                    now <= previous,
                    "workarea grew from {previous} to {now} px after dock {i} ({strut:?})"
                );
                previous = now;
                assert_workarea_inside_screen(&m, &format!("after dock {i} {strut:?}"));
            }
        }
    }
}
