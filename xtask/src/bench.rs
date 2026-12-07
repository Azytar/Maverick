//! Native performance measurements over the isolated X11 laboratory.
//!
//! Every workload drives a real client through the X server and waits for the
//! observable result, so a sample is end-to-end latency: send, WM processing,
//! and the server publishing the effect. Waits retry every [`OBSERVE_INTERVAL`],
//! which is therefore the resolution of every number here. Internal processing
//! time is not claimed separately because no verified counter exists for it;
//! X11 request and round-trip counts are reported as unavailable rather than
//! estimated.
//!
//! # Methodology
//!
//! * Each workload performs `warmup` operations before recording, so the first
//!   (cold-cache, cold-code) samples do not bias the distribution. Manage and
//!   unmanage cannot discard an operation without changing the window count, so
//!   they drop the first `warmup` recorded samples instead.
//! * `samples` is the number of measured operations per workload, independent
//!   of the window count. The previous campaign recorded `samples * windows`
//!   focus samples, which made the sample size silently depend on the count.
//! * Every individual sample is written to a TSV file (see [`record_path`]) so
//!   the distribution can be re-analysed without re-running the campaign.
//! * Percentiles are reported only when the sample supports them: p95 needs 20
//!   samples and p99 needs 100. A thin sample reports `insufficient-samples`
//!   instead of a number that looks authoritative.
//! * With `MAVERICK_BENCH_B` set to a second window-manager binary, A and B run
//!   interleaved (ABBA) under the same configuration, which reduces the drift
//!   from machine load and temperature that makes two sequential campaigns
//!   disagree.
//!
//! The `idle` workload is the observer cost: a bare server round trip. It is
//! reported next to the other workloads rather than subtracted from them,
//! because a round trip is not a fixed part of an observed operation.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use maverick_testkit::client::{self, ClientSpec};
use maverick_testkit::scenario::Scenario;
use maverick_testkit::x11::{release_wm_binary, LaboratoryOptions};
use maverick_testkit::{oracle, Connection, Deadline, WaitError};

/// Retry interval for observations; also the latency resolution.
const OBSERVE_INTERVAL: Duration = Duration::from_micros(200);
/// Bounded wait for one observed operation.
const OBSERVE_BUDGET: Duration = Duration::from_secs(10);

/// A single measurable operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workload {
    /// Map a new top-level and wait until the WM adopts it.
    Manage,
    /// Ask for a client and wait until both EWMH and X focus match.
    Focus,
    /// Enter and leave fullscreen, waiting for the published state each time.
    Fullscreen,
    /// Destroy a client and wait until it leaves the managed list.
    Unmanage,
    /// A server round trip with no window operation.
    Idle,
    /// Restart the window manager and wait for the replacement to republish.
    ///
    /// Opt-in: a restart changes the process, so it is not part of the default
    /// campaign that measures steady-state work.
    Restart,
}

impl Workload {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "manage" => Ok(Self::Manage),
            "focus" => Ok(Self::Focus),
            "fullscreen" => Ok(Self::Fullscreen),
            "unmanage" => Ok(Self::Unmanage),
            "idle" => Ok(Self::Idle),
            "restart" => Ok(Self::Restart),
            other => Err(format!("unknown benchmark workload '{other}'")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Manage => "manage",
            Self::Focus => "focus",
            Self::Fullscreen => "fullscreen",
            Self::Unmanage => "unmanage",
            Self::Idle => "idle",
            Self::Restart => "restart",
        }
    }

    pub fn all() -> [Self; 5] {
        [
            Self::Manage,
            Self::Focus,
            Self::Fullscreen,
            Self::Unmanage,
            Self::Idle,
        ]
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(default)
}

/// Options for one benchmark campaign.
#[derive(Clone, Debug)]
pub struct Options {
    pub workloads: Vec<Workload>,
    pub counts: Vec<usize>,
    /// Measured operations per workload.
    pub samples: usize,
    /// Operations discarded before recording.
    pub warmup: usize,
    /// Independent interleaved campaigns per window count in compare mode.
    pub repetitions: usize,
    /// Second binary for interleaved A/B; `None` runs one binary.
    pub compare: Option<PathBuf>,
    /// Capture the WM's `work-accounting` report for each campaign. Requires a
    /// binary built with `work-accounting` (see `MAVERICK_WM_BIN`).
    pub accounting: bool,
    /// Map every window of a count without waiting between maps, then wait for
    /// the whole set. A burst sample is the total time for the count, not a
    /// per-window latency.
    pub burst: bool,
}

