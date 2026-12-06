# Mission 05 — X11 accounting and architectural consolidation

Branch: `engineering/native-rust-suite`
Baseline: `5995e5dfc853bc87a692fc219f9c33fed6af3a5a`
Machine: Linux, Xvfb 1280x800x24 / 1024x768x24 for the native scenarios

Outcomes use **VERIFIED**, **INFERRED**, **UNVERIFIED**, **BLOCKED** or
**NOT RUN** for the item they describe. A latency result marked UNVERIFIED was
measured but is inside the machine's noise; it is not a claimed speedup.

## 1. Baseline and resources

| Item | Value |
| --- | --- |
| Commit | `5995e5dfc853bc87a692fc219f9c33fed6af3a5a` |
| Release binary | `target/baseline/maverick-5995e5d` |
| Binary SHA-256 | `b7dd38f1161f701f1ce81bad6bbd6c9a8936cc7e397dbd0b7b6e8a9c7535ab84` |
| Size | 1,293,848 bytes |
| Features | default (Minimal: no `control-ipc`) |
| Profile | `release`: opt-level 3, LTO enabled (`lto = true`), 1 codegen unit, `panic = abort`, stripped |
| Toolchain | rustc 1.100.0 (`0ef1bc386` 2026-11-09); MSRV check with 1.85.0 |
| Config | compiled defaults; workloads set `XDG_CONFIG_HOME` to an empty private tree |
| Environment | isolated Xvfb per run, private `XDG_RUNTIME_DIR`, no contact with the real session |
| Disk at start | 6.7 GiB free |
| Disk at end | 18 GiB free after the test/bench campaigns (reconstructible artifacts only) |

The bundle was re-hashed after the campaign and still matches. The candidate
release binary is 1,294,168 bytes (+320 bytes).

## 2. Architecture before/after

Line counts are of the source files, not a quality measure.

| File | Before | After | Responsibility after |
| --- | ---: | ---: | --- |
| `src/backend/x11/render.rs` | 4368 | 4240 | arrange/present/geometry/focus pipeline and the single geometry sink |
| `src/backend/x11/stacking.rs` | — | 200 | z-order computation, raise dedup, float stack ordering |
| `src/backend/x11/mod.rs` | 2235 | 1585 | `WindowManager` ownership, event loop, dispatch, run-time setup |
| `src/backend/x11/keymap.rs` | — | 713 | XKB/core keymap reading, layout resolution, grab planning |
| `src/work.rs` | — | 481 | opt-in semantic counters, per-operation aggregation, report |
| `maverick-x11/src/accounting.rs` | — | 469 | opt-in `RequestConnection`/`Connection` wrapper |

Two cohesive extractions were made, one from each required file:

- `render.rs` → `stacking.rs`: `stack_overlay`, `raise` and
  `append_float_stack_order`, with the stacking cache and scratch buffers
  staying owned by `WindowManager`.
- `mod.rs` → `keymap.rs`: the keyboard model (`KeyboardState`, XKB and core
  layout resolution, grab planning, mask helpers). It is a pure module over the
  keymap snapshot the WM owns; only `fetch_keyboard_state` reads X.

Ownership did not change: `WindowManager` still owns the connection, keymap,
applied geometry, stacking cache, protocol cache and scratch buffers. The new
modules borrow from it and never duplicate it. No `Rc`, `RefCell`, `Arc` or
`Mutex` was added to solve a borrow introduced by the extraction. Fields and
functions are `pub(super)` only where a sibling module really uses them.

## 3. Instrumentation

### Protocol counters (VERIFIED)

`maverick-x11` gains an off-by-default `request-accounting` feature. With it,
`XConn` is `accounting::CountingConn`, a delegating wrapper implementing the
same x11rb `RequestConnection`, `Connection`, `AsRawFd` and `AsFd` traits. It
records:

- requests with a reply, without a reply, and with FDs;
- major opcode, and minor opcode only in the extension opcode space;
- bytes sent, send errors;
- waits invoked (`wait_for_reply*`, `check_for_raw_error`);
- synchronous error checks, flushes and discarded cookies;
- extension-information calls and prefetches;
- the extended sequence-number span.

The default build keeps `XConn = XCBConnection`; there is no wrapper, branch or
counter. Without the feature the released binary is byte-for-byte the old
connection type.

### Semantic counters (VERIFIED)

