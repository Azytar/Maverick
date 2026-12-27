# Layout, Views and clients

This document describes Maverick's spatial model in detail. The
[README](../README.md) is the short introduction; [architecture.md](architecture.md)
covers the code boundaries.

## Views and View identity

- Every monitor owns a list of Views. A monitor starts with `n_tags` of them
  (default 9, maximum 9 — the value is clamped at 9).
- Each View carries a `ViewId`: a `u32` minted by that monitor's `ViewNavigator`,
  strictly increasing and never reused. A deleted View frees its id permanently,
  so a stale `ViewId` is *detectable* rather than silently re-pointing at
  whatever inherited the old position.
- A View holds tiled columns and a separate list of floats. Every
  managed window is referenced from exactly one of the two, on exactly one
  monitor.
- `view_create` adds a View, up to 9 per monitor. `view_remove` is refused
  while the View it names still holds clients: where they would go is a policy
  decision, so the removal is refused rather than guessed.

On a `view_count` reduction, each removed View contributes whole columns and
floats to the last surviving View, in View order. Columns keep their widths,
row order and weights. If the active View disappears, its selection and
floating layer visibility follow it. Increasing the count creates fresh,
empty Views. It does not split merged columns back into their original Views.

EWMH desktop numbers are zero-based positions. After a removal, Maverick
updates the positions of background clients as well as visible ones so
panels such as Polybar see the current membership.

Five concepts are deliberately kept apart:

| concept | what it is | what it is not |
|---|---|---|
| **View identity** (`ViewId`) | A stable, monotonically minted, never-reused name for a View on a monitor | a position, an X11 window id, or a layout tag |
| **View order** | The position a View occupies in a monitor's list | the View's identity: removing a View shifts every later one |
| **ViewNavigator selection** | Which View is `current` | layout state; the navigator knows nothing about layouts |
| **Layout geometry** | The rectangles a View's tiled clients are given | View membership; no layout adds, removes or re-homes a client |
| **X11 materialisation** | The `ConfigureWindow` calls that make the server agree | a second source of truth; applied state is a backend cache |

## Monitor changes

When you disconnect a monitor, its columns and floating windows move to
the first View of the first surviving monitor in the previous order. Other
outputs keep their Views. If all outputs change, the first new monitor takes
the windows. Maverick uses RandR monitor names within a session. Reconnecting
a display does not automatically move the windows back.
When you use `move_mon`, focus follows the window to the corresponding View
on the destination monitor, or its last View if it has fewer Views.

## ViewNavigator navigation

- `view_next` / `view_prev` step one place around a **circular** navigator:
  next from the last View is the first, previous from the first is the last.
- `view <n>` selects a View by its position in the monitor's list, resolved
  through the ViewNavigator, so the switch is a change of View identity rather
  than a positional index.
- Creating a View while others exist does **not** change the current View:
  only the empty → non-empty transition makes a new View current.
- Removing a View repairs `current` independently, adopting the successor at
  the freed position, or the new tail when the last View goes.
- The navigator pointer is `Some` exactly when the monitor has at least one
  View, and `None` only when it has none.

## Scroll layout and RIBBON

Scroll is the only layout: a horizontally scrolling ribbon of columns, each
column a vertical stack of rows, with a camera that keeps the focused column in
view. RIBBON is its weighted row tiling: each row has a weight and a column's
projected width is exactly its stored weight.

- Columns have a width expressed as a fraction of the monitor's workarea.
  Adding a column extends the ribbon instead of shrinking its neighbours.
- `ideal_scroll` derives the camera offset that makes the focused column fully
  visible, recomputed after every change to the column tree, so the camera
  cannot be stranded past the end of a shorter ribbon.
- `stillpoint = true` replaces centering with minimum displacement: when the
  focused column is already fully visible the camera stays exactly where it is,
  otherwise it moves only enough to bring the column into view. It is opt-in,
  applies to Scroll, and leaves Overview, fullscreen and View-switch camera
  paths unchanged.
- `page_snap` scrolls the camera one screen-width at a time.
- `grow_col` resizes the focused column by pixels. `grow_col_pct`
  addresses the same operation as a percentage of the workarea width. Resizing
  is ignored while the target column or focused window is fullscreen; leaving
  fullscreen preserves the previous width. Input that cannot change the width
  at a size limit leaves the camera and layout untouched.
- `new_column` adds a column and `collapse_column` merges it into its left
  neighbour, making several rows.
- Row actions: `resize_row`, `reset_row_height`, `equalize_rows`.
  `consume_window` merges the focused tile into the adjacent column;
  `expel_window` extracts it into its own column. Neither rewrites a
  surviving column's width.
- Fullscreen and maximize are **presentation**, applied after the layout
  (`present::present_into`), not separate layouts. A real exclusive fullscreen
  also publishes `_NET_WM_BYPASS_COMPOSITOR`.
- `restore_layout` (`Super+Shift+Escape`) explicitly leaves fullscreen and both
  maximized axes, preserving column sizes or the previous floating placement.
  Repeating it on a normal window has no effect. Normal fullscreen exit restores
  the previous presentation instead.
- `LayoutKind` is wire vocabulary with a single variant, `Column`; there is no
  second layout and no stored per-View layout tag. `layout`/`set_layout` were
  retired, and `Super+T` now recenters the camera on the focused column.

## Overview is a navigation viewport

`Super+O` opens a spatial-navigation mode over the workspace: one whole tile
plus a peek of its neighbour at a reduced, fixed scale, with the viewport
panning as the selection moves.

![Overview at a fixed entry scale over the same ribbon](screenshots/overview.webp)

 The mechanism is the camera
