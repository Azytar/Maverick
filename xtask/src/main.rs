use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use maverick_testkit::X11Laboratory;

mod bench;
mod compare;
mod manifest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Task {
    Check,
    Fmt,
    Clippy,
    Test(Option<TestGroup>),
    Bench(Option<bench::Workload>),
    Release,
    X11,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestGroup {
    Offline,
    Core,
    X11,
    Regression,
    Lifecycle,
    Input,
    Floating,
    Ipc,
    Restart,
    All,
}

impl TestGroup {
    fn parse(arg: Option<&str>) -> Result<Self, String> {
        match arg {
            None | Some("offline") => Ok(Self::Offline),
            Some("core") => Ok(Self::Core),
            Some("x11") => Ok(Self::X11),
            Some("regression") => Ok(Self::Regression),
            Some("lifecycle") => Ok(Self::Lifecycle),
            Some("input") => Ok(Self::Input),
            Some("floating") => Ok(Self::Floating),
            Some("ipc") => Ok(Self::Ipc),
            Some("restart") => Ok(Self::Restart),
            Some("all") => Ok(Self::All),
            Some(other) => Err(format!("unknown test group '{other}'")),
        }
    }
}

impl Task {
    fn parse(args: &[String]) -> Result<Self, String> {
        let first = args.first().map(String::as_str);
        let second = args.get(1).map(String::as_str);
        if args.len() > 2 {
            return Err(format!("unexpected argument '{}'", args[2]));
        }
        let task = match first {
            None | Some("check") => Self::Check,
            Some("fmt") => Self::Fmt,
            Some("clippy") => Self::Clippy,
            Some("test") => Self::Test(match second {
                Some(group) => Some(TestGroup::parse(Some(group))?),
                None => None,
            }),
            Some("bench") => Self::Bench(match second {
                Some(workload) => Some(bench::Workload::parse(workload)?),
                None => None,
            }),
            Some("release") => Self::Release,
            Some("x11") => Self::X11,
            Some("help" | "-h" | "--help") => Self::Help,
            Some(other) => return Err(format!("unknown xtask '{other}'")),
        };
        if let Some(extra) = second {
            if !matches!(task, Self::Test(_) | Self::Bench(_)) {
                return Err(format!("unexpected argument '{extra}'"));
            }
        }
        Ok(task)
    }
}

#[derive(Clone, Copy)]
struct Step {
    label: &'static str,
    program: &'static str,
    args: &'static [&'static str],
}

const FMT: Step = Step {
    label: "format",
    program: "cargo",
    args: &["fmt", "--all", "--", "--check"],
};

const CHECK: Step = Step {
    label: "workspace check",
    program: "cargo",
    args: &["check", "--workspace", "--all-targets", "--locked"],
};

const CLIPPY: Step = Step {
    label: "clippy",
    program: "cargo",
    args: &[
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
        "--",
        "-D",
        "warnings",
    ],
};

const CLIPPY_DEFAULT_FEATURES: Step = Step {
    label: "clippy (default features)",
    program: "cargo",
    args: &[
        "clippy",
        "--workspace",
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ],
};

const TEST_ALL_FEATURES: Step = Step {
    label: "tests (all features)",
    program: "cargo",
    args: &[
        "test",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
    ],
};

const TEST_DEFAULT_FEATURES: Step = Step {
    label: "tests (default features)",
    program: "cargo",
    args: &["test", "--workspace", "--all-targets", "--locked"],
};

const CORE_TEST: Step = Step {
    label: "core crates (offline)",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-core",
        "-p",
        "maverick-sys",
        "-p",
        "maverick-toml",
        "-p",
        "maverick-x11",
        "--locked",
    ],
};

const RELEASE_DEFAULT: Step = Step {
    label: "release build (default features)",
    program: "cargo",
    args: &["build", "--release", "-p", "maverick", "--locked"],
};

