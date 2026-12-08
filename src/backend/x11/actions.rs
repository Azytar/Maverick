//! Engine→X11 effect bridge.
//!
//! `do_action` dispatches via `engine.dispatch`, captures
//! toggle diagnostics, and runs the effects. `execute` is
//! the single match arm for every `Effect` variant — a
//! future Wayland backend replaces only this module.
//!
//! # Effect semantics
//!
//! Each `Effect` variant is a semantic instruction from the
//! core. The backend translates it into X11 protocol calls:
//! - `ArrangeMonitor` → `render::arrange_full`
//! - `FocusWindow` → `set_input_focus` + `WM_TAKE_FOCUS`
//! - `ConfigureWindow` → `configure_window` + fake
//!   `ConfigureNotifyEvent`
//! - `SetFullscreen` → `_NET_WM_BYPASS_COMPOSITOR` +
//!   `_NET_WM_STATE` rewrite
//! - `KillWindow` → `WM_DELETE_WINDOW` or `KillClient`
//! - `Spawn` → `Command::spawn`
//! - `PublishIpcState` → `hub.publish_state`
//!
//! # Restart
//!
//! `restart()` cleans up, sets `FD_CLOEXEC` on the new
//! process, and `exec`s the current binary. The old
//! process is replaced in place — no fork.
//!
//! # Safety
//!
//! X11 FFI calls are safe because the connection is alive
//! and the WM thread owns the connection.

use super::*;

use std::os::unix::io::AsRawFd;

/// Maximum time Maverick waits for clients to close cooperatively during a
/// graceful shutdown. After this elapses, any remaining clients are force-killed
/// (escape hatch) and Maverick terminates regardless. This is a global budget,
/// NOT a per-client wait.
const SHUTDOWN_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(feature = "control-ipc")]
fn parse_input_keycode(line: &str) -> Option<(Window, u8)> {
    let mut fields = line.strip_prefix("input_keycode ")?.split_whitespace();
    let xid = fields.next()?;
    let xid = xid
        .strip_prefix("0x")
        .or_else(|| xid.strip_prefix("0X"))
        .map_or_else(
            || xid.parse::<u32>().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        )?;
    let keycode = fields.next()?.parse::<u8>().ok()?;
    (xid != 0 && keycode >= 8 && fields.next().is_none()).then_some((xid, keycode))
}

