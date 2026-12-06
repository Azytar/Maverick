//! Native replacement for `tests/xvfb-stacking.py` + `tests/stacking-probe.c`.
//!
//! Every observation comes from the X server through [`oracle`]: `QueryTree`
//! for the real stack, `GetInputFocus` for focus, `GetGeometry` for geometry,
//! root properties for published EWMH state, and `GetImage` for the dock pixel.
//! The window manager is a release binary in its own Xvfb, never the developer's
//! session.
//!
//! Ignored by default so the offline suite needs no Xvfb; the X11 suite runs it
//! with `--ignored --test-threads=1`.

use std::thread;
use std::time::Duration;

use maverick_testkit::client::{self, ClientSpec, TestResult};
use maverick_testkit::oracle::{self, StackSnapshot};
use maverick_testkit::x11::release_wm_binary;
use maverick_testkit::{Deadline, ProcessGuard, WaitError, X11Laboratory};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, ConnectionExt, Window};

const SUPER_L: u32 = 0xffeb;
const SETTLE: Duration = Duration::from_millis(300);
const WAIT_BUDGET: Duration = Duration::from_secs(10);
const DOCK_HEIGHT: u16 = 24;
const SCREEN_WIDTH: u16 = 800;
const SCREEN_HEIGHT: u16 = 600;

const CONFIG: &str = "\
[general]
focus_mouse = false
warp_cursor = false
honor_initial_state = true

[autostart]
commands = []

[[keybindings]]
key = \"Mod4+h\"
action = \"focus:left\"

[[keybindings]]
key = \"Mod4+l\"
action = \"focus:right\"

[[keybindings]]
key = \"Mod4+1\"
action = \"view:1\"

[[keybindings]]
key = \"Mod4+2\"
action = \"view:2\"

[[keybindings]]
key = \"Mod4+3\"
action = \"view:3\"
";

#[derive(Clone, Copy, Debug)]
enum Mode {
    /// Fullscreen requested as an initial `_NET_WM_STATE` property.
    Ribbon,
    /// Activated, then toggled to fullscreen.
    Exclusive,
    /// Fullscreen requested with an EWMH client message after mapping.
    Client,
}

#[derive(Clone, Debug, PartialEq)]
struct WindowObservation {
    window_above_dock: i32,
    dock_above_window: i32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border_width: u16,
}

struct Harness {
    // Field order is drop order: connections first, then the WM, then the
    // server. A client must never outlive the server it talks to.
    connection: maverick_testkit::Connection,
    wm: ProcessGuard,
    laboratory: X11Laboratory,
    root: Window,
    main: Window,
    dock: Option<Window>,
    peer: Option<Window>,
}

impl Harness {
    fn new() -> TestResult<Self> {
        let binary = release_wm_binary()?;
        let laboratory = X11Laboratory::start()?;
        let config = laboratory.environment().root().join("maverick.toml");
        std::fs::write(&config, CONFIG)?;
        let wm = laboratory.launch_wm(&binary, &config)?;
        let connection = laboratory.connect()?;
        let root = connection.setup().roots[laboratory.screen()].root;
        let main = client::create_client(&connection, root, &ClientSpec::default())?;

        let harness = Self {
            connection,
            wm,
            laboratory,
            root,
            main,
            dock: None,
            peer: None,
        };
        harness.wait("WM startup", |connection| {
            Ok(if oracle::wm_present(connection, root)? {
                Some(())
            } else {
                None
            })
        })?;
        harness.wait_managed(main)?;
        Ok(harness)
    }

    fn wait<T>(
        &self,
        operation: &str,
        mut probe: impl FnMut(&maverick_testkit::Connection) -> TestResult<Option<T>>,
    ) -> TestResult<T> {
        let deadline = Deadline::new(WAIT_BUDGET);
        match deadline.poll(operation, || probe(&self.connection)) {
            Ok(value) => Ok(value),
            Err(WaitError::Timeout(timeout)) => {
                Err(format!("{timeout}\n{}", self.diagnostics()).into())
            }
            Err(WaitError::Probe(error)) => Err(error),
        }
    }

    fn diagnostics(&self) -> String {
        format!(
            "{}\n--- wm ---\n{}",
            self.laboratory.diagnostics(),
            self.wm.diagnostics()
        )
    }

    fn wait_managed(&self, window: Window) -> TestResult<()> {
        self.wait("window is managed", |connection| {
            Ok(
                if oracle::property_windows(connection, self.root, b"_NET_CLIENT_LIST")?
                    .contains(&window)
                {
                    Some(())
                } else {
                    None
                },
            )
        })
    }

    fn snapshot(&self) -> TestResult<StackSnapshot> {
        oracle::snapshot(&self.connection, self.root, self.dock)
    }

