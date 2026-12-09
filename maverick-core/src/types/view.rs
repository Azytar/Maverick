use super::*;

/// Logical navigator over a monitor's Views: which View is **current**, which is
/// the **origin**, and how to move between them.
///
/// # Contract
///
/// The ViewNavigator is *state*, not a rendering abstraction. Every operation is
/// instantaneous and logical: it writes a [`ViewId`] and returns. There is no
/// animation state, no transition state, no interpolation, no timer, no frame
/// scheduling, no compositor dependency and no X11 call — a View is a logical
/// container of clients, not a window, a pixmap or a slot.
///
/// It deliberately knows **nothing** about `LayoutKind`. There is no
/// `match layout { .. }` here and none may be added: navigation must produce
/// the same answer whichever layout is installed, and the layout must never be
/// consulted to decide *which* View is current.
///
/// # Invariants
///
/// - `current` and `origin` are `Some` **exactly when at least one View
///   exists**, and then both name an existing View. This is what makes
///   [`Self::return_to_origin`] total: it can never select a deleted View.
/// - Both pointers are repaired on every lifecycle change ([`Self::attach`] /
///   [`Self::detach`]), so no operation below can leave a dangling identifier.
/// - Navigation refuses (`false`) when `views` is empty rather than inventing a
///   fallback; invalid state is surfaced by `State::check_invariants`, not
///   papered over here.
///
/// # Ownership
///
/// Existence and order of Views belong to `Monitor::workspaces`. The ViewNavigator is
/// handed that list and never stores a second copy — the position it navigates
/// over is derived on the call, so there is exactly one membership truth.
#[derive(Debug, Clone)]
pub struct ViewNavigator {
    /// The currently selected View.
    pub(super) current: Option<ViewId>,
    /// The explicit return point, pinned when the navigator was first populated.
    pub(super) origin: Option<ViewId>,
    /// Next never-reused id. Monotonic; only [`Self::mint`] advances it.
    pub(super) next_id: u32,
}

/// Compatibility alias for the former name of [`ViewNavigator`].
///
/// The alias keeps imports and type annotations compiling, but a field cannot
/// be aliased: `Monitor::carousel` is now `Monitor::view_navigator`. See
/// `docs/view-navigator-migration.md`.
pub type Carousel = ViewNavigator;

impl Default for ViewNavigator {
    fn default() -> Self {
        Self::new()
    }
}

/// The View that inherits navigator position `pos` once the View that used to sit
/// there is gone: the successor if there is one, otherwise the new tail.
///
/// # Why
///
/// Removing a View shifts every later View down by one, so "keep the same
/// position" is not a stable choice — it would silently jump the user to
/// whichever View happens to land there. The successor keeps the user where they
/// were looking, and the tail fallback is what makes removing the *last* View a
/// well-defined step backwards rather than a special case.
fn successor(views: &[Workspace], pos: usize) -> Option<ViewId> {
    views.get(pos).or_else(|| views.last()).map(|w| w.id)
}

impl ViewNavigator {
    /// A navigator with no Views: no current, no origin, next id 0.
    pub const fn new() -> Self {
        ViewNavigator {
            current: None,
            origin: None,
            next_id: 0,
        }
    }

    /// The currently selected View, or `None` when no View exists.
    pub const fn current(&self) -> Option<ViewId> {
        self.current
    }

    /// The return point. `Some` exactly when at least one View exists.
    pub const fn origin(&self) -> Option<ViewId> {
        self.origin
    }

    /// True when no View exists, i.e. `current`/`origin` are both `None`.
    pub const fn is_empty(&self) -> bool {
        self.current.is_none() && self.origin.is_none()
    }

    /// Mint the id of a newly created View: strictly increasing for the lifetime
    /// of this monitor and never reused.
    ///
    /// Minting only allocates the *identity*; it does not register a View. The
    /// caller pushes the View and then calls [`Self::attach`] so the pointers are
    /// repaired in one place.
    pub fn mint(&mut self) -> ViewId {
        let next = self
            .next_id
            .checked_add(1)
            .expect("ViewId space exhausted before a duplicate could be minted");
        let id = ViewId(self.next_id);
        self.next_id = next;
        id
    }

    /// Register `id` as an existing View after it was pushed onto `views`.
    ///
    /// A newly created View only takes over `current`/`origin` when it is the
    /// *first* one — that is the empty → non-empty transition. Creating a View
    /// while others exist must not move the user away from what they were looking
    /// at; membership changes and navigation are separate concerns.
    pub fn attach(&mut self, id: ViewId) {
        if self.current.is_none() {
            self.current = Some(id);
        }
        if self.origin.is_none() {
            self.origin = Some(id);
        }
    }

