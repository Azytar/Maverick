# Legacy test inventory

Status of the Python, Bash and C harnesses after the native Rust suite. Nothing
here has been deleted: retirement waits for verified parity, dependency removal
and CI. "Native" names the Rust file that covers the contract today.

Statuses: **NATIVE COMPLETE**, **NATIVE PARTIAL**, **LEGACY REQUIRED**,
**MANUAL VALIDATION**, **SUPERSEDED**, **RETIREMENT CANDIDATE**, **BLOCKED**.

## X11 behaviour

| Artifact | Contracts verified | Native equivalent | Status | Dual-run | Remaining dependencies | Notes / retirement |
| --- | --- | --- | --- | --- | --- | --- |
| `tests/xvfb-stacking.py` + `stacking-probe.c` | 56 stacking/view/dock/fullscreen checks | `maverick-testkit/tests/stacking.rs` | RETIREMENT CANDIDATE | Native 56 PASS and legacy 56 PASS on the same commit (mission 10) | python3, cc, Xlib | Native uses EWMH view changes; the XTEST variant repeats a chord inside the WM's 60 ms debounce (see the investigation in `native-suite.md`). Do not retire until the remaining XTEST/legacy equivalence decision is made. |
| `tests/xvfb-floats.py` | floating focus, transients, metadata, vertical, urgency, profile | `tests/floating.rs`, `tests/input.rs` (subset) | NATIVE PARTIAL | Not run dual | python3, cc, maverickctl, xdotool, xprop | Migrated: transient ordering, dock/workarea, configure isolation, map/unmap, floating destruction. Missing: urgency, vertical, peek, profile. |
| `tests/xvfb-restore.py` | restore_layout, maximize/fullscreen restoration, axes, workarea, view create/remove | `tests/floating.rs` (presentation subset) | NATIVE PARTIAL | Not run dual | python3, cc, maverickctl, xprop, xdotool | `restore_layout` and View create/remove need the control socket. |
| `tests/xvfb-reload.py` | valid/invalid config, camera, aliases, random gaps | `tests/restart.rs` (`reload_applies_a_valid_config_and_rejects_an_invalid_one`) | NATIVE PARTIAL | Not run dual | python3, cc, maverickctl, xdotool | Native covers a valid View-count change, rejection of unparseable TOML, and continued keyboard service. Missing: camera retarget, aliases, random gap changes. |
| `tests/xvfb-restart.py` | restart identity, View ids, geometry, fullscreen, focus, autostart, handoff | `tests/restart.rs` (membership, view membership, stacking, focus, fullscreen, floating geometry, repeated restart) | NATIVE PARTIAL | Not run dual | python3, cc, maverickctl, xdotool, xprop | Native drives the real re-exec through the bound XTEST chord and compares normalized server-observed session snapshots. Missing: camera, column widths, autostart count, pointer position, overview, changed-settings restart. Never `transactional-restart-v1`. |
| `tests/xephyr-restart.sh` | re-exec re-adopts a mapped client, composited pixel | none | LEGACY REQUIRED | Not run | Xephyr, Composite, cc, maverickctl | Requires a nested server with a real overlay window. |
| `tests/xephyr-restart-config.sh` | config reuse across repeated restart, same pid, cmdline | none | LEGACY REQUIRED | Not run | Xephyr, maverickctl | Uses Xephyr by convention; only state/cmdline are inspected. |
| `tests/xvfb-input-hint.py` + `input-hint-probe.c` | WM_HINTS input model, real vs logical focus | `tests/input.rs` (I01-I03) | NATIVE PARTIAL | Not run dual | python3, cc, maverickctl | `WM_TAKE_FOCUS` offer still unmigrated. |
| `tests/xvfb-input.py` + `input-probe.c` | protocol, ownership, child, capture | `tests/input.rs` (I04-I06) | NATIVE PARTIAL | Not run dual | python3, cc, Xlib/Xi/Xtst | XI2, pointer confinement, captures and keymap cases remain legacy. |
| `tests/xvfb-wine-focus.py` + `wine-focus-probe.c` | simulated Wine capture/take-focus, FlapIn/FlapOut | `tests/input.rs` (I06) | NATIVE PARTIAL / MANUAL VALIDATION | Not run dual | python3, cc, Xlib | No real Wine execution exists in either harness. Native covers transient focus only. |
| `tests/xvfb-keyboard.py` + `keyboard-probe.c` | XTEST chords, XKB groups, Dvorak, Caps/Num/Scroll | `tests/input.rs` (I07-I09) | NATIVE PARTIAL | Not run dual | python3, cc, Xlib/Xtst, setxkbmap, xmodmap | Native covers US-layout chords and grab ownership; dynamic keymaps remain legacy. |
| `tests/xvfb-control-lab.py` | raw control protocol, operations, MCP, X11 observations, limits | `tests/control.rs` (protocol/limits/restart/quit only) | LEGACY REQUIRED | Not run | python3, Xlib via ctypes, maverickctl/MCP | Largest remaining family. Native covers one client, malformed/oversized input, restart handoff and quit; correlation, MCP and multi-client remain. |
| `tests/xephyr-ipc-edge.sh` | long names, stale socket, multi-display, quit/restart | `tests/control.rs` (restart/quit only) | LEGACY REQUIRED | Not run | Xephyr, maverickctl | Multi-display and stale-socket cases remain. |
| `tests/session-isolation.sh` | two sessions, distinct ids, quit one, focus | none | LEGACY REQUIRED | Not run | Xephyr, maverickctl, xprop | |
| `tests/session-security.sh` | permissions, peer credentials, cross-user | none | LEGACY REQUIRED | Not run | shell, second account for the cross-user half | |
| `tests/session-suite.sh` | orchestration of the session harnesses | none | MANUAL VALIDATION | Not run | all of the above | |
| `tests/session-teardown.py` | shutdown of cooperative, exec and stale groups | `maverick-testkit/tests/lifecycle.rs` (WM shutdown only) | NATIVE PARTIAL | Not run dual | python3 | Group/exec/stale cases remain legacy. |
| `tests/xvfb-cursor.py`, `xvfb-cursor-theme.py` | root cursor and theme | none | LEGACY REQUIRED | Not run | python3, Xcursor, cc | |
| `tests/xvfb-overview.py`, `overview-isolation.py` + `overview-probe.c` | overview geometry, compositor, isolation | none | LEGACY REQUIRED | Not run | python3, cc, Composite | |
| `tests/xephyr-*.sh` (ewmh, fullscreen, pointer, stress, shutdown, disconnect, 2mon, overview) | EWMH, fullscreen lifecycle, pointer, stress, teardown | `tests/lifecycle.rs` covers only shutdown and client death | LEGACY REQUIRED / MANUAL VALIDATION | Not run | Xephyr, xdotool, xprop, maverickctl | |
| `tests/xvfb-control-lab.py` related helpers | see above | none | LEGACY REQUIRED | Not run | | |
| `tests/harness-isolation.py` | legacy harness isolation | testkit `PrivateEnvironment` / `X11Laboratory` | SUPERSEDED (concept) | Not run | python3 | Keep until the remaining harnesses stop using it. |
| `tests/saturation.py`, `stress.c`, `hostile.c`, `damager.c` | stress and hostile clients | none | MANUAL VALIDATION | Not run | cc | Stress is not a pass/fail gate in the native suite. |
| `tests/probe-contracts.py` | validates the C probes' own CLI contracts | none | LEGACY REQUIRED | Not run | python3, cc | |
| `tests/c-probe-campaign.py` | compiles and runs the C probes | none | LEGACY REQUIRED | Not run | python3, cc, Xlib | |
| `tests/compat-matrix.sh` | distribution/toolchain compatibility | none | MANUAL VALIDATION | Not run | container tooling | |
| `tests/install-smoke.py` | installer and Minimal install | none | LEGACY REQUIRED | Not run | python3, installer | The Bash installer is an explicit exception and is not part of this mission. |
| `tests/tree_lines.py` | WM tree inspection helper | `oracle::snapshot` | SUPERSEDED (helper) | Not run | python3, maverickctl | |
| `tests/child_lifecycle.rs`, `no_wait_in_wm.rs`, `source_constraints.rs` | native Rust tests already | themselves | NATIVE COMPLETE | n/a | none | |