const TESTKIT_LABORATORY: Step = Step {
    label: "X11 laboratory contracts",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "laboratory",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_STACKING: Step = Step {
    label: "native stacking regression",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "stacking",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_SENTINEL: Step = Step {
    label: "native sentinel client contracts",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "sentinel",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_LIFECYCLE: Step = Step {
    label: "native lifecycle regressions",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "lifecycle",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_INPUT: Step = Step {
    label: "native input and focus regressions",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "input",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_FLOATING: Step = Step {
    label: "native floating and presentation regressions",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "floating",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const CONTROL_RELEASE: Step = Step {
    label: "release build (control-ipc)",
    program: "cargo",
    args: &[
        "build",
        "--release",
        "-p",
        "maverick",
        "--features",
        "control-ipc",
        "--locked",
    ],
};

const TESTKIT_CONTROL: Step = Step {
    label: "native control socket regressions",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "control",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_RESTART: Step = Step {
    label: "native restart and reload regressions",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "restart",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ],
};

const TESTKIT_HARDENING: Step = Step {
    label: "testkit process and environment hardening",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-testkit",
        "--test",
        "hardening",
        "--locked",
    ],
};

const CLIENT_CHECK: Step = Step {
    label: "independent client check",
    program: "cargo",
    args: &[
        "check",
        "--manifest-path",
        "maverickctl/Cargo.toml",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
    ],
};
const CLIENT_FMT: Step = Step {
    label: "independent client format",
    program: "cargo",
    args: &[
        "fmt",
        "--manifest-path",
        "maverickctl/Cargo.toml",
        "--all",
        "--",
        "--check",
    ],
};
const CLIENT_CLIPPY: Step = Step {
    label: "independent client clippy",
    program: "cargo",
    args: &[
        "clippy",
        "--manifest-path",
        "maverickctl/Cargo.toml",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
        "--",
        "-D",
        "warnings",
    ],
};
const CLIENT_TEST: Step = Step {
    label: "independent client tests",
    program: "cargo",
    args: &[
        "test",
        "--manifest-path",
        "maverickctl/Cargo.toml",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
    ],
};
const CLIENT_RELEASE: Step = Step {
    label: "independent client release",
    program: "cargo",
    args: &[
        "build",
        "--release",
        "--manifest-path",
        "maverickctl/Cargo.toml",
        "--target-dir",
        "target",
        "--locked",
    ],
};

const MINIMAL_CLIPPY: Step = Step {
    label: "isolated Minimal clippy",
    program: "cargo",
    args: &[
        "clippy",
        "-p",
        "maverick",
        "--all-targets",
        "--no-default-features",
        "--locked",
        "--",
        "-D",
        "warnings",
    ],
};
const MINIMAL_TEST: Step = Step {
    label: "isolated Minimal tests",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick",
        "--all-targets",
        "--no-default-features",
        "--locked",
    ],
};
const MINIMAL_API: Step = Step {
    label: "Minimal control API exclusion",
    program: "cargo",
    args: &[
        "test",
        "-p",
        "maverick-sys",
        "--doc",
        "--no-default-features",
        "--locked",
    ],
};
const MINIMAL_RELEASE: Step = Step {
    label: "Minimal release build",
    program: "cargo",
    args: &[
        "build",
        "--release",
        "-p",
        "maverick",
        "--no-default-features",
        "--target-dir",
        "target/minimal",
        "--locked",
    ],
};

const X11_STEPS: &[Step] = &[
    Step {
        label: "stacking startup contracts",
        program: "python3",
        args: &["tests/stacking-startup.py"],
    },
    Step {
        label: "Xvfb stacking regression (legacy)",
        program: "python3",
        args: &["tests/xvfb-stacking.py"],
    },
    Step {
        label: "shell harness isolation",
        program: "python3",
        args: &["tests/harness-isolation.py"],
    },
    Step {
        label: "session teardown",
        program: "python3",
        args: &["tests/session-teardown.py"],
    },
    Step {
        label: "session teardown (exec client)",
        program: "python3",
        args: &["tests/session-teardown.py", "--exec-client"],
    },
    Step {
        label: "session teardown (stale group)",
        program: "python3",
        args: &["tests/session-teardown.py", "--stale-group"],
    },
    Step {
        label: "live configuration reload",
        program: "python3",
        args: &["tests/xvfb-reload.py"],
    },
    Step {
        label: "explicit layout restoration",
        program: "python3",
        args: &["tests/xvfb-restore.py"],
    },
    Step {
        label: "floating focus",
        program: "python3",
        args: &["tests/xvfb-floats.py", "--case", "focus"],
    },
    Step {
        label: "transient stacking",
        program: "python3",
        args: &["tests/xvfb-floats.py", "--case", "transients"],
    },
    Step {
        label: "floating metadata",
        program: "python3",
        args: &["tests/xvfb-floats.py", "--case", "metadata"],
    },
    Step {
        label: "vertical floating",
        program: "python3",
        args: &["tests/xvfb-floats.py", "--case", "vertical"],
    },
    Step {
        label: "layout restart",
        program: "python3",
        args: &["tests/xvfb-restart.py"],
    },
    Step {
        label: "layout restart (pointer focus)",
        program: "python3",
        args: &["tests/xvfb-restart.py", "--pointer-focus"],
    },
    Step {
        label: "root cursor",
        program: "python3",
        args: &["tests/xvfb-cursor.py"],
    },
    Step {
        label: "root cursor theme",
        program: "python3",
        args: &["tests/xvfb-cursor-theme.py"],
    },
    Step {
        label: "input hint contracts",
        program: "python3",
        args: &["tests/input-hint-contracts.py"],
    },
    Step {
        label: "input hint X11",
        program: "python3",
        args: &[
            "tests/xvfb-input-hint.py",
            "--wm",
            "target/release/maverick",
            "--ctl",
            "target/release/maverickctl",
            "--sanitize",
        ],
    },
    Step {
        label: "input protocol",
        program: "python3",
        args: &["tests/xvfb-input.py", "--case", "protocol"],
    },
    Step {
        label: "input ownership",
        program: "python3",
        args: &["tests/xvfb-input.py", "--case", "ownership"],
    },
    Step {
        label: "input child",
        program: "python3",
        args: &["tests/xvfb-input.py", "--case", "child"],
    },
    Step {
        label: "input capture",
        program: "python3",
        args: &["tests/xvfb-input.py", "--case", "capture"],
    },
    Step {
        label: "input capture exclusive",
        program: "python3",
        args: &["tests/xvfb-input.py", "--case", "capture", "--exclusive"],
    },
    Step {
        label: "C probe campaign",
        program: "python3",
        args: &[
            "tests/c-probe-campaign.py",
            "--wm",
            "target/release/maverick",
            "--evidence",
            "/tmp/maverick-c-probes",
        ],
    },
    Step {
        label: "overview isolation",
        program: "python3",
        args: &["tests/overview-isolation.py"],
    },
    Step {
        label: "overview geometry",
        program: "python3",
        args: &["tests/xvfb-overview.py"],
    },
    Step {
        label: "overview compositor",
        program: "python3",
        args: &["tests/xvfb-overview.py", "--compositor"],
    },
    Step {
        label: "overview without composite",
        program: "python3",
        args: &["tests/xvfb-overview.py", "--without-composite"],
    },
];

const FOCUS_X11_STEPS: &[Step] = &[
    Step {
        label: "stacking measurement and external equivalence",
        program: "python3",
        args: &[
            "tests/xvfb-stacking-campaign.py",
            "--out",
            "/tmp/maverick-stage11.json",
            "--external",
        ],
    },
    Step {
        label: "focus request profile (cycle)",
        program: "python3",
        args: &[
            "tests/xvfb-floats.py",
            "--case",
            "profile",
            "--clients",
            "2",
            "--actions",
            "20",
            "--idle-seconds",
            "0.05",
            "--request-output",
            "/tmp/maverick-focus-cycle.jsonl",
        ],
    },
    Step {
        label: "focus request profile (repeat)",
        program: "python3",
        args: &[
            "tests/xvfb-floats.py",
            "--case",
            "profile",
            "--clients",
            "2",
            "--actions",
            "20",
            "--idle-seconds",
            "0.05",
            "--focus-pattern",
            "repeat",
            "--request-output",
            "/tmp/maverick-focus-repeat.jsonl",
        ],
    },
    Step {
        label: "urgent focus appearance",
        program: "python3",
        args: &["tests/xvfb-floats.py", "--case", "urgency"],
    },
];

const RELEASE: Step = Step {
    label: "release build (control-ipc)",
    program: "cargo",
    args: &[
        "build",
        "--release",
        "-p",
        "maverick",
        "--features",
        "maverick/control-ipc",
        "--locked",
    ],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Pass,
    Fail,
    Blocked,
    Skipped,
    NotRun,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Blocked => "BLOCKED",
            Self::Skipped => "SKIPPED",
            Self::NotRun => "NOT RUN",
        }
    }
}

struct Record {
    id: String,
    label: String,
    outcome: Outcome,
    duration: Duration,
    detail: Option<String>,
}

struct Report {
    records: Vec<Record>,
    started: Instant,
    run_id: String,
    started_unix: u64,
}

impl Report {
    fn new() -> Self {
        let started_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let run_id = format!("{started_unix}-{}", std::process::id());
        Self {
            records: Vec::new(),
            started: Instant::now(),
            run_id,
            started_unix,
        }
    }

    fn push(
        &mut self,
        label: impl Into<String>,
        outcome: Outcome,
        duration: Duration,
        detail: Option<String>,
    ) {
        let label = label.into();
        let base = slug(&label);
        let id = if self.records.iter().any(|record| record.id == base) {
            let mut occurrence = 2;
            loop {
                let candidate = format!("{base}#{occurrence}");
                if !self.records.iter().any(|record| record.id == candidate) {
                    break candidate;
                }
                occurrence += 1;
            }
        } else {
            base
        };
        eprintln!(
            "[xtask] {:<14} {}{}",
            outcome.as_str(),
            label,
            detail
                .as_deref()
                .map(|detail| format!(": {detail}"))
                .unwrap_or_default()
        );
        self.records.push(Record {
            id,
            label,
            outcome,
            duration,
            detail,
        });
    }

    fn run_step(&mut self, step: &Step) -> bool {
        eprintln!(
            "[xtask] {}: {} {}",
            step.label,
            step.program,
            step.args.join(" ")
        );
        let started = Instant::now();
        let result = Command::new(step.program).args(step.args).status();
        let duration = started.elapsed();
        match result {
            Ok(status) if status.success() => {
                self.push(step.label, Outcome::Pass, duration, None);
                true
            }
            Ok(status) => {
                self.push(
                    step.label,
                    Outcome::Fail,
                    duration,
                    Some(format!("exit {}", describe_status(status))),
                );
                false
            }
            Err(error) => {
                self.push(
                    step.label,
                    Outcome::Fail,
                    duration,
                    Some(format!("could not start: {error}")),
                );
                false
            }
        }
    }

    fn run_command(&mut self, label: &str, command: &mut Command) -> bool {
        eprintln!("[xtask] {label}: {:?}", command);
        let started = Instant::now();
        let result = command.status();
        let duration = started.elapsed();
        match result {
            Ok(status) if status.success() => {
                self.push(label, Outcome::Pass, duration, None);
                true
            }
            Ok(status) => {
                self.push(
                    label,
                    Outcome::Fail,
                    duration,
                    Some(format!("exit {}", describe_status(status))),
                );
                false
            }
            Err(error) => {
                self.push(
                    label,
                    Outcome::Fail,
                    duration,
                    Some(format!("could not start: {error}")),
                );
                false
            }
        }
    }

    fn blocked(&mut self, label: impl Into<String>, detail: impl Into<String>) {
        self.push(label, Outcome::Blocked, Duration::ZERO, Some(detail.into()));
    }

    fn skipped(&mut self, label: impl Into<String>, detail: impl Into<String>) {
        self.push(label, Outcome::Skipped, Duration::ZERO, Some(detail.into()));
    }

    fn not_run(&mut self, label: impl Into<String>, detail: impl Into<String>) {
        self.push(label, Outcome::NotRun, Duration::ZERO, Some(detail.into()));
    }

    fn count(&self, outcome: Outcome) -> usize {
        self.records
            .iter()
            .filter(|record| record.outcome == outcome)
            .count()
    }

    fn finish(self) -> ExitCode {
        let elapsed = self.started.elapsed();
        eprintln!("[xtask] summary after {elapsed:?}:");
        for outcome in [
            Outcome::Pass,
            Outcome::Fail,
            Outcome::Blocked,
            Outcome::Skipped,
            Outcome::NotRun,
        ] {
            eprintln!("[xtask]   {:<8} {}", outcome.as_str(), self.count(outcome));
        }
        match self.write_json() {
            Ok(path) => eprintln!("[xtask] machine-readable report: {}", path.display()),
            Err(error) => eprintln!("[xtask] could not write report: {error}"),
        }
        if self.count(Outcome::Fail) > 0 {
            ExitCode::from(1)
        } else if self.count(Outcome::Blocked) > 0 || self.count(Outcome::NotRun) > 0 {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        }
    }

    fn write_json(&self) -> std::io::Result<PathBuf> {
        let path = env::var_os("MAVERICK_XTASK_REPORT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target/xtask-report.json"));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut json = String::new();
        json.push_str("{\n");
        json.push_str(&format!("  \"run_id\": \"{}\",\n", self.run_id));
        json.push_str(&format!("  \"unix_time\": {},\n", self.started_unix));
        json.push_str(&format!(
            "  \"duration_ms\": {},\n",
            self.started.elapsed().as_millis()
        ));
        json.push_str(&format!(
            "  \"product_sha\": \"{}\",\n",
            escape_json(&command_output("git", &["rev-parse", "HEAD"]))
        ));
        json.push_str(&format!(
            "  \"product_dirty\": {},\n",
            !command_output("git", &["status", "--porcelain"]).is_empty()
        ));
        json.push_str(&format!(
            "  \"environment\": {{\"xvfb\": {}, \"rustc\": \"{}\"}},\n",
            program_in_path("Xvfb"),
            escape_json(&command_output("rustc", &["--version"]))
        ));
        json.push_str("  \"feature_configuration\": \"per-step; recorded in each step label\",\n");
        json.push_str(&format!(
            "  \"diagnostics\": \"target/xtask-runs/{}\",\n",
            self.run_id
        ));
        json.push_str("  \"summary\": {");
        for (index, outcome) in [
            Outcome::Pass,
            Outcome::Fail,
            Outcome::Blocked,
            Outcome::Skipped,
            Outcome::NotRun,
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 {
                json.push_str(", ");
            }
            json.push_str(&format!(
                "\"{}\": {}",
                outcome.as_str(),
                self.count(outcome)
            ));
        }
        json.push_str("},\n  \"records\": [\n");
        for (index, record) in self.records.iter().enumerate() {
            if index > 0 {
                json.push_str(",\n");
            }
            json.push_str(&format!(
                "    {{\"id\": \"{}\", \"label\": \"{}\", \"outcome\": \"{}\", \"duration_ms\": {}{}}}",
                escape_json(&record.id),
                escape_json(&record.label),
                record.outcome.as_str(),
                record.duration.as_millis(),
                record
                    .detail
                    .as_deref()
                    .map(|detail| format!(", \"detail\": \"{}\"", escape_json(detail)))
                    .unwrap_or_default()
            ));
        }
        json.push_str("\n  ]\n}\n");
        // Keep an immutable copy per invocation so a later or concurrent run
        // cannot overwrite this evidence. The convenience path is written last.
        let campaign = PathBuf::from("target/xtask-runs").join(&self.run_id);
        std::fs::create_dir_all(&campaign)?;
        std::fs::write(campaign.join("report.json"), &json)?;
        std::fs::write(&path, json)?;
        Ok(path)
    }
}

/// A stable, machine-friendly identifier derived from a human label.
fn slug(label: &str) -> String {
    let mut slug = String::with_capacity(label.len());
    let mut separator = false;
    for character in label.chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            separator = false;
            slug.push(character.to_ascii_lowercase());
        } else {
            separator = true;
        }
    }
    slug
}

