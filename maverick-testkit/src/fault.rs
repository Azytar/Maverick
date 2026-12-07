//! Fault plans for the window manager's `fault-injection` feature.
//!
//! The window manager reads `MAVERICK_FAULT` once as comma-separated
//! `point=action` pairs. This module builds that specification with types so a
//! test cannot misspell a point and silently inject nothing; the parser rejects
//! the same malformed input the window manager rejects.
//!
//! The points name lifecycle boundaries, not source locations:
//!
//! * [`FaultPoint::BeforeSnapshotPersist`] / [`FaultPoint::AfterSnapshotPersist`]
//!   bracket the layout snapshot write.
//! * [`FaultPoint::BeforeX11Release`] / [`FaultPoint::AfterX11Release`] bracket
//!   the teardown of X11 ownership, control socket and identity record.
//! * [`FaultPoint::BeforeExec`] is the last point before the image is replaced.
//!
//! A fault is only meaningful against a binary built with
//! `--features fault-injection`; against an ordinary binary the environment is
//! ignored and the test would pass while injecting nothing.

use std::fmt;
use std::process::Command;
use std::time::Duration;

/// Environment variable carrying the specification.
pub const FAULT_ENV: &str = "MAVERICK_FAULT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    BeforeSnapshotPersist,
    AfterSnapshotPersist,
    BeforeX11Release,
    AfterX11Release,
    BeforeExec,
}

impl FaultPoint {
    pub const ALL: [Self; 5] = [
        Self::BeforeSnapshotPersist,
        Self::AfterSnapshotPersist,
        Self::BeforeX11Release,
        Self::AfterX11Release,
        Self::BeforeExec,
    ];

    /// The wire name shared with the window manager.
    pub fn name(self) -> &'static str {
        match self {
            Self::BeforeSnapshotPersist => "before-snapshot-persist",
            Self::AfterSnapshotPersist => "after-snapshot-persist",
            Self::BeforeX11Release => "before-x11-release",
            Self::AfterX11Release => "after-x11-release",
            Self::BeforeExec => "before-exec",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|point| point.name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultAction {
    Exit(i32),
    Abort,
    Pause(Duration),
}

impl fmt::Display for FaultAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exit(code) => write!(f, "exit:{code}"),
            Self::Abort => f.write_str("abort"),
            Self::Pause(delay) => write!(f, "pause:{}", delay.as_millis()),
        }
    }
}

/// A malformed specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaultSpecError(String);

impl fmt::Display for FaultSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FaultSpecError {}

/// One validated fault specification.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultPlan {
    faults: Vec<(FaultPoint, FaultAction)>,
}

impl FaultPlan {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a fault. A point may appear once: two actions at the same boundary
    /// would make the executed one depend on ordering rather than intent.
    pub fn with(mut self, point: FaultPoint, action: FaultAction) -> Self {
        assert!(
            !self.faults.iter().any(|(seen, _)| *seen == point),
            "fault point {:?} already in the plan",
            point
        );
        self.faults.push((point, action));
        self
    }

    pub fn parse(specification: &str) -> Result<Self, FaultSpecError> {
        let mut plan = Self::new();
        for entry in specification.split(',').filter(|entry| !entry.is_empty()) {
            let (point, action) = entry
                .split_once('=')
                .ok_or_else(|| FaultSpecError(format!("fault '{entry}' is not point=action")))?;
            let point = FaultPoint::parse(point.trim())
                .ok_or_else(|| FaultSpecError(format!("unknown fault point '{point}'")))?;
            if plan.faults.iter().any(|(seen, _)| *seen == point) {
                return Err(FaultSpecError(format!(
                    "fault point '{}' is listed twice",
                    point.name()
                )));
            }
            plan.faults.push((point, parse_action(action.trim())?));
        }
        Ok(plan)
    }

    /// The canonical specification, suitable for `MAVERICK_FAULT`.
    pub fn specification(&self) -> String {
        self.faults
            .iter()
            .map(|(point, action)| format!("{}={action}", point.name()))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn faults(&self) -> &[(FaultPoint, FaultAction)] {
        &self.faults
    }

    pub fn action(&self, point: FaultPoint) -> Option<FaultAction> {
        self.faults
            .iter()
            .find_map(|(candidate, action)| (*candidate == point).then_some(*action))
    }

    /// Apply the plan to a window-manager command.
    pub fn apply(&self, command: &mut Command) {
        command.env(FAULT_ENV, self.specification());
    }
}

fn parse_action(text: &str) -> Result<FaultAction, FaultSpecError> {
    if text == "abort" {
        return Ok(FaultAction::Abort);
    }
    if let Some(code) = text.strip_prefix("exit:") {
        let code: i32 = code
            .parse()
            .map_err(|_| FaultSpecError(format!("'{code}' is not an exit code")))?;
        if (0..=255).contains(&code) {
            return Ok(FaultAction::Exit(code));
        }
        return Err(FaultSpecError(format!(
            "exit code {code} is outside 0..=255"
        )));
    }
    if let Some(ms) = text.strip_prefix("pause:") {
        let ms: u64 = ms
            .parse()
            .map_err(|_| FaultSpecError(format!("'{ms}' is not a pause in milliseconds")))?;
        return Ok(FaultAction::Pause(Duration::from_millis(ms)));
    }
    Err(FaultSpecError(format!("unknown fault action '{text}'")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_specification_round_trips_through_the_typed_plan() {
        let plan = FaultPlan::new()
            .with(FaultPoint::AfterX11Release, FaultAction::Exit(75))
            .with(
                FaultPoint::BeforeExec,
                FaultAction::Pause(Duration::from_millis(250)),
            );
        let text = plan.specification();
        assert_eq!(text, "after-x11-release=exit:75,before-exec=pause:250");
        assert_eq!(FaultPlan::parse(&text).unwrap(), plan);
    }

    #[test]
    fn every_named_point_parses_back_to_itself() {
        for point in FaultPoint::ALL {
            assert_eq!(FaultPoint::parse(point.name()), Some(point));
        }
    }

    #[test]
    fn malformed_specifications_are_rejected() {
        for spec in [
            "after-x11-release",
            "after-x11-relase=exit:1",
            "after-x11-release=explode",
            "after-x11-release=exit:999",
            "after-x11-release=exit:1,after-x11-release=exit:2",
        ] {
            assert!(
                FaultPlan::parse(spec).is_err(),
                "{spec} must be rejected, not silently ignored"
            );
        }
    }
}
