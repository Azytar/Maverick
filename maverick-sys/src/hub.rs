//! Bridge between the control-socket server thread and the WM's single X11 event-loop thread.
//!
//! The WM keeps all of its (non-`Send`) state on the main thread. The control
//! server runs on its own thread and must never touch that state directly.
//! [`ControlHub`] is the safe seam between them:
//!
//! * **commands** — clients send `dispatch`/`quit`/`restart`/`reload`; the server
//!   thread pushes a [`ControlCommand`] onto an MPSC queue that the WM drains
//!   once per event-loop iteration and executes there.
//! * **state** — the WM publishes a cheap JSON snapshot after each change; the
//!   server answers `state` by reading the cached string (no cross-thread
//!   access to live WM structures).
//! * **events** — the WM emits event lines (focus/workspace/layout/window);
//!   `subscribe` connections receive them as they happen.
//!
//! Everything here is plain safe `std`: [`std::sync::Arc`], [`std::sync::Mutex`],
//! and [`std::sync::mpsc`]. No `unsafe`, no extra dependencies.
//!
//! # Ownership and thread model
//!
//! [`ControlHub`] is `#[derive(Clone)]` and cloning is **cheap**: it clones an
//! `Arc<Inner>` so all clones share the same command queue, state cache, and
//! subscriber list. One clone is moved into the [`crate::control::ControlServer`]
//! accept thread (and further cloned per connection); the original stays on the
//! WM thread. No additional synchronization is needed beyond the inner
//! `Mutex`es.
//!
//! # Invariants
//!
//! - `drain_commands` never blocks (`try_recv` loop); `publish_state`/`emit` hold
//!   their `Mutex` only long enough to swap/clone.
//! - `emit` never blocks the WM thread (`try_send` only): a slow subscriber's
//!   message is dropped and counted, a dead one is pruned on the next `emit`.
//! - `push_command` never blocks (`try_send` only): a full command queue
//!   returns `false` so the server can reply `error busy` instead of growing
//!   memory without bound.
//!
//! # Back-pressure
//!
//! | Channel      | Capacity            | Producer            | Consumer              | Full policy                    | Blocking? |
//! |--------------|---------------------|---------------------|-----------------------|--------------------------------|-----------|
//! | commands     | `CMD_CAP` (128)     | server conn threads | WM event-loop thread  | `try_send` fails → `false`     | never     |
//! | subscriber   | `SUB_CAP` (64 each) | WM thread (`emit`)  | per-sub conn thread   | drop msg + count, keep sub     | never     |
//! | query reply  | 1 (one-shot)        | WM thread           | requesting conn thread| `send` into empty slot / `Err` | never*    |
//!
//! `*` the query reply is sent exactly once into an empty 1-slot channel, so it
//! never blocks; if the requester already timed out the send just fails.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::os::unix::io::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use crate::operations::{OperationEvidence, OperationKey};

/// Maximum queued control commands (server threads → WM thread).
///
/// Each entry is a tiny enum + short `String` (<64 B action). 128 bounds the
/// queue to a few KiB while absorbing legit bursts (scripts fanning out
/// dispatches). Beyond this the server replies `error busy` instead of
/// growing memory.
pub const CMD_CAP: usize = 128;
/// Per-subscriber event queue (WM thread → each `subscribe` connection).
///
/// Events are coalescible notifications (`focus`/`workspace`); a slow client
/// drops intermediate lines and re-queries `state`. 64 × ~32 B × 16 subs is
/// bounded to tens of KiB.
pub const SUB_CAP: usize = 64;
/// Retained operation cancellation tokens. This matches the operation history
/// cap and bounds shared state even when clients abandon requests.
pub const OPERATION_CONTROL_CAP: usize = 256;
/// Maximum time an admitted operation may wait before the WM claims it.
pub const OPERATION_EXECUTION_TIMEOUT: Duration = Duration::from_secs(2);

const OP_QUEUED: u8 = 0;
const OP_CANCELLED: u8 = 1;
const OP_RUNNING: u8 = 2;
const OP_FINISHED: u8 = 3;
const OP_EXPIRED: u8 = 4;

