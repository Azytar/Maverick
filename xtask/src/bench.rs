//! Native performance measurements over the isolated X11 laboratory.
//!
//! Every workload drives a real client through the X server and waits for the
//! observable result, so a sample is end-to-end latency: send, WM processing,
//! and the server publishing the effect. Waits retry every [`OBSERVE_INTERVAL`],
//! which is therefore the resolution of every number here. Internal processing
//! time is not claimed separately because no verified counter exists for it;
//! X11 request and round-trip counts are reported as unavailable rather than
//! estimated.

use std::error::Error;
use std::fs;
use std::time::{Duration, Instant};

use maverick_testkit::client::{self, ClientSpec};
use maverick_testkit::scenario::Scenario;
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
}

impl Workload {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "manage" => Ok(Self::Manage),
            "focus" => Ok(Self::Focus),
            "fullscreen" => Ok(Self::Fullscreen),
            "unmanage" => Ok(Self::Unmanage),
            "idle" => Ok(Self::Idle),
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

/// Options for one benchmark campaign.
#[derive(Clone, Debug)]
pub struct Options {
    pub workloads: Vec<Workload>,
    pub counts: Vec<usize>,
    pub samples: usize,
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
            samples: 30,
        }
    }
}

/// Latency distribution for one workload at one window count.
#[derive(Clone, Debug)]
pub struct Measurement {
    pub workload: Workload,
    pub windows: usize,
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
    pub p95: Duration,
    pub p99: Option<Duration>,
    pub max: Duration,
}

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
        Some(Self {
            n: sorted.len(),
            min: sorted[0],
            p50: at(0.50),
            p95: at(0.95),
            p99: if sorted.len() >= 100 {
                Some(at(0.99))
            } else {
                None
            },
            max: sorted[sorted.len() - 1],
        })
    }

    pub fn describe(&self) -> String {
        format!(
            "n={} min={} p50={} p95={} p99={} max={}",
            self.n,
            micros(self.min),
            micros(self.p50),
            micros(self.p95),
            self.p99
                .map_or_else(|| "insufficient-samples".to_string(), micros),
            micros(self.max),
        )
    }
}

fn micros(duration: Duration) -> String {
    format!("{:.1}us", duration.as_secs_f64() * 1_000_000.0)
}

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 3

[autostart]
commands = []
";

/// Run every requested workload at every requested window count.
pub fn run(options: &Options) -> Result<Vec<Measurement>, Box<dyn Error>> {
    let mut measurements = Vec::new();
    for &count in &options.counts {
        measurements.extend(run_count(count, options)?);
    }
    Ok(measurements)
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

fn run_count(count: usize, options: &Options) -> Result<Vec<Measurement>, Box<dyn Error>> {
    let scenario = Scenario::start(CONFIG)?;
    let root = scenario.root();
    let mut windows = Vec::with_capacity(count);
    let mut manage_samples = Vec::with_capacity(count);
    let cpu_start = cpu_time(scenario.wm().id())?;
    let started = Instant::now();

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

    let mut measurements = Vec::new();
    if options.workloads.contains(&Workload::Manage) {
        measurements.push(Measurement {
            workload: Workload::Manage,
            windows: count,
            samples: manage_samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Focus) {
        let mut samples = Vec::new();
        for window in windows.iter().cycle().take(options.samples * count) {
            let sample_started = Instant::now();
            client::send_active_window(scenario.connection(), root, *window)?;
            observe(&scenario, "focus is published and applied", |connection| {
                let active = oracle::active_window(connection, root)? == Some(*window);
                let focused = oracle::focus(connection)? == *window;
                Ok(if active && focused { Some(()) } else { None })
            })?;
            samples.push(sample_started.elapsed());
        }
        measurements.push(Measurement {
            workload: Workload::Focus,
            windows: count,
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Fullscreen) {
        let atom = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
        let window = windows[0];
        let mut samples = Vec::new();
        for _ in 0..options.samples {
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
            samples.push(sample_started.elapsed());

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
            samples.push(sample_started.elapsed());
        }
        measurements.push(Measurement {
            workload: Workload::Fullscreen,
            windows: count,
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    if options.workloads.contains(&Workload::Idle) {
        let mut samples = Vec::with_capacity(options.samples);
        for _ in 0..options.samples {
            let sample_started = Instant::now();
            scenario.round_trip()?;
            samples.push(sample_started.elapsed());
        }
        measurements.push(Measurement {
            workload: Workload::Idle,
            windows: count,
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
            samples,
            metrics: metrics(scenario.wm().id(), cpu_start)?,
            wall: started.elapsed(),
        });
    }
    Ok(measurements)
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
