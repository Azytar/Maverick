/// Screen-aligned rectangle in pixel coordinates.
///
/// The authoritative rectangle type for the whole domain model. `x`/`y` are
/// `i32` because a window may legitimately sit partly off-screen during an
/// interactive move; `w`/`h` are `u32` so a degenerate size is unrepresentable
/// at the type level, and every producer clamps to at least 1px.
///
/// Coordinates are absolute X11 screen coordinates, so a secondary output can
/// have a non-zero `x`/`y` origin. The backend owns the real `xcb_window_t`
/// geometry and `_NET_FRAME_EXTENTS`; this type carries no X11 state.
///
/// # Invariants
///
/// - `w >= 1` and `h >= 1` for every arranged window, so X11 never receives a
///   zero-area rect (which the server silently drops).
/// - Hit-testing (pointer warp, input focus) and the projection read the same
///   values; any divergence would make a click land on the wrong window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    /// X coordinate of the top-left corner.
    pub x: i32,
    /// Y coordinate of the top-left corner.
    pub y: i32,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
}

impl Rect {
    /// Create a rect at `(x, y)` with size `w × h`.
    #[inline]
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
    /// True when point `(px, py)` lies inside `self` (half-open on right/bottom).
    ///
    /// Reads the saturated [`Self::right`] / [`Self::bottom`] edges, so a hostile
    /// `w`/`h` (a client-reported size, a `_NET_WM_STRUT` CARDINAL) can neither
    /// wrap the coordinate space nor report a point inside the rect as outside
    /// it. A rect whose far edge is past the coordinate limit simply saturates:
    /// every representable coordinate is then inside it, which is what the box
    /// it describes says.
    #[inline]
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    /// Area in pixels (`w * h` as `u64` to avoid `u32` overflow).
    #[inline]
    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }
    /// X coordinate of the right edge, `x + w`, saturated to the `i32` range.
    ///
    /// The sum is formed in `i64` and the *result* is saturated, never the
    /// operand. `w` spans the whole `u32` range while `x` is an `i32` screen
    /// coordinate, so `x + w` can leave the `i32` range in either direction;
    /// saturating keeps `contains` and `contains_rect` from wrapping a hostile
    /// extent around the coordinate space. Narrowing the *extent* first instead
    /// would also never wrap, but it would report an edge short of the real one
    /// for every rect whose origin is far enough left: a rect at `x = -2e9`
    /// that is `3e9` wide has a right edge of `+1e9`, which `i32` can express,
    /// while a helper that clamps `w` to `i32::MAX` first reports `+147 483 647`
    /// — two billion pixels of a real window treated as outside it, which the
    /// pointer hit-test, `State::mon_at` and the occlusion cull all read.
    #[inline]
    pub fn right(&self) -> i32 {
        (i64::from(self.x) + i64::from(self.w)).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
            as i32
    }
    /// True when `other` is entirely inside `self`. Used for occlusion culling:
    /// a window completely behind a single opaque window above it is hidden.
    #[inline]
    pub fn contains_rect(&self, other: Rect) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }
    /// Y coordinate of the bottom edge, `y + h`, saturated on the same terms as
    /// [`Self::right`].
    #[inline]
    pub fn bottom(&self) -> i32 {
        (i64::from(self.y) + i64::from(self.h)).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
            as i32
    }
}


#[cfg(test)]
mod rect_tests {
    use super::Rect;

    #[test]
    fn contains_rect_is_true_only_when_fully_inside() {
        let big = Rect::new(0, 0, 200, 200);
        let small = Rect::new(50, 50, 40, 40);
        assert!(big.contains_rect(small));
        assert!(!small.contains_rect(big));
        // Touching edges counts as contained.
        assert!(big.contains_rect(Rect::new(0, 0, 10, 10)));
        // Partial overlap is not containment.
        assert!(!big.contains_rect(Rect::new(150, 150, 100, 100)));
    }
}
