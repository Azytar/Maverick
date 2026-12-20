//! Deterministic fault injection at explicit lifecycle boundaries.
//!
//! The points are named after what has *not yet* happened or what just did, so
//! a plan reads as a position in the restart sequence rather than as a line
//! number:
//!
//! ```text
//! before-snapshot-persist -> snapshot written -> after-snapshot-persist
//! -> before-x11-release -> before-exec -> exec closes X socket
//! -> after-x11-release (new image)
//! ```
//!
//! The specification is read once from `MAVERICK_FAULT` as comma-separated
//! `point=action` pairs. Actions are `exit:<code>`, `abort` and `pause:<ms>`.
//! An unknown point, action or duplicate is a configuration error, not a
//! silent no-op: a typo must not turn a fault test into a passing test that
//! injected nothing.
//!
//! Injection is compiled in only with the `fault-injection` feature. Without
//! it [`inject`] is empty and the call sites carry no behaviour.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FaultPoint {
    BeforeSnapshotPersist,
    AfterSnapshotPersist,
    BeforeX11Release,
    AfterX11Release,
    BeforeExec,
}

/// Inject the configured action for `point`, if any.
pub(crate) fn inject(_point: FaultPoint) {
    #[cfg(feature = "fault-injection")]
    imp::inject(_point);
}

#[cfg(feature = "fault-injection")]
mod imp {
    use super::FaultPoint;
    use std::sync::OnceLock;
    use std::time::Duration;

    const ENV: &str = "MAVERICK_FAULT";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Action {
        Exit(i32),
        Abort,
        Pause(Duration),
    }

    impl FaultPoint {
        fn name(self) -> &'static str {
            match self {
                Self::BeforeSnapshotPersist => "before-snapshot-persist",
                Self::AfterSnapshotPersist => "after-snapshot-persist",
                Self::BeforeX11Release => "before-x11-release",
                Self::AfterX11Release => "after-x11-release",
                Self::BeforeExec => "before-exec",
            }
        }

        fn parse(name: &str) -> Option<Self> {
            [
                Self::BeforeSnapshotPersist,
                Self::AfterSnapshotPersist,
                Self::BeforeX11Release,
                Self::AfterX11Release,
                Self::BeforeExec,
            ]
            .into_iter()
            .find(|point| point.name() == name)
        }
    }

    fn parse_action(text: &str) -> Result<Action, String> {
        if text == "abort" {
            return Ok(Action::Abort);
        }
        if let Some(code) = text.strip_prefix("exit:") {
            let code: i32 = code
                .parse()
                .map_err(|_| format!("'{code}' is not an exit code"))?;
            if (0..=255).contains(&code) {
                return Ok(Action::Exit(code));
            }
            return Err(format!("exit code {code} is outside 0..=255"));
        }
        if let Some(ms) = text.strip_prefix("pause:") {
            let ms: u64 = ms
                .parse()
                .map_err(|_| format!("'{ms}' is not a pause in milliseconds"))?;
            return Ok(Action::Pause(Duration::from_millis(ms)));
        }
        Err(format!("unknown fault action '{text}'"))
    }

    fn parse(spec: &str) -> Result<Vec<(FaultPoint, Action)>, String> {
        let mut plan: Vec<(FaultPoint, Action)> = Vec::new();
        for entry in spec.split(',').filter(|entry| !entry.is_empty()) {
            let (point, action) = entry
                .split_once('=')
                .ok_or_else(|| format!("fault '{entry}' is not point=action"))?;
            let point = FaultPoint::parse(point.trim())
                .ok_or_else(|| format!("unknown fault point '{point}'"))?;
            if plan.iter().any(|(seen, _)| *seen == point) {
                return Err(format!("fault point '{}' is listed twice", point.name()));
            }
            plan.push((point, parse_action(action.trim())?));
        }
        Ok(plan)
    }

    fn plan() -> &'static [(FaultPoint, Action)] {
        static PLAN: OnceLock<Vec<(FaultPoint, Action)>> = OnceLock::new();
        PLAN.get_or_init(|| {
            let spec = std::env::var(ENV).unwrap_or_default();
            match parse(&spec) {
                Ok(plan) => plan,
                Err(error) => {
                    // The operator asked for a fault that cannot be delivered.
                    // Continuing would run the test without its fault and let
                    // it report success for the wrong reason.
                    eprintln!("maverick: invalid {ENV}: {error}");
                    std::process::exit(2);
                }
            }
        })
    }

    pub(super) fn inject(point: FaultPoint) {
        for (candidate, action) in plan() {
            if *candidate != point {
                continue;
            }
            match *action {
                Action::Exit(code) => std::process::exit(code),
                Action::Abort => std::process::abort(),
                Action::Pause(delay) => std::thread::sleep(delay),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{parse, Action, FaultPoint};
        use std::time::Duration;

        #[test]
        fn a_plan_names_points_and_actions() {
            assert_eq!(
                parse("after-x11-release=exit:75,before-exec=pause:250").unwrap(),
                vec![
                    (FaultPoint::AfterX11Release, Action::Exit(75)),
                    (
                        FaultPoint::BeforeExec,
                        Action::Pause(Duration::from_millis(250))
                    ),
                ]
            );
            assert_eq!(parse("").unwrap(), Vec::new());
        }

        #[test]
        fn malformed_plans_are_rejected_rather_than_ignored() {
            for spec in [
                "after-x11-release",
                "after-x11-relase=exit:1",
                "after-x11-release=explode",
                "after-x11-release=exit:999",
                "after-x11-release=exit:1,after-x11-release=exit:2",
            ] {
                assert!(parse(spec).is_err(), "{spec} must be rejected");
            }
        }
    }
}