/// Shared atomic claim state for one operations-v2 request.
#[derive(Debug)]
pub struct OperationPermit {
    state: AtomicU8,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationClaim {
    Claimed,
    Cancelled,
    Expired,
    Duplicate,
}

/// Snapshot of an admitted operation's atomic execution permit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationPermitStatus {
    Queued,
    Running,
    Cancelled,
    Expired,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOperation {
    Cancelled,
    AlreadyCancelled,
    Expired,
    TooLate,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueOperationError {
    QueueFull,
    Capacity,
}

impl OperationPermit {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(OP_QUEUED),
            deadline: Instant::now() + OPERATION_EXECUTION_TIMEOUT,
        }
    }

    /// Return the current state, atomically expiring an unclaimed request once
    /// its monotonic queue deadline has elapsed.
    pub fn permit_state(&self) -> OperationPermitStatus {
        let state = self.state.load(Ordering::Acquire);
        if state == OP_QUEUED && Instant::now() >= self.deadline {
            let _ = self.state.compare_exchange(
                OP_QUEUED,
                OP_EXPIRED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        match self.state.load(Ordering::Acquire) {
            OP_QUEUED => OperationPermitStatus::Queued,
            OP_RUNNING => OperationPermitStatus::Running,
            OP_CANCELLED => OperationPermitStatus::Cancelled,
            OP_EXPIRED => OperationPermitStatus::Expired,
            _ => OperationPermitStatus::Finished,
        }
    }

    /// Linearization point shared with cancellation: exactly one of this CAS
    /// and `cancel` can claim the queued state.
    pub fn claim(&self) -> OperationClaim {
        match self.state.compare_exchange(
            OP_QUEUED,
            OP_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) if Instant::now() >= self.deadline => {
                let _ = self.state.compare_exchange(
                    OP_RUNNING,
                    OP_EXPIRED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                OperationClaim::Expired
            }
            Ok(_) => OperationClaim::Claimed,
            Err(OP_CANCELLED) => OperationClaim::Cancelled,
            Err(OP_EXPIRED) => OperationClaim::Expired,
            Err(_) => OperationClaim::Duplicate,
        }
    }

    pub fn cancel(&self) -> CancelOperation {
        if Instant::now() >= self.deadline {
            return match self.state.compare_exchange(
                OP_QUEUED,
                OP_EXPIRED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) | Err(OP_EXPIRED) => CancelOperation::Expired,
                Err(OP_CANCELLED) => CancelOperation::AlreadyCancelled,
                Err(_) => CancelOperation::TooLate,
            };
        }
        match self.state.compare_exchange(
            OP_QUEUED,
            OP_CANCELLED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => CancelOperation::Cancelled,
            Err(OP_CANCELLED) => CancelOperation::AlreadyCancelled,
            Err(OP_EXPIRED) => CancelOperation::Expired,
            Err(_) => CancelOperation::TooLate,
        }
    }

    pub fn finish(&self) {
        let _ = self.state.compare_exchange(
            OP_RUNNING,
            OP_FINISHED,
            Ordering::Release,
            Ordering::Relaxed,
        );
        let _ = self.state.compare_exchange(
            OP_CANCELLED,
            OP_FINISHED,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }

    fn is_finished(&self) -> bool {
        matches!(self.state.load(Ordering::Acquire), OP_FINISHED | OP_EXPIRED)
    }
}

/// A command requested by an external tool, to be executed by the WM on its
/// own thread. `Dispatch` carries an action name that the WM maps to its
/// internal `Action` vocabulary.
// NOTE: not `Eq`/`PartialEq` — `Query` carries a `SyncSender` reply channel, which
// has no meaningful equality. Callers (and tests) that need to recognise a
// queued command match on it with `matches!` instead.
#[derive(Debug, Clone)]
pub enum ControlCommand {
    /// Ask the WM to quit cleanly.
    Quit,
    /// Ask the WM to restart (re-exec).
    Restart,
    /// Reload configuration (if the WM supports it).
    Reload,
    /// Execute a named action, e.g. `focus-left`, `cycle-layout`, `view 3`.
    Dispatch(String),
    /// Protocol-v2 operation. Unlike `Dispatch`, this carries a correlation id
    /// and a one-shot reply owned by the WM thread, so the socket server cannot
    /// confuse queue acceptance with semantic execution.
    Operation {
        request_id: u64,
        action: String,
        reply: SyncSender<String>,
    },
    /// Protocol-v2 operations-v2 request, carrying generation, lease and sequence.
    OperationV2 {
        key: OperationKey,
        action: String,
        targeted: bool,
        permit: Arc<OperationPermit>,
        reply: SyncSender<String>,
    },
    /// Recover retained historical evidence without querying current X11 state.
    OperationResult {
        key: OperationKey,
        reply: SyncSender<Option<OperationEvidence>>,
    },
    /// Completion from Maverick's single bounded XTEST worker.
    InputResult {
        key: OperationKey,
        evidence: Box<OperationEvidence>,
    },
    /// A structured read-only query ("workspaces", "tree", "focused", …).
    /// The WM answers by sending the result JSON through `reply`; the server
    /// thread blocks on the channel until it arrives (2 s timeout).
    Query {
        topic: String,
        reply: SyncSender<String>,
    },
}

/// Shared hub cloned into both the server thread and the WM thread.
///
/// Cloning is cheap (it clones `Arc`s) and all clones share the same queues
/// and caches.
#[derive(Clone)]
pub struct ControlHub {
    inner: Arc<Inner>,
}

struct Inner {
    /// Keeps a queued lifecycle command behind its socket acknowledgement.
    command_reply: Mutex<()>,
    /// Sender half of the bounded command queue (server thread -> WM thread).
    cmd_tx: SyncSender<ControlCommand>,
    /// Receiver half; guarded so `drain()` can be called from the WM thread.
    cmd_rx: Mutex<Receiver<ControlCommand>>,
    /// Readable end of a self-pipe used to wake the X11 poll loop when a
    /// control command is queued.
    wake_read: Mutex<std::os::unix::net::UnixStream>,
    /// Server-thread write end. Writes are non-blocking; a full pipe already
    /// means the reader has a wakeup pending.
    wake_write: Mutex<std::os::unix::net::UnixStream>,
    /// Latest state snapshot as JSON, published by the WM.
    state: Mutex<String>,
    /// Live `subscribe` sinks. Socket handlers unregister on exit.
    subscribers: Mutex<Vec<Subscriber>>,
    /// Subscriber messages dropped because a queue was full. Control-plane
    /// observability only: incremented on drop (rare), read by tests/tools.
    /// `Relaxed` is enough — an approximate count is fine.
    dropped: AtomicUsize,
    /// Set by the WM thread before it tears the control socket down to restart.
    /// The socket thread stops answering as though it were the instance from
    /// this moment, so a client waiting on the handoff learns that the outgoing
    /// process is finished rather than having to catch the window where its
    /// socket happens to be absent — a window short enough that polling can
    /// miss it, which would leave the client unable to tell "restarted" from
    /// "the old instance never left".
    restarting: AtomicBool,
    operation_permits: Mutex<HashMap<OperationKey, Arc<OperationPermit>>>,
    operation_permit_order: Mutex<VecDeque<OperationKey>>,
}

pub(crate) struct CommandReply<'a> {
    gate: Option<MutexGuard<'a, ()>>,
    hub: &'a ControlHub,
}

/// One `subscribe` sink. `stream` ties it to the socket handler that owns it so
/// the registration is released when that handler exits, not only when the next
/// event happens to notice a disconnected queue.
struct Subscriber {
    sender: SyncSender<String>,
    stream: Option<Arc<()>>,
}

/// Owns a stream-backed subscriber registration for the lifetime of its handler.
pub(crate) struct StreamRegistration<'a> {
    stream: Arc<()>,
    hub: &'a ControlHub,
}

