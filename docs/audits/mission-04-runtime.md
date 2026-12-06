# Mission 04 — runtime refinement and performance engineering

Branch `engineering/native-rust-suite`, based on `aada100`. This record keeps
only claims that were measured or read directly from the code; everything else
is classified.

## Benchmark methodology

`cargo xtask bench` now:

* warms up each workload (`MAVERICK_BENCH_WARMUP`, default 3) before recording;
* records a fixed number of operations per workload (`MAVERICK_BENCH_SAMPLES`,
  default 100) instead of `samples * windows`, which made the focus sample size
  depend on the window count;
* reports mean, population standard deviation and interquartile range next to
  p50/p95/p99;
* suppresses p95 below 20 samples and p99 below 100 (`insufficient-samples`);
* writes every sample to TSV (`MAVERICK_BENCH_RECORD`, default
  `target/xtask-runs/bench-<unix>.tsv`);
* runs interleaved ABBA A/B when `MAVERICK_BENCH_B` names a second binary
  (`MAVERICK_BENCH_REPS` repetitions), where A is `target/release/maverick`;
* verifies that the server's `_NET_CLIENT_LIST` holds exactly the requested
  window count before reporting a campaign.

The `idle` workload is the observer cost (one server round trip). It is
reported next to the other workloads, not subtracted from them.

## Cost map

`perf record` of a focus campaign shows the window manager's own user-space
work is a small fraction of the samples; Xvfb and the observing client
dominate. At these window counts focus latency is X-server and observer bound.
The 200 µs observation interval is the resolution of every latency figure.

The machine is shared and noisy: load average was around 3 on 4 cores during
the campaign, and two sequential runs of the same binary at 50 windows differed
by more than the effect of a real change. Only interleaved A/B is used for
decisions.

## Kept optimization

`WM_PROTOCOLS` is read in the same pipelined property batch as geometry,
title, hints and size hints during `manage`. The first `focus()` of a new
window then hits the protocol cache instead of paying a second round trip
(`has_protocol` used to miss because the cache was only warmed after the
pipeline).

Interleaved A/B, manage at 50 windows, 20 repetitions (n=940 per side):

| run | A p50 | B p50 | A p95 | B p95 | A mean | B mean |
|---|---|---|---|---|---|---|
| 1 | 2.44 ms | 2.47 ms | 4.30 ms | 4.73 ms | 2.55 ms | 2.63 ms |
| 2 | 2.42 ms | 2.49 ms | 4.41 ms | 4.44 ms | 2.58 ms | 2.61 ms |

A is the candidate, B the baseline. The mechanism (one fewer synchronous
round trip per managed window) is exact; the latency delta is smaller than the
machine noise and is reported as a modest improvement, not a proven speedup.

## Discarded changes

* Pipelining both float-preference reads: adds a request for every tiled window
  without removing a wait. A/B showed the candidate slower (p50 2.58 ms vs
  2.41 ms). Reverted.
* Dropping the eager `arrange` in `manage` and letting the deferred layout pass
  settle it: A p50 2.10 ms vs B 2.11 ms, no reproducible gain. Reverted.

## Differential verification

`cargo xtask compare` with baseline `aada100` and the candidate binary:

* A/A (baseline against itself): stacking, focus, floating equivalent.
* A/B: stacking, focus, floating equivalent.
* Negative control (`--candidate-config` with `gaps_outer = 40`, focus suite):
  the comparator reported the geometry difference, so a real change is
  detected.

## Tests

* `cargo fmt --all -- --check`: pass.
* `cargo check --workspace --all-targets --locked`: pass.
* `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: pass.
* `cargo test --workspace --locked`: pass.
* `cargo test --workspace --all-targets --all-features --locked`: pass.
* `cargo +1.85.0 check --workspace --all-targets --all-features --locked`: pass.
* Native groups `x11`, `lifecycle`, `floating`, `input`, `ipc`, `restart`:
  all PASS.

## Storage

The checkout started with about 2.1 GiB free. The all-targets/all-features
test builds and the profiling build reduced that to about 0.4 GiB. The
debug/test profile in `target/` was then cleaned (`cargo clean --profile test`),
restoring about 6.7 GiB free. Sources, evidence, the release binary and the
saved baseline/candidate binaries were preserved; only rebuildable build
artifacts were removed. The debug profile that pre-existed in the worktree was
part of what that clean removed.

## XTEST / fullscreen anomaly

Not reproduced and not modified this mission. Status: UNRESOLVED. The 60 ms
binding-repeat suppression was not touched, and no XTEST scenario was replaced
by an EWMH check.

## Transactional restart evaluation

`engineering/transactional-restart-v1` at `95ef006` adds nine commits over
`main`: a `maverick-session` supervisor binary (`supervisor/main.rs`, 623
lines), versioned control builds, an update/handoff/rollback journal, XID reuse
and stale-incarnation tests, installer changes and a Python update harness
(`tests/xvfb-update.py`).

Assessment from the diff (not built):

* Minimal is unaffected: the supervisor binary requires `control-ipc`, and
  `tempfile` is optional under that feature.
* It adds one process per session (the supervisor) and a version store on disk.
* It uses polling waits (40 ms tick, 5 s budget) around child lifecycle and
  shells out to `/usr/bin/sha256sum` for digest verification.
* It touches restart, actions, commands, IPC and the installer substantially
  (about 1678 insertions), so maintenance cost is real.
* `docs/sessions.md` documents the transaction states (committed, failed,
  rolled back, pending) and the journal location.

Validation of the branch is **NOT RUN**: it is not integrated, and building it
would need a separate worktree and target directory that the storage budget
does not allow. No equivalence is claimed.

## Backlog

* IPC V2 completeness, `maverickctl` compatibility, event replay, full dual-run
  and remote CI remain open; the `maverickctl` checkout is not present here.
* The XTEST/fullscreen anomaly stays UNRESOLVED.
* Runtime counters for X11 requests, round trips and allocations were not
  implemented; `perf` and the existing trace cover the cost map for now.
* Further focus work should reduce X requests, not WM CPU: the profile shows
  little CPU to remove.
