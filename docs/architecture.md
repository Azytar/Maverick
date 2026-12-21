# Maverick's architecture

Maverick is a columnar tiling window manager for X11. This document describes
what the window manager *is*, which subsystem owns what, and where composition
belongs when it is somebody else's job.

It is a description of the code as it stands, not an aspiration. Every claim
here has a `file:line` behind it.

---

## The shape

```
              maverick (bin)
                    │
      ┌─────────────┴──────────────┐
      │                            │
  maverick-core               maverick-x11
  pure domain types:          Xlib/XCB bootstrap:
  State, Monitor,             one shared connection
  Workspace (a View),          (XInitThreads, open_x,
  ViewId, ViewNavigator,            XGetXCBConnection handoff)
  Column, Client, Rect
      │                            │
      └─────────────┬──────────────┘
                    │
                   X11
```

The WM links four libraries from this workspace. Two are `maverick-core` and
`maverick-x11` in the diagram above, and two more sit alongside that path rather
than inside it:

- **`maverick-toml`** — a zero-dependency TOML-subset parser. Configuration is
  read at startup and on `reload`; it never influences a frame.
- **`maverick-sys`** — the OS boundary: signals, child pidfds, terminal detachment and `poll`.

`maverick reload` and `maverick restart` run in a separate process with one
short-lived XCB connection. They verify the selected screen's supporting
window and its Maverick marker before sending a fixed
`_MAVERICK_LIFECYCLE_V1` message. The WM validates the target, format and
payload, then dispatches the same actions as the keymap. Success tells the
caller that X accepted the message. The WM applies it asynchronously.

The engine consumes the ordered effects of each command and reconciles
deferred focus once. Library users can read the optional domain event from
the command report. The WM keeps no subscriber list.

Configuration is data. It is validated, normalised, and reported on at load
time (`src/userconfig.rs`), and it is never consulted to decide what a window's
geometry is.

### The runtime dependency set

The binary has two external and four workspace-local direct dependencies.

```
maverick → maverick-core, maverick-x11, maverick-toml,
           maverick-sys, libc, x11rb
```

`maverick-core` and `maverick-toml` have **zero** dependencies
(`maverick-core/Cargo.toml:13` and `maverick-toml/Cargo.toml:13` both open an
empty `[dependencies]` table), and `maverick-x11`'s only one is `x11rb`. That is
the property that keeps the layout and command logic testable without an X
server, a GPU, or a config file.

---

## Desktop composition stays external

Maverick draws through X11. The default feature set is empty. The optional
`input-trace`, `window-trace`, `work-accounting` and `fault-injection` features
support diagnostics and testing. None adds a graphics backend.

Client geometry changes reach the server as one configure at their final
position. Overview changes only the temporary image presentation. The properties
that govern fullscreen *presentation* are the window manager's protocol surface:

- `render::emit_geometry` (`src/backend/x11/render.rs:924`) is the single X11
  client geometry sink, and `reconciler::wire_geometry`
  (`src/backend/x11/reconciler.rs:100`) is the single clamping function. No other
  code positions a managed client.
- The camera is a plain `f32` scroll offset (`maverick-core/src/types.rs:367-370`)
  and `Workspace::overview_scale` is a plain `f32` value that a mutator assigns
  outright. Nothing eases toward a target, so
  there is no second projection for a window's size to differ between.
  `overview_scale` is *fixed* when Overview is entered —
  `layout::overview_entry_scale_for` takes `Cfg::overview_scale` as the target
  (reducing it only when the focused tile would not fit even there, never below
  `Cfg::overview_min_scale`) — and no navigation, resize, map or unmap path
  writes it again, so the scale cannot accumulate across presses; navigation
  only pans the camera.
- `Column` carries `windows`, `weight` and `focused` and nothing else
  (`maverick-core/src/types.rs:300-307`); a column's focus status is read off
  those fields rather than tracked as a separate boost.
- Corner radius is an X11 `Shape` mask applied by `render::sync_rounded_frame`
  (`src/backend/x11/render.rs:1020`) — server-side window geometry, not a drawn
  effect, and it is dropped for fullscreen because there is no desktop behind
  the window to reveal.