## C probes

The C probes (`stacking-probe.c`, `input-probe.c`, `input-hint-probe.c`,
`wine-focus-probe.c`, `keyboard-probe.c`, `realwin.c`, `staticwin.c`,
`winmove.c`, `pxsample.c`, `overview-probe.c`, `cursor-probe.c`,
`fullscreen-lifecycle-probe.c`, `xcb-request-profile.c`, `xtest_input.c`,
`xtest-stress.c`, `fsclient.c`, `mgdwin.c`, `setmon.c`, `dockstrut.c`,
`damager.c`, `hostile.c`, `stress.c`) are **LEGACY REQUIRED** until every
consumer above is migrated. The native suite compiles no C and links no Xlib.

## Explicit non-equivalences

- EWMH `_NET_CURRENT_DESKTOP` view changes are not equivalent to XTEST
  `Mod4+N` as an input route. The native stacking matrix records the state
  equivalence only; `input.rs` tests XTEST separately.
- Simulated Wine clients are not Wine. No harness in either suite runs Wine.
- `maverickctl` protocol compatibility is a different contract from the raw
  control protocol. One cannot stand in for the other.
- Xvfb has no Composite overlay; pixel sampling through the overlay needs
  Xephyr.

## Mission 09 campaign record

Baseline: `engineering/native-rust-suite` at `1fde912`, plus the recovered
lifecycle changes. Nothing below retired an artifact; the inventory above is
unchanged.