    fn atom(&self, name: &[u8]) -> TestResult<Atom> {
        client::atom(&self.connection, name)
    }

    fn send_state(&self, window: Window, action: u32) -> TestResult<()> {
        let fullscreen = self.atom(b"_NET_WM_STATE_FULLSCREEN")?;
        client::send_wm_state(
            &self.connection,
            self.root,
            window,
            action,
            fullscreen,
            None,
        )
    }

    fn toggle(&self, window: Window) -> TestResult<()> {
        self.send_state(window, 2)
    }

    fn create_dock(&mut self) -> TestResult<()> {
        if self.dock.is_some() {
            return Err("create_dock called while a dock is still mapped".into());
        }
        let dock = client::create_dock(&self.connection, self.root, SCREEN_WIDTH, DOCK_HEIGHT)?;
        self.dock = Some(dock);
        Ok(())
    }

    fn remove_dock(&mut self) -> TestResult<()> {
        if let Some(dock) = self.dock.take() {
            client::destroy(&self.connection, dock)?;
        }
        Ok(())
    }

    fn create_peer(&mut self) -> TestResult<Window> {
        let spec = ClientSpec {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
            background: 0x0000_ff00,
            ..ClientSpec::default()
        };
        let peer = client::create_client(&self.connection, self.root, &spec)?;
        self.peer = Some(peer);
        self.wait_managed(peer)?;
        Ok(peer)
    }

    fn remove_peer(&mut self) -> TestResult<()> {
        if let Some(peer) = self.peer.take() {
            client::destroy(&self.connection, peer)?;
        }
        Ok(())
    }

    /// Observe A and the dock. `fullscreen` selects the legacy geometry/stack
    /// contract: A above the dock and covering the screen, or the dock above A.
    fn observe_window(&self, fullscreen: bool) -> TestResult<Option<WindowObservation>> {
        let snapshot = self.snapshot()?;
        let geometry = oracle::geometry(&self.connection, self.main)?;
        let window_above_dock = snapshot
            .position(self.main)
            .map_or(-1, |position| position as i32);
        let dock_above_window = self
            .dock
            .and_then(|dock| snapshot.position(dock))
            .map_or(-1, |position| position as i32);
        let valid = if fullscreen {
            window_above_dock > dock_above_window
                && (geometry.x, geometry.y) == (0, 0)
                && (geometry.width, geometry.height) == (SCREEN_WIDTH, SCREEN_HEIGHT)
                && geometry.border_width == 0
        } else {
            window_above_dock < dock_above_window
        };
        Ok(if valid && snapshot.consistent() {
            Some(WindowObservation {
                window_above_dock,
                dock_above_window,
                x: geometry.x,
                y: geometry.y,
                width: geometry.width,
                height: geometry.height,
                border_width: geometry.border_width,
            })
        } else {
            None
        })
    }

    fn check(&self, label: &str, fullscreen: bool) -> TestResult<()> {
        if let Err(error) = self.wait(label, |_| self.observe_window(fullscreen)) {
            let observed = self.observe_window(fullscreen).ok().flatten();
            let snapshot = self.snapshot().ok();
            let geometry = oracle::geometry(&self.connection, self.main).ok();
            return Err(format!(
                "{error}\nobserved={observed:?}\ngeometry={geometry:?}\nsnapshot={snapshot:?}"
            )
            .into());
        }
        thread::sleep(SETTLE);
        if self.observe_window(fullscreen)?.is_none() {
            return Err(
                format!("{label}: condition did not remain true after it was observed").into(),
            );
        }
        println!("PASS: {label}");
        Ok(())
    }

    /// Peer-tile regression: A stays exclusive and intact while B maps below it.
    fn check_peer_below(&self, label: &str) -> TestResult<()> {
        let peer = self.peer.ok_or("no peer window")?;
        let observe = || -> TestResult<Option<()>> {
            let snapshot = self.snapshot()?;
            let a = oracle::geometry(&self.connection, self.main)?;
            let b = oracle::geometry(&self.connection, peer)?;
            let fullscreen = oracle::state_atoms(&self.connection, self.main)?
                .contains(&self.atom(b"_NET_WM_STATE_FULLSCREEN")?);
            let a_fullscreen = (a.x, a.y) == (0, 0)
                && (a.width, a.height) == (SCREEN_WIDTH, SCREEN_HEIGHT)
                && a.border_width == 0;
            let b_tiled =
                b.width > 0 && b.width < SCREEN_WIDTH && b.height > 0 && b.height < SCREEN_HEIGHT;
            Ok(
                if snapshot.above(self.main, peer) == Some(true)
                    && b_tiled
                    && fullscreen
                    && a_fullscreen
                    && snapshot.focus == self.main
                    && snapshot.active == Some(self.main)
                {
                    Some(())
                } else {
                    None
                },
            )
        };
        self.wait(label, |_| observe())?;
        thread::sleep(SETTLE);
        if observe()?.is_none() {
            return Err(format!("{label}: condition did not remain true").into());
        }
        println!("PASS: {label}");
        Ok(())
    }