impl Default for Options {
    fn default() -> Self {
        // 250 and 500 are opt-in through MAVERICK_BENCH_COUNTS: they are only
        // meaningful when the machine has enough memory and file descriptors.
        let counts = std::env::var("MAVERICK_BENCH_COUNTS")
            .ok()
            .map(|text| {
                text.split(',')
                    .filter_map(|part| part.trim().parse().ok())
                    .collect::<Vec<_>>()
            })
            .filter(|counts: &Vec<usize>| !counts.is_empty())
            .unwrap_or_else(|| vec![1, 10, 50, 100]);
        Self {
            workloads: Workload::all().to_vec(),
            counts,
            samples: env_usize("MAVERICK_BENCH_SAMPLES", 100),
            warmup: env_usize("MAVERICK_BENCH_WARMUP", 3),
            repetitions: env_usize("MAVERICK_BENCH_REPS", 1),
            compare: std::env::var_os("MAVERICK_BENCH_B").map(PathBuf::from),
            accounting: std::env::var_os("MAVERICK_BENCH_ACCOUNTING").is_some(),
            burst: std::env::var_os("MAVERICK_BENCH_BURST").is_some(),
        }
    }
}

/// Latency distribution for one workload at one window count.
#[derive(Clone, Debug)]
pub struct Measurement {
    pub workload: Workload,
    pub windows: usize,
    /// `A`, `B`, or `single` for a one-binary campaign. In compare mode A is
    /// the release binary and B is `MAVERICK_BENCH_B`.
    pub variant: &'static str,
    pub samples: Vec<Duration>,
    pub metrics: ProcessMetrics,
    pub wall: Duration,
}

/// Resource facts read from `/proc` for the window-manager process.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMetrics {
    pub rss_kb: u64,
    pub pss_kb: u64,
    pub fds: usize,
    pub threads: u64,
    /// User plus system CPU seconds charged to the WM during the campaign.
    pub cpu: Duration,
}

/// A latency summary; percentiles are only reported with enough samples.
#[derive(Clone, Copy, Debug)]
pub struct Summary {
    pub n: usize,
    pub min: Duration,
    pub p50: Duration,
    pub p95: Option<Duration>,
    pub p99: Option<Duration>,
    pub max: Duration,
    pub mean: Duration,
    /// Population standard deviation.
    pub sd: Duration,
    /// Interquartile range (p75 - p25), a dispersion measure robust to tails.
    pub iqr: Duration,
}

/// Minimum samples before a tail percentile is meaningful.
const P95_MIN: usize = 20;
const P99_MIN: usize = 100;

impl Summary {
    pub fn of(samples: &[Duration]) -> Option<Self> {
        let mut sorted = samples.to_vec();
        if sorted.is_empty() {
            return None;
        }
        sorted.sort_unstable();
        let at = |fraction: f64| {
            let rank = (fraction * sorted.len() as f64).ceil() as usize;
            sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
        };
        let n = sorted.len();
        let total: Duration = sorted.iter().sum();
        let mean = total / n as u32;
        let variance = sorted
            .iter()
            .map(|sample| {
                let delta = sample.as_secs_f64() - mean.as_secs_f64();
                delta * delta
            })
            .sum::<f64>()
            / n as f64;
        let percentile = |min: usize, fraction: f64| {
            if n >= min {
                Some(at(fraction))
            } else {
                None
            }
        };
        Some(Self {
            n,
            min: sorted[0],
            p50: at(0.50),
            p95: percentile(P95_MIN, 0.95),
            p99: percentile(P99_MIN, 0.99),
            max: sorted[n - 1],
            mean,
            sd: Duration::from_secs_f64(variance.sqrt()),
            iqr: at(0.75).saturating_sub(at(0.25)),
        })
    }