    /// Repair both pointers after the View that used to sit at navigator position
    /// `pos` was removed, where `removed` is its id and `views` is the list
    /// **after** removal.
    ///
    /// A pointer naming the removed View adopts `successor`; any other pointer
    /// is left alone (it still names an existing View, and its *position* simply
    /// shifted, which is why membership is keyed by id and not by index). Removing
    /// the last View defines the empty state explicitly: both pointers become
    /// `None` rather than dangling.
    ///
    /// `current` and `origin` are repaired independently, so removing the origin
    /// while sitting on a different View moves only the origin.
    pub fn detach(&mut self, views: &[Workspace], removed: ViewId, pos: usize) {
        if views.is_empty() {
            self.current = None;
            self.origin = None;
            return;
        }
        let fallback = successor(views, pos);
        if self.current == Some(removed) {
            self.current = fallback;
        }
        if self.origin == Some(removed) {
            self.origin = fallback;
        }
    }

    /// ViewNavigator position of the current View.
    pub fn current_index(&self, views: &[Workspace]) -> Option<usize> {
        views.iter().position(|w| Some(w.id) == self.current)
    }

    /// ViewNavigator position of `id`.
    pub fn index_of(&self, views: &[Workspace], id: ViewId) -> Option<usize> {
        views.iter().position(|w| w.id == id)
    }

    /// Select `id`. Returns `false` (leaving the navigator untouched) when `id`
    /// names no existing View, so a stale id can never become current.
    pub fn goto(&mut self, views: &[Workspace], id: ViewId) -> bool {
        if self.index_of(views, id).is_none() {
            return false;
        }
        self.current = Some(id);
        true
    }

    /// Advance one step around a circular navigator, so `next` of the last View is
    /// the first. Instantaneous: one pointer write, no transition state.
    ///
    /// Returns `false` when there is no View to move to (empty navigator, or a
    /// `current` that names no existing View — a broken invariant the caller is
    /// expected to have repaired).
    pub fn next(&mut self, views: &[Workspace]) -> bool {
        self.step(views, 1)
    }

    /// Step one View backwards around a circular navigator, so `previous` of the
    /// first View is the last. Same contract as [`Self::next`].
    pub fn previous(&mut self, views: &[Workspace]) -> bool {
        self.step(views, -1)
    }

    fn step(&mut self, views: &[Workspace], delta: isize) -> bool {
        let n = views.len();
        if n == 0 {
            return false;
        }
        let Some(i) = self.current_index(views) else {
            return false;
        };
        // Wrapping arithmetic in `isize` keeps a single expression for both
        // directions: `(i + 1) % n` and `(i + n - 1) % n` would each need their
        // own guard, and only the latter overflows `usize` when `i == 0`.
        let j = (i as isize + delta).rem_euclid(n as isize) as usize;
        self.current = Some(views[j].id);
        true
    }

    /// Select the origin.
    ///
    /// The containment check is the contract, not a defensive nicety: `origin` is
    /// repaired on every detach, so an origin that names no View is a broken
    /// invariant — and returning `false` here is what keeps
    /// `return_to_origin()` from ever selecting a deleted View.
    pub fn return_to_origin(&mut self, views: &[Workspace]) -> bool {
        let Some(origin) = self.origin else {
            return false;
        };
        if self.index_of(views, origin).is_none() {
            return false;
        }
        self.current = Some(origin);
        true
    }
}