- The event loop blocks on X11 plus the signal eventfd with no frame
  deadline, no heartbeat and no timer (`src/backend/x11/mod.rs:662`). An idle
  session costs no CPU.

Compositing is an external program's job, and it composes with a window manager
over the wire. Maverick publishes the two EWMH properties that let it:

- `_NET_WM_BYPASS_COMPOSITOR` is interned at `src/backend/atoms.rs:130` and set
  to `2` while a window holds a true exclusive fullscreen, then deleted when it
  leaves (`src/backend/x11/manage.rs:1266-1273`). `ToggleFullscreen`
  (`src/core/commands.rs:1137`) promotes the window's policy to
  `FullscreenPolicy::True` before it emits the effect, so the bypass is never
  published for a window that is not really exclusive. The comment there names
  the consumer: an external compositor such as picom skips its effect pass for
  that window.
- `_NET_WM_WINDOW_OPACITY` is interned at `src/backend/atoms.rs:127` and written
  per window at manage time from a rule's `opacity`
  (`src/backend/x11/manage.rs:390-396`).

Both are addressed at compositors running *outside* Maverick. Nothing in the
tree draws pixels of its own, so there is no such consumer for them here.

---

## Ownership boundaries

These are the rules the code is arranged around. Each is stated with the thing
that would break if it were violated.

**A View is a logical container, and its identity is not its position.**
`Workspace` *is* a View (`maverick-core/src/types.rs:693`); it owns no window,
requests no pixmap and needs no rendering surface to exist. Its `id` is a
`ViewId` (`maverick-core/src/types.rs:431`) — monotonic, per-monitor, and never
reused, which is what makes a stale `Client::workspace` detectable instead of
silently re-pointing at whichever View inherited the old position. Existence and
order belong to `Monitor::workspaces`
(`maverick-core/src/types.rs:1330-1351`); a `ViewId` survives a reorder, and a
removal shifts every later position without invalidating any reference.

**The ViewNavigator owns selection, and nothing else.** `ViewNavigator`
(`maverick-core/src/types.rs:483`) holds `current`, `origin` and the id counter,
and it is handed the monitor's list on every call rather than keeping a second
copy of it. It has no `match layout` and no `LayoutKind` in it
(`maverick-core/src/types.rs:461-464`): navigation must answer the same question
whichever layout is installed. The pointer is repaired by `attach`/`detach`
(`maverick-core/src/types.ts`), so `current` always names a live View.

**Scroll does not own View navigation.** `arrange`
(`src/core/layout.rs:210-236`) is the layout's only entry point, consumes
exactly one View — the active one, resolved through `mon.navigator.current()` —
and returns geometry. It never creates, removes, selects or re-orders a View, and
it never mutates View membership. Adding a second layout therefore has nothing
to negotiate with the ViewNavigator.

**Floating clients are outside the layout.** A floating client lives in
`Workspace::floats`, not in `Workspace::columns`
(`maverick-core/src/types.rs:698,705`), which is exactly why the layout's input
excludes it; `present_into` projects it from `Client::geom` instead. A client is
referenced from exactly one of the two lists, on exactly one monitor (invariant
A in `maverick-core/src/lib.rs:30-33`).

**One geometry sink.** Every `ConfigureWindow` for a client is issued by
`render::emit_geometry`, driven by the `Reconciler` diffing `DesiredState`
against `AppliedState`. No other code positions a window.

**One projection, and it is the geometry.** `arrange` takes a state, a monitor
index, a config and an output buffer (`src/core/layout.rs:210-216`) — no frame
delta and no interpolation target. The camera is a number the layout reads, not
a value easing toward another. The integer rect the reconciler writes is
therefore the only rect there is, with no second geometry model to disagree
with it.

**One loop, and it is idle.** The event loop drains the X queue, flushes the
geometry it owes, and blocks on X11 plus the signal eventfd with no frame
deadline. There is no heartbeat and no frame timer: an idle session costs no
CPU.