(`Camera::position` pans) plus a view scale (`alpha`) fixed once on entry from
the focused tile (`overview_entry_scale_for`) and stored on the View
(`overview_scale`). Neither is stored per window.

Overview presents reduced images of the existing windows. The scale starts at
`general.overview_scale` (`0.76` by default), is fitted to the focused window
when necessary, and never drops below `overview_min_scale`. Entering,
navigating and repainting do not resize, move, unmap or remap clients. Firefox
and other applications keep their logical viewport; only the camera's
presentation changes.

The X11 backend uses Composite pixmaps, Render transforms and Damage
notifications to display live images in one temporary window per active
Overview monitor. It does not redirect the root or claim the desktop compositor
selection, so an external compositor can keep running. Composite 0.2, Render 0.6
and Damage are required; if unavailable, entry is refused without falling back
to client resizes. No OpenGL, GPU renderer, frame timer or extra runtime crate
is involved.

`focus left/right`, `overview_nav` and `Mod4+wheel` select columns and pan the
camera at the stored scale. With `focus_mouse`, genuine pointer motion over a
preview selects its window. A click selects the preview and is consumed by
Overview. Application interaction and float dragging resume after leaving with
`Super+O` or `Super+E`. Selecting a window already visible does not pan it.

Visible floats appear as reduced images pinned to the workarea while the
ribbon pans. `Super+Ctrl+Space` hides or restores independent floats on this
View, including in Overview. Cycle overlapping previews with `Super+Ctrl+Tab`
and leave with `Super+O` to keep the selection. Overview preserves client sizes
and fullscreen and maximize flags. Leaving Overview releases its pictures
and applies the normal layout for the selected column.

## Floating clients

- A window floats because it is a transient or dialog, matches a
  floating heuristic or a rule, or is toggled with `Super+Shift+Space`.
- Floating windows are projected from their own `Client::geom` and are never
  placed by the layout. Scrolling, resizing a column and entering Overview leave
  their logical geometry intact, in global X11 coordinates.
- Sticky floats participate in the displayed View of their monitor. Parking
  the layer affects just that View. The window keeps its logical rectangle.
- The default order runs from tiles through floats and docks to fullscreen.
  A selected float can rise over fullscreen. Dialogs follow their parent,
  including nested dialogs of the application in fullscreen. Overview owns
  a separate presentation while it is active.
- `maverick-core::stacking` calculates the desired order. X11 compares the
  relative order of those same windows with the server tree already sampled
  for `_NET_CLIENT_LIST_STACKING`. On drift it raises the unsettled suffix
  and reads the result back once. Hidden clients and unrelated windows may
  appear between entries without triggering a repair.
- See [floating layer settings](configuration.md#floating-layer) for
  actions and a picture-in-picture rule.
- `[[rules]]` can force a float's size and position, opacity, border width, and
  whether a client's own fullscreen requests are honoured, normalised or
  refused.
- `Super`-drag moves and `Super`-right-drag resizes a window already floating.
  Tiled clients keep their layout rectangle.
- Map-time `_NET_WM_STATE_MAXIMIZED_*` / `_NET_WM_STATE_FULLSCREEN` is
  normalised by default; `honor_initial_state` opts in globally or per rule.

## X11

- One Xlib `Display*` whose event queue is owned by XCB, handed to the window
  manager as the connection it issues requests on. There is no second reader of
  the socket.
- EWMH: `_NET_SUPPORTED`, `_NET_CLIENT_LIST`, `_NET_CLIENT_LIST_STACKING`,
  `_NET_NUMBER_OF_DESKTOPS`, `_NET_DESKTOP_NAMES`, `_NET_CURRENT_DESKTOP`,
  `_NET_DESKTOP_GEOMETRY`, `_NET_WORKAREA`, `_NET_ACTIVE_WINDOW`,
  `_NET_SUPPORTING_WM_CHECK`, `_NET_WM_DESKTOP`, `_NET_WM_STATE` (including
  `MODAL`, `MAXIMIZED_VERT`, `MAXIMIZED_HORZ`, `FULLSCREEN`,
  `DEMANDS_ATTENTION`), `_NET_CLOSE_WINDOW`, `_NET_FRAME_EXTENTS`, `_NET_WM_PID`,
  `_NET_WM_BYPASS_COMPOSITOR` and `_NET_WM_WINDOW_OPACITY`.
- Dock reservations through `_NET_WM_STRUT` and `_NET_WM_STRUT_PARTIAL` shrink
  the workarea, so tiled windows never cover a panel the WM does not own.
- RandR monitor discovery and topology updates. Each monitor has its own Views
  and its own ViewNavigator.
- `_NET_DESKTOP_GEOMETRY` and `_NET_WORKAREA` stay physical. Maverick does not
  publish `_NET_DESKTOP_VIEWPORT`: scrolling is an internal layout transform
  over the physical desktop.
- An idle session costs no CPU. The event loop blocks on X11 plus the control
  self-pipe with no frame deadline, heartbeat or timer.
- `--replace` requests a handover from a running window manager and adopts its
  windows. Restart re-executes in place with the same arguments, preserving live
  Views, columns, sizes, fullscreen restore state, cameras and selection. The
  running WM must already support this handoff.

## What Maverick is not

A window manager, not a desktop environment. It does not ship or start a
desktop environment, compositor or GPU path, wallpaper subsystem, notification
daemon, system tray, animation system, Monocle mode, or any layout other than
Scroll. Compositing, panels, launchers, notifications and wallpapers are other
programs' work: Maverick starts them from `[autostart]`, reads their struts, and
never speaks to them again.
