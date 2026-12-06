//! The laboratory itself: an isolated server, a real handshake, and cleanup.
//!
//! Ignored by default so the offline suite never needs Xvfb; the X11 suite runs
//! it with `--ignored`.

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::X11Laboratory;
use x11rb::connection::Connection;

#[test]
#[ignore = "requires Xvfb"]
fn the_laboratory_hands_out_an_isolated_display() -> TestResult<()> {
    let laboratory = X11Laboratory::start()?;
    assert!(
        laboratory.display().starts_with(':'),
        "display was not a private X display: {}",
        laboratory.display()
    );
    let connection = laboratory.connect()?;
    let root = connection.setup().roots[laboratory.screen()].root;
    let window = client::create_client(&connection, root, &ClientSpec::default())?;
    assert!(oracle::mapped(&connection, window)?);
    let geometry = oracle::geometry(&connection, window)?;
    assert_eq!((geometry.width, geometry.height), (400, 300));
    Ok(())
}

#[test]
#[ignore = "requires Xvfb"]
fn two_laboratories_do_not_share_a_display() -> TestResult<()> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let first = X11Laboratory::start()?;
    let second = X11Laboratory::start()?;
    assert_ne!(first.display(), second.display());
    let first_connection = first.connect()?;
    let second_connection = second.connect()?;
    let first_root = first_connection.setup().roots[first.screen()].root;
    let second_root = second_connection.setup().roots[second.screen()].root;

    // A property written on one server must be invisible on the other. Root
    // window ids are per-server and coincidentally equal, so they are not the
    // isolation evidence.
    let first_marker = first_connection
        .intern_atom(false, b"MAVERICK_TEST_ISOLATION")?
        .reply()?
        .atom;
    let second_marker = second_connection
        .intern_atom(false, b"MAVERICK_TEST_ISOLATION")?
        .reply()?
        .atom;
    first_connection
        .change_property8(
            PropMode::REPLACE,
            first_root,
            first_marker,
            AtomEnum::STRING,
            b"first-server",
        )?
        .check()?;
    let observed = second_connection
        .get_property(false, second_root, second_marker, AtomEnum::STRING, 0, 16)?
        .reply()?;
    assert!(
        observed.value.is_empty(),
        "the second server saw a property written on the first"
    );
    Ok(())
}
