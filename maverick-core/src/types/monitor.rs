use super::*;

/// A single trackable reservation. `owner` identifies the source: external
/// docks use their window id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservedRegion {
    /// Reservation owner (external dock's `WindowId`).
    pub owner: WindowId,
    /// Edge the reservation pushes in from.
    pub edge: Edge,
    /// Thickness in px pushed in from `edge`.
    pub thickness: u32,
}

/// Collapsed per-edge reservation totals derived from a set of regions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReservedArea {
    /// Total reserved thickness on the top edge.
    pub top: u32,
    /// Total reserved thickness on the bottom edge.
    pub bottom: u32,
    /// Total reserved thickness on the left edge.
    pub left: u32,
    /// Total reserved thickness on the right edge.
    pub right: u32,
}

impl ReservedArea {
    /// Collapse trackable regions into per-edge totals. Reservations on the same
    /// edge stack: two docks that both reserve the top simply add up.
    pub fn from_regions(regions: &[ReservedRegion]) -> Self {
        let mut a = ReservedArea::default();
        for r in regions {
            let slot = match r.edge {
                Edge::Top => &mut a.top,
                Edge::Bottom => &mut a.bottom,
                Edge::Left => &mut a.left,
                Edge::Right => &mut a.right,
            };
            *slot = slot.saturating_add(r.thickness);
        }
        a
    }

    /// True when no edge reserves any space.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.top == 0 && self.bottom == 0 && self.left == 0 && self.right == 0
    }
}

/// One physical output. Owns its screen geometry, reservation-derived workarea,
/// workspace slots, and focus state.
///
/// # Ownership
///
/// The backend owns RandR/Xinerama detection and calls `Monitor::new` /
/// `recalc_geometry` / `reconcile_workspaces`; the core owns placement and
/// focus within. `screen` is authoritative from the backend; `workarea` is
/// always `screen` minus `reserved` (`ReservedArea::from_regions`).
///
/// # Invariants
///
/// - `workarea` is derived from `screen` and `reserved`; never set directly
///   except via `recalc_geometry`.
/// - `navigator.current` and `navigator.origin` both name an existing View in
///   `workspaces` whenever `workspaces` is non-empty (guaranteed by
///   `ViewNavigator::attach`/`detach` on every lifecycle change, and re-checked by
///   `State::check_invariants`). `ViewId`s are unique within this monitor.
/// - `focus_stack` contains no duplicates and only known clients.
#[derive(Debug, Clone)]
pub struct Monitor {
    /// Full screen rect from the backend (RandR/Xinerama).
    pub screen: Rect,
    /// Workarea rect (`screen` minus `reserved`; derived via `recalc_geometry`).
    pub workarea: Rect,
    /// Individual trackable reservations (one per external dock).
    pub reserved_regions: Vec<ReservedRegion>,
    /// Collapsed per-edge totals, derived from `reserved_regions`.
    pub reserved: ReservedArea,
    /// This monitor's Views, in navigator order. Existence and order live here;
    /// the [`ViewNavigator`] only names which of them is current and which is origin.
    pub workspaces: Vec<Workspace>,
    /// Navigation state: which View is current, which is the origin.
    pub view_navigator: ViewNavigator,
    /// Logically focused window on this monitor (WM intent; may be `None`).
    pub focused: Option<WindowId>,
    /// MRU focus stack for this monitor (most-recent last).
    pub focus_stack: Vec<WindowId>,
}

impl Monitor {
    /// Create a monitor with `screen` geometry and `n_tags` empty Views.
    ///
    /// `n_tags` is clamped to at least one, the same floor
    /// [`Self::reconcile_workspaces`] applies: a monitor with no View has no
    /// active View for [`Self::ws`] / [`Self::ws_mut`] to return, so the count
    /// cannot be honoured verbatim without making every later command path fail
    /// on a monitor the backend built correctly from a legal argument. The
    /// backend's RandR/Xinerama detection and session restore both reach this
    /// constructor, so the floor belongs here rather than at each call site.
    ///
    /// The first View minted becomes both the current and the origin View: the
    /// origin is the explicit return point, pinned where the session started on
    /// this monitor.
    pub fn new(screen: Rect, n_tags: usize) -> Self {
        let mut navigator = ViewNavigator::new();
        let workspaces = (0..n_tags.max(1))
            .map(|_| {
                let id = navigator.mint();
                navigator.attach(id);
                Workspace::new(id)
            })
            .collect();
        let mut m = Self {
            screen,
            workarea: screen,
            reserved_regions: Vec::new(),
            reserved: ReservedArea::default(),
            workspaces,
            view_navigator: navigator,
            focused: None,
            focus_stack: Vec::with_capacity(16),
        };
        m.recalc_geometry();
        m
    }