/// Best-effort metadata: an unavailable command yields a labelled placeholder
/// rather than failing the report.
pub(crate) fn command_output(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        Ok(_) => format!("<{program} exited unsuccessfully>"),
        Err(error) => format!("<{program} unavailable: {error}>"),
    }
}

fn describe_status(status: ExitStatus) -> String {
    status.code().map_or_else(
        || "terminated by signal".to_string(),
        |code| code.to_string(),
    )
}

fn escape_json(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other if other < ' ' => escaped.push_str(&format!("\\u{:04x}", other as u32)),
            other => escaped.push(other),
        }
    }
    escaped
}

fn client_present() -> bool {
    Path::new("maverickctl/Cargo.toml").is_file()
}

fn program_in_path(name: &str) -> bool {
    env::var_os("PATH")
        .map(|paths| env::split_paths(&paths).any(|directory| directory.join(name).is_file()))
        .unwrap_or(false)
}

fn run_offline(report: &mut Report) {
    report.run_step(&TEST_ALL_FEATURES);
    report.run_step(&TEST_DEFAULT_FEATURES);
    report.run_step(&MINIMAL_TEST);
    if client_present() {
        report.run_step(&CLIENT_TEST);
    } else {
        report.skipped(
            "independent client tests",
            "maverickctl checkout is absent; WM suites are unaffected",
        );
    }
}

