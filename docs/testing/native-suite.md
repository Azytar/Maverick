# Native Rust test suite

The native suite replaces the Python/Bash/C X11 harnesses incrementally. It is
Rust-only on its execution path: `maverick-testkit` owns the Xvfb, authority
file, processes and X11 clients, and `xtask` is the single entry point. The
legacy harnesses remain available for equivalence work, but the native suite
never invokes them.

## Crates

| Component | Kind | Responsibility |
| --- | --- | --- |
| `maverick-testkit` | workspace member, `publish = false` | Process, environment, deadline and X11 fixtures; X11 client and oracle helpers |
| `maverick-xtask` | developer binary | Test groups, reporting, CI entry point |

`maverick-testkit` is absent from every production dependency graph. Only
`xtask` and test targets depend on it.

## Isolation model

- **Private environment.** `PrivateEnvironment` creates a `0700` HOME and
  `XDG_RUNTIME_DIR`/`CONFIG`/`STATE`/`CACHE`/`TMPDIR` tree. It is applied to one
  `Command`; the test process's own environment is never mutated.
- **Private server.** `X11Laboratory` starts Xvfb on a fresh display number
  from a per-process counter (starting at `:90`, away from real sessions) with
  `-noreset`, so the server never resets and recreates its socket or forgets
  state when the last client disconnects. TCP is disabled with `-nolisten tcp`.
- **Private authority.** A random 16-byte `MIT-MAGIC-COOKIE-1` is written to a
  `0600` Xauthority file covering the display numbers Xvfb may choose. Clients
  receive `XAUTHORITY`; in-process x11rb connections pass the cookie
  explicitly.
- **Real readiness.** A display is ready only after a completed X11 handshake
  and a `GetInputFocus` round trip, not because the process is still alive.
- **Owned cleanup.** Every process is a `ProcessGuard` in its own process
  group. Drop sends `SIGTERM`, waits on a deadline, then escalates to
  `SIGKILL` and reaps. No `pkill`, `killall` or name-based search exists.
- **PID reuse.** The child is not reaped while termination is decided, and
  signals use a `pidfd` when the kernel provides one.
- **No socket deletion.** The laboratory never removes X sockets or lock files
  it did not create; Xvfb tears down its own on graceful termination.
- **Concurrency.** A per-process monotonic display counter (numbers are not
  reused until the range wraps), a per-laboratory authority file and a
  temporary tree make concurrent laboratories independent. Startup is
  serialized within one process only across spawn and readiness; the
  laboratories then run concurrently. Readiness is bounded polling of a real
  connection, and the socket's kernel-reported peer must be the Xvfb this
  laboratory spawned.

## xtask interface

| Command | Runs | Requires Xvfb |
| --- | --- | --- |
| `cargo xtask test` | Same as `test offline` | No |
| `cargo xtask test offline` | Workspace tests with all features and defaults, plus the WM without default features | No |
| `cargo xtask test core` | `maverick-core`, `maverick-sys`, `maverick-toml`, `maverick-x11` offline | No |
| `cargo xtask test x11` | Xvfb laboratory contracts, `maverick-x11` ignored protocol tests, native stacking | Yes |
| `cargo xtask test regression` | Native stacking matrix | Yes |
| `cargo xtask test lifecycle` | Native WM shutdown and client-death scenarios | Yes |
| `cargo xtask test input` | Native input, focus and `WM_HINTS` scenarios | Yes |
| `cargo xtask test floating` | Native floating, transient, dock and presentation scenarios | Yes |
| `cargo xtask test restart` | Reload and restart through XTEST key chords and separate invocations of the release binary | Yes |
| `cargo xtask test all` | `offline` + `core` + `x11` + `lifecycle` + `input` + `floating` + `restart`, with the testkit hardening suite | For the X11 groups |
| `cargo xtask bench [workload]` | Native latency and resource campaign (`manage`, `focus`, `fullscreen`, `unmanage`, `idle`, plus the opt-in `restart` lifecycle workload) | Yes |
| `cargo xtask compare --baseline A --candidate B` | The same client script against two binaries, diffing normalized server observations | Yes |
| `cargo xtask x11` | Legacy Python/C campaign (transitional equivalence only) | Yes |

