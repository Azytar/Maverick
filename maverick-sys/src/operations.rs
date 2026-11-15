//! Bounded operation evidence shared by the control server and WM.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

pub const OPERATION_HISTORY_CAP: usize = 256;
pub const OPERATION_WINDOW_CAP: usize = 64;
pub const OPERATION_LEASE_CAP: usize = 64;
pub const OPERATION_LEASE_IDLE: Duration = Duration::from_secs(300);
pub const OPERATION_OBSERVATION_TIMEOUT: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionState {
    Queued,
    Running,
    CompletedChanged,
    CompletedUnchanged,
    Rejected,
    Failed,
    Cancelled,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationState {
    Pending,
    Matched,
    Mismatch,
    TargetClosed,
    Superseded,
    Timeout,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub border_width: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WindowInstance {
    pub generation: String,
    pub incarnation: u64,
    pub xid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowEvidence {
    pub instance: WindowInstance,
    pub before: Option<Geometry>,
    pub expected: Geometry,
    pub request_sequence: Option<u64>,
    /// Earliest later configure request that can supersede attribution.
    pub superseded_sequence: Option<u64>,
    pub observed: Option<Geometry>,
    pub observed_sequence: Option<u64>,
    pub status: ObservationState,
}

/// X11 focus evidence for a targeted focus operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusEvidence {
    pub before: Option<WindowInstance>,
    pub expected: WindowInstance,
    pub request_sequence: Option<u64>,
    /// Earliest later focus request that can supersede attribution.
    pub superseded_sequence: Option<u64>,
    pub observed_xid: Option<u32>,
    pub observed: Option<WindowInstance>,
    pub observed_sequence: Option<u64>,
    pub status: ObservationState,
}

/// EWMH desktop-property evidence for a targeted View move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewMoveEvidence {
    pub window: WindowInstance,
    pub monitor: usize,
    pub before_view: u32,
    pub expected_view: u32,
    pub expected_desktop: u32,
    pub request_sequence: Option<u64>,
    pub superseded_sequence: Option<u64>,
    pub observed_desktop: Option<u32>,
    pub observed_sequence: Option<u64>,
    pub status: ObservationState,
}

/// XTEST input accepted by the server; this does not prove application handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputEvidence {
    pub window: WindowInstance,
    pub keycode: Option<u8>,
    pub keycodes: Vec<u8>,
    pub server_processed: bool,
    pub pointer: Option<PointerEvidence>,
}

/// Pointer location and button accepted by the X server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerEvidence {
    pub x: i16,
    pub y: i16,
    pub button: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationEvidence {
    pub generation: String,
    pub lease: u64,
    pub sequence: u64,
    pub execution: ExecutionState,
    pub observation: ObservationState,
    pub reason: Option<String>,
    pub windows: Vec<WindowEvidence>,
    pub focus: Option<FocusEvidence>,
    pub view_move: Option<ViewMoveEvidence>,
    pub input: Option<InputEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OperationKey {
    pub generation: String,
    pub lease: u64,
    pub sequence: u64,
}

#[derive(Debug, Default)]
pub struct OperationHistory {
    entries: HashMap<OperationKey, OperationEvidence>,
    order: VecDeque<OperationKey>,
    leases: BTreeMap<u64, LeaseState>,
    deadlines: HashMap<OperationKey, Instant>,
}

impl ExecutionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::CompletedChanged => "completed_changed",
            Self::CompletedUnchanged => "completed_unchanged",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }
}

impl ObservationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Matched => "matched",
            Self::Mismatch => "mismatch",
            Self::TargetClosed => "target_closed",
            Self::Superseded => "superseded",
            Self::Timeout => "timeout",
            Self::Unavailable => "unavailable",
        }
    }
}

