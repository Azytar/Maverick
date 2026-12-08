/// 1D scroll camera for the ribbon layout.
///
/// A single scroll offset in px. The ribbon scrolls by writing this number and
/// re-projecting; there is no interpolation, no velocity and no frame loop, so
/// `position` is the geometry rather than a value chasing it.
///
/// # Invariants
///
/// - `position` is finite. Every mutator refuses a non-finite value, so a
///   poisoned camera cannot reach a `ConfigureWindow` or a hit-test.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    /// Scroll offset in px.
    pub position: f32,
}

impl Camera {
    /// Create a camera parked at `pos`.
    pub fn new(pos: f32) -> Self {
        Self {
            position: if pos.is_finite() { pos } else { 0.0 },
        }
    }

    /// Move the ribbon to `target`. A non-finite value is refused and the
    /// current offset is kept, so one poisoned calculation cannot scroll the
    /// desktop into the void.
    pub fn set_offset(&mut self, target: f32) {
        if target.is_finite() {
            self.position = target;
        }
    }

    /// Deprecated alias for [`Self::set_offset`].
    #[deprecated(note = "use Camera::set_offset")]
    pub fn retarget(&mut self, target: f32) {
        self.set_offset(target);
    }

    /// Park the camera at `pos`, mapping a non-finite value to `0.0` rather
    /// than keeping the old offset. Used where a settled value is required and
    /// there is no previous offset worth preserving.
    pub fn snap(&mut self, pos: f32) {
        self.position = if pos.is_finite() { pos } else { 0.0 };
    }
}

/// Focus pointer within a workspace's column tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Focus {
    /// Index of the focused column in `Workspace::columns`.
    pub column_idx: usize,
}