Run `cargo test --locked -p maverick-core --test topology` for the display-free
monitor suite. It covers all 64 ordered nonempty subsets of four outputs as
both initial and final configurations at three widths (12,288 transitions).
The oracle checks placement completeness as well as structural invariants.

`cargo xtask test floating` includes a RandR 1.5 case on Xvfb. The test adds
a primary logical monitor, removes it and releases a dock. It compares the
session across a restart to catch duplicate membership on an inactive View.
A second case selects an empty output by keyboard and moves a client to a
different output, checking focus and both desktop properties. Physical cable
changes, suspend/resume and driver timing still require a real session.

The `restart` group compares X server snapshots across exec. The PID survives
and X can reuse a window ID, so the tests wait for the first readiness record
before counting replacements. They also check that the CLI refuses absent or
foreign managers and that malformed messages leave the session alone.

The autostart cases inspect the private WM's direct child PIDs and argument
lists. They cover unchanged commands across ten re-execs, a missing layout
handoff, managed additions, reordering, argument changes, malformed lists,
removal and normal exit. A stopped managed child exercises the grace deadline
while two reloads change the desired list. Run these with
`cargo xtask test restart` on Linux with Xvfb, procfs, pidfds and `sleep`.

Two regression cases copy the release binary into a private executable
temporary directory. Removing execute permission forces a real kernel
refusal. The test checks the original ownership, session, signal ignores,
key grabs, autostart PIDs, cleared handoff and a successful retry. Unlinking
the copy instead must still allow the same image to restart via procfs.

The stress case performs five cycles by default. Each cycle creates a client,
changes focus, enters fullscreen, reloads a changed View count, restarts,
checks the layout, focus, managed PID and descriptor count, leaves fullscreen
and destroys the temporary client. For a longer run (1 to 10,000 cycles):

```sh
cargo xtask release
MAVERICK_STRESS_CYCLES=100 cargo test --locked -p maverick-testkit --test lifecycle_request -- restart_stress --ignored --nocapture
```

The native CI job also runs abrupt exits with a separate test executable.
`before-exec` runs while the old WM still owns X. `after-x11-release`
runs in the new image before reconnecting. A process killed at either point
needs a cold start to adopt surviving clients. This differs from a rejected
`exec`, where the original WM can continue.

```sh
cargo build --locked --release -p maverick --features fault-injection --target-dir target/fault-injection
cargo test --locked -p maverick-testkit --test fault_injection -- --ignored --test-threads=1
```

Benchmarks are never part of `test all`. Their waits retry every 200 µs, which
is the resolution of every reported latency. Each workload warms up before
recording (`MAVERICK_BENCH_WARMUP`, default 3) and records a fixed number of
operations independent of the window count (`MAVERICK_BENCH_SAMPLES`, default
100). Tail percentiles need an adequate sample: p95 is only printed with at
least 20 samples and p99 with at least 100; otherwise the field reads
`insufficient-samples`. Every sample is written to a TSV file
(`MAVERICK_BENCH_RECORD`, default `target/xtask-runs/bench-<unix>.tsv`) together
with the summary's mean, standard deviation and interquartile range. Setting
`MAVERICK_BENCH_B` to a second window-manager binary runs A and B interleaved
(ABBA, `MAVERICK_BENCH_REPS` repetitions) so machine drift does not favour one
side; A is `target/release/maverick` and B is the named binary. X11 request and
round-trip counts are reported as unavailable rather than estimated.

