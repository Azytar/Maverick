//! Differential verification: the same scenario against two WM binaries.
//!
//! Each binary runs in its own isolated laboratory with an equivalent
//! configuration and an identical client script. The observable session is
//! normalized before comparison: window XIDs become fixture indices in client
//! list order, and atoms become their names, because both IDs are per-server.
//! Geometry, view membership, focus, stacking and window state stay exact.

use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use maverick_testkit::client::{self, ClientSpec};
use maverick_testkit::scenario::Scenario;
use maverick_testkit::{oracle, LaboratoryOptions};

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 3
gaps_outer = 8
gaps_inner = 4

[autostart]
commands = []
";

/// Which deterministic client script to replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Suite {
    Stacking,
    Focus,
    Floating,
}

impl Suite {
    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "stacking" => Ok(Self::Stacking),
            "focus" => Ok(Self::Focus),
            "floating" => Ok(Self::Floating),
            other => Err(format!("unknown compare suite '{other}'")),
        }
    }

    fn all() -> [Self; 3] {
        [Self::Stacking, Self::Focus, Self::Floating]
    }

    fn name(self) -> &'static str {
        match self {
            Self::Stacking => "stacking",
            Self::Focus => "focus",
            Self::Floating => "floating",
        }
    }
}

struct Options {
    baseline: PathBuf,
    candidate: PathBuf,
    suites: Vec<Suite>,
    candidate_config: Option<PathBuf>,
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut baseline = None;
    let mut candidate = None;
    let mut suites = Vec::new();
    let mut candidate_config = None;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let mut value = |name: &str| -> Result<String, String> {
            arguments
                .next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match argument.as_str() {
            "--baseline" => baseline = Some(PathBuf::from(value("--baseline")?)),
            "--candidate" => candidate = Some(PathBuf::from(value("--candidate")?)),
            "--suite" => suites.push(Suite::parse(&value("--suite")?)?),
            // Diagnostic hook: prove the comparator detects a real observable
            // difference between two runs of the same binary.
            "--candidate-config" => {
                candidate_config = Some(PathBuf::from(value("--candidate-config")?))
            }
            other => return Err(format!("unknown compare argument '{other}'")),
        }
    }
    let baseline = baseline.ok_or("compare needs --baseline PATH")?;
    let candidate = candidate.ok_or("compare needs --candidate PATH")?;
    if !baseline.is_file() {
        return Err(format!("baseline {} is not a file", baseline.display()));
    }
    if !candidate.is_file() {
        return Err(format!("candidate {} is not a file", candidate.display()));
    }
    if let Some(path) = &candidate_config {
        if !path.is_file() {
            return Err(format!("candidate config {} is not a file", path.display()));
        }
    }
    if suites.is_empty() {
        suites = Suite::all().to_vec();
    }
    Ok(Options {
        baseline,
        candidate,
        suites,
        candidate_config,
    })
}