    /// Switch views through the WM's EWMH `_NET_CURRENT_DESKTOP` request.
    ///
    /// The legacy harness pressed `Mod4+N`. Under this revision XTEST key
    /// delivery stops after a fullscreen client is activated while the WM itself
    /// stays responsive (it honors this request), so the native suite drives the
    /// same view transition through the supported client message and records the
    /// difference in the equivalence matrix.
    fn switch_view(&self, number: u8) -> TestResult<()> {
        let message = x11rb::protocol::xproto::ClientMessageEvent::new(
            32,
            self.root,
            self.atom(b"_NET_CURRENT_DESKTOP")?,
            [u32::from(number) - 1, 0, 0, 0, 0],
        );
        self.connection
            .send_event(
                false,
                self.root,
                x11rb::protocol::xproto::EventMask::SUBSTRUCTURE_REDIRECT
                    | x11rb::protocol::xproto::EventMask::SUBSTRUCTURE_NOTIFY,
                message,
            )?
            .check()?;
        client::round_trip(&self.connection)?;
        self.wait(&format!("view {number} selected"), |connection| {
            Ok(
                if oracle::current_desktop(connection, self.root)? == Some(u32::from(number) - 1) {
                    Some(())
                } else {
                    None
                },
            )
        })
    }

    fn wait_on_view(&self, window: Window, number: u8) -> TestResult<()> {
        self.wait(&format!("window on view {number}"), |connection| {
            Ok(
                if oracle::window_desktop(connection, window)? == Some(u32::from(number) - 1) {
                    Some(())
                } else {
                    None
                },
            )
        })
    }

    /// The legacy `workspace_check`: the given window covers the dock while its
    /// view is current, and the dock pixel tells the two states apart.
    fn workspace_check(&self, window: Window, label: &str, fullscreen: bool) -> TestResult<()> {
        let dock = self.dock.ok_or("workspace check requires a dock")?;
        let observe = || -> TestResult<Option<()>> {
            let snapshot = oracle::snapshot(&self.connection, self.root, Some(dock))?;
            let geometry = oracle::geometry(&self.connection, window)?;
            let pixel = client::pixel(&self.connection, self.root, 400, 12)?;
            let above = snapshot
                .position(window)
                .map_or(-1, |position| position as i32);
            let dock_at = snapshot
                .position(dock)
                .map_or(-1, |position| position as i32);
            let valid = if fullscreen {
                above > dock_at
                    && (geometry.x, geometry.y) == (0, 0)
                    && (geometry.width, geometry.height) == (SCREEN_WIDTH, SCREEN_HEIGHT)
                    && geometry.border_width == 0
                    && pixel == 0x00ff_ffff
            } else {
                dock_at >= 0 && pixel == 0x00ff_0000
            };
            Ok(if valid && snapshot.consistent() {
                Some(())
            } else {
                None
            })
        };
        if let Err(error) = self.wait(label, |_| observe()) {
            let snapshot = self.snapshot().ok();
            let geometry = oracle::geometry(&self.connection, window).ok();
            let pixel = client::pixel(&self.connection, self.root, 400, 12).ok();
            return Err(format!(
                "{error}\ngeometry={geometry:?}\npixel={pixel:?}\nsnapshot={snapshot:?}"
            )
            .into());
        }
        thread::sleep(Duration::from_millis(200));
        if observe()?.is_none() {
            let snapshot = self.snapshot().ok();
            let geometry = oracle::geometry(&self.connection, window).ok();
            let pixel = client::pixel(&self.connection, self.root, 400, 12).ok();
            return Err(format!(
                "{label}: condition did not remain true\ngeometry={geometry:?}\npixel={pixel:?}\nsnapshot={snapshot:?}"
            )
            .into());
        }
        println!("PASS: {label}");
        Ok(())
    }