    /// ViewNavigator position of the active View.
    ///
    /// Clamps rather than panicking when the navigator points at nothing (hotplug
    /// / session restore can leave the list empty for one frame; callers repair it
    /// right after). Returns 0 for an empty list, which every caller pairs with a
    /// non-empty check.
    pub fn active_index(&self) -> usize {
        self.view_navigator
            .current_index(&self.workspaces)
            .unwrap_or(0)
            .min(self.workspaces.len().saturating_sub(1))
    }

    /// Active View (immutable). Clamps a stale pointer to the last View instead of
    /// panicking; panics only if there are zero Views, which violates the
    /// `reconcile_workspaces(max(1))` invariant.
    pub fn ws(&self) -> &Workspace {
        assert!(
            !self.workspaces.is_empty(),
            "Monitor::ws with zero workspaces (reconcile invariant broken)"
        );
        &self.workspaces[self.active_index()]
    }
    /// Active View (mutable). Same clamping contract as [`Self::ws`].
    pub fn ws_mut(&mut self) -> &mut Workspace {
        assert!(
            !self.workspaces.is_empty(),
            "Monitor::ws_mut with zero workspaces (reconcile invariant broken)"
        );
        let i = self.active_index();
        &mut self.workspaces[i]
    }
    /// Fallible accessors for callers that must handle an out-of-range
    /// pointer explicitly instead of relying on the clamp in `ws()`.
    pub fn try_ws(&self) -> Option<&Workspace> {
        self.workspaces.get(self.active_index())
    }
    pub fn try_ws_mut(&mut self) -> Option<&mut Workspace> {
        let i = self.active_index();
        self.workspaces.get_mut(i)
    }

    /// ViewNavigator position of `id`, or `None` when no such View exists.
    pub fn view_index(&self, id: ViewId) -> Option<usize> {
        self.view_navigator.index_of(&self.workspaces, id)
    }

    /// `ViewId` at navigator position `pos`.
    pub fn view_id(&self, pos: usize) -> Option<ViewId> {
        self.workspaces.get(pos).map(|w| w.id)
    }

    /// Select `id` as the active View. Returns `false` (leaving the monitor
    /// untouched) when `id` names no existing View, so a stale id can never be
    /// installed as current.
    pub fn goto_view(&mut self, id: ViewId) -> bool {
        self.view_navigator.goto(&self.workspaces, id)
    }

    /// Advance one step around the circular navigator. Purely logical and
    /// instantaneous — see [`ViewNavigator::next`].
    pub fn next_view(&mut self) -> bool {
        self.view_navigator.next(&self.workspaces)
    }

    /// Step one View backwards around the circular navigator — see
    /// [`ViewNavigator::previous`].
    pub fn previous_view(&mut self) -> bool {
        self.view_navigator.previous(&self.workspaces)
    }

    /// Select the origin View — see [`ViewNavigator::return_to_origin`].
    pub fn return_to_origin(&mut self) -> bool {
        self.view_navigator.return_to_origin(&self.workspaces)
    }

    /// Append a new empty View and return its id.
    ///
    /// The View is a pure logical container: no X11 window, pixmap or slot is
    /// created, and the current/origin View are left alone unless this is the
    /// first View (see [`ViewNavigator::attach`]).
    pub fn create_view(&mut self) -> ViewId {
        let id = self.view_navigator.mint();
        self.workspaces.push(Workspace::new(id));
        self.view_navigator.attach(id);
        id
    }

