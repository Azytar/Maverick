//! A mapped DOCK has a lifetime independent of its optional reservation.
//! Keep the original desktop-space strips through RandR changes and project
//! each edge onto every intersecting monitor. Actual panel geometry identifies
//! its stacking layer, including a visible panel that reserves no space.

use super::*;
use crate::core::layout::fs_ctx;
use maverick_core::reservations::{ReservationRegion, WorkareaResolver};
use x11rb::protocol::ErrorKind;

#[derive(Debug, PartialEq)]
struct Dock {
    bounds: Rect,
    regions: Vec<ReservationRegion>,
}

impl Dock {
    fn overlaps(&self, screen: Rect) -> bool {
        self.bounds.x < screen.right()
            && screen.x < self.bounds.right()
            && self.bounds.y < screen.bottom()
            && screen.y < self.bounds.bottom()
    }

    fn project(&self, root: WorkareaResolver, monitor: &mut Monitor, win: Window) {
        let regions: Vec<_> = self
            .regions
            .iter()
            .filter_map(|&r| root.project(monitor.screen, r))
            .collect();
        monitor.set_reserved_regions(win, &regions);
    }
}

/// Only mapped panels are members. Unmapping removes the entry even if the
/// X11 window survives and keeps modifying its properties in the background.
pub(super) struct DockRegistry {
    root: WorkareaResolver,
    mapped: BTreeMap<Window, Dock>,
}

impl DockRegistry {
    pub(super) fn new(screen: &Screen) -> Self {
        Self {
            root: WorkareaResolver {
                width: screen.width_in_pixels.into(),
                height: screen.height_in_pixels.into(),
            },
            mapped: BTreeMap::new(),
        }
    }

    pub(super) fn contains(&self, win: Window) -> bool {
        self.mapped.contains_key(&win)
    }

    pub(super) fn on_screen(&self, screen: Rect) -> Vec<Window> {
        self.mapped
            .iter()
            .filter(|(_, d)| d.overlaps(screen))
            .map(|(&w, _)| w)
            .collect()
    }

    pub(super) fn resize_root(&mut self, width: u16, height: u16) -> bool {
        let root = WorkareaResolver {
            width: width.into(),
            height: height.into(),
        };
        let changed = self.root != root;
        self.root = root;
        changed && !self.mapped.is_empty()
    }
}

const EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

fn decode_strut(values: &[u32]) -> Vec<ReservationRegion> {
    let spans = values.get(4..12);
    EDGES
        .into_iter()
        .zip(values)
        .enumerate()
        .filter(|(_, (_, depth))| **depth != 0)
        .map(|(i, (edge, &depth))| ReservationRegion {
            edge,
            depth,
            span: spans.map(|s| (s[2 * i], s[2 * i + 1])),
        })
        .collect()
}

impl WindowManager {
    // A notification can outlive its window. Only BadWindow means the
    // owner has gone. Propagate transport errors and unexpected replies.
    fn read_dock(
        &self,
        win: Window,
        bounds: Rect,
    ) -> Result<Option<Dock>, Box<dyn std::error::Error>> {
        for (atom, size) in [
            (self.atoms.net_wm_strut_partial, 12),
            (self.atoms.net_wm_strut, 4),
        ] {
            let reply = match self
                .conn
                .get_property(false, win, atom, AtomEnum::CARDINAL, 0, size)?
                .reply()
            {
                Ok(reply) => reply,
                Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Window => {
                    return Ok(None)
                }
                Err(e) => return Err(e.into()),
            };
            if reply.type_ != u32::from(AtomEnum::CARDINAL)
                || reply.format != 32
                || reply.value_len != size
                || reply.bytes_after != 0
            {
                continue;
            }
            let Some(words) = reply.value32() else {
                continue;
            };
            // A valid all-zero PARTIAL is an explicit release, even when
            // an older legacy property remains on the window.
            return Ok(Some(Dock {
                bounds,
                regions: decode_strut(&words.collect::<Vec<_>>()),
            }));
        }
        Ok(Some(Dock {
            bounds,
            regions: Vec::new(),
        }))
    }

