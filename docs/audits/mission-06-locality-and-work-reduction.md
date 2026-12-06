# Mission 06 — algorithmic locality and X11 work reduction

Branch: `engineering/native-rust-suite`
Starting commit: `ea522d842929da502f2c17564b26fa0e30cb7e9a`
Machine: Linux, 4 CPUs, Xvfb 800x600x24 (the native suite default), 16 GiB free
at the start and 12 GiB at the end (the `target/` tree, 11 GiB, is
reconstructible; the preserved binaries are listed below).

Outcomes use **VERIFIED**, **INFERRED**, **UNVERIFIED**, **BLOCKED** or
**NOT RUN** for the item they describe. A latency result marked UNVERIFIED was
measured but is inside the machine's noise; it is not a claimed speedup.

## 1. Git state and commits

The worktree was clean at `ea522d8`. Six commits were added before this
document:

| Commit | Subject |
| --- | --- |
| `e18ef7a` | bench: capture the WM work-accounting report per campaign |
| `c53da5a` | x11: raise only the stacking suffix that is out of order |
| `b837e09` | x11: deduplicate lock-modifier grab variants |
| `578d2ea` | layout: pin the camera-induced cost of opening a column |
| `21d5d98` | x11: keep the last occurrence in the stacking order cache |
| `420a303` | bench: add a burst manage mode |

Nothing was pushed and no historical branch was touched.

## 2. Binary identification

| Role | Path | SHA-256 | Size |
| --- | --- | --- | --- |
| Baseline release (`ea522d8`) | `target/preserved/maverick-ea522d8-release` | `a6a34d8b5620bbb0cdec74f224ff660559a6b5f4963e23aaa95ebd217ccd0f2b` | 1,294,168 B |
| Baseline instrumented | `target/preserved/maverick-ea522d8-accounting` | `b454a5d2d824d94f04966707b8446d32a1c563bfa5868f62e6ae423822560738` | 48,394,400 B |
| Candidate release | `target/release/maverick` | `26aa2c94ad29466b94045e215ce3bc188830adca00ceb4a0f498daa167252786` | 1,295,400 B |
| Candidate instrumented | `target/preserved/maverick-candidate-accounting` | `d53d8495ce5058b5c8b0c11b910619bf68a4d8ad800bfa250fe69881edca2ae6` | debug + debuginfo |

Toolchain: rustc 1.100.0 (`0ef1bc386` 2026-11-09) for the campaigns; MSRV
1.85.0 for the compatibility run. Features: default (Minimal) for the release
binaries; `work-accounting` (which enables
`maverick-x11/request-accounting`) for the instrumented ones. Config: the
benchmark configuration (`focus_mouse = false`, `warp_cursor = false`,
`view_count = 3`, no autostart) plus compiled defaults. Every campaign runs in
its own Xvfb with a private authority file and runtime directory; the real
session is never contacted.

## 3. Baseline reproduced

The instrumented `ea522d8` binary was driven through `cargo xtask bench manage`
with `MAVERICK_BENCH_ACCOUNTING=1`. Counters are from the
`event:MapRequest` aggregate (N managed windows, one report per run).

| N | requests | waits | layouts | geometries | ConfigureWindow | GrabButton | GetProperty |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 82 | 15 | 1 | 1 | 2 | 51 | 13 |
| 10 | 964 | 150 | 10 | 55 | 110 | 510 | 130 |
| 50 | 7824 | 750 | 50 | 1275 | 2550 | 2550 | 650 |
| 100 | 23149 | 1500 | 100 | 5050 | 10100 | 5100 | 1300 |
| 250 | 114124 | 3750 | 250 | 31375 | 62750 | 12750 | 3250 |
| 500 | 415749 | 7500 | 500 | 125250 | 250500 | 25500 | 6500 |

The documented relations hold exactly: geometries `N(N+1)/2`, ConfigureWindow
`N(N+1)`, GrabButton `51N`, GetProperty `13N` in this environment. The mission-05
table recorded `81` requests and `12N` GetProperty (`81`, `954`, `7774`,
`23049`); every other counter matches. The one-request-per-window difference is
a `GetProperty`, i.e. one more round trip at map time, and is recorded here
rather than smoothed away. It is not attributed to this mission's changes: the
baseline binary is `ea522d8` itself.

### What each interval covers (VERIFIED by construction)

- **Server and WM startup, readiness**: outside every sample and outside the
  `MapRequest` aggregate. `Scenario` waits for `_NET_SUPPORTING_WM_CHECK`
  before the first client.
- **Sequential manage sample**: from `create_client` (create + map) until
  `_NET_CLIENT_LIST` contains that window. It includes the client's own
  create/map requests, the WM's dispatch of `MapRequest` (layout, present,
  reconcile, geometry, stacking, EWMH publication) and the observer's polling
  round trips. The accounting aggregate covers only the WM's x11rb traffic
  during that dispatch, not the test client's requests nor the observer's.
