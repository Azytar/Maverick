use maverick_x11::XConn;

/// Why the window manager is shutting down. Only [`Self::XConnectionLost`] may
/// skip the X half; every variant runs the local half.
///
/// The variant is a statement about the *session*, not about which half happened
/// to succeed: it becomes the trace header's `end=`, so it is the thing a reader
/// of that file has to be told. What the X half actually managed is derived from
/// the connection rather than from this, and the two can only ever agree — see
/// [`super::trace::TraceEnd`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownReason {
    /// The window manager was asked to stop: a signal,
    /// a keybind, or a `restart` about to `exec`.
    Clean,
    /// The X server went away first. Every X request from here on fails, so
    /// there is nothing to release and nothing to release it with.
    XConnectionLost,
}

/// Whether the X half of a shutdown may run.
///
/// Two things have to be true, and neither implies the other:
///
/// - the reason is not [`ShutdownReason::XConnectionLost`], which is the caller
///   saying the session ended *because* the X server went away. That statement
///   outranks anything the connection might report: a shutdown that ignored it
///   and issued requests anyway would be trusting a liveness check over the
///   event that produced the shutdown in the first place.
/// - the connection is still usable, because a request on a dead one does not
///   report that it failed. It reaches the server that is not there, returns
///   success, and leaves the connection in a state where libX11's I/O error
///   handler ends the process without unwinding — at the next operation that
///   waits for a reply, or at the display's close — which is after the local
///   half would have run.
///
/// The local half is not in this table because it has no condition: it runs
/// every time.
pub(crate) const fn runs_x_half(reason: ShutdownReason, x_live: bool) -> bool {
    matches!(reason, ShutdownReason::Clean) && x_live
}

/// Borrow of the X connection that exists only while it is usable.
///
/// Constructed only by [`LiveX::acquire`], the one place that asks the
/// connection whether it still works. Holding a `&LiveX` is therefore the
/// permission to issue an X request, and there is no other way to obtain one.
///
/// This is what makes "cannot be called with a dead connection" a property of
/// the types rather than of a review: the window manager's X half of a shutdown
/// takes one, and a `None` from `acquire` is the only alternative — which is the
/// local half, alone.
pub(crate) struct LiveX<'a> {
    conn: &'a XConn,
}

impl<'a> LiveX<'a> {
    /// Borrow the connection if it can still carry a request, or `None` if it
    /// cannot.
    ///
    /// `has_error` is the connection's own record of having failed, so this asks
    /// the object that would have to work rather than assuming. It is the same
    /// state the event loop ends on, which is what makes the answer stable: by
    /// the time a shutdown runs, a lost connection has already been observed
    /// through the event queue.
    pub(crate) fn acquire(conn: &'a XConn) -> Option<Self> {
        conn.has_error().is_none().then_some(LiveX { conn })
    }

    /// The connection this borrow was taken from. Every X request in the
    /// shutdown goes through here rather than through the window manager's own
    /// handle, so the request and the proof it was safe to issue are the same
    /// object and cannot drift apart.
    pub(crate) fn conn(&self) -> &XConn {
        self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_x_half_runs_only_for_a_clean_exit_over_a_live_connection() {
        let cases = [
            // asked to stop, server still there: the normal case.
            (ShutdownReason::Clean, true, true),
            // asked to stop, but the server died first: the `flush` that used to
            // abort the whole teardown is never reached.
            (ShutdownReason::Clean, false, false),
            // The caller says the server is gone. A connection that still
            // answers `has_error` is not asked to.
            (ShutdownReason::XConnectionLost, true, false),
            // Both agree.
            (ShutdownReason::XConnectionLost, false, false),
        ];
        for (reason, live, expected) in cases {
            assert_eq!(
                runs_x_half(reason, live),
                expected,
                "{reason:?} over a {} connection",
                if live { "live" } else { "dead" }
            );
        }
    }

    /// A working connection can be borrowed, and borrowing it is the only way
    /// the X half of a shutdown is reached.
    ///
    /// Needs a real X server, so it reads the one the environment provides and
    /// says so when there is none rather than passing vacuously — an
    /// `acquire` that always returned `None` would be caught by this wherever a
    /// display exists, and the one branch no test here can reach is the
    /// *refused* one, which is covered end to end by
    /// `tests/xephyr-disconnect.sh` instead.
    #[test]
    fn a_working_connection_can_be_borrowed() {
        let Ok((_dpy, conn, _screen)) = maverick_x11::open_x() else {
            eprintln!("no X display: the borrow of a live connection is not covered here");
            return;
        };
        assert!(
            LiveX::acquire(&conn).is_some(),
            "a connection that just opened must be borrowable: the X half of a \
             shutdown is unreachable without this"
        );
    }
}
