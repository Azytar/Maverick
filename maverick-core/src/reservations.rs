//! Project desktop-edge strips onto individual outputs before deriving the
//! rectangular workarea. All arithmetic uses signed, widened coordinates.

use crate::{Edge, Rect};

/// Depth measured from a desktop edge and an inclusive span along that edge.
/// An absent span covers the full edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReservationRegion {
    /// Origin of the strip.
    pub edge: Edge,
    /// Absolute inward depth in pixels.
    pub depth: u32,
    /// Inclusive coordinates along the perpendicular axis.
    pub span: Option<(u32, u32)>,
}

/// Dimensions of the root coordinate space, independent of output order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkareaResolver {
    /// Root width in pixels.
    pub width: u32,
    /// Root height in pixels.
    pub height: u32,
}

impl WorkareaResolver {
    /// Resolve a strip's intersection with a screen to a local inset.
    /// A screen offset from the desktop edge consumes part of the depth.
    /// A reversed span, a zero depth or a disjoint region contributes nothing.
    pub fn project(&self, screen: Rect, region: ReservationRegion) -> Option<(Edge, u32)> {
        let (x, y) = (i64::from(screen.x), i64::from(screen.y));
        let (w, h) = (i64::from(screen.w), i64::from(screen.h));
        let (offset, extent, start, end) = match region.edge {
            Edge::Left => (x, w, y, y + h),
            Edge::Right => (i64::from(self.width) - x - w, w, y, y + h),
            Edge::Top => (y, h, x, x + w),
            Edge::Bottom => (i64::from(self.height) - y - h, h, x, x + w),
        };
        if let Some((first, last)) = region.span {
            if first > last || i64::from(last) < start || i64::from(first) >= end {
                return None;
            }
        }
        if region.depth == 0 || offset + extent <= 0 || start >= end {
            return None;
        }
        let local = (i64::from(region.depth) - offset).clamp(0, extent);
        (local > 0).then_some((region.edge, local as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROOT: WorkareaResolver = WorkareaResolver {
        width: 2304,
        height: 1024,
    };

    #[test]
    fn lower_resolution_output_consumes_the_gap_before_the_panel() {
        let panel = ReservationRegion {
            edge: Edge::Bottom,
            depth: 306,
            span: Some((1280, 2303)),
        };
        assert_eq!(
            ROOT.project(Rect::new(1280, 0, 1024, 768), panel),
            Some((Edge::Bottom, 50))
        );
        assert_eq!(ROOT.project(Rect::new(0, 0, 1280, 1024), panel), None);
    }

    #[test]
    fn inclusive_boundary_can_reserve_one_pixel_on_each_output() {
        let mut panel = ReservationRegion {
            edge: Edge::Top,
            depth: 24,
            span: Some((1279, 1280)),
        };
        let left = Rect::new(0, 0, 1280, 1024);
        let right = Rect::new(1280, 0, 1024, 768);
        for screen in [left, right] {
            assert_eq!(ROOT.project(screen, panel), Some((Edge::Top, 24)));
        }
        panel.span = Some((1280, 1279));
        assert_eq!(ROOT.project(right, panel), None);
        panel.span = Some((1280, u32::MAX));
        assert_eq!(ROOT.project(left, panel), None);
        assert_eq!(ROOT.project(right, panel), Some((Edge::Top, 24)));
    }

    #[test]
    fn every_edge_subtracts_the_corresponding_origin_and_clips_depth() {
        let m = Rect::new(100, 30, 2000, 900);
        for (edge, gap, extent) in [
            (Edge::Left, 100, 2000),
            (Edge::Top, 30, 900),
            (Edge::Right, 204, 2000),
            (Edge::Bottom, 94, 900),
        ] {
            let region = |depth| ReservationRegion {
                edge,
                depth,
                span: None,
            };
            assert_eq!(ROOT.project(m, region(gap)), None);
            assert_eq!(ROOT.project(m, region(gap + 12)), Some((edge, 12)));
            assert_eq!(ROOT.project(m, region(u32::MAX)), Some((edge, extent)));
        }
    }
}