**`maverick-core` is pure.** No X11, no clock, no filesystem, no environment.
`State`, `ViewNavigator`, `Camera`, layout and the command layer are deterministic
functions of their inputs, which is why most of the test suite needs no display.

**`maverick-sys` owns the OS boundary and nothing above it.** It uses libc for `sigaction` and rustix for polling.

**Configuration is data, not control flow.** A table Maverick has no field for
— `[compositor]`, `[animations]` — is not parsed, and it is skipped without a
diagnostic, because that is the shape a config written for a different Maverick
takes and refusing it would break loading for no gain
(`src/userconfig.rs:445-455`). A key inside a table Maverick *does* know is the
opposite case: it is reported as unknown, because a silently ignored key is a
setting the user believes is in force and is not
(`src/userconfig.rs:493,648-651`).

---

## Coordinate spaces

Two spaces, and the boundary between them is a single `round()`:

| space | type | owner |
|---|---|---|
| world | `f32`, fractional | `maverick-core` layout and camera |
| screen / X11 | `i32` | `render::emit_geometry` |

World coordinates stay fractional through the whole layout pass. The conversion
happens once, at the X11 boundary, at `src/core/layout.rs:602`:

```rust
let screen_col_x = (wa.x as f32 + (world_x - cam) * alpha + cx).round() as i32;
```

`Camera` holds a plain `f32` that is rounded exactly once, here, so
quantisation cannot accumulate in the camera. The one running `f32` sum is
the per-column `x += w + gap_f` (`src/core/layout.rs:439`); it measures 0.028 px
at 50 columns, 0.41 px at 200 and 0.93 px at 500, and it is the only
accumulation in the pipeline.

Rearranged, that line is a camera: `screen = (wa.x + wa.w/2) + alpha * (world -
(cam + wa.w/2))`. `Camera::position` is the pan and `alpha` is the scale, both
View state and neither per window. Overview captures logical client rectangles
in `Workspace::overview_rects`, derives image placements from them, and leaves
`Client::geom` unchanged. `render::arrange_full` routes those placements to
`backend/x11/overview.rs` instead of the client reconciler. Named Composite
pixmaps retain the full-size window image; Render applies the inverse camera
transform; Damage schedules repaint in the existing event loop. Each active
Overview monitor owns one temporary window and its pictures. Exit, View
switches, monitor removal and shutdown release those resources. New clients
receive one initial logical layout; camera navigation never configures existing
clients. The backend does not redirect the root or claim `_NET_WM_CM_Sn`.
Missing Composite/Render/Damage support refuses entry, preserving geometry.
Normal column layout and focus policy resume on exit.

The client rectangle remains authoritative for application geometry. Overview
image rectangles belong to the camera presentation and are never written back
to clients.

---

## Monitor changes

The X11 backend passes active RandR monitor names as opaque session-local
IDs and reports full screen rectangles. On servers without monitor support
it queries the current root geometry. Duplicate notifications and incomplete
snapshots leave the existing state alone. A panel changes the workarea
without changing the identity of an output.

`State::reconcile_outputs` in `maverick-core/src/topology.rs` matches
monitors one to one. Anonymous outputs use exact geometry first, then
enumeration order for unmatched resizes. A surviving monitor retains its
Views, column and row structure, floating windows and focus history. Each
client's previous index is translated once. The first surviving monitor in
the previous order receives displaced columns and floats on its first View.
If every monitor has been replaced, the first new monitor receives them.

The backend drains pending layout work before the change, releases an active
drag and invalidates per-monitor presentation caches. It reassigns dock
reservations, settles floating geometry and cameras, then arranges and
publishes EWMH state. The restart protocol keeps its existing format.
Output IDs come from live detection after the geometry compatibility check.

## Panel geometry

`DockRegistry` tracks mapped panel IDs, their actual bounds for stacking
and their declared strips for layout. It subscribes before mapping and
ignores property events for retired IDs. A zero depth changes the
reservation while keeping the panel in its stacking layer.

