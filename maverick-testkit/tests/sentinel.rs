//! SENTINEL client contracts.
//!
//! A real X11 client on its own connection observes what an application
//! observes: server and synthetic `ConfigureNotify`, effective geometry
//! changes, focus and visibility. The WM's own `DesiredState` is never the
//! authority here.

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::scenario::Scenario;
use maverick_testkit::sentinel::{Change, Profile, SentinelClient, SentinelEvent, SentinelSpec};

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
column_width = 0.5

[autostart]
commands = []
";

fn activate(scenario: &Scenario, window: u32) -> TestResult<()> {
    client::send_active_window(scenario.connection(), scenario.root(), window)?;
    scenario.wait_active(window)?;
    scenario.wait_focus(window)?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn sentinel_sees_focus_and_never_a_resize_for_camera_translation() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let left = scenario.create_managed(&ClientSpec::default())?;
    let right = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = SentinelClient::open(
        &scenario,
        &SentinelSpec {
            width: 300,
            height: 200,
            profile: Profile::ResizeSensitive,
            ..SentinelSpec::default()
        },
    )?;
    scenario.wait_managed(sentinel.window())?;
    // Settle the initial manage placement (a legitimate resize to the tile).
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();
    let resize_baseline = sentinel.synthetic_resize_work();

    sentinel.checkpoint()?;
    assert!(
        sentinel
            .events()
            .iter()
            .any(|event| matches!(event, SentinelEvent::FocusIn { .. })),
        "the client did not observe its own FocusIn"
    );

    // Focus a neighbour twice: the camera must translate the client, never
    // resize it, and every notification must agree with GetGeometry.
    for target in [left, right, left] {
        activate(&scenario, target)?;
        sentinel.checkpoint()?;
    }

    let events = &sentinel.events()[baseline..];
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SentinelEvent::FocusOut { .. })),
        "the client did not observe FocusOut when focus moved away"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            SentinelEvent::Configure {
                change: Change::Resize,
                ..
            }
        )),
        "a pure camera move was reported as a resize: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SentinelEvent::Divergence { .. })),
        "notified geometry diverged from the server's geometry: {events:?}"
    );
    assert_eq!(
        sentinel.synthetic_resize_work(),
        resize_baseline,
        "resize-sensitive work was charged without a dimension change"
    );
    assert_eq!(sentinel.checkpoints(), 5);
    assert!(sentinel.last_boundary().is_some());
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn sentinel_configure_request_is_answered_and_observed() -> TestResult<()> {
    let scenario = Scenario::start(CONFIG)?;
    let mut sentinel = SentinelClient::open(
        &scenario,
        &SentinelSpec {
            width: 300,
            height: 200,
            ..SentinelSpec::default()
        },
    )?;
    scenario.wait_managed(sentinel.window())?;
    let before = sentinel.observe()?;

    let baseline = sentinel.events().len();
    sentinel.request_configure(Some(20), Some(30), Some(240), Some(160))?;
    let events = sentinel.checkpoint()?;
    let after = sentinel.observe()?;
    // ICCCM requires the WM to answer a ConfigureRequest either by applying it
    // or by a synthetic ConfigureNotify; silence is the contract violation.
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SentinelEvent::Configure { .. })),
        "the WM did not answer the ConfigureRequest: {events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, SentinelEvent::Divergence { .. })),
        "a ConfigureRequest left notification and observation inconsistent"
    );
    let _ = (before, after, baseline);
    Ok(())
}

const STILLPOINT_CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
column_width = 0.2
stillpoint = true

[autostart]
commands = []
";

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn stillpoint_keeps_the_client_still_between_visible_columns() -> TestResult<()> {
    let scenario = Scenario::start(STILLPOINT_CONFIG)?;
    let left = scenario.create_managed(&ClientSpec::default())?;
    let right = scenario.create_managed(&ClientSpec::default())?;
    let mut sentinel = SentinelClient::open(&scenario, &SentinelSpec::default())?;
    scenario.wait_managed(sentinel.window())?;
    activate(&scenario, sentinel.window())?;
    sentinel.checkpoint()?;
    let baseline = sentinel.events().len();

    // The first column is full width by construction, but `right` and the
    // sentinel are two adjacent 0.2-width columns. Once the camera settles on
    // the sentinel both are visible, so every later focus move must keep it.
    let targets = [right, sentinel.window(), right, sentinel.window()];
    for target in targets {
        activate(&scenario, target)?;
        sentinel.checkpoint()?;
    }
    let _ = left;

    let events = &sentinel.events()[baseline..];
    assert!(
        !events.iter().any(|event| matches!(
            event,
            SentinelEvent::Configure {
                change: Change::Translation | Change::Resize | Change::Border,
                ..
            }
        )),
        "STILLPOINT moved the camera for an already visible column: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SentinelEvent::Divergence { .. })),
        "notification and observation diverged: {events:?}"
    );
    Ok(())
}