/// Run the differential command. `arguments` excludes the leading `compare`.
pub fn run(arguments: &[String]) -> ExitCode {
    let options = match parse(arguments) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("[compare] {error}");
            return ExitCode::FAILURE;
        }
    };
    let candidate_config = match &options.candidate_config {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("[compare] cannot read {}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        },
        None => CONFIG.to_string(),
    };

    let mut failed = false;
    for suite in &options.suites {
        let baseline = fixture(&options.baseline, *suite, CONFIG);
        let candidate = fixture(&options.candidate, *suite, &candidate_config);
        match (baseline, candidate) {
            (Ok(baseline), Ok(candidate)) => match first_difference(&baseline, &candidate) {
                None => eprintln!("[compare] PASS   {}: equivalent", suite.name()),
                Some(difference) => {
                    failed = true;
                    eprintln!("[compare] FAIL   {}: {difference}", suite.name());
                }
            },
            (Err(error), _) => {
                failed = true;
                eprintln!("[compare] FAIL   {}: baseline: {error}", suite.name());
            }
            (_, Err(error)) => {
                failed = true;
                eprintln!("[compare] FAIL   {}: candidate: {error}", suite.name());
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// A window identity that is stable across servers.
type LogicalWindow = usize;

#[derive(Clone, Debug, PartialEq, Eq)]
enum FocusTarget {
    Client(LogicalWindow),
    Root,
    PointerRoot,
    /// The WM focused one of its own windows (overview, check window, ...).
    WmInternal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NormalizedWindow {
    desktop: Option<u32>,
    state: Vec<String>,
    geometry: (i16, i16, u16, u16, u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NormalizedSession {
    clients: Vec<LogicalWindow>,
    stacking: Vec<LogicalWindow>,
    active: Option<LogicalWindow>,
    focus: FocusTarget,
    current_desktop: Option<u32>,
    desktop_count: Option<u32>,
    windows: Vec<NormalizedWindow>,
}

fn normalize(scenario: &Scenario) -> Result<NormalizedSession, Box<dyn Error>> {
    let snapshot = scenario.session()?;
    let index: HashMap<u32, LogicalWindow> = snapshot
        .clients
        .iter()
        .enumerate()
        .map(|(position, window)| (*window, position))
        .collect();
    let root = scenario.root();
    let focus = match index.get(&snapshot.focus) {
        Some(position) => FocusTarget::Client(*position),
        None if snapshot.focus == root => FocusTarget::Root,
        None if snapshot.focus == 0 => FocusTarget::PointerRoot,
        None => FocusTarget::WmInternal,
    };
    let mut windows = Vec::with_capacity(snapshot.windows.len());
    for facts in &snapshot.windows {
        let mut state = facts
            .state
            .iter()
            .map(|atom| oracle::atom_name(scenario.connection(), *atom))
            .collect::<Result<Vec<_>, _>>()?;
        state.sort();
        windows.push(NormalizedWindow {
            desktop: facts.desktop,
            state,
            geometry: facts.geometry,
        });
    }
    Ok(NormalizedSession {
        clients: (0..snapshot.clients.len()).collect(),
        stacking: snapshot
            .stacking
            .iter()
            .filter_map(|window| index.get(window).copied())
            .collect(),
        active: snapshot
            .active
            .and_then(|window| index.get(&window).copied()),
        focus,
        current_desktop: snapshot.current_desktop,
        desktop_count: snapshot.desktop_count,
        windows,
    })
}

/// One deterministic script, recorded after every state-changing step.
fn fixture(
    binary: &Path,
    suite: Suite,
    config: &str,
) -> Result<Vec<NormalizedSession>, Box<dyn Error>> {
    let scenario =
        Scenario::start_with(binary.to_path_buf(), LaboratoryOptions::default(), config)?;
    let root = scenario.root();
    let mut states = vec![normalize(&scenario)?];
    let mut create = |x: i16, y: i16, transient_for: Option<u32>| {
        let window = scenario.create(&ClientSpec {
            x,
            y,
            transient_for,
            ..ClientSpec::default()
        })?;
        scenario.wait_managed(window)?;
        states.push(normalize(&scenario)?);
        Ok::<u32, Box<dyn Error>>(window)
    };

    match suite {
        Suite::Stacking => {
            let first = create(20, 20, None)?;
            let second = create(40, 40, None)?;
            let _third = create(60, 60, None)?;
            client::send_active_window(scenario.connection(), root, second)?;
            scenario.wait_active(second)?;
            scenario.wait_focus(second)?;
            states.push(normalize(&scenario)?);
            client::send_active_window(scenario.connection(), root, first)?;
            scenario.wait_active(first)?;
            scenario.wait_focus(first)?;
            states.push(normalize(&scenario)?);
        }
        Suite::Focus => {
            let first = create(20, 20, None)?;
            let second = create(40, 40, None)?;
            let third = create(60, 60, None)?;
            for window in [second, third, first] {
                client::send_active_window(scenario.connection(), root, window)?;
                scenario.wait_active(window)?;
                scenario.wait_focus(window)?;
                states.push(normalize(&scenario)?);
            }
        }
        Suite::Floating => {
            let parent = create(20, 20, None)?;
            let _dialog = create(80, 60, Some(parent))?;
            let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
            client::send_wm_state(scenario.connection(), root, parent, 1, fullscreen, None)?;
            scenario.wait("fullscreen geometry is applied", |connection| {
                let geometry = oracle::geometry(connection, parent)?;
                Ok(
                    if (geometry.x, geometry.y, geometry.width, geometry.height) == (0, 0, 800, 600)
                    {
                        Some(())
                    } else {
                        None
                    },
                )
            })?;
            states.push(normalize(&scenario)?);
        }
    }
    Ok(states)
}

/// The first divergence between two recorded scripts, if any.
fn first_difference(
    baseline: &[NormalizedSession],
    candidate: &[NormalizedSession],
) -> Option<String> {
    if baseline.len() != candidate.len() {
        return Some(format!(
            "step count differs: {} -> {}",
            baseline.len(),
            candidate.len()
        ));
    }
    for (step, (before, after)) in baseline.iter().zip(candidate).enumerate() {
        if before != after {
            return Some(format!("step {step}: {before:?} -> {after:?}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{first_difference, FocusTarget, NormalizedSession};

    fn session(focus: FocusTarget) -> NormalizedSession {
        NormalizedSession {
            clients: vec![0, 1],
            stacking: vec![0, 1],
            active: Some(0),
            focus,
            current_desktop: Some(0),
            desktop_count: Some(3),
            windows: Vec::new(),
        }
    }

    #[test]
    fn identical_scripts_have_no_difference() {
        let a = vec![session(FocusTarget::Client(0))];
        assert_eq!(first_difference(&a, &a), None);
    }

    #[test]
    fn an_induced_observable_difference_is_detected() {
        let baseline = vec![session(FocusTarget::Client(0))];
        let candidate = vec![session(FocusTarget::Client(1))];
        let difference = first_difference(&baseline, &candidate).unwrap();
        assert!(difference.contains("step 0"), "{difference}");
    }

    #[test]
    fn a_shorter_candidate_script_is_not_equivalent() {
        let baseline = vec![
            session(FocusTarget::Client(0)),
            session(FocusTarget::Client(1)),
        ];
        let candidate = vec![session(FocusTarget::Client(0))];
        assert!(first_difference(&baseline, &candidate).is_some());
    }
}
