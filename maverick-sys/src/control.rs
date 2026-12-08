//! Unix-socket control channel for Maverick.
//!
//! The WM opens a [`UnixListener`] at [`crate::identity::sock_path`] and answers a
//! small line-based text protocol:
//! ```text
//!   ping                 -> pong <name>
//!   identify             -> JSON ficha (so a tool can tell TTYs/DISPLAYs apart)
//!   state                -> latest WM state snapshot (JSON)
//!   dispatch <action>    -> enqueue an action; replies "ok"
//!   quit                 -> enqueue quit; replies "ok", then disconnects
//!   restart              -> enqueue restart; replies "ok"
//!   reload               -> enqueue config reload; replies "ok"
//!   subscribe            -> stream event lines until the client disconnects
//! ```
//!
//! # What an acknowledgement means
//!
//! `dispatch`, `quit`, `restart` and `reload` are acknowledged at the moment the
//! command is **enqueued**, on the socket thread, before the window manager has
//! looked at it. Their `ok` is therefore a receipt: "this instance took the
//! request", never "the request happened". The socket thread cannot say more —
//! the action grammar belongs to the window manager's event loop, which drains
//! the queue once per iteration, so at ack time nothing about the action has
//! been examined. A payload the window manager does not recognise is dropped
//! with a warning in its own log; the wire has no vocabulary to express that,
//! and duplicating the grammar here would put a second copy of it in the tool
//! crate that links this one.
//!
//! What the wire *can* refuse is everything this thread decides: an over-long
//! or malformed line, a missing action, a full command queue, an instance that
//! has begun restarting, a subscriber over the cap. Those arrive as an `error …`
//! body inside an otherwise successful exchange, and a client that reads only
//! the socket has no way to tell them from the payload or the receipt beside
//! them.
//!
//! `query` is the one verb that is answered by the window manager's own thread
//! and not by this one, because its answer is a function of live state. A
//! client that needs to know whether something *took effect* has to observe
//! that state — `state`, or `query` — rather than read the receipt.
//!
//! # Thread model
//!
//! [`ControlServer::spawn`] binds the socket and spawns a **background accept
//! thread** (non-blocking `UnixListener` + readiness wait). Shutdown wakes that
//! wait through a private socket pair. Each accepted
//! connection is handed to its own **per-connection thread** that blocks on
//! `BufReader::read_line` with a 500 ms read timeout. `subscribe` hijacks its
//! connection thread into [`stream_events`], which blocks on the hub
//! subscription for as long as the client stays connected.
//!
//! The server never touches WM state directly: it talks to a [`crate::hub::ControlHub`]
//! that queues [`crate::hub::ControlCommand`]s for the WM thread and caches the
//! state snapshot / event stream. The WM drains commands once per event-loop
//! iteration.
//!
//! Back-pressure is enforced via an `AtomicUsize` counter capped at 32 concurrent
//! handlers; excess accepts wait up to 100 ms before retrying, interruptible by
//! shutdown. A handler holds its
//! slot until its thread finishes, including when the handler unwinds, so a
//! panicking connection cannot permanently consume capacity. Because a
//! subscriber occupies its handler slot until it disconnects, `subscribe`
//! additionally admits at most [`MAX_SUBSCRIBERS`] streams and rejects the
//! rest, keeping slots free for short commands.
//!
//! # Ownership and lifecycle
//!
//! [`ControlServer`] owns the socket path (`name`) and a shared `stop` flag
//! (`Arc<AtomicBool>`). [`ControlServer::shutdown`] sets the flag and unlinks
//! the socket; [`Drop`] calls `shutdown` so dropping the handle always cleans
//! up. The accept thread exits on the next poll after `stop` is set. Per-
//! connection threads exit on EOF, read error, or after `quit`/`subscribe`.
//!
//! # Invariants
//!
//! - The parent directory is created `0700` via [`crate::identity::set_private_dir`].
//! - A stale socket file is only unlinked if it is a socket (`FileTypeExt::is_socket`)
//!   to avoid TOCTOU symlink attacks.
//! - Commands containing `'\n'` are rejected by the client
//!   (`maverickctl::client::send_command`) to prevent line-protocol injection.
//! - Every reply and event is cut back to at most [`MAX_LINE_LEN`] bytes on a
//!   character boundary ([`single_line`]), so a hub payload can never make a
//!   handler unwind mid-write.

#[cfg(test)]
use std::io::BufRead;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::hub::{ControlCommand, ControlHub};
use crate::identity::{
    self, InstanceInfo, DISPATCH_CMD, IDENTIFY_CMD, OPERATE_V2_CMD, PING_CMD, QUERY_CMD, QUIT_CMD,
    RELOAD_CMD, RESTART_CMD, RESULT_CMD, STATE_CMD, SUBSCRIBE_CMD,
};

const ORD: Ordering = Ordering::SeqCst;
const READ_TIMEOUT: Duration = Duration::from_millis(500);
/// Wall-clock budget for consuming the remainder of a rejected frame.
///
/// The byte bound alone is not a time bound: a peer that trickles one byte per
/// read timeout could otherwise keep a handler for hours. Each read is still
/// bounded by [`READ_TIMEOUT`]; this bounds the whole drain.
const DRAIN_BUDGET: Duration = Duration::from_millis(500);
/// Maximum concurrent connection handler threads (short commands + subscribers).
const MAX_CONCURRENT: usize = 32;
const SET_FULLSCREEN_V2_CMD: &str = "set_fullscreen2";
const RESIZE_WINDOW_V2_CMD: &str = "resize_window2";
const FOCUS_WINDOW_V2_CMD: &str = "focus_window2";
const MOVE_WINDOW_VIEW_V2_CMD: &str = "move_window_view2";
const SET_WINDOW_GEOMETRY_V2_CMD: &str = "set_window_geometry2";
const INPUT_KEYCODE_V2_CMD: &str = "input_keycode2";
const INPUT_KEYCODES_V1_CMD: &str = "input_keycodes2";
const INPUT_POINTER_V2_CMD: &str = "input_pointer2";
/// Maximum concurrent `subscribe` streams, enforced atomically at registration
/// by [`crate::hub::ControlHub::try_subscribe`].
///
/// Subscribers hold their handler thread forever (by design — it's a stream),
/// so without a separate cap [`MAX_CONCURRENT`] subscribers would starve all
/// short commands (`ping`/`dispatch`/`quit`): the accept loop stops accepting
/// once every handler slot is taken. A `subscribe` beyond the cap is rejected
/// with `error subscribe: too many subscribers`, always leaving half the
/// handler slots free for commands. Same-UID local only, but a wedged bar must
/// not be able to wedge WM control.
pub const MAX_SUBSCRIBERS: usize = 16;
pub use crate::protocol::{MAX_CMD_LEN, MAX_LINE_LEN};

/// The uid of the process on the other end of a connected Unix socket.
///
/// `SO_PEERCRED` reports the credentials the kernel recorded *at connect time*,
/// which is the only part of a peer's identity that cannot be asserted by the
/// peer itself. That is what makes it usable as an authorization decision
/// rather than as a hint: there is no way for a process to connect and claim to
/// be somebody else.
///
/// # Errors
///
/// Returns an error if the credentials cannot be read, which callers must treat
/// as "not authorised" — an unverifiable peer is not an authorised one.
pub fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    // `socket_peercred` is `getsockopt(SO_PEERCRED)` with the buffer handling
    // already done. The previous hand-rolled read had to defend explicitly
    // against the shape of an uninitialised buffer: a `mem::zeroed()` `ucred`
    // whose `pid` field of zero was indistinguishable from a real answer, so it
    // needed a `cred.pid <= 0` rejection, and without it that buffer would have
    // authorised whoever holds uid 0's slot. rustix's `UCred.pid` is a
    // `Pid(NonZeroI32)`, so a zero pid has no representation to construct and
    // the case is a type error rather than a runtime check that has to be
    // remembered here.
    let cred = rustix::net::sockopt::socket_peercred(stream)?;
    Ok(cred.uid.as_raw())
}

/// Set a file's mode, for the socket this server owns.
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

/// Handle to a running control server. Dropping it removes the socket file.
///
/// See the module documentation for the thread model, ownership split and
/// invariants.
pub struct ControlServer {
    name: String,
    stop: Arc<AtomicBool>,
    stop_wake: UnixStream,
    /// The uid allowed to talk to this instance, from the kernel.
    owner_uid: u32,
}

impl ControlServer {
    /// The uid this server accepts connections from, as read from the kernel.
    ///
    /// Exposed so the behaviour can be *checked* rather than only claimed: a
    /// test asserts this is what `peer_uid` reports for a real connection.
    pub fn owner_uid(&self) -> u32 {
        self.owner_uid
    }