`WorkareaResolver` projects each `ReservationRegion` from the root coordinate
space onto every output. Spans include both endpoints. The resulting local
insets retain the owner ID. `ReservedArea` takes the maximum on each edge.
Each changed workarea retargets the camera before layout. The backend then
publishes one workarea update. RandR changes reproject the original strips
so monitor indices never become persistent panel identities.

## Autostart and process ownership

`Startup::detect` consumes the one-shot PID marker before any child can
inherit it. A cold launch runs `commands` once after EWMH publication.
The decision is independent of the optional layout snapshot.

`src/backend/x11/autostart.rs` reconciles `managed` by full argv. The
`maverick-sys` handle pins the child with a pidfd and checks direct parentage
after capture because `SA_NOCLDWAIT` allows early PID reuse. Signals go
through that descriptor. The WM never waits for a child exit status or
stores PIDs in X properties.

During reload only retiring children add descriptors and deadlines to the
event loop. The most recent configuration supplies replacements after all
pending exits. Final teardown uses a bounded poll across those descriptors
because the loop will no longer run. Restart checks that the old children
have exited before releasing X11 ownership.

## Restart handoff

Maverick marks its X socket close-on-exec, writes the layout to a temporary
root property and stops managed helpers. The old event loop retains its
connection, redirect and grabs until the kernel accepts `exec`. It executes
`/proc/self/exe` with the original arguments, so an installation change
cannot silently change the program used for the handoff.

If stopping times out or `exec` returns an error, the existing WM deletes
the property and reconciles managed helpers. Pending stops remain tracked
by pidfd. Ordinary autostart commands stay untouched. An exec error also
restores signal dispositions. No second WM or supervisor is involved.

After successful exec the new image opens its own connection. A PID marker
identifies a restart independently of the layout. The new image consumes
the property once (`src/backend/x11/restart.rs`). The stream is versioned
and length-checked. The optional trailing `ROWW` section stores only
non-default row weights.

- An invalid handoff falls back to normal adoption of surviving windows.
- A crash after exec requires a fresh start. Cold startup discards any
  stale handoff and follows the usual autostart policy.
- Clients that closed or opened during the exec are reconciled against the
  live window set, and `apply` re-derives focus rather than trusting a stale
  id.

---

## Deliberate non-goals

- **No desktop compositor.** Overview owns only temporary window images;
  desktop compositor ownership remains external.
- **No renderer abstraction.** No manifest in the workspace declares a graphics
  backend, no `Renderer` or `Texture` trait is defined anywhere in the tree, and
  the six local crates listed above are the whole of what can be built. Where a
  source comment says "the renderer", it refers to the concrete X11 geometry
  module or Overview's temporary image presentation. Both stay in the existing
  backend; neither introduces a renderer trait or a selectable graphics backend.
- **No Vulkan backend.** `maverick-vk` is not a member of the workspace, not a
  directory in the tree, and not named by any manifest. There is no
  `compositor-vulkan` feature to select.
- **One layout.** `LayoutKind::Column` is the sole variant. The ViewNavigator
  handles navigation independently of the layout.
- **Lifecycle requests.** `maverick reload` and `maverick restart` check the
  EWMH owner of the current X screen and send a fixed message to its check
  window. The WM reuses the same actions as the keyboard shortcuts. Any client
  with access to this display can send those requests.
- **No feature that selects a backend.** A build has one shape. `cargo build`
  and `cargo build --no-default-features` compile the same code, and the
  installer's `--no-default-features` and `--with-compositor` spellings are
  rejected with a message saying there is nothing to select
  (`installer/install.sh:79-85`).

---

## Checking these claims

```bash
cargo fmt --all -- --check                            # read-only formatting gate
cargo build                                            # the only configuration
cargo check --workspace --all-targets                  # includes #[cfg(test)] code
cargo test --workspace                                 # the whole suite, no display required
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

A visual layer, if the window manager ever needs one, belongs behind the seam
this document describes: authoritative window manager state, one published
rectangle per window, and presentation that reads that state and writes none of
it back. The failure mode to avoid is re-projecting geometry the window manager
has already settled, so that what is on screen and what X11 holds disagree.