`MAVERICK_BENCH_ACCOUNTING=1` runs the campaign against a `work-accounting`
binary (`MAVERICK_WM_BIN`) and preserves the per-count report the WM writes at
shutdown, printing its path. It adds request and semantic counters to the same
campaign; it does not change the latency samples. `MAVERICK_BENCH_BURST=1` maps
every window of a count without waiting between maps and records one sample for
the whole burst, so a burst campaign's work can be compared with the sequential
one (the sample is a total, not a per-window latency).

`compare` normalizes window XIDs to fixture indices and atoms to names before
diffing. A/A must be equivalent; `--candidate-config` exists to prove an induced
difference is actually detected.

Outcomes are recorded as `PASS`, `FAIL`, `BLOCKED`, `SKIPPED` or `NOT RUN`.
A missing Xvfb is `BLOCKED`. Exit status 0 means success, 1 indicates a failed
step and 2 indicates a blocked or unexecuted mandatory step.

Every invocation writes `target/xtask-report.json` (override with
`MAVERICK_XTASK_REPORT`) and an immutable copy under
`target/xtask-runs/<run_id>/report.json`. The run id is the start time plus the
process id, so successive or concurrent campaigns cannot overwrite each other's
evidence. The report records the run id, start time, duration, product SHA and
dirty flag, environment (Xvfb availability, `rustc --version`), feature
configuration, one stable id and duration per step, and the outcome summary.
Counts are step outcomes: they are not a count of Rust tests, scenarios or
assertions, and a repeated step in a larger group is reported once per
invocation.

## Test honesty contract

- Display-dependent tests in `maverick-x11/tests/` are `#[ignore]`d. The offline
  suite reports them as ignored, never as passed.
- When the X11 suite runs them (`--ignored`) without a reachable display they
  panic with a laboratory diagnostic. They never return success for work they
  did not do.
- The child probe in `io_error_scope.rs` is re-invoked with `--ignored`, so its
  crash assertion is measured rather than skipped.
- Every native X11 scenario asserts on server-observed state through an oracle
  independent of the window manager's internal bookkeeping.

## Oracle

`oracle` reads only the X server:

| Observation | Source |
| --- | --- |
| Real stacking order | `QueryTree` (bottom to top) |
| Published stacking | `_NET_CLIENT_LIST_STACKING` |
| Managed set | `_NET_CLIENT_LIST` |
| Active window | `_NET_ACTIVE_WINDOW` |
| Real focus | `GetInputFocus` |
| Geometry | `GetGeometry` |
| Window state | `_NET_WM_STATE`, `_NET_WM_DESKTOP` |
| Resource existence | `GetWindowAttributes` (`BadWindow`) |
| Dock pixel | `GetImage` on the root window |

A snapshot is accepted only when the published stack equals the server's real
tree filtered to managed windows plus the scenario's dock.

## Stacking equivalence matrix

Legacy source: `tests/xvfb-stacking.py` + `tests/stacking-probe.c` (56 `PASS`
checks). Native source: `maverick-testkit/tests/stacking.rs`. Both drive a
release Maverick on an isolated Xvfb at 800x600x24 with a top dock of 24 px.
"Legacy assertion" and "Rust assertion" describe the same observable unless a
difference is listed.

### Base scenarios

