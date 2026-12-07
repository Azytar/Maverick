# Mission 07-B: domain boundary and test stability

Date: 2026-12-06. Branch `engineering/native-rust-suite`, base `2194690`.

## What changed

### Test laboratory isolation (P0 flakes)

The native X11 laboratory started Xvfb with `-displayfd 1` and did not wait for
its own server before returning. Two defects followed:

1. Xvfb allocates a display by racing on lock files. A stale socket from the
   previous laboratory could answer the readiness handshake while the new
   Xvfb failed to bind (`server already running`) and exited.
2. Without `-noreset`, an X server resets when its last client disconnects: it
   removes and recreates its listening socket and forgets every property, grab
   and window. The suite connects and disconnects between phases, so the next
   connect could race that reset (`ENOENT`, `ECONNRESET`) and an observation
   could straddle a state wipe.

The laboratory now:

- picks display numbers from a per-process counter starting at `:90` (never
  reusing a number until the range wraps), instead of trusting Xvfb's choice;
- starts Xvfb with `-noreset`;
- polls a real X11 connection within `startup_timeout`, failing immediately if
  Xvfb exits;
- verifies through `SO_PEERCRED` that the socket's peer is the Xvfb it spawned;
- stops its server and waits for the socket in `Drop`, so the next laboratory
  cannot adopt a dying endpoint.

The scenario readiness now also waits for `_NET_CURRENT_DESKTOP` and
`_NET_NUMBER_OF_DESKTOPS` before a caller's first observation, and
`Scenario::session` requires two consecutive identical EWMH reads: one
snapshot spans several `GetProperty` requests, so a single pass can observe a
client in `_NET_CLIENT_LIST` but not yet in `_NET_CLIENT_LIST_STACKING`.

Observed failure rate before the fix (5-25 runs per family):
laboratory 4-6/12, input 0/10, control 5/10, restart 1/1 in one campaign.
After the fix: laboratory 14/14, input 10/10, control 25/25, restart 20/20,
stacking 10/10, floating 10/10, lifecycle 10/10, and five consecutive
`cargo xtask test all` campaigns with no failure.

### Control socket

`maverick-sys::control` rejected an oversized frame but closed the connection
while the client was still writing the rest of it, so the client saw a broken
pipe instead of the error reply. It now drains the bounded remainder before
answering.

The control test also treated `ConnectionReset`/`ConnectionAborted` during the
restart handoff as test failures. A restart deliberately closes and rebinds the
socket; those errors are "between generations" and are retried within the
existing deadline, which still decides success. No test assertion was weakened.

### Domain configuration boundary

`Command::execute` received `&mut Cfg`, the whole application configuration,
although commands only read layout policy and `column_width` and never mutate
either. `maverick-core` now defines `DomainConfig { layout: LayoutConfig,
column_width: f32 }`, and:

- `Command::execute` takes `&DomainConfig`;
- `Engine` owns `Cfg`, projects `cfg.domain()` per transition, and passes only
  the domain view to the command;
- the backend projects `engine.cfg.domain()` where it calls pure helpers.

`Cfg` remains the single authoritative application configuration; the
projection is a borrowed, `Copy` value derived on demand, not a second store.
No command can now silently read keybindings, rules, colours or backend
options, and a new application option does not become a layout input.

`maverick-core` still has no runtime dependency, and the architecture
contracts pass unchanged.

## Not moved

`layout` and `present` already take `LayoutConfig` in production code, but
their test modules use application fixtures (`Cfg`, `Command`, test-support
helpers). Moving them without elevating test-only visibility or rewriting
those fixtures would not clearly delimit the boundary, so this mission did not
move them. `maverick-core` owns the pure vocabulary, state model and the
domain configuration contract; the geometry engine stays in the application
crate.

## Work accounting

Interleaved A/B campaigns with `work-accounting` at 10/50/100 windows, against
the mission-06 candidate:

| windows | requests A/B | layouts A/B | presents A/B | reconciliations A/B | geometries A/B | stacking A/B |
| --- | --- | --- | --- | --- | --- | --- |
| 10 | 1030/1032 | 32/32 | 32/32 | 32/32 | 56/56 | 11/11 |
| 50 | 6116/6110 | 153/152 | 153/152 | 153/152 | 1276/1276 | 51/51 |
| 100 | 21179/21275 | 302/302 | 302/302 | 302/302 | 6743/6743 | 101/101 |

Semantic work is identical. At 100 windows the protocol delta is explained by
teardown ordering: the new run issued 100 `KillClient` (clients still managed
when SIGTERM arrived) and four fewer `ChangeProperty`/`GetWindowAttributes`/
`QueryTree` requests. Per-major counts otherwise match exactly. The difference
is not extra layout or arrange work.

## Memory

`smaps_rollup` at 0/1/10/50/100 windows, three interleaved repetitions per
binary:

| binary | RSS | PSS | private dirty | shared clean |
| --- | --- | --- | --- | --- |
| mission 06 | 4.30-4.45 MiB | 1.75-1.87 MiB | 0.47-0.52 MiB | 2.67-2.78 MiB |
| mission 07 | 4.30-4.46 MiB | 1.75-1.85 MiB | 0.47-0.50 MiB | 2.64-2.78 MiB |
| mission 07-B | 4.28-4.45 MiB | 1.76-1.84 MiB | 0.47-0.50 MiB | 2.64-2.78 MiB |

The reported 3.9/1.5 versus 4.3/1.9 MiB split is not reproducible: all three
binaries are indistinguishable, and more than half of PSS is shared library
mapping, not WM-private memory. Classified inconclusive; no memory
optimization was attempted.

Release binary size: mission 06 `1,294,168 B`, mission 07 `1,297,528 B`,
mission 07-B `1,299,096 B` (+1,568 B, `.text`). The domain projection is the
only production change.

## Differential

`cargo xtask compare` over stacking, focus and floating:

- mission 06 against itself: equivalent (3/3 suites).
- mission 07 against itself: equivalent (3/3).
- mission 07 against 07-B: equivalent, 10 consecutive runs.
- mission 06 against 07-B: equivalent, 5 consecutive runs.
- negative control (candidate with different gaps): three suites detect the
  difference.

## Verification

- `cargo fmt --all -- --check`: pass.
- `cargo check --workspace --all-targets --locked`: pass.
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: pass.
- `cargo test --workspace --locked`: pass.
- `cargo test --workspace --all-targets --all-features --locked`: pass.
- `cargo test -p maverick --all-targets --no-default-features --locked`: pass.
- `cargo test -p maverick --features control-ipc --all-targets --locked`: pass.
- `cargo +1.85.0 check --workspace --all-targets --all-features --locked`: pass.
- `cargo +1.85.0 test -p maverick-core` and `-p maverick --bin maverick`: pass.
- `cargo xtask test all`: five consecutive clean campaigns (19 PASS, 1
  SKIPPED for the absent `maverickctl` checkout).

Remote CI was not run, and `maverickctl` remains out of the native scope.