With the root `work-accounting` feature (which enables
`maverick-x11/request-accounting`) `src/work.rs` counts events dispatched,
actions, commands, effects, layouts, presentations, reconciliations, clients
inspected, windows modified, geometry emitted, focus updates, stacking updates,
EWMH writes and resolved keys. Both protocol and semantic deltas are aggregated
per operation label (`event:MapRequest`, `flush_pending`, `effect:FocusWindow`,
...) and written once at shutdown to `MAVERICK_ACCOUNTING_PATH`. Nothing is
printed per request; nested operations are transparent so an event's aggregate
includes the work it caused.

### Exact coverage and its limits (VERIFIED by design and calibration)

| Traffic | Observed? |
| --- | --- |
| Requests the WM issues through x11rb extension traits | Yes |
| Requests libX11 issues for the shared `Display*` (e.g. `XSync`) | **No** |
| `QueryExtension` x11rb sends internally while bootstrapping | **No** (the caller is counted) |
| `BIG-REQUESTS::Enable` sent internally | **No** |
| Connection setup handshake | **No** |
| Waits that actually blocked | **Not distinguishable**; waits are counted when invoked |
| Round trips | **Not claimed**: one wait is not one round trip |

The sequence span exposes the gap: in the 2-window session 507 requests were
counted over a span of 748 sequence numbers, so at least 241 requests reached the
socket without crossing the boundary. It is a lower bound, not a full count.

### Calibration (VERIFIED)

`maverick-x11/tests/request_accounting.rs` runs against a real Xvfb and passed
5/5: a void request, a reply request, four grouped requests with deferred waits,
a synchronous error check on a dead window, a flush, an extension query, and a
discarded cookie with a sequence-span check.

## 4. Cost map

Instrumented debug build, one Xvfb, N xterms, one report per run. `MapRequest`
aggregates the work for N managed windows. These are observed X11 requests, not
latency.

| N | requests | per window | waits | checks | layouts | geometries | configure | grab_button | get_property |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 81 | 81.0 | 14 | 1 | 1 | 1 | 2 | 51 | 12 |
| 10 | 954 | 95.4 | 135 | 10 | 10 | 55 | 110 | 510 | 120 |
| 50 | 7774 | 155.5 | 673 | 50 | 50 | 1275 | 2550 | 2550 | 600 |
| 100 | 23049 | 230.5 | 1328 | 100 | 100 | 5050 | 10100 | 5100 | 1200 |

Linear in N: grabs (51/window), map-time property reads (12/window), EWMH
writes. Quadratic in N: `ConfigureWindow` ≈ N²: every new column changes the
widths of all existing columns, so one arrange per map legitimately reconfigures
every managed window. The asymptotic claim is from the request model, not from
four latency samples.

Focus campaign, 10 windows, 20 repetitions:

| Scenario | focus updates | `SetInputFocus` | `ChangeProperty(_NET_ACTIVE_WINDOW)` | `ConfigureWindow` |
| --- | ---: | ---: | ---: | ---: |
| Focus the already-active window | 20 | 20 | **1** | 0 |
| Alternate two windows | 20 | 20 | 20 | 200 |
| Cycle all 10 windows | 20 | 20 | 20 | 200 |

Alternating windows moves the camera because each window is its own column, so
the 10 reconfigures per pass are not redundant. Focusing the active window costs
no geometry.

## 5. Optimizations

### Accepted: skip an identical `_NET_ACTIVE_WINDOW` rewrite (VERIFIED work reduction)

`ActiveWindowCache` records what the WM last published; an identical value is
not written again, and teardown invalidates the cache because it deletes the
property. Measured: 20 repeated activations of the active window produced 20
focus updates and **one** `ChangeProperty` instead of 20. A deterministic unit
test pins the cache contract. Latency effect: UNVERIFIED (below noise).

### Discarded: further geometry suppression on same-window focus

The already-active focus path already emits zero `ConfigureWindow`. When focus
does move, the camera changes in every measured scenario, so skipping the
arrange would not be provably equivalent (stacking peek and
`presented_maximize` can change with focus). Rejected as unjustified complexity.

### Not changed: per-window button grabs

51 `GrabButton` requests per managed window are the exact modifier variants a
lock-state-correct Mod4 grab needs (8 lock combinations × 6 button roles plus 3
plain buttons). No reduction was found that preserves behaviour.

## 6. ABBA comparisons

A = candidate `target/release/maverick`, B = preserved baseline. Interleaved,
same machine, same workloads. For focus, n = samples × repetitions per side;
for manage, each mapped window is a sample, so n = (windows − warmup) ×
repetitions. The earlier campaign's 940 per side is therefore
(50 − 3) × 20: requested windows 50, warmup 3, repetitions 20, samples per
campaign 47, aggregated 940. Nothing is discarded beyond the warmup.

