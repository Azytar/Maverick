//! Layout-policy parameters the geometry engine needs.
//!
//! The application owns the full configuration (`Cfg`: keybinds, rules,
//! colours, backend options) and projects the layout-relevant fields into a
//! [`LayoutConfig`] before calling the domain. The geometry code therefore
//! depends on a small cohesive value, not on the parser or the application.

use crate::types::RibbonAlignment;

/// Smallest overview scale the layout will ever present.
pub const ALPHA_MIN: f32 = 0.05;

/// Overview entry scale used when the focused tile fits at the design point.
pub const DEFAULT_OVERVIEW_SCALE: f32 = 0.76;

/// Every configuration input read by the layout and presentation algorithms.
///
/// A new field here is a deliberate widening of the domain's configuration
/// contract; everything else in the application `Cfg` stays outside.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutConfig {
    /// Uniform border width around tiled windows.
    pub border_w: u32,
    /// Gap between windows within a column and between columns.
    pub gaps_inner: u32,
    /// Gap at the screen edges.
    pub gaps_outer: u32,
    /// Collapse gaps when a workspace shows exactly one tiled window.
    pub smart_gaps: bool,
    /// Width of a freshly created column as a fraction of the workarea.
    pub column_width: f32,
    /// Extra fraction the focused column expands by, `0.0` disables it.
    pub accordion_boost: f32,
    /// Floor for the Overview entry scale.
    pub overview_min_scale: f32,
    /// Overview entry scale target.
    pub overview_scale: f32,
    /// Experimental STILLPOINT camera policy: keep the camera when the
    /// focused column is already visible instead of re-centering it.
    /// `false` preserves the historical Scroll behavior.
    pub stillpoint: bool,
    /// Where a ribbon shorter than the viewport is placed. Ignored while the
    /// ribbon is longer, because the camera then decides the position.
    pub ribbon_alignment: RibbonAlignment,
}

/// Configuration the pure command/domain layer may read.
///
/// This is deliberately smaller than the application configuration: commands
/// decide layout and window policy, but do not parse TOML, know keybindings, or
/// see appearance/backend settings. The application projects its own `Cfg` into
/// this value at the boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DomainConfig {
    /// Geometry and presentation policy. Column width is
    /// [`LayoutConfig::column_width`] and is not duplicated here.
    pub layout: LayoutConfig,
}

impl DomainConfig {
    /// The layout policy carried by this domain configuration.
    pub fn layout(&self) -> LayoutConfig {
        self.layout
    }
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            border_w: 0,
            gaps_inner: 4,
            gaps_outer: 8,
            smart_gaps: false,
            column_width: 0.6,
            accordion_boost: 0.0,
            overview_min_scale: 0.25,
            overview_scale: DEFAULT_OVERVIEW_SCALE,
            stillpoint: false,
            ribbon_alignment: RibbonAlignment::Center,
        }
    }
}