| ID | Behaviour | Legacy check | Rust check | Initial state | Action | Observable | Legacy | Native |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| B01 | Exclusive above dock | `exclusive after dock` | `exclusive after dock` | Dock mapped, A normal | Toggle fullscreen | A above dock, A 800x600 | PASS | PASS |
| B02 | Dock created under exclusive | `dock created after exclusive` | same | A exclusive | Map dock | A above dock | PASS | PASS |
| B03 | Leaving exclusive restores dock | `exit exclusive restores dock` | same | Dock mapped | Toggle fullscreen off | Dock above A | PASS | PASS |
| B04 | Dock under ribbon covering | `dock created after ribbon covering` | same | A fullscreen property | Map dock | A above dock | PASS | PASS |
| B05 | Leaving covering restores dock | `exit covering restores dock` | same | Dock mapped | Toggle off | Dock above A | PASS | PASS |
| B06 | Exclusive after covering | `exclusive after covering transition` | same | A covering | Toggle on | A above dock, 800x600 | PASS | PASS |
| B07 | Dock restart | `dock restart after covering and exclusive` | same | A exclusive | Destroy and remap dock | A above dock | PASS | PASS |
| B08 | Exclusive baseline | `exclusive before peer insertion` | same | A exclusive | Observe | A above dock | PASS | PASS |
| B09 | Peer stays below exclusive | `peer while exclusive stays below and A intact` | same | A exclusive | Map ordinary tile B | A above B, B tiled, A intact, A focused | PASS | PASS |
| B10 | Exclusive survives peer lifecycle | `exclusive survives peer lifecycle` | same | Peer exists | Observe | A above dock | PASS | PASS |
| B11 | `Mod4+h` reveals peer | `Mod4+h releases A and reveals B` | same | A exclusive, B focused behind | XTEST `Super+h` | B active, B on screen, A/B disjoint | PASS | PASS |
| B12 | Return keeps fullscreen (h) | `return to A keeps fullscreen` | same | B active | XTEST `Super+h` | A above dock, 800x600 | PASS | PASS |
| B13 | `Mod4+l` reveals peer | `Mod4+l releases A and reveals B` | same | A exclusive | XTEST `Super+l` | B active, B on screen, A/B disjoint | PASS | PASS |
| B14 | Return keeps fullscreen (l) | `return to A keeps fullscreen` | same | B active | XTEST `Super+l` | A above dock, 800x600 | PASS | PASS |

### View-pair scenarios

Six pairs are exercised: `Ribbon/Exclusive`, `Exclusive/Ribbon`,
`Ribbon/Ribbon`, `Exclusive/Exclusive`, `Exclusive/Client`, `Client/Exclusive`.
`Ribbon` requests fullscreen as an initial property, `Exclusive` activates and
toggles, `Client` sends an EWMH fullscreen request after mapping.

For every pair `P`:

| ID | Behaviour | Legacy check | Rust check | Observable | Legacy | Native |
| --- | --- | --- | --- | --- | --- | --- |
| P.x1 | View 1 covers dock | `View 1 covers dock` | same | Window 1 above dock, 800x600, pixel white | PASS | PASS |
| P.x2 | View 2 covers dock | `View 2 covers dock` | same | Window 2 above dock, 800x600, pixel white | PASS | PASS |
| P.x3 | Return to View 1 | `View 1 covers dock` | same | Window 1 above dock, pixel white | PASS | PASS |
| P.x4 | Return to View 2 | `View 2 covers dock` | same | Window 2 above dock, pixel white | PASS | PASS |
| P.x5 | Dock restart | `dock restart stays below fullscreen` | same | Fullscreen above new dock | PASS | PASS |
| P.x6 | Empty View restores dock | `empty View restores dock` | same | Dock visible, pixel red | PASS | PASS |
| P.x7 | Return restores fullscreen | `return restores fullscreen` | same | Fullscreen above dock, pixel white | PASS | PASS |

That is 6 pairs x 7 checks = 42, plus 14 base checks = 56, the same count as the
legacy harness. The native run printed all 56 `PASS` lines.

### Justified differences

| Difference | Reason |
| --- | --- |
| View changes use the EWMH `_NET_CURRENT_DESKTOP` client message instead of XTEST `Mod4+N` | Under this revision XTEST key delivery stops after a fullscreen client is activated, while the WM stays responsive and honours the EWMH request. The stacking behaviour under test is identical; the input mechanism difference is explicit rather than hidden. |
| `Mod4+h`/`Mod4+l` still use XTEST | Those paths work in the same state and exercise the real key grab. |
| Native checks require published/real stack consistency | Stronger than the legacy harness, which compared them only in its snapshot command. |
| A 200-300 ms settle re-observes a successful condition | Rejects a value that changes immediately afterwards; readiness itself is always deadline-driven, never sleep-driven. |
| Tests run with `--test-threads=1` | Each scenario owns one Xvfb and one WM; serialisation keeps resource use bounded and diagnostics attributable. |
| Config spells `view:1..3` | The TOML vocabulary is 1-based (`view:1` is the first View) on this revision. |