fn require_xvfb(report: &mut Report) -> bool {
    if program_in_path("Xvfb") {
        true
    } else {
        report.blocked(
            "Xvfb availability",
            "Xvfb is not installed or not in PATH; the X11 suite cannot run",
        );
        false
    }
}

fn run_x11(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native X11 suite", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        report.not_run("native X11 suite", "release build failed");
        return;
    }
    let laboratory = match X11Laboratory::start() {
        Ok(laboratory) => laboratory,
        Err(error) => {
            report.blocked("X11 laboratory", error.to_string());
            report.not_run("native X11 suite", "laboratory unavailable");
            return;
        }
    };
    let mut command = Command::new("cargo");
    command.args([
        "test",
        "-p",
        "maverick-x11",
        "--tests",
        "--locked",
        "--",
        "--ignored",
        "--test-threads=1",
    ]);
    command.env("DISPLAY", laboratory.display());
    command.env("XAUTHORITY", laboratory.authority());
    report.run_command("maverick-x11 protocol suite", &mut command);
    drop(laboratory);
    report.run_step(&TESTKIT_LABORATORY);
    report.run_step(&TESTKIT_STACKING);
    report.run_step(&TESTKIT_SENTINEL);
}

fn run_regression(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native stacking regression", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        report.not_run("native stacking regression", "release build failed");
        return;
    }
    report.run_step(&TESTKIT_STACKING);
}