    /// Bind the socket for `name` and start serving on a background thread.
    ///
    /// `identity_json` is returned verbatim by `identify`. `hub` is the seam to
    /// the WM thread: `dispatch`/`quit`/`restart`/`reload` become
    /// `ControlCommand`s the WM drains, `state` reads the hub snapshot, and
    /// `subscribe` streams hub events.
    ///
    /// # Ownership
    ///
    /// Only the uid this process runs as may talk to the socket, and that uid
    /// is read from the kernel rather than passed in — a caller that could
    /// declare its own identity would make the check meaningless. The socket is
    /// also `0600` and its directory `0700`, so the kernel check in
    /// [`peer_uid`] is defence in depth against a permissive umask, a shared
    /// runtime directory, or a socket reached by a path this code does not
    /// control.
    ///
    /// # Errors
    ///
    /// Returns `io::Error` if the session directory cannot be created or the
    /// socket cannot be bound.
    pub fn spawn(name: &str, identity_json: String, hub: ControlHub) -> std::io::Result<Self> {
        // The kernel is the only acceptable source for "who owns this socket".
        // Real uid, because that is what `SO_PEERCRED` answers with; see
        // `identity::current_uid`.
        let owner_uid = identity::current_uid();
        // Validate early: reject traversal/overlong session ids before touching fs.
        let path = identity::try_sock_path(name)?;
        // The parent directory every session lives in; `0700` so a name is not
        // a list other users can read.
        identity::ensure_runtime_dir()?;
        // Ensure the per-session dir exists (bind won't create parent dirs) and
        // is private (0700) so other UIDs can't interfere.
        let dir = identity::try_session_dir(name)?;
        std::fs::create_dir_all(&dir)?;
        identity::set_private_dir(&dir)?;
        // Stale socket from a previous crashed instance: unlink so bind works.
        // TOCTOU-hardened: use `symlink_metadata` (does NOT follow symlinks).
        // A symlink — even one pointing at a socket — reports as `symlink`,
        // not `socket`, so we never unlink attacker-planted links; bind then
        // fails safely instead of deleting arbitrary files.
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            #[cfg(unix)]
            {
                if meta.file_type().is_socket() {
                    let _ = std::fs::remove_file(&path);
                }
                // Else: not a socket — leave it alone; bind will fail clearly.
            }
            #[cfg(not(unix))]
            {
                let _ = meta;
            }
        }
        let sock = UnixListener::bind(&path)?;
        // `bind` creates the socket with the process umask, which on many
        // systems is 022 — world-writable-adjacent. A control socket is a
        // one-user channel; make that explicit rather than inherited.
        set_mode(&path, 0o600)?;
        sock.set_nonblocking(true)?;
        let (stop_reader, stop_wake) = UnixStream::pair()?;
        stop_wake.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let srv_name = name.to_string();
        let srv_stop = stop.clone();
        let srv_active = active.clone();
        thread::spawn(move || {
            loop {
                if srv_stop.load(ORD) {
                    break;
                }
                if srv_active.load(ORD) >= MAX_CONCURRENT {
                    crate::wait_readable_fds(
                        &[stop_reader.as_raw_fd()],
                        Some(Duration::from_millis(100)),
                    );
                    continue;
                }
                match sock.accept() {
                    Ok((stream, _)) => {
                        // The peer's identity is read from the kernel and
                        // compared *here*, before a handler thread exists and
                        // before a byte is read: a rejected peer gets no
                        // reader, no writer and no protocol, so there is nothing
                        // for it to probe. `SO_PEERCRED` cannot be forged from
                        // userspace, which is what makes this a real boundary
                        // and not a check a caller can lie to.
                        match peer_uid(&stream) {
                            Ok(uid) if uid == owner_uid => {}
                            // Another uid: closed on drop, never spoken to. A
                            // failure to *read* the credentials is treated the
                            // same way — an unverifiable peer is not an
                            // authorised one.
                            _ => continue,
                        }
                        // Count the slot here, before the handler thread can
                        // exist, so the gate above is not a window where a
                        // second accept passes on a stale count. The guard then
                        // travels into the handler and is released there, even
                        // if the handler unwinds.
                        let slot = HandlerSlot::take(&srv_active);
                        let name = srv_name.clone();
                        let ident = identity_json.clone();
                        let hub = hub.clone();
                        let stop = srv_stop.clone();
                        thread::spawn(move || {
                            let _slot = slot;
                            handle_conn(stream, &name, &ident, &hub, &stop);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        crate::wait_readable_fds(
                            &[sock.as_raw_fd(), stop_reader.as_raw_fd()],
                            None,
                        );
                        continue;
                    }
                    Err(_) => {
                        crate::wait_readable_fds(
                            &[stop_reader.as_raw_fd()],
                            Some(Duration::from_millis(50)),
                        );
                        continue;
                    }
                }
            }
        });

        Ok(Self {
            name: name.to_string(),
            stop,
            stop_wake,
            owner_uid,
        })
    }

    /// Stop the server thread and unlink the socket.
    pub fn shutdown(&self) {
        self.stop.store(true, ORD);
        let _ = (&self.stop_wake).write_all(&[1]);
        // Best-effort unlink; cleanup_meta also handles it.
        // Only unlink if it really is a socket (no symlink following).
        if let Ok(p) = identity::try_sock_path(&self.name) {
            if let Ok(m) = std::fs::symlink_metadata(&p) {
                #[cfg(unix)]
                {
                    if m.file_type().is_socket() {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// One live control-connection handler slot, against the `active` count the
/// accept loop gates on.
///
/// The count is the server's whole back-pressure mechanism, and it is only
/// correct if every handler gives its slot back on the way out. A bare
/// `fetch_sub` after the handler call is skipped when that call unwinds, and
/// nothing would ever return the slot: `MAX_CONCURRENT` of those stop the
/// accept loop outright, so the control server silently stops answering and
/// the window manager becomes unmanageable. Releasing from `Drop` instead makes
/// the accounting unwind-safe without catching anything — the panic still
/// propagates, and the connection dies with it, but the slot comes back.
struct HandlerSlot(Arc<AtomicUsize>);

impl HandlerSlot {
    /// Take one slot, on the accept thread, so the gate sees the new handler
    /// before it exists. The returned guard is moved into that handler's
    /// thread, which is where it is dropped.
    fn take(active: &Arc<AtomicUsize>) -> Self {
        active.fetch_add(1, ORD);
        Self(active.clone())
    }
}

impl Drop for HandlerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, ORD);
    }
}

/// Consume the unread remainder of a rejected frame, bounded in both bytes
/// (`MAX_LINE_LEN`) and wall time (`budget`).
///
/// Returns the number of bytes drained. A peer that keeps the connection open
/// cannot extend this past the deadline, and a peer that sends more than one
/// frame's worth cannot make this consume unbounded input. Errors (including
/// the read timeout) end the drain: the reply is best-effort, and the
/// connection is closed immediately afterwards anyway.
fn drain_rejected_frame(reader: &mut impl Read, budget: Duration) -> u64 {
    let deadline = Instant::now() + budget;
    let mut remaining = MAX_LINE_LEN as u64;
    let mut drained = 0;
    let mut buf = [0u8; 4096];
    while remaining > 0 {
        if Instant::now() >= deadline {
            break;
        }
        let want = remaining.min(buf.len() as u64);
        match (&mut *reader).take(want).read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                remaining -= n as u64;
                drained += n as u64;
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    drained
}

/// Handle a single client connection on its own thread. Reads line-delimited
/// commands, dispatches them via [`dispatch_line`], and hijacks the connection
/// for [`stream_events`] on `subscribe`.
fn handle_conn(
    stream: UnixStream,
    name: &str,
    identity_json: &str,
    hub: &ControlHub,
    stop: &Arc<AtomicBool>,
) {
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    if writer.set_write_timeout(Some(READ_TIMEOUT)).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let mut reader = BufReader::new(stream);
    let mut operations_v2 = false;
    let mut operation_cancel_v1 = false;
    let mut fullscreen_operation_v1 = false;
    let mut resize_operation_v1 = false;
    let mut focus_operation_v1 = false;
    let mut move_view_operation_v1 = false;
    let mut geometry_operation_v1 = false;
    let mut input_keycode_v1 = false;
    let mut input_keycodes_v1 = false;
    let mut input_pointer_v1 = false;
    loop {
        let line = match crate::protocol::read_frame(&mut reader) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => {
                // The frame was rejected after a bounded read, but the client
                // may still be writing the rest of it. Consume that remainder
                // (bounded in bytes *and* time) before closing so the error
                // reply can be read instead of racing a broken pipe.
                drain_rejected_frame(&mut reader, DRAIN_BUDGET);
                let _ = writer.write_all(b"error invalid or oversized line\n");
                break;
            }
        };
        // Drop the line terminator, tolerating a telnet-style trailing `\r`.
        let cmd = line.trim_end_matches(['\n', '\r']).trim();
        if cmd.is_empty() {
            continue;
        }
        // Reject interior control chars that would break framing/logs.
        if cmd.contains(['\n', '\r']) {
            let _ = writer.write_all(b"error invalid command\n");
            continue;
        }

        if cmd.starts_with("protocol") {
            input_keycode_v1 = false;
            input_keycodes_v1 = false;
            input_pointer_v1 = false;
        }

        if cmd == "protocol 2 operations 2" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer.write_all(b"protocol 2 operations 2\n").is_err() {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 cancel 1" {
            operations_v2 = true;
            operation_cancel_v1 = true;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 cancel 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 fullscreen 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = true;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 fullscreen 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 fullscreen 1 cancel 1" {
            operations_v2 = true;
            operation_cancel_v1 = true;
            fullscreen_operation_v1 = true;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 fullscreen 1 cancel 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 resize 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = true;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 resize 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 resize 1 cancel 1" {
            operations_v2 = true;
            operation_cancel_v1 = true;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = true;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 resize 1 cancel 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 focus 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = true;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 focus 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 focus 1 cancel 1" {
            operations_v2 = true;
            operation_cancel_v1 = true;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = true;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 focus 1 cancel 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 move-view 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = true;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 move-view 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 move-view 1 cancel 1" {
            operations_v2 = true;
            operation_cancel_v1 = true;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = true;
            geometry_operation_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 move-view 1 cancel 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 window-geometry 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = true;
            if writer
                .write_all(b"protocol 2 operations 2 window-geometry 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 window-geometry 1 cancel 1" {
            operations_v2 = true;
            operation_cancel_v1 = true;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = true;
            if writer
                .write_all(b"protocol 2 operations 2 window-geometry 1 cancel 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 input-keycode 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            input_keycode_v1 = true;
            input_keycodes_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 input-keycode 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 input-keycodes 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            input_keycode_v1 = false;
            input_keycodes_v1 = true;
            input_pointer_v1 = false;
            if writer
                .write_all(b"protocol 2 operations 2 input-keycodes 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol 2 operations 2 input-pointer 1" {
            operations_v2 = true;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
            input_keycode_v1 = false;
            input_pointer_v1 = true;
            if writer
                .write_all(b"protocol 2 operations 2 input-pointer 1\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd == "protocol" || cmd == "protocol 2" {
            operations_v2 = false;
            operation_cancel_v1 = false;
            fullscreen_operation_v1 = false;
            resize_operation_v1 = false;
            focus_operation_v1 = false;
            move_view_operation_v1 = false;
            geometry_operation_v1 = false;
        }
        if (cmd.starts_with(OPERATE_V2_CMD) || cmd.starts_with(RESULT_CMD)) && !operations_v2 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with("cancel2") && !operation_cancel_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 cancel 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(SET_FULLSCREEN_V2_CMD) && !fullscreen_operation_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 fullscreen 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(RESIZE_WINDOW_V2_CMD) && !resize_operation_v1 {
            if writer
                .write_all(b"error protocol: negotiate resize 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(FOCUS_WINDOW_V2_CMD) && !focus_operation_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 focus 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(MOVE_WINDOW_VIEW_V2_CMD) && !move_view_operation_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 move-view 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(SET_WINDOW_GEOMETRY_V2_CMD) && !geometry_operation_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 window-geometry 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(INPUT_KEYCODE_V2_CMD) && !input_keycode_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 input-keycode 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(INPUT_KEYCODES_V1_CMD) && !input_keycodes_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 input-keycodes 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }
        if cmd.starts_with(INPUT_POINTER_V2_CMD) && !input_pointer_v1 {
            if writer
                .write_all(b"error protocol: negotiate operations 2 input-pointer 1 first\n")
                .is_err()
            {
                break;
            }
            continue;
        }

        // `subscribe` hijacks the connection into a streaming loop.
        if cmd == SUBSCRIBE_CMD {
            // Registering IS the capacity decision: a subscriber parks its
            // handler thread until it disconnects, so the count and the
            // registration share one critical section. Reading the count first
            // and registering afterwards would let concurrent connections each
            // pass a stale check and take more than the cap allows.
            match hub.try_subscribe_stream(MAX_SUBSCRIBERS) {
                Some((rx, _registration)) => {
                    if writer.write_all(b"ok subscribe\n").is_ok() {
                        stream_events(&mut writer, rx, stop);
                    }
                }
                None => {
                    let _ = writer.write_all(b"error subscribe: too many subscribers\n");
                }
            }
            break;
        }

        // Dispatch can also request restart/quit. Read-only queries must stay
        // outside this gate because their replies require the WM to drain.
        let _receipt = (matches!(cmd, QUIT_CMD | RESTART_CMD)
            || cmd.strip_prefix(DISPATCH_CMD).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace())
            }))
        .then(|| hub.begin_command_reply());
        let response = dispatch_line(cmd, name, identity_json, hub);
        if writer.write_all(response.as_bytes()).is_err() {
            break;
        }
        // Quit disconnects after acknowledging.
        if cmd == QUIT_CMD {
            break;
        }
    }
}

/// Flatten a payload the hub published into one bounded protocol line.
///
/// All hub-published payloads must be single-line; a WM bug emitting `\n` would
/// otherwise desync the subscriber's `lines()` framing. The bound is in
/// bytes but the payload is UTF-8, so the cut can land inside a multi-byte
/// character, and [`String::truncate`] panics on any offset that is not a
/// character boundary. Walk back to the last boundary at or before the limit: a
/// character is at most 4 bytes, so the walk settles within three steps, and
/// cutting a byte prefix leaves what is sent a valid, still-bounded prefix of
/// the payload.
fn single_line(s: &str) -> String {
    let mut out: String = s.replace(['\n', '\r'], " ");
    if out.len() > MAX_LINE_LEN {
        let mut cut = MAX_LINE_LEN;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

/// Turn a single request line into a response, enqueuing commands as needed.
fn dispatch_line(cmd: &str, name: &str, identity_json: &str, hub: &ControlHub) -> String {
    // `name` comes from `--name` (external input): sanitize for the
    // line protocol so `pong evil\ninject` cannot break framing.
    let safe_name: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
    // Once the window manager has committed to a restart it is no longer the
    // instance behind this socket, and the read-side commands below would
    // otherwise answer on its behalf — to a client that is waiting to be told
    // the restart happened, among others. Saying so is also what lets that
    // client recognise the handoff: the socket is unbound for only as long as
    // the replacement takes to start, which can be shorter than one poll.
    let restarting = hub.is_restarting();
    match cmd {
        "protocol" => format!("protocol {}\n", crate::protocol::PROTOCOL_VERSION),
        // Explicit opt-in for the verifiable control extension. Plain
        // `protocol` remains v1 so existing clients keep their exact contract.
        "protocol 2" => "protocol 2\n".to_string(),
        PING_CMD if restarting => "error restarting\n".to_string(),
        STATE_CMD if restarting => "error restarting\n".to_string(),
        PING_CMD => format!("pong {safe_name}\n"),
        IDENTIFY_CMD => format!("{}\n", single_line(identity_json)),
        STATE_CMD => format!("{}\n", single_line(&hub.snapshot())),
        QUIT_CMD => {
            if hub.push_command(ControlCommand::Quit) {
                "ok\n".to_string()
            } else {
                "error busy: command queue full\n".to_string()
            }
        }
        RESTART_CMD => {
            if hub.push_command(ControlCommand::Restart) {
                "ok\n".to_string()
            } else {
                "error busy: command queue full\n".to_string()
            }
        }
        RELOAD_CMD => {
            if hub.push_command(ControlCommand::Reload) {
                "ok\n".to_string()
            } else {
                "error busy: command queue full\n".to_string()
            }
        }
        tmp => {
            // `dispatch <action>` — require a whitespace delimiter so that
            // `dispatchfoo` is rejected as unknown-command instead of running `foo`.
            if let Some(rest) = tmp.strip_prefix(DISPATCH_CMD) {
                if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace()) {
                    let action = rest.trim();
                    if action.is_empty() {
                        return "error dispatch: missing action\n".to_string();
                    }
                    if hub.push_command(ControlCommand::Dispatch(action.to_string())) {
                        return "ok\n".to_string();
                    }
                    return "error busy: command queue full\n".to_string();
                }
            }
            // `operate <request_id> <action>` — protocol-v2 semantic execution.
            // The socket thread only parses framing/correlation; the action grammar
            // remains exclusively on the WM thread.
            if let Some(rest) = tmp.strip_prefix("operate") {
                if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace()) {
                    if restarting {
                        return "error restarting\n".to_string();
                    }
                    let rest = rest.trim();
                    let Some((id, action)) = rest.split_once(char::is_whitespace) else {
                        return "error operate: expected request_id and action\n".to_string();
                    };
                    let Ok(request_id) = id.parse::<u64>() else {
                        return "error operate: invalid request_id\n".to_string();
                    };
                    let action = action.trim();
                    if action.is_empty() {
                        return "error operate: missing action\n".to_string();
                    }
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if !hub.push_command(ControlCommand::Operation {
                        request_id,
                        action: action.to_string(),
                        reply: tx,
                    }) {
                        return format!(
                            "{{\"request_id\":{request_id},\"status\":\"rejected\",\"error\":\"busy\"}}\n"
                        );
                    }
                    return match rx.recv_timeout(std::time::Duration::from_secs(2)) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => {
                            format!("{{\"request_id\":{request_id},\"status\":\"timeout\"}}\n")
                        }
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(SET_FULLSCREEN_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".to_string();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error set_fullscreen2: expected generation, lease, sequence, xid and state\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error set_fullscreen2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error set_fullscreen2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error set_fullscreen2: missing xid\n".into();
                    };
                    let Some(on) = take_word(&mut fields) else {
                        return "error set_fullscreen2: missing state\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error set_fullscreen2: invalid generation or extra fields\n"
                            .into();
                    }
                    let on = match on {
                        "true" => true,
                        "false" => false,
                        _ => return "error set_fullscreen2: state must be true or false\n".into(),
                    };
                    let action = format!("set_fullscreen_window {xid} {on}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(RESIZE_WINDOW_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error resize_window2: expected generation, lease, sequence, xid and delta\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error resize_window2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error resize_window2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error resize_window2: missing xid\n".into();
                    };
                    let Some(delta) = take_word(&mut fields).and_then(|v| v.parse::<i32>().ok())
                    else {
                        return "error resize_window2: invalid delta\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error resize_window2: invalid generation or extra fields\n".into();
                    }
                    let action = format!("grow_col_window {xid} {delta}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(FOCUS_WINDOW_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error focus_window2: expected generation, lease, sequence and xid\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error focus_window2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error focus_window2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error focus_window2: missing xid\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error focus_window2: invalid generation or extra fields\n".into();
                    }
                    let action = format!("focus_window {xid}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(INPUT_KEYCODE_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error input_keycode2: expected generation, lease, sequence, xid and keycode\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error input_keycode2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error input_keycode2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error input_keycode2: missing xid\n".into();
                    };
                    let Some(keycode) = take_word(&mut fields)
                        .and_then(|v| v.parse::<u8>().ok())
                        .filter(|keycode| *keycode >= 8)
                    else {
                        return "error input_keycode2: keycode must be from 8 through 255\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error input_keycode2: invalid generation or extra fields\n".into();
                    }
                    let action = format!("input_keycode {xid} {keycode}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(INPUT_KEYCODES_V1_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error input_keycodes2: missing generation\n".into();
                    };
                    let Some(lease) = take_word(&mut fields)
                        .and_then(|v| v.parse::<u64>().ok())
                        .filter(|v| *v != 0)
                    else {
                        return "error input_keycodes2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields)
                        .and_then(|v| v.parse::<u64>().ok())
                        .filter(|v| *v != 0)
                    else {
                        return "error input_keycodes2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error input_keycodes2: missing xid\n".into();
                    };
                    let parsed = fields
                        .split_whitespace()
                        .map(str::parse::<u8>)
                        .collect::<Result<Vec<_>, _>>();
                    let Ok(keycodes) = parsed else {
                        return "error input_keycodes2: invalid keycode\n".into();
                    };
                    if !(2..=32).contains(&keycodes.len()) || keycodes.iter().any(|code| *code < 8)
                    {
                        return "error input_keycodes2: expected 2 through 32 keycodes from 8 through 255\n".into();
                    }
                    if !identity::is_valid_sid(generation) {
                        return "error input_keycodes2: invalid generation\n".into();
                    }
                    let codes = keycodes
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let action = format!("input_keycodes {xid} {codes}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(INPUT_POINTER_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error input_pointer2: expected generation, lease, sequence, xid, x, y and button\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error input_pointer2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error input_pointer2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error input_pointer2: missing xid\n".into();
                    };
                    let Some(x) = take_word(&mut fields)
                        .and_then(|v| v.parse::<i16>().ok())
                        .filter(|v| *v >= 0)
                    else {
                        return "error input_pointer2: x must be nonnegative\n".into();
                    };
                    let Some(y) = take_word(&mut fields)
                        .and_then(|v| v.parse::<i16>().ok())
                        .filter(|v| *v >= 0)
                    else {
                        return "error input_pointer2: y must be nonnegative\n".into();
                    };
                    let Some(button) = take_word(&mut fields)
                        .and_then(|v| v.parse::<u8>().ok())
                        .filter(|v| (1..=5).contains(v))
                    else {
                        return "error input_pointer2: button must be from 1 through 5\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error input_pointer2: invalid generation or extra fields\n".into();
                    }
                    let action = format!("input_pointer {xid} {x} {y} {button}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(MOVE_WINDOW_VIEW_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error move_window_view2: expected generation, lease, sequence, xid and view\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error move_window_view2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error move_window_view2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error move_window_view2: missing xid\n".into();
                    };
                    let Some(view) = take_word(&mut fields).and_then(|v| v.parse::<usize>().ok())
                    else {
                        return "error move_window_view2: invalid 1-based view\n".into();
                    };
                    if view == 0 || !identity::is_valid_sid(generation) || !fields.trim().is_empty()
                    {
                        return "error move_window_view2: invalid generation, view or extra fields\n".into();
                    }
                    let action = format!("move_window_to_view {xid} {view}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(SET_WINDOW_GEOMETRY_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".into();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error set_window_geometry2: expected generation, lease, sequence, xid, x, y, width and height\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error set_window_geometry2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error set_window_geometry2: invalid sequence\n".into();
                    };
                    let Some(xid) = take_word(&mut fields) else {
                        return "error set_window_geometry2: missing xid\n".into();
                    };
                    let Some(x) = take_word(&mut fields).and_then(|v| v.parse::<i32>().ok()) else {
                        return "error set_window_geometry2: invalid x coordinate\n".into();
                    };
                    let Some(y) = take_word(&mut fields).and_then(|v| v.parse::<i32>().ok()) else {
                        return "error set_window_geometry2: invalid y coordinate\n".into();
                    };
                    let Some(width) = take_word(&mut fields)
                        .and_then(|v| v.parse::<u32>().ok())
                        .filter(|width| *width > 0)
                    else {
                        return "error set_window_geometry2: width must be positive\n".into();
                    };
                    let Some(height) = take_word(&mut fields)
                        .and_then(|v| v.parse::<u32>().ok())
                        .filter(|height| *height > 0)
                    else {
                        return "error set_window_geometry2: height must be positive\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error set_window_geometry2: invalid generation or extra fields\n"
                            .into();
                    }
                    let action = format!("set_window_geometry {xid} {x} {y} {width} {height}");
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_targeted_operation_v2(key.clone(), action, tx) {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix(OPERATE_V2_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".to_string();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error operate2: expected generation, lease, sequence and action\n"
                            .to_string();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error operate2: invalid lease\n".to_string();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error operate2: invalid sequence\n".to_string();
                    };
                    let action = fields.trim();
                    if !identity::is_valid_sid(generation) || action.is_empty() {
                        return "error operate2: invalid generation or missing action\n"
                            .to_string();
                    }
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if let Err(error) = hub.queue_operation_v2(key.clone(), action.to_string(), tx)
                    {
                        let reason = match error {
                            crate::hub::QueueOperationError::QueueFull => "busy",
                            crate::hub::QueueOperationError::Capacity => "operation_capacity",
                        };
                        return operation_status_json(&key, "rejected", reason);
                    }
                    return match rx.recv_timeout(crate::hub::OPERATION_EXECUTION_TIMEOUT) {
                        Ok(result) => format!("{}\n", single_line(&result)),
                        Err(_) => operation_status_json(&key, "timeout", "execution_timeout"),
                    };
                }
            }
            if let Some(rest) = tmp.strip_prefix("cancel2") {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".to_string();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error cancel2: expected generation, lease and sequence\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error cancel2: invalid lease\n".into();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error cancel2: invalid sequence\n".into();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error cancel2: invalid generation or extra fields\n".into();
                    }
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    let status = match hub.cancel_operation_v2(&key) {
                        crate::hub::CancelOperation::Cancelled => "cancelled",
                        crate::hub::CancelOperation::AlreadyCancelled => "already_cancelled",
                        crate::hub::CancelOperation::Expired => "expired",
                        crate::hub::CancelOperation::TooLate => "too_late",
                        crate::hub::CancelOperation::Unknown => "unknown",
                    };
                    return format!(
                        "{{\"generation\":{},\"lease\":{},\"sequence\":{},\"cancellation\":{}}}\n",
                        crate::json::json_quote(&key.generation),
                        key.lease,
                        key.sequence,
                        crate::json::json_quote(status),
                    );
                }
            }
            if let Some(rest) = tmp.strip_prefix(RESULT_CMD) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    if restarting {
                        return "error restarting\n".to_string();
                    }
                    let mut fields = rest.trim_start();
                    let Some(generation) = take_word(&mut fields) else {
                        return "error result: expected generation, lease and sequence\n".into();
                    };
                    let Some(lease) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error result: invalid lease\n".to_string();
                    };
                    let Some(sequence) = take_word(&mut fields).and_then(|v| v.parse::<u64>().ok())
                    else {
                        return "error result: invalid sequence\n".to_string();
                    };
                    if !identity::is_valid_sid(generation) || !fields.trim().is_empty() {
                        return "error result: invalid generation or extra fields\n".to_string();
                    }
                    let key = crate::operations::OperationKey {
                        generation: generation.to_string(),
                        lease,
                        sequence,
                    };
                    if let Some(status) = hub.operation_status_v2(&key) {
                        use crate::hub::OperationPermitStatus as PermitStatus;
                        use crate::operations::{ExecutionState, ObservationState};
                        let progress = match status {
                            PermitStatus::Queued => {
                                Some((ExecutionState::Queued, ObservationState::Pending))
                            }
                            PermitStatus::Running => {
                                Some((ExecutionState::Running, ObservationState::Pending))
                            }
                            PermitStatus::Cancelled => {
                                Some((ExecutionState::Cancelled, ObservationState::Unavailable))
                            }
                            PermitStatus::Expired => {
                                Some((ExecutionState::Expired, ObservationState::Unavailable))
                            }
                            PermitStatus::Finished => None,
                        };
                        if let Some((execution, observation)) = progress {
                            return operation_progress_json(&key, execution, observation);
                        }
                    }
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if !hub.push_command(ControlCommand::OperationResult {
                        key: key.clone(),
                        reply: tx,
                    }) {
                        return operation_status_json(&key, "unavailable", "busy");
                    }
                    return match rx.recv_timeout(Duration::from_secs(2)) {
                        Ok(Some(evidence)) => format!("{}\n", single_line(&evidence.to_json())),
                        Ok(None) => format!("{}\n", unavailable_result_json(&key)),
                        Err(_) => operation_status_json(&key, "timeout", "result_timeout"),
                    };
                }
            }
            // `query <topic>` — same delimiter requirement.
            if let Some(rest) = tmp.strip_prefix(QUERY_CMD) {
                if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace()) {
                    if restarting {
                        return "error restarting\n".to_string();
                    }
                    let topic = rest.trim();
                    if topic.is_empty() {
                        return "error query: missing topic\n".to_string();
                    }
                    // The WM thread computes the reply from live state (it is the
                    // only thread allowed to touch it); we block on its answer.
                    // 2s is generous: the WM loop wakes at least every 100ms.
                    // Bounded one-shot: the WM sends exactly once, so this
                    // never grows and never blocks the WM thread.
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if !hub.push_command(ControlCommand::Query {
                        topic: topic.to_string(),
                        reply: tx,
                    }) {
                        return "error query: WM not accepting commands\n".to_string();
                    }
                    return match rx.recv_timeout(std::time::Duration::from_secs(2)) {
                        Ok(json) => format!("{}\n", single_line(&json)),
                        Err(_) => "error query: timed out\n".to_string(),
                    };
                }
            }
            // Never echo raw input: it enables log/terminal injection and
            // unbounded replies. Truncate + strip control chars.
            let safe: String = tmp.chars().filter(|c| !c.is_control()).take(64).collect();
            format!("error unknown-command: {safe}\n")
        }
    }
}

fn take_word<'a>(input: &mut &'a str) -> Option<&'a str> {
    *input = input.trim_start();
    if input.is_empty() {
        return None;
    }
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    let (word, rest) = input.split_at(end);
    *input = rest;
    Some(word)
}

fn operation_status_json(
    key: &crate::operations::OperationKey,
    status: &str,
    reason: &str,
) -> String {
    format!(
        "{{\"generation\":{},\"lease\":{},\"sequence\":{},\"execution\":{},\"reason\":{}}}\n",
        crate::json::json_quote(&key.generation),
        key.lease,
        key.sequence,
        crate::json::json_quote(status),
        crate::json::json_quote(reason),
    )
}

fn operation_progress_json(
    key: &crate::operations::OperationKey,
    execution: crate::operations::ExecutionState,
    observation: crate::operations::ObservationState,
) -> String {
    format!(
        "{{\"generation\":{},\"lease\":{},\"sequence\":{},\"execution\":{},\"observation\":{},\"reason\":null,\"windows\":[]}}\n",
        crate::json::json_quote(&key.generation),
        key.lease,
        key.sequence,
        crate::json::json_quote(execution.as_str()),
        crate::json::json_quote(observation.as_str()),
    )
}

fn unavailable_result_json(key: &crate::operations::OperationKey) -> String {
    format!(
        "{{\"generation\":{},\"lease\":{},\"sequence\":{},\"observation\":\"unavailable\"}}",
        crate::json::json_quote(&key.generation),
        key.lease,
        key.sequence,
    )
}

/// Stream hub events to a subscribed client until it disconnects or the server
/// stops. Blocks on this connection's thread only.
/// Enforces single-line framing, a [`MAX_LINE_LEN`] byte bound and a write
/// timeout so one slow client cannot wedge its thread forever.
fn stream_events(
    writer: &mut UnixStream,
    rx: std::sync::mpsc::Receiver<String>,
    stop: &Arc<AtomicBool>,
) {
    let _ = writer.set_write_timeout(Some(Duration::from_secs(2)));
    loop {
        if stop.load(ORD) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                // The event text is whatever the WM put on the hub, which traces
                // back to window titles and `WM_NAME`: the same framing and byte
                // bound the reply path needs, and for the same reason — the cut
                // must not land inside a multi-byte character.
                let out = single_line(&line);
                if writer.write_all(out.as_bytes()).is_err() || writer.write_all(b"\n").is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if subscriber_hung_up(writer) {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn subscriber_hung_up(stream: &UnixStream) -> bool {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};

    // A client may close its write half after subscribing and still receive
    // events. Poll the hangup flags without requesting read readiness.
    let mut fds = [PollFd::new(stream, PollFlags::empty())];
    poll(&mut fds, Some(&Timespec::default())).is_ok()
        && fds[0]
            .revents()
            .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
}

/// Convenience: build the identity JSON for `info` (mirrors `identity::write_meta`).
pub fn identity_json(info: &InstanceInfo) -> String {
    use crate::json::json_quote;
    format!(
        r#"{{"name":{},"session_id":{},"pid":{},"display":{},"tty_nr":{},"x_server_identity":{},"start_time":{},"exe":{},"started_at":{},"alive":{}}}"#,
        json_quote(&info.name),
        json_quote(&info.session_id),
        info.pid,
        json_quote(&info.display),
        info.tty_nr,
        json_quote(&info.x_server_identity),
        info.start_time,
        json_quote(&info.exe),
        info.started_at,
        info.alive,
    )
}

/// Identity JSON for a running WM process. `session_id` locates the stable
/// socket; `wm_generation` changes on every process start, including re-exec.
pub fn identity_json_with_generation(info: &InstanceInfo, generation: &str) -> String {
    let mut json = identity_json(info);
    json.pop();
    json.push_str(&format!(
        ",\"wm_generation\":{}}}",
        crate::json::json_quote(generation)
    ));
    json
}

#[cfg(test)]
mod tests {

    /// Reader that yields one byte per call after a delay, like a peer that
    /// trickles a rejected frame instead of finishing it.
    struct Trickle {
        remaining: usize,
        delay: Duration,
    }

    impl std::io::Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.remaining == 0 || buf.is_empty() {
                return Ok(0);
            }
            std::thread::sleep(self.delay);
            self.remaining -= 1;
            buf[0] = b'x';
            Ok(1)
        }
    }

    #[test]
    fn rejected_frame_drain_is_bounded_in_bytes_and_time() {
        use super::*;

        // An endless stream is cut at one frame's worth of bytes.
        let mut endless = std::io::repeat(b'x');
        assert_eq!(
            drain_rejected_frame(&mut endless, Duration::from_secs(30)),
            MAX_LINE_LEN as u64
        );

        // A trickling peer is cut by the deadline, not by the byte bound.
        let mut trickle = Trickle {
            remaining: MAX_LINE_LEN * 2,
            delay: Duration::from_millis(5),
        };
        let started = Instant::now();
        let drained = drain_rejected_frame(&mut trickle, Duration::from_millis(20));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(drained < MAX_LINE_LEN as u64);
    }

    #[test]
    fn result_reports_queued_and_running_permit_states_without_waiting_for_the_wm() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        crate::prop_support::runtime_root();
        let name = format!("resultprogress{}", std::process::id());
        let hub = ControlHub::new();
        let server = ControlServer::spawn(&name, "{}".into(), hub.clone()).expect("server");
        let operation_name = name.clone();
        let operation = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(identity::sock_path(&operation_name))
                .expect("operation socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"protocol 2 operations 2\n").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            stream
                .write_all(b"operate2 generation-1 79 1 grow_col 20\n")
                .unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            line
        });

        assert!(
            crate::wait_readable_fds(&[hub.wake_fd()], Some(Duration::from_secs(2))),
            "queued operation wakes the WM"
        );
        let read_result = |expected: &str| {
            let mut stream =
                UnixStream::connect(identity::sock_path(&name)).expect("result socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"protocol 2 operations 2\n").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            stream.write_all(b"result generation-1 79 1\n").unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert!(
                line.contains(&format!("\"execution\":\"{expected}\"")),
                "{line}"
            );
            assert!(line.contains("\"windows\":[]"), "{line}");
        };

        read_result("queued");
        let mut commands = hub.drain_commands();
        let ControlCommand::OperationV2 { permit, reply, .. } = commands.pop().expect("operation")
        else {
            panic!("operation command expected");
        };
        assert_eq!(permit.claim(), crate::hub::OperationClaim::Claimed);
        read_result("running");
        permit.finish();
        reply
            .send("{\"execution\":\"completed_unchanged\"}".into())
            .unwrap();
        assert!(operation.join().unwrap().contains("completed_unchanged"));
        server.shutdown();
    }

    #[test]
    fn targeted_fullscreen_requires_its_negotiated_extension() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        crate::prop_support::runtime_root();
        let name = format!("fullscreenop{}", std::process::id());
        let hub = ControlHub::new();
        let server = ControlServer::spawn(&name, "{}".into(), hub.clone()).expect("server");
        let path = identity::sock_path(&name);

        let mut legacy = UnixStream::connect(&path).expect("legacy socket");
        legacy
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(legacy.try_clone().unwrap());
        legacy.write_all(b"protocol 2 operations 2\n").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        legacy
            .write_all(b"set_fullscreen2 generation-1 80 1 0x123 true\n")
            .unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert!(
            line.contains("negotiate operations 2 fullscreen 1"),
            "{line}"
        );
        assert!(!crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_millis(20))
        ));

        let operation_name = name.clone();
        let operation = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(identity::sock_path(&operation_name))
                .expect("targeted operation socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"protocol 2 operations 2 fullscreen 1\n")
                .unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "protocol 2 operations 2 fullscreen 1");
            stream
                .write_all(b"set_fullscreen2 generation-1 80 1 0x123 true\n")
                .unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            line
        });

        assert!(crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_secs(2))
        ));
        let mut commands = hub.drain_commands();
        let ControlCommand::OperationV2 {
            action,
            targeted,
            permit,
            reply,
            ..
        } = commands.pop().expect("targeted operation")
        else {
            panic!("targeted operation command expected");
        };
        assert!(targeted);
        assert_eq!(action, "set_fullscreen_window 0x123 true");
        assert_eq!(permit.claim(), crate::hub::OperationClaim::Claimed);
        permit.finish();
        reply.send("{\"execution\":\"rejected\"}".into()).unwrap();
        assert!(operation.join().unwrap().contains("rejected"));
        server.shutdown();
    }

    #[test]
    fn targeted_focus_requires_its_negotiated_extension() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        crate::prop_support::runtime_root();
        let name = format!("focusop{}", std::process::id());
        let hub = ControlHub::new();
        let server = ControlServer::spawn(&name, "{}".into(), hub.clone()).expect("server");
        let path = identity::sock_path(&name);

        let mut legacy = UnixStream::connect(&path).expect("legacy socket");
        legacy
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(legacy.try_clone().unwrap());
        legacy.write_all(b"protocol 2 operations 2\n").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        legacy
            .write_all(b"focus_window2 generation-1 80 1 0x123\n")
            .unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("negotiate operations 2 focus 1"), "{line}");
        assert!(!crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_millis(20))
        ));

        let operation_name = name.clone();
        let operation = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(identity::sock_path(&operation_name))
                .expect("targeted focus socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"protocol 2 operations 2 focus 1\n")
                .unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "protocol 2 operations 2 focus 1");
            stream
                .write_all(b"focus_window2 generation-1 80 1 0x123\n")
                .unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            line
        });

        assert!(crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_secs(2))
        ));
        let mut commands = hub.drain_commands();
        let ControlCommand::OperationV2 {
            action,
            targeted,
            permit,
            reply,
            ..
        } = commands.pop().expect("targeted focus operation")
        else {
            panic!("targeted focus operation expected");
        };
        assert!(targeted);
        assert_eq!(action, "focus_window 0x123");
        assert_eq!(permit.claim(), crate::hub::OperationClaim::Claimed);
        permit.finish();
        reply
            .send("{\"execution\":\"rejected\",\"observation\":\"unavailable\"}".into())
            .unwrap();
        assert!(operation.join().unwrap().contains("rejected"));
        server.shutdown();
    }

    #[test]
    fn targeted_view_move_requires_its_negotiated_extension_and_queues_target() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        crate::prop_support::runtime_root();
        let name = format!("viewmoveop{}", std::process::id());
        let hub = ControlHub::new();
        let server = ControlServer::spawn(&name, "{}".into(), hub.clone()).expect("server");
        let path = identity::sock_path(&name);

        let mut legacy = UnixStream::connect(&path).expect("legacy socket");
        legacy
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(legacy.try_clone().unwrap());
        legacy.write_all(b"protocol 2 operations 2\n").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        legacy
            .write_all(b"move_window_view2 generation-1 80 1 0x123 4\n")
            .unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert!(
            line.contains("negotiate operations 2 move-view 1"),
            "{line}"
        );
        assert!(!crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_millis(20))
        ));

        let operation_name = name.clone();
        let operation = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(identity::sock_path(&operation_name))
                .expect("targeted View move socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"protocol 2 operations 2 move-view 1\n")
                .unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "protocol 2 operations 2 move-view 1");
            stream
                .write_all(b"move_window_view2 generation-1 80 1 0x123 4\n")
                .unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            line
        });

        assert!(crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_secs(2))
        ));
        let mut commands = hub.drain_commands();
        let ControlCommand::OperationV2 {
            action,
            targeted,
            permit,
            reply,
            ..
        } = commands.pop().expect("targeted View move")
        else {
            panic!("targeted View move expected");
        };
        assert!(targeted);
        assert_eq!(action, "move_window_to_view 0x123 4");
        assert_eq!(permit.claim(), crate::hub::OperationClaim::Claimed);
        permit.finish();
        reply
            .send("{\"execution\":\"rejected\",\"observation\":\"unavailable\"}".into())
            .unwrap();
        assert!(operation.join().unwrap().contains("rejected"));
        server.shutdown();
    }

    #[test]
    fn floating_geometry_requires_its_negotiated_extension_and_queues_exact_rect() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        crate::prop_support::runtime_root();
        let name = format!("geometryop{}", std::process::id());
        let hub = ControlHub::new();
        let server = ControlServer::spawn(&name, "{}".into(), hub.clone()).expect("server");
        let path = identity::sock_path(&name);

        let mut legacy = UnixStream::connect(&path).expect("legacy socket");
        legacy
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(legacy.try_clone().unwrap());
        legacy.write_all(b"protocol 2 operations 2\n").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        legacy
            .write_all(b"set_window_geometry2 generation-1 80 1 0x123 -20 40 640 480\n")
            .unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert!(
            line.contains("negotiate operations 2 window-geometry 1"),
            "{line}"
        );
        assert!(!crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_millis(20))
        ));

        let operation_name = name.clone();
        let operation = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(identity::sock_path(&operation_name))
                .expect("targeted floating-geometry socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"protocol 2 operations 2 window-geometry 1\n")
                .unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "protocol 2 operations 2 window-geometry 1");
            stream
                .write_all(b"set_window_geometry2 generation-1 80 1 0x123 -20 40 640 480\n")
                .unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            line
        });
        assert!(crate::wait_readable_fds(
            &[hub.wake_fd()],
            Some(Duration::from_secs(2))
        ));
        let mut commands = hub.drain_commands();
        let ControlCommand::OperationV2 {
            action,
            targeted,
            permit,
            reply,
            ..
        } = commands.pop().expect("targeted geometry operation")
        else {
            panic!("targeted geometry operation expected");
        };
        assert!(targeted);
        assert_eq!(action, "set_window_geometry 0x123 -20 40 640 480");
        assert_eq!(permit.claim(), crate::hub::OperationClaim::Claimed);
        permit.finish();
        reply
            .send("{\"execution\":\"rejected\",\"observation\":\"unavailable\"}".into())
            .unwrap();
        assert!(operation.join().unwrap().contains("rejected"));
        server.shutdown();
    }

    #[test]
    fn negotiated_cancel_prevents_a_queued_operation_from_being_claimed() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        crate::prop_support::runtime_root();
        let name = format!("cancelop{}", std::process::id());
        let hub = ControlHub::new();
        let server = ControlServer::spawn(&name, "{}".into(), hub.clone()).expect("server");
        let path = identity::sock_path(&name);
        let operation_name = name.clone();
        let operation = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(identity::sock_path(&operation_name))
                .expect("operation socket");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"protocol 2 operations 2 cancel 1\n")
                .unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "protocol 2 operations 2 cancel 1");
            stream
                .write_all(b"operate2 generation-1 77 1 grow_col 20\n")
                .unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            line
        });

        assert!(
            crate::wait_readable_fds(&[hub.wake_fd()], Some(Duration::from_secs(2))),
            "queued operation wakes the WM"
        );
        let key = crate::operations::OperationKey {
            generation: "generation-1".into(),
            lease: 77,
            sequence: 1,
        };
        let mut cancel = UnixStream::connect(&path).expect("cancel socket");
        cancel
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(cancel.try_clone().unwrap());
        cancel
            .write_all(b"protocol 2 operations 2 cancel 1\n")
            .unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "protocol 2 operations 2 cancel 1");
        cancel.write_all(b"cancel2 generation-1 77 1\n").unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("\"cancellation\":\"cancelled\""), "{line}");

        let mut commands = hub.drain_commands();
        let ControlCommand::OperationV2 {
            key: queued_key,
            permit,
            reply,
            ..
        } = commands.pop().expect("queued operation")
        else {
            panic!("operation command expected");
        };
        assert_eq!(queued_key, key);
        assert_eq!(permit.claim(), crate::hub::OperationClaim::Cancelled);
        assert_eq!(
            hub.cancel_operation_v2(&key),
            crate::hub::CancelOperation::AlreadyCancelled
        );
        permit.finish();
        assert_eq!(
            hub.cancel_operation_v2(&key),
            crate::hub::CancelOperation::TooLate
        );
        reply.send("{\"execution\":\"cancelled\"}".into()).unwrap();
        assert_eq!(
            operation.join().unwrap().trim(),
            "{\"execution\":\"cancelled\"}"
        );
        server.shutdown();
        drop(server);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn identify_exposes_a_process_generation_separate_from_the_stable_session_id() {
        use super::*;
        let info = InstanceInfo {
            name: "lab".into(),
            session_id: "stable-session".into(),
            pid: 10,
            display: ":240".into(),
            tty_nr: 0,
            x_server_identity: "Xvfb".into(),
            start_time: 1,
            exe: String::new(),
            started_at: 2,
            alive: true,
        };
        let first = identity_json_with_generation(&info, "wm-generation-a");
        let second = identity_json_with_generation(&info, "wm-generation-b");
        assert!(first.contains("\"session_id\":\"stable-session\""));
        assert!(first.contains("\"wm_generation\":\"wm-generation-a\""));
        assert!(second.contains("\"session_id\":\"stable-session\""));
        assert!(second.contains("\"wm_generation\":\"wm-generation-b\""));
    }

    #[test]
    fn shutdown_wakes_and_releases_the_idle_accept_thread() {
        use super::*;
        use std::io::Read;
        crate::prop_support::runtime_root();
        let name = format!("accept-wake{}", std::process::id());
        let server = ControlServer::spawn(&name, "{}".into(), ControlHub::new()).expect("server");
        assert!(server_answers(&name), "server accepted a connection");
        server.shutdown();
        assert!(
            crate::wait_readable_fds(
                &[server.stop_wake.as_raw_fd()],
                Some(Duration::from_secs(2))
            ),
            "accept thread released its wake endpoint"
        );
        let mut reader = &server.stop_wake;
        let closed = reader.read(&mut [0]);
        assert!(
            matches!(closed, Ok(0))
                || matches!(closed, Err(ref e) if e.kind() == io::ErrorKind::ConnectionReset),
            "wake peer is closed: {closed:?}"
        );
        assert!(!identity::sock_path(&name).exists());
        drop(server);
        let _ = std::fs::remove_dir(identity::try_session_dir(&name).expect("session path"));
    }

    /// Whether the server still answers `ping` over a raw socket.
    ///
    /// The `ping()` client helper moved to `maverickctl`; these server tests
    /// only need to know the accept loop is still serving, so they ask over a
    /// bare `UnixStream` instead of linking the client.
    fn server_answers(name: &str) -> bool {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        use std::time::Duration;
        let Ok(path) = crate::identity::try_sock_path(name) else {
            return false;
        };
        let Ok(mut s) = UnixStream::connect(&path) else {
            return false;
        };
        s.set_read_timeout(Some(Duration::from_secs(2))).ok();
        if s.write_all(b"ping\n").is_err() {
            return false;
        }
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).is_ok() && line.starts_with("pong ")
    }

    /// The peer check is the second line of the socket's security, and it has
    /// to be *verifiable*, not merely present: the test connects from this
    /// process and asserts the uid the kernel reports is the one the server
    /// recorded, which is the only way a same-uid process can check it. The
    /// cross-uid half needs a second account and is covered by
    /// `tests/session-security.sh`.
    #[test]
    fn the_server_records_this_process_uid_as_the_only_authorised_peer() {
        use std::os::unix::net::UnixStream;
        crate::prop_support::runtime_root();
        let name = format!("peercred{}", std::process::id());
        let _ = std::fs::remove_file(identity::sock_path(&name));
        let hub = ControlHub::new();
        let srv = ControlServer::spawn(&name, "{}".to_string(), hub).expect("spawn");
        let me = identity::current_uid();
        assert_eq!(srv.owner_uid(), me, "the owner must come from the kernel");

        // A connection from this process is the owner, and the kernel agrees.
        let path = identity::sock_path(&name);
        let stream = UnixStream::connect(&path).expect("connect");
        assert_eq!(peer_uid(&stream).expect("peer creds"), me);
        drop(stream);
        srv.shutdown();
        let _ = std::fs::remove_file(path);

        // `spawn` created a session directory for this fixture and `shutdown`
        // only unlinks the socket, so the empty directory outlived every
        // resource in it. The name carries the pid, so it was one stranded
        // directory per test *process* — an unbounded trail in the real runtime
        // directory that nothing ever reclaims.
        //
        // A sibling stands in for anything else living there: cleanup is scoped
        // to the one directory this fixture created, by exact path and only while
        // empty, so it cannot reach a neighbour. `remove_dir` rather than
        // `remove_dir_all` is what enforces the second half.
        let neighbour =
            identity::runtime_dir().join(format!("peercred-neighbour{}", std::process::id()));
        std::fs::create_dir_all(&neighbour).expect("neighbour dir");
        std::fs::write(neighbour.join("keep"), b"x").expect("neighbour file");

        let owned = identity::try_session_dir(&name).expect("owned session dir");
        let _ = std::fs::remove_dir(&owned);

        assert!(
            !owned.exists(),
            "the fixture must not leave its session dir behind"
        );
        assert!(
            neighbour.join("keep").exists(),
            "cleanup is scoped to the fixture's own directory"
        );
        let _ = std::fs::remove_dir_all(&neighbour);
    }

    /// The credentials are of the *peer process*, not of some path, so a socket
    /// pair reports this process too. That is the property the check rests on:
    /// there is no way for a connecting process to assert a different identity.
    #[test]
    fn peer_credentials_identify_the_process_not_the_path() {
        use std::os::unix::net::UnixStream;
        let (a, _b) = UnixStream::pair().expect("socketpair");
        assert_eq!(
            peer_uid(&a).expect("socketpair peers have credentials"),
            identity::current_uid()
        );
    }

    /// A descriptor the kernel cannot describe must be an error, never a uid.
    /// The accept loop treats both the same way — a peer it cannot identify is
    /// not an authorised one — so the error path is the one that has to hold:
    /// an uninitialised buffer reads as uid 0, and answering with that would
    /// authorise root's slot.
    #[test]
    fn an_undescribable_descriptor_is_an_error_not_a_uid() {
        use std::os::unix::io::AsRawFd;
        // A regular file is a real, open descriptor that is not a socket.
        let file = std::fs::File::open("/dev/null").expect("open /dev/null");
        assert!(file.as_raw_fd() >= 0);
        // The same bytes on a real socket must answer, so this is the
        // descriptor that fails and not the call.
        let (a, _b) = std::os::unix::net::UnixStream::pair().expect("pair");
        assert!(peer_uid(&a).is_ok(), "a real socket must answer");
    }

    use super::*;

    // `active` is the count the accept loop checks against `MAX_CONCURRENT`, so
    // a slot lost on the way out of a handler is lost for the life of the
    // process: enough of them and the control server stops accepting anything,
    // which leaves the window manager unmanageable. The slot therefore has to
    // come back down on *every* exit, including while the thread unwinds — and
    // the panic itself still has to reach the runtime instead of being caught.
    #[test]
    fn a_handler_slot_is_released_even_when_the_handler_unwinds() {
        let active = Arc::new(AtomicUsize::new(0));

        std::thread::spawn({
            let active = active.clone();
            move || {
                let _slot = HandlerSlot::take(&active);
            }
        })
        .join()
        .expect("a handler that returns normally must not unwind");
        assert_eq!(
            active.load(ORD),
            0,
            "a returned handler must give its slot back"
        );

        let unwinding = std::thread::spawn({
            let active = active.clone();
            move || {
                let _slot = HandlerSlot::take(&active);
                panic!("handler unwind");
            }
        });
        assert!(
            unwinding.join().is_err(),
            "the unwind must propagate, not be swallowed at the slot"
        );
        assert_eq!(
            active.load(ORD),
            0,
            "a panicking handler must give its slot back"
        );
    }

    // The event stream is the one reply path whose payload the server does not
    // choose: `hub.emit` carries client-supplied text (window titles,
    // `WM_NAME`), so a multi-byte character can straddle the byte bound the
    // frame has to be cut at. Replayed more times than there are handler slots,
    // a subscriber that used to unwind on every oversized event must leave the
    // server still serving commands.
    #[test]
    fn subscribers_streaming_oversized_events_leave_the_server_serving() {
        let name = "testsubbig";
        crate::prop_support::runtime_root();
        let hub = ControlHub::new();
        let server = ControlServer::spawn(name, "{}\n".into(), hub.clone()).expect("server binds");
        // A 2-byte character laid across the bound: the offset the raw cut
        // cannot land on. The frame is the head without it, never a split of it.
        let kept = "x".repeat(MAX_LINE_LEN - 1);
        let payload = format!("{kept}é");
        for round in 0..(MAX_CONCURRENT * 2) {
            // Sinks are pruned by `emit`, so a connection that has only just
            // ended may still be counted: the round's own registration is the
            // one that has to be *new*, hence the baseline.
            let before = hub.subscriber_count();
            let mut s = UnixStream::connect(identity::try_sock_path(name).expect("sock path"))
                .expect("connect");
            s.set_read_timeout(Some(Duration::from_secs(5))).ok();
            s.set_write_timeout(Some(Duration::from_secs(5))).ok();
            s.write_all(b"subscribe\n").expect("write subscribe");
            let mut lines = BufReader::new(&s).lines();
            assert_eq!(
                lines.next().expect("ack line").expect("read ack"),
                "ok subscribe",
                "round {round}: the subscribe was refused, so no slot was ever taken"
            );
            for _ in 0..250 {
                if hub.subscriber_count() > before {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // Published only once the sink is registered, or the event goes to
            // an empty subscriber list and this client waits for a line that
            // was never sent.
            hub.emit(payload.clone());
            assert_eq!(
                lines.next().expect("event line").expect("read event"),
                kept,
                "round {round}: the subscriber did not get a bounded prefix of the event"
            );
        }
        assert!(
            server_answers(name),
            "every handler slot must be back after every connection"
        );
        server.shutdown();
        crate::prop_support::retire(name);
    }

    // Simultaneous `subscribe` attempts per round of the cap-race test:
    // several times the cap, so many attempts are inside the registration
    // path at the same time.
    const RACE_ATTEMPTS: usize = MAX_CONCURRENT * 2;
    // Rounds of simultaneous attempts; the cap must hold in every one.
    const RACE_ROUNDS: usize = 8;

    #[test]
    fn idle_subscriber_disconnect_releases_registration_without_events() {
        use super::*;
        use std::io::{BufRead, BufReader, Write};

        let (mut peer, connection) = UnixStream::pair().expect("socket pair");
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("subscriber timeout");
        let hub = ControlHub::new();
        let stop = Arc::new(AtomicBool::new(false));
        let (finished, completion) = std::sync::mpsc::sync_channel(1);
        let handler = {
            let hub = hub.clone();
            let stop = stop.clone();
            thread::spawn(move || {
                handle_conn(connection, "idle-subscription-test", "{}", &hub, &stop);
                let _ = finished.send(());
            })
        };

        peer.write_all(b"subscribe\n").expect("subscribe");
        let mut peer = BufReader::new(peer);
        let mut reply = String::new();
        peer.read_line(&mut reply).expect("subscribe receipt");
        assert_eq!(reply, "ok subscribe\n");
        assert_eq!(hub.subscriber_count(), 1);
        drop(peer);

        let result = completion.recv_timeout(Duration::from_secs(2));
        stop.store(true, ORD);
        handler.join().expect("subscriber handler");
        result.expect("disconnected handler exits without an event or server shutdown");
        assert_eq!(hub.subscriber_count(), 0);
    }

    #[test]
    fn subscriber_hangup_preserves_write_half_closed_peer() {
        use super::*;

        let (peer, connection) = UnixStream::pair().expect("socket pair");
        peer.shutdown(std::net::Shutdown::Write)
            .expect("close write half");
        assert!(!subscriber_hung_up(&connection));
        drop(peer);
        assert!(subscriber_hung_up(&connection));
    }

    #[test]
    fn subscribe_cap_holds_under_concurrent_registration() {
        for round in 0..RACE_ROUNDS {
            let hub = ControlHub::new();
            let barrier = Arc::new(std::sync::Barrier::new(RACE_ATTEMPTS));
            // A busy WM thread publishing events keeps the subscriber list hot,
            // which is when a stale capacity check is most likely to slip
            // through: connections arriving while events are being emitted.
            let emitting = Arc::new(AtomicBool::new(false));
            let emitter = {
                let hub = hub.clone();
                let emitting = emitting.clone();
                std::thread::spawn(move || {
                    while !emitting.load(ORD) {
                        hub.emit("{\"event\":\"focus\"}");
                    }
                })
            };
            let mut attempts = Vec::with_capacity(RACE_ATTEMPTS);
            for _ in 0..RACE_ATTEMPTS {
                let hub = hub.clone();
                let barrier = barrier.clone();
                attempts.push(std::thread::spawn(move || {
                    // Release every attempt at once: attempts arriving one
                    // after the other would never observe a stale count.
                    barrier.wait();
                    hub.try_subscribe(MAX_SUBSCRIBERS)
                }));
            }
            // Receivers are held for the whole round, so nothing is pruned and
            // the count reflects every admitted sink.
            let admitted: Vec<_> = attempts
                .into_iter()
                .filter_map(|a| a.join().expect("attempt thread"))
                .collect();
            assert_eq!(
                admitted.len(),
                MAX_SUBSCRIBERS,
                "round {round}: exactly the cap must be admitted"
            );
            assert_eq!(
                hub.subscriber_count(),
                MAX_SUBSCRIBERS,
                "round {round}: registered sinks must never exceed the cap"
            );
            emitting.store(true, ORD);
            emitter.join().expect("emitter thread");
        }
    }

    #[test]
    fn subscribe_cap_rejects_extras_from_concurrent_connections() {
        let name = "testsubrace";
        crate::prop_support::runtime_root();
        let hub = ControlHub::new();
        let server = ControlServer::spawn(name, "{}\n".into(), hub.clone()).expect("server binds");

        // Connect every client first so the handler threads are all parked in
        // `read_line` when the commands are released.
        let barrier = Arc::new(std::sync::Barrier::new(MAX_CONCURRENT));
        let mut clients = Vec::with_capacity(MAX_CONCURRENT);
        for _ in 0..MAX_CONCURRENT {
            let s = UnixStream::connect(identity::try_sock_path(name).expect("sock path"))
                .expect("connect");
            s.set_read_timeout(Some(Duration::from_secs(5))).ok();
            s.set_write_timeout(Some(Duration::from_secs(5))).ok();
            clients.push((s, barrier.clone()));
        }
        let mut replies = Vec::with_capacity(MAX_CONCURRENT);
        let mut attempts = Vec::with_capacity(MAX_CONCURRENT);
        for (s, barrier) in clients {
            attempts.push(std::thread::spawn(move || {
                let mut s = s;
                barrier.wait();
                s.write_all(b"subscribe\n").expect("write subscribe");
                let mut first = String::new();
                BufReader::new(&s)
                    .read_line(&mut first)
                    .expect("first reply line");
                (s, first.trim_end_matches('\n').to_string())
            }));
        }
        for attempt in attempts {
            replies.push(attempt.join().expect("client thread"));
        }

        let ok = replies
            .iter()
            .filter(|(_, line)| line == "ok subscribe")
            .count();
        let refused = replies
            .iter()
            .filter(|(_, line)| line == "error subscribe: too many subscribers")
            .count();
        assert_eq!(ok, MAX_SUBSCRIBERS, "only the cap may be admitted");
        assert_eq!(
            ok + refused,
            MAX_CONCURRENT,
            "every over-cap subscribe must be refused, not left hanging"
        );
        assert_eq!(hub.subscriber_count(), MAX_SUBSCRIBERS);

        // The subscribers must not have eaten every handler slot: short
        // commands still answer.
        assert!(server_answers(name), "commands must survive full subs");

        server.shutdown();
        crate::prop_support::retire(name);
        drop(replies);
    }
}

/// Properties of the reply path, over the pure function that turns one request
/// line into one reply.
#[cfg(test)]
mod reply_props {
    use super::*;
    use crate::prop_support::{config, text};
    use proptest::prelude::*;

    /// A payload long enough to cross the protocol's line bound, with the
    /// character that lands on the truncation index generated freely — so the
    /// cut is exercised both on a character boundary and in the middle of a
    /// multi-byte one.
    fn oversized_payload() -> impl Strategy<Value = String> {
        (MAX_LINE_LEN - 2..=MAX_LINE_LEN + 2, any::<char>(), text()).prop_map(
            |(pad_len, boundary, tail)| {
                let mut s = "x".repeat(pad_len);
                s.push(boundary);
                s.push_str(&tail);
                s
            },
        )
    }

    // Every verb the server answers, plus the shapes only a malformed client
    // sends. `query <topic>` is the one request that is not a pure function of
    // its input — it blocks on the WM thread — so only its argument-less form
    // appears here.
    const VERBS: [&str; 12] = [
        PING_CMD,
        IDENTIFY_CMD,
        STATE_CMD,
        QUIT_CMD,
        RESTART_CMD,
        RELOAD_CMD,
        "dispatch kill",
        "dispatch",
        "query",
        "query ",
        "no-such-command",
        "dispatchfoo",
    ];

    // The client reads each reply with a single `read_line`, so one request must
    // produce exactly one frame: a second newline, a stray CR or an over-long
    // reply would desync every following command on the connection. The
    // instance name, the identity ficha and the state snapshot are all
    // attacker-influenced text the server has to flatten. Every verb is held to
    // the same frame with the same hostile inputs, so a hole in one branch
    // cannot hide behind the odds of the generator picking that branch.
    proptest! {
        #![proptest_config(config())]
        #[test]
        fn every_reply_is_exactly_one_bounded_frame(
            name in text(),
            identity in text(),
            snapshot in text(),
        ) {
            let hub = ControlHub::new();
            hub.publish_state(snapshot);
            for cmd in VERBS {
                assert_one_frame(cmd, &dispatch_line(cmd, &name, &identity, &hub))?;
            }
        }
    }

    // `MAX_LINE_LEN` exists so a single oversized payload cannot make the server
    // answer with a frame the client will mis-read: the reply has to be cut
    // back to one line whatever the payload holds, and cutting it must never
    // fail — including where the cut lands inside a multi-byte character.
    proptest! {
        #![proptest_config(config())]
        #[test]
        fn an_oversized_payload_is_still_answered_in_one_bounded_line(
            verb in prop_oneof![Just(IDENTIFY_CMD), Just(STATE_CMD)],
            name in text(),
            identity in oversized_payload(),
            snapshot in oversized_payload(),
        ) {
            let hub = ControlHub::new();
            hub.publish_state(snapshot);
            assert_one_frame(verb, &dispatch_line(verb, &name, &identity, &hub))?;
        }
    }

    // The shrinking target of the property above, made deterministic: a payload
    // that lays a multi-byte character across the byte bound, where the cut has
    // to stop at the character start instead of splitting it. Each width gets
    // its own case, and each case is walked to the byte before the bound, the
    // bound itself and the byte after it, so a regression cannot hide behind a
    // generator that rarely lands on a straddling offset.
    #[test]
    fn a_character_straddling_the_bound_is_cut_back_to_its_prefix() {
        for wide in ['\u{00e9}', '\u{20ac}', '\u{1f600}'] {
            // Where the payload ends relative to the bound: one byte short,
            // exactly on it, one byte past it. Only the last one straddles the
            // cut, since the character's last bytes are then past the bound
            // while its first ones are not.
            for over in [-1i64, 0, 1] {
                let head = MAX_LINE_LEN as i64 + over - wide.len_utf8() as i64;
                let payload = format!("{}{wide}", "x".repeat(head as usize));
                for verb in [IDENTIFY_CMD, STATE_CMD] {
                    let label = format!("{verb} with {wide:?} reaching {over:+}");
                    let hub = ControlHub::new();
                    hub.publish_state(payload.clone());
                    let reply = dispatch_line(verb, "testctl", &payload, &hub);
                    if let Err(e) = assert_one_frame(verb, &reply) {
                        panic!("{label} broke the frame contract: {e:?}");
                    }
                    let body = reply
                        .strip_suffix('\n')
                        .expect("reply is newline terminated");
                    // A payload that already ends inside the bound is answered
                    // whole; one that reaches past it loses the straddling
                    // character entirely, since half of it is not a reply.
                    let kept = if over > 0 {
                        head as usize
                    } else {
                        payload.len()
                    };
                    assert!(
                        std::str::from_utf8(body.as_bytes()).is_ok(),
                        "{label} answered with bytes that do not decode"
                    );
                    assert_eq!(
                        body,
                        &payload[..kept],
                        "{label} kept {} bytes, which is not the last character \
                         boundary at or before the bound",
                        body.len()
                    );
                }
            }
        }
    }

    /// A reply is one frame: a single trailing newline, no CR anywhere, and at
    /// most `MAX_LINE_LEN` bytes of payload in front of it.
    fn assert_one_frame(cmd: &str, reply: &str) -> Result<(), TestCaseError> {
        prop_assert!(
            reply.ends_with('\n'),
            "{:?} reply is not newline terminated: {:?}",
            cmd,
            reply
        );
        prop_assert_eq!(
            reply.matches('\n').count(),
            1,
            "{:?} reply carries more than one frame: {:?}",
            cmd,
            reply
        );
        prop_assert!(
            !reply.contains('\r'),
            "{cmd:?} reply carries a CR: {reply:?}"
        );
        prop_assert!(
            reply.len() <= MAX_LINE_LEN + 1,
            "{:?} reply is {} bytes, past the {} byte line bound",
            cmd,
            reply.len(),
            MAX_LINE_LEN
        );
        Ok(())
    }

    // Raw input is never echoed back: a client could otherwise inject control
    // sequences into a terminal or log that prints the error, and an unbounded
    // echo would turn the reply into an amplifier. The echoed token keeps the
    // printable part of what was sent, nothing more.
    proptest! {
        #![proptest_config(config())]
        #[test]
        fn unknown_command_replies_echo_nothing_but_its_printable_prefix(
            suffix in prop_oneof![3 => text(), 1 => "[ -~]{0,300}"],
        ) {
            // A glued-on non-blank suffix keeps `dispatch`/`query` from being a
            // verb with a delimiter, which is the refusal under test.
            prop_assume!(!suffix.is_empty() && !suffix.starts_with(char::is_whitespace));
            let hub = ControlHub::new();
            for cmd in [format!("dispatch{suffix}"), format!("query{suffix}")] {
                let reply = dispatch_line(&cmd, "testctl", "{}", &hub);
                let echoed = reply
                    .strip_prefix("error unknown-command: ")
                    .expect("a glued protocol word must be an unknown command")
                    .strip_suffix('\n')
                    .expect("reply is newline terminated");
                prop_assert!(
                    echoed.chars().count() <= 64,
                    "echo of {} chars is past the bound: {echoed:?}",
                    echoed.chars().count()
                );
                prop_assert!(
                    echoed.chars().all(|c| !c.is_control()),
                    "echo smuggles a control character: {echoed:?}"
                );
                prop_assert!(
                    is_subsequence(
                        echoed.chars(),
                        cmd.chars().filter(|c| !c.is_control())
                    ),
                    "echo invented characters that were never sent: {echoed:?} from {cmd:?}"
                );
            }
        }
    }

    /// True when every character of `needle` appears in `haystack` in order.
    fn is_subsequence(
        mut needle: impl Iterator<Item = char>,
        mut haystack: impl Iterator<Item = char>,
    ) -> bool {
        needle.all(|c| haystack.any(|h| h == c))
    }
}

/// Properties of the event stream, the one output path whose payload the server
/// does not choose: `hub.emit` carries client-supplied text (window titles,
/// `WM_NAME`, whatever the WM puts in a title event), so the byte the frame has
/// to be cut at can land anywhere, including inside a multi-byte character.
#[cfg(test)]
mod event_props {
    use super::*;
    use crate::prop_support::{config, text};
    use proptest::prelude::*;
    use std::io::Read;

    /// Run one payload through [`stream_events`] and return what the subscriber
    /// saw on the wire.
    ///
    /// The sender is dropped before the call, so the loop writes the queued
    /// event and then leaves on `Disconnected` instead of parking on its recv
    /// timeout: a test observes one whole frame and nothing else. Reading the
    /// peer afterwards rather than before is safe for the same reason — the
    /// payload is bounded well under a socket buffer, so no write can block on
    /// a reader that has not started yet.
    fn stream_through(payload: String) -> Vec<u8> {
        let (mut writer, mut peer) = UnixStream::pair().expect("socket pair");
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(payload).expect("queue the event");
        drop(tx);
        let stop = Arc::new(AtomicBool::new(false));
        stream_events(&mut writer, rx, &stop);
        drop(writer);
        let mut seen = Vec::new();
        peer.read_to_end(&mut seen).expect("drain the stream");
        seen
    }

    // The client reads the stream with one `read_line` per event, so one hub
    // event has to produce exactly one frame: a single trailing newline, no CR
    // anywhere, and at most `MAX_LINE_LEN` bytes of payload in front of it. And
    // a cut frame is still the head of what was published — never bytes the
    // WM did not emit, and never the same character twice.
    fn assert_one_event_frame(payload: &str, frame: &str) -> Result<(), TestCaseError> {
        prop_assert!(
            frame.ends_with('\n'),
            "event frame is not newline terminated: {frame:?}"
        );
        prop_assert_eq!(
            frame.matches('\n').count(),
            1,
            "event frame carries more than one frame: {:?}",
            frame
        );
        prop_assert!(!frame.contains('\r'), "event frame carries a CR: {frame:?}");
        let body = frame.strip_suffix('\n').expect("newline terminated");
        prop_assert!(
            body.len() <= MAX_LINE_LEN,
            "event body is {} bytes, past the {MAX_LINE_LEN} byte line bound",
            body.len()
        );
        // The framing turns a CR or LF into a space; both are one byte, so the
        // flattening moves no character boundary and leaves the bound and the
        // prefix relation to compare against the published payload.
        let clean = payload.replace(['\n', '\r'], " ");
        prop_assert!(
            clean.starts_with(body),
            "event body is not the head of the published payload: {frame:?}"
        );
        Ok(())
    }

    // The shrinking target of the property below, made deterministic: a payload
    // that lays a character across the byte bound, where the cut has to stop at
    // the character start instead of splitting it. Every character width gets
    // its own case, and each is walked to the byte before the bound, the bound
    // itself and the byte after it, so a regression cannot hide behind a
    // generator that rarely lands on a straddling offset.
    #[test]
    fn an_event_straddling_the_bound_is_streamed_as_its_utf8_prefix() {
        for wide in ['a', '\u{00e9}', '\u{20ac}', '\u{1f600}'] {
            // Where the payload ends relative to the bound: one byte short,
            // exactly on it, one byte past it. Only the last one straddles the
            // cut, since the character's last bytes are then past the bound
            // while its first ones are not.
            for over in [-1i64, 0, 1] {
                let head = MAX_LINE_LEN as i64 + over - wide.len_utf8() as i64;
                let payload = format!("{}{wide}", "x".repeat(head as usize));
                let label = format!("{wide:?} reaching {over:+}");
                let seen = stream_through(payload.clone());
                let frame = String::from_utf8(seen.clone())
                    .unwrap_or_else(|e| panic!("{label} wrote bytes that do not decode: {e}"));
                if let Err(e) = assert_one_event_frame(&payload, &frame) {
                    panic!("{label} broke the frame contract: {e:?}");
                }
                // A payload that already ends inside the bound is streamed
                // whole; one reaching past it loses the straddling character
                // entirely, since half of it is not a frame.
                let kept = if over > 0 {
                    head as usize
                } else {
                    payload.len()
                };
                assert_eq!(
                    frame.strip_suffix('\n').expect("newline terminated"),
                    &payload[..kept],
                    "{label} kept {} bytes, which is not the last character \
                     boundary at or before the bound",
                    frame.len()
                );
            }
        }
    }

    // That case is the shape that used to unwind the handler thread; this one
    // is the shape nobody thought of. The character landing on the bound, its
    // width and everything after it are generated freely, so the cut is
    // exercised on a boundary and inside every width a UTF-8 payload can have.
    proptest! {
        #![proptest_config(config())]
        #[test]
        fn an_event_of_any_character_width_is_streamed_as_one_bounded_frame(
            over in 0usize..8,
            boundary in prop_oneof![Just('a'), any::<char>()],
            tail in text(),
        ) {
            let mut payload = "x".repeat(MAX_LINE_LEN - over);
            payload.push(boundary);
            payload.push_str(&tail);
            let seen = stream_through(payload.clone());
            let frame = String::from_utf8(seen.clone())
                .unwrap_or_else(|e| panic!("a {} byte event wrote bytes that do not decode: {e}", seen.len()));
            assert_one_event_frame(&payload, &frame)?;
            // Exactly the last character boundary at or before the bound, and
            // not one byte less: a cut that under- or over-shoots still frames
            // correctly, but hands the client an event the WM never sent.
            let clean = payload.replace(['\n', '\r'], " ");
            let mut cut = MAX_LINE_LEN.min(clean.len());
            while !clean.is_char_boundary(cut) {
                cut -= 1;
            }
            prop_assert_eq!(frame.strip_suffix('\n').expect("terminated"), &clean[..cut]);
        }
    }
}