    pub fn describe(&self) -> String {
        format!(
            "n={} min={} p50={} p95={} p99={} max={} mean={} sd={} iqr={}",
            self.n,
            micros(self.min),
            micros(self.p50),
            self.p95
                .map_or_else(|| "insufficient-samples".to_string(), micros),
            self.p99
                .map_or_else(|| "insufficient-samples".to_string(), micros),
            micros(self.max),
            micros(self.mean),
            micros(self.sd),
            micros(self.iqr),
        )
    }
}

fn micros(duration: Duration) -> String {
    format!("{:.1}us", duration.as_secs_f64() * 1_000_000.0)
}

/// Chord the benchmark config binds to the restart action.
const RESTART_CHORD: &[u32] = &[0xffeb, 0xffe1, b'r' as u32];
/// Added only for a restart campaign, so steady-state campaigns keep the
/// configuration they were measured with.
const RESTART_BINDING: &str = "\n[[keybindings]]\nkey = \"Mod4+Shift+r\"\naction = \"restart\"\n";

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 3

[autostart]
commands = []
";

/// Where the per-sample TSV evidence is written.
///
/// `MAVERICK_BENCH_RECORD` overrides the path; the default is
/// `target/xtask-runs/bench-<unix-seconds>.tsv`. The file keeps one row per
/// sample so a later analysis does not have to re-run the campaign.
fn record_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MAVERICK_BENCH_RECORD") {
        return PathBuf::from(path);
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    PathBuf::from(format!("target/xtask-runs/bench-{stamp}.tsv"))
}

/// Run every requested workload at every requested window count.
pub fn run(options: &Options) -> Result<Vec<Measurement>, Box<dyn Error>> {
    let mut measurements = Vec::new();
    for &count in &options.counts {
        match &options.compare {
            None => measurements.extend(run_count(count, options, None, "single")?),
            Some(candidate) => {
                let baseline = release_wm_binary()?;
                for repetition in 0..options.repetitions.max(1) {
                    // Alternate the order so neither binary systematically runs
                    // first: ABBA over pairs of repetitions.
                    let order = if repetition % 2 == 0 {
                        [(&baseline, "A"), (candidate, "B")]
                    } else {
                        [(candidate, "B"), (&baseline, "A")]
                    };
                    for (binary, variant) in order {
                        measurements.extend(run_count(
                            count,
                            options,
                            Some(binary.as_path()),
                            variant,
                        )?);
                    }
                }
            }
        }
    }
    let merged = merge(measurements);
    record(&merged)?;
    Ok(merged)
}

/// Combine repeated campaigns for the same (workload, windows, variant).
fn merge(measurements: Vec<Measurement>) -> Vec<Measurement> {
    let mut merged: Vec<Measurement> = Vec::new();
    for measurement in measurements {
        if let Some(existing) = merged.iter_mut().find(|candidate| {
            candidate.workload == measurement.workload
                && candidate.windows == measurement.windows
                && candidate.variant == measurement.variant
        }) {
            existing.samples.extend(measurement.samples);
            existing.wall += measurement.wall;
            // The last campaign's process metrics describe the final state;
            // memory and thread counts are not additive across runs.
            existing.metrics = measurement.metrics;
        } else {
            merged.push(measurement);
        }
    }
    merged
}

/// Write the individual samples as TSV evidence.
fn record(measurements: &[Measurement]) -> Result<(), Box<dyn Error>> {
    let path = record_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = String::from("variant\tworkload\twindows\tsample\tnanos\n");
    for measurement in measurements {
        for (index, sample) in measurement.samples.iter().enumerate() {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                measurement.variant,
                measurement.workload.name(),
                measurement.windows,
                index,
                sample.as_nanos()
            ));
        }
    }
    fs::write(&path, out)?;
    Ok(())
}