fn run_lifecycle(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native lifecycle regressions", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        report.not_run("native lifecycle regressions", "release build failed");
        return;
    }
    report.run_step(&TESTKIT_LIFECYCLE);
}

fn run_input(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native input regressions", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        report.not_run("native input regressions", "release build failed");
        return;
    }
    report.run_step(&TESTKIT_INPUT);
}

fn run_floating(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native floating regressions", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        report.not_run("native floating regressions", "release build failed");
        return;
    }
    report.run_step(&TESTKIT_FLOATING);
}

fn run_restart(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native restart regressions", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        report.not_run("native restart regressions", "release build failed");
        return;
    }
    report.run_step(&TESTKIT_RESTART);
}

fn run_ipc(report: &mut Report) {
    if !require_xvfb(report) {
        report.not_run("native control regressions", "Xvfb unavailable");
        return;
    }
    if !report.run_step(&CONTROL_RELEASE) {
        report.not_run(
            "native control regressions",
            "control-ipc release build failed",
        );
        return;
    }
    report.run_step(&TESTKIT_CONTROL);
}

fn run_bench(workload: Option<bench::Workload>) -> ExitCode {
    let mut report = Report::new();
    if !require_xvfb(&mut report) {
        return report.finish();
    }
    if !report.run_step(&RELEASE_DEFAULT) {
        return report.finish();
    }
    let options = bench::Options {
        workloads: workload.map_or_else(|| bench::Workload::all().to_vec(), |one| vec![one]),
        ..bench::Options::default()
    };
    match bench::run(&options) {
        Ok(measurements) => {
            for measurement in measurements {
                let summary = bench::Summary::of(&measurement.samples);
                let metrics = measurement.metrics;
                let detail = format!(
                    "{}{} rss={}KiB pss={}KiB fds={} threads={} cpu={:?} wall={:?}",
                    summary.map_or_else(|| "n=0".to_string(), |summary| summary.describe()),
                    "",
                    metrics.rss_kb,
                    metrics.pss_kb,
                    metrics.fds,
                    metrics.threads,
                    metrics.cpu,
                    measurement.wall
                );
                let variant = if measurement.variant == "single" {
                    String::new()
                } else {
                    format!(" [{}]", measurement.variant)
                };
                report.push(
                    format!(
                        "bench {}{} ({} windows)",
                        measurement.workload.name(),
                        variant,
                        measurement.windows
                    ),
                    Outcome::Pass,
                    measurement.wall,
                    Some(detail),
                );
            }
        }
        Err(error) => {
            report.push(
                "native benchmark",
                Outcome::Fail,
                Duration::ZERO,
                Some(error.to_string()),
            );
        }
    }
    report.finish()
}