## Native family coverage

The tables below record what was migrated, from which legacy harness, and the
strength of the equivalence. "State" means the final server state matches;
"route" means the same input path was exercised. They are not the same claim.

### Input, focus and window hints (`maverick-testkit/tests/input.rs`)

Legacy sources: `xvfb-input-hint.py`, `input-hint-probe.c`, `xvfb-input.py`
(protocol/ownership cases), `xvfb-wine-focus.py`, `xvfb-keyboard.py`.

| ID | Contract | Legacy source | Equivalence |
| --- | --- | --- | --- |
| I01 | `input=False` is never focused; re-declaring `True` restores eligibility | `xvfb-input-hint.py` | State + route (real focus and `_NET_ACTIVE_WINDOW`) |
| I02 | Missing `InputHint` bit and a deleted `WM_HINTS` use the focusable default | `xvfb-input-hint.py` | State |
| I03 | Destroying the focused window reconciles focus to a survivor | `xvfb-input-hint.py` | State |
| I04 | A window destroyed during activation does not wedge the WM | `xvfb-input.py` (ownership) | State; partial route |
| I05 | An unrelated client cannot steal focus from a fullscreen owner | `xvfb-input.py` (ownership) | State |
| I06 | A transient is focused and stacked with its parent | `xvfb-wine-focus.py` | State; simulated client, not Wine |
| I07 | The WM owns the `Mod4+N` passive grabs | `xvfb-keyboard.py` | Route (a competing `XGrabKey` gets `BadAccess`) |
| I08 | XTEST chords switch Views and leave no modifier held | `xvfb-keyboard.py` | Route |
| I09 | XTEST still reaches the WM while a client is fullscreen | `xvfb-keyboard.py` | Route |
| I10 | The EWMH atoms are declared in `_NET_SUPPORTED` | all | State |
| I11 | `WM_TAKE_FOCUS` declared after map is offered on focus | new | Route (client message observed) |
| I12 | `WM_DELETE_WINDOW` declared after map makes close cooperative (window survives) | new | State + route |
| I13 | Withdrawn `WM_TAKE_FOCUS` is no longer offered | new | Route; absence bounded by a settle |

Not yet migrated: `WM_TAKE_FOCUS` timestamp offers, XI2 capture, pointer
confinement, keymap/group changes, and the Wine capture/focus simulation. The
`WM_TAKE_FOCUS` offer was attempted but the native client never received an
offer in this environment, so it is recorded as a remaining contract rather
than asserted.

### Floating and presentation (`maverick-testkit/tests/floating.rs`)

Legacy source: `xvfb-floats.py`, `xvfb-restore.py` (presentation subset).

| ID | Contract | Legacy source | Equivalence |
| --- | --- | --- | --- |
| F01 | A transient stays above its parent | `xvfb-floats.py --case transients` | State |
| F02 | A dock strut shrinks `_NET_WORKAREA` and tiling; removal restores both | `xvfb-restore.py` | State |
| F03 | Maximize covers the screen; fullscreen layers over it; leaving fullscreen restores maximize; clearing both restores the tile | `xvfb-restore.py` | State |
| F04 | A `ConfigureRequest` for one tile does not move a sibling | `xvfb-floats.py --case metadata` | State |
| F05 | Unmap/remap returns a client to management | `xvfb-floats.py` | State |
| F06 | Destroying a floating client leaves tile geometry intact | `xvfb-floats.py --case focus` | State |