| Workload | Windows | A p50 | B p50 | A p95 | B p95 | Reading |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| focus | 10 | 709.7 µs | 781.9 µs | 1553.8 µs | 1592.7 µs | no demonstrated gain |
| focus | 50 | 1871.8 µs | 1878.0 µs | 2484.2 µs | 2580.4 µs | no demonstrated gain |
| manage | 10 | 1791.4 µs | 1645.2 µs | 3595.9 µs | 2325.0 µs | candidate not faster |
| manage | 50 | 2870.5 µs | 2699.7 µs | 5335.9 µs | 4078.2 µs | candidate not faster |

Standard deviations were 300–2000 µs; none of these differences is outside the
noise, and the manage medians lean against the candidate. No speedup is
claimed.

An A/A run (both sides the same candidate binary, focus, 10 windows, n=60 per
side) measured p50 1468.3 µs vs 934.4 µs with sd 746.3 vs 700.8 µs. Identical
code produced a 57% median difference, which is the scale of the noise any of
the A/B numbers above must be read against.

## 7. WM_PROTOCOLS coherence

The map-time pipeline reads `WM_PROTOCOLS` with the other properties, and
`PropertyNotify` removes the cached list (including on `DELETE`). `has_protocol`
only round-trips on a cache miss and does not cache a failed read. Three native
scenarios were added and pass against a real server:

- `wm_take_focus_declared_after_map_is_offered`;
- `wm_delete_window_declared_after_map_is_used_for_close` (the window survives:
  the request is cooperative, not a kill);
- `withdrawn_wm_take_focus_is_not_offered` (the focus request is observed first;
  only the absence has a bounded settle).

No incoherent cache was found, so no functional fix was needed.

## 8. Work budgets implemented

- `ActiveWindowCache`: an identical known value must not be written; an
  invalidated cache must write. Deterministic unit test.
- `append_float_stack_order`: every pending member is emitted exactly once,
  including with cycles and missing parents (existing property tests, retained).
- Reconciling an unchanged projection emits zero geometry (existing property
  test, retained).

No millisecond threshold is used as a gate.

## 9. Validation

Each command was run in this worktree.

| Check | Outcome |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo check --workspace --all-targets --locked` | PASS |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS |
| `cargo test --workspace --all-targets --all-features --locked` | PASS (592 in the WM binary) |
| `cargo test -p maverick --all-targets --no-default-features --locked` | PASS (584) |
| `cargo test -p maverick --features control-ipc --all-targets --locked` | PASS (592) |
| `cargo +1.85.0 check --workspace --all-targets --all-features --locked` | PASS |
| `maverick-xtask test all` | 19 PASS, 1 SKIPPED, 0 FAIL, 0 BLOCKED, 0 NOT RUN |
| `request_accounting` calibration (Xvfb) | 5/5 PASS |
| Dynamic `WM_PROTOCOLS` scenarios (Xvfb) | 3/3 PASS |

The SKIPPED step is the independent `maverickctl` client suite (its checkout is
not part of this worktree). Remote CI was not executed.

## 10. Runtime graph and resources

The benchmark reports one thread, 5 file descriptors, ~4.3 MiB RSS and ~1.8 MiB
PSS for the WM process: the single X connection, the control self-pipe only when
`control-ipc` is built, and no new production thread or process. The idle
workload remains a blocking wait (no busy loop).

## 11. Blockers and uncertainties

- **Partial coverage** of X11 traffic: libX11 and x11rb-internal requests are
  outside the wrapper. This is inherent to instrumenting at the x11rb boundary
  and is reported, not hidden.
- **Waits versus blocking**: not distinguishable without owning libxcb's reply
  queue. Only waits invoked are reported.
- **Latency**: no change is demonstrated; ABBA medians are within noise.
- **XTEST/fullscreen**: still UNRESOLVED (pre-existing).
- **CI**: remote CI NOT RUN.
- `cargo test all` ran on 1.100.0; the 1.85.0 run was `cargo check` only, as the
  mission specified.

## 12. Recommended next mission

Use the per-operation counters to attack the quadratic manage cost only if the
layout itself can avoid full reconfiguration when a column is added (measure
first), and extend the accounting to the Xlib/internal traffic by owning a
second, independent XCB request counter if full traffic coverage is ever
required. Resolve the XTEST/fullscreen ordering anomaly before trusting any
fullscreen benchmark.