    /// Drop the View at navigator position `pos`, repairing `current`/`origin`.
    ///
    /// `pos` is the position **before** removal. Returns the removed View's id.
    ///
    /// This is the single place a View is destroyed, so `detach` is guaranteed to
    /// run and no deletion path can leave `current` or `origin` dangling.
    ///
    /// The View's *clients* are not touched here — a `Monitor` has no access to
    /// `State::clients`, and re-homing them needs both halves. Removal that
    /// actually destroys a populated View therefore goes through
    /// [`State::remove_view`], which does the whole job.
    pub fn remove_view_at(&mut self, pos: usize) -> Option<ViewId> {
        if pos >= self.workspaces.len() {
            return None;
        }
        let removed = self.workspaces[pos].id;
        self.workspaces.remove(pos);
        self.view_navigator.detach(&self.workspaces, removed, pos);
        Some(removed)
    }

    // Reservation mutations all go through these helpers so `reserved` and
    // `workarea` stay consistent with `reserved_regions`, the single source of
    // truth.

    /// Replace the single region owned by `owner`. `thickness == 0` removes it.
    pub fn set_reserved_region(&mut self, owner: WindowId, edge: Edge, thickness: u32) {
        self.reserved_regions.retain(|r| r.owner != owner);
        if thickness > 0 {
            self.reserved_regions.push(ReservedRegion {
                owner,
                edge,
                thickness,
            });
        }
        self.recalc_geometry();
    }

    /// Replace *every* region owned by `owner` with `regions`. One dock may
    /// reserve several edges at once (a panel plus a launcher), and calling
    /// `set_reserved_region` once per edge would erase the previous one, so all
    /// edges are written together. An empty list clears the owner.
    pub fn set_reserved_regions(&mut self, owner: WindowId, regions: &[(Edge, u32)]) {
        self.reserved_regions.retain(|r| r.owner != owner);
        for &(edge, thickness) in regions {
            if thickness > 0 {
                self.reserved_regions.push(ReservedRegion {
                    owner,
                    edge,
                    thickness,
                });
            }
        }
        self.recalc_geometry();
    }

    /// Remove any region owned by `owner`. Returns true if something was removed.
    pub fn remove_reserved_region(&mut self, owner: WindowId) -> bool {
        let before = self.reserved_regions.len();
        self.reserved_regions.retain(|r| r.owner != owner);
        let removed = self.reserved_regions.len() != before;
        if removed {
            self.recalc_geometry();
        }
        removed
    }

    /// Recompute `reserved` and `workarea` from `reserved_regions`.
    ///
    /// `reserved` is the per-edge collapse of `reserved_regions` and `workarea`
    /// is `screen` minus those totals, so the workarea is never larger than
    /// `screen` nor anchored outside it.
    ///
    /// `reserved_regions` carries untrusted thickness values (on X11, any
    /// window's `_NET_WM_STRUT[_PARTIAL]` CARDINALs) and `screen` comes from
    /// the backend, so no `u32` input may panic, wrap, or move the workarea
    /// away from the screen it is subtracted from. An edge total larger than
    /// the extent it pushes into collapses to that extent: the workarea is
    /// then empty and sits on the screen's own edge, which is a legitimate
    /// result (a strut can cover the whole screen) — the arrangement pass, not
    /// this one, is what clamps what it presents to a non-zero size.
    pub fn recalc_geometry(&mut self) {
        self.reserved = ReservedArea::from_regions(&self.reserved_regions);
        let r = self.reserved;
        // A total beyond the screen extent is meaningless and must be bounded
        // before it is used, or it can both wrap when summed with the opposite
        // edge and cast to a negative offset that moves the origin outwards.
        let left = r.left.min(self.screen.w);
        let right = r.right.min(self.screen.w);
        let top = r.top.min(self.screen.h);
        let bottom = r.bottom.min(self.screen.h);
        // The i32 origin is computed in i64 so a screen near the coordinate
        // limit cannot wrap the sum into a negative offset.
        let x = (i64::from(self.screen.x) + i64::from(left)).min(i64::from(i32::MAX)) as i32;
        let y = (i64::from(self.screen.y) + i64::from(top)).min(i64::from(i32::MAX)) as i32;
        let w = self.screen.w.saturating_sub(left.saturating_add(right));
        let h = self.screen.h.saturating_sub(top.saturating_add(bottom));
        self.workarea = Rect::new(x, y, w, h);
    }

