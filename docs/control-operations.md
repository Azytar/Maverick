# Correlated control operations

`protocol` continues to negotiate the legacy control contract. A client opts in
on one socket connection with the exact frame:

```text
protocol 2 operations 2
```

The server replies `protocol 2 operations 2`. This opts in only to the
operations-v2 extension; it does not change legacy `dispatch` or `operate`.

Clients that need cancellation can negotiate the additive extension on that
connection with `protocol 2 operations 2 cancel 1`. The reply must match. This
does not change the behavior or response format of a plain operations-v2
connection. On an extended connection:

```text
cancel2 <generation> <lease> <sequence>
```

returns `cancellation` as `cancelled`, `already_cancelled`, `too_late`, `expired`,
or `unknown`. `cancelled` is linearized by an atomic state transition shared with
the WM thread: it guarantees that the WM will not begin the action. When the WM
processes the queued item, it records execution as `cancelled` under the same
operation key.
`too_late` means the WM has claimed the operation, so cancellation cannot
reverse it. Cancellation does not wait for the WM or block its event loop.
The monotonic claim deadline is two seconds from admission. If the WM has not
claimed an operation by then, it records `expired` and skips it when draining
the queue. This bounds queue residence; it does not interrupt an action the WM
has already claimed. The separate 750 ms observation deadline starts after
execution and does not change the execution result.
The permit registry is bounded to 256 keys, matching the result-history cap;
capacity pressure rejects new correlated operations instead of growing memory.

Targeted fullscreen is a separate additive capability. Negotiate
`protocol 2 operations 2 fullscreen 1` on the connection, then send:

```text
set_fullscreen2 <generation> <lease> <sequence> <xid> <true|false>
```

This uses the same `(generation, lease, sequence)` history and recovery key as
other operations. `result` remains usable with the plain operations-v2
negotiation. Cancellation can be combined explicitly with
`protocol 2 operations 2 fullscreen 1 cancel 1`.

Targeted focus is negotiated independently with
`protocol 2 operations 2 focus 1` (or `focus 1 cancel 1`) and sent as:

```text
focus_window2 <generation> <lease> <sequence> <xid>
```

The result carries separate `focus` evidence. `expected` identifies the
generation-scoped managed window incarnation; `request_sequence` orders the
WM's direct `SetInputFocus` request or its `WM_TAKE_FOCUS` offer marker;
`observed` identifies the managed instance named by a real Normal `FocusIn`
event, and `observed_sequence` records its X11 ordering. `matched` requires the
event to name the same incarnation at or after that request. A destroyed target
is `target_closed`, a conflicting post-request focus event is `mismatch`, a
later focus request can make pending evidence `superseded`, and a client that
does not produce a correlatable FocusIn remains `timeout` or `unavailable`.
Repeating the current focus may produce no new FocusIn; such an unchanged
operation is not given fabricated observation evidence. The WM continues to
drain X11 events without waiting on a client-side coordinator.

Targeted View moves negotiate `protocol 2 operations 2 move-view 1` (or
`move-view 1 cancel 1`) and send:

```text
move_window_view2 <generation> <lease> <sequence> <xid> <1-based-view>
```

The result carries `view_move` evidence. `matched` requires a non-delete
`_NET_WM_DESKTOP` `PropertyNotify` for the same managed incarnation at the
exact sequence of Maverick's `ChangeProperty` request. The request value
provides the observed desktop index. This proves the X server processed that
property write; it does not imply that the View is visible or that the client
rendered anything. It is observed on the WM event stream without a blocking
round trip.

Setting a floating window's geometry is negotiated independently with
`protocol 2 operations 2 window-geometry 1` (or its `cancel 1` form):

```text
set_window_geometry2 <generation> <lease> <sequence> <xid> <x> <y> <width> <height>
```

Coordinates use the root coordinate space and X11 interior dimensions. The
target must be a managed floating window on its active View. Maverick applies
the existing ICCCM size hints and workarea limits, then reports the exact
ConfigureWindow request and server geometry in `windows`. Tiled, hidden-View,
and unmanaged targets are rejected. This reports server geometry; it does not
claim that the client rendered it.

Targeted column resize is negotiated independently with
`protocol 2 operations 2 resize 1` (or its `cancel 1` form), then sent as:

```text
resize_window2 <generation> <lease> <sequence> <xid> <delta-pixels>
```

The XID identifies a managed tiled window; Maverick resolves its containing
column without changing focus. The target must belong to a currently visible
View so the operation can produce immediate geometry evidence. Floating,
fullscreen-blocked, hidden-View, and unmanaged targets are rejected. The
evidence set is every window in that visible View whose geometry is configured
by the resize reconciliation, including columns shifted by the width change.
Execution is `completed_unchanged` when the target column is already at its
limit or the requested delta is zero.

## Targeted XTEST key input

Raw keycode input is an explicit capability. Negotiate
`protocol 2 operations 2 input-keycode 1`, then send:

```text
input_keycode2 <generation> <lease> <sequence> <xid> <keycode>
```

The keycode is an X11 server keycode (8 through 255), not a keysym or text.
Maverick accepts only a currently managed, visible window that accepts direct
input. It records that window's management incarnation, then a single bounded
worker opens a separate X11 connection. Under a server grab, that worker checks
the target is viewable and that its `_MAVERICK_WINDOW_INCARNATION` property
still matches, saves the current X input focus, directs focus to the target,
sends one XTEST press/release pair, issues a server round trip, restores the
prior focus and releases the grab. A reused XID with a different or absent
incarnation property is rejected before input is sent.

