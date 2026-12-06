//! Calibration of the request accounting against a real X server.
//!
//! Each case issues a request whose count is known independently from the
//! workload itself, then asserts what the wrapper observed. The point is not
//! only that the totals match: it is that the *categories* do, so a report can
//! say which requests had replies, which were grouped, which were waited on and
//! which were checked synchronously.
//!
//! What is deliberately asserted as a limit rather than a number:
//!
//! * `extension_information` is counted as a call, but the `QueryExtension`
//!   request it may issue internally goes through the inner connection and is
//!   not counted as wire traffic;
//! * a wait is counted when invoked; whether it blocked is not observable here
//!   (libxcb owns the reply queue and offers no non-destructive readiness
//!   query through x11rb);
//! * sequence span can exceed the counted requests when libX11 or x11rb send
//!   something outside the wrapper. The test asserts the span is at least the
//!   counted requests, never equality.
//!
//! # Running
//!
//! The display-dependent tests are `#[ignore]`d so the offline suite reports
//! them as ignored rather than passed:
//!
//! ```text
//! Xvfb :91 -screen 0 800x600x24 &
//! DISPLAY=:91 cargo test -p maverick-x11 --features request-accounting \
//!     --test request_accounting -- --ignored
//! ```

#![cfg(feature = "request-accounting")]

use maverick_x11::{accounting::Counters, open_x};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, WindowClass,
};

/// A window id no client can hold, so the server rejects requests naming it.
const NO_SUCH_WINDOW: u32 = 0x7fff_ffff;

fn open() -> (maverick_x11::XDisplay, maverick_x11::XConn) {
    let (dpy, conn, _screen) =
        open_x().unwrap_or_else(|e| panic!("laboratory display required: {e}"));
    (dpy, conn)
}

fn make_window(conn: &maverick_x11::XConn, root: u32) -> u32 {
    let win = conn.generate_id().expect("window id");
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        40,
        30,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    )
    .expect("create_window");
    win
}

fn requests(c: &Counters) -> u64 {
    c.requests()
}

#[test]
#[ignore = "needs an X display; run with --ignored in a laboratory"]
fn a_void_request_and_a_reply_request_land_in_their_own_categories() {
    let (_dpy, conn) = open();
    let root = conn.setup().roots[0].root;
    conn.reset_counters();

    let win = make_window(&conn, root);
    let after_void = conn.counters();
    assert_eq!(
        after_void.send_without_reply, 1,
        "create_window has no reply"
    );
    assert_eq!(after_void.send_with_reply, 0);
    assert_eq!(after_void.waits_with_reply, 0, "sending is not waiting");
    let create_slot = after_void
        .major
        .get(&1)
        .expect("core opcode 1 = CreateWindow");
    assert_eq!(create_slot.without_reply, 1);
    assert_eq!(create_slot.with_reply, 0);

    let geom = conn.get_geometry(win).expect("get_geometry");
    assert_eq!(
        conn.counters().waits_with_reply,
        0,
        "a cookie is not a wait"
    );
    let reply = geom.reply().expect("geometry reply");
    assert_eq!(reply.width, 40);
    let after_reply = conn.counters();
    assert_eq!(after_reply.send_with_reply, 1);
    assert_eq!(after_reply.waits_with_reply, 1);
    assert_eq!(requests(&after_reply) - requests(&after_void), 1);

    conn.destroy_window(win).expect("destroy");
}

#[test]
#[ignore = "needs an X display; run with --ignored in a laboratory"]
fn grouped_requests_are_counted_individually_and_waited_for_once() {
    let (_dpy, conn) = open();
    let root = conn.setup().roots[0].root;
    conn.reset_counters();

    let windows: Vec<u32> = (0..4).map(|_| make_window(&conn, root)).collect();
    let after_group = conn.counters();
    assert_eq!(after_group.send_without_reply, 4, "four grouped requests");
    assert_eq!(after_group.waits_with_reply, 0, "nothing was waited on yet");

    // Deferred waits: the cookies are taken after more requests were queued.
    let cookies: Vec<_> = windows
        .iter()
        .map(|&w| conn.get_geometry(w).expect("get_geometry"))
        .collect();
    assert_eq!(conn.counters().waits_with_reply, 0);
    for cookie in cookies {
        cookie.reply().expect("deferred reply");
    }
    let after_waits = conn.counters();
    assert_eq!(after_waits.send_with_reply, 4);
    assert_eq!(after_waits.waits_with_reply, 4);

    for w in windows {
        conn.destroy_window(w).expect("destroy");
    }
}

#[test]
#[ignore = "needs an X display; run with --ignored in a laboratory"]
fn synchronous_error_check_is_a_check_not_a_wait() {
    let (_dpy, conn) = open();
    conn.reset_counters();

    let cookie = conn
        .configure_window(NO_SUCH_WINDOW, &ConfigureWindowAux::new().x(1))
        .expect("configure_window send");
    let error = cookie.check().expect_err("a dead window must be rejected");
    assert!(format!("{error:?}").contains("BadWindow") || format!("{error:?}").contains("Window"));

    let counters = conn.counters();
    assert_eq!(counters.checks, 1, "check() is the synchronous error check");
    assert_eq!(
        counters.waits_with_reply, 0,
        "a void check is not a reply wait"
    );
    assert_eq!(counters.send_without_reply, 1);
}

#[test]
#[ignore = "needs an X display; run with --ignored in a laboratory"]
fn flush_is_counted_and_extension_queries_are_only_calls() {
    let (_dpy, conn) = open();
    conn.reset_counters();

    conn.flush().expect("flush");
    assert_eq!(conn.counters().flushes, 1);

    let before = conn.counters();
    let info = conn
        .extension_information("RANDR")
        .expect("extension query");
    assert!(info.is_some(), "RANDR is needed by this WM");
    let after = conn.counters();
    assert_eq!(
        after.extension_information_calls - before.extension_information_calls,
        1,
        "the call is counted"
    );
    // Whether the internal QueryExtension was already cached is a property of
    // the connection's history, so the test does not require a wire count for
    // it. It documents the boundary: the request is sent by the inner
    // connection, not by the wrapper.
}

#[test]
#[ignore = "needs an X display; run with --ignored in a laboratory"]
fn dismissing_a_cookie_is_counted_and_sequence_span_covers_every_request() {
    let (_dpy, conn) = open();
    let root = conn.setup().roots[0].root;
    conn.reset_counters();

    let cookie = conn.get_geometry(root).expect("get_geometry");
    cookie.discard_reply_and_errors();
    assert_eq!(conn.counters().discards, 1);

    let counters = conn.counters();
    assert!(
        counters.sequence_span() >= requests(&counters),
        "sequence span {} cannot be smaller than {} counted requests",
        counters.sequence_span(),
        requests(&counters)
    );
    assert_eq!(
        counters.unobserved_in_span(),
        counters.sequence_span() - counters.requests()
    );
}