    /// Exercise the peer-reveal path: the same key must first reveal B and then
    /// return to A with A still exclusive.
    fn check_peer_reveal(&self, peer: Window) -> TestResult<()> {
        for key in *b"hl" {
            client::chord(&self.connection, &[SUPER_L, u32::from(key)])?;
            self.wait(
                &format!("Mod4+{} reveals the peer", key as char),
                |connection| {
                    let snapshot = oracle::snapshot(connection, self.root, self.dock)?;
                    let a = oracle::geometry(connection, self.main)?;
                    let b = oracle::geometry(connection, peer)?;
                    let disjoint = a.x + a.width as i16 <= b.x || a.x >= b.x + b.width as i16;
                    let on_screen =
                        b.x >= 0 && i32::from(b.x) + i32::from(b.width) <= i32::from(SCREEN_WIDTH);
                    Ok(if snapshot.active == Some(peer) && on_screen && disjoint {
                        Some(())
                    } else {
                        None
                    })
                },
            )?;
            println!("PASS: Mod4+{} releases A and reveals B", key as char);
            // The WM suppresses the same binding inside 60 ms.
            thread::sleep(Duration::from_millis(100));
            client::chord(&self.connection, &[SUPER_L, u32::from(key)])?;
            self.check("return to A keeps fullscreen", true)?;
        }
        Ok(())
    }
}

fn pair_case(harness: &mut Harness, first: Mode, second: Mode) -> TestResult<()> {
    let label = format!("{first:?}/{second:?}");
    let mut pair = Vec::new();
    for (number, mode) in [(1_u8, first), (2_u8, second)] {
        harness.switch_view(number)?;
        let spec = ClientSpec {
            initial_fullscreen: matches!(mode, Mode::Ribbon),
            ..ClientSpec::default()
        };
        let window = client::create_client(&harness.connection, harness.root, &spec)?;
        harness.wait_managed(window)?;
        harness.wait_on_view(window, number)?;
        match mode {
            Mode::Ribbon => {}
            Mode::Exclusive => {
                client::send_active_window(&harness.connection, harness.root, window)?;
                harness.wait("activated before fullscreen toggle", |connection| {
                    Ok(
                        if oracle::snapshot(connection, harness.root, harness.dock)?.active
                            == Some(window)
                        {
                            Some(())
                        } else {
                            None
                        },
                    )
                })?;
                harness.toggle(window)?;
            }
            Mode::Client => harness.send_state(window, 1)?,
        }
        pair.push(window);
    }

    harness.create_dock()?;
    let dock = harness.dock.expect("dock was just created");
    for (number, window) in [(1, pair[0]), (2, pair[1]), (1, pair[0]), (2, pair[1])] {
        harness.switch_view(number)?;
        harness.workspace_check(window, &format!("{label}: View {number} covers dock"), true)?;
    }

    client::destroy(&harness.connection, dock)?;
    harness.dock = None;
    harness.create_dock()?;
    harness.workspace_check(
        pair[1],
        &format!("{label}: dock restart stays below fullscreen"),
        true,
    )?;
    harness.switch_view(3)?;
    harness.workspace_check(
        pair[1],
        &format!("{label}: empty View restores dock"),
        false,
    )?;
    harness.switch_view(1)?;
    harness.workspace_check(
        pair[0],
        &format!("{label}: return restores fullscreen"),
        true,
    )?;

    for window in pair {
        client::destroy(&harness.connection, window)?;
    }
    harness.remove_dock()?;
    Ok(())
}

#[test]
#[ignore = "requires Xvfb and a release Maverick binary"]
fn native_stacking_matrix() -> TestResult<()> {
    let mut harness = Harness::new()?;

    harness.create_dock()?;
    harness.toggle(harness.main)?;
    harness.check("exclusive after dock", true)?;

    harness.remove_dock()?;
    harness.create_dock()?;
    harness.check("dock created after exclusive", true)?;

    harness.toggle(harness.main)?;
    harness.check("exit exclusive restores dock", false)?;

    harness.remove_dock()?;
    harness.send_state(harness.main, 1)?;
    harness.create_dock()?;
    harness.check("dock created after ribbon covering", true)?;
    harness.toggle(harness.main)?;
    harness.check("exit covering restores dock", false)?;
    harness.toggle(harness.main)?;
    harness.check("exclusive after covering transition", true)?;

    harness.remove_dock()?;
    harness.create_dock()?;
    harness.check("dock restart after covering and exclusive", true)?;

    harness.check("exclusive before peer insertion", true)?;
    harness.create_peer()?;
    harness.check_peer_below("peer while exclusive stays below and A intact")?;
    harness.check("exclusive survives peer lifecycle", true)?;
    harness.remove_peer()?;

    let peer = harness.create_peer()?;
    harness.check_peer_reveal(peer)?;
    harness.remove_peer()?;
    harness.remove_dock()?;

    for (first, second) in [
        (Mode::Ribbon, Mode::Exclusive),
        (Mode::Exclusive, Mode::Ribbon),
        (Mode::Ribbon, Mode::Ribbon),
        (Mode::Exclusive, Mode::Exclusive),
        (Mode::Exclusive, Mode::Client),
        (Mode::Client, Mode::Exclusive),
    ] {
        pair_case(&mut harness, first, second)?;
    }

    Ok(())
}