impl Drop for StreamRegistration<'_> {
    fn drop(&mut self) {
        if let Ok(mut subscribers) = self.hub.inner.subscribers.lock() {
            subscribers.retain(|subscriber| {
                subscriber
                    .stream
                    .as_ref()
                    .is_none_or(|stream| !Arc::ptr_eq(stream, &self.stream))
            });
        }
    }
}

impl Drop for CommandReply<'_> {
    fn drop(&mut self) {
        drop(self.gate.take());
        self.hub.notify_commands();
    }
}

impl ControlHub {
    /// Declare that this process is about to stop being the instance behind its
    /// control socket. Must be called before the socket is torn down; after it
    /// returns true, every read-side command answers `error restarting` until
    /// this process exits.
    pub fn begin_restart(&self) {
        self.inner.restarting.store(true, Ordering::SeqCst);
    }

    /// Whether [`Self::begin_restart`] has been called.
    pub fn is_restarting(&self) -> bool {
        self.inner.restarting.load(Ordering::SeqCst)
    }
}

impl ControlHub {
    /// Create a fresh hub with empty state and no subscribers.
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = sync_channel(CMD_CAP);
        let (wake_read, wake_write) =
            std::os::unix::net::UnixStream::pair().expect("UnixStream pair for control wakeup");
        wake_read
            .set_nonblocking(true)
            .expect("nonblocking control wake reader");
        wake_write
            .set_nonblocking(true)
            .expect("nonblocking control wake writer");
        ControlHub {
            inner: Arc::new(Inner {
                command_reply: Mutex::new(()),
                cmd_tx,
                cmd_rx: Mutex::new(cmd_rx),
                wake_read: Mutex::new(wake_read),
                wake_write: Mutex::new(wake_write),
                state: Mutex::new(String::from("{}")),
                subscribers: Mutex::new(Vec::new()),
                dropped: AtomicUsize::new(0),
                restarting: AtomicBool::new(false),
                operation_permits: Mutex::new(HashMap::new()),
                operation_permit_order: Mutex::new(VecDeque::new()),
            }),
        }
    }

    /// Queue a command for the WM to execute. Called from the server thread.
    /// Never blocks. Returns `false` when the queue is full or the WM thread
    /// has gone away (receiver dropped); the caller must reply `error busy`
    /// instead of `ok` so the loss is visible.
    pub fn push_command(&self, cmd: ControlCommand) -> bool {
        if self.inner.cmd_tx.try_send(cmd).is_err() {
            return false;
        }
        self.notify_commands();
        true
    }

    /// Register and queue a correlated operation. The permit is shared with
    /// `cancel_operation`, so cancellation and WM claim race on one atomic
    /// transition. Registry size is bounded; terminal permits are pruned FIFO.
    pub fn queue_operation_v2(
        &self,
        key: OperationKey,
        action: String,
        reply: SyncSender<String>,
    ) -> Result<(), QueueOperationError> {
        self.queue_operation_v2_with_mode(key, action, false, reply)
    }

    /// Queue a window-targeted correlated operation admitted by an explicit
    /// targeted-operation protocol capability.
    pub fn queue_targeted_operation_v2(
        &self,
        key: OperationKey,
        action: String,
        reply: SyncSender<String>,
    ) -> Result<(), QueueOperationError> {
        self.queue_operation_v2_with_mode(key, action, true, reply)
    }

    fn queue_operation_v2_with_mode(
        &self,
        key: OperationKey,
        action: String,
        targeted: bool,
        reply: SyncSender<String>,
    ) -> Result<(), QueueOperationError> {
        let Ok(mut permits) = self.inner.operation_permits.lock() else {
            return Err(QueueOperationError::Capacity);
        };
        let mut order = self
            .inner
            .operation_permit_order
            .lock()
            .map_err(|_| QueueOperationError::Capacity)?;
        let (permit, inserted) = if let Some(permit) = permits.get(&key) {
            (permit.clone(), false)
        } else {
            while permits.len() >= OPERATION_CONTROL_CAP {
                let removable = order
                    .iter()
                    .position(|old| permits.get(old).is_some_and(|permit| permit.is_finished()));
                let Some(index) = removable else {
                    return Err(QueueOperationError::Capacity);
                };
                if let Some(old) = order.remove(index) {
                    permits.remove(&old);
                }
            }
            let permit = Arc::new(OperationPermit::new());
            permits.insert(key.clone(), permit.clone());
            order.push_back(key.clone());
            (permit, true)
        };
        let command = ControlCommand::OperationV2 {
            key: key.clone(),
            action,
            targeted,
            permit,
            reply,
        };
        if self.inner.cmd_tx.try_send(command).is_err() {
            if inserted {
                permits.remove(&key);
                order.retain(|queued| queued != &key);
            }
            return Err(QueueOperationError::QueueFull);
        }
        drop(order);
        drop(permits);
        self.notify_commands();
        Ok(())
    }

    /// Atomically cancel an operation only while the WM has not claimed it.
    pub fn cancel_operation_v2(&self, key: &OperationKey) -> CancelOperation {
        let Ok(permits) = self.inner.operation_permits.lock() else {
            return CancelOperation::Unknown;
        };
        permits
            .get(key)
            .map_or(CancelOperation::Unknown, |permit| permit.cancel())
    }

    /// Read progress without queuing a result request behind the WM. Terminal
    /// geometry evidence still comes from the WM-owned operation history.
    pub fn operation_status_v2(&self, key: &OperationKey) -> Option<OperationPermitStatus> {
        let permits = self.inner.operation_permits.lock().ok()?;
        permits.get(key).map(|permit| permit.permit_state())
    }

    /// Hold delivery until the handler has written the receipt. The gate owns
    /// no mutable data, so recovering a poisoned lock preserves its contract.
    pub(crate) fn begin_command_reply(&self) -> CommandReply<'_> {
        let gate = self
            .inner
            .command_reply
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        CommandReply {
            gate: Some(gate),
            hub: self,
        }
    }

    fn notify_commands(&self) {
        // A byte is only a readiness edge; a full nonblocking pipe is already
        // readable and needs no additional notification.
        if let Ok(mut wake) = self.inner.wake_write.lock() {
            let _ = wake.write(&[1u8]);
        }
    }

    /// Raw descriptor included in the WM's `poll(2)` set.
    pub fn wake_fd(&self) -> RawFd {
        if let Ok(wake) = self.inner.wake_read.lock() {
            wake.as_raw_fd()
        } else {
            -1
        }
    }

    // The self-pipe carries no payload: drain it completely so `poll(2)` does
    // not keep reporting readability from a stale wakeup.
    fn drain_wake(&self) {
        let mut buf = [0u8; 64];
        if let Ok(mut wake) = self.inner.wake_read.lock() {
            while let Ok(n) = wake.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
        }
    }

    /// Read the latest published state snapshot (JSON). Called from the server
    /// thread to answer `state`.
    pub fn snapshot(&self) -> String {
        self.inner
            .state
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| String::from("{}"))
    }

    /// Register a new subscriber without any capacity check. The server thread
    /// forwards every line the receiver gets to the connected client until the
    /// client disconnects (at which point the sender fails and gets pruned).
    /// Each subscriber gets a bounded (`SUB_CAP`) queue so a slow client can
    /// never grow memory without bound — see `emit`.
    ///
    /// Uncapped: callers that must respect a subscriber budget have to use
    /// [`ControlHub::try_subscribe`], which decides and registers atomically.
    pub fn subscribe(&self) -> Receiver<String> {
        let (tx, rx) = sync_channel(SUB_CAP);
        if let Ok(mut subs) = self.inner.subscribers.lock() {
            subs.push(Subscriber {
                sender: tx,
                stream: None,
            });
        }
        rx
    }

    /// Register a new subscriber only while fewer than `max` sinks are
    /// registered, returning the receiving end (see [`ControlHub::subscribe`]).
    ///
    /// Returns `None` when the cap is already reached so the caller can reject
    /// the client instead of parking it on a stream nobody feeds. Registering
    /// through this method can never push `subscriber_count()` past `max`:
    /// the budget check and the registration share one critical section, so
    /// concurrent callers cannot each pass a stale check and overshoot the cap.
    /// A poisoned list counts as full — it never admits an unbounded number of
    /// sinks.
    pub fn try_subscribe(&self, max: usize) -> Option<Receiver<String>> {
        self.try_register_subscriber(max, None)
    }

    /// Like [`Self::try_subscribe`], but the returned registration unregisters
    /// the sink when dropped. A socket handler holds it for the whole stream so
    /// an idle disconnect does not leave a stale subscriber behind.
    pub(crate) fn try_subscribe_stream(
        &self,
        max: usize,
    ) -> Option<(Receiver<String>, StreamRegistration<'_>)> {
        let stream = Arc::new(());
        let receiver = self.try_register_subscriber(max, Some(Arc::clone(&stream)))?;
        Some((receiver, StreamRegistration { stream, hub: self }))
    }

    fn try_register_subscriber(
        &self,
        max: usize,
        stream: Option<Arc<()>>,
    ) -> Option<Receiver<String>> {
        let mut subs = self.inner.subscribers.lock().ok()?;
        if subs.len() >= max {
            return None;
        }
        let (sender, receiver) = sync_channel(SUB_CAP);
        subs.push(Subscriber { sender, stream });
        Some(receiver)
    }

    /// Drain all pending commands. Called once per event-loop iteration on the
    /// WM thread. Never blocks.
    ///
    /// The self-pipe is drained *first* and the queue second, because the two
    /// are one wakeup split in half: `push_command` enqueues the command and
    /// then writes the byte, so the pipe's readability and the queue describe
    /// the same arrivals and have to be taken together. Taking the queue first
    /// leaves a window between the two steps in which a command that is already
    /// enqueued has its byte discarded along with the stale ones — the WM then
    /// finds an empty pipe, blocks in `poll(2)`, and leaves the command sitting
    /// on the queue until an unrelated X event happens to wake it. `quit` then
    /// times out and `dispatch` silently does nothing.
    ///
    /// This order cannot lose one. `push_command` writes the byte *after* the
    /// command, so a byte still pending when the queue is taken necessarily
    /// belongs to a command this call has just returned, and the next call
    /// discards it: one spurious wakeup, never a missing one.
    pub fn drain_commands(&self) -> Vec<ControlCommand> {
        self.drain_wake();
        let mut out = Vec::new();
        let _reply = match self.inner.command_reply.try_lock() {
            Ok(gate) => gate,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            // The handler re-arms the pipe after releasing the gate. The WM
            // can keep serving X11 without waiting for socket I/O.
            Err(TryLockError::WouldBlock) => return out,
        };
        if let Ok(rx) = self.inner.cmd_rx.lock() {
            while let Ok(cmd) = rx.try_recv() {
                out.push(cmd);
            }
        }
        out
    }

    /// Publish a new state snapshot (JSON). Called by the WM after a change.
    pub fn publish_state(&self, json: impl Into<String>) {
        if let Ok(mut s) = self.inner.state.lock() {
            *s = json.into();
        }
    }

    /// Emit an event line to every live subscriber, pruning dead ones.
    /// The `line` should be a single JSON object without a trailing newline;
    /// the server adds the newline framing.
    ///
    /// Never blocks the WM thread: `try_send` only. A `Full` queue means a
    /// slow subscriber — its message is dropped and counted (`dropped_events`),
    /// the subscriber is kept (it can re-query `state`). A `Disconnected`
    /// queue is pruned.
    pub fn emit(&self, line: impl Into<String>) {
        let line = line.into();
        if let Ok(mut s) = self.inner.subscribers.lock() {
            s.retain(
                |subscriber| match subscriber.sender.try_send(line.clone()) {
                    Ok(()) => true,
                    Err(TrySendError::Full(_)) => {
                        self.inner.dropped.fetch_add(1, Ordering::Relaxed);
                        true
                    }
                    Err(TrySendError::Disconnected(_)) => false,
                },
            );
        }
    }

    /// Number of currently registered subscribers (for tests/introspection).
    pub fn subscriber_count(&self) -> usize {
        self.inner.subscribers.lock().map(|s| s.len()).unwrap_or(0)
    }

    /// Messages dropped because a subscriber queue was full.
    /// Control-plane observability only; `Relaxed` count, may lag slightly.
    pub fn dropped_events(&self) -> usize {
        self.inner.dropped.load(Ordering::Relaxed)
    }
}

