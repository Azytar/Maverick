//! What a *synchronous* Xlib request that fails does to this connection.
//!
//! The outcome is the interesting part, and it is not something to assert from
//! inside the process that suffers it: libXlib reports an I/O error and runs its
//! default per-display exit callback, which calls `exit(1)`. The probe therefore
//! runs in a *child* process and the test asserts on the child's exit status and
//! stderr ordering.
//!
//! It is worth pinning: it is why no Xlib request on this connection may be
//! relied upon to fail gracefully, and why the answer to a libXlib I/O error can
//! only be to stop using the connection rather than to try to recover it.
//!
//! # Running
//!
//! ```text
//! Xvfb :91 -screen 0 1280x800x24 &
//! DISPLAY=:91 cargo test -p maverick-x11 --test io_error_scope -- --ignored
//! ```
//! Without a display the test is ignored, and fails if run anyway, with a
//! printed note.
//!
//! # Related
//!
//! `x_error_signal.rs` measures the milder half — an *asynchronous* failure is
//! never delivered to the error handler at all, so a caller must not branch on
//! `take_x_error` answering `None`.

use std::os::raw::{c_int, c_uint, c_ulong};
use std::process::Command;

use maverick_x11::{Display, XDisplay};

const NO_SUCH_WINDOW: c_ulong = 0x7fff_ffff;

/// Set on the child so it performs the probe instead of spawning a grandchild.
const CHILD_ENV: &str = "MAVERICK_X11_IO_ERROR_PROBE";

/// `int (*XIOErrorHandler)(Display *)` is the signature libX11 declares.
type XIOErrorHandler = Option<unsafe extern "C" fn(*mut Display) -> c_int>;

#[link(name = "X11")]
extern "C" {
    fn XSetIOErrorHandler(handler: XIOErrorHandler) -> XIOErrorHandler;
    fn XGetGeometry(
        dpy: *mut Display,
        drawable: c_ulong,
        root_return: *mut c_ulong,
        x: *mut c_int,
        y: *mut c_int,
        width: *mut c_uint,
        height: *mut c_uint,
        border_width: *mut c_uint,
        depth: *mut c_uint,
    ) -> c_int;
}

/// Records that libXlib asked, without exiting, so the child reaches the
/// default exit callback that runs afterwards.
///
/// # Safety
/// `extern "C"` ABI, this signature, and mapped for the process: Xlib calls it
/// from `_XIOError` on the stack that is unwinding out of a failed socket read.
unsafe extern "C" fn note_io_error(_dpy: *mut Display) -> c_int {
    eprintln!("PROBE: libXlib reported an I/O error");
    0
}

/// The probe: provoke a synchronous failure on the connection. Runs in the
/// child; nothing after the request may be assumed to work.
fn probe(dpy: &XDisplay) {
    // SAFETY: a non-capturing `extern "C"` fn item with the signature libX11
    // declares, mapped for the process lifetime, which is as long as it can be
    // called. The default exit callback stays installed on the display.
    unsafe { XSetIOErrorHandler(Some(note_io_error)) };

    let (mut r, mut x, mut y, mut w, mut h, mut bw, mut d) = (0, 0, 0, 0, 0, 0, 0);
    // SAFETY: `dpy.as_ptr()` is a live `Display*` and every out-parameter is the
    // address of a live local that `XGetGeometry` writes through. The drawable
    // does not exist, so the server answers with an error where a reply was
    // expected — which is what leaves libXlib unable to find its reply.
    unsafe {
        XGetGeometry(
            dpy.as_ptr(),
            NO_SUCH_WINDOW,
            &mut r,
            &mut x,
            &mut y,
            &mut w,
            &mut h,
            &mut bw,
            &mut d,
        )
    };
    eprintln!("PROBE: the request returned");
}

#[test]
#[ignore = "requires an X11 laboratory (cargo xtask test x11)"]
fn a_synchronous_failing_request_exits_via_the_default_io_handler() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let (dpy, _conn, _screen) = maverick_x11::open_x().expect("a live X display");
        eprintln!("PROBE: open_x connected");
        probe(&dpy);
        return;
    }

    // Prove the child can even get a display, so a laboratory failure is
    // unambiguous and is not mistaken for the expected exit.
    maverick_x11::open_x()
        .expect("X11 laboratory required: no display (run `cargo xtask test x11`)");

    let output = Command::new(std::env::current_exe().expect("this test binary"))
        .arg("--nocapture")
        .arg("--ignored")
        .arg("--exact")
        .arg("a_synchronous_failing_request_exits_via_the_default_io_handler")
        .arg("--test-threads=1")
        .env(CHILD_ENV, "1")
        .output()
        .expect("the child probe ran");

    let stderr = String::from_utf8_lossy(&output.stderr);
    let (before_report, after_report) = stderr
        .split_once("PROBE: libXlib reported an I/O error")
        .unwrap_or_else(|| panic!("missing I/O report: {stderr}"));
    assert!(
        before_report.contains("PROBE: open_x connected"),
        "{stderr}"
    );
    assert!(
        !after_report.contains("PROBE: the request returned"),
        "{stderr}"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "the default I/O handler should exit(1): {stderr}"
    );
}