#[cfg(feature = "control-ipc")]
fn parse_input_keycodes(line: &str) -> Option<(Window, Vec<u8>)> {
    let mut fields = line.strip_prefix("input_keycodes ")?.split_whitespace();
    let xid = fields.next()?;
    let xid = xid
        .strip_prefix("0x")
        .or_else(|| xid.strip_prefix("0X"))
        .map_or_else(
            || xid.parse::<u32>().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        )?;
    let keycodes = fields
        .map(str::parse::<u8>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (xid != 0 && (2..=32).contains(&keycodes.len()) && keycodes.iter().all(|code| *code >= 8))
        .then_some((xid, keycodes))
}

#[cfg(feature = "control-ipc")]
fn parse_input_pointer(line: &str) -> Option<(Window, i16, i16, u8)> {
    let mut fields = line.strip_prefix("input_pointer ")?.split_whitespace();
    let xid = fields.next()?;
    let xid = xid
        .strip_prefix("0x")
        .or_else(|| xid.strip_prefix("0X"))
        .map_or_else(
            || xid.parse::<u32>().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        )?;
    let x = fields.next()?.parse::<i16>().ok()?;
    let y = fields.next()?.parse::<i16>().ok()?;
    let button = fields.next()?.parse::<u8>().ok()?;
    (xid != 0 && x >= 0 && y >= 0 && (1..=5).contains(&button) && fields.next().is_none())
        .then_some((xid, x, y, button))
}

#[cfg(feature = "control-ipc")]
fn run_x11_keycodes_input(
    instance: &maverick_sys::WindowInstance,
    keycodes: &[u8],
    incarnation_atom: Atom,
) -> Result<(), String> {
    let (conn, screen_number) = x11rb::connect(None).map_err(|error| error.to_string())?;
    let root = conn
        .setup()
        .roots
        .get(screen_number)
        .ok_or_else(|| "x11_screen_missing".to_string())?
        .root;
    let version = conn
        .xtest_get_version(2, 2)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?;
    if version.major_version < 2 {
        return Err("xtest_version_unsupported".into());
    }
    let setup = conn.setup();
    if keycodes.len() > 32 || keycodes.is_empty() {
        return Err("keycode_count_out_of_range".into());
    }
    for (index, keycode) in keycodes.iter().enumerate() {
        if *keycode < setup.min_keycode || *keycode > setup.max_keycode {
            return Err("keycode_out_of_range".into());
        }
        if keycodes[..index].contains(keycode) {
            return Err("duplicate_keycode".into());
        }
    }
    conn.grab_server()
        .map_err(|error| error.to_string())?
        .check()
        .map_err(|error| error.to_string())?;

    let mut restore_focus = None;
    let injected = (|| -> Result<(), String> {
        let target = instance.xid;
        let attributes = conn
            .get_window_attributes(target)
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?;
        if attributes.map_state != MapState::VIEWABLE {
            return Err("target_not_viewable".into());
        }
        let incarnation = conn
            .get_property(false, target, incarnation_atom, AtomEnum::CARDINAL, 0, 2)
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?;
        let values = incarnation
            .value32()
            .map(|values| values.collect::<Vec<_>>());
        let expected = [
            instance.incarnation as u32,
            (instance.incarnation >> 32) as u32,
        ];
        if incarnation.format != 32
            || incarnation.type_ != AtomEnum::CARDINAL.into()
            || values.as_deref() != Some(expected.as_slice())
        {
            return Err("target_incarnation_mismatch".into());
        }
        let current_focus = conn
            .get_input_focus()
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?
            .focus;
        if current_focus == 0 {
            return Err("input_focus_none_cannot_be_restored".into());
        }
        restore_focus = Some(current_focus);
        conn.set_input_focus(InputFocus::PARENT, target, x11rb::CURRENT_TIME)
            .map_err(|error| error.to_string())?
            .check()
            .map_err(|error| error.to_string())?;
        let mut pressed = Vec::with_capacity(keycodes.len());
        let mut input_error = None;
        for keycode in keycodes {
            pressed.push(*keycode);
            let result = xtest::fake_input(
                &conn,
                KEY_PRESS_EVENT,
                *keycode,
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            )
            .map_err(|error| error.to_string())
            .and_then(|cookie| cookie.check().map_err(|error| error.to_string()));
            if let Err(error) = result {
                input_error = Some(error);
                break;
            }
        }
        for keycode in pressed.into_iter().rev() {
            let result = xtest::fake_input(
                &conn,
                KEY_RELEASE_EVENT,
                keycode,
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            )
            .map_err(|error| error.to_string())
            .and_then(|cookie| cookie.check().map_err(|error| error.to_string()));
            if let Err(error) = result {
                input_error.get_or_insert(error);
            }
        }
        if let Some(error) = input_error {
            return Err(error);
        }
        conn.get_input_focus()
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?;
        Ok(())
    })();
    let restored = restore_focus.map_or(Ok(()), |focus| {
        conn.set_input_focus(InputFocus::PARENT, focus, x11rb::CURRENT_TIME)
            .map_err(|error| error.to_string())
            .and_then(|cookie| cookie.check().map_err(|error| error.to_string()))
    });
    let ungrabbed = conn
        .ungrab_server()
        .map_err(|error| error.to_string())
        .and_then(|cookie| cookie.check().map_err(|error| error.to_string()));
    match (injected, restored, ungrabbed) {
        (Ok(()), Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(()), Ok(())) => Err(error),
        (Ok(()), Err(error), Ok(())) => Err(format!("focus_restore_failed: {error}")),
        (Ok(()), Ok(()), Err(error)) => Err(format!("server_ungrab_failed: {error}")),
        (Err(primary), Err(restore), _) => {
            Err(format!("{primary}; focus_restore_failed: {restore}"))
        }
        (_, _, Err(ungrab)) => Err(format!("server_ungrab_failed: {ungrab}")),
    }
}

#[cfg(feature = "control-ipc")]
fn run_x11_pointer_input(
    instance: &maverick_sys::WindowInstance,
    x: i16,
    y: i16,
    button: u8,
    incarnation_atom: Atom,
) -> Result<(), String> {
    let (conn, screen_number) = x11rb::connect(None).map_err(|error| error.to_string())?;
    let root = conn
        .setup()
        .roots
        .get(screen_number)
        .ok_or_else(|| "x11_screen_missing".to_string())?
        .root;
    let version = conn
        .xtest_get_version(2, 2)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?;
    if version.major_version < 2 {
        return Err("xtest_version_unsupported".into());
    }
    conn.grab_server()
        .map_err(|error| error.to_string())?
        .check()
        .map_err(|error| error.to_string())?;

    let mut old_focus = None;
    let mut old_pointer = None;
    let injected = (|| -> Result<(), String> {
        let target = instance.xid;
        let attributes = conn
            .get_window_attributes(target)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if attributes.map_state != MapState::VIEWABLE {
            return Err("target_not_viewable".into());
        }
        let incarnation = conn
            .get_property(false, target, incarnation_atom, AtomEnum::CARDINAL, 0, 2)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        let values = incarnation
            .value32()
            .map(|values| values.collect::<Vec<_>>());
        let expected = [
            instance.incarnation as u32,
            (instance.incarnation >> 32) as u32,
        ];
        if incarnation.format != 32
            || incarnation.type_ != AtomEnum::CARDINAL.into()
            || values.as_deref() != Some(expected.as_slice())
        {
            return Err("target_incarnation_mismatch".into());
        }
        let geometry = conn
            .get_geometry(target)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if x as u16 >= geometry.width || y as u16 >= geometry.height {
            return Err("pointer_position_outside_window".into());
        }
        let pointer = conn
            .query_pointer(root)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if !pointer.same_screen {
            return Err("pointer_not_on_target_screen".into());
        }
        if pointer.mask != KeyButMask::default() {
            return Err("pointer_or_modifier_already_active".into());
        }
        old_pointer = Some((pointer.root_x, pointer.root_y));
        let focus = conn
            .get_input_focus()
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?
            .focus;
        if focus == 0 {
            return Err("input_focus_none_cannot_be_restored".into());
        }
        old_focus = Some(focus);
        conn.set_input_focus(InputFocus::PARENT, target, x11rb::CURRENT_TIME)
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| e.to_string())?;
        conn.warp_pointer(x11rb::NONE, target, 0, 0, 0, 0, x, y)
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| e.to_string())?;
        let under_pointer = conn
            .query_pointer(root)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if under_pointer.child != target {
            return Err("target_not_topmost_at_pointer_position".into());
        }
        let root_point = conn
            .translate_coordinates(target, root, x, y)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        let press = xtest::fake_input(
            &conn,
            BUTTON_PRESS_EVENT,
            button,
            x11rb::CURRENT_TIME,
            root,
            root_point.dst_x,
            root_point.dst_y,
            0,
        )
        .map_err(|e| e.to_string())?;
        let release = xtest::fake_input(
            &conn,
            BUTTON_RELEASE_EVENT,
            button,
            x11rb::CURRENT_TIME,
            root,
            root_point.dst_x,
            root_point.dst_y,
            0,
        )
        .map_err(|e| e.to_string())?;
        let press_result = press.check().map_err(|e| e.to_string());
        let release_result = release.check().map_err(|e| e.to_string());
        press_result?;
        release_result?;
        conn.query_pointer(root)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    let pointer_restored = old_pointer.map_or(Ok(()), |(x, y)| {
        conn.warp_pointer(root, root, 0, 0, 0, 0, x, y)
            .map_err(|e| e.to_string())
            .and_then(|cookie| cookie.check().map_err(|e| e.to_string()))
    });
    let focus_restored = old_focus.map_or(Ok(()), |focus| {
        conn.set_input_focus(InputFocus::PARENT, focus, x11rb::CURRENT_TIME)
            .map_err(|e| e.to_string())
            .and_then(|cookie| cookie.check().map_err(|e| e.to_string()))
    });
    let ungrabbed = conn
        .ungrab_server()
        .map_err(|e| e.to_string())
        .and_then(|cookie| cookie.check().map_err(|e| e.to_string()));
    match (injected, pointer_restored, focus_restored, ungrabbed) {
        (Ok(()), Ok(()), Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(()), Ok(()), Ok(())) => Err(error),
        (Ok(()), Err(error), _, _) => Err(format!("pointer_restore_failed: {error}")),
        (Ok(()), _, Err(error), _) => Err(format!("focus_restore_failed: {error}")),
        (Ok(()), _, _, Err(error)) => Err(format!("server_ungrab_failed: {error}")),
        (Err(primary), Err(restore), _, _) => {
            Err(format!("{primary}; pointer_restore_failed: {restore}"))
        }
        (Err(primary), _, Err(restore), _) => {
            Err(format!("{primary}; focus_restore_failed: {restore}"))
        }
        (Err(primary), _, _, Err(ungrab)) => {
            Err(format!("{primary}; server_ungrab_failed: {ungrab}"))
        }
    }
}

impl WindowManager {
    /// The backend's action entry point: the Engine owns *all* domain logic
    /// (State mutation) and returns the semantic Effects; the backend only
    /// carries them out. Fullscreen is presentation-only and tied to focus
    /// (see `core::present`), so every action is safe while fullscreen.
    pub(super) fn do_action(&mut self, action: Action) -> Result<(), Box<dyn std::error::Error>> {
        crate::work::bump(crate::work::Work::Actions);
        if matches!(action, Action::ToggleOverview | Action::OverviewNav(_))
            && self
                .engine
                .state
                .monitors
                .get(self.engine.state.sel_mon)
                .is_some_and(|m| !m.ws().overview)
        {
            if let Err(error) = overview::Overview::check_extensions(&self.conn) {
                log::warn!("Overview unavailable: {error}");
                return Ok(());
            }
            self.flush_layout()?;
        }
        let _action_trace = super::trace::Span::new("action");
        super::trace::trace!("action_input", "action={action:?}");
        let traced = if super::trace::enabled() {
            let win = match &action {
                Action::ToggleFullscreenWindow(win) | Action::FocusWindow(win) => Some(*win),
                _ => self
                    .engine
                    .state
                    .monitors
                    .get(self.engine.state.sel_mon)
                    .and_then(|m| m.focused),
            };
            let origin = match &action {
                Action::View(_) | Action::ViewNext | Action::ViewPrev | Action::ViewReturn => {
                    "VIEW_CHANGE"
                }
                _ => "USER_ACTION",
            };
            win.map(|win| (win, origin))
        } else {
            None
        };
        if let Some((win, origin)) = traced {
            self.forensic_state(win, "before_action", origin);
        }
        let state_trace = super::trace::Span::new("state_action");
        let effects = self.engine.dispatch(action);
        drop(state_trace);
        self.run_effects(effects)?;
        if let Some((win, origin)) = traced {
            self.forensic_state(win, "after_action", origin);
        }
        Ok(())
    }

    /// Execute a batch of semantic effects emitted by the Engine, in order.
    pub(super) fn run_effects(
        &mut self,
        effects: Vec<Effect>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for eff in effects {
            crate::work::bump(crate::work::Work::Effects);
            #[cfg(feature = "work-accounting")]
            {
                let label = crate::work::effect_label(&eff);
                let conn = self.conn.clone();
                crate::work::operation(label, &conn, || self.execute(eff))?;
            }
            #[cfg(not(feature = "work-accounting"))]
            self.execute(eff)?;
        }
        Ok(())
    }

    /// The single place that turns a semantic `Effect` into concrete X11 calls.
    /// A future Wayland backend would provide a different `execute` for the same
    /// effects without the core changing.
    pub(super) fn execute(&mut self, eff: Effect) -> Result<(), Box<dyn std::error::Error>> {
        super::trace::trace!("effect", "command={eff:?}");
        match eff {
            Effect::ArrangeMonitor(mi) => self.pending.mark(mi, None),
            Effect::MarkRestack(_mi) => {
                // Focus-driven raises reorder the stack: refresh the
                // `_NET_CLIENT_LIST_STACKING` property in the same flush.
                self.stacking_dirty = true;
            }
            Effect::FocusWindow(win) => self.focus(win)?,
            Effect::Unfocus(win) => self.unfocus(win)?,
            Effect::ConfigureWindow {
                win,
                geom,
                border_w,
            } => self.apply_geom(win, geom, border_w, true)?,
            Effect::KillWindow(win) => self.kill(win)?,
            Effect::SetFullscreen { win, on } => self.set_fullscreen(win, on)?,
            Effect::SetMaximized { win, vert, horiz } => self.set_maximized(win, vert, horiz)?,
            Effect::SyncWindowPrefs(win) => self.sync_window_prefs(win),
            Effect::SyncWindowPresentation(win) => {
                let fullscreen = self
                    .engine
                    .state
                    .clients
                    .get(&win)
                    .is_some_and(crate::types::Client::is_fullscreen);
                self.set_fullscreen(win, fullscreen)?;
            }
            Effect::SetCurrentDesktop(ws) => {
                let _ = self.conn.change_property32(
                    PropMode::REPLACE,
                    self.root,
                    self.atoms.net_current_desktop,
                    AtomEnum::CARDINAL,
                    &[ws as u32],
                );
            }
            Effect::SetWindowDesktop { win, ws } => {
                if let Ok(_request) = self.conn.change_property32(
                    PropMode::REPLACE,
                    win,
                    self.atoms.net_wm_desktop,
                    AtomEnum::CARDINAL,
                    &[ws as u32],
                ) {
                    #[cfg(feature = "control-ipc")]
                    if let Some(move_) = self
                        .active_operation
                        .as_mut()
                        .and_then(|operation| operation.view_move.as_mut())
                        .filter(|move_| move_.window.xid == win)
                    {
                        let sequence = _request.sequence_number();
                        move_.request_sequence = Some(sequence);
                        self.operation_history
                            .supersede_view_move_at(&move_.window, sequence);
                    }
                }
            }
            Effect::RefreshDesktops => {
                self.update_ewmh_desktop_count()?;
                self.update_workarea()?;
            }
            Effect::Spawn(cmd) => self.spawn(&cmd),
            Effect::Quit => self.begin_shutdown(),
            Effect::Restart => self.restart(),
            Effect::Reload => self.reload_config()?,
            Effect::PublishIpcState => {
                // No hub exists in a build without `control-ipc`; the effect is
                // then never produced by `Engine` either.
                #[cfg(feature = "control-ipc")]
                self.publish_state();
            }
        }
        Ok(())
    }

    /// Re-exec the WM binary in place with the EXACT arguments it was launched
    /// with, so the new instance reuses the same `--config`, `--name` and
    /// `--replace`. A one-shot handoff retains the logical window layout.
    ///
    /// Before exec we explicitly tear down X11 (key grabs, `SubstructureRedirect`,
    /// EWMH root props, check window) and the IPC socket + identity ficha via
    /// `cleanup()`, and mark the X connection fd `FD_CLOEXEC` so it is closed on
    /// exec — we do NOT rely on the connection layer having set CLOEXEC. `exec`
    /// replaces the process image without forking, so there is no window where
    /// two maverick instances contend over X11 grabs.
    pub(super) fn restart(&mut self) {
        use std::os::unix::process::CommandExt;

        if let Err(error) = self.save_restart() {
            log::error!("restart cancelled: could not preserve layout: {error}");
            return;
        }

        // Resolve everything the exec needs while the session is still ours.
        // `current_exe` and the argv are fallible only in theory, but doing
        // this after `cleanup` would turn such a failure into a session that
        // has already lost X11 ownership, its control socket and its identity
        // record with nothing left to restart. A failure here cancels cleanly.
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                log::error!("restart cancelled: cannot resolve the executable: {error}");
                let _ = self
                    .conn
                    .delete_property(self.root, self.atoms.maverick_restart);
                return;
            }
        };
        // `launch_args` excludes argv[0] (the program name), which
        // `Command::new(exe)` already supplies, so the new argv matches the
        // original launch exactly.
        #[cfg(feature = "control-ipc")]
        let args = restart_args(&self.launch_args, &self.session_id);
        #[cfg(not(feature = "control-ipc"))]
        let args = self.launch_args.clone();

        // Stop answering as the instance *before* the socket is unbound. The
        // window in which the socket simply does not exist lasts only as long as
        // the replacement takes to start, which can be shorter than a client
        // polling for it — so a client could otherwise see this process still
        // serving before the exec and after it never return at all, and have no
        // way to tell a completed restart from an instance that never left.
        #[cfg(feature = "control-ipc")]
        if let Some(hub) = &self.hub {
            hub.begin_restart();
        }

        // Release X11 resources + IPC + ficha so the new instance starts clean
        // and can reclaim the screen.
        crate::fault::inject(crate::fault::FaultPoint::BeforeX11Release);
        let _ = self.cleanup();
        crate::fault::inject(crate::fault::FaultPoint::AfterX11Release);

        // Close the X connection fd on exec (explicit, not assumed): the new
        // process must open its own connection, not inherit this one's identity.
        let fd = self.conn.as_raw_fd();
        // SAFETY: `fd` is the fd of the live `Rc<XConn>`'s `xcb_connection_t`
        // (still owned by `self.conn` at this point); `fcntl(F_GETFD/F_SETFD)`
        // is a pure fd-flag operation with no allocation and is async-signal-safe
        // to issue from the WM thread before `exec`. The connection itself is
        // closed on exec via `FD_CLOEXEC`, not here.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }

        crate::fault::inject(crate::fault::FaultPoint::BeforeExec);
        let err = std::process::Command::new(exe)
            .args(&args)
            .env(super::restart::HANDOFF_ENV, std::process::id().to_string())
            .exec();
        log::error!("restart exec failed: {err}");
        let _ = self
            .conn
            .delete_property(self.root, self.atoms.maverick_restart);
        self.engine.state.running = false;
    }

    pub(super) fn spawn(&self, cmd: &[String]) {
        if cmd.is_empty() {
            return;
        }
        let _ = std::process::Command::new(&cmd[0])
            .args(&cmd[1..])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    pub(super) fn kill(&self, win: Window) -> Result<(), Box<dyn std::error::Error>> {
        if self.has_protocol(win, self.atoms.wm_delete_window)? {
            self.send_proto(win, self.atoms.wm_delete_window, self.last_event_time)?;
        } else {
            let _ = self.conn.kill_client(win);
        }
        Ok(())
    }

    /// Begin a graceful shutdown. Asks every managed client to close: clients
    /// that advertise `WM_DELETE_WINDOW` get the cooperative delete request;
    /// clients without it cannot cooperate, so they are force-killed
    /// immediately (there is nothing to wait for). Then arms a single global
    /// deadline. Idempotent: a second call is a no-op.
    pub(super) fn begin_shutdown(&mut self) {
        if self.shutdown_deadline.is_some() {
            return;
        }
        for win in self
            .engine
            .state
            .clients
            .keys()
            .copied()
            .collect::<Vec<_>>()
        {
            let cooperate = self
                .has_protocol(win, self.atoms.wm_delete_window)
                .unwrap_or(false);
            if cooperate {
                let _ = self.send_proto(win, self.atoms.wm_delete_window, self.last_event_time);
            } else {
                let _ = self.conn.kill_client(win);
            }
        }
        self.shutdown_deadline = Some(std::time::Instant::now() + SHUTDOWN_BUDGET);
    }

    /// Escape hatch: force-kill (X `KillClient`) every still-managed client.
    /// Fire-and-forget — we do NOT wait for them to actually die; Maverick
    /// terminates regardless.
    pub(super) fn force_kill_remaining(&self) {
        for win in self
            .engine
            .state
            .clients
            .keys()
            .copied()
            .collect::<Vec<_>>()
        {
            let _ = self.conn.kill_client(win);
        }
    }

    /// Hand over the control socket server (kept so `cleanup` can tear it down).
    #[cfg(feature = "control-ipc")]
    pub fn set_control(&mut self, server: maverick_sys::ControlServer) {
        self.control = Some(server);
    }

    /// Record the session id (used for the identity ficha teardown).
    #[cfg(feature = "control-ipc")]
    pub fn set_session_id(&mut self, sid: String) {
        self.session_id = sid;
    }

    #[cfg(feature = "control-ipc")]
    pub fn set_wm_generation(&mut self, generation: String) {
        self.wm_generation = generation;
    }

    /// Attach the control hub bridging the socket thread and the WM loop, and
    /// subscribe the `HubEventSink` to the typed `EventBus` so domain events
    /// render onto the `subscribe` wire protocol.
    #[cfg(feature = "control-ipc")]
    pub fn set_hub(&mut self, hub: maverick_sys::ControlHub) {
        self.engine
            .subscribe(Box::new(super::hubevents::HubEventSink::new(hub.clone())));
        self.hub = Some(hub);
    }

    /// Drain any control commands the socket thread queued and act on them:
    /// dispatch actions through the Engine, or quit/restart/reload the WM.
    #[cfg(feature = "control-ipc")]
    pub(super) fn drain_control(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let cmds = match &self.hub {
            Some(h) => h.drain_commands(),
            None => return Ok(()),
        };
        for cmd in cmds {
            match cmd {
                maverick_sys::ControlCommand::Quit => self.begin_shutdown(),
                maverick_sys::ControlCommand::Restart => self.restart(),
                maverick_sys::ControlCommand::Reload => self.reload_config()?,
                maverick_sys::ControlCommand::Dispatch(line) => {
                    if let Some(action) = parse_action(&line) {
                        self.do_action(action)?;
                    } else {
                        log::warn!("control: unknown dispatch action '{line}'");
                    }
                }
                maverick_sys::ControlCommand::Operation {
                    request_id,
                    action: line,
                    reply,
                } => {
                    let result = if let Some(action) = parse_action(&line) {
                        match self.do_action(action) {
                            Ok(()) => {
                                format!("{{\"request_id\":{request_id},\"status\":\"executed\"}}")
                            }
                            Err(error) => {
                                log::warn!("control: operation {request_id} failed: {error}");
                                format!(
                                    "{{\"request_id\":{request_id},\"status\":\"rejected\",\"error\":\"execution_failed\"}}"
                                )
                            }
                        }
                    } else {
                        log::warn!("control: unknown operation action '{line}'");
                        format!(
                            "{{\"request_id\":{request_id},\"status\":\"rejected\",\"error\":\"unknown_action\"}}"
                        )
                    };
                    let _ = reply.send(result);
                }
                maverick_sys::ControlCommand::OperationV2 {
                    key,
                    action,
                    targeted,
                    permit,
                    reply,
                } => {
                    let result = match permit.claim() {
                        maverick_sys::OperationClaim::Claimed => {
                            let result = self.run_operation_v2(key, &action, targeted, None);
                            permit.finish();
                            result
                        }
                        maverick_sys::OperationClaim::Cancelled => {
                            let result = self.run_operation_v2(
                                key,
                                &action,
                                targeted,
                                Some(maverick_sys::ExecutionState::Cancelled),
                            );
                            permit.finish();
                            result
                        }
                        maverick_sys::OperationClaim::Expired => {
                            let result = self.run_operation_v2(
                                key,
                                &action,
                                targeted,
                                Some(maverick_sys::ExecutionState::Expired),
                            );
                            permit.finish();
                            result
                        }
                        maverick_sys::OperationClaim::Duplicate => {
                            self.run_operation_v2(key, &action, targeted, None)
                        }
                    };
                    let _ = reply.send(result);
                }
                maverick_sys::ControlCommand::OperationResult { key, reply } => {
                    self.operation_history.expire(std::time::Instant::now());
                    let result = if key.generation == self.wm_generation {
                        self.operation_history.get(key).cloned()
                    } else {
                        None
                    };
                    let _ = reply.send(result);
                }
                maverick_sys::ControlCommand::InputResult { key, evidence } => {
                    if key.generation == self.wm_generation
                        && self
                            .operation_history
                            .get(key.clone())
                            .is_some_and(|current| {
                                current.execution == maverick_sys::ExecutionState::Queued
                            })
                    {
                        self.operation_history.insert(key, *evidence);
                    }
                    self.input_worker_busy.store(false, Ordering::Release);
                }
                maverick_sys::ControlCommand::Query { topic, reply } => {
                    // Answer structured queries from live state; the client is
                    // blocked on the channel until the reply lands. State is
                    // only touched here (the WM thread), which is exactly why
                    // querying has to happen through this queue. `query_json`
                    // already routes `inspect` to `inspect_json`, so there is no
                    // topic to special-case here.
                    let json =
                        crate::core::ipc::query_json(&self.engine.state, &self.engine.cfg, &topic);
                    let _ = reply.send(json);
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "control-ipc")]
    fn run_operation_v2(
        &mut self,
        key: maverick_sys::OperationKey,
        line: &str,
        targeted: bool,
        terminal_state: Option<maverick_sys::ExecutionState>,
    ) -> String {
        use maverick_sys::{Admission, ExecutionState, ObservationState, OperationEvidence};

        let rejected = |reason: &str| OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence: key.sequence,
            execution: ExecutionState::Rejected,
            observation: ObservationState::Unavailable,
            reason: Some(reason.to_string()),
            windows: Vec::new(),
            focus: None,
            view_move: None,
            input: None,
        };
        if key.generation != self.wm_generation {
            return rejected("generation_mismatch").to_json();
        }
        if key.lease == 0 || key.sequence == 0 {
            return rejected("invalid_lease_or_sequence").to_json();
        }
        let admission = self
            .operation_history
            .admit(&key, std::time::Instant::now());
        match admission {
            Admission::Duplicate(record) => return record.to_json(),
            Admission::OldSequence => return rejected("old_sequence").to_json(),
            Admission::LeaseLimit => return rejected("lease_limit").to_json(),
            Admission::New => {}
        }
        if let Some(execution) = terminal_state {
            let record = OperationEvidence {
                generation: key.generation.clone(),
                lease: key.lease,
                sequence: key.sequence,
                execution,
                observation: ObservationState::Unavailable,
                reason: Some(match execution {
                    ExecutionState::Cancelled => "cancelled_before_execution".to_string(),
                    ExecutionState::Expired => "execution_deadline_elapsed".to_string(),
                    _ => "operation_not_started".to_string(),
                }),
                windows: Vec::new(),
                focus: None,
                view_move: None,
                input: None,
            };
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        if let Some((win, keycodes)) = parse_input_keycodes(line) {
            return self.run_input_keycodes_operation(key, win, keycodes);
        }
        if let Some((win, keycode)) = parse_input_keycode(line) {
            return self.run_input_keycodes_operation(key, win, vec![keycode]);
        }
        if let Some((win, x, y, button)) = parse_input_pointer(line) {
            return self.run_input_pointer_operation(key, win, x, y, button);
        }
        let Some(action) = parse_action(line) else {
            let record = rejected("unknown_action");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        let is_grow = matches!(
            action,
            crate::types::Action::GrowCol(_) | crate::types::Action::GrowColPct(_)
        );
        let fullscreen_target = match &action {
            crate::types::Action::SetFullscreenWindow(win, on) if targeted => Some((*win, *on)),
            _ => None,
        };
        let resize_target = match &action {
            crate::types::Action::GrowColumnWindow(win, delta) if targeted => Some((*win, *delta)),
            _ => None,
        };
        let focus_target = match &action {
            crate::types::Action::FocusWindow(win) if targeted => Some(*win),
            _ => None,
        };
        let geometry_target = match &action {
            crate::types::Action::SetWindowGeometry(win, _) if targeted => Some(*win),
            _ => None,
        };
        let view_move_target = match &action {
            crate::types::Action::MoveWindowToView(win, view) if targeted => Some((*win, *view)),
            _ => None,
        };
        if !is_grow
            && fullscreen_target.is_none()
            && resize_target.is_none()
            && focus_target.is_none()
            && geometry_target.is_none()
            && view_move_target.is_none()
        {
            let record = rejected("action_not_observable");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        if targeted
            && fullscreen_target.is_none()
            && resize_target.is_none()
            && focus_target.is_none()
            && geometry_target.is_none()
            && view_move_target.is_none()
        {
            let record = rejected("targeted_action_not_supported");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        let (
            capture,
            old_weight,
            old_fullscreen,
            weight_target,
            old_focus,
            old_view_move,
            old_geometry,
        ) = if let Some(win) = geometry_target {
            let Some(client) = self.engine.state.clients.get(&win) else {
                let record = rejected("target_not_managed");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            let Some(monitor) = self.engine.state.monitors.get(client.monitor) else {
                let record = rejected("target_monitor_missing");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            if !client.is_float() {
                let record = rejected("target_not_floating");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            if client.is_fullscreen() || client.is_maximized() {
                let record = rejected("target_presentation_locked");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            if monitor.ws().id != client.workspace {
                let record = rejected("target_view_hidden");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            let Some(capture) = self.targeted_geometry_capture(win) else {
                let record = rejected("target_not_managed");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            let before = client.geom;
            (capture, None, None, None, None, None, Some((win, before)))
        } else if let Some((win, view_index)) = view_move_target {
            let Some(client) = self.engine.state.clients.get(&win) else {
                let record = rejected("target_not_managed");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            let monitor = client.monitor;
            let before_view = client.workspace.get();
            let Some(expected_view) = self
                .engine
                .state
                .monitors
                .get(monitor)
                .and_then(|monitor| monitor.view_id(view_index))
            else {
                let record = rejected("target_view_missing");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            if self.engine.state.monitors[monitor]
                .view_index(client.workspace)
                .is_none()
            {
                let record = rejected("source_view_missing");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            let Some(instance) = self.window_instance(win) else {
                let record = rejected("target_not_managed");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            (
                super::ActiveOperationCapture {
                    before: std::collections::BTreeMap::new(),
                    requests: std::collections::HashMap::new(),
                    focus: None,
                    view_move: Some(super::ActiveViewMoveCapture {
                        window: instance,
                        monitor,
                        before_view,
                        expected_view: expected_view.get(),
                        expected_desktop: view_index as u32,
                        request_sequence: None,
                    }),
                    overflow: false,
                },
                None,
                None,
                None,
                None,
                Some((win, before_view, expected_view.get())),
                None,
            )
        } else if let Some(win) = focus_target {
            let Some(expected) = self.window_instance(win) else {
                let record = rejected("target_not_managed");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            let before = self
                .engine
                .state
                .x11_input_focus
                .and_then(|focused| self.window_instance(focused));
            let old_focus = self
                .engine
                .state
                .monitors
                .get(self.engine.state.sel_mon)
                .and_then(|monitor| monitor.focused);
            (
                super::ActiveOperationCapture {
                    before: std::collections::BTreeMap::new(),
                    requests: std::collections::HashMap::new(),
                    focus: Some(super::ActiveFocusCapture {
                        before,
                        expected,
                        request_sequence: None,
                    }),
                    view_move: None,
                    overflow: false,
                },
                None,
                None,
                None,
                Some(old_focus),
                None,
                None,
            )
        } else if let Some((win, _)) = fullscreen_target {
            let Some(client) = self.engine.state.clients.get(&win) else {
                let record = rejected("target_not_managed");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            let old_fullscreen = client.is_fullscreen();
            let Some(capture) = self.managed_geometry_capture() else {
                let record = rejected("target_capture_unavailable");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            (
                capture,
                None,
                Some((win, old_fullscreen)),
                None,
                None,
                None,
                None,
            )
        } else if let Some((win, _)) = resize_target {
            let Some((capture, weight, blocked)) = self.grow_target_column_capture(win) else {
                let record = rejected("target_not_resizable");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            if blocked {
                let record = rejected("fullscreen_policy");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            (capture, Some(weight), None, Some(win), None, None, None)
        } else {
            let Some((capture, weight, blocked)) = self.grow_column_capture() else {
                let record = rejected("no_target_column");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            };
            if blocked {
                let record = rejected("fullscreen_policy");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            (capture, Some(weight), None, None, None, None, None)
        };

        self.active_operation = Some(capture);
        if let Err(error) = self.do_action(action) {
            self.active_operation = None;
            let mut record = rejected("execution_failed");
            record.execution = ExecutionState::Failed;
            record.reason = Some(error.to_string());
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        if let Err(error) = self
            .flush_pending()
            .and_then(|()| self.conn.flush().map_err(Into::into))
        {
            self.active_operation = None;
            let mut record = rejected("reconciliation_failed");
            record.execution = ExecutionState::Failed;
            record.reason = Some(error.to_string());
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        let capture =
            self.active_operation
                .take()
                .unwrap_or_else(|| super::ActiveOperationCapture {
                    before: std::collections::BTreeMap::new(),
                    requests: std::collections::HashMap::new(),
                    focus: None,
                    view_move: None,
                    overflow: true,
                });
        if let Some(sequence) = capture
            .focus
            .as_ref()
            .and_then(|focus| focus.request_sequence)
        {
            self.operation_history.supersede_focus_at(sequence);
        }
        let changed_instances: Vec<_> = capture
            .before
            .iter()
            .filter_map(|(win, (instance, before))| {
                let (sequence, expected) = capture.requests.get(win)?;
                (before.as_ref() != Some(expected)).then_some((instance.clone(), *sequence))
            })
            .collect();
        for (instance, sequence) in changed_instances {
            self.operation_history.supersede_at(&instance, sequence);
        }
        let changed = if let Some((win, before, expected)) = old_view_move {
            self.engine
                .state
                .clients
                .get(&win)
                .is_some_and(|client| client.workspace.get() == expected && before != expected)
        } else if let Some((win, before)) = old_geometry {
            self.engine
                .state
                .clients
                .get(&win)
                .is_some_and(|client| client.geom != before)
        } else if let Some(old_focus) = old_focus {
            self.engine
                .state
                .monitors
                .get(self.engine.state.sel_mon)
                .and_then(|monitor| monitor.focused)
                != old_focus
        } else if let Some((win, before)) = old_fullscreen {
            self.engine
                .state
                .clients
                .get(&win)
                .is_some_and(|client| client.is_fullscreen() != before)
        } else {
            old_weight
                .zip(if let Some(win) = weight_target {
                    self.column_weight_for_window(win)
                } else {
                    self.focused_column_weight()
                })
                .is_some_and(|(before, after)| before != after)
        };
        let execution = if changed {
            ExecutionState::CompletedChanged
        } else {
            ExecutionState::CompletedUnchanged
        };
        let mut windows = Vec::with_capacity(capture.before.len());
        let mut unavailable = capture.overflow;
        for (win, (instance, before)) in capture.before {
            // The targeted operation's membership policy is the fixed set of
            // managed instances that received a ConfigureWindow request in its
            // reconciliation. Siblings changed by fullscreen topology are
            // included; untouched clients are not represented as observations.
            if targeted && !capture.requests.contains_key(&win) {
                continue;
            }
            let (request_sequence, expected) =
                if let Some((sequence, expected)) = capture.requests.get(&win) {
                    (Some(*sequence), *expected)
                } else if let Some(client) = self.engine.state.clients.get(&win) {
                    unavailable = true;
                    (
                        None,
                        maverick_sys::Geometry {
                            x: client.geom.x,
                            y: client.geom.y,
                            width: client.geom.w,
                            height: client.geom.h,
                            border_width: client.border_w,
                        },
                    )
                } else {
                    unavailable = true;
                    (
                        None,
                        before.unwrap_or(maverick_sys::Geometry {
                            x: 0,
                            y: 0,
                            width: 0,
                            height: 0,
                            border_width: 0,
                        }),
                    )
                };
            windows.push(maverick_sys::WindowEvidence {
                instance,
                before,
                expected,
                request_sequence,
                superseded_sequence: None,
                observed: None,
                observed_sequence: None,
                status: if request_sequence.is_some() {
                    ObservationState::Pending
                } else {
                    ObservationState::Unavailable
                },
            });
        }
        let focus = capture.focus.map(|focus| {
            let status = if focus.request_sequence.is_some() {
                ObservationState::Pending
            } else {
                ObservationState::Unavailable
            };
            maverick_sys::FocusEvidence {
                before: focus.before,
                expected: focus.expected,
                request_sequence: focus.request_sequence,
                superseded_sequence: None,
                observed_xid: None,
                observed: None,
                observed_sequence: None,
                status,
            }
        });
        let view_move = capture.view_move.map(|move_| {
            let status = if move_.request_sequence.is_some() {
                ObservationState::Pending
            } else {
                ObservationState::Unavailable
            };
            maverick_sys::ViewMoveEvidence {
                window: move_.window,
                monitor: move_.monitor,
                before_view: move_.before_view,
                expected_view: move_.expected_view,
                expected_desktop: move_.expected_desktop,
                request_sequence: move_.request_sequence,
                superseded_sequence: None,
                observed_desktop: None,
                observed_sequence: None,
                status,
            }
        });
        let observation = if focus.is_some() {
            focus
                .as_ref()
                .map_or(ObservationState::Unavailable, |focus| focus.status)
        } else if let Some(move_) = view_move.as_ref() {
            move_.status
        } else if unavailable || windows.is_empty() {
            ObservationState::Unavailable
        } else {
            ObservationState::Pending
        };
        let record = OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence: key.sequence,
            execution,
            observation,
            reason: None,
            windows,
            focus,
            view_move,
            input: None,
        };
        self.operation_history.insert(key, record.clone());
        record.to_json()
    }

    #[cfg(feature = "control-ipc")]
    fn run_input_keycodes_operation(
        &mut self,
        key: maverick_sys::OperationKey,
        win: Window,
        keycodes: Vec<u8>,
    ) -> String {
        use maverick_sys::{ExecutionState, InputEvidence, ObservationState, OperationEvidence};

        let rejected = |reason: &str| OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence: key.sequence,
            execution: ExecutionState::Rejected,
            observation: ObservationState::Unavailable,
            reason: Some(reason.to_string()),
            windows: Vec::new(),
            focus: None,
            view_move: None,
            input: None,
        };
        let Some(client) = self.engine.state.clients.get(&win) else {
            let record = rejected("target_not_managed");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        let Some(monitor) = self.engine.state.monitors.get(client.monitor) else {
            let record = rejected("target_monitor_missing");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        if client.wm_hidden || monitor.ws().id != client.workspace {
            let record = rejected("target_view_hidden");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        if !client.wants_input {
            let record = rejected("target_does_not_accept_direct_input");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        let Some(instance) = self.window_instance(win) else {
            let record = rejected("target_not_managed");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        let setup = self.conn.setup();
        if !(1..=32).contains(&keycodes.len()) {
            let record = rejected("keycode_count_out_of_range");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        for (index, keycode) in keycodes.iter().enumerate() {
            if *keycode < setup.min_keycode || *keycode > setup.max_keycode {
                let record = rejected("keycode_out_of_range");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
            if keycodes[..index].contains(keycode) {
                let record = rejected("duplicate_keycode");
                self.operation_history.insert(key, record.clone());
                return record.to_json();
            }
        }
        let Some(hub) = self.hub.clone() else {
            let record = rejected("control_unavailable");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        if self
            .input_worker_busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            let record = rejected("input_worker_busy");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }

        let queued = OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence: key.sequence,
            execution: ExecutionState::Queued,
            observation: ObservationState::Pending,
            reason: None,
            windows: Vec::new(),
            focus: None,
            view_move: None,
            input: Some(InputEvidence {
                window: instance.clone(),
                keycode: (keycodes.len() == 1).then_some(keycodes[0]),
                keycodes: keycodes.clone(),
                server_processed: false,
                pointer: None,
            }),
        };
        self.operation_history.insert(key.clone(), queued.clone());
        let worker_queued = queued.clone();
        let worker_key = key.clone();
        let worker_generation = key.generation.clone();
        let worker_keycodes = keycodes.clone();
        let atom = self.atoms.maverick_incarnation;
        let spawn = std::thread::Builder::new()
            .name("maverick-xtest-input".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_x11_keycodes_input(&instance, &keycodes, atom)
                }))
                .unwrap_or_else(|_| Err("input_worker_panicked".to_string()));
                let evidence = match result {
                    Ok(()) => OperationEvidence {
                        generation: worker_generation,
                        lease: worker_key.lease,
                        sequence: worker_key.sequence,
                        execution: ExecutionState::CompletedChanged,
                        observation: ObservationState::Unavailable,
                        reason: Some(
                            "server_input_processed_application_handling_unverified".into(),
                        ),
                        windows: Vec::new(),
                        focus: None,
                        view_move: None,
                        input: Some(InputEvidence {
                            window: instance,
                            keycode: (worker_keycodes.len() == 1).then_some(worker_keycodes[0]),
                            keycodes: worker_keycodes,
                            server_processed: true,
                            pointer: None,
                        }),
                    },
                    Err(error) => {
                        let mut failed = worker_queued;
                        failed.execution = ExecutionState::Failed;
                        failed.observation = ObservationState::Unavailable;
                        failed.reason = Some(error);
                        failed
                    }
                };
                let command = maverick_sys::ControlCommand::InputResult {
                    key: worker_key,
                    evidence: Box::new(evidence),
                };
                while !hub.push_command(command.clone()) {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            });
        if let Err(error) = spawn {
            self.input_worker_busy.store(false, Ordering::Release);
            let mut failed = queued;
            failed.execution = ExecutionState::Failed;
            failed.observation = ObservationState::Unavailable;
            failed.reason = Some(format!("input_worker_start_failed: {error}"));
            self.operation_history.insert(key, failed.clone());
            return failed.to_json();
        }
        queued.to_json()
    }

    #[cfg(feature = "control-ipc")]
    fn run_input_pointer_operation(
        &mut self,
        key: maverick_sys::OperationKey,
        win: Window,
        x: i16,
        y: i16,
        button: u8,
    ) -> String {
        use maverick_sys::{
            ExecutionState, InputEvidence, ObservationState, OperationEvidence, PointerEvidence,
        };
        let rejected = |reason: &str| OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence: key.sequence,
            execution: ExecutionState::Rejected,
            observation: ObservationState::Unavailable,
            reason: Some(reason.to_string()),
            windows: Vec::new(),
            focus: None,
            view_move: None,
            input: None,
        };
        let Some(client) = self.engine.state.clients.get(&win) else {
            let record = rejected("target_not_managed");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        let Some(monitor) = self.engine.state.monitors.get(client.monitor) else {
            let record = rejected("target_monitor_missing");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        if client.wm_hidden || monitor.ws().id != client.workspace {
            let record = rejected("target_view_hidden");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        if !client.wants_input {
            let record = rejected("target_does_not_accept_direct_input");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        let Some(instance) = self.window_instance(win) else {
            let record = rejected("target_not_managed");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        let Some(hub) = self.hub.clone() else {
            let record = rejected("control_unavailable");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        };
        if self
            .input_worker_busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            let record = rejected("input_worker_busy");
            self.operation_history.insert(key, record.clone());
            return record.to_json();
        }
        let pointer = PointerEvidence { x, y, button };
        let queued = OperationEvidence {
            generation: key.generation.clone(),
            lease: key.lease,
            sequence: key.sequence,
            execution: ExecutionState::Queued,
            observation: ObservationState::Pending,
            reason: None,
            windows: Vec::new(),
            focus: None,
            view_move: None,
            input: Some(InputEvidence {
                window: instance.clone(),
                keycode: None,
                keycodes: Vec::new(),
                server_processed: false,
                pointer: Some(pointer),
            }),
        };
        self.operation_history.insert(key.clone(), queued.clone());
        let worker_queued = queued.clone();
        let worker_key = key.clone();
        let generation = key.generation.clone();
        let atom = self.atoms.maverick_incarnation;
        let spawn = std::thread::Builder::new()
            .name("maverick-xtest-pointer".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_x11_pointer_input(&instance, x, y, button, atom)
                }))
                .unwrap_or_else(|_| Err("pointer_worker_panicked".to_string()));
                let evidence = match result {
                    Ok(()) => OperationEvidence {
                        generation,
                        lease: worker_key.lease,
                        sequence: worker_key.sequence,
                        execution: ExecutionState::CompletedChanged,
                        observation: ObservationState::Unavailable,
                        reason: Some(
                            "server_input_processed_application_handling_unverified".into(),
                        ),
                        windows: Vec::new(),
                        focus: None,
                        view_move: None,
                        input: Some(InputEvidence {
                            window: instance,
                            keycode: None,
                            keycodes: Vec::new(),
                            server_processed: true,
                            pointer: Some(pointer),
                        }),
                    },
                    Err(error) => {
                        let mut failed = worker_queued;
                        failed.execution = ExecutionState::Failed;
                        failed.observation = ObservationState::Unavailable;
                        failed.reason = Some(error);
                        failed
                    }
                };
                let command = maverick_sys::ControlCommand::InputResult {
                    key: worker_key,
                    evidence: Box::new(evidence),
                };
                while !hub.push_command(command.clone()) {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            });
        if let Err(error) = spawn {
            self.input_worker_busy.store(false, Ordering::Release);
            let mut failed = queued;
            failed.execution = ExecutionState::Failed;
            failed.observation = ObservationState::Unavailable;
            failed.reason = Some(format!("input_worker_start_failed: {error}"));
            self.operation_history.insert(key, failed.clone());
            return failed.to_json();
        }
        queued.to_json()
    }

    #[cfg(feature = "control-ipc")]
    fn targeted_geometry_capture(&self, win: u32) -> Option<super::ActiveOperationCapture> {
        let instance = self.window_instance(win)?;
        let before = self
            .server_geometry
            .get(&win)
            .and_then(|(incarnation, _, geometry)| {
                (*incarnation == instance.incarnation).then_some(*geometry)
            });
        let mut windows = std::collections::BTreeMap::new();
        windows.insert(win, (instance, before));
        Some(super::ActiveOperationCapture {
            before: windows,
            requests: std::collections::HashMap::new(),
            focus: None,
            view_move: None,
            overflow: false,
        })
    }

    #[cfg(feature = "control-ipc")]
    fn managed_geometry_capture(&self) -> Option<super::ActiveOperationCapture> {
        let mut before = std::collections::BTreeMap::new();
        let mut overflow = false;
        for win in self.engine.state.clients.keys().copied() {
            if before.len() >= maverick_sys::operations::OPERATION_WINDOW_CAP {
                overflow = true;
                break;
            }
            let Some(instance) = self.window_instance(win) else {
                overflow = true;
                continue;
            };
            let observed = self
                .server_geometry
                .get(&win)
                .and_then(|(incarnation, _, geom)| {
                    (*incarnation == instance.incarnation).then_some(*geom)
                });
            before.insert(win, (instance, observed));
        }
        if overflow {
            before.clear();
        }
        Some(super::ActiveOperationCapture {
            before,
            requests: std::collections::HashMap::new(),
            focus: None,
            view_move: None,
            overflow,
        })
    }

    #[cfg(feature = "control-ipc")]
    fn grow_column_capture(&self) -> Option<(super::ActiveOperationCapture, f32, bool)> {
        let monitor = self.engine.state.monitors.get(self.engine.state.sel_mon)?;
        let workspace = monitor.ws();
        if workspace.columns.is_empty() {
            return None;
        }
        let column_index = workspace
            .focus
            .column_idx
            .min(workspace.columns.len().saturating_sub(1));
        let column = &workspace.columns[column_index];
        let blocked = monitor
            .focused
            .and_then(|win| self.engine.state.clients.get(&win))
            .is_some_and(crate::types::Client::is_fullscreen)
            || column.windows.iter().any(|win| {
                self.engine
                    .state
                    .clients
                    .get(win)
                    .is_some_and(crate::types::Client::is_fullscreen)
            });
        let mut before = std::collections::BTreeMap::new();
        let mut overflow = false;
        for win in workspace
            .columns
            .iter()
            .flat_map(|item| item.windows.iter().copied())
        {
            if before.len() >= maverick_sys::operations::OPERATION_WINDOW_CAP {
                overflow = true;
                break;
            }
            let Some(instance) = self.window_instance(win) else {
                overflow = true;
                continue;
            };
            let observed = self
                .server_geometry
                .get(&win)
                .and_then(|(incarnation, _, geom)| {
                    (*incarnation == instance.incarnation).then_some(*geom)
                });
            before.insert(win, (instance.clone(), observed));
        }
        if overflow {
            before.clear();
        }
        Some((
            super::ActiveOperationCapture {
                before,
                requests: std::collections::HashMap::new(),
                focus: None,
                view_move: None,
                overflow,
            },
            column.weight,
            blocked,
        ))
    }

    #[cfg(feature = "control-ipc")]
    fn focused_column_weight(&self) -> Option<f32> {
        let monitor = self.engine.state.monitors.get(self.engine.state.sel_mon)?;
        let workspace = monitor.ws();
        let index = workspace
            .focus
            .column_idx
            .min(workspace.columns.len().saturating_sub(1));
        workspace.columns.get(index).map(|column| column.weight)
    }

    #[cfg(feature = "control-ipc")]
    fn column_weight_for_window(&self, win: crate::types::WindowId) -> Option<f32> {
        let client = self.engine.state.clients.get(&win)?;
        let monitor = self.engine.state.monitors.get(client.monitor)?;
        let ws_i = monitor.view_index(client.workspace)?;
        let workspace = monitor.workspaces.get(ws_i)?;
        let ci = workspace
            .columns
            .iter()
            .position(|column| column.windows.contains(&win))?;
        workspace.columns.get(ci).map(|column| column.weight)
    }

    #[cfg(feature = "control-ipc")]
    fn grow_target_column_capture(
        &self,
        win: crate::types::WindowId,
    ) -> Option<(super::ActiveOperationCapture, f32, bool)> {
        let client = self.engine.state.clients.get(&win)?;
        if client.is_float() {
            return None;
        }
        let monitor = self.engine.state.monitors.get(client.monitor)?;
        let ws_i = monitor.view_index(client.workspace)?;
        if monitor.active_index() != ws_i {
            return None;
        }
        let workspace = monitor.workspaces.get(ws_i)?;
        let column_index = workspace
            .columns
            .iter()
            .position(|column| column.windows.contains(&win))?;
        let column = &workspace.columns[column_index];
        let blocked = column.windows.iter().any(|member| {
            self.engine
                .state
                .clients
                .get(member)
                .is_some_and(crate::types::Client::is_fullscreen)
        });
        let mut before = std::collections::BTreeMap::new();
        let mut overflow = false;
        for member in workspace
            .columns
            .iter()
            .flat_map(|column| column.windows.iter().copied())
        {
            if before.len() >= maverick_sys::operations::OPERATION_WINDOW_CAP {
                overflow = true;
                break;
            }
            let Some(instance) = self.window_instance(member) else {
                overflow = true;
                continue;
            };
            let observed = self
                .server_geometry
                .get(&member)
                .and_then(|(incarnation, _, geom)| {
                    (*incarnation == instance.incarnation).then_some(*geom)
                });
            before.insert(member, (instance, observed));
        }
        if overflow {
            before.clear();
        }
        Some((
            super::ActiveOperationCapture {
                before,
                requests: std::collections::HashMap::new(),
                focus: None,
                view_move: None,
                overflow,
            },
            column.weight,
            blocked,
        ))
    }

    /// Re-read the user TOML (the same fail-safe loader used at startup) and
    /// swap it in. A file that cannot be read, or does not parse, is *not* the
    /// configuration this session is running: the loader answers with the
    /// compiled baseline, and adopting that would replace the user's keybinds,
    /// rules, theme and tag count — and reconcile/clamp their windows against the
    /// baseline's tag count. A missing file is treated the same way, even though
    /// it is diagnosed silently: the current config is kept and a warning names
    /// the path and the remedy (`restart` falls back to compiled defaults). A
    /// file that *did* parse is applied even when individual values were
    /// rejected, exactly as at startup — those land in `Diagnostics`, and are not
    /// a reason to refuse the file.
    ///
    /// The decision is taken before any state is touched, so a rejected reload
    /// leaves the running configuration, the workspace list, every client's
    /// workspace and the grabbed keymap exactly as they were. If the tag count
    /// did change, every monitor's workspace list is reconciled
    /// (grown/truncated) before the new keymap is grabbed and everything is
    /// re-arranged.
    pub(super) fn reload_config(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Re-read the same file we booted from: the `--config` override (stored
        // on `self.config_path`) must survive a reload, not be replaced by the
        // XDG default. Fall back to the XDG path only when no override was set.
        let Some(path) = self
            .config_path
            .clone()
            .or_else(crate::userconfig::config_path)
        else {
            log::warn!("reload: no config path available; keeping current config");
            return Ok(());
        };
        // `load_from_path` is the BOOT view and drops this distinction, so read
        // the classified form: `Diagnostics` cannot decide it (a missing file is
        // clean, a rejected value is still applied), and applying a compiled
        // baseline over a live configuration is never what the user asked for.
        // The check sits above `reconcile_workspaces` on purpose — it must run
        // before anything is mutated for a rejected reload to leave the session
        // untouched.
        let (source, cfg, diag) = crate::userconfig::load_from_path_classified(&path);
        crate::userconfig::dump_diagnostics(&path, &diag);
        if source != crate::userconfig::ConfigSource::UserFile {
            log::warn!(
                "reload: '{}' is missing, unreadable or not valid TOML; keeping current config (restart Maverick to fall back to compiled defaults)",
                path.display()
            );
            return Ok(());
        }

        let tags_changed =
            cfg.n_tags != self.engine.cfg.n_tags || cfg.tag_names != self.engine.cfg.tag_names;
        let geometry_changed = cfg.gaps_inner != self.engine.cfg.gaps_inner
            || cfg.gaps_outer != self.engine.cfg.gaps_outer
            || cfg.smart_gaps != self.engine.cfg.smart_gaps
            || cfg.border_w != self.engine.cfg.border_w
            || cfg.accordion_boost != self.engine.cfg.accordion_boost
            || cfg.n_tags != self.engine.cfg.n_tags;
        // (window, monitor) pairs re-homed by the shrink, so their
        // `_NET_WM_DESKTOP` can be re-emitted at the new position.
        let mut clamped_wins: Vec<(WindowId, usize)> = Vec::new();
        if tags_changed {
            // Shrink first (one View at a time, so each removal re-homes onto a
            // View that still exists), then grow.
            for mi in 0..self.engine.state.monitors.len() {
                while self.engine.state.monitors[mi].workspaces.len() > cfg.n_tags.max(1) {
                    let pos = self.engine.state.monitors[mi].workspaces.len() - 1;
                    let survivor = self.engine.state.monitors[mi]
                        .workspaces
                        .get(pos.saturating_sub(1))
                        .map(|ws| ws.id);
                    let Some(survivor) = survivor else { break };
                    let dropped = self.engine.state.monitors[mi].workspaces[pos].id;
                    for win in self.engine.state.rehome_clients(mi, dropped, survivor) {
                        clamped_wins.push((win, mi));
                    }
                    self.engine.state.monitors[mi].remove_view_at(pos);
                }
            }
            for mon in &mut self.engine.state.monitors {
                mon.reconcile_workspaces(cfg.n_tags);
            }
        }

        let keymap = build_keymap(&cfg);
        let rebind = keymap != self.keymap;
        self.engine.cfg = cfg;
        // A reload that leaves the keybindings untouched must not rebuild or
        // regrab the keymap: `grab_keys` ungrabs everything first, and a chord
        // arriving in that window is delivered to whatever has the focus
        // instead of the WM, so it is silently lost. Rebinding is only owed
        // when the resolved map actually changed.
        if rebind {
            self.keymap = keymap;
            self.grab_keys()?;
        }

        // Republish EWMH desktop state for external bars/taskbars. Only the
        // count/names need a refresh here — `_NET_CURRENT_DESKTOP` must NOT be
        // reset (it would yank the active tag back to 0 on every reload).
        // Any client whose workspace was clamped also needs its `_NET_WM_DESKTOP`
        // re-emitted so the new desktop index is reflected.
        if tags_changed {
            self.update_ewmh_desktop_count()?;
            for (win, mi) in clamped_wins {
                // `_NET_WM_DESKTOP` is a *position*, so it is resolved from the
                // client's new `ViewId` rather than carried over.
                let Some(mon) = self.engine.state.monitors.get(mi) else {
                    continue;
                };
                let ws = self
                    .engine
                    .state
                    .clients
                    .get(&win)
                    .and_then(|c| mon.view_index(c.workspace))
                    .unwrap_or(0);
                let _ = self.conn.change_property32(
                    PropMode::REPLACE,
                    win,
                    self.atoms.net_wm_desktop,
                    AtomEnum::CARDINAL,
                    &[ws as u32],
                );
            }
        }

        for mi in 0..self.engine.state.monitors.len() {
            // The old offset belongs to the previous ribbon geometry. Retarget
            // before projecting, but preserve deliberate pans on unchanged or
            // non-geometric reloads.
            if geometry_changed {
                self.retarget_cameras(mi);
            }
            self.arrange(mi)?;
        }
        log::info!(
            "reload: {} tags, {} keybinds, {} rules, {} autostart",
            self.engine.cfg.tag_names.len(),
            self.engine.cfg.keybinds.len(),
            self.engine.cfg.rules.len(),
            self.engine.cfg.autostart.len(),
        );
        Ok(())
    }

    /// Publish a fresh JSON state snapshot to the hub, but only when it changed.
    ///
    /// Granular `focus`/`workspace` lines for `subscribe` clients do not come
    /// from here: they are produced by the typed `EventBus` via `HubEventSink`,
    /// so a single source of truth describes every transition.
    #[cfg(feature = "control-ipc")]
    pub(super) fn publish_state(&mut self) {
        let hub = match &self.hub {
            Some(h) => h.clone(),
            None => return,
        };
        let json = state_json(&self.engine.state, &self.engine.cfg);
        if json != self.last_state_json {
            hub.publish_state(json.clone());
            self.last_state_json = json;
        }
    }
}

/// Build the argv for a restart re-exec, preserving the session id.
///
/// The session id is the filesystem key for the runtime directory, the control
/// socket and the identity ficha, and a hand-started WM's argv carries no
/// `--session-id` — so a re-exec from `launch_args` alone mints a fresh random
/// id and relocates all three. Anything that resolved the instance before the
/// restart (`MAVERICK_INSTANCE`, exported to every child at startup) then names
/// paths that no longer exist. Re-passing the current id keeps the socket path
/// stable across restarts.
#[cfg(feature = "control-ipc")]
fn restart_args(launch_args: &[String], session_id: &str) -> Vec<String> {
    let mut args = launch_args.to_vec();
    if !args.iter().any(|a| a == "--session-id") {
        args.push("--session-id".to_string());
        args.push(session_id.to_string());
    }
    args
}

#[cfg(all(test, feature = "control-ipc"))]
mod tests {
    use super::restart_args;

    #[test]
    fn restart_preserves_a_random_session_id() {
        let launch = vec!["--debug".to_string()];
        let args = restart_args(&launch, "abc123-def456");
        assert_eq!(
            args,
            vec![
                "--debug".to_string(),
                "--session-id".to_string(),
                "abc123-def456".to_string()
            ]
        );
    }

    #[test]
    fn restart_leaves_an_explicit_session_id_untouched() {
        let launch = vec![
            "--session-id".to_string(),
            "debug".to_string(),
            "--debug".to_string(),
        ];
        let args = restart_args(&launch, "should-not-be-used");
        assert_eq!(
            args,
            vec![
                "--session-id".to_string(),
                "debug".to_string(),
                "--debug".to_string()
            ]
        );
    }

    #[test]
    fn restart_appends_to_empty_launch_args() {
        let args = restart_args(&[], "sid");
        assert_eq!(args, vec!["--session-id".to_string(), "sid".to_string()]);
    }
}