    /// Grow or shrink the View list to match `n_tags`, preserving View state for
    /// the Views that survive. Growing appends fresh empty Views with newly minted
    /// ids; shrinking drops trailing Views (windows still assigned there are
    /// clamped to the last surviving View by the caller). `n_tags == 0` is
    /// clamped to 1: zero Views would make every subsequent `ws()` panic.
    ///
    /// Shrinking goes through [`ViewNavigator::detach`], so a `current` or `origin`
    /// pointing at a dropped View is repaired by the same deterministic rule as an
    /// explicit removal instead of the old bare clamp.
    pub fn reconcile_workspaces(&mut self, n_tags: usize) {
        let n_tags = n_tags.max(1);
        while self.workspaces.len() < n_tags {
            self.create_view();
        }
        while self.workspaces.len() > n_tags {
            let pos = self.workspaces.len() - 1;
            self.remove_view_at(pos);
        }
    }
}

#[cfg(test)]
mod reservation_tests {
    use super::*;

    fn mon() -> Monitor {
        Monitor::new(Rect::new(0, 0, 1920, 1080), 9)
    }

    /// Assert the standing workarea contract: `workarea` is `screen` minus the
    /// collapsed `reserved` totals, so it can never be larger than `screen` nor
    /// anchored outside it — whatever the reservations say.
    fn assert_workarea_inside_screen(m: &Monitor, what: &str) {
        let screen = m.screen;
        let wa = m.workarea;
        assert!(
            screen.contains_rect(wa),
            "{what}: workarea {wa:?} is not inside screen {screen:?}"
        );
        assert!(
            wa.w <= screen.w && wa.h <= screen.h,
            "{what}: workarea {wa:?} is larger than screen {screen:?}"
        );
        assert!(
            wa.x >= screen.x && wa.y >= screen.y,
            "{what}: workarea {wa:?} starts before screen {screen:?}"
        );
    }

    #[test]
    fn top_dock_reserves_top_only() {
        let mut m = mon();
        m.set_reserved_region(0x1001, Edge::Top, 22);
        assert_eq!(
            m.reserved,
            ReservedArea {
                top: 22,
                ..Default::default()
            }
        );
        assert_eq!(m.workarea, Rect::new(0, 22, 1920, 1058));
    }

    #[test]
    fn bottom_dock_reserves_bottom_only() {
        let mut m = mon();
        m.set_reserved_region(0x1001, Edge::Bottom, 30);
        assert_eq!(
            m.reserved,
            ReservedArea {
                bottom: 30,
                ..Default::default()
            }
        );
        assert_eq!(m.workarea, Rect::new(0, 0, 1920, 1050));
    }

    #[test]
    fn two_docks_stack_on_same_edge() {
        // Two top docks (22 + 40) both reserve the top edge.
        let mut m = mon();
        m.set_reserved_region(0x1001, Edge::Top, 22);
        m.set_reserved_region(0x1002, Edge::Top, 40);
        assert_eq!(m.reserved.top, 62);
        assert_eq!(m.workarea, Rect::new(0, 62, 1920, 1018));
    }

    #[test]
    fn removing_external_dock_restores_workarea() {
        let mut m = mon();
        let before = m.workarea;
        m.set_reserved_region(0x1001, Edge::Bottom, 40);
        assert_eq!(m.workarea, Rect::new(0, 0, 1920, 1040));
        assert!(m.remove_reserved_region(0x1001));
        assert_eq!(m.workarea, before);
        // Removing a non-existent owner is a no-op.
        assert!(!m.remove_reserved_region(0x9999));
    }

    #[test]
    fn left_and_right_docks_shrink_width() {
        let mut m = mon();
        m.set_reserved_region(0x1, Edge::Left, 50);
        m.set_reserved_region(0x2, Edge::Right, 60);
        assert_eq!(m.workarea, Rect::new(50, 0, 1810, 1080));
    }

    #[test]
    fn zero_thickness_region_is_removal() {
        let mut m = mon();
        m.set_reserved_region(0x1, Edge::Top, 40);
        assert_eq!(m.reserved.top, 40);
        m.set_reserved_region(0x1, Edge::Top, 0);
        assert_eq!(m.reserved.top, 0);
        assert!(m.reserved.is_empty());
    }

