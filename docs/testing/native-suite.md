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
- **Private server.** `X11Laboratory` starts Xvfb with `-displayfd 1`, so the
  display number is allocated by the server rather than guessed. TCP is
  disabled with `-nolisten tcp`.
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
- **Concurrency.** `-displayfd` plus a per-laboratory authority file and
  temporary tree make concurrent laboratories independent.

## xtask interface

| Command | Runs | Requires Xvfb |
| --- | --- | --- |
| `cargo xtask test` | Same as `test offline` | No |
| `cargo xtask test offline` | Workspace all-features, default-features and Minimal tests; independent client tests when the checkout exists | No |
| `cargo xtask test core` | `maverick-core`, `maverick-sys`, `maverick-toml`, `maverick-x11` offline | No |
| `cargo xtask test x11` | Xvfb laboratory contracts, `maverick-x11` ignored protocol tests, native stacking | Yes |
| `cargo xtask test regression` | Native stacking matrix | Yes |
| `cargo xtask test lifecycle` | Native WM shutdown and client-death scenarios | Yes |
| `cargo xtask test all` | `offline` + `core` + `x11` + `lifecycle` | For the X11 groups |
| `cargo xtask x11` | Legacy Python/C campaign (transitional equivalence only) | Yes |

Outcomes are recorded as `PASS`, `FAIL`, `BLOCKED`, `SKIPPED` or `NOT RUN`.
A missing Xvfb is `BLOCKED` and exits 2. A missing `maverickctl` checkout is
`SKIPPED` for independent WM suites. The report is written to
`target/xtask-report.json` (override with `MAVERICK_XTASK_REPORT`). Exit codes:
0 success, 1 a step failed, 2 a mandatory step was blocked or not run.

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

## Testkit provenance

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

Not reused: the branch's `maverickctl` and control-plane changes, unrelated
documentation drift, and the `src/core/desired.rs` lifetime-only edit. The
native suite is written against the current main rather than merged from the
branch.

## Remaining migration backlog

1. Input hints and focus.
2. Shutdown (partly covered by native lifecycle).
3. Client death (covered by native lifecycle).
4. Restore.
5. Reload.
6. Restart (current behaviour; transactional restart stays independent).
7. Floating windows.
8. IPC control.

## Known limitations and uncertainties

- **UNVERIFIED:** the CI workflow was added but not executed on GitHub.
- **UNVERIFIED:** the XTEST view-switch limitation is documented from this
  environment; it is not yet proven to be XTEST-specific rather than a product
  issue. The WM remained responsive to EWMH during the observation.
- Xvfb logs a harmless `_XSERVTransSocketUNIXCreateListener` warning in this
  environment; the server completes the handshake and serves clients.
- No performance thresholds are asserted. Durations in the report are
  observations, not gates.