fn run_test_group(group: Option<TestGroup>) -> ExitCode {
    let mut report = Report::new();
    match group.unwrap_or(TestGroup::Offline) {
        TestGroup::Offline => run_offline(&mut report),
        TestGroup::Core => {
            report.run_step(&CORE_TEST);
        }
        TestGroup::X11 => run_x11(&mut report),
        TestGroup::Regression => run_regression(&mut report),
        TestGroup::Lifecycle => run_lifecycle(&mut report),
        TestGroup::Input => run_input(&mut report),
        TestGroup::Floating => run_floating(&mut report),
        TestGroup::Ipc => run_ipc(&mut report),
        TestGroup::Restart => run_restart(&mut report),
        TestGroup::All => {
            run_offline(&mut report);
            report.run_step(&CORE_TEST);
            report.run_step(&TESTKIT_HARDENING);
            run_x11(&mut report);
            run_lifecycle(&mut report);
            run_input(&mut report);
            run_floating(&mut report);
            run_ipc(&mut report);
            run_restart(&mut report);
        }
    }
    report.finish()
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    // Always resolve fixtures and release artifacts from the workspace, even
    // when invoked with --manifest-path from another directory.
    env::set_current_dir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .ok_or("missing workspace directory")?,
    )
    .map_err(|error| format!("cannot enter workspace: {error}"))?;
    let args: Vec<String> = env::args().skip(1).collect();
    // `compare` takes flag-style arguments, so it is dispatched before the
    // rigid `<task> [group]` parser.
    if args.first().map(String::as_str) == Some("compare") {
        return Ok(compare::run(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("manifest") {
        return Ok(manifest::run(&args[1..]));
    }
    let task = Task::parse(&args)?;

    match task {
        Task::Test(group) => return Ok(run_test_group(group)),
        Task::Bench(workload) => return Ok(run_bench(workload)),
        Task::X11 => {
            let mut report = Report::new();
            for step in X11_STEPS {
                report.run_step(step);
            }
            for step in FOCUS_X11_STEPS {
                report.run_step(step);
            }
            return Ok(report.finish());
        }
        Task::Help => {
            print_help();
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }

    let mut report = Report::new();
    match task {
        Task::Check => {
            report.run_step(&FMT);
            report.run_step(&CHECK);
            report.run_step(&CLIPPY);
            report.run_step(&CLIPPY_DEFAULT_FEATURES);
            report.run_step(&TEST_ALL_FEATURES);
            report.run_step(&TEST_DEFAULT_FEATURES);
            report.run_step(&MINIMAL_CLIPPY);
            report.run_step(&MINIMAL_TEST);
            report.run_step(&MINIMAL_API);
            if client_present() {
                report.run_step(&CLIENT_FMT);
                report.run_step(&CLIENT_CHECK);
                report.run_step(&CLIENT_CLIPPY);
                report.run_step(&CLIENT_TEST);
            } else {
                report.skipped(
                    "independent client checks",
                    "maverickctl checkout is absent",
                );
            }
        }
        Task::Fmt => {
            report.run_step(&FMT);
            if client_present() {
                report.run_step(&CLIENT_FMT);
            } else {
                report.skipped(
                    "independent client format",
                    "maverickctl checkout is absent",
                );
            }
        }
        Task::Clippy => {
            report.run_step(&CLIPPY);
            report.run_step(&CLIPPY_DEFAULT_FEATURES);
            report.run_step(&MINIMAL_CLIPPY);
            if client_present() {
                report.run_step(&CLIENT_CLIPPY);
            } else {
                report.skipped(
                    "independent client clippy",
                    "maverickctl checkout is absent",
                );
            }
        }
        Task::Release => {
            report.run_step(&MINIMAL_RELEASE);
            report.run_step(&RELEASE);
            if client_present() {
                report.run_step(&CLIENT_RELEASE);
            } else {
                report.skipped(
                    "independent client release",
                    "maverickctl checkout is absent",
                );
            }
        }
        Task::Test(_) | Task::Bench(_) | Task::X11 | Task::Help => unreachable!("handled above"),
    }
    Ok(report.finish())
}

fn print_help() {
    println!(
        "maverick-xtask

Usage:
  cargo xtask <task> [argument]
  (equivalently: cargo run -p maverick-xtask -- <task> [argument])

Tasks:
  check              Format, check, clippy and the offline test configurations
  fmt                cargo fmt --check (workspace and maverickctl when present)
  clippy             Both feature configurations, warnings denied
  test [group]       Native test interface; group defaults to offline
  bench [workload]   Native latency/resource campaign (default: every workload)
  compare --baseline PATH --candidate PATH [--suite stacking|focus|floating]
                     Run one client script against two binaries and diff the
                     normalized, server-observed session
  manifest [BINARY] [--features F] [--profile P] [--target T] [--linker L]
                     Emit the reproducible build manifest of a binary used in
                     a comparison (default target/release/maverick)
  release            Build Minimal, default and control-ipc release binaries
  x11                Legacy isolated X11 campaign (transitional equivalence)
  help               Show this help

Test groups:
  offline            Workspace all-features, default-features and Minimal tests
  core               maverick-core, maverick-sys, maverick-toml, maverick-x11 (offline)
  x11                Xvfb laboratory + maverick-x11 protocol + native stacking
  regression         Native stacking matrix only
  lifecycle          Native WM shutdown and client-death scenarios
  input              Native input, focus and WM_HINTS scenarios
  floating           Native floating, transient, dock and presentation scenarios
  ipc                Control socket protocol, limits, restart handoff and quit
  restart            Native restart/reload preservation and rejection contracts
  all                offline + core + x11 + lifecycle + input + floating + ipc + restart
                     (the X11 groups include the testkit hardening suite)

Benchmark workloads:
  manage  focus  fullscreen  unmanage  idle
  restart            Opt-in lifecycle workload: re-exec and wait for the
                     replacement to republish EWMH state
  Window counts default to 1,10,50,100; MAVERICK_BENCH_COUNTS=...,250,500
  overrides them. Benchmarks are never part of `test all`.

A missing Xvfb is reported BLOCKED and exits 2. A missing maverickctl is
SKIPPED for the independent WM suites, never silently counted as a pass."
    );
}

#[cfg(test)]
mod tests {
    use super::{Task, TestGroup};

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn default_task_is_check() {
        assert_eq!(Task::parse(&[]).unwrap(), Task::Check);
    }

    #[test]
    fn known_tasks_parse() {
        for (text, expected) in [
            ("check", Task::Check),
            ("fmt", Task::Fmt),
            ("clippy", Task::Clippy),
            ("release", Task::Release),
            ("x11", Task::X11),
            ("help", Task::Help),
            ("--help", Task::Help),
        ] {
            assert_eq!(Task::parse(&args(&[text])).unwrap(), expected);
        }
    }

    #[test]
    fn test_groups_parse_and_default_to_offline() {
        assert_eq!(Task::parse(&args(&["test"])).unwrap(), Task::Test(None));
        for (text, group) in [
            ("offline", TestGroup::Offline),
            ("core", TestGroup::Core),
            ("x11", TestGroup::X11),
            ("regression", TestGroup::Regression),
            ("lifecycle", TestGroup::Lifecycle),
            ("input", TestGroup::Input),
            ("floating", TestGroup::Floating),
            ("ipc", TestGroup::Ipc),
            ("restart", TestGroup::Restart),
            ("all", TestGroup::All),
        ] {
            assert_eq!(
                Task::parse(&args(&["test", text])).unwrap(),
                Task::Test(Some(group))
            );
        }
    }

    #[test]
    fn benchmark_workloads_parse() {
        use super::bench::Workload;
        assert_eq!(Task::parse(&args(&["bench"])).unwrap(), Task::Bench(None));
        for (text, workload) in [
            ("manage", Workload::Manage),
            ("focus", Workload::Focus),
            ("fullscreen", Workload::Fullscreen),
            ("unmanage", Workload::Unmanage),
            ("idle", Workload::Idle),
        ] {
            assert_eq!(
                Task::parse(&args(&["bench", text])).unwrap(),
                Task::Bench(Some(workload))
            );
        }
        assert!(Task::parse(&args(&["bench", "everything"])).is_err());
    }

    #[test]
    fn labels_become_stable_ids() {
        assert_eq!(super::slug("tests (all features)"), "tests-all-features");
        assert_eq!(super::slug("  Xvfb availability  "), "xvfb-availability");
        assert_eq!(super::slug("Mod4+h"), "mod4-h");
    }

    #[test]
    fn unknown_task_is_rejected() {
        assert!(Task::parse(&args(&["publish"])).is_err());
        assert!(Task::parse(&args(&["test", "everything"])).is_err());
        assert!(Task::parse(&args(&["fmt", "extra"])).is_err());
    }
}