impl Default for ControlHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pending_receipt_defers_delivery_without_blocking_the_wm() {
        use super::*;
        use std::time::Duration;

        let hub = ControlHub::new();
        let receipt = hub.begin_command_reply();
        assert!(hub.push_command(ControlCommand::Restart));
        let consumer = hub.clone();
        let (sent, received) = sync_channel(1);
        let worker = std::thread::spawn(move || sent.send(consumer.drain_commands()).unwrap());
        let deferred = received.recv_timeout(Duration::from_millis(500));
        drop(receipt);
        worker.join().unwrap();
        assert!(
            deferred.unwrap().is_empty(),
            "WM must not wait on socket I/O"
        );
        assert!(crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_secs(1))
        ));
        assert!(matches!(
            hub.drain_commands().as_slice(),
            [ControlCommand::Restart]
        ));
    }

    use super::*;

    #[test]
    fn commands_round_trip() {
        let hub = ControlHub::new();
        assert!(hub.push_command(ControlCommand::Quit));
        assert!(hub.push_command(ControlCommand::Dispatch("focus-left".into())));
        let cmds = hub.drain_commands();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], ControlCommand::Quit));
        assert!(
            matches!(&cmds[1], ControlCommand::Dispatch(a) if a == "focus-left"),
            "second command must be the queued dispatch, got {:?}",
            cmds[1]
        );
        assert!(hub.drain_commands().is_empty());
    }

    #[test]
    fn state_snapshot_publishes() {
        let hub = ControlHub::new();
        assert_eq!(hub.snapshot(), "{}");
        hub.publish_state("{\"focus\":42}");
        assert_eq!(hub.snapshot(), "{\"focus\":42}");
    }

    #[test]
    fn events_reach_subscribers_and_prune() {
        let hub = ControlHub::new();
        let rx = hub.subscribe();
        assert_eq!(hub.subscriber_count(), 1);
        hub.emit("{\"event\":\"focus\"}");
        assert_eq!(rx.recv().unwrap(), "{\"event\":\"focus\"}");
        drop(rx);
        hub.emit("{\"event\":\"workspace\"}");
        assert_eq!(hub.subscriber_count(), 0);
    }

    #[test]
    fn hub_clones_share_state() {
        let a = ControlHub::new();
        let b = a.clone();
        a.push_command(ControlCommand::Reload);
        let cmds = b.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], ControlCommand::Reload));
    }

    #[test]
    fn command_wakes_the_x11_poll_loop() {
        let hub = ControlHub::new();
        assert!(hub.push_command(ControlCommand::Reload));
        assert!(crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(std::time::Duration::from_millis(100))
        ));
        let cmds = hub.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], ControlCommand::Reload));
        assert!(!crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(std::time::Duration::from_millis(1))
        ));
    }

    #[test]
    fn command_queue_is_bounded_and_never_blocks() {
        let hub = ControlHub::new();
        for i in 0..CMD_CAP {
            assert!(
                hub.push_command(ControlCommand::Dispatch(format!("a{i}"))),
                "push {i} must succeed while filling"
            );
        }
        assert!(
            !hub.push_command(ControlCommand::Dispatch("overflow".into())),
            "queue must reject beyond CMD_CAP"
        );
        let cmds = hub.drain_commands();
        assert_eq!(cmds.len(), CMD_CAP);
        assert!(hub.push_command(ControlCommand::Quit));
        let cmds = hub.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], ControlCommand::Quit));
    }

    #[test]
    fn operation_cancel_and_wm_claim_have_one_atomic_winner() {
        use std::sync::Barrier;

        for _ in 0..64 {
            let permit = Arc::new(OperationPermit::new());
            let barrier = Arc::new(Barrier::new(3));
            let claim_permit = permit.clone();
            let claim_barrier = barrier.clone();
            let claim = std::thread::spawn(move || {
                claim_barrier.wait();
                claim_permit.claim()
            });
            let cancel_permit = permit.clone();
            let cancel_barrier = barrier.clone();
            let cancel = std::thread::spawn(move || {
                cancel_barrier.wait();
                cancel_permit.cancel()
            });
            barrier.wait();
            match (claim.join().unwrap(), cancel.join().unwrap()) {
                (OperationClaim::Claimed, CancelOperation::TooLate) => permit.finish(),
                (OperationClaim::Cancelled, CancelOperation::Cancelled) => {
                    assert_eq!(permit.claim(), OperationClaim::Cancelled);
                    permit.finish();
                }
                (OperationClaim::Expired, CancelOperation::Expired) => permit.finish(),
                result => panic!("claim/cancel race had an invalid outcome: {result:?}"),
            }
            assert_eq!(permit.cancel(), CancelOperation::TooLate);
        }
    }

    #[test]
    fn queued_operation_cancellation_tokens_are_bounded() {
        let hub = ControlHub::new();
        for sequence in 1..=OPERATION_CONTROL_CAP as u64 {
            let (reply, _receiver) = sync_channel(1);
            let key = OperationKey {
                generation: "generation-1".into(),
                lease: 44,
                sequence,
            };
            hub.queue_operation_v2(key, "grow_col 1".into(), reply)
                .expect("operation fits the bounded token map");
            assert!(matches!(
                hub.drain_commands().as_slice(),
                [ControlCommand::OperationV2 { .. }]
            ));
        }
        let (reply, _receiver) = sync_channel(1);
        let overflow = OperationKey {
            generation: "generation-1".into(),
            lease: 44,
            sequence: OPERATION_CONTROL_CAP as u64 + 1,
        };
        assert_eq!(
            hub.queue_operation_v2(overflow, "grow_col 1".into(), reply),
            Err(QueueOperationError::Capacity)
        );
    }

    #[test]
    fn an_unclaimed_operation_expires_at_its_monotonic_deadline() {
        let cancel_permit = OperationPermit::new();
        let claim_permit = OperationPermit::new();
        std::thread::sleep(OPERATION_EXECUTION_TIMEOUT + Duration::from_millis(10));
        assert_eq!(cancel_permit.cancel(), CancelOperation::Expired);
        assert_eq!(claim_permit.claim(), OperationClaim::Expired);
        assert!(cancel_permit.is_finished());
        assert!(claim_permit.is_finished());
    }

    #[test]
    fn slow_subscriber_drops_but_stays_connected() {
        let hub = ControlHub::new();
        let rx = hub.subscribe();
        // Never read: fill the per-subscriber queue, then overflow it.
        for _ in 0..(SUB_CAP + 10) {
            hub.emit("{\"event\":\"focus\"}");
        }
        assert_eq!(hub.subscriber_count(), 1, "slow subscriber is kept");
        assert_eq!(
            hub.dropped_events(),
            10,
            "only the overflow beyond SUB_CAP is counted"
        );
        // The queue holds the first SUB_CAP lines; drain them to prove order.
        for _ in 0..SUB_CAP {
            assert_eq!(rx.try_recv().unwrap(), "{\"event\":\"focus\"}");
        }
        hub.emit("{\"event\":\"focus\"}");
        assert_eq!(hub.dropped_events(), 10);
        assert_eq!(rx.try_recv().unwrap(), "{\"event\":\"focus\"}");
        drop(rx);
        hub.emit("{\"event\":\"workspace\"}");
        assert_eq!(hub.subscriber_count(), 0, "dead subscriber is pruned");
    }
}
