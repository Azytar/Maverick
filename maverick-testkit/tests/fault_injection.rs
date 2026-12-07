//! Real fault injection against a fault-enabled window manager binary.
//!
//! These tests need a binary built with `--features fault-injection`; the path
//! comes from `MAVERICK_FAULT_WM` or defaults to
//! `target/fault-injection/release/maverick`. They are `#[ignore]` because they
//! start Xvfb and a release binary, like the other native X11 suites.
//!
//! Each case states what the direct re-exec can and cannot recover. A crash
//! before X11 ownership is released leaves a session that a cold start can
//! adopt; a crash after the teardown has no surviving supervisor, so the layout
//! snapshot cannot be used and is discarded by the next instance.

use std::path::PathBuf;
use std::time::Duration;

use maverick_testkit::client::{ClientSpec, TestResult};
use maverick_testkit::fault::{FaultAction, FaultPlan, FaultPoint};
use maverick_testkit::oracle;
use maverick_testkit::scenario::Scenario;
use maverick_testkit::Deadline;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
view_count = 3
gaps_outer = 8
gaps_inner = 4

[autostart]
commands = []

[[keybindings]]
key = \"Mod4+Shift+r\"
action = \"restart\"
";

const SUPER_L: u32 = 0xffeb;
const SHIFT_L: u32 = 0xffe1;
const RESTART: &[u32] = &[SUPER_L, SHIFT_L, b'r' as u32];
const EXIT_BUDGET: Duration = Duration::from_secs(5);

fn fault_wm() -> PathBuf {
    std::env::var_os("MAVERICK_FAULT_WM")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../target/fault-injection/release/maverick")
        })
}

fn scenario_with(plan: &FaultPlan) -> TestResult<Scenario> {
    let spec = plan.specification();
    Scenario::start_with_env(
        fault_wm(),
        Default::default(),
        CONFIG,
        &[(maverick_testkit::fault::FAULT_ENV, spec.as_str())],
    )
}

fn managed(scenario: &Scenario) -> TestResult<u32> {
    scenario.create_managed(&ClientSpec {
        x: 40,
        y: 40,
        width: 400,
        height: 300,
        ..ClientSpec::default()
    })
}

fn wait_for_exit(scenario: &mut Scenario) -> i32 {
    let status = scenario
        .wm_mut()
        .wait_until(Deadline::new(EXIT_BUDGET))
        .expect("wait for the window manager")
        .expect("the injected fault ended the window manager");
    status.code().expect("an ordinary exit status")
}

/// Wait, bounded, for the released instance's EWMH ownership to disappear.
///
/// The property is deleted by the exiting process, so observing it is
/// asynchronous even after the process has been reaped; a single immediate read
/// would be a race, and treating a stale property as ownership would be wrong in
/// the other direction.
fn wait_without_wm(scenario: &Scenario) -> TestResult<()> {
    let root = scenario.root();
    scenario.wait("the released instance leaves no WM behind", |connection| {
        Ok(if oracle::wm_present(connection, root)? {
            None
        } else {
            Some(())
        })
    })
}

/// Start a cold instance on the same server and prove it is actually managing.
///
/// A supporting-check property or a familiar XID is not proof: the dead
/// instance's EWMH properties can outlive it, and the server reuses XIDs. A
/// window created after the launch can only enter `_NET_CLIENT_LIST` if a live
/// window manager puts it there.
fn cold_recovery(scenario: &mut Scenario) -> TestResult<maverick_testkit::ProcessGuard> {
    let recovery =
        scenario
            .laboratory()
            .launch_wm_with(&fault_wm(), scenario.config_path(), &[], &[])?;
    scenario.create_managed(&ClientSpec {
        x: 300,
        y: 200,
        width: 120,
        height: 90,
        ..ClientSpec::default()
    })?;
    Ok(recovery)
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary built with fault-injection"]
fn a_fault_before_persisting_the_snapshot_leaves_no_snapshot_and_recovers_cold() -> TestResult<()> {
    let plan = FaultPlan::new().with(FaultPoint::BeforeSnapshotPersist, FaultAction::Exit(70));
    let mut scenario = scenario_with(&plan)?;
    let window = managed(&scenario)?;

    scenario.chord(RESTART)?;
    assert_eq!(wait_for_exit(&mut scenario), 70);
    assert!(
        oracle::property_cardinals(scenario.connection(), scenario.root(), b"_MAVERICK_RESTART")?
            .is_empty(),
        "the fault fired after the snapshot was written"
    );
    assert!(
        oracle::exists(scenario.connection(), window)?,
        "the client did not survive the window manager"
    );

    let _recovery = cold_recovery(&mut scenario)?;
    let session = scenario.session()?;
    assert!(
        session.clients.contains(&window),
        "the cold instance did not adopt the surviving client: {session:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary built with fault-injection"]
fn a_fault_after_persisting_the_snapshot_keeps_it_but_the_next_instance_discards_it(
) -> TestResult<()> {
    let plan = FaultPlan::new().with(FaultPoint::AfterSnapshotPersist, FaultAction::Exit(71));
    let mut scenario = scenario_with(&plan)?;
    let window = managed(&scenario)?;

    scenario.chord(RESTART)?;
    assert_eq!(wait_for_exit(&mut scenario), 71);
    assert!(
        !oracle::property_cardinals(scenario.connection(), scenario.root(), b"_MAVERICK_RESTART")?
            .is_empty(),
        "the snapshot was not written before the fault"
    );

    let _recovery = cold_recovery(&mut scenario)?;
    // The handoff marker belongs to the re-exec, and no re-exec happened. The
    // new instance therefore cannot attribute the snapshot to itself and
    // deletes it rather than adopting a layout it did not come from.
    assert!(
        oracle::property_cardinals(scenario.connection(), scenario.root(), b"_MAVERICK_RESTART")?
            .is_empty(),
        "an unattributed snapshot survived into the next instance"
    );
    let session = scenario.session()?;
    assert!(session.clients.contains(&window));
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary built with fault-injection"]
fn a_fault_after_x11_release_leaves_no_window_manager() -> TestResult<()> {
    let plan = FaultPlan::new().with(FaultPoint::AfterX11Release, FaultAction::Exit(75));
    let mut scenario = scenario_with(&plan)?;
    let window = managed(&scenario)?;

    scenario.chord(RESTART)?;
    assert_eq!(wait_for_exit(&mut scenario), 75);
    wait_without_wm(&scenario)?;
    assert!(
        oracle::exists(scenario.connection(), window)?,
        "the client did not survive the window manager"
    );

    let _recovery = cold_recovery(&mut scenario)?;
    let check_after = scenario.supporting_check()?;
    assert!(check_after.is_some());
    // The XID may be the one the previous connection used: the server reuses
    // ids once the old resources are gone. Liveness was proven by the managed
    // probe in `cold_recovery`, not by comparing ids.
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary built with fault-injection"]
fn a_fault_just_before_exec_has_already_spent_the_session() -> TestResult<()> {
    let plan = FaultPlan::new().with(FaultPoint::BeforeExec, FaultAction::Exit(76));
    let mut scenario = scenario_with(&plan)?;
    let window = managed(&scenario)?;

    scenario.chord(RESTART)?;
    assert_eq!(wait_for_exit(&mut scenario), 76);
    // The X11 ownership, control socket and identity record were released
    // before this point; nothing in the direct design can put them back.
    wait_without_wm(&scenario)?;

    let _recovery = cold_recovery(&mut scenario)?;
    let session = scenario.session()?;
    assert!(session.clients.contains(&window));
    Ok(())
}