    pub(super) fn track_dock(
        &mut self,
        win: Window,
        bounds: Rect,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.replace_dock(win, self.read_dock(win, bounds)?)
    }

    pub(super) fn apply_dock_strut(
        &mut self,
        win: Window,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(dock) = self.docks.mapped.get(&win) else {
            return Ok(());
        };
        self.track_dock(win, dock.bounds)
    }

    pub(super) fn move_dock(&mut self, win: Window, bounds: Rect) {
        let Some(dock) = self.docks.mapped.get_mut(&win) else {
            return;
        };
        if dock.bounds == bounds {
            return;
        }
        dock.bounds = bounds;
        // Geometry only changes stacking membership. A reservation moves
        // when the panel publishes new desktop-space coordinates.
        for mi in 0..self.engine.state.monitors.len() {
            self.stack_overlay(mi);
        }
    }

    pub(super) fn remove_dock(&mut self, win: Window) -> Result<(), Box<dyn std::error::Error>> {
        self.replace_dock(win, None)
    }

    fn replace_dock(
        &mut self,
        win: Window,
        next: Option<Dock>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.docks.mapped.get(&win) == next.as_ref() {
            return Ok(());
        }
        let old = match next {
            Some(dock) => self.docks.mapped.insert(win, dock),
            None => self.docks.mapped.remove(&win),
        };
        // Membership changes must be published even if no screen currently
        // intersects this panel (for example during output disconnection).
        self.stacking_dirty |= old.is_some() != self.docks.contains(win);
        let mut resized = false;
        for mi in 0..self.engine.state.monitors.len() {
            let monitor = &mut self.engine.state.monitors[mi];
            let before = monitor.workarea;
            let current = self.docks.mapped.get(&win);
            if let Some(dock) = current {
                dock.project(self.docks.root, monitor, win);
            } else {
                monitor.remove_reserved_region(win);
            }
            if before != monitor.workarea {
                self.retarget_cameras(mi);
                self.arrange(mi)?;
                resized = true;
            } else if old.as_ref().is_some_and(|d| d.overlaps(monitor.screen))
                != current.is_some_and(|d| d.overlaps(monitor.screen))
            {
                self.stack_overlay(mi);
            }
        }
        if resized {
            self.update_workarea()?;
        }
        Ok(())
    }

    pub(super) fn refresh_dock_reservations(&mut self) {
        for monitor in &mut self.engine.state.monitors {
            for (&win, dock) in &self.docks.mapped {
                dock.project(self.docks.root, monitor, win);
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn each_reserved_edge_keeps_its_own_span_even_with_missing_edges() {
        let regions = decode_strut(&[0, 17, 0, 28, 0, 0, 610, 1100, 0, 0, 810, 1200]);
        let root = WorkareaResolver {
            width: 1600,
            height: 1200,
        };
        assert_eq!(regions.len(), 2);
        let lower_right = Rect::new(800, 600, 800, 600);
        let upper_right = Rect::new(800, 0, 800, 600);
        assert_eq!(
            root.project(lower_right, regions[0]),
            Some((Edge::Right, 17))
        );
        assert_eq!(root.project(upper_right, regions[0]), None);
        assert_eq!(
            root.project(lower_right, regions[1]),
            Some((Edge::Bottom, 28))
        );
        assert_eq!(root.project(Rect::new(0, 600, 800, 600), regions[1]), None);
        let outside = decode_strut(&[0, 1, 0, 0, 0, 0, u32::MAX - 1, u32::MAX, 0, 0, 0, 0]);
        assert_eq!(root.project(upper_right, outside[0]), None);
    }

    fn strut_edge(values: &Strut) -> Option<Vec<(Edge, u32)>> {
        let regions = decode_strut(values);
        (!regions.is_empty()).then(|| regions.into_iter().map(|r| (r.edge, r.depth)).collect())
    }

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

            // A second owner's reservation shares the edge's origin.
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
                    let deepest = all
                        .clone()
                        .filter(|(e, _)| *e == edge)
                        .map(|(_, t)| *t).max().unwrap_or(0);
                    prop_assert_eq!(
                        total,
                        deepest,
                        "{:?} collapsed to {}, expected {}",
                        edge,
                        total,
                        deepest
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