/// Poll `probe` at the measurement resolution instead of the 10 ms readiness
/// interval used by the functional suite.
fn observe<T>(
    scenario: &Scenario,
    operation: &str,
    mut probe: impl FnMut(&Connection) -> Result<Option<T>, Box<dyn Error>>,
) -> Result<T, Box<dyn Error>> {
    let deadline = Deadline::new(OBSERVE_BUDGET);
    match deadline.poll_with(OBSERVE_INTERVAL, operation, || probe(scenario.connection())) {
        Ok(value) => Ok(value),
        Err(WaitError::Timeout(timeout)) => Err(timeout.into()),
        Err(WaitError::Probe(error)) => Err(error),
    }
}

fn run_count(
    count: usize,
    options: &Options,
    binary: Option<&Path>,
    variant: &'static str,
) -> Result<Vec<Measurement>, Box<dyn Error>> {
    // A distinct file per campaign: the report is written once at WM shutdown,
    // so it must be read after the scenario is dropped, and a later campaign
    // must not read an earlier one's counters.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let accounting_path = options.accounting.then(|| {
        PathBuf::from(format!(
            "target/xtask-runs/accounting-{stamp}-{variant}-{count}.json"
        ))
    });
    let accounting_text = accounting_path
        .as_ref()
        .map(|path| path.display().to_string());
    let variables: Vec<(&str, &str)> = accounting_text
        .as_deref()
        .map(|path| vec![("MAVERICK_ACCOUNTING_PATH", path)])
        .unwrap_or_default();
    let config = if options.workloads.contains(&Workload::Restart) {
        format!("{CONFIG}{RESTART_BINDING}")
    } else {
        CONFIG.to_string()
    };
    let mut scenario = match (binary, accounting_path.is_some()) {
        (Some(binary), true) => Scenario::start_with_env(
            binary.to_path_buf(),
            LaboratoryOptions::default(),
            &config,
            &variables,
        )?,
        (Some(binary), false) => {
            Scenario::start_with(binary.to_path_buf(), LaboratoryOptions::default(), &config)?
        }
        (None, true) => Scenario::start_with_env(
            release_wm_binary()?,
            LaboratoryOptions::default(),
            &config,
            &variables,
        )?,
        (None, false) => Scenario::start(&config)?,
    };
    let root = scenario.root();
    let mut windows = Vec::with_capacity(count);
    let mut manage_samples = Vec::with_capacity(count);
    let cpu_start = cpu_time(scenario.wm().id())?;
    let started = Instant::now();

    if options.burst {
        // One sample for the whole burst: the point is the work the WM does for
        // a set of maps that arrive together, not a per-window latency, which a
        // burst cannot attribute.
        let sample_started = Instant::now();
        for _ in 0..count {
            windows.push(scenario.create(&ClientSpec::default())?);
        }
        observe(&scenario, "the burst is published", |connection| {
            let managed = oracle::property_windows(connection, root, b"_NET_CLIENT_LIST")?;
            Ok(if windows.iter().all(|window| managed.contains(window)) {
                Some(())
            } else {
                None
            })
        })?;
        manage_samples.push(sample_started.elapsed());
    } else {
        for _ in 0..count {
            let sample_started = Instant::now();
            let window = scenario.create(&ClientSpec::default())?;
            observe(&scenario, "manage is published", |connection| {
                Ok(
                    if oracle::property_windows(connection, root, b"_NET_CLIENT_LIST")?
                        .contains(&window)
                    {
                        Some(())
                    } else {
                        None
                    },
                )
            })?;
            manage_samples.push(sample_started.elapsed());
            windows.push(window);
        }
    }
    // The count the campaign claims is the count the server actually holds.
    let present = oracle::property_windows(scenario.connection(), root, b"_NET_CLIENT_LIST")?;
    if present.len() != count {
        return Err(format!(
            "expected {count} managed windows, the server reports {}",
            present.len()
        )
        .into());
    }

    let mut measurements = Vec::new();
    // A burst sample measures the whole set, so it is labelled apart from the
    // per-window A/B sides instead of pretending to be one of them.
    let manage_variant = if options.burst { "burst" } else { variant };
    if options.workloads.contains(&Workload::Manage) {
        measurements.push(Measurement {
            workload: Workload::Manage,
            windows: count,
            variant: manage_variant,
            samples: drop_warmup(manage_samples, options.warmup),
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Focus) {
        let focus_once = |window: u32| -> Result<Duration, Box<dyn Error>> {
            let sample_started = Instant::now();
            client::send_active_window(scenario.connection(), root, window)?;
            observe(&scenario, "focus is published and applied", |connection| {
                let active = oracle::active_window(connection, root)? == Some(window);
                let focused = oracle::focus(connection)? == window;
                Ok(if active && focused { Some(()) } else { None })
            })?;
            Ok(sample_started.elapsed())
        };
        // Warm up the focus path, then record exactly `samples` operations,
        // cycling through the windows so every sample has the same cost model.
        for window in windows.iter().cycle().take(options.warmup) {
            focus_once(*window)?;
        }
        let mut samples = Vec::with_capacity(options.samples);
        for window in windows.iter().cycle().take(options.samples) {
            samples.push(focus_once(*window)?);
        }
        measurements.push(Measurement {
            workload: Workload::Focus,
            windows: count,
            variant,
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Fullscreen) {
        let atom = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
        let window = windows[0];
        let enter = || -> Result<Duration, Box<dyn Error>> {
            let sample_started = Instant::now();
            client::send_wm_state(scenario.connection(), root, window, 1, atom, None)?;
            observe(&scenario, "fullscreen is applied", |connection| {
                let state = oracle::state_atoms(connection, window)?;
                let geometry = oracle::geometry(connection, window)?;
                Ok(
                    if state.contains(&atom)
                        && (geometry.x, geometry.y, geometry.width, geometry.height)
                            == (0, 0, 800, 600)
                    {
                        Some(())
                    } else {
                        None
                    },
                )
            })?;
            Ok(sample_started.elapsed())
        };
        let leave = || -> Result<Duration, Box<dyn Error>> {
            let sample_started = Instant::now();
            client::send_wm_state(scenario.connection(), root, window, 0, atom, None)?;
            observe(&scenario, "fullscreen is left", |connection| {
                let state = oracle::state_atoms(connection, window)?;
                Ok(if state.contains(&atom) {
                    None
                } else {
                    Some(())
                })
            })?;
            Ok(sample_started.elapsed())
        };
        for _ in 0..options.warmup {
            enter()?;
            leave()?;
        }
        let mut samples = Vec::with_capacity(options.samples * 2);
        for _ in 0..options.samples {
            samples.push(enter()?);
            samples.push(leave()?);
        }
        measurements.push(Measurement {
            workload: Workload::Fullscreen,
            windows: count,
            variant,
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Idle) {
        for _ in 0..options.warmup {
            scenario.round_trip()?;
        }
        let mut samples = Vec::with_capacity(options.samples);
        for _ in 0..options.samples {
            let sample_started = Instant::now();
            scenario.round_trip()?;
            samples.push(sample_started.elapsed());
        }
        measurements.push(Measurement {
            workload: Workload::Idle,
            windows: count,
            variant,
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Unmanage) {
        let doomed = windows
            .iter()
            .copied()
            .take(options.samples.min(count))
            .collect::<Vec<_>>();
        let mut samples = Vec::with_capacity(doomed.len());
        for window in doomed {
            let sample_started = Instant::now();
            client::destroy(scenario.connection(), window)?;
            observe(&scenario, "client leaves the managed list", |connection| {
                Ok(
                    if oracle::property_windows(connection, root, b"_NET_CLIENT_LIST")?
                        .contains(&window)
                    {
                        None
                    } else {
                        Some(())
                    },
                )
            })?;
            samples.push(sample_started.elapsed());
        }
        measurements.push(Measurement {
            workload: Workload::Unmanage,
            windows: count,
            variant,
            samples: drop_warmup(samples, options.warmup),
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Restart) {
        for _ in 0..options.warmup {
            scenario.restart(RESTART_CHORD)?;
        }
        let mut samples = Vec::with_capacity(options.samples);
        for _ in 0..options.samples {
            let sample_started = Instant::now();
            scenario.restart(RESTART_CHORD)?;
            samples.push(sample_started.elapsed());
        }
        measurements.push(Measurement {
            workload: Workload::Restart,
            windows: count,
            variant,
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    // Terminating the owned WM gracefully (SIGTERM) is what makes it write the
    // accounting report; the file is read only after the process is gone.
    drop(scenario);
    if let Some(path) = accounting_path {
        println!("accounting report: {}", path.display());
    }
    Ok(measurements)
}

/// Drop the first `warmup` samples, where the operation itself cannot be
/// repeated without changing the state being measured.
fn drop_warmup(mut samples: Vec<Duration>, warmup: usize) -> Vec<Duration> {
    let drop = warmup.min(samples.len());
    samples.drain(..drop);
    samples
}

fn metrics(pid: u32, cpu_start: Duration) -> Result<ProcessMetrics, Box<dyn Error>> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let field = |name: &str| -> u64 {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    };
    let pss_kb = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("Pss:"))
                .and_then(|value| value.split_whitespace().next())
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(0);
    let fds = fs::read_dir(format!("/proc/{pid}/fd"))
        .map(|entries| entries.filter(|entry| entry.is_ok()).count())
        .unwrap_or(0);
    Ok(ProcessMetrics {
        rss_kb: field("VmRSS:"),
        pss_kb,
        fds,
        threads: field("Threads:"),
        cpu: cpu_time(pid)?.saturating_sub(cpu_start),
    })
}

/// CPU time charged to `pid`, from `/proc/<pid>/stat` fields 14 and 15.
fn cpu_time(pid: u32) -> Result<Duration, Box<dyn Error>> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // The command name may contain spaces and parentheses; fields after the
    // last ')' are stable and start at field 3.
    let tail = stat
        .rsplit_once(')')
        .ok_or("malformed /proc stat")?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    let ticks = |index: usize| -> u64 {
        tail.get(index)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    };
    // tail[0] is field 3 (state), so utime (field 14) is tail[11] and stime is
    // tail[12].
    let clock_ticks = 100_u64; // _SC_CLK_TCK is 100 on every Linux target here.
    Ok(Duration::from_millis(
        (ticks(11) + ticks(12)) * 1000 / clock_ticks,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(n: usize) -> Vec<Duration> {
        (1..=n).map(|i| Duration::from_micros(i as u64)).collect()
    }

    #[test]
    fn thin_samples_do_not_publish_tail_percentiles() {
        let summary = Summary::of(&samples(19)).expect("summary");
        assert_eq!(summary.n, 19);
        assert_eq!(summary.p95, None);
        assert_eq!(summary.p99, None);
        assert!(summary.describe().contains("insufficient-samples"));
    }

    #[test]
    fn percentiles_appear_at_their_minimum_sample() {
        let summary = Summary::of(&samples(20)).expect("summary");
        assert!(summary.p95.is_some());
        assert_eq!(summary.p99, None);
        let summary = Summary::of(&samples(100)).expect("summary");
        assert!(summary.p99.is_some());
    }

    #[test]
    fn dispersion_is_reported_for_a_known_series() {
        // 1,2,3,4 us: the nearest-rank p25 and p75 are 1 and 3, so IQR = 2.
        let summary = Summary::of(&samples(4)).expect("summary");
        assert_eq!(summary.min, Duration::from_micros(1));
        assert_eq!(summary.max, Duration::from_micros(4));
        assert_eq!(summary.iqr, Duration::from_micros(2));
        assert!(summary.sd > Duration::ZERO);
    }

    #[test]
    fn repeated_campaigns_merge_their_samples() {
        let one = Measurement {
            workload: Workload::Focus,
            windows: 10,
            variant: "A",
            samples: samples(2),
            metrics: ProcessMetrics::default(),
            wall: Duration::from_millis(1),
        };
        let two = Measurement {
            samples: samples(3),
            wall: Duration::from_millis(2),
            ..one.clone()
        };
        let merged = merge(vec![one, two]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].samples.len(), 5);
        assert_eq!(merged[0].wall, Duration::from_millis(3));
    }

    #[test]
    fn warmup_drops_only_existing_samples() {
        let kept = drop_warmup(samples(3), 5);
        assert!(kept.is_empty());
        let kept = drop_warmup(samples(5), 2);
        assert_eq!(kept, samples(5).into_iter().skip(2).collect::<Vec<_>>());
    }
}
