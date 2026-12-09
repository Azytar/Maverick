# Measuring Maverick

Measure the WM, the application and the external compositor separately. A low
WM CPU reading does not establish game frame rate, video smoothness or input
latency. Use a release build and keep the workload, configuration, keyboard
layout and compositor settings constant between comparisons.

For a running session, find its PID with `maverickctl list --json`, then use
ordinary process tools:

```bash
pidstat -u -r -w -p <wm-pid> 1
ps -p <wm-pid> -o pid,comm,etimes,pcpu,rss
```

`pidstat` is provided by `sysstat` on Arch Linux. It samples CPU, RSS, faults
and context switches by interval. `ps` reports CPU averaged over the process's
lifetime; it is not an instantaneous reading. Sample Picom and the application
under their own PIDs if they are involved. Maverick does not need a resident
metrics service.

## Reproducible isolated workload

The floating regression harness has an optional measurement mode. It starts
its own Xvfb, private configuration/runtime and probe clients; it never takes
over the caller's display or signals processes by name. It needs the same
tools as the regression: Xvfb, xprop, a C compiler and Xlib development files.

```bash
cargo build --release -p maverick -p maverickctl --locked
python3 tests/xvfb-floats.py --case profile --clients 10 --actions 100
python3 tests/xvfb-floats.py --case profile --clients 50 --actions 100
```

Each run has two floats and the remaining clients tiled. It samples an idle
interval after setup, then requests focus successively across all clients.
The JSON reports WM CPU time, RSS after the workload and CLI request round-trip
p50/p95/maximum. CPU is read from `/proc` at the kernel's clock-tick resolution:
zero means no measurable tick during that interval, not proof of zero work.
One-core CPU percentages use one core as 100%.

CLI round trips include starting `maverickctl`, instance resolution, the control
socket and its receipt. A dispatch receipt acknowledges queueing; it does not
prove the new window was displayed. The completion sentinel only establishes
that the final action was drained. These numbers are not keyboard-to-screen
latency. Repeat runs and compare distributions on the same machine. There is no
portable timing threshold in CI.

## Internal spans

The existing runtime trace needs no additional build feature. Enable it only
for a separate diagnostic run, because recording changes memory and timing:

```bash
mav_profile_trace="$(mktemp /tmp/maverick-profile.XXXXXX.trace)"
python3 tests/xvfb-floats.py --case profile --clients 10 --actions 100 \
  --trace-output "$mav_profile_trace"
```

The harness retains the raw TSV and reports durations for `state_action`,
`reconcile`, `x_flush` and `wait`. These summaries cover the whole session,
including setup and shutdown. `state_action` isolates core command execution;
`reconcile` covers deferred backend work. `wait` is blocking time, so a long
idle wait is expected. A complete `turn` includes that wait and must not be
interpreted as rendering time. Returning from an X11 flush does not prove
presentation by the server or compositor.

The trace header reports dropped and truncated records. A nonzero count means
the trace is incomplete. Trace storage grows to its fixed cap and is dumped at
shutdown, so use untraced runs for baseline CPU/RSS comparisons. The same
mechanism can be enabled when launching a named nested Xephyr session through
`maverickctl session create` with `MAVERICK_TRACE=1` and `MAVERICK_TRACE_PATH`;
close that explicit test session with `maverickctl session stop <test-name>`.

## Native benchmark evidence

`cargo xtask bench` measures end-to-end latency over an isolated Xvfb, and
`docs/testing/native-suite.md` documents its warmup, sample, dispersion and
interleaved A/B options. Two facts from the current campaign matter when
reading the numbers:

* Profiling the window manager during a focus campaign with `perf` shows its
  own user-space work is a small fraction of the samples; Xvfb and the observing
  client dominate. At these window counts focus latency is X-server and
  observer bound, so a change that only removes WM CPU work is unlikely to move
  the median.
* Interleaved A/B is necessary. Two sequential campaigns of the same binary at
  50 windows differed by more than the effect of a real change, while the ABBA
  runs on this shared machine still carry a standard deviation near 1 ms.

One map-time change is kept: `WM_PROTOCOLS` is now read in the same pipelined
property batch as geometry, title, hints and size hints, so the first
`focus()` of a new window hits the protocol cache instead of paying a second
round trip. Over 20 interleaved repetitions at 50 windows (n=940 per side) the
candidate's manage p50 was 2.44/2.42 ms against the baseline's 2.47/2.49 ms in
two runs, with lower mean and p99. The gain is one synchronous round trip per
managed window, and that is the mechanism to trust; the latency delta is
smaller than the machine's noise.

A candidate that also pipelined the two float-preference reads was measured
and discarded: for a tiled window it adds a request without removing a wait,
and the A/B run showed the candidate slower (p50 2.58 ms against 2.41 ms).
Dropping the eager `arrange` in `manage` and letting the turn's deferred layout
pass settle it was also discarded: A p50 2.10 ms against B 2.11 ms, no
reproducible gain.

## Work accounting

`work-accounting` is an opt-in build feature (never in Minimal): it wraps the
X connection in a counting `RequestConnection` and aggregates protocol and
semantic counters per operation. It adds no work to a normal build.

```bash
cargo build --features work-accounting --locked
MAVERICK_ACCOUNTING_PATH=/tmp/mav.json target/debug/maverick --replace
# … drive the workload, then terminate the WM gracefully …
```

The report is written once at shutdown and contains totals plus per-operation
aggregates (`event:MapRequest`, `flush_pending`, `effect:FocusWindow`, …). It
counts only requests issued through x11rb: libX11 requests and x11rb's internal
extension bootstrap are outside the boundary. Waits are counted when invoked;
whether one blocked is not observable there. The sequence span in the report
shows how much traffic was not observed. The calibration and campaign results
are kept with the project's internal research records, outside this repository.

The core has a separate allocation regression:

```bash
cargo test -p maverick an_arrange_allocates_nothing --locked
```

It checks warmed-up layout projection and presentation with 1, 5, 10 and 50
windows. It does not cover allocations in X11 reconciliation, stacking, IPC,
Overview or client applications. Those paths require profiling; do not infer
that the entire WM allocates nothing from the core test.