/// One logical View on a monitor: the set of clients that belong together, plus
/// the presentation state that belongs to that set. Holds both tiled columns and
/// floating windows.
///
/// A View is *not* an X11 window: it owns no window, requests no pixmap, and
/// needs no compositor, rendering surface or slot window to exist. Creating one
/// is a pure logical transition.
///
/// # Ownership
///
/// Owned by `Monitor::workspaces`; every `WindowId` in `columns` or `floats`
/// also lives in `State::clients`, and `Client::workspace` must name this View's
/// `id`. `presented_maximize` is derived state kept in sync by
/// `State::sync_presented_maximize`.
///
/// # Invariants
///
/// - `id` is unique within the owning monitor and was minted by that monitor's
///   [`ViewNavigator`] (see [`ViewId`]).
/// - `focus.column_idx < columns.len()` when non-empty, and every
///   `Column::focused` is in range.
/// - `camera` is not the source of truth for geometry; arrangement derives
///   positions from it.
/// - `presented_maximize` (when `Some`) names a maximized client on this
///   View, and on the monitor's `focused` window while this is the active View.
/// - Membership is a property of this View alone: changing `layout` (or any
///   other field) never moves a client in or out of it.
#[derive(Debug, Clone)]
pub struct Workspace {
    /// Stable logical identity of this View. Never reused, never a position.
    pub id: ViewId,
    /// Tiled columns (scrolling ribbon). Floats are deliberately absent: they are
    /// excluded from tiled layout input by living here instead of in `columns`.
    pub columns: Vec<Column>,
    /// Focused column pointer.
    pub focus: Focus,
    /// Scroll camera (only meaningful in `LayoutKind::Column` / ribbon mode).
    pub camera: Camera,
    /// Floating windows on this View (excluded from column layout; `Client::geom`
    /// authoritative).
    pub floats: Vec<WindowId>,
    /// Layout mode for this specific View — independent of every other View.
    pub layout: LayoutKind,
    /// Overview (spatial-navigation viewport) mode active for this View.
    ///
    /// A flag plus the scale the mode was entered at. The scale is computed
    /// **once**, on entry (`layout::overview_entry_scale_for`), and the
    /// projection reads it back verbatim (`layout::view_alpha`): navigating
    /// between columns pans the camera, it never re-derives a smaller scale to
    /// fit the whole ribbon. The client count therefore shapes the *content*
    /// that can be scrolled through, never the scale of each navigation step.
    /// Leaving the mode restores the settled view (`1.0`) because the stored
    /// value is cleared on exit.
    pub overview: bool,
    /// The view scale Overview was entered at (`1.0` = full-size tiles).
    ///
    /// Written exactly once per Overview session, by the entering command, and
    /// read by the projection on every pass while `overview` is set. No
    /// navigation, resize, map or unmap path writes it: that single-writer rule
    /// is what keeps the scale fixed while the viewport moves. Entering at
    /// `1.0` would leave the desktop pixel-identical to the settled view, so
    /// the entry scale is a real reduction (`Cfg::overview_scale`,
    /// `layout::DEFAULT_OVERVIEW_SCALE`) and this field never holds it for an
    /// ordinary session. `1.0` outside Overview (the settled view projects at
    /// exactly `1.0`).
    pub overview_scale: f32,
    /// Logical client rectangles held while Overview projects their images.
    /// These are never sent to X11 with the view scale applied.
    pub overview_rects: HashMap<WindowId, (Rect, u32)>,
    /// Page-zoom factor (1.0 = no zoom, >1 = the ribbon is enlarged). Fed into
    /// `ribbon_geom`'s `alpha` so columns grow; there is deliberately no upper
    /// clamp (unlike Overview's lower one), so a value > 1 enlarges instead of
    /// shrinking.
    ///
    /// This is the single authority for viewport zoom: [`Self::viewport_mode`]
    /// is derived from it, so a restored snapshot cannot carry a mode that
    /// contradicts the factor it projects with.
    pub page_zoom: f32,
    /// The window currently presented as the **maximize** overlay on this
    /// View (`None` when no maximized window owns it). Explicitly stored
    /// rather than re-derived from `Monitor::focused` at every read site; kept
    /// in sync with the focused window's maximize flags by
    /// `State::sync_presented_maximize`. `Monitor::focused` itself stays purely
    /// "the logical focus".
    pub presented_maximize: Option<WindowId>,
}

impl Workspace {
    /// Create an empty View carrying `id`.
    pub fn new(id: ViewId) -> Self {
        Self {
            id,
            columns: Vec::new(),
            focus: Focus { column_idx: 0 },
            camera: Camera::new(0.0),
            floats: Vec::new(),
            layout: LayoutKind::Column,
            overview: false,
            overview_scale: 1.0,
            overview_rects: HashMap::new(),
            page_zoom: 1.0,
            presented_maximize: None,
        }
    }

    /// Viewport display mode, derived from [`Self::page_zoom`]: zoom-in is
    /// exactly a factor above 1.0. Orthogonal to `overview` and to window
    /// fullscreen.
    pub fn viewport_mode(&self) -> ViewportMode {
        if self.page_zoom > 1.0 {
            ViewportMode::Zoomed
        } else {
            ViewportMode::Normal
        }
    }