| Area | Result | Evidence |
| --- | --- | --- |
| Offline workspace | PASS | `cargo test --workspace --locked`: 577 WM unit tests, 78 core-crate tests, all integration and doc tests |
| MSRV 1.85 | PASS | `cargo +1.85.0 check --workspace --all-targets --all-features --locked`; core tests and the WM binary tests |
| Native X11 groups | PASS | `cargo xtask test restart`, `test lifecycle`, `test ipc` |
| Benchmarks | PASS (observations, not gates) | release binary at 10/50/100/250/500 windows; see the mission report |
| Fault injection | UNRESOLVED | `maverick-testkit/tests/fault_injection.rs` (opt-in, `--features fault-injection`): intermittent 10 s timeout in the post-exit `wait_without_wm` observation; the same case passes on rerun |
| Independent client | BLOCKED for compatibility | An authorized `maverickctl` checkout exists outside this workspace (`engineering/control-automation-v2`, v1.1.1). The WM suite does not depend on it, and cross-repo compatibility was not run here |

The legacy Python, Bash and C harnesses were not re-run this campaign, so no
row above moves to a stronger status on the strength of this record alone.

## Mission 10 release-gate record

Baseline: `engineering/native-rust-suite` at `35d0cd4`. No legacy harness was
retired; the inventory above is unchanged.

| Area | Result | Evidence |
| --- | --- | --- |
| Fault injection | VERIFIED | Oracle corrected to require an existing, self-referencing `_NET_SUPPORTING_WM_CHECK` child. Before: 8/20 and 7/20 failures in the two post-release cases. After: 20/20 for each of the four cases |
| `maverickctl` 1.1.1 (`68f27c0`) | VERIFIED core / PARTIAL wrappers | Discovery, identify, protocol negotiation, queries, `window list/focus/close`, `msg view`/`focus-left`, subscribe, restart + reconnect, isolation, quit against a private Xvfb; `view`/`resize`/`send-view` wrapper positionals were not exercised |
| Differential | VERIFIED | `xtask compare` A/A equivalent for `1fde912` and `35d0cd4`, `1fde912` vs candidate and `8dee57e` vs candidate equivalent; the negative control was detected |
| Work accounting | VERIFIED | Mission-06 reference reproduced at 500 windows: 278999 requests, 125750 ConfigureWindow, 13500 GrabButton, 125250 geometries; baseline and candidate identical at 10/50/100/250/500 (re-run with the verified baseline `26aa2c94…`) |
| Five full campaigns | VERIFIED | Five consecutive `cargo xtask test all`, each 19 PASS / 0 FAIL / 1 SKIPPED |
| XTEST/fullscreen | HARNESS DEFECT | Root cause: the intentional 60 ms repeat suppression. The XTEST variant of the stacking matrix sent the same View chord 25.7 ms apart; the trace shows it received, resolved and handled `Ok`, but the action was rate-limited. A focused A/B: a repeated View 2 after 10 ms leaves the desktop at 0; after the window expires it becomes 1. I09 20/20 and the input suite 12/12 pass. Policy unchanged |

### SEAL correction

The mission-10 baseline artifact for `8dee57e` was stale: its target directory
was reused without being emptied, so Cargo's mtime freshness returned HEAD's
artifacts. The verified hashes are `8dee57e` Minimal `26aa2c94…` (matching the
mission-06 record), `1fde912` Minimal `9a94a9ca…` and `35d0cd4` Minimal
`870df6e9…`. The corrected baseline reproduces the same work counters, so the
Gate D conclusion stands; the identity claim did not. The comparison was
re-run with the verified binary and the negative provenance control was
detected.

The `maverickctl` work exercised the independent client from its authorized
checkout without modifying that repository. It is not a runtime dependency and
was not added to the workspace.
