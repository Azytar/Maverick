//! Effect vocabulary — the semantic contract between core and backend.
//!
//! `Effect` is the enum the core uses to tell the backend what must happen in
//! the outside world as a consequence of a domain decision. It is deliberately
//! semantic, not a bag of X11 primitives, and it is the single vocabulary
//! `Engine::dispatch`/`Engine::execute` return and `Backend::execute` consumes.
//!
//! The core decides *what*; the backend decides *how* (which X11/GL calls, in
//! what order, and how errors are handled). A future Wayland backend implements
//! the same `execute` against the same effects without core changes.
//!
//! Invariants: coarse granularity is intentional — e.g. `FocusWindow(id)` is one
//! effect even though the X11 backend expands it into ~8 calls (input focus,
//! `WM_TAKE_FOCUS`, border, grabs, `_NET_ACTIVE_WINDOW`, warp). `Effect` never
//! carries X11 handles or `State` refs.
//!
//! Flow: `Engine::dispatch(Action) → mutates State → Vec<Effect> → Backend::execute`.

use crate::types::{Rect, WindowId};

/// Semantic effect vocabulary: what the core asks the backend to do.
///
/// The core decides *what* (which variant, which `WindowId`/`Rect`); the backend
/// decides *how* (which X11/GL calls). Each `Engine::execute` returns a `Vec<Self>`
/// that `Backend::execute` drains.
#[derive(Debug, Clone)]
pub enum Effect {
    /// Recompute + apply the layout geometry for one monitor.
    ArrangeMonitor(usize),
    /// Mark a monitor's stacking order dirty (float/fullscreen changed), so the
    /// next arrange restacks. Emit before `ArrangeMonitor` when z-order changed.
    MarkRestack(usize),
    /// Move focus to a window (or clear it with `None`). The backend performs
    /// all the X11 focus plumbing.
    FocusWindow(Option<WindowId>),
    /// Drop the focus decorations/grabs from a window without focusing another
    /// (used when leaving a monitor before focusing on the new one).
    Unfocus(WindowId),
    /// Place a single window at an absolute rect with the given border width.
    /// Emitted by the layout arrange loop.
    ConfigureWindow {
        win: WindowId,
        geom: Rect,
        border_w: u32,
    },
    /// Ask the window to close (`WM_DELETE_WINDOW`, else kill).
    KillWindow(WindowId),
    /// Set the fullscreen presentation state for a window, then re-present.
    SetFullscreen { win: WindowId, on: bool },
    /// Set the maximized (workarea-filling) presentation state for a window,
    /// then re-present. Only presented while the window is focused (peek).
    ///
    /// The two EWMH axes (`_NET_WM_STATE_MAXIMIZED_VERT` / `_..._HORZ`) are
    /// independent: `None` means "leave that axis as it is", which is what a
    /// client message naming only one of them asks for.
    SetMaximized {
        win: WindowId,
        vert: Option<bool>,
        horiz: Option<bool>,
    },
    /// Persist the window's private float/geometry atoms (used across WM
    /// restart / `--replace`). A SEMANTIC effect so the backend keeps its
    /// persistence format its own business.
    SyncWindowPrefs(WindowId),
    /// Reflect the core's presentation flags and compositor bypass on X11.
    SyncWindowPresentation(WindowId),
    /// Set _`NET_CURRENT_DESKTOP` on the root window.
    SetCurrentDesktop(usize),
    /// Set _`NET_WM_DESKTOP` on a window.
    SetWindowDesktop { win: WindowId, ws: usize },
    /// Republish `_NET_NUMBER_OF_DESKTOPS` / `_NET_DESKTOP_NAMES` after the View
    /// count changed.
    ///
    /// A *semantic* effect on purpose: the backend owns how those two root
    /// properties are written and what it does about the names when the live count
    /// no longer matches the configured `tag_names`. The core only knows that the
    /// desktop count it just changed is now stale for EWMH consumers.
    RefreshDesktops,
    /// Launch an external process.
    Spawn(Vec<String>),
    /// Terminate the WM cleanly.
    Quit,
    /// Re-exec the WM binary in place.
    Restart,
    /// Reload the configured TOML through the backend.
    Reload,
    /// Publish the current state snapshot to IPC subscribers.
    ///
    /// Always part of the vocabulary: whether a subscriber exists is an
    /// application concern, and the core only states that the state changed.
    PublishIpcState,
}