    /// True when no tiled columns and no floats.
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty() && self.floats.is_empty()
    }

    /// Focused window from the focused column, if any.
    pub fn focused_win(&self) -> Option<WindowId> {
        self.columns.get(self.focus.column_idx)?.focused_win()
    }

    /// True-scroll insert: the window becomes a sibling column to the RIGHT of
    /// the focused column (or the sole column when the workspace is empty), with
    /// width `column_width` — a fraction of the workarea, clamped to
    /// `[0.1, 1.0]`. The fraction is taken as given; callers pass
    /// `cfg.column_width` and no division happens here.
    pub fn add_tiled(&mut self, window: WindowId, column_width: f32) {
        // Sanitize: NaN fails `<= 0.0` and `clamp` passes NaN through,
        // poisoning the tree (debug invariant panics, release NaN geometry).
        let w = if !column_width.is_finite() || column_width <= 0.0 {
            1.0
        } else {
            column_width.clamp(0.1, 1.0)
        };
        if self.columns.is_empty() {
            let mut col = Column::new(1.0); // sole column owns the full workarea width
            col.windows.push(window);
            self.columns.push(col);
            self.focus.column_idx = 0;
        } else {
            let active = self.focus.column_idx.min(self.columns.len() - 1);
            let mut new_col = Column::new(w);
            new_col.windows.push(window);
            new_col.focused = 0;
            self.columns.insert(active + 1, new_col);
            self.focus.column_idx = active + 1;
        }
    }

    /// Guard against degenerate weights (zero/negative/NaN from float drift, a
    /// caller that never set one, or a hostile session restore). Columns are
    /// sized independently in the true-scroll model, so this never redistributes
    /// weight between them: it only gives a broken column a sane fallback width.
    pub fn repair_degenerate_column_widths(&mut self) {
        for col in &mut self.columns {
            if !col.weight.is_finite() || col.weight <= 0.0 {
                col.weight = 0.5;
            }
        }
    }

    /// Deprecated alias for [`Self::repair_degenerate_column_widths`].
    #[deprecated(note = "use Workspace::repair_degenerate_column_widths")]
    pub fn rebalance_weights(&mut self) {
        self.repair_degenerate_column_widths();
    }

    /// Locate `win` within the tiled tree and return `(column_idx, row_idx)`.
    /// Used by `State::remove_client` to re-derive the workspace focus pointer
    /// from the logical focus (`mon.focused`) after a window leaves the tree, so
    /// `ws.focus` can never be left pointing at a stale column/row.
    pub fn index_of_window(&self, win: WindowId) -> Option<(usize, usize)> {
        for (ci, col) in self.columns.iter().enumerate() {
            if let Some(ri) = col.windows.iter().position(|&w| w == win) {
                return Some((ci, ri));
            }
        }
        None
    }

    pub fn remove_window(&mut self, win: WindowId) {
        self.overview_rects.remove(&win);
        if let Some(fi) = self.floats.iter().position(|&w| w == win) {
            self.floats.remove(fi);
            return;
        }

        for col in &mut self.columns {
            if let Some(wi) = col.windows.iter().position(|&w| w == win) {
                let focused_row = col.focused;
                col.windows.remove(wi);
                if !col.windows.is_empty() {
                    match wi.cmp(&focused_row) {
                        std::cmp::Ordering::Less => {
                            // A row before the focused one was removed: the focused
                            // row shifts down by one, so the focus pointer must shift
                            // with it. Without this, `col.focused` would silently point
                            // at a *different* window in the same column.
                            col.focused = col.focused.saturating_sub(1);
                        }
                        std::cmp::Ordering::Equal => {
                            // The focused window itself was removed: clamp to the new
                            // tail. The exact window that takes its place is
                            // re-derived from `mon.focused` by `State::remove_client`.
                            col.focused = col.focused.min(col.windows.len() - 1);
                        }
                        std::cmp::Ordering::Greater => {}
                    }
                }
                break;
            }
        }

        self.cleanup_empty_columns();
    }

    /// Drop columns that no longer hold a window, keeping `focus.column_idx`
    /// pointing at the same column.
    pub fn cleanup_empty_columns(&mut self) {
        let target = self.focus.column_idx;
        // Every dropped column that sat strictly *before* the focused one shifts
        // that index down by one, so the pointer must shift by the same amount
        // and not merely be clamped: a bare clamp would leave focus on whatever
        // column happened to occupy the clamped index, which mis-centers the
        // camera (`ideal_scroll`) and lets `best_focus`/`focused_win` move focus
        // to a neighbour.
        //
        // The focused column can itself be among the dropped ones, and then the
        // count above misses it. `add_tiled` puts a new column at
        // `focus.column_idx + 1` and moves the focus onto it, so removing that
        // column — which is exactly what a float↔fullscreen round trip does —
        // drops the focused column and leaves the pointer one place too far
        // right. That is a drift rather than a clamp, so it survives the
        // `.min()` below and repeats on every use of the toggle: the camera ends
        // up centring a neighbour and `best_focus` names a window the user never
        // selected. Counting the focused column itself makes the pair symmetric,
        // so the pointer lands back on the column it started from.
        let focus_is_dropped = self
            .columns
            .get(target)
            .is_some_and(|c| c.windows.is_empty());
        let removed_before = self.columns[..target.min(self.columns.len())]
            .iter()
            .filter(|c| c.windows.is_empty())
            .count()
            + usize::from(focus_is_dropped);

        let had = self.columns.len();
        self.columns.retain(|col| !col.windows.is_empty());
        let dropped = had - self.columns.len();

        if self.columns.is_empty() {
            self.focus.column_idx = 0;
        } else {
            // Shift left by every dropped column that was before the focus, then
            // clamp defensively.
            let new_idx = target.saturating_sub(removed_before);
            self.focus.column_idx = new_idx.min(self.columns.len() - 1);
        }

        // Dropping a column leaves the survivors' weights short of 1.0, which is
        // harmless in the true-scroll model (each column's width is independent,
        // so the total simply shrinks). A non-finite or non-positive weight
        // would break geometry, so repair those. The survivors are deliberately
        // NOT re-normalized — see `repair_degenerate_column_widths`.
        if dropped > 0 {
            self.repair_degenerate_column_widths();
        }
    }

    /// Drag-and-drop-to-tile: insert `win` into column `ci` at `pos` and make it
    /// the focused row of that column. `pos` is clamped to the column length so
    /// an `append` (`pos == windows.len()`) is valid. Also points the
    /// workspace's focused column at `ci`. Pure (no X11) so the backend's
    /// `on_button_release` and the unit tests share one source of truth.
    pub fn drop_into_column(&mut self, ci: usize, win: WindowId, pos: usize) {
        if ci >= self.columns.len() {
            return;
        }
        let cws = &mut self.columns[ci];
        let pos = pos.min(cws.windows.len());
        cws.windows.insert(pos, win);
        cws.focused = pos;
        self.focus.column_idx = ci;
    }
}