Not yet migrated: floating focus alternation and peek layers, urgency, vertical
navigation, docks in every pairing, per-view geometry, and the `restore_layout`
shortcut.

### Panel regressions

`cargo xtask test floating` includes `maverick-testkit/tests/panel_audit.rs`.
It checks adjacent and stacked bars, late and deleted properties, unmap and
remap, a disappearing panel during a property burst, a spanning dock on
two RandR monitors, four edges across restart, fullscreen and Overview.
The test reads client geometry as well as the published desktop area.

The external stacking campaign captures the forced lower with QueryTree
while the probe holds its private X server. After releasing it, the test
expects the original order, matching EWMH publication and unchanged focus
without another action from the test driver.

### Focus and View transitions

The topology matrix checks every combination of 1–9 initial Views, active
position and 1–9 target Views on one output (405 transitions). Each View
starts with two rows and a float. The test checks membership, stable IDs,
selection, column widths, row weights and floating geometry.

Run the following from the checkout root on Linux with Xvfb and XTEST.

```sh
cargo test --locked -p maverick-core --test topology
cargo xtask release
export MAVERICK_WM_BIN="$PWD/target/release/maverick"
cargo test --locked -p maverick-testkit --test input -- visible_focus --ignored --test-threads=1
cargo test --locked -p maverick-testkit --test floating -- view_sync --ignored --test-threads=1
MAVERICK_STRESS_CYCLES=100 cargo test --locked -p maverick-testkit --test lifecycle_request -- restart_stress --ignored --test-threads=1
```

`visible_focus` checks actual keyboard delivery as well as focus recovery.
`view_sync` reads root and client desktop properties directly. Its repeated
test keeps a resident client across 12 cycles of shrinking, restarting,
closing the moved client and growing again. The separate restart stress
test checks fullscreen, focus and descriptor counts.

For a physical session, check the panel and keyboard after unplugging an
output, opening a dialog over a fullscreen application and returning to a
View after a reload. Run those checks with each target server. Xvfb alone
cannot validate physical hotplug, display drivers or application-specific
fullscreen behaviour.

## XTEST and fullscreen investigation

Status: **HARNESS DEFECT (intentional repeat suppression)**, root cause
identified during the native-suite investigation.

Reproduction: run the stacking matrix with `switch_view` changed from the EWMH
client message to `client::chord([SUPER_L, '1'..'3'])`. It fails deterministically
at the first view change after a fullscreen peer has been activated. Adding a
200 ms settle after each chord, or enabling `MAVERICK_CONFIG_TRACE`, makes the
same sequence pass.

Observed stages:

1. **Event generated:** `XTestFakeKeyEvent` requests are accepted and the
   server processes them.
2. **Delivered:** with `MAVERICK_CONFIG_TRACE=1`, the WM logs
   `key_raw keycode=10 state=0x0040 group=0`.
3. **Resolved:** the following `key_binding` record says
   `outcome=matched action=View(0) required=0x0 mods=0x40`.
4. **Handled:** `key_handler_end ... result=Ok(())`.
5. **Observed:** `_NET_CURRENT_DESKTOP` nevertheless remains at the previous
   value, and no modifier is stuck (`QueryPointer` mask is zero).

Root cause: key dispatch rate-limits the same resolved binding to one action
per 60 ms (`src/backend/x11/events.rs`, the deliberate repeat suppression). The
XTEST variant switched to the same View twice inside that window: the trace
shows the two View-1 presses at `t_us=4049465` and `t_us=4075146`, 25.7 ms
apart. The second press is received and resolved but `do_action` is skipped, so
the handler still returns `Ok`. A focused A/B run shows the same: View 2 -> 1,
a repeated View 2 after 10 ms leaves `_NET_CURRENT_DESKTOP` at 0, and the same
View 2 after the window expires moves it to 1. The 200 ms settle and the trace
made the historical runs pass by moving the second press out of the window.