    #[test]
    fn b4_single_dock_reserves_multiple_edges() {
        // A dock may reserve several edges at once (panel + launcher). All must
        // be applied together, and re-registering must not lose the other edge:
        // `set_reserved_region` clears the owner's previous region, so the
        // per-edge form is only safe for owners that hold exactly one edge.
        let mut m = mon();
        m.set_reserved_regions(0x9001, &[(Edge::Top, 22), (Edge::Left, 50)]);
        assert_eq!(m.reserved.top, 22);
        assert_eq!(m.reserved.left, 50);
        assert_eq!(m.reserved_regions.len(), 2);
        // Refreshing with a different edge set replaces the whole owner.
        m.set_reserved_regions(0x9001, &[(Edge::Bottom, 30)]);
        assert_eq!(m.reserved.top, 0);
        assert_eq!(m.reserved.left, 0);
        assert_eq!(m.reserved.bottom, 30);
        assert_eq!(m.reserved_regions.len(), 1);
        // Empty list clears the owner entirely.
        m.set_reserved_regions(0x9001, &[]);
        assert!(m.reserved.is_empty());
        assert!(m.reserved_regions.is_empty());
    }

    /// A hostile dock (any window may set `_NET_WM_STRUT[_PARTIAL]` to any
    /// `u32`) must not be able to wrap the derived geometry: the workarea stays
    /// inside the screen and never grows past it, whatever the edges sum to.
    #[test]
    fn hostile_strut_values_never_escape_the_screen() {
        let screens = [
            Rect::new(0, 0, 1920, 1080),
            Rect::new(-1920, -1080, 1920, 1080),
            Rect::new(3840, 0, 1280, 1024),
            Rect::new(0, 0, 1, 1),
        ];
        let hostile: [&[(Edge, u32)]; 6] = [
            &[(Edge::Left, u32::MAX), (Edge::Right, u32::MAX)],
            &[(Edge::Top, u32::MAX), (Edge::Bottom, u32::MAX)],
            &[(Edge::Left, 3_000_000_000), (Edge::Right, 2_000_000_000)],
            &[(Edge::Top, u32::MAX), (Edge::Left, 1)],
            &[(Edge::Bottom, u32::MAX / 2), (Edge::Top, u32::MAX / 2)],
            &[(Edge::Right, u32::MAX)],
        ];
        for screen in screens {
            for regions in hostile {
                let mut m = Monitor::new(screen, 1);
                m.set_reserved_regions(0xFEED, regions);
                assert_workarea_inside_screen(&m, &format!("{screen:?} + {regions:?}"));
            }
        }
    }

    /// A reservation wider than the screen it pushes into (a stale dock after a
    /// resolution change, or a lying one) leaves no usable area: the workarea
    /// collapses onto the screen's own edge instead of past it.
    #[test]
    fn reservation_larger_than_the_screen_collapses_onto_its_edge() {
        // Exactly the screen height: empty workarea sitting on the bottom edge.
        let mut m = mon();
        m.set_reserved_region(0x1, Edge::Top, 1080);
        assert_eq!(m.workarea, Rect::new(0, 1080, 1920, 0));
        assert_workarea_inside_screen(&m, "top == screen height");

        // Beyond it, on both axes at once.
        let mut m = mon();
        m.set_reserved_regions(0x1, &[(Edge::Top, 5_000), (Edge::Left, 9_000)]);
        assert_eq!(m.workarea, Rect::new(1920, 1080, 0, 0));
        assert_workarea_inside_screen(&m, "struts beyond the screen");

        // The unclamped side is still subtracted normally.
        let mut m = mon();
        m.set_reserved_regions(0x1, &[(Edge::Left, 3_000), (Edge::Top, 30)]);
        assert_eq!(m.workarea, Rect::new(1920, 30, 0, 1050));
        assert_workarea_inside_screen(&m, "left beyond the screen, top within");
    }

    /// A screen whose origin sits near `i32::MAX` plus a reservation must not
    /// overflow the coordinate (debug builds would panic on it).
    #[test]
    fn screen_origin_near_i32_max_survives_a_reservation() {
        let screen = Rect::new(i32::MAX - 10, 0, 1920, 1080);
        let mut m = Monitor::new(screen, 1);
        m.set_reserved_regions(0x1, &[(Edge::Left, 100), (Edge::Top, 20)]);
        assert_eq!(m.workarea.w, 1820, "the reservation still subtracts");
        assert_eq!(m.workarea.h, 1060, "the reservation still subtracts");
        assert_workarea_inside_screen(&m, "origin at i32::MAX - 10");
    }
}
