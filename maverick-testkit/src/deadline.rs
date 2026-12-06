//! Monotonic time budgets for waits that must always end.

use std::fmt;
use std::time::{Duration, Instant};

/// How often [`Deadline::poll`] retries a probe that has no notification source.
///
/// Ten milliseconds is small relative to every budget this suite uses and keeps
/// a bounded wait cheap. Callers that can wait on a file descriptor (the X11
/// connection, a child's `pidfd`) do so instead of polling.
const RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// A monotonic budget measured from construction.
#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    start: Instant,
    budget: Duration,
}

impl Deadline {
    /// Start a budget of `budget`.
    pub fn new(budget: Duration) -> Self {
        Self {
            start: Instant::now(),
            budget,
        }
    }

    /// The total budget.
    pub fn budget(self) -> Duration {
        self.budget
    }

    /// Time already spent.
    pub fn elapsed(self) -> Duration {
        self.start.elapsed()
    }

    /// Time left, saturating at zero.
    pub fn remaining(self) -> Duration {
        self.budget.saturating_sub(self.elapsed())
    }

    /// Whether the budget is exhausted.
    pub fn expired(self) -> bool {
        self.remaining().is_zero()
    }

    /// A timeout diagnostic naming `operation`.
    pub fn timeout(self, operation: impl Into<String>) -> Timeout {
        Timeout {
            operation: operation.into(),
            budget: self.budget,
            elapsed: self.elapsed(),
        }
    }

    /// Fail with a timeout unless there is budget left.
    pub fn check(self, operation: &str) -> Result<(), Timeout> {
        if self.expired() {
            Err(self.timeout(operation))
        } else {
            Ok(())
        }
    }

    /// Run `probe` until it answers `Some`, fails, or the budget is exhausted.
    ///
    /// The probe must be cheap and side-effect free apart from observing the
    /// system under test. Bounded polling is used only because the probe has no
    /// notification source; every iteration checks the deadline first.
    pub fn poll<T, E>(
        self,
        operation: &str,
        probe: impl FnMut() -> Result<Option<T>, E>,
    ) -> Result<T, WaitError<E>> {
        self.poll_with(RETRY_INTERVAL, operation, probe)
    }

    /// [`poll`](Self::poll) with an explicit retry interval.
    ///
    /// Latency measurements need a much finer interval than ordinary readiness
    /// waits: a 10 ms retry would be reported as 10 ms of latency. The interval
    /// is the measurement's resolution, so callers must state it with results.
    pub fn poll_with<T, E>(
        self,
        interval: Duration,
        operation: &str,
        mut probe: impl FnMut() -> Result<Option<T>, E>,
    ) -> Result<T, WaitError<E>> {
        loop {
            match probe() {
                Ok(Some(value)) => return Ok(value),
                Ok(None) => {}
                Err(error) => return Err(WaitError::Probe(error)),
            }
            let remaining = self.remaining();
            if remaining.is_zero() {
                return Err(WaitError::Timeout(self.timeout(operation)));
            }
            std::thread::sleep(remaining.min(interval));
        }
    }
}

/// An exhausted [`Deadline`], with the operation that did not finish.
#[derive(Debug)]
pub struct Timeout {
    operation: String,
    budget: Duration,
    elapsed: Duration,
}

impl Timeout {
    /// The operation that timed out.
    pub fn operation(&self) -> &str {
        &self.operation
    }

    /// The configured budget.
    pub fn budget(&self) -> Duration {
        self.budget
    }

    /// Time spent before giving up.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
}

impl fmt::Display for Timeout {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "timed out after {:?} (budget {:?}) waiting for {}",
            self.elapsed, self.budget, self.operation
        )
    }
}

impl std::error::Error for Timeout {}

/// Why a bounded wait stopped without a value.
#[derive(Debug)]
pub enum WaitError<E> {
    /// The deadline expired.
    Timeout(Timeout),
    /// The probe itself failed; this is a product or environment error, not a
    /// timeout, and must stay distinguishable.
    Probe(E),
}

impl<E: fmt::Display> fmt::Display for WaitError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(timeout) => timeout.fmt(formatter),
            Self::Probe(error) => write!(formatter, "probe failed: {error}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for WaitError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Timeout(timeout) => Some(timeout),
            Self::Probe(error) => Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Deadline, WaitError};
    use std::time::Duration;

    #[test]
    fn an_exhausted_budget_reports_the_operation() {
        let deadline = Deadline::new(Duration::ZERO);
        let error = deadline
            .poll("never ready", || Ok::<Option<u8>, ()>(None))
            .unwrap_err();
        match error {
            WaitError::Timeout(timeout) => assert_eq!(timeout.operation(), "never ready"),
            WaitError::Probe(()) => panic!("an exhausted budget was reported as a probe error"),
        }
    }

    #[test]
    fn a_probe_value_wins_before_the_budget_expires() {
        let deadline = Deadline::new(Duration::from_secs(1));
        let value = deadline.poll("immediate", || Ok::<_, ()>(Some(7))).unwrap();
        assert_eq!(value, 7);
    }

    #[test]
    fn a_probe_error_is_not_reported_as_a_timeout() {
        let deadline = Deadline::new(Duration::from_secs(1));
        let error = deadline
            .poll("failing", || Err::<Option<()>, _>("connection refused"))
            .unwrap_err();
        match error {
            WaitError::Probe(message) => assert_eq!(message, "connection refused"),
            WaitError::Timeout(timeout) => panic!("probe failure became {timeout}"),
        }
    }
}