The result is correlated by the same `(generation, lease, sequence)` key and
recovered with `result`; after the client wait expires it must not resubmit the
input under a new key. At most one key-input worker runs at once. While that
worker waits on X11, the WM event loop continues processing X11 and control
events. `input.server_processed: true` means the server processed the checked
XTEST press and release requests before the round trip completed. It cannot
prove that the application received, interpreted or acted on the key. The
operation therefore reports `observation: unavailable`.

Maverick rejects keycodes outside the server's configured range, hidden or
unmanaged targets, targets that do not accept direct input, and concurrent
input while the worker is occupied. If focus restoration or the X11 connection
fails, the operation reports failure without claiming successful delivery.
This capability is independent of cancellation and must be negotiated
explicitly.

## Targeted XTEST pointer input

Raw pointer buttons use the independent capability
`protocol 2 operations 2 input-pointer 1` and the request
`input_pointer2 <generation> <lease> <sequence> <xid> <x> <y> <button>`.
Coordinates are nonnegative X11 interior coordinates relative to the managed
window; buttons 1 through 5 are supported. Maverick accepts only a visible
managed window that accepts direct input. A single bounded worker checks the
window incarnation and viewability while holding a short server grab, rejects
active pointer buttons or keyboard modifiers, confirms the requested point is
topmost, directs focus and pointer to the target, sends one XTEST button
press/release pair, then restores the prior pointer and focus before ungrabbing.
The operation is admin-level input: it may cause the application to act.

`input.server_processed` means the X server processed the checked XTEST
requests. `input.pointer` reports the relative coordinates and button;
`input.keycode` is null. The result does not prove that the application handled
the event. If the point is obscured, the target has been replaced, or input
state cannot be restored, the operation fails rather than claiming delivery.
The key and pointer capabilities share the one-worker bound.

## Operation keys and recovery

An operation key is `(generation, lease, sequence)`. `generation` is
`wm_generation` returned by `identify`; it changes on every WM process start,
including re-exec. `session_id` remains the stable socket and identity-file key.
The client owns its lease token and increasing sequence. It sends:

```text
operate2 <generation> <lease> <sequence> <action>
result <generation> <lease> <sequence>
```

Under plain operations-v2 negotiation, only `grow_col` and `grow_col_pct` are
accepted. The targeted-fullscreen capability adds idempotent set-to-true and
set-to-false for one XID. The targeted-resize capability adds a pixel resize for
the column containing one XID. Fullscreen evidence includes every managed window that receives a
ConfigureWindow request during that fullscreen reconciliation, including
layout siblings. Resize evidence includes every configured window in the visible
View. Repeating an existing key returns its retained record. A
sequence at or below the lease high-water mark is rejected after its record is
evicted, so retrying never means execute again. A client timeout is not an
operation deadline: clients recover with `result` using the same key.

While a key is queued or running, `result` returns that point-in-time execution
state with `observation: "pending"` and an empty `windows` array. This progress
snapshot comes from the shared atomic permit and does not queue a read behind
the WM event loop. Query the same key again for the retained terminal record
and its fixed target set. A cancelled or expired permit can likewise be
reported before the WM archives its terminal record.

Records are bounded to 256 operations, 64 leases and 64 window instances per
operation. The per-window set is fixed when the action is admitted. If it cannot
be represented within those bounds, the operation is `unavailable`; it is never
reported as a partial match. Evicted records also return `unavailable`.

## Execution and observation

Execution and observation are independent fields. Execution states are
`queued`, `running`, `completed_changed`, `completed_unchanged`, `rejected`,
`failed`, `cancelled` and `expired`. Observation states are `pending`, `matched`,
`mismatch`, `target_closed`, `superseded`, `timeout` and `unavailable`.

For each affected tiled window the record contains its generation-scoped
incarnation, XID, pre-operation server geometry, expected wire geometry,
request sequence, observed geometry and status. Maverick allocates a fresh
incarnation on each management lifecycle and invalidates it on unmanage. A
reused XID therefore does not compare equal to an old operation target.

`matched` means that Maverick received a non-synthetic, root-targeted X11
`ConfigureNotify` for that exact managed incarnation, with an X11 sequence at
or after the operation's `ConfigureWindow` request, and the full reported
`x`, `y`, `width`, `height` and border width equalled the geometry sent by the
reconciler. Every member of the fixed affected set must match. This is evidence
of server geometry at the event's point in the request stream. It does not prove
application rendering or that geometry remained unchanged afterward.

`mismatch` means the same identity and request-sequence conditions hold, but
the server-reported geometry differs from the wire geometry. The first valid
post-request observation is retained for that window; a later repair configure
cannot rewrite it as evidence for the original operation. The Xvfb regression
uses a client selecting `ResizeRedirect`: the server keeps its old interior
size, reports the resulting geometry, and Maverick returns `mismatch`.

`ConfigureNotify` is used with the same X11 connection's request sequence and
only after Maverick's configure request was issued and flushed. The WM thread
continues draining X11 and control events; it does not wait for a separate
observer or a blocking round trip. A later successful operation that changes a
still-pending target marks the earlier evidence `superseded`. Destruction marks
that instance `target_closed`. Pending observations expire after 750 ms.

An operation that issues no configure request, such as a zero delta or a
single-column resize at its bound, is `completed_unchanged`; its observation
is `unavailable` because there is no post-operation server event to establish a
new observation interval. The earlier geometry remains in `before` and is not
misrepresented as a post-operation observation.
