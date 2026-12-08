//! Negative controls for SENTINEL and the X11 oracle.
//!
//! A detector that cannot fail is not evidence. Each test injects one
//! known-wrong condition and proves the observation rejects it instead of
//! reporting success. These are controls on the *instrument*, not product
//! scenarios.

use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use maverick_testkit::sentinel::{Change, SentinelClient, SentinelEvent, SentinelSpec};
use maverick_testkit::{Deadline, WaitError};
use x11rb::protocol::xproto::{AtomEnum, PropMode};
use x11rb::wrapper::ConnectionExt as _;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 2

[autostart]
commands = []
";

/// Short budget for controls: long enough to prove a probe keeps answering
/// "no", short enough to keep the suite fast.
const CONTROL_BUDGET: Duration = Duration::from_millis(250);

fn managed(scenario: &Scenario) -> TestResult<u32> {
    scenario.create_managed(&ClientSpec::default())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn an_omitted_focus_is_not_accepted_as_observed() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    // A client on an inactive View is managed but was never activated.
    scenario.switch_view(2)?;
    let hidden = managed(&scenario)?;
    scenario.switch_view(1)?;
    let visible = managed(&scenario)?;
    client::send_active_window(scenario.connection(), scenario.root(), visible)?;
    scenario.wait_active(visible)?;
    scenario.wait_focus(visible)?;

    assert_ne!(scenario.active()?, Some(hidden));
    assert_ne!(scenario.focus()?, hidden);

    // The oracle's completion predicate (active AND real focus) never answers
    // for a window that was not focused, and the wait is bounded rather than
    // optimistic.
    let outcome = Deadline::new(CONTROL_BUDGET).poll(
        "omitted focus is observed",
        || -> TestResult<Option<()>> {
            Ok(
                if scenario.active()? == Some(hidden) && scenario.focus()? == hidden {
                    Some(())
                } else {
                    None
                },
            )
        },
    );
    assert!(
        matches!(outcome, Err(WaitError::Timeout(_))),
        "the oracle accepted a focus that never happened: {outcome:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn an_incorrect_ewmh_publication_is_not_trusted_alone() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let real = managed(&scenario)?;
    let bogus = managed(&scenario)?;
    client::send_active_window(scenario.connection(), scenario.root(), real)?;
    scenario.wait_active(real)?;
    scenario.wait_focus(real)?;

    // Publish a wrong active window directly, without asking the WM to focus
    // it. The property alone now lies about the real input focus.
    let active = scenario.atom(b"_NET_ACTIVE_WINDOW")?;
    scenario
        .connection()
        .change_property32(
            PropMode::REPLACE,
            scenario.root(),
            active,
            AtomEnum::WINDOW,
            &[bogus],
        )?
        .check()?;
    scenario.round_trip()?;

    assert_eq!(scenario.active()?, Some(bogus));
    assert_eq!(scenario.focus()?, real);
    assert!(
        !(scenario.active()? == Some(bogus) && scenario.focus()? == bogus),
        "the completion predicate accepted a published but unfocused window"
    );

    // The published stacking/membership snapshot stays self-consistent while
    // the active window is wrong, which is exactly why active is checked
    // against GetInputFocus instead of being accepted on its own.
    let snapshot = scenario.snapshot()?;
    assert!(snapshot.consistent(), "the EWMH stacking snapshot is torn");
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn geometry_that_was_requested_but_not_applied_is_visible_as_such() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let mut sentinel = SentinelClient::open(&scenario, &SentinelSpec::default())?;
    scenario.wait_managed(sentinel.window())?;
    let before = sentinel.observe()?;

    sentinel.request_configure(Some(10), Some(10), Some(500), Some(400))?;
    sentinel.checkpoint()?;
    let after = sentinel.observe()?;

    // A tiled client does not own its geometry: the WM may answer without
    // applying the requested size. The oracle must compare the request with
    // GetGeometry, not assume that a request implies an effect.
    assert_eq!(
        (after.width, after.height),
        (before.width, before.height),
        "this control requires the WM to keep the tiled size"
    );
    assert_ne!(
        (after.width, after.height),
        (500, 400),
        "the requested geometry was applied; the control is inconclusive"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn an_unexpected_resize_is_classified_as_a_resize() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let mut sentinel = SentinelClient::open(&scenario, &SentinelSpec::default())?;
    scenario.wait_managed(sentinel.window())?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();

    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(
        scenario.connection(),
        scenario.root(),
        sentinel.window(),
        1,
        fullscreen,
        None,
    )?;
    scenario.wait("fullscreen is published", |connection| {
        Ok(
            if oracle::state_atoms(connection, sentinel.window())?.contains(&fullscreen) {
                Some(())
            } else {
                None
            },
        )
    })?;
    sentinel.checkpoint()?;

    let events = &sentinel.events()[baseline..];
    assert!(
        events.iter().any(|event| matches!(
            event,
            SentinelEvent::Configure {
                change: Change::Resize,
                ..
            }
        )),
        "a real resize was not classified as one: {events:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn events_of_another_client_are_not_attributed_to_the_sentinel() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let mut sentinel = SentinelClient::open(&scenario, &SentinelSpec::default())?;
    let other = managed(&scenario)?;
    scenario.wait_managed(sentinel.window())?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();
    let other_before = oracle::geometry(scenario.connection(), other)?;

    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(
        scenario.connection(),
        scenario.root(),
        other,
        1,
        fullscreen,
        None,
    )?;
    scenario.wait("the other client is fullscreen", |connection| {
        let reply = oracle::geometry(connection, other)?;
        Ok(if (reply.width, reply.height) == (800, 600) {
            Some(())
        } else {
            None
        })
    })?;
    sentinel.checkpoint()?;

    let other_after = oracle::geometry(scenario.connection(), other)?;
    assert_ne!(
        (other_before.width, other_before.height),
        (other_after.width, other_after.height),
        "the other client did not actually change"
    );
    let events = &sentinel.events()[baseline..];
    assert!(
        !events.iter().any(|event| matches!(
            event,
            SentinelEvent::Configure {
                change: Change::Resize,
                ..
            }
        )),
        "another client's resize was attributed to the sentinel: {events:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn a_checkpoint_does_not_contain_work_that_happens_after_its_barrier() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let mut sentinel = SentinelClient::open(&scenario, &SentinelSpec::default())?;
    scenario.wait_managed(sentinel.window())?;
    sentinel.checkpoint()?;

    // Barrier first, action second: the work belongs to the next interval.
    let before_action = sentinel.checkpoint()?;
    assert!(
        !before_action.iter().any(|event| matches!(
            event,
            SentinelEvent::Configure {
                change: Change::Resize,
                ..
            }
        )),
        "a checkpoint taken before the action already contained its resize"
    );

    let fullscreen = scenario.atom(b"_NET_WM_STATE_FULLSCREEN")?;
    client::send_wm_state(
        scenario.connection(),
        scenario.root(),
        sentinel.window(),
        1,
        fullscreen,
        None,
    )?;
    scenario.wait("fullscreen is published", |connection| {
        Ok(
            if oracle::state_atoms(connection, sentinel.window())?.contains(&fullscreen) {
                Some(())
            } else {
                None
            },
        )
    })?;
    let after_action = sentinel.checkpoint()?;
    assert!(
        after_action.iter().any(|event| matches!(
            event,
            SentinelEvent::Configure {
                change: Change::Resize,
                ..
            }
        )),
        "the interval after the barrier did not contain the resize: {after_action:?}"
    );
    Ok(())
}