/// Topology edits that move a single tile between columns.
///
/// Unlike [`Workspace::add_tiled`] / `CollapseColumn`, these preserve every
/// surviving column's width: only membership and row order change.
impl Workspace {
    /// Clear an Overview image, which describes the pre-edit topology and
    /// cannot be reused once rows are reordered.
    fn leave_overview_image(&mut self) {
        if self.overview {
            self.overview = false;
            self.overview_scale = 1.0;
            self.overview_rects.clear();
        }
    }

    /// Move `win` into the adjacent column in `dir`, just after that column's
    /// focused row. Returns `false` when there is no such neighbour.
    pub fn consume_window(&mut self, win: WindowId, dir: Dir) -> bool {
        let Some((source, _)) = self.index_of_window(win) else {
            return false;
        };
        let target = match dir {
            Dir::Left if source > 0 => source - 1,
            Dir::Right if source + 1 < self.columns.len() => source + 1,
            _ => return false,
        };
        // Resolve insertion before removing a column shifts its index.
        let row = (self.columns[target].focused + 1).min(self.columns[target].windows.len());
        let removed_column = self.columns[source].windows.len() == 1;
        self.remove_window(win);
        let target = target - usize::from(removed_column && source < target);
        self.columns[target].windows.insert(row, win);
        self.columns[target].focused = row;
        self.focus.column_idx = target;
        self.leave_overview_image();
        true
    }

    /// Extract `win` into its own column of `width` on the `dir` side.
    /// Refused when `win` is alone in its column or `dir` is not horizontal.
    pub fn expel_window(&mut self, win: WindowId, dir: Dir, width: f32) -> bool {
        let Some((source, _)) = self.index_of_window(win) else {
            return false;
        };
        if self.columns[source].windows.len() < 2 || !matches!(dir, Dir::Left | Dir::Right) {
            return false;
        }
        self.remove_window(win);
        let target = source + usize::from(dir == Dir::Right);
        let mut column = Column::new(band_weight(width));
        column.windows.push(win);
        self.columns.insert(target, column);
        self.focus.column_idx = target;
        self.leave_overview_image();
        true
    }
}
#[cfg(test)]
mod navigator_identity_tests {
    use super::*;

    #[test]
    #[should_panic(expected = "ViewId space exhausted")]
    fn mint_never_reuses_the_last_identifier() {
        let mut navigator = ViewNavigator::new();
        navigator.next_id = u32::MAX;
        let _ = navigator.mint();
    }
}