- **Burst sample**: from the first create to the last window being published;
  one total, not a per-window latency.
- **Focus sample**: send `_NET_ACTIVE_WINDOW` until the published active window
  and the real X input focus both equal the target.
- **Idle**: a bare server round trip.
- **Cleanup and shutdown**: outside the aggregate. The report is written at
  shutdown, and the file is read only after the owned WM is reaped.

The accounting boundary is x11rb only (see the mission-05 limits): libX11
traffic, the connection handshake and x11rb's internal extension bootstrap are
not counted. Waits are counted when invoked, not when they block.

## 4. Exact explanation of ConfigureWindow

**VERIFIED.** Two independent sources issue one `ConfigureWindow` each per
managed window on every map:

1. `render::emit_geometry` (the single geometry sink) writes x/y/width/height/
   border for each placement whose desired rect differs from `AppliedState`.
2. `stacking::stack_overlay` re-raised the whole canonical order whenever it
   changed. A new tile changes the order, so all N windows received a
   stack-only `ConfigureWindow`.

Adding a column retargets the camera to the new focused column, so every
existing column's screen x changes: all N placements are genuinely new. That
gives one geometry request per placement, and the full re-raise gave a second.
Hence ConfigureWindow = 2 × geometries. At N=100: 5050 + 5050 = 10100.

After raising only the out-of-order suffix (section 7), the same run measures
5150 = 5050 geometry + 100 raises, one raise per map. The identity
`ConfigureWindow = geometries + N` now holds.

## 5. Inherent cost of the Scroll policy

**VERIFIED, policy unchanged.** Column widths are a fraction of the workarea,
independent of the column count (`ribbon_geom_into`). Appending a column does
not resize the others, but `ideal_scroll` centers the focused column, so the
camera moves by the new column's width plus the gap. Every column's screen
position therefore changes and every placement must be written. The new test
`layout::tests::opening_a_new_column_scrolls_every_existing_column` pins this:
widths and borders are identical before/after, x differs for every existing
column.

That is the remaining `N(N+1)/2` geometry requests. It is not eliminated, and
it is not presented as if it were.

## 6. Avoidable costs identified

- **Full re-raise on any order change** (`stacking.rs`): only the suffix that
  cannot already be a subsequence of the applied order needs to be raised.
- **Duplicate lock-modifier grab variants** (`keymap.rs`): `mod_variants`
  produced eight bit combinations even when NumLock/ScrollLock are unmapped,
  so the same button/mask was grabbed repeatedly.
- **Latent duplicate in the cached order**: a `FullscreenPolicy::True` tile is
  named both in its column and in the presented overlay. Raising the raw list
  leaves the last occurrence on top, so the cache had to store that effective
  order; without it, a later diff could skip a raise that was still owed (this
  was found by the native stacking regression after the first change).

## 7. Optimizations implemented

### Raise only the unsettled stacking suffix (VERIFIED)

A raise moves a window to the top. If a prefix of the desired bottom-to-top
order is already a subsequence of the applied order, raising only the suffix in
order produces exactly the desired managed order. `settled_prefix` computes
the longest such prefix greedily; `keep_last_occurrence` normalizes the order
first. Five unit tests cover append, reorder, removal, an empty/unrelated
previous order and a new tile below overlays.

### Deduplicate lock-modifier grab variants (VERIFIED)

`mod_variants` now yields each distinct mask once (an iterator, no
allocation). Three unit tests cover zero, one and three distinct lock columns.
The grab set is `3 + variants × 6`; with all three lock columns distinct it is
still the minimal 51.

## 8. Optimizations discarded

- **Visibility-gated geometry writes** (skip windows fully off-screen):
  discarded. It makes the desired geometry diverge from the server for
  invisible windows and defers the write until they scroll in, which this
  mission's rules forbid ("do not turn a necessary N-window update into an
  apparently O(1) operation by hiding effects or deferring work"; no divergence
  between logical, desired and effective geometry). No safe variant was found
  that keeps all three consistent.
- **Focus fast path** (skip `SetInputFocus` when the mirror already names the
  window): not implemented. `SetInputFocus` also sets `revert_to`; the mirror
  cannot prove the server's current revert mode came from us, so skipping could
  change what happens when the window becomes unviewable. One request per
  activation is the correct cost of applying focus.
- **Event grouping to reconcile once per burst**: the loop already drains all
  queued events and settles `pending` once per turn, and mission 05 measured
  dropping the eager manage arrange as no gain. A burst campaign measures the
  same request counts as a sequential one (section 13), so there is no work to
  remove without changing when clients are managed and focused.

## 9. Counters before/after

Candidate (final binary), same campaign:

| N | requests | geometries | ConfigureWindow | GrabButton |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 58 | 1 | 2 | 27 |
| 10 | 679 | 55 | 65 | 270 |
| 50 | 5399 | 1275 | 1325 | 1350 |
| 100 | 15799 | 5050 | 5150 | 2700 |
| 250 | 76999 | 31375 | 31625 | 6750 |
| 500 | 278999 | 125250 | 125750 | 13500 |

Every row was measured with the final candidate binary; the relations
`configure = geometries + N` and `grab = 27N` hold on all of them.

## 10. Work reduction per operation

At N=500: requests 415749 → 278999 (-136750, -32.9%), ConfigureWindow
250500 → 125750 (-124750, -49.8%), GrabButton 25500 → 13500 (-12000, -47.1%).
Geometries are unchanged at 125250. Per mapped window the average request count
falls from 831.5 to 558.0. At N=250: 114124 → 76999 (-32.5%), ConfigureWindow
62750 → 31625 (-49.6%), GrabButton 12750 → 6750 (-47.1%).

## 11. Scalability to 250 and 500

Executed with both preserved instrumented binaries. The `N(N+1)` geometry
relation continues at 250 and 500 (section 3 and 9); the reduction is a
constant-factor reduction of that curve, not a change of its shape. 1000 windows
was not run: 500 already took 7 s of WM CPU per campaign and the disk budget is
finite, and the mission marks 1000 as exploratory.

## 12. Marginal and cumulative cost

Requests, cumulative vs marginal for the last 250 windows:

| Binary | cumulative 250 | cumulative 500 | marginal 250→500 |
| --- | ---: | ---: | ---: |
| baseline | 114124 | 415749 | 301625 |
| candidate | 76999 | 278999 | 202000 |

The marginal cost is still far above the average of the first 250: the
geometry term stays quadratic because of the Scroll centering described in
section 5. The optimization lowers the constant, it does not remove the term.

## 13. Sequential vs burst

At N=10 the burst and sequential campaigns of the same binary produced
identical counters: 679 requests, 65 ConfigureWindow, 270 GrabButton. The WM
manages each `MapRequest` as it is dispatched, so a burst is a sequence of the
same transitions; the event loop only removes wakeups, not per-window work.
Burst totals (instrumented debug, one sample, single-sample variance is large):
13.3 ms at 10, 120.7 ms at 50, 369.9 ms at 100. They are totals for the set
and are not comparable with the per-window sequential samples.

## 14. ABBA and A/A

A is `target/release/maverick` (candidate), B is the preserved baseline;
interleaved, 50 windows, two repetitions, 94 samples per side after warmup.

| Workload | A p50 | B p50 | A p95 | B p95 | Reading |
| --- | ---: | ---: | ---: | ---: | --- |
| manage | 2568.1 µs | 2973.8 µs | 4351.3 µs | 5621.4 µs | within noise |

Standard deviations were 807.8 µs (A) and 1117.7 µs (B). An A/A run (both
sides the same candidate binary, same workload and size) measured p50
3689.1 µs vs 3536.5 µs with sd 1917.3 and 1736.5 µs. Identical code differs by
about 4% here and by 57% in the mission-05 A/A control, so no latency speedup is
claimed. The request reduction is exact and does not depend on these samples.

The WM CPU reported by the 500-window campaigns was 8.57 s for the baseline and
5.16 s for the candidate. The campaigns were not interleaved, so this is
INFERRED from an exact request reduction, not a controlled speedup claim.

## 15. Resource use

Release idle workload: RSS 4296 KiB, PSS 1778 KiB, 5 file descriptors, 1 thread.
No runtime dependency, thread or process was added. The idle path remains a
blocking wait (no busy loop).

## 16. Deterministic budgets added

- `stacking::tests::settled_prefix*` (5 tests): the raise count for a given
  order transition.
- `stacking::tests::keep_last_occurrence*` (2 tests): the cached order equals
  the effective stack.
- `keymap::tests::mod_variants*` (3 tests): the exact distinct grab masks.
- `layout::tests::opening_a_new_column_scrolls_every_existing_column`: the
  inherent geometry cost of a column append.
- Existing budgets retained: no geometry for an unchanged projection, one
  emission per pending configure, and the `ActiveWindowCache` write/skip
  contract.

No millisecond threshold is used as a gate.

## 17. Explicit differential results

- Baseline vs baseline: the reproduced counters in section 3 are consistent
  across the four historical sizes and the two new ones.
- Baseline vs candidate: same geometry relation; ConfigureWindow and
  GrabButton reduced exactly as derived (sections 9–10).
- Negative control: the pre-fix candidate failed the native stacking matrix
  ("exit exclusive restores dock") and passes after the order normalization.
  That is the duplicate-order defect being detected, not a weakened assertion.
