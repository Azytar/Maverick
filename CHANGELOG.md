# Changelog

All notable changes to Maverick are documented here. This project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); the format follows
[Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

The entries below record the project's release history and explicitly marked
drafts. `1.0.0` is the first release of the compositor-free window manager and
sets its supported contract. The `0.x` line makes no compatibility promise.

## [Unreleased]

## [2.0.0-rc.11] - not released

### Changed

- Press `Super+Space` to switch focus between tiles and floats. Cycle floats
  with `Super+Ctrl+Tab` or `Super+Ctrl+Shift+Tab`. Hide and restore them on
  the current View with `Super+Ctrl+Space`. These shortcuts work in Overview
  and are now built in. See [custom keymaps](docs/migration-2.0.md#from-the-first-20-candidate).
- Floating toggles and layer switching fire once per press by default.
  An explicit repeat policy still takes precedence.

### Fixed

- Keep hidden floats out of Overview previews and pointer selection.
- Limit partially visible RandR monitor rectangles to the X11 root so a
  server reporting an oversized output does not place tiles off screen.
  Preserve separate logical monitors wholly outside the root.

## [2.0.0-rc.10] - superseded draft

### Upgrading from 1.1.1

- Back up your configuration and follow the [migration guide](docs/migration-2.0.md).
  The checker now suggests edits for the retired theme, layout and zoom entries.
  Remove `accordion_boost` and review any custom bindings before your first login.
- Replace `maverickctl reload` and `maverickctl restart` with `maverick reload`
  and `maverick restart`. The old control socket and subscriptions are gone.
  Start a fresh X11 session to use a newly installed binary.
- Adjust row heights independently, keep the camera still with Stillpoint
  and choose which autostart programs follow the window manager. Review panel
  space, focus and floating dialogs after changing monitors.

### Changed

- Refresh both quick starts with a desktop demonstration, Rofi and Polybar
  configuration, and a guide to the example session.
- Check process ownership in restart tests on Linux kernels without the
  procfs `children` file. Update event dispatch and randomized tests for
  Clippy 1.95.

## [2.0.0-rc.9] - superseded draft

### Fixed

- Derive per-output workareas from the union of intersecting panel reservations.
  Handle adjacent and stacked panels, late struts and hidden or remapped docks.
- Verify external restacking and subsequent repair as distinct X11 observations.

## [2.0.0-rc.8] - superseded draft

### Added

- Cover all 405 combinations of initial View count, active position and
  target count for one monitor. Exercise repeated reloads and restarts with
  real X11 clients and verify keyboard focus and EWMH membership.

## [2.0.0-rc.7] - superseded draft

### Fixed

- Publish current and per-client desktop positions together after View
  removal, monitor changes, restart and configuration reload.
- Preserve columns, row order, weights, focus and floating geometry when
  reducing the number of Views. Keep stable identities for surviving Views.

## [2.0.0-rc.6] - superseded draft

### Fixed

- Keep activation, mapping and focus recovery on visible Views. Sticky
  windows can receive focus on an otherwise empty View.
- Keep the current selection when unrelated clients close. Release deferred
  focus only for its actual fullscreen owner and matching View.

## [2.0.0-rc.5] - superseded draft

### Added

- Optional `focus_layer`, `cycle_float:next`, `cycle_float:prev` and
  `toggle_float_visibility` actions. Preserve the default monitor shortcuts.
- Configure float stacking and focus recall in `[floating]` and override
  fullscreen visibility with `above_fullscreen` in individual rules.
- Preserve parked layers across View changes and restart.

### Fixed

- Reconcile the managed X11 stack against the server tree when it diverges
  from the cached order. Keep nested dialogs above their fullscreen parent.
- Keep fullscreen intact when selecting a float or clicking a pinned player.
  Remove the extra raise that could bury a maximized client's dialog.

## [2.0.0-rc.4] - superseded draft

### Fixed

- Match surviving RandR monitors by identity across removal, reordering,
  resizing and repositioning. Removing a lower index no longer duplicates
  windows or invalidates the next restart. Preserve dynamic Views, grouped
  rows, floats, the selected output and deferred focus on surviving outputs.
- Rebuild panel reservations and publish the current desktop and relocated
  clients after hotplug. Use the correct partial spans for right and bottom
  panels and avoid overflowing large coordinates.
- Keep pagers in sync when selecting an empty output. Moving a focused
  client to another output reveals its destination View before handing over
  keyboard focus.
- Ignore duplicate notifications, including when a panel reduces the workarea.
  Refresh the root size on servers without RandR monitor support.

### Added

- Pure Rust topology tests cover 12,288 transitions. The native X11 suite
  adds and removes a logical RandR monitor, checks panel space and validates
  the surviving View through a subsequent restart.

## [2.0.0-rc.3] - superseded draft

### Fixed

- Keep X11 ownership, key grabs and the live layout when Linux refuses a
  restart. Discard the pending handoff, restore signal dispositions and
  reconcile stopped helpers without replaying ordinary autostart commands.
- Restart the running image through `/proc/self/exe` even if its original path
  has disappeared. Start a fresh session to pick up an installed upgrade.
- Keep collecting trace records after a cancelled restart. A checkpoint before
  `exec` reports `end=restart_attempt x_teardown=on_exec`.

### Added

- Native Rust tests exercise a rejected exec, an unlinked executable and
  repeated reloads and restarts with real X11 focus, fullscreen and managed
  children. CI runs abrupt-exit tests with a separate fault-enabled binary.

## [2.0.0-rc.2] - superseded draft

This second candidate includes the changes in the first candidate below.
Existing configurations keep their shortcut and autostart defaults.

### Added

- `maverick --build-info` reports the package version, source revision when
  supplied, target and active feature flags without opening a display.
  `maverick --version` retains its single-line format.
- Optional `inherit_keybindings` and per-shortcut `repeat` and
  `repeat_interval_ms` settings. More XF86 symbols cover microphones, radios,
  touchpads and keyboard backlights. See [media-keys.toml](config/media-keys.toml)
  for opt-in examples. Default shortcuts are unchanged.
- Optional `[autostart].managed` entries follow the window manager's lifetime.
  Reload keeps matching children, removes old entries and starts missing ones.
  Restart replaces managed children while `commands` continues to run once per
  fresh launch.

### Changed

- The standalone reload and restart commands use the same XCB transport as
  the window manager. Each command batches independent discovery requests.

### Fixed

- `maverick restart` keeps autostart programs running without launching them
  again when the saved layout is missing, invalid or incompatible with the
  current monitors.
- `maverick reload` and `maverick restart` report that no compatible Maverick
  is running if the supporting window disappears. They also reject a root
  window that claims to be its own supporting window.

## [2.0.0-rc.1] - superseded draft

Maverick 2.0 changes the public Rust API, action vocabulary and layout
behaviour incompatibly with 1.x. See
[docs/migration-2.0.md](docs/migration-2.0.md) for migration.

### Added

- An optional isolated performance workload reports WM CPU/RSS and X11
  activation request timings, with runtime traces available for internal spans.
  Documentation distinguishes those measurements from visible frame rate and
  application input latency.
- `restore_layout`, bound to `Super+Shift+Escape`, leaves fullscreen and both
  maximized axes while preserving the underlying layout or floating placement. Repeated restoration
  on a normal window does no work. Normal fullscreen exit still restores the
  previous presentation, and subsequent client fullscreen requests remain valid.
- `general.overview_scale` (`0.05`–`1.0`, default `0.76`): the scale Overview is
  entered at. It is the design point of the mode — the one view that visibly
  shrinks the tiles — and is read once, on entry, by
  `layout::overview_entry_scale_for`. `general.overview_min_scale` (alias
  `general.overview_zoom_min`) keeps its
  documented meaning as the floor below which the entry scale does not go.
- Opt-in STILLPOINT camera policy (`[general] stillpoint = true`). When the
  focused column is already visible the camera stays still; otherwise it moves
  by the minimum needed to bring the column into view. The default remains the
  Scroll centering policy, and Overview, fullscreen and View switches keep
  their own camera paths.
- Weighted row tiling (RIBBON): a column is a stack of rows with individual
  weights, and new row actions resize (`resize_row`), reset and equalize them.
- `consume_window` and `expel_window` move the focused tile into the adjacent
  column or out into its own column, without rewriting a surviving column's
  width. Default chords are `Super+Alt+H/L` and `Super+Alt+Shift+H/L`, with the
  previous bracket chords kept as aliases.

### Changed

- The View selector is now `ViewNavigator` (`Monitor::view_navigator`);
  `Carousel` remains a type alias, but field access must be updated.
- `general.overview_min_scale` is the canonical name for the Overview entry
  scale floor. `general.overview_zoom_min` is still accepted as an alias; when
  both appear, the canonical key wins and a disagreement is diagnosed.
- Maverick now builds and installs one binary. Run `maverick reload`
  (`Super+Ctrl+R`) or `maverick restart` (`Super+Shift+R` or `Super+F5`)
  on the target X display. These requests are asynchronous.
- The sample TOML documents every rule field and all 45 explicit default
  bindings, including `Super+T` for `center_focused_column`. Nine Views
  add 18 automatic numeric bindings.
- Pointer focus leaves the cursor in place even when automatic cursor warping
  is enabled; keyboard focus continues to warp to the selected window.
- Column resize commands are ignored while the target column or focused window
  is fullscreen. Leaving fullscreen preserves the previous column width instead
  of applying size changes made invisibly during fullscreen.
- The shipped configuration now matches the runtime defaults: square corners,
  zero-width borders, no application/workspace rules and no autostart programs.
  Most options and all default shortcuts remain visible as commented examples;
  enabling the full keybinding example preserves the compiled shortcuts.
  Optional GTK portal setup is documented without starting it automatically.
  The installer's fallback configuration follows the same defaults.
- Overview (`Super+O`) now scales live window images instead of configuring
  smaller client windows. Entering, panning and repainting preserve existing
  client geometry and avoid resize/map/unmap events. The core retains logical
  rectangles; the X11 backend owns temporary Composite/Render/Damage resources.
  Desktop compositor ownership is untouched, and missing extensions refuse
  entry instead of falling back to resizing applications.
- Overview pointer clicks select previews without replaying them to clients.
  Float images are scaled but remain pinned during ribbon navigation. Normal
  interaction and the selected column's layout resume on exit; explicit
  column-weight changes are applied then.

### Removed

- The `control-ipc` feature, Unix socket, discovery records, JSON queries,
  subscriptions, nested session tools and separate `maverickctl` installation.
  Upgrades remove a legacy client only if it matches the installer's recorded
  checksum and ownership checks. See the [migration guide](docs/migration-2.0.md#switching-from-maverickctl).
- Accordion's focus-driven column widening (`accordion_boost`). The key is
  still recognized but ignored with a diagnostic; use explicit `grow_col` /
  `grow_col_pct` or STILLPOINT instead.
- Viewport Zoom and its workspace fields `viewport_mode` and `page_zoom`.
  The restart handoff retains the old slots, writes settled defaults and
  validates and discards legacy values on read. Overview retains its own scale.
- `Action::ViewReturn` and the origin View. The restart handoff still reads and
  validates the origin slot but discards it.
- The `layout` and `set_layout` action verbs. `LayoutKind::Column` remains the
  single wire variant, and `Super+T` now runs `center_focused_column`.
- `Workspace::layout` from the Rust API. `Monitor::carousel` is now
  `Monitor::view_navigator`; `Carousel` remains a type alias for
  `ViewNavigator`.

### Fixed

- Focus navigation that lands on the already focused window (a single column,
  a repeated focus, a one-window focus stack) no longer emits unfocus, focus,
  arrange or a `FocusChanged` event with equal endpoints. A camera displaced by
  another command is still settled, with only the arrange that projection owes.

- The stacking regression gives Xvfb its own bounded startup deadline, handles
  partial readiness records and early exits, and preserves the original failure
  when diagnostic tools cannot run. Startup failures never query an inherited
  or unclaimed display.

- Input eligibility regressions now use a native Xlib client instead of manual
  ctypes structure serialization, check real focus throughout each observation
  interval, and cover a missing InputHint flag.

- X11 C probes reject empty stress runs and incomplete or malformed result
  streams. Fullscreen lifecycle checks also verify real focus and remap
  visibility; isolated property tests, sanitizers and deliberate faulty probes
  check that the test harness detects failures and reaps its own processes.
- `_NET_CLIENT_LIST_STACKING` follows the server's actual window order after
  restacking instead of publishing a separate approximation. Floating focus,
  fullscreen and dock changes refresh the stack without rewriting the unchanged
  `_NET_CLIENT_LIST`; updates remain coalesced per event-loop turn.
- Focusing a floating window raises it above its floating peers instead of
  leaving keyboard focus on a covered window. Transient descendants remain
  above their parent; sticky floats share the same deterministic base order
  without being inserted twice on their own View.
- Vertical keyboard focus starts from the focused window's column and row,
  including after another window was inserted behind fullscreen. A column with
  no other row leaves focus and a manually positioned camera untouched instead
  of arranging and refocusing the same window.
- Reloading `view_count` and creating or removing Views update `_NET_WORKAREA` together with the desktop count
  and names. Root desktop metadata uses the largest live View count and publishes
  one physical workarea rectangle per desktop, rather than one per monitor.
- Repeating an already-applied client maximize request no longer arranges
  windows or rewrites `_NET_WM_STATE`, including single-axis requests.
- Client attention requests respect ADD, REMOVE and TOGGLE and immediately
  publish the matching `_NET_WM_STATE_DEMANDS_ATTENTION` property.
- Invalid `_NET_WM_STATE` actions are ignored instead of being treated as
  toggles for fullscreen, maximization or attention.
- A maximized floating window keeps its original floating rectangle across a
  fullscreen cycle. Leaving fullscreen restores maximized presentation; leaving
  maximization afterwards restores the original floating size and position.
- Floating restore geometry is retained when maximizing on only one axis or
  changing from two maximized axes to one before returning to normal placement.
  Presentation with zero-width borders no longer discards the original border
  width across maximize/fullscreen cycles.
- Column resize commands that cannot change the width return without arranging
  windows, publishing state or recentering a manually panned camera. Repeated
  input at either size limit does not accumulate pending growth.
- Column resizing converts pixel deltas using the same inset workarea as the
  layout, including outer and smart gaps. Inner gaps and the number of columns
  no longer distort resize amounts or disable resizing on long ribbons.
- The desktop cursor respects the session's Xcursor theme and size, including
  X resources and DPI defaults, instead of always using the small core-font
  arrow. Empty Views keep the same root cursor; applications retain their own
  cursors. Missing or invalid themes and servers without Render fall back to a
  visible core arrow.
- X11 shell tests use private runtime/configuration directories and refuse
  occupied displays. Cleanup checks registered PIDs and their start times
  before signalling test processes. Removed global process-name kills and deletion of inherited runtime
  directories; command-substitution children remain tracked for cleanup.
- Restart preserves the live View layout, column widths, floating geometry,
  fullscreen restore state, Overview, camera offsets and selection through a
  one-shot handoff to the replacement process. Restoring focus preserves the
  pointer position; changed geometry settings retarget cameras. Existing clients
  keep their X11 windows and autostart commands are not launched again after a
  successful handoff.
- Reloading gaps or borders recalculates camera positions
  before applying the new layout, keeping the focused tile on screen. Unchanged
  or non-geometric reloads preserve deliberate camera pans.
- Switching from a covering fullscreen ribbon tile to an exclusive fullscreen
  on another View no longer raises docks above the destination window. All
  fullscreen stacking now follows the same cached order, without a second
  transition path overriding it. Docks remain visible on ordinary Views.
- Direct focus requests apply the WM's current selection without reusing a
  timestamp that an internal child-window focus change can silently invalidate.
  Focus diagnostics now record X11 mode/detail and protocol timestamps.
- Related clients can transfer input focus through transient relationships,
  `WM_HINTS.window_group` or `WM_CLIENT_LEADER` within the current monitor and
  View without counter-focus requests or duplicate focus offers. Unrelated,
  hidden and No Input targets remain protected. Removed input and transient
  hints no longer leave stale focus eligibility or ownership behind.
- `WM_TAKE_FOCUS` always carries a fresh server timestamp, including startup
  and repair after external focus changes. Pending offers are superseded by
  newer selections; queued X11 requests are flushed before waiting for replies.
- Startup now defines a visible standard arrow on the root window, including
  when the inherited cursor is transparent and no applications are open.
  Client cursors remain independent; shutdown restores the server default.
- An empty `[autostart].commands = []` (including the `apps` and `programs`
  aliases) no longer reports a type warning. It remains a valid way to disable
  the compiled autostart list; nonempty flat lists still report a warning.
- Hover selection can no longer cascade down the ribbon on its own: an
  `EnterNotify` that arrives with the pointer exactly where the last motion
  or press left it (a camera pan slid another tile underneath a stationary
  cursor) carries no new user intent and is ignored for focus
  (`PointerTruth`, fed by `MotionNotify` over every managed window as well as
  the root). Previously each re-selection panned again, walking the
  selection to the end of the ribbon. Real motion, presses and warps all carry
  fresh coordinates and take the normal path.
- Floating a tile during Overview uses its unchanged logical geometry; no
  inverse-scale conversion is needed.
- Overview navigation on a View without columns completes the mode transition,
  clears Overview state and publishes the change.
- `general.overview_zoom_min` is a floor, which is what its name always claimed.
  It was used as the Overview scale itself, so a value near the documented
  minimum of `0.05` projected every tiled client at a twentieth of its size.
- A contradictory `overview_scale` / `overview_zoom_min` pair (floor above the
  target) is diagnosed at config load and the floor is normalized toward the
  target, instead of the floor silently widening the entry back to the settled
  view. Only an explicit `1.0 / 1.0` pair enters at full size.
- A degenerate or out-of-range entry scale can no longer read as the settled
  view: a non-finite `overview_scale` falls back to
  `layout::DEFAULT_OVERVIEW_SCALE` and a negative or zero stored scale falls
  back to the configured one, so a poisoned value cannot make `Mod+O` a silent
  no-op.
- The published package metadata names the repository that actually hosts this
  tree (`Azytar/Maverick`, previously a lower-case owner that no longer
  resolves), and the keywords of every workspace package carry the repository's
  own topics (`linux`, `rust`, `unix`, `window-manager`, `x11`).
- The focus repair no longer steals the X input focus back from windows the
  window manager does not manage. A client-driven focus move to an
  override-redirect capture/popup (Wine/Proton relative-mouse capture, menus,
  tooltips), a not-yet-managed window or a client child window used to be
  treated as focus theft and answered with a counter-`XSetInputFocus` plus a
  spurious `WM_TAKE_FOCUS`, flapping the keyboard between the two windows and
  breaking the client's grabs. The logical selection is kept and the X focus
  is left alone; unrelated managed divergence, or focus lost to the root,
  remains subject to repair.
- A window using the ICCCM 4.1.7 *Globally Active* input model
  (`WM_HINTS.input = False` with `WM_TAKE_FOCUS`) can now receive the focus
  at all. Such requests used
  to be refused outright, so no `WM_TAKE_FOCUS` was ever offered and the
  client — waiting for the offer to take the focus itself — never got the
  keyboard, with no focus event left to repair through. The X focus now goes
  to the root while the protocol is offered, and the echo of that offer
  settles quietly instead of repairing a second time (which could land after
  the client's self-take and yank the focus back off it).

## [1.1.1] - 2026-10-05

### Changed

- The package version is declared once, in `[workspace.package]`, and every
  package inherits it, so the manifests can no longer disagree with each other.
  Internal crates are declared once with a compatible requirement beside their
  path.
- `maverickctl` gained the `--version` it never had, derived from
  `CARGO_PKG_VERSION` exactly as `maverick`'s is.
- The Debian and Ubuntu requirements list names `libx11-xcb-dev`. It is the
  package that provides `libX11-xcb.so`, `libx11-dev` does not depend on it,
  and the installer's own link probe requires it.

### Fixed

- `maverickctl` terminates its help output with a newline, so the text is
  well-formed for terminals and for anything reading the last line.
- The `tree` query writes a window's workspace as a JSON index instead of the
  `view#N` spelling of a `ViewId`. The document was unparseable as a whole, so
  `window list`, `inspect`, `focus`, `close`, `move`, `float` and `fullscreen`
  could not read it.
- A window in the `tree` query whose client record is gone no longer leaves a
  trailing comma behind the last field, which made the document unparseable.
- `maverickctl process` reads its arguments from after the verb, like every
  other group. `process list`, `process inspect` and `process kill` reported a
  missing session named after the verb, or refused a pid as a session name.
- The installer's panel is laid out identically under `LC_ALL=C`, `LC_ALL=POSIX`
  and a UTF-8 locale. Column padding was measured with `wc -m`, which returns a
  byte count outside a multibyte charmap, so a panel containing an em dash came
  out two columns short and did not close.

## [1.1.0] - 2026-10-02

The first release after 1.0.0 that adds capability without withdrawing any.

### Added

- Views carry a stable identity, and a monitor's views form a circular carousel.
- `next`, `previous` and `return` navigate that carousel.
- `maverickctl view` addresses the carousel from the command line.
- Property tests pin the carousel, `View` and `Scroll` invariants.

### Changed

- `Scroll` receives the `View` to arrange rather than reaching into the
  carousel, so arrangement and navigation no longer share ownership.
- Clients are re-homed when a `View` is dropped, rather than only having their
  records updated.
- Option parsing is unified across `maverickctl`, and an option a command has no
  meaning for is refused instead of being forwarded.
- The README and its Spanish translation are rewritten against the window
  manager that actually ships, and the installer is aligned with it.

### Removed

- The showcase harness and its screenshots. It was a development artifact for
  producing documentation images, not a shipped capability.

## [1.0.0] - 2026-09-30

Maverick becomes a minimal window manager that draws through X11 alone. This is
the release that declares the supported contract: the `maverick` command line,
the `maverickctl` verbs, the control-socket protocol, the configuration schema
and the crate layout. Removing the compositor also removes every reason a caller
had to configure one.

### Changed

- `maverickctl`'s CLI, session and discovery code moves out of `maverick-sys`
  into a `maverickctl` crate of its own. The binary's behaviour is unchanged; the
  crate boundary is not.
- Arrangement is settled in a single projection.
- CI covers the all-features build and stops testing a profile that no longer
  exists.

### Removed

- The compositor. Maverick renders through X11 directly; there is no GL
  composition path.
- The wallpaper implementation and its configuration, and the wallpaper control
  command.
- The Vulkan bootstrap, which no build could reach.
- The `[compositor]` and `[animations]` configuration tables.
- The `maverick-render`, `maverick-gl`, `maverick-vk` and `maverick-img` crates.
  Workspace membership falls from eight crates to five, against a peak of ten
  at 0.5.0; counting the root `maverick` package, from nine to six.
- Three `maverick-sys` entry points that nothing called.
- Commands and counters in the core that no code path could reach.

### Fixed

- Two X11 mask limits that only a real X server could reveal are corrected.
- The camera is re-derived through retarget when a window closes and when a
  monitor's screen changes, instead of asking X11 again for the focus it has
  just reported.
- Adding and removing a column is symmetric for the focus pointer, and `STICKY`
  stays tied to `FLOAT` so a sticky window is never stranded.
- A burst's layout work collapses into one pass per monitor, and wheel notches
  are coalesced so input is served without a round trip.

## [0.7.1] - 2026-09-28

Corrections only; no features are added.

### Changed

- Installation becomes a bounded, staged, verified user-local install instead of
  an install into a system prefix.
- `libc` is kept deliberately for `sigaction`, because `rustix` does not
  implement it. The two sites that still use it say so.

### Fixed

- A control command could sit in the queue forever. `drain_commands` read the
  queue before the self-pipe while `push_command` enqueued first and wrote the
  wakeup byte second, so a command landing in that window lost its wakeup and
  stranded a settled window manager in `poll` until an unrelated X event
  arrived. The pipe is now read first, which cannot lose a wakeup. `maverickctl
  quit` timing out and `dispatch` doing nothing were both symptoms.
- `SIGHUP` skipped cleanup entirely, leaving the session record and the control
  socket bound. It now takes the same bounded shutdown every other stop signal
  gets.
- `Rect::right` and `Rect::bottom` saturated the operand instead of the sum, so
  a rectangle's far edge could be reported short by up to two billion pixels.
- A monitor built with zero tags panicked on the path RandR and Xinerama
  detection actually call.
- A delegated image decode paid 143 ms of wasted spawn to avoid a converter that
  answers in 18 ms; it now probes the converter that actually answers and asks
  for a PPM, and stops waiting on a child that has already exited.
- The Vulkan swapchain extent selection chose an extent the spec forbids, and
  driver strings were read without bounds.
- A window is parked where the X server can still keep it off-screen, rather
  than at a position the server may reclaim.
- A display claim could be pointed at any file on the machine, so a symlink
  planted at the claim path was followed and the exclusive claim taken on the
  link's target. The open now carries `O_NOFOLLOW`.
- `SIGQUIT` is handled, and a refused signal disposition is reported rather than
  silently ignored.

## [0.7.0] - 2026-09-26

Control becomes a session model with a verified peer.

### Added

- Maverick sessions, modelled around a nested X server, with lifecycle
  management and crash reaping.
- An instance can adopt a fixed session id, so its runtime directory and control
  socket are named predictably.
- A JSON value parser for the nested control-plane documents.
- Actions can target a specific window rather than only the focused one.
- An inspection document exposing each monitor's screen size.
- `maverickctl sessions`, `windows`, `processes`, `logs` and `inspect`.
- The peer is verified at the socket, and the runtime directory is kept private.
- A display is claimed exclusively before spawning onto it.

### Removed

- The `maverick-msg` binary, folded into `maverickctl`. An installed
  `maverick-msg` disappears; `maverickctl` gains what it did.

### Fixed

- Key-binding XKB level resolution is unified, so a binding matches what the
  active layout actually produces.
- The camera spring settles from its own state rather than the published one,
  and its settling is exact.
- Monitor geometry is guarded against hostile strut values, and a
  user-configured border width is bounded before it reaches arrangement.
- A reload that cannot read or parse the file keeps the running configuration
  instead of losing it.
- A silent control-socket peer, a failed listing and a refused query are each
  reported as the failure they are, and control channels are bounded.
- Focus is cleared when the focused client is removed, unique client ownership
  survives workspace moves, and column weight bounds survive a split.

## [0.6.0] - 2026-09-24

Input becomes layout-aware, and the standalone tools are withdrawn.

### Added

- Key bindings resolve through the active XKB layout, so a binding matches what
  the keyboard actually produces rather than the nominal keycode.
- A deterministic, supersampled screenshot harness and a showcase frame.
- A native clean-quit action.
- The wallpaper renders through the root pixmap, with no compositor involved.

### Removed

- The `maverick-dialog` crate and binary.
- The `maverick-installer` crate and binary. The shell installer is the only
  installation path.

### Fixed

- The EWMH workarea is published at startup.
- Fullscreen presentation transitions present their exact endpoint before
  idling, and a new fullscreen window stacks correctly.
- Rounded-corner masks are anchored at the outer frame edge, and the focus ring
  aligns with the rounded frame.
- A new window reconciles against an active fullscreen window.
- Production `unwrap` calls are removed and control channels are bounded.

## [0.5.1] - 2026-09-05

Corrections following 0.5.0. No features are added.

### Fixed

- Per-frame working buffers are reused instead of reallocated.
- The overlay is shaped around bypassed windows.
- Animation substeps are restored for the compositor-less build.
- Floating geometry ownership is preserved while dragging.
- Damage state stays synchronised while bypassing.
- Deprecated camera configuration keys are dropped from the example, and the
  unused tracked-window diagnostic is removed.
- The shipped example configuration stops binding the Grid layout that 0.5.0
  removed.

## [0.5.0] - 2026-09-03

The architecture splits, and the layout model narrows.

### Added

- `maverick-core`, a crate holding Maverick's pure shared types with no X11 or
  GL dependency.
- `maverick-render`, a rendering boundary that separates presentation from the
  window manager.
- Compositor-less builds, through compatible stubs and lint gates.
- Animations decoupled from composition, with the backend selectable.
- A setup assistant and fullscreen reproduction helpers.

### Changed

- Compiled defaults no longer depend on X11.

### Removed

- The Grid layout. **This breaks existing configurations**: Column is now the
  only layout model. The shipped example configuration still binds
  `layout:grid` at this release and stops doing so in 0.5.1.

## [0.4.0] - 2026-08-21

The compositing era: Maverick gains a renderer, a compositor and a wallpaper.

### Added

- Composition policy and fullscreen bypass.
- Scene buffering and viewport culling, with per-frame damage accumulation and
  partial redraw gated on GLX buffer age.
- `maverick-img`, dependency-free image decoding.
- Texture upload and fragment-shader primitives.
- A wallpaper domain model and configuration schema.
- `maverick-vk`, an X11/Vulkan instance, device and swapchain bootstrap.
- Weighted ribbons, animated viewports and validated configuration.
- A standalone installation utility.
- Quadrant resizing from the pointer, and dropping a floating window into a
  column.

### Changed

- The Grid layout is rewritten, and focus and fullscreen commands are revised.
- Typed queries, event subscription, a shared control CLI and WM adoption are
  integrated.

## [0.3.0] - 2026-08-07

Maverick owns its configuration parsing, and the control surface becomes typed.

### Added

- `maverick-toml`, a zero-dependency TOML-subset parser owned by Maverick,
  replacing serde's TOML implementation.
- Typed commands, events and capability queries.
- Configuration load and reload, with a compatible IPC surface.
- Pluggable layouts with configurable gaps.
- Theme presets and richer window rules.
- `maverick-dialog`, a standalone X11 confirmation utility.

### Changed

- The X11 backend moves into a module directory, and core semantic effects,
  presentation and IPC are integrated.
- `WindowId` is defined independently of `x11rb`.

### Removed

- The internal bar, in favour of external dock reservations.
- The Monocle layout.

## [0.2.0] - 2026-07-19

A running window manager becomes externally controllable.

### Added

- Instance discovery and control sockets.
- The `maverickctl` binary, and the `maverick-sys` crate that carries it.
- A PID file, so a running instance can be found and asked to shut down.
- Quit confirmation in the window manager itself, with shutdown requests and
  column resizing.
- Startup sequencing for the compositor, sound and applications, and desktop
  portal services.
- Workspace APIs, input, hotplug and resource handling integrated into the X11
  backend.

### Changed

- Workspaces are stored per workspace and mutated in place.
- New columns use 75-percent widths consistently, and bar hitboxes match the
  rendered glyphs.
- Quit confirmation no longer shells out to an external dialog.

## [0.1.0] - 2026-06-21

The first Maverick.

### Added

- Window-manager state types and logging.
- Compiled defaults, keybindings and window rules.
- Layout calculation and event-driven commands.
- X11 window management with EWMH support and an internal bar.
- The `maverick` entry point, with signal handling and autostart.
- Bilingual usage guides.

### Fixed

- The configuration no longer forces a Dvorak layout at startup.