This is neither a window-manager defect nor an XTEST delivery failure: I09
(`xtest_after_fullscreen_keeps_reaching_the_wm`) passes 20/20 and the input
suite passes 12/12. The suppression policy was not changed. The stacking matrix
keeps the EWMH path for view changes, and `input.rs` verifies the XTEST route
separately so neither path hides the other.



Recovered from `backup/mission-rust-x11-testkit` (10 commits, tip `1285a18`),
which diverged from an older main (`7276eb1`):

| Historical commit | Contribution | Native outcome |
| --- | --- | --- |
| `553847b` | Initial isolated Xvfb fixture, `-displayfd`, watchdog, first stacking oracle | Adapted into `X11Laboratory`, `ConnectionWatchdog`, `oracle` |
| `558aaaf` | rustfmt | Not applicable |
| `e4b2fd9` | Floating focus and actual server stacking | Informed the real-stack oracle |
| `412b3fb` | rustfmt | Not applicable |
| `ffbeb52` | Destroy, focus recovery, same-XID remap | Informs the lifecycle family backlog |
| `76b31e1` | rustfmt | Not applicable |
| `e5b9f8a` | Protocol/lifecycle support split, CI/xtask hooks | Module split reused; hooks superseded |
| `38106fe` | Watchdog lifetime bound to clients, input eligibility | Watchdog ownership reused |
| `180a27f` | Default shortcuts, explicit fullscreen focus | Stacking scenarios reused |
| `1285a18` | Retired verified Python transient/vertical cases | Transitional policy only; legacy harness retained |

## Remaining migration backlog

1. Input: `WM_TAKE_FOCUS` timestamp offers, XI2 capture, pointer confinement,
   keymap/group changes, Wine-like capture/focus simulation.
2. Shutdown (partly covered by native lifecycle).
3. Restore: `restore_layout`, independent axes, view create/remove properties.
4. Reload: valid/invalid/out-of-range config, camera preservation, legacy aliases.
5. Restart: identity, View ids, geometry, fullscreen, focus, autostart, handoff.
6. Floating: urgency, vertical navigation, peek layers, per-view geometry.

## Known limitations and uncertainties

- **VERIFIED for RC3:** [GitHub Actions](https://github.com/Azytar/Maverick/actions/runs/50690657935) passed the native X11 and legacy regression jobs.
- **HARNESS DEFECT, root cause identified:** the XTEST/fullscreen ordering
  anomaly was the deliberate 60 ms repeat suppression: the XTEST variant of
  the stacking matrix sent the same View chord twice inside the window. The
  investigation section records the trace timestamps and the focused A/B run.
  No window-manager change was made.
- **VERIFIED:** Rust 1.85 checks the all-features workspace and runs the core
  and WM binary tests, plus the native lifecycle group with a 1.85 release.
- **VERIFIED (mission 10):** the opt-in fault-injection Xvfb cases
  (`--features fault-injection`) no longer time out. The root cause was the
  oracle: `_NET_SUPPORTING_WM_CHECK` on the root can outlive its child window
  after an abrupt exit, and `oracle::wm_present` treated any non-empty value as
  a live window manager. It now requires the named child to exist and
  self-reference, as EWMH 1.4 §WM Attributes specifies. Before the correction
  the two post-release cases failed 8/20 and 7/20; afterwards all four cases
  passed 20/20. They stay `#[ignore]` (they need Xvfb and a fault-enabled
  release binary). The native CI job explicitly selects them from RC3.
- **INFERRED:** the Wine-focused contracts are simulated by plain Xlib clients;
  no real Wine or Proton process was executed.
- Xvfb logs a harmless `_XSERVTransSocketUNIXCreateListener` warning in this
  environment; the server completes the handshake and serves clients.
- No performance thresholds are asserted. Durations in the report are
  observations, not gates.