- The native stacking matrix, input suite, floating suite, lifecycle, restart,
  control and the maverick-x11 protocol suite all pass against a real Xvfb
  (`cargo xtask test all`).

## 18. X11 notification tests

Stacking is asserted through `QueryTree` snapshots, focus through
`GetInputFocus`, geometry through `GetGeometry`, EWMH through root properties
and the dock pixel through `GetImage`; the stacking matrix checks that the
condition remains true after a settle, not only at the moment it was first
observed. The new raise policy changes only the number of requests used to
reach the same final order; no client notification contract changed, and the
stacking matrix exercises exclusive/ribbon fullscreen, dock restart, peer
insertion and peer reveal.

## 19. Architectural changes

None beyond two private helpers in `stacking.rs` (`settled_prefix`,
`keep_last_occurrence`). No module was split or merged, no state was duplicated,
and no `Rc`/`RefCell`/`Arc`/`Mutex` was added. `maverick-core` and
`maverick-sys` were not decomposed.

## 20. XTEST status

`xtest_chords_reach_the_installed_passive_grabs` and
`xtest_after_fullscreen_keeps_reaching_the_wm` pass against Xvfb. The historical
Wine/fullscreen XTEST delivery anomaly was **not reproduced**, so it stays
**UNRESOLVED** rather than being declared fixed. The 60 ms same-binding
suppression is intentional (`on_key`) and is exercised by the stacking peer
reveal, which waits past it; a deterministic boundary test would require an
injected clock, which the project deliberately does not have.

## 21. Exact test results

Each command was run in this worktree.

| Check | Outcome |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo check --workspace --all-targets --locked` | PASS |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS |
| `cargo test --workspace --all-targets --all-features --locked` | PASS (603 in the WM binary) |
| `cargo test -p maverick --all-targets --no-default-features --locked` | PASS (595) |
| `cargo test -p maverick --features control-ipc --all-targets --locked` | PASS (603) |
| `cargo +1.85.0 check --workspace --all-targets --all-features --locked` | PASS |
| `cargo +1.85.0 test -p maverick --bin maverick --locked` | PASS (595) |
| `cargo xtask test all` | 19 PASS, 1 SKIPPED, 0 FAIL, 0 BLOCKED, 0 NOT RUN |
| Native stacking matrix | PASS (13.1 s) |
| Native input suite | 12/12 PASS |
| Request-accounting calibration | NOT RUN in this campaign (needs `request-accounting` + Xvfb; run in mission 05, 5/5) |

The SKIPPED step is the independent `maverickctl` client suite (its checkout is
not part of this worktree). Non-accounting builds were checked to contain no
accounting instrumentation: `MAVERICK_ACCOUNTING_PATH` occurs 0 times in the
default debug binary and once in the instrumented one.

## 22. Real execution with Rust 1.85

`cargo +1.85.0 check --workspace --all-targets --all-features --locked` and
`cargo +1.85.0 test -p maverick --bin maverick --locked` (595 passed, 3
ignored) were both executed; the 1.85 run is a real test execution, not only a
`check`.

## 23. Runtime graph and executable size

One WM process, one X connection, 5 FDs, 1 thread, no new runtime crate. The
candidate release binary is 1,295,400 bytes against the baseline's 1,294,168
(+1,232 bytes) with the same release profile (opt-level 3, LTO, one codegen
unit, abort on panic, stripped).

## 24. CI status

Remote CI was **NOT RUN**. Nothing here claims otherwise.

## 25. Storage

16 GiB free at the start, 12 GiB at the end. `target/` is 11 GiB and
reconstructible; the preservation bundle is about 50 MB (the instrumented debug
binary dominates). No source or historical branch was deleted.

## 26. Blockers and uncertainties

- **Partial accounting coverage** of X11 traffic (x11rb boundary only), as in
  mission 05. VERIFIED limitation.
- **Waits vs blocking** are not distinguishable. VERIFIED limitation.
- **Latency**: no speedup demonstrated; A/A noise is comparable to any A/B
  difference. UNVERIFIED.
- **One extra GetProperty per window** relative to the mission-05 table in this
  environment; the cause was not investigated. UNVERIFIED, not attributed to
  this mission.
- **XTEST/fullscreen**: not reproduced; UNRESOLVED.
- **Burst sample**: one total per count, not a distribution. VERIFIED shape,
  small sample.
- **1000 windows**: NOT RUN (exploratory).
- **Remote CI**: NOT RUN.

## 27. Recommended next mission

If further work reduction is wanted, attack the remaining `N(N+1)/2` geometry
writes only by a design that keeps desired and server geometry consistent, for
example a Scroll policy that does not re-center when the focused column is
already fully visible (a product decision, not a benchmark tweak), evaluated
for 250 and 500 windows. A second independent XCB request counter would close
the accounting coverage gap. The Wine/fullscreen XTEST ordering should be
reproduced before it is trusted or fixed.
