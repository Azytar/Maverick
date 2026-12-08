use super::*;

/// One vertical stack in the scrolling ribbon (`Workspace::columns`).
///
/// Each column holds one or more windows stacked top-to-bottom. Its `weight` is
/// its width as a fraction of the workarea width, independent of every other
/// column — weights do not sum to 1.0. That is what makes the layout a true
/// scrolling ribbon rather than fit-to-screen: adding, growing, or removing a
/// column never resizes its neighbours, the total width simply grows or
/// shrinks, and `Camera` scrolls to keep the focused column in view. Coordinates
/// are always derived from `(col_x + scroll, row_y)` and never stored mutably,
/// so no drift can accumulate.
///
/// # Ownership
///
/// Owned by `Workspace::columns`. Windows are referenced by `WindowId` and must
/// also exist in `State::clients` (checked by `State::check_invariants`).
///
/// # Invariants
///
/// - `weight` is finite and within `[0.05, 1.0]`; repaired by
///   `Workspace::repair_degenerate_column_widths`, and kept inside the band by
///   `band_weight` on every path that derives a weight from another one.
/// - `focused < windows.len()` when non-empty.
#[derive(Debug, Clone)]
pub struct Column {
    /// Windows top-to-bottom in this column.
    pub windows: Vec<WindowId>,
    /// This column's width as a fraction of the workarea width.
    pub weight: f32,
    /// Index into `windows` that has focus within this column.
    pub focused: usize,
}

/// The documented `Column::weight` band (crate invariant F), in one place: the
/// lower bound keeps a column usable after a chain of splits, the upper one is
/// the full workarea width.
pub(super) const MIN_COLUMN_WEIGHT: f32 = 0.05;
pub(super) const MAX_COLUMN_WEIGHT: f32 = 1.0;

/// Clamp a *derived* weight — one computed from another column's weight, as the
/// split does — into the documented band, the way the paths that take a weight
/// from the caller already do.
///
/// A non-finite weight cannot come out of the arithmetic that produces these
/// (a finite source weight times a finite ratio is finite), so this only has to
/// bound the two ends; `NaN` is mapped to the floor anyway, because
/// `f32::clamp` returns `NaN` unchanged and a poisoned width is exactly what
/// `Workspace::repair_degenerate_column_widths` and `add_tiled` exist to keep out of the tree.
#[inline]
pub(super) fn band_weight(weight: f32) -> f32 {
    if weight.is_nan() {
        return MIN_COLUMN_WEIGHT;
    }
    weight.clamp(MIN_COLUMN_WEIGHT, MAX_COLUMN_WEIGHT)
}

impl Column {
    /// Create a column with the given workarea-fraction `weight`.
    pub fn new(weight: f32) -> Self {
        Column {
            weight,
            ..Default::default()
        }
    }
    /// Focused window in this column, if any.
    pub fn focused_win(&self) -> Option<WindowId> {
        self.windows.get(self.focused).copied()
    }
}

impl Default for Column {
    fn default() -> Self {
        Self {
            windows: Vec::new(),
            weight: 1.0,
            focused: 0,
        }
    }
}