impl OperationEvidence {
    pub fn to_json(&self) -> String {
        use crate::json::json_quote;

        let windows = self
            .windows
            .iter()
            .map(|window| {
                let geometry = |value: Geometry| {
                    format!(
                        "{{\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"border_width\":{}}}",
                        value.x, value.y, value.width, value.height, value.border_width
                    )
                };
                let observed = window.observed.map_or_else(|| "null".to_string(), geometry);
                format!(
                    "{{\"window\":{{\"generation\":{},\"incarnation\":{},\"xid\":{}}},\
                     \"before\":{},\"expected\":{},\"observed\":{},\
                     \"request_sequence\":{},\"observed_sequence\":{},\"status\":{}}}",
                    json_quote(&window.instance.generation),
                    window.instance.incarnation,
                    window.instance.xid,
                    window.before.map_or_else(|| "null".to_string(), geometry),
                    geometry(window.expected),
                    observed,
                    window
                        .request_sequence
                        .map_or_else(|| "null".into(), |v| v.to_string()),
                    window
                        .observed_sequence
                        .map_or_else(|| "null".into(), |v| v.to_string()),
                    json_quote(window.status.as_str()),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let focus = self.focus.as_ref().map_or_else(String::new, |focus| {
            let instance = |value: &WindowInstance| {
                format!(
                    "{{\"generation\":{},\"incarnation\":{},\"xid\":{}}}",
                    json_quote(&value.generation),
                    value.incarnation,
                    value.xid
                )
            };
            format!(
                ",\"focus\":{{\"before\":{},\"expected\":{},\
                 \"request_sequence\":{},\"observed_xid\":{},\"observed\":{},\
                 \"observed_sequence\":{},\"status\":{}}}",
                focus
                    .before
                    .as_ref()
                    .map_or_else(|| "null".to_string(), instance),
                instance(&focus.expected),
                focus
                    .request_sequence
                    .map_or_else(|| "null".into(), |v| v.to_string()),
                focus
                    .observed_xid
                    .map_or_else(|| "null".into(), |v| v.to_string()),
                focus
                    .observed
                    .as_ref()
                    .map_or_else(|| "null".to_string(), instance),
                focus
                    .observed_sequence
                    .map_or_else(|| "null".into(), |v| v.to_string()),
                json_quote(focus.status.as_str()),
            )
        });
        let view_move =
            self.view_move.as_ref().map_or_else(String::new, |move_| {
                format!(
                ",\"view_move\":{{\"window\":{{\"generation\":{},\"incarnation\":{},\"xid\":{}}},\
                 \"monitor\":{},\"before_view\":{},\"expected_view\":{},\
                 \"expected_desktop\":{},\"request_sequence\":{},\
                 \"observed_desktop\":{},\"observed_sequence\":{},\"status\":{}}}",
                json_quote(&move_.window.generation),
                move_.window.incarnation,
                move_.window.xid,
                move_.monitor,
                move_.before_view,
                move_.expected_view,
                move_.expected_desktop,
                move_.request_sequence.map_or_else(|| "null".into(), |v| v.to_string()),
                move_.observed_desktop.map_or_else(|| "null".into(), |v| v.to_string()),
                move_.observed_sequence.map_or_else(|| "null".into(), |v| v.to_string()),
                json_quote(move_.status.as_str()),
            )
            });
        let input = self.input.as_ref().map_or_else(String::new, |input| {
            let keycodes = input
                .keycodes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(",");
            format!(
                ",\"input\":{{\"window\":{{\"generation\":{},\"incarnation\":{},\"xid\":{}}},\"keycode\":{},\"keycodes\":[{}],\"server_processed\":{},\"pointer\":{}}}",
                json_quote(&input.window.generation),
                input.window.incarnation,
                input.window.xid,
                input.keycode.map_or_else(|| "null".to_string(), |keycode| keycode.to_string()),
                keycodes,
                input.server_processed,
                input.pointer.map_or_else(|| "null".to_string(), |pointer| format!(
                    "{{\"x\":{},\"y\":{},\"button\":{}}}",
                    pointer.x, pointer.y, pointer.button
                )),
            )
        });
        format!(
            "{{\"generation\":{},\"lease\":{},\"sequence\":{},\
             \"execution\":{},\"observation\":{},\"reason\":{},\"windows\":[{}]{}{}{} }}",
            json_quote(&self.generation),
            self.lease,
            self.sequence,
            json_quote(self.execution.as_str()),
            json_quote(self.observation.as_str()),
            self.reason
                .as_deref()
                .map_or_else(|| "null".to_string(), json_quote),
            windows,
            focus,
            view_move,
            input,
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct LeaseState {
    highest_sequence: u64,
    last_seen: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    New,
    Duplicate(Box<OperationEvidence>),
    OldSequence,
    LeaseLimit,
}

impl OperationHistory {
    pub fn admit(&mut self, key: &OperationKey, now: Instant) -> Admission {
        self.leases.retain(|_, lease| {
            now.saturating_duration_since(lease.last_seen) < OPERATION_LEASE_IDLE
        });
        if let Some(record) = self.entries.get(key) {
            return Admission::Duplicate(Box::new(record.clone()));
        }
        if let Some(lease) = self.leases.get_mut(&key.lease) {
            if key.sequence <= lease.highest_sequence {
                return Admission::OldSequence;
            }
            lease.highest_sequence = key.sequence;
            lease.last_seen = now;
            return Admission::New;
        }
        if self.leases.len() >= OPERATION_LEASE_CAP {
            return Admission::LeaseLimit;
        }
        self.leases.insert(
            key.lease,
            LeaseState {
                highest_sequence: key.sequence,
                last_seen: now,
            },
        );
        Admission::New
    }

    pub fn insert(&mut self, key: OperationKey, mut record: OperationEvidence) {
        if record.windows.len() > OPERATION_WINDOW_CAP {
            record.windows.clear();
            record.observation = ObservationState::Unavailable;
        }
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        if record
            .windows
            .iter()
            .any(|window| window.status == ObservationState::Pending)
            || record
                .focus
                .as_ref()
                .is_some_and(|focus| focus.status == ObservationState::Pending)
            || record
                .view_move
                .as_ref()
                .is_some_and(|move_| move_.status == ObservationState::Pending)
            || (record.input.is_some() && record.observation == ObservationState::Pending)
        {
            self.deadlines
                .insert(key.clone(), Instant::now() + OPERATION_OBSERVATION_TIMEOUT);
        } else {
            self.deadlines.remove(&key);
        }
        self.entries.insert(key, record);
        while self.order.len() > OPERATION_HISTORY_CAP {
            if let Some(expired) = self.order.pop_front() {
                self.entries.remove(&expired);
                self.deadlines.remove(&expired);
            }
        }
    }

    pub fn get(&self, key: OperationKey) -> Option<&OperationEvidence> {
        self.entries.get(&key)
    }

    pub fn get_mut(&mut self, key: OperationKey) -> Option<&mut OperationEvidence> {
        self.entries.get_mut(&key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn observe(&mut self, instance: WindowInstance, event_sequence: u64, observed: Geometry) {
        for record in self.entries.values_mut() {
            if !record
                .windows
                .iter()
                .any(|window| window.status == ObservationState::Pending)
            {
                continue;
            }
            for window in &mut record.windows {
                if window.status != ObservationState::Pending
                    || window.instance != instance
                    || window
                        .request_sequence
                        .is_none_or(|sequence| event_sequence < sequence)
                {
                    continue;
                }
                window.observed = Some(observed);
                window.observed_sequence = Some(event_sequence);
                window.status = if window
                    .superseded_sequence
                    .is_some_and(|sequence| event_sequence >= sequence)
                {
                    ObservationState::Superseded
                } else if window.expected == observed {
                    ObservationState::Matched
                } else {
                    ObservationState::Mismatch
                };
            }
            Self::refresh_aggregate(record);
        }
    }

    pub fn close_window(&mut self, instance: WindowInstance) {
        for record in self.entries.values_mut() {
            if !record
                .windows
                .iter()
                .any(|window| window.status == ObservationState::Pending)
                && !record
                    .focus
                    .as_ref()
                    .is_some_and(|focus| focus.status == ObservationState::Pending)
                && !record
                    .view_move
                    .as_ref()
                    .is_some_and(|move_| move_.status == ObservationState::Pending)
            {
                continue;
            }
            if let Some(window) = record
                .windows
                .iter_mut()
                .find(|window| window.instance == instance)
            {
                window.status = ObservationState::TargetClosed;
                Self::refresh_aggregate(record);
            }
            if let Some(focus) = record.focus.as_mut().filter(|focus| {
                focus.status == ObservationState::Pending && focus.expected == instance
            }) {
                focus.status = ObservationState::TargetClosed;
                Self::refresh_aggregate(record);
            }
            if let Some(move_) = record.view_move.as_mut().filter(|move_| {
                move_.status == ObservationState::Pending && move_.window == instance
            }) {
                move_.status = ObservationState::TargetClosed;
                Self::refresh_aggregate(record);
            }
        }
    }

    /// Match only the PropertyNotify generated by this WM connection's request.
    pub fn observe_view_move(&mut self, instance: WindowInstance, event_sequence: u64) {
        for record in self.entries.values_mut() {
            let Some(move_) = record.view_move.as_mut().filter(|move_| {
                move_.status == ObservationState::Pending
                    && move_.window == instance
                    && move_.request_sequence == Some(event_sequence)
            }) else {
                continue;
            };
            move_.observed_desktop = Some(move_.expected_desktop);
            move_.observed_sequence = Some(event_sequence);
            move_.status = if move_
                .superseded_sequence
                .is_some_and(|sequence| event_sequence >= sequence)
            {
                ObservationState::Superseded
            } else {
                ObservationState::Matched
            };
            Self::refresh_aggregate(record);
        }
    }

    /// Attribute a server FocusIn event to the original managed incarnation.
    pub fn observe_focus(
        &mut self,
        observed_xid: u32,
        observed: Option<WindowInstance>,
        event_sequence: u64,
    ) {
        for record in self.entries.values_mut() {
            let Some(focus) = record.focus.as_mut().filter(|focus| {
                focus.status == ObservationState::Pending
                    && focus
                        .request_sequence
                        .is_some_and(|sequence| event_sequence >= sequence)
            }) else {
                continue;
            };
            focus.observed_xid = Some(observed_xid);
            focus.observed = observed.clone();
            focus.observed_sequence = Some(event_sequence);
            focus.status = if focus
                .superseded_sequence
                .is_some_and(|sequence| event_sequence >= sequence)
            {
                ObservationState::Superseded
            } else if observed.as_ref() == Some(&focus.expected) {
                ObservationState::Matched
            } else {
                ObservationState::Mismatch
            };
            Self::refresh_aggregate(record);
        }
    }

    pub fn supersede_focus_at(&mut self, sequence: u64) {
        for record in self.entries.values_mut() {
            if let Some(focus) = record
                .focus
                .as_mut()
                .filter(|focus| focus.status == ObservationState::Pending)
            {
                focus.superseded_sequence = Some(
                    focus
                        .superseded_sequence
                        .map_or(sequence, |old| old.min(sequence)),
                );
            }
        }
    }

    pub fn supersede_view_move_at(&mut self, instance: &WindowInstance, sequence: u64) {
        for record in self.entries.values_mut() {
            if let Some(move_) = record.view_move.as_mut().filter(|move_| {
                move_.status == ObservationState::Pending && move_.window == *instance
            }) {
                move_.superseded_sequence = Some(
                    move_
                        .superseded_sequence
                        .map_or(sequence, |previous| previous.min(sequence)),
                );
            }
            Self::refresh_aggregate(record);
        }
    }

    pub fn supersede(&mut self, instances: &[WindowInstance]) {
        for (key, record) in &mut self.entries {
            if !record
                .windows
                .iter()
                .any(|window| window.status == ObservationState::Pending)
            {
                continue;
            }
            let overlaps = record
                .windows
                .iter()
                .any(|window| instances.contains(&window.instance));
            if overlaps {
                for window in &mut record.windows {
                    if window.status == ObservationState::Pending
                        && instances.contains(&window.instance)
                    {
                        window.status = ObservationState::Superseded;
                    }
                }
                Self::refresh_aggregate(record);
                let has_pending = record
                    .windows
                    .iter()
                    .any(|window| window.status == ObservationState::Pending);
                // Keep the original absolute deadline. A stream of later
                // operations must not extend a retained observer forever.
                if !has_pending {
                    self.deadlines.remove(key);
                }
            }
        }
    }

    /// Bound the sequence range that can still prove an earlier request. An
    /// echo ordered before this later request remains valid historical evidence.
    pub fn supersede_at(&mut self, instance: &WindowInstance, sequence: u64) {
        for record in self.entries.values_mut() {
            for window in &mut record.windows {
                if window.status == ObservationState::Pending && window.instance == *instance {
                    window.superseded_sequence = Some(
                        window
                            .superseded_sequence
                            .map_or(sequence, |previous| previous.min(sequence)),
                    );
                }
            }
            Self::refresh_aggregate(record);
        }
    }

    pub fn expire(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .deadlines
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.deadlines.remove(&key);
            if let Some(record) = self.entries.get_mut(&key) {
                if record
                    .windows
                    .iter()
                    .any(|window| window.status == ObservationState::Pending)
                    || record
                        .focus
                        .as_ref()
                        .is_some_and(|focus| focus.status == ObservationState::Pending)
                    || record
                        .view_move
                        .as_ref()
                        .is_some_and(|move_| move_.status == ObservationState::Pending)
                    || (record.input.is_some() && record.observation == ObservationState::Pending)
                {
                    for window in &mut record.windows {
                        if window.status == ObservationState::Pending {
                            window.status = ObservationState::Timeout;
                        }
                    }
                    if let Some(focus) = record
                        .focus
                        .as_mut()
                        .filter(|focus| focus.status == ObservationState::Pending)
                    {
                        focus.status = ObservationState::Timeout;
                    }
                    if let Some(move_) = record
                        .view_move
                        .as_mut()
                        .filter(|move_| move_.status == ObservationState::Pending)
                    {
                        move_.status = ObservationState::Timeout;
                    }
                    if record.input.is_some() {
                        record.observation = ObservationState::Timeout;
                    }
                    Self::refresh_aggregate(record);
                }
            }
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.deadlines.values().copied().min()
    }

    fn refresh_aggregate(record: &mut OperationEvidence) {
        if let Some(focus) = &record.focus {
            record.observation = focus.status;
            return;
        }
        if let Some(move_) = &record.view_move {
            record.observation = move_.status;
            return;
        }
        if record.windows.is_empty() {
            return;
        }
        if record
            .windows
            .iter()
            .any(|window| window.status == ObservationState::TargetClosed)
        {
            record.observation = ObservationState::TargetClosed;
        } else if record
            .windows
            .iter()
            .any(|window| window.status == ObservationState::Mismatch)
        {
            record.observation = ObservationState::Mismatch;
        } else if record
            .windows
            .iter()
            .any(|window| window.status == ObservationState::Unavailable)
        {
            record.observation = ObservationState::Unavailable;
        } else if record
            .windows
            .iter()
            .any(|window| window.status == ObservationState::Timeout)
        {
            record.observation = ObservationState::Timeout;
        } else if record
            .windows
            .iter()
            .any(|window| window.status == ObservationState::Superseded)
        {
            record.observation = ObservationState::Superseded;
        } else if record
            .windows
            .iter()
            .all(|window| window.status == ObservationState::Matched)
        {
            record.observation = ObservationState::Matched;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(sequence: u64) -> (OperationKey, OperationEvidence) {
        let key = OperationKey {
            generation: "generation-1".to_string(),
            lease: 2,
            sequence,
        };
        let record = OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence,
            execution: ExecutionState::CompletedChanged,
            observation: ObservationState::Pending,
            reason: None,
            windows: Vec::new(),
            focus: None,
            view_move: None,
            input: None,
        };
        (key, record)
    }

    fn geometry(width: u32) -> Geometry {
        Geometry {
            x: 0,
            y: 0,
            width,
            height: 10,
            border_width: 0,
        }
    }

    #[test]
    fn input_evidence_is_recoverable_and_does_not_claim_application_handling() {
        let (key, mut evidence) = record(4);
        evidence.execution = ExecutionState::CompletedChanged;
        evidence.observation = ObservationState::Unavailable;
        evidence.reason = Some("server_input_processed_application_handling_unverified".into());
        evidence.input = Some(InputEvidence {
            window: WindowInstance {
                generation: key.generation.clone(),
                incarnation: 12,
                xid: 0x42003,
            },
            keycode: Some(38),
            keycodes: vec![38],
            server_processed: true,
            pointer: None,
        });
        let json = crate::json::parse(&evidence.to_json()).unwrap();
        let input = json.get("input").unwrap();
        assert_eq!(input.num_field("keycode"), 38);
        assert_eq!(input.get("keycodes").unwrap().as_array().len(), 1);
        assert!(input.bool_field("server_processed"));
        assert_eq!(input.get("window").unwrap().num_field("incarnation"), 12);
        assert_eq!(json.str_field("observation"), "unavailable");
    }

    #[test]
    fn pending_input_evidence_expires_without_fabricating_delivery() {
        let (key, mut evidence) = record(5);
        evidence.execution = ExecutionState::Queued;
        evidence.input = Some(InputEvidence {
            window: WindowInstance {
                generation: key.generation.clone(),
                incarnation: 13,
                xid: 0x42004,
            },
            keycode: Some(38),
            keycodes: vec![38],
            server_processed: false,
            pointer: None,
        });
        let mut history = OperationHistory::default();
        history.insert(key.clone(), evidence);
        history.expire(Instant::now() + OPERATION_OBSERVATION_TIMEOUT);
        let recovered = history.get(key).unwrap();
        assert_eq!(recovered.execution, ExecutionState::Queued);
        assert_eq!(recovered.observation, ObservationState::Timeout);
        assert!(!recovered.input.as_ref().unwrap().server_processed);
    }

    fn window_evidence(xid: u32, request_sequence: u64) -> WindowEvidence {
        WindowEvidence {
            instance: WindowInstance {
                generation: "generation-1".to_string(),
                incarnation: u64::from(xid),
                xid,
            },
            before: Some(geometry(10)),
            expected: geometry(11),
            request_sequence: Some(request_sequence),
            superseded_sequence: None,
            observed: None,
            observed_sequence: None,
            status: ObservationState::Pending,
        }
    }

    fn focus_record(sequence: u64) -> (OperationKey, OperationEvidence, WindowInstance) {
        let (key, mut evidence) = record(sequence);
        let target = WindowInstance {
            generation: key.generation.clone(),
            incarnation: sequence,
            xid: 0x42000 + sequence as u32,
        };
        evidence.focus = Some(FocusEvidence {
            before: None,
            expected: target.clone(),
            request_sequence: Some(sequence * 10),
            superseded_sequence: None,
            observed_xid: None,
            observed: None,
            observed_sequence: None,
            status: ObservationState::Pending,
        });
        (key, evidence, target)
    }

    #[test]
    fn focus_observation_requires_a_post_request_event_for_the_same_incarnation() {
        let mut history = OperationHistory::default();
        let (key, evidence, target) = focus_record(1);
        history.insert(key.clone(), evidence);

        history.observe_focus(target.xid, Some(target.clone()), 9);
        assert_eq!(
            history
                .get(key.clone())
                .unwrap()
                .focus
                .as_ref()
                .unwrap()
                .status,
            ObservationState::Pending
        );
        history.observe_focus(target.xid, Some(target.clone()), 10);
        let result = history.get(key).unwrap();
        let focus = result.focus.as_ref().unwrap();
        assert_eq!(focus.status, ObservationState::Matched);
        assert_eq!(focus.observed_sequence, Some(10));
        assert_eq!(result.observation, ObservationState::Matched);
        let json = crate::json::parse(&result.to_json()).unwrap();
        assert_eq!(json.str_field("observation"), "matched");
        assert_eq!(
            json.get("focus").unwrap().num_field("observed_xid"),
            u64::from(target.xid)
        );
    }

    #[test]
    fn focus_observation_rejects_a_reused_xid_from_a_new_incarnation() {
        let mut history = OperationHistory::default();
        let (key, evidence, old) = focus_record(2);
        let mut replacement = old.clone();
        replacement.incarnation += 1;
        history.insert(key.clone(), evidence);

        history.observe_focus(replacement.xid, Some(replacement), 20);
        let result = history.get(key).unwrap();
        assert_eq!(result.observation, ObservationState::Mismatch);
        assert_eq!(
            result.focus.as_ref().unwrap().status,
            ObservationState::Mismatch
        );
    }

    #[test]
    fn focus_observation_preserves_prior_evidence_and_marks_later_events_superseded() {
        let mut first_history = OperationHistory::default();
        let (first_key, first, target) = focus_record(3);
        first_history.insert(first_key.clone(), first);
        first_history.supersede_focus_at(40);
        first_history.observe_focus(target.xid, Some(target.clone()), 39);
        assert_eq!(
            first_history.get(first_key).unwrap().observation,
            ObservationState::Matched
        );

        let mut second_history = OperationHistory::default();
        let (second_key, second, target) = focus_record(4);
        second_history.insert(second_key.clone(), second);
        second_history.supersede_focus_at(50);
        second_history.observe_focus(target.xid, Some(target), 50);
        assert_eq!(
            second_history.get(second_key).unwrap().observation,
            ObservationState::Superseded
        );
    }

    #[test]
    fn view_move_requires_the_exact_property_request_and_same_incarnation() {
        let mut history = OperationHistory::default();
        let (key, mut evidence) = record(5);
        let window = WindowInstance {
            generation: key.generation.clone(),
            incarnation: 17,
            xid: 0x42003,
        };
        evidence.view_move = Some(ViewMoveEvidence {
            window: window.clone(),
            monitor: 0,
            before_view: 4,
            expected_view: 9,
            expected_desktop: 3,
            request_sequence: Some(128),
            superseded_sequence: None,
            observed_desktop: None,
            observed_sequence: None,
            status: ObservationState::Pending,
        });
        history.insert(key.clone(), evidence);

        history.observe_view_move(window.clone(), 127);
        let mut replacement = window.clone();
        replacement.incarnation += 1;
        history.observe_view_move(replacement, 128);
        assert_eq!(
            history.get(key.clone()).unwrap().observation,
            ObservationState::Pending
        );

        history.observe_view_move(window, 128);
        let result = history.get(key).unwrap();
        let move_evidence = result.view_move.as_ref().unwrap();
        assert_eq!(result.observation, ObservationState::Matched);
        assert_eq!(move_evidence.observed_desktop, Some(3));
        assert_eq!(move_evidence.observed_sequence, Some(128));
        let json = crate::json::parse(&result.to_json()).unwrap();
        let json_move = json.get("view_move").unwrap();
        assert_eq!(json_move.num_field("expected_view"), 9);
        assert_eq!(json_move.num_field("observed_desktop"), 3);
    }

    #[test]
    fn history_is_bounded_and_keeps_the_newest_evidence() {
        let mut history = OperationHistory::default();
        for sequence in 0..(OPERATION_HISTORY_CAP as u64 + 1) {
            let (key, value) = record(sequence);
            history.insert(key, value);
        }

        assert_eq!(history.len(), OPERATION_HISTORY_CAP);
        assert!(history.get(record(0).0).is_none());
        assert!(history
            .get(record(OPERATION_HISTORY_CAP as u64).0)
            .is_some());
    }

    #[test]
    fn replacing_a_record_does_not_consume_another_history_slot() {
        let mut history = OperationHistory::default();
        let (key, value) = record(1);
        history.insert(key.clone(), value.clone());
        history.insert(key.clone(), value);

        assert_eq!(history.len(), 1);
        assert_eq!(history.order.len(), 1);
    }

    #[test]
    fn oversized_window_sets_are_unavailable_instead_of_partially_matched() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        let window = WindowEvidence {
            instance: WindowInstance {
                generation: key.generation.clone(),
                incarnation: 3,
                xid: 4,
            },
            before: Some(geometry(10)),
            expected: geometry(11),
            request_sequence: Some(5),
            superseded_sequence: None,
            observed: None,
            observed_sequence: None,
            status: ObservationState::Pending,
        };
        value.windows = vec![window; OPERATION_WINDOW_CAP + 1];

        history.insert(key.clone(), value);

        let retained = history.get(key.clone()).expect("retained operation");
        assert_eq!(retained.observation, ObservationState::Unavailable);
        assert!(retained.windows.is_empty());
    }

    #[test]
    fn repeated_sequence_returns_the_record_and_old_sequences_stay_rejected() {
        let mut history = OperationHistory::default();
        let now = Instant::now();
        let (key, value) = record(3);

        assert_eq!(history.admit(&key, now), Admission::New);
        history.insert(key.clone(), value.clone());
        assert_eq!(
            history.admit(&key, now + Duration::from_millis(1)),
            Admission::Duplicate(Box::new(value))
        );
        let old = OperationKey {
            sequence: 2,
            ..key.clone()
        };
        assert_eq!(
            history.admit(&old, now + Duration::from_millis(2)),
            Admission::OldSequence
        );
    }

    #[test]
    fn matched_aggregate_waits_for_every_window_and_ignores_older_events() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        value.windows = vec![window_evidence(10, 20), window_evidence(11, 30)];
        history.insert(key.clone(), value);

        let first = window_evidence(10, 20).instance;
        history.observe(first.clone(), 19, geometry(11));
        assert_eq!(
            history.get(key.clone()).unwrap().observation,
            ObservationState::Pending
        );
        history.observe(first, 20, geometry(11));
        assert_eq!(
            history.get(key.clone()).unwrap().observation,
            ObservationState::Pending
        );

        let second = window_evidence(11, 30).instance;
        history.observe(second, 30, geometry(11));
        assert_eq!(
            history.get(key).unwrap().observation,
            ObservationState::Matched
        );
    }

    #[test]
    fn observation_deadline_is_monotonic_and_times_out_pending_windows() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        value.windows.push(window_evidence(10, 20));
        history.insert(key.clone(), value);
        let deadline = history.next_deadline().expect("pending deadline");
        history.expire(deadline);

        let result = history.get(key).expect("retained operation");
        assert_eq!(result.observation, ObservationState::Timeout);
        assert_eq!(result.windows[0].status, ObservationState::Timeout);
        assert!(history.next_deadline().is_none());
    }

    #[test]
    fn xid_reuse_cannot_match_an_old_window_incarnation() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        value.windows.push(window_evidence(10, 20));
        history.insert(key.clone(), value);

        let replacement = WindowInstance {
            generation: "generation-1".into(),
            incarnation: 99,
            xid: 10,
        };
        history.observe(replacement, 20, geometry(11));

        let result = history.get(key).unwrap();
        assert_eq!(result.observation, ObservationState::Pending);
        assert_eq!(result.windows[0].status, ObservationState::Pending);
    }

    #[test]
    fn a_later_configure_request_does_not_erase_an_earlier_ordered_observation() {
        let (key, mut record) = record(30);
        record.windows.push(window_evidence(11, 10));
        let instance = record.windows[0].instance.clone();
        let mut history = OperationHistory::default();
        history.insert(key.clone(), record);
        history.supersede_at(&instance, 20);

        assert_eq!(
            history.get(key.clone()).unwrap().windows[0].status,
            ObservationState::Pending
        );
        history.observe(instance, 19, geometry(11));
        assert_eq!(
            history.get(key).unwrap().windows[0].status,
            ObservationState::Matched,
            "a server echo ordered before the later request proves the old operation"
        );
    }

    #[test]
    fn geometry_after_a_later_configure_request_is_superseded() {
        let (key, mut record) = record(31);
        record.windows.push(window_evidence(11, 10));
        let instance = record.windows[0].instance.clone();
        let mut history = OperationHistory::default();
        history.insert(key.clone(), record);
        history.supersede_at(&instance, 20);
        history.observe(instance, 20, geometry(11));

        let result = history.get(key).unwrap();
        assert_eq!(result.observation, ObservationState::Superseded);
        assert_eq!(result.windows[0].status, ObservationState::Superseded);
        assert_eq!(result.windows[0].observed_sequence, Some(20));
    }

    #[test]
    fn geometry_mismatch_and_generation_change_cannot_match() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        value.windows.push(window_evidence(10, 20));
        history.insert(key.clone(), value);

        let mut new_generation = window_evidence(10, 20).instance;
        new_generation.generation = "generation-2".into();
        history.observe(new_generation, 20, geometry(11));
        assert_eq!(
            history.get(key.clone()).unwrap().observation,
            ObservationState::Pending
        );

        let old_instance = window_evidence(10, 20).instance;
        history.observe(old_instance, 20, geometry(12));
        let result = history.get(key).unwrap();
        assert_eq!(result.observation, ObservationState::Mismatch);
        assert_eq!(result.windows[0].observed, Some(geometry(12)));
    }

    #[test]
    fn a_later_configure_event_cannot_rewrite_terminal_window_evidence() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        value.windows = vec![window_evidence(10, 20), window_evidence(11, 30)];
        history.insert(key.clone(), value);

        let first = window_evidence(10, 20).instance;
        let mismatched = geometry(12);
        history.observe(first.clone(), 20, mismatched);
        let result = history.get(key.clone()).unwrap();
        assert_eq!(result.windows[0].status, ObservationState::Mismatch);
        assert_eq!(result.windows[0].observed, Some(mismatched));
        assert_eq!(result.observation, ObservationState::Mismatch);
        assert_eq!(result.windows[1].status, ObservationState::Pending);

        // A later repair event is real server state, but not evidence for this
        // operation. It must not rewrite the first terminal observation.
        history.observe(first, 21, geometry(11));
        let result = history.get(key).unwrap();
        assert_eq!(result.windows[0].status, ObservationState::Mismatch);
        assert_eq!(result.windows[0].observed, Some(mismatched));
        assert_eq!(result.windows[0].observed_sequence, Some(20));
        assert_eq!(result.observation, ObservationState::Mismatch);
    }

    #[test]
    fn destruction_and_superseding_are_scoped_to_the_exact_instance() {
        let mut history = OperationHistory::default();
        let (key, mut value) = record(1);
        value.windows = vec![window_evidence(10, 20), window_evidence(11, 20)];
        history.insert(key.clone(), value);
        let first = window_evidence(10, 20).instance;

        history.close_window(first.clone());
        let deadline = history.next_deadline();
        assert_eq!(
            history.get(key.clone()).unwrap().windows[0].status,
            ObservationState::TargetClosed
        );
        assert_eq!(
            history.get(key.clone()).unwrap().windows[1].status,
            ObservationState::Pending
        );
        assert_eq!(history.next_deadline(), deadline);
        history.supersede(&[window_evidence(11, 20).instance]);
        let result = history.get(key).unwrap();
        assert_eq!(result.observation, ObservationState::TargetClosed);
        assert_eq!(result.windows[1].status, ObservationState::Superseded);
        assert!(history.next_deadline().is_none());
    }
}
