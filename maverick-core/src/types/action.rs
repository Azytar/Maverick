use super::*;

/// Navigation / movement direction for focus and column operations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dir {
    /// Next in MRU / tiling order.
    Next,
    /// Previous in MRU / tiling order.
    Prev,
    /// Left (previous column).
    Left,
    /// Right (next column).
    Right,
    /// Up (previous row within a column).
    Up,
    /// Down (next row within a column).
    Down,
}

/// Workspace layout kind, as reported over the control socket and set through
/// `Action::SetLayout`. The scrolling column ribbon is the only layout that
/// exists; it is an enum because that tag is part of the wire vocabulary a
/// second layout would extend, not because arrangement is dispatched through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutKind {
    /// Scrolling column ribbon (niri-style).
    Column,
}

/// Workspace viewport display mode — a *display-state* axis of the workspace,
/// orthogonal to both window fullscreen (`WinFlags::FULLSCREEN`, an EWMH window
/// state) and the Overview navigation viewport. `Zoomed` enlarges the ribbon
/// (`alpha > 1` in `core::layout::ribbon_geom`) so a column can be inspected up
/// close, and `Action::PageSnap` then scrolls the camera by one screen-width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewportMode {
    /// Normal (1.0) viewport.
    #[default]
    Normal,
    /// Zoomed-in viewport for inspection.
    Zoomed,
}

/// WM command dispatched from keybindings or IPC. Pure intent — the core
/// decides placement/focus; the backend applies geometry/focus to X11.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Spawn an external command.
    Spawn(Vec<String>),
    /// Kill the focused window.
    Kill,
    /// Focus movement in `Dir`.
    FocusDir(Dir),
    /// Move focused window/column in `Dir`.
    MoveDir(Dir),
    /// Toggle floating for the focused window.
    ToggleFloat,
    /// Toggle fullscreen for the focused window.
    ToggleFullscreen,
    /// Focus one specific window, rather than the monitor's focused one.
    ///
    /// Exists for external control (`maverickctl window focus <id>`): without
    /// it a tool could only ever move the focus that happened to be where the
    /// user was already looking, which is a different request from "focus
    /// *this* window".
    FocusWindow(WindowId),
    /// Move one specific window in a direction, rather than the focused one.
    MoveWindow(Dir, WindowId),
    /// Move one specific window to a zero-based View index on its monitor.
    MoveWindowToView(WindowId, usize),
    /// Close one specific window.
    CloseWindow(WindowId),
    /// Toggle floating for one specific window, rather than the focused one.
    ToggleFloatWindow(WindowId),
    /// Toggle fullscreen for one specific window.
    ToggleFullscreenWindow(WindowId),
    /// Set fullscreen for one specific window to an explicit state.
    SetFullscreenWindow(WindowId, bool),
    /// Grow or shrink the tiled column containing one specific window.
    GrowColumnWindow(WindowId, i32),
    /// Set the geometry of one floating window in root coordinates.
    SetWindowGeometry(WindowId, Rect),
    /// Grow or shrink the focused column by a fraction of the selected
    /// monitor's workarea width, e.g. `+10%`.
    ///
    /// The pixel form (`GrowCol`) cannot express "a tenth of what the user can
    /// see" without the caller knowing the workarea, and a caller that knew it
    /// would be reimplementing a layout decision inside a tool. A percentage is
    /// what a user means by "ten percent wider", and the conversion belongs
    /// next to the layout that owns the number.
    GrowColPct(f32),
    /// Toggle the maximized (workarea-filling, border 0) presentation state of
    /// the focused window. Like fullscreen, but it respects reserved regions and
    /// is only presented while the window is focused (the "peek" overlay in
    /// `core::present`), so it never steals the screen from a background window.
    ToggleMaximize,
    /// Leave fullscreen and both maximized axes without toggling normal windows.
    RestoreLayout,
    /// Set layout kind for the active workspace.
    SetLayout(LayoutKind),
    /// Grow/shrink the focused column by `i32` pixels.
    GrowCol(i32),
    /// Move the focused tile into the adjacent column in `Dir`.
    ConsumeWindow(Dir),
    /// Extract the focused tile into its own column on the `Dir` side.
    ExpelWindow(Dir),
    /// Grow/shrink the focused row's preferred height by a percentage of its
    /// current weight (`+10` grows, `-10` shrinks). Purely vertical: it never
    /// moves the horizontal camera.
    ResizeRow(f32),
    /// Restore the focused row's preferred height to the neutral default.
    ResetRowHeight,
    /// Give every row of the focused column the neutral default weight.
    EqualizeRows,
    /// Move focused window into a new column to the right.
    NewColumn,
    /// Merge the focused column into the previous one.
    CollapseColumn,
    /// Switch to workspace `n`.
    ///
    /// 0-based here, 1-based on the wire (`ArgKind::Ws`). Addresses a navigator
    /// *position*, which is what every existing consumer means by "workspace n";
    /// the mapping to the View's identity happens once, in the command.
    View(usize),
    /// Select the next View on the circular navigator (wraps to the first).
    ViewNext,
    /// Select the previous View on the circular navigator (wraps to the last).
    ViewPrev,
    /// Select the origin View — the explicit return point.
    ViewReturn,
    /// Append a new empty View on the selected monitor.
    ViewCreate,
    /// Drop View `n` from the selected monitor. Refused while it holds clients
    /// or when it is the monitor's final remaining View.
    ViewRemove(usize),
    /// Move focused window to workspace `n`.
    MoveToWs(usize),
    /// Focus monitor in `Dir`.
    FocusMon(Dir),
    /// Move focused window to monitor in `Dir`.
    MoveMon(Dir),
    /// Restart the WM (re-exec).
    Restart,
    /// Reload the current configuration without restarting clients.
    Reload,
    /// Quit the WM cleanly: the event loop stops and the normal teardown runs —
    /// clients are asked to close under one global budget, then `cleanup()`
    /// releases the X11/IPC resources before the process exits 0. Bound to
    /// `Mod4+Shift+Q` by default; also reachable over the control socket
    /// (`dispatch quit`) and from the TOML config.
    Quit,
    /// Toggle the Overview navigation viewport for the active workspace: the
    /// scale is fixed once, on entry, and navigation pans the viewport.
    ToggleOverview,
    /// Move the selection left/right while in Overview (enters Overview if not active).
    OverviewNav(Dir),
    /// Drop into the currently selected column, leaving Overview (scale back to 1.0).
    OverviewEnter,
    /// Enlarge/shrink the workspace viewport (zoom in/out). Positive `f32` zooms
    /// in, negative zooms out; enters `ViewportMode::Zoomed` and rescales
    /// `page_zoom` immediately. This is display state, not window fullscreen.
    ViewportZoom(f32),
    /// Scroll the camera by one screen-width in the given direction (a "page"
    /// of the zoomed ribbon). Reuses `ideal_scroll`/`camera` — no focus change.
    PageSnap(Dir),
}
