//! Window lifecycle: scan, manage, unmanage, apply rules.
//!
//! `manage` is the core of the client lifecycle. It creates
//! a `Client`, pipelines the property reads, parses
//! title/class/window-type/state/size-hints,
//! applies rules, and maps the window. `unmanage` reverses
//! it: remove from state and refocus.
//!
//! # Manage pipeline (pipelined property read)
//!
//! Geometry and property requests are pipelined before any
//! `.reply()` is called. This includes transient ownership along with title,
//! class, window type, state, PID, hints and size hints.
//!
//! # Transient deferral
//!
//! If a window's `WM_TRANSIENT_FOR` parent is not yet
//! managed, the window is deferred into `pending_transients`
//! and re-homed when the parent is managed (`relink_pending_transients`).
//! The inherited workspace is the parent's workspace.
//!
//! # Fullscreen/Maximize on map
//!
//! Map-time `_NET_WM_STATE` flags are handled via
//! `FullscreenPolicy::Deny` (the default): the client's
//! request is dropped and the window opens as a normal tile.
//! This is the WM invariant — apps that "remember" being
//! maximized/fullscreen must not force that on the user.
//! A per-rule `honor_initial_state` escape hatch exists
//! for legitimate cases.
//!
//! # Floating
//!
//! A window floats for exactly three reasons, and nothing else: a protocol
//! signal its own properties carry (`_NET_WM_WINDOW_TYPE` dialog/utility/
//! menu/toolbar/splash, `_NET_WM_STATE_MODAL`, a fixed-size `WM_NORMAL_HINTS`,
//! `WM_TRANSIENT_FOR`), a `[[rules]]` entry with `float = true`, or float state
//! restored from a previous session. Per-application policy such as
//! "portals float" can be expressed as a user `[[rules]]` entry. The shipped
//! rule list is empty. There is no hard-coded list here:
//! policy the user cannot see or override is not configuration.
//!
//! # Focus on manage
//!
//! `decide_manage_focus` chooses between deferring focus
//! (global `PendingFocus` slot, used when the overlay owner
//! must stay focused) and focusing the new window.
//!
//! # Safety
//!
//! `sync_window_prefs` is fire-and-forget: two properties
//! written on every manage/toggle with no error handling.
//! The X11 calls are safe because the connection is alive.

use super::render::normalize_float_request;
use super::*;
use crate::core::layout::fs_ctx;
use x11rb::protocol::shape::ConnectionExt as _;

// Observability macro for the `input-trace` feature.
// Defined only when its feature is on: every call site is behind the same
// `cfg`, so a build without the feature compiles none of them and has no
// use for the macro at all.
#[cfg(feature = "input-trace")]
macro_rules! itrace {
    ($($arg:tt)*) => {{
        eprintln!("[INPUT-TRACE] {}", format!($($arg)*));
    }};
}
// Observability macro for the `window-trace` feature.
// Defined only when its feature is on: every call site is behind the same
// `cfg`, so a build without the feature compiles none of them and has no
// use for the macro at all.
#[cfg(feature = "window-trace")]
macro_rules! wtrace {
    ($($arg:tt)*) => {{
        eprintln!("[WINDOW-TRACE] {}", format!($($arg)*));
    }};
}
impl WindowManager {
    pub(super) fn scan_windows(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let tree = match self.conn.query_tree(self.root)?.reply() {
            Ok(t) => t,
            Err(e) => {
                log::warn!("Failed to query window tree: {}", e);
                return Ok(());
            }
        };

        // Pipeline window attributes — fire all requests, then collect replies.
        let mut cookies: Vec<(Window, _)> = Vec::with_capacity(tree.children.len());
        for &w in &tree.children {
            if let Ok(c) = self.conn.get_window_attributes(w) {
                cookies.push((w, c));
            }
        }
        let mut wins = Vec::with_capacity(cookies.len());
        for (w, c) in cookies {
            if let Ok(a) = c.reply() {
                wins.push((w, a));
            }
        }

        for (w, a) in wins {
            if !a.override_redirect && a.map_state == MapState::VIEWABLE {
                if let Err(e) = self.manage(w, &a) {
                    log::warn!("Failed to manage window {}: {}", w, e);
                }
            }
        }
        Ok(())
    }

    pub(super) fn manage(
        &mut self,
        win: Window,
        attrs: &GetWindowAttributesReply,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if attrs.override_redirect {
            let _ = self.conn.map_window(win);
            return Ok(());
        }
        if self.engine.state.clients.contains_key(&win) {
            return Ok(());
        }
        crate::work::bump(crate::work::Work::ClientsInspected);

        let mon_idx = self.engine.state.sel_mon;
        // A new window joins the selected monitor's *current* View, resolved to its
        // identity so the placement below is keyed on the same `ViewId` the client
        // record will carry.
        let view = self.engine.state.monitors[mon_idx].ws().id;

        let mut client = Client::new(win, mon_idx, view);
        client.border_w = self.engine.cfg.border_w;

        let mut unmanaged = false;
        // `WM_PROTOCOLS` is read in the same pipeline as the other map-time
        // properties: the first `focus()` of this window then hits the cache
        // instead of paying a second round trip.
        let protocols_list;
        let transient_reply;
        #[cfg(feature = "control-ipc")]
        #[cfg(feature = "control-ipc")]
        let initial_server_geometry;

        // Pipeline all property reads — fire all requests before any reply.
        // Scoped so Cookies (which borrow self.conn) are dropped before &mut self calls below.
        {
            let c_geometry = self.conn.get_geometry(win)?;
            let c_transient = self.conn.get_property(
                false,
                win,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                0,
                1,
            )?;
            let c_title_net = self.conn.get_property(
                false,
                win,
                self.atoms.net_wm_name,
                self.atoms.utf8_string,
                0,
                256,
            )?;
            let c_title_wm =
                self.conn
                    .get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)?;
            let c_class =
                self.conn
                    .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?;
            let c_wtype = self.conn.get_property(
                false,
                win,
                self.atoms.net_wm_window_type,
                AtomEnum::ATOM,
                0,
                32,
            )?;
            let c_wstate = self.conn.get_property(
                false,
                win,
                self.atoms.net_wm_state,
                AtomEnum::ATOM,
                0,
                32,
            )?;
            let c_hints = self.conn.get_property(
                false,
                win,
                self.atoms.wm_hints,
                self.atoms.wm_hints,
                0,
                9,
            )?;
            // `_NET_WM_PID` is a single CARD32: the client's own process id. It
            // is read once here and never re-read — a client that changes it
            // after mapping is not something any tool needs to follow, and
            // manage time is the moment the window→process link is defined.
            let c_pid = self.conn.get_property(
                false,
                win,
                self.atoms.net_wm_pid,
                AtomEnum::CARDINAL,
                0,
                1,
            )?;
            let c_size = self.conn.get_property(
                false,
                win,
                AtomEnum::WM_NORMAL_HINTS,
                AtomEnum::WM_SIZE_HINTS,
                0,
                18,
            )?;
            let c_protocols = self.conn.get_property(
                false,
                win,
                self.atoms.wm_protocols,
                AtomEnum::ATOM,
                0,
                32,
            )?;

            #[cfg(feature = "control-ipc")]
            let geometry_sequence = c_geometry.sequence_number();
            let geom_r = match c_geometry.reply() {
                Ok(g) => g,
                Err(e) => {
                    log::warn!("Failed to get geometry for window {}: {}", win, e);
                    return Ok(());
                }
            };
            #[cfg(feature = "control-ipc")]
            {
                initial_server_geometry = Some((
                    maverick_sys::Geometry {
                        x: i32::from(geom_r.x),
                        y: i32::from(geom_r.y),
                        width: u32::from(geom_r.width),
                        height: u32::from(geom_r.height),
                        border_width: u32::from(geom_r.border_width),
                    },
                    geometry_sequence,
                ));
            }
            client.geom = Rect::new(
                geom_r.x as i32,
                geom_r.y as i32,
                geom_r.width as u32,
                geom_r.height as u32,
            );
            client.saved_geom = client.geom;
            // Keep the error until after the unmanaged-window branch, which
            // never required a transient property in the first place.
            transient_reply = c_transient.reply();

            if let Ok(ref prop) = c_title_net.reply() {
                if !prop.value.is_empty() {
                    client.name = String::from_utf8_lossy(&prop.value).into_owned();
                }
            }
            if client.name.is_empty() {
                if let Ok(ref prop) = c_title_wm.reply() {
                    client.name = String::from_utf8_lossy(&prop.value).into_owned();
                }
            }

            if let Ok(ref prop) = c_class.reply() {
                let s = String::from_utf8_lossy(&prop.value);
                let mut parts = s.split('\0');
                client.instance = parts.next().unwrap_or("").to_string();
                client.class = parts.next().unwrap_or("").to_string();
            }

            // `value32()` yields nothing when the property is absent or not
            // 32-bit aligned, which is how "no `_NET_WM_PID`" and "garbage
            // `_NET_WM_PID`" both arrive. A recorded pid of 0 means "no process"
            // to every consumer (`kill(0, …)` would signal the whole group), so
            // it is normalized to `None` here rather than at each read site.
            if let Ok(ref prop) = c_pid.reply() {
                client.pid = prop
                    .value32()
                    .and_then(|mut ids| ids.next())
                    .filter(|&p| p != 0);
            }

            if let Ok(ref prop) = c_wtype.reply() {
                if prop.type_ == u32::from(AtomEnum::ATOM) {
                    let atoms: Vec<u32> = prop
                        .value32()
                        .map(std::iter::Iterator::collect)
                        .unwrap_or_default();
                    for a in atoms {
                        if let Some(n) = self.window_type_name(a) {
                            client.window_types.push(n.to_string());
                        }
                        if a == self.atoms.net_wm_window_type_desktop
                            || a == self.atoms.net_wm_window_type_dock
                        {
                            unmanaged = true;
                        }
                        if a == self.atoms.net_wm_window_type_dialog
                            || a == self.atoms.net_wm_window_type_utility
                            || a == self.atoms.net_wm_window_type_menu
                            || a == self.atoms.net_wm_window_type_toolbar
                            || a == self.atoms.net_wm_window_type_splash
                        {
                            client.flags.set(WinFlags::FLOAT);
                        }
                    }
                }
            }

            if unmanaged {
                if let Err(e) = self.conn.map_window(win) {
                    log::warn!("failed to map window {}: {}", win, e);
                }
            }

            if let Ok(ref sp) = c_wstate.reply() {
                if sp.type_ == u32::from(AtomEnum::ATOM) {
                    let atoms: Vec<u32> = sp
                        .value32()
                        .map(std::iter::Iterator::collect)
                        .unwrap_or_default();
                    for a in atoms {
                        if a == self.atoms.net_wm_state_fullscreen {
                            client.flags.set(WinFlags::FULLSCREEN);
                        }
                        if a == self.atoms.net_wm_state_maximized_vert {
                            client.flags.set(WinFlags::MAXIMIZED_V);
                        }
                        if a == self.atoms.net_wm_state_maximized_horiz {
                            client.flags.set(WinFlags::MAXIMIZED_H);
                        }
                        if a == self.atoms.net_wm_state_modal {
                            client.flags.set(WinFlags::FLOAT);
                        }
                    }
                }
            }

            // `WM_HINTS` goes through the same pure parser as the
            // `PropertyNotify` refresh, for the same reason the size hints do
            // below: a client that rewrites the property mid-life must be read
            // exactly as it would have been had it rewritten it before mapping,
            // and two hand-written copies of the same decode are where the
            // input model silently goes stale.
            if let Ok(ref prop) = c_hints.reply() {
                if let Some(vals) = prop.value32() {
                    let v: Vec<u32> = vals.collect();
                    if let Some((wants_input, urgent)) = parse_wm_hints(&v) {
                        client.wants_input = wants_input;
                        if urgent {
                            client.flags.set(WinFlags::URGENT);
                        }
                    }
                }
            }

            // Process size hints through the single pure parser shared with the
            // `PropertyNotify` refresh, so map-time and mid-life constraints
            // can never disagree on the same window.
            if let Ok(ref prop) = c_size.reply() {
                if let Some(vals) = prop.value32() {
                    let v: Vec<u32> = vals.collect();
                    if let Some(h) = parse_wm_normal_hints(&v) {
                        client.hints = h;
                        if fixed_size_hints(&h) {
                            client.flags.set(WinFlags::FLOAT);
                        }
                    }
                }
            }
            // A failed read is not cached: `has_protocol` retries it, and a
            // window that is already gone answers false.
            protocols_list = c_protocols
                .reply()
                .ok()
                .and_then(|prop| prop.value32().map(Iterator::collect::<Vec<u32>>));
        } // cookies dropped here
        if let Some(list) = protocols_list {
            self.protocols.borrow_mut().insert(win, list);
        }

        if unmanaged {
            // Docks and desktops are mapped but not managed: they reserve screen
            // space through `_NET_WM_STRUT[_PARTIAL]` instead.
            self.apply_dock_strut(win)?;
            return Ok(());
        }

        // transient → inherit parent workspace, and remember the parent's real
        // (stored) geometry so we can center on it below — never on whatever X
        // reports for the parent's *live* position, which can be its off-screen
        // hidden coordinates if a workspace switch is racing this manage() call
        // (see hide_offscreen() in render.rs).
        let mut transient_parent_geom: Option<Rect> = None;
        if let Some(parent) = transient_reply?
            .value32()
            .and_then(|mut values| values.next())
            .filter(|&parent| parent != 0 && parent != self.root)
        {
            // Always record the intended parent, even if it isn't managed yet —
            // a popup (KakaoTalk / Telegram / file pickers) can map *before* its
            // owner. We relink the child once the parent appears
            // (`relink_pending_transients`), inheriting the right
            // monitor/workspace instead of stranding it on the focused one.
            client.transient_parent = Some(parent);
            if let Some(pc) = self.engine.state.clients.get(&parent) {
                client.workspace = pc.workspace;
                client.monitor = pc.monitor;
                client.flags.set(WinFlags::FLOAT);
                transient_parent_geom = Some(pc.geom);
            } else {
                // Parent not managed yet. Defer, but still treat the child as a
                // float — a transient popup is always a float, and we don't want
                // it inserted into a ribbon column in the meantime.
                client.flags.set(WinFlags::FLOAT);
                self.engine.state.pending_transients.push(win);
            }
        }

        // Restore float/geometry persisted by a previous Maverick instance
        // (a `--replace` or in-place restart). Applies only when the atom says
        // the window was floating — tiled windows are re-tiled by our engine.
        let restored_geom = {
            let (was_float, geom) = self.read_float_prefs(win);
            if was_float {
                client.flags.set(WinFlags::FLOAT);
            }
            geom
        };

        let restoring = self
            .restart_snapshot
            .as_ref()
            .is_some_and(|s| s.layout.contains(win));
        if !restoring {
            self.apply_rules(&mut client);
        }
        if let Some(snapshot) = &self.restart_snapshot {
            snapshot.layout.restore_client(&mut client);
        }

        // Apply per-rule opacity, if any. _NET_WM_WINDOW_OPACITY is a 32-bit
        // cardinal in the range 0 (transparent) – 0xFFFFFFFF (opaque). It is
        // read by whatever composites the display, so it is published whether
        // or not one is running — which is why a rule that sets it is never
        // rejected.
        if let Some(op) = client.opacity {
            let alpha = (op.clamp(0.0, 1.0) * u32::MAX as f32) as u32;
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                win,
                self.atoms.net_wm_window_opacity,
                AtomEnum::CARDINAL,
                &[alpha],
            );
        }

        // Center floating windows ourselves rather than trusting the raw X
        // geometry captured above (`geom`/`geom_r`): toolkits position dialogs
        // relative to their parent's *current on-screen* placement, which is
        // wrong if the parent happens to be hidden off-screen mid-switch, and
        // portal-spawned pickers (no real WM_TRANSIENT_FOR) get no placement
        // help from X at all. Width/height from the original request are kept
        // — only position is recomputed.
        if client.is_float() {
            let target = if let Some(pg) = transient_parent_geom {
                Rect::new(
                    pg.x + (pg.w as i32 - client.geom.w as i32) / 2,
                    pg.y + (pg.h as i32 - client.geom.h as i32) / 2,
                    client.geom.w,
                    client.geom.h,
                )
            } else if client.monitor < self.engine.state.monitors.len() {
                let wa = self.engine.state.monitors[client.monitor].workarea;
                Rect::new(
                    wa.x + (wa.w as i32 - client.geom.w as i32) / 2,
                    wa.y + (wa.h as i32 - client.geom.h as i32) / 2,
                    client.geom.w,
                    client.geom.h,
                )
            } else {
                client.geom
            };
            if client.monitor < self.engine.state.monitors.len() {
                let wa = self.engine.state.monitors[client.monitor].workarea;
                // Normalize once with the client's hints (see
                // `layout::normalize_float_geom`) so the newborn float is already
                // a fixed point and the first `arrange` does not correct it (a
                // jitter that would persist until the user dragged it).
                client.geom = normalize_float_request(target, client.hints, wa, client.border_w);
            } else {
                client.geom = target;
            }
            client.saved_geom = client.geom;
        }

        // Rule geometry (forced size/position) overrides the auto-centering.
        if !restoring {
            self.apply_rule_geometry(&mut client);
        }

        // A restored (persisted) geometry wins over every heuristic — it is
        // the user's explicit floating position from before the restart.
        if let Some(g) = restored_geom {
            client.geom = g;
            client.saved_geom = g;
        }
        if let Some(snapshot) = &self.restart_snapshot {
            snapshot.layout.restore_client(&mut client);
        }

        // The border is applied by the Reconciler through `arrange` (the sole
        // owner of `configure_window`). Emitting it here as a separate
        // `ConfigureWindow` would race `arrange`: two configures (loose border +
        // full geometry) and two `ConfigureNotify`s with different positions,
        // which the float sink then classifies as a client-driven change and
        // re-asserts over, bouncing the window until the next `arrange`.
        let _ = self.conn.change_window_attributes(
            win,
            &ChangeWindowAttributesAux::new()
                .border_pixel(self.engine.cfg.col_normal)
                .event_mask(
                    EventMask::ENTER_WINDOW
                        | EventMask::POINTER_MOTION
                        | EventMask::FOCUS_CHANGE
                        | EventMask::PROPERTY_CHANGE
                        | EventMask::STRUCTURE_NOTIFY,
                ),
        );
        let _ = self.conn.shape_select_input(win, true);

        self.grab_buttons(win)?;
        // Read `WM_PROTOCOLS` now, while mapping, so the first `focus()` of this
        // window is not the one that pays the round trip.
        let _ = self.has_protocol(win, self.atoms.wm_take_focus);

        // `_NET_FRAME_EXTENTS` is published by `emit_geometry` (the single X
        // geometry sink) when the `arrange` below applies the first configure, so
        // it always mirrors the border actually in effect — including later
        // fullscreen/maximize transitions that change it.
        let _ = self.set_wm_state(win, 1);

        let view = client.workspace;
        let mon_i = client.monitor;
        let is_fl = client.is_float();

        self.engine.state.add_client(client);
        #[cfg(feature = "control-ipc")]
        self.register_window_incarnation(win, initial_server_geometry)?;

        // Resolved from the client's own `ViewId`: a hotplug or a reload between
        // construction and placement must not drop the window into a View that
        // does not exist.
        if let Some(ws_i) = self.engine.state.monitors[mon_i].view_index(view) {
            if is_fl {
                self.engine.state.monitors[mon_i].workspaces[ws_i]
                    .floats
                    .push(win);
            } else {
                // Capture emptiness BEFORE adding so we know whether to snap.
                let was_empty = self.engine.state.monitors[mon_i].workspaces[ws_i].is_empty();
                self.engine.state.monitors[mon_i].workspaces[ws_i]
                    .add_tiled(win, self.engine.cfg.column_width);
                let wa = self.engine.state.monitors[mon_i].workarea;
                let fs = fs_ctx(
                    &self.engine.state.clients,
                    &self.engine.state.monitors[mon_i].workspaces[ws_i],
                    self.engine.state.monitors[mon_i].screen,
                );
                let scroll = ideal_scroll(
                    &self.engine.state.monitors[mon_i].workspaces[ws_i],
                    &self.engine.cfg.layout(),
                    wa,
                    fs,
                );
                let cam = &mut self.engine.state.monitors[mon_i].workspaces[ws_i].camera;
                if was_empty {
                    cam.snap(scroll)
                } else {
                    // Through `retarget`, for the same reason as the teardown
                    // path below: a new window lengthens the ribbon, so the
                    // destination moves and the camera has to land on it rather
                    // than keep the offset it had.
                    cam.set_offset(scroll)
                }
            }
        }

        self.client_list_dirty = true;

        // Adopt the whole tree before projecting or offering focus. Temporary
        // placement during scanning must not overwrite the handoff's state.
        if self.restart_snapshot.is_some() {
            return Ok(());
        }

        // Persist float status + geometry so a restart leaves exactly this.
        self.sync_window_prefs(win);

        // Announce the new client on the typed EventBus (the sink narrates it
        // to `subscribe` clients). `Window` and `WindowId` share the u32 id
        // space, so no conversion is needed at this edge.
        self.engine
            .notify(crate::core::event::Event::WindowMapped(win));

        // Inform EWMH-aware taskbars (polybar, eww, etc.) which desktop this window is on.
        // `_NET_WM_DESKTOP` is a *position*, so it is resolved from the View the
        // client was placed in rather than carried over from the identity.
        let ws_i = self
            .engine
            .state
            .monitors
            .get(mon_i)
            .and_then(|m| m.view_index(view))
            .unwrap_or(0);
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atoms.net_wm_desktop,
            AtomEnum::CARDINAL,
            &[ws_i as u32],
        );

        let _ = self.conn.map_window(win);

        // The camera is already positioned just above: the `was_empty ? snap :
        // target` branch keeps the focused column visible without teleporting
        // when other windows already exist. A second unconditional `snap` here
        // would discard that choice, so arrange directly.
        self.arrange(mon_i)?;

        // Presentation-aware focus policy (EWMH focus stealing): a new window
        // must never yank input away from a live fullscreen/maximized overlay.
        // The *decision* is pure and lives in core (`decide_manage_focus`): a
        // window owned by the presented overlay (dialog) takes focus; anything
        // else is deferred behind the overlay via the global `pending_focus`
        // slot, which carries the exact monitor/workspace/owner context so a
        // deferred window is never orphaned when the overlay tears down on a
        // non-active workspace or non-selected monitor.
        let intent = crate::core::commands::decide_manage_focus(&self.engine.state, win);
        match intent {
            crate::core::commands::ManageFocusIntent::Defer {
                owner,
                monitor,
                workspace,
            } => {
                // `decide_manage_focus` hands back the View's *position*; the
                // deferral records the View's identity, so the context survives a
                // View being inserted or removed ahead of it.
                let workspace = self
                    .engine
                    .state
                    .monitors
                    .get(monitor)
                    .and_then(|m| m.workspaces.get(workspace))
                    .map(|ws| ws.id);
                if let Some(c) = self.engine.state.clients.get_mut(&win) {
                    c.flags.set(WinFlags::URGENT);
                }
                self.write_net_wm_state(win);
                // Keep `mon.focused` pointing at the overlay so logical == real.
                // Record the deferral in the global slot with full context.
                #[cfg(feature = "input-trace")]
                itrace!(
                    "manage() -> DEFER win={:#x} behind overlay {:#x} (mon={}, view={:?}); X input focus stays on overlay",
                    win, owner, monitor, workspace
                );
                let Some(workspace) = workspace else {
                    return Ok(());
                };
                self.engine.state.pending_focus = Some(crate::types::PendingFocus {
                    window: win,
                    owner,
                    monitor,
                    workspace,
                });
                return Ok(());
            }
            crate::core::commands::ManageFocusIntent::Focus(_) => {
                // Unmanaged-by-overlay window: focus it through the sole X sink.
                self.focus(Some(win))?;
                // A maximize overlay is presented exactly while it holds the
                // focus, so focusing a window owned by the presented overlay
                // takes that overlay off the focus and with it the presentation
                // a previously queued `pending_focus` was waiting behind. The
                // engine runs this reconciliation after every `Command`, but
                // this path reaches X through the sink rather than through a
                // command, so the deferral has to be resolved here or it is left
                // queued behind an overlay that can no longer come back — the
                // input focus would then land on a window nobody can see.
                if let Some(resolved) =
                    crate::core::commands::reconcile_pending_focus_after_transition(
                        &mut self.engine.state,
                    )
                {
                    self.focus(Some(resolved))?;
                }
                #[cfg(feature = "window-trace")]
                // The trace reports the View's *identity*, which is what the client
                // record holds and what a trace reader needs to correlate with
                // `ViewId` from the `workspace`/`pending_focus` lines.
                wtrace!(
                    "manage() -> FOCUS win={:#x} mon={} view={:?} (transient_parent={:?})",
                    win,
                    self.engine.state.clients.get(&win).map_or(0, |c| c.monitor),
                    self.engine.state.clients.get(&win).map(|c| c.workspace),
                    self.engine
                        .state
                        .clients
                        .get(&win)
                        .and_then(|c| c.transient_parent)
                );
                self.relink_pending_transients()?;
            }
        }

        // A popup (KakaoTalk / Telegram / file picker) may have mapped *before*
        // the window we just managed — its owner. Relink any deferred transients
        // whose parent is now present so they land on the right monitor/workspace
        // instead of stranding on whatever was focused at their map time.
        self.relink_pending_transients()?;

        Ok(())
    }

    pub(super) fn unmanage(
        &mut self,
        win: Window,
        destroyed: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.forensic_state(
            win,
            "unmanage_enter",
            if destroyed {
                "CLIENT_DESTROY"
            } else {
                "CLIENT_UNMAP"
            },
        );
        // A double Unmap+Destroy is routine; a second pass finds nothing to
        // remove and returns here.
        let client = match self.engine.state.remove_client(win) {
            Some(c) => c,
            None => return Ok(()),
        };
        #[cfg(feature = "control-ipc")]
        if let Some(instance) = self.window_instance(win) {
            self.operation_history.close_window(instance);
            self.window_incarnations.remove(&win);
            self.server_geometry.remove(&win);
        }
        // Drop the reconciler's record of this window so a remap re-emits a full
        // configure (its previous applied rect is no longer valid).
        self.applied.forget(win);
        self.shape_mask_cache.remove(&win);
        self.frame_extents.remove(&win);
        self.protocols.borrow_mut().remove(&win);

        // Announce the departure on the typed EventBus.
        self.engine
            .notify(crate::core::event::Event::WindowUnmapped(win));

        if !destroyed {
            let _ = self.conn.configure_window(
                win,
                &ConfigureWindowAux::new().border_width(client.old_border_w),
            );
            let _ = self.set_wm_state(win, 0);
            let _ = self.conn.ungrab_button(ButtonIndex::ANY, win, ModMask::ANY);
        }

        self.client_list_dirty = true;
        let mon_i = client.monitor;

        // Clear any dangling reference to the just-removed window in the
        // per-monitor stacking cache. `stack_overlay` reads it and would
        // otherwise issue a configure/raise on a dead WindowId (only a swallowed
        // BadWindow, but avoidable). The window belonged to `mon_i`, so only
        // that monitor's entries can name it.
        if let Some(order) = self.last_stack_order.get_mut(&mon_i) {
            order.retain(|&w| w != win);
        }
        // An outstanding root offer dies with its window: without this, a
        // later probe reading root/`None` for a recycled logical slot could
        // mistake itself for the dead offer's echo and stay quiet instead of
        // repairing. (`ViewId`s are never reused, but X11 ids are.)
        if self.root_focus_pending == Some(win) {
            self.root_focus_pending = None;
        }
        if self
            .take_focus_pending
            .is_some_and(|(pending, _)| pending == win)
        {
            self.take_focus_pending = None;
        }

        // The monitor — or the View the window was placed in — may no longer exist
        // after a hotplug.
        if let Some(ws_i) = self
            .engine
            .state
            .monitors
            .get(mon_i)
            .and_then(|m| m.view_index(client.workspace))
        {
            let wa = self.engine.state.monitors[mon_i].workarea;
            let fs = fs_ctx(
                &self.engine.state.clients,
                &self.engine.state.monitors[mon_i].workspaces[ws_i],
                self.engine.state.monitors[mon_i].screen,
            );
            let scroll = ideal_scroll(
                &self.engine.state.monitors[mon_i].workspaces[ws_i],
                &self.engine.cfg.layout(),
                wa,
                fs,
            );
            let now_empty = self.engine.state.monitors[mon_i].workspaces[ws_i].is_empty();
            let cam = &mut self.engine.state.monitors[mon_i].workspaces[ws_i].camera;
            if now_empty {
                cam.snap(0.0)
            } else {
                // Through `retarget`, not a bare field write. A held
                // `Mod4+]` recomputes the destination for every close, and
                // `retarget` ignores a destination that is not finite so a
                // poisoned scroll keeps the last offset the server was told
                // about instead of writing a NaN into a `ConfigureWindow`.
                cam.set_offset(scroll)
            }
        }

        let _ = self.arrange(mon_i);
        // `remove_client` (above) may have already cleared the global deferral
        // slot because this window was its `owner` (the presented overlay) or
        // its `window` (the deferred target). Snapshot the slot *before* that so
        // we can still consume the deferred window deterministically when the
        // overlay owner is destroyed — that is exactly the orphan-fix path.
        let pending_snapshot = self.engine.state.pending_focus;
        if mon_i == self.engine.state.sel_mon {
            let aws = self.engine.state.monitors[mon_i].active_index();
            // If the window just destroyed was the overlay that created the
            // deferral, focus the deferred window now (consume). This is keyed
            // on the overlay's own monitor and works regardless of whether the
            // overlay's workspace is the active one.
            let deferred = match pending_snapshot {
                Some(pf)
                    if pf.owner == win
                        && pf.monitor == mon_i
                        && self.engine.state.clients.contains_key(&pf.window) =>
                {
                    Some(pf.window)
                }
                _ => None,
            };
            if let Some(p) = deferred {
                self.engine.state.pending_focus = None;
                self.focus(Some(p))?;
            } else if let Some(p) = crate::core::commands::consume_pending_focus(
                &mut self.engine.state,
                mon_i,
                aws,
                Some(win),
            ) {
                self.focus(Some(p))?;
            } else {
                self.focus_best(mon_i)?;
            }
        } else {
            // A non-selected monitor: apply the logical focus only, never the
            // real-X sink (that runs for `sel_mon`). Route through the core
            // helper so `mon.focused`/`focus_stack` are only mutated by the
            // single logical funnel. When the destroyed window was this
            // monitor's presented overlay, consume the deferral onto it.
            let deferred = match pending_snapshot {
                Some(pf)
                    if pf.owner == win
                        && pf.monitor == mon_i
                        && self.engine.state.clients.contains_key(&pf.window) =>
                {
                    Some(pf.window)
                }
                _ => None,
            };
            if let Some(p) = deferred {
                self.engine.state.pending_focus = None;
                crate::core::commands::focus_logical_on(&mut self.engine.state, mon_i, p);
            } else if let Some(c) = self.engine.state.best_focus(mon_i) {
                crate::core::commands::focus_logical_on(&mut self.engine.state, mon_i, c);
            }
        }
        Ok(())
    }

    pub(super) fn apply_rules(&self, c: &mut Client) {
        // Global invariant: a window's map-time `_NET_WM_STATE` is normalized
        // away unless it is explicitly honoured. The default is to open as a
        // normal tile — only an app that genuinely must launch
        // maximized/fullscreen opts in, either globally via
        // `[general].honor_initial_state = true` or per-window via a rule's
        // `honor_initial_state`. This is what keeps apps that "remember" their
        // last maximized/fullscreen geometry (Firefox and its forks included)
        // from opening as a fullscreen/maximized window the WM did not authorise,
        // and it removes the need for per-`WM_CLASS` rules.
        let mut honor_initial = self.engine.cfg.honor_initial_state;
        for rule in &self.engine.cfg.rules {
            if rule.matches(&c.class, &c.instance, &c.window_types, &c.name) {
                if let Some(h) = rule.honor_initial_state {
                    honor_initial = h;
                }
                if rule.float {
                    c.flags.set(WinFlags::FLOAT);
                }
                if rule.sticky {
                    // Sticky always implies floating: a sticky tile would fight
                    // the tiling geometry of every workspace.
                    c.flags.set(WinFlags::FLOAT);
                    c.flags.set(WinFlags::STICKY);
                }
                if rule.ignore_initial_state {
                    // A rule can still force the default behaviour explicitly.
                    honor_initial = false;
                }
                // Pin to a specific workspace. `rule.ws` is 0-based and was
                // bounds-checked by `parse_rules` — against the `n_tags` of the
                // config that parsed it. A later `reload` with fewer tags (or a
                // hotplug-restored monitor with fewer workspaces) can leave it
                // out of range, stranding the window off-tree and invisible.
                // Clamp to the live View count, then re-home by identity: the rule
                // names a *position*, while the client records a `ViewId`.
                if let Some(ws) = rule.ws {
                    if let Some(view) = self
                        .engine
                        .state
                        .monitors
                        .get(c.monitor)
                        .and_then(|m| {
                            m.workspaces
                                .get(ws.min(m.workspaces.len().saturating_sub(1)))
                        })
                        .map(|ws| ws.id)
                    {
                        c.workspace = view;
                    }
                }
                // Per-rule opacity: copied into the client so the
                // `_NET_WM_WINDOW_OPACITY` write in manage() (gated on
                // `client.opacity`) actually fires.
                if let Some(op) = rule.opacity {
                    c.opacity = Some(op);
                }
                // Per-rule border width — floating windows only, matching the
                // documented semantics: a tiled column's border is part of its
                // layout geometry and must stay uniform across the layout.
                if let Some(bw) = rule.border_w {
                    if c.is_float() {
                        c.border_w = bw;
                    }
                }
                // Fullscreen policy. `true_fullscreen` wins over `deny_fullscreen`
                // when both are set on the same or a later matching rule.
                if rule.true_fullscreen {
                    c.fullscreen_policy = FullscreenPolicy::True;
                } else if rule.deny_fullscreen && c.fullscreen_policy != FullscreenPolicy::True {
                    c.fullscreen_policy = FullscreenPolicy::Deny;
                }
            }
        }
        if !honor_initial {
            // Undo whatever `_NET_WM_STATE_MAXIMIZED_*`/`_FULLSCREEN`
            // manage() already set from the window's own map-time request (see
            // the property-parsing pass above, which runs before apply_rules).
            // The window falls back to a normal tile like every other new client.
            c.flags.clear(WinFlags::MAXIMIZED_V);
            c.flags.clear(WinFlags::MAXIMIZED_H);
            c.flags.clear(WinFlags::FULLSCREEN);
            // `c` isn't in `state.clients` yet at this point in manage() (added
            // further down), so `write_net_wm_state` — which reads flags back
            // out of `state.clients` — can't be used here. Strip the atoms
            // directly instead, so the window's own `_NET_WM_STATE` matches the
            // tile we're about to give it rather than still claiming maximized.
            let mut atoms: Vec<u32> = self
                .conn
                .get_property(
                    false,
                    c.window,
                    self.atoms.net_wm_state,
                    AtomEnum::ATOM,
                    0,
                    32,
                )
                .ok()
                .and_then(|ck| ck.reply().ok())
                .map(|r| {
                    r.value32()
                        .map(Iterator::collect::<Vec<u32>>)
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            atoms.retain(|&a| {
                a != self.atoms.net_wm_state_fullscreen
                    && a != self.atoms.net_wm_state_maximized_vert
                    && a != self.atoms.net_wm_state_maximized_horiz
            });
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                c.window,
                self.atoms.net_wm_state,
                AtomEnum::ATOM,
                &atoms,
            );
        }
    }

    /// Apply rule-driven geometry (forced size/position) to a floating client.
    /// Run *after* the auto-centering pass so a rule position wins over the
    /// "center on parent/workarea" heuristic, and the size is clamped into the
    /// monitor's workarea instead of being trusted blindly.
    pub(super) fn apply_rule_geometry(&self, c: &mut Client) {
        if !c.is_float() {
            return;
        }
        for rule in &self.engine.cfg.rules {
            if !rule.matches(&c.class, &c.instance, &c.window_types, &c.name) {
                continue;
            }
            let wa = self
                .engine
                .state
                .monitors
                .get(c.monitor)
                .map_or(Rect::new(0, 0, 800, 600), |m| m.workarea);
            if let Some((w, h)) = rule.size {
                c.geom.w = w;
                c.geom.h = h;
            }
            if let Some((x, y)) = rule.position {
                c.geom.x = wa.x + x;
                c.geom.y = wa.y + y;
            }
            // Normalize once with the client's hints so this rect cannot diverge
            // from what `arrange` would project later.
            c.geom = normalize_float_request(c.geom, c.hints, wa, c.border_w);
            c.saved_geom = c.geom;
            // A rule makes the WM the authority over this rect, so the client's
            // authority stamp dies here: it is no longer a client request.
            c.float_client_authority = false;
        }
    }

    /// Map a `_NET_WM_WINDOW_TYPE` atom to its lowercase name (for window
    /// rules), or `None` for the undocumented types we don't advertise.
    pub(super) fn window_type_name(&self, atom: u32) -> Option<&'static str> {
        let a = &self.atoms;
        if atom == a.net_wm_window_type_desktop {
            Some("desktop")
        } else if atom == a.net_wm_window_type_dock {
            Some("dock")
        } else if atom == a.net_wm_window_type_toolbar {
            Some("toolbar")
        } else if atom == a.net_wm_window_type_menu {
            Some("menu")
        } else if atom == a.net_wm_window_type_utility {
            Some("utility")
        } else if atom == a.net_wm_window_type_splash {
            Some("splash")
        } else if atom == a.net_wm_window_type_dialog {
            Some("dialog")
        } else {
            None
        }
    }

    /// Read Maverick's private float-persistence atoms. Returns `(was_float,
    /// restored_geometry)`. `was_float` is 0/absent when the window was tiled.
    fn read_float_prefs(&self, win: Window) -> (bool, Option<Rect>) {
        let was_float = self
            .conn
            .get_property(
                false,
                win,
                self.atoms.maverick_float,
                AtomEnum::CARDINAL,
                0,
                1,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|p| p.value32().map(|mut v| v.next().unwrap_or(0) == 1))
            .unwrap_or(false);
        if !was_float {
            return (false, None);
        }
        let geom = self
            .conn
            .get_property(
                false,
                win,
                self.atoms.maverick_geom,
                AtomEnum::CARDINAL,
                0,
                4,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|p| p.value32().map(std::iter::Iterator::collect::<Vec<u32>>))
            .filter(|v| v.len() == 4)
            .map(|v| Rect::new(v[0] as i32, v[1] as i32, v[2], v[3]));
        (true, geom)
    }

    /// Write (or clear) the private persistence atoms for `win` to mirror its
    /// current float state and floating geometry. Fire-and-forget: two
    /// property requests on manage/toggle paths.
    pub(super) fn sync_window_prefs(&self, win: Window) {
        let Some(c) = self.engine.state.clients.get(&win) else {
            return;
        };
        if c.is_float() {
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                win,
                self.atoms.maverick_float,
                AtomEnum::CARDINAL,
                &[1],
            );
            // Preserve negative origins: the reader (`read_float_prefs`)
            // reinterprets via `as i32`, so `x as u32` round-trips while
            // `x.max(0)` would strand a left-of-primary float on monitor 0
            // after `--replace`/restart.
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                win,
                self.atoms.maverick_geom,
                AtomEnum::CARDINAL,
                &[c.geom.x as u32, c.geom.y as u32, c.geom.w, c.geom.h],
            );
        } else {
            let _ = self.conn.delete_property(win, self.atoms.maverick_float);
            let _ = self.conn.delete_property(win, self.atoms.maverick_geom);
        }
    }

    /// Re-home every deferred transient whose `WM_TRANSIENT_FOR` parent is now
    /// managed. Called at the end of `manage` (so managing the parent triggers
    /// it) and is idempotent across calls. Each relinked child inherits the
    /// parent's monitor + workspace, is re-floated, re-centered on the parent,
    /// and re-painted; children still waiting stay in the queue.
    fn relink_pending_transients(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let pending = std::mem::take(&mut self.engine.state.pending_transients);
        let mut still_waiting = Vec::new();
        let mut touched_mons = std::collections::HashSet::new();
        for child in pending {
            let parent = match self.engine.state.clients.get(&child) {
                Some(c) => match c.transient_parent {
                    Some(p) => p,
                    None => continue,
                },
                None => continue,
            };
            let Some(pc) = self.engine.state.clients.get(&parent) else {
                // Parent still not here — keep waiting.
                still_waiting.push(child);
                continue;
            };
            let (pmon, pws, pgeom) = (pc.monitor, pc.workspace, pc.geom);
            if let Some(c) = self.engine.state.clients.get_mut(&child) {
                let from = c.monitor;
                // Detach from the monitor/workspace where it wrongly landed.
                // Detach from the View where it wrongly landed, located by the
                // child's own `ViewId` — the placement tree and the client record
                // can disagree, and only the record knows which View this child
                // claims.
                if let Some(from_ws) = self
                    .engine
                    .state
                    .monitors
                    .get(from)
                    .and_then(|m| m.view_index(c.workspace))
                {
                    let mon = &mut self.engine.state.monitors[from];
                    mon.workspaces[from_ws].floats.retain(|&w| w != child);
                    mon.focus_stack.retain(|&w| w != child);
                }
                c.monitor = pmon;
                c.workspace = pws;
                c.flags.set(WinFlags::FLOAT);
                // Center on the parent's *stored* geometry (see the transient
                // note in `manage`): the parent may currently be hidden off-
                // screen during a workspace switch, and we never read its live
                // X position for exactly that reason.
                let cg = c.geom;
                let centered = Rect::new(
                    pgeom.x + ((pgeom.w as i32).saturating_sub(cg.w as i32)) / 2,
                    pgeom.y + ((pgeom.h as i32).saturating_sub(cg.h as i32)) / 2,
                    cg.w,
                    cg.h,
                );
                // Normalize once so the relinked child is born a fixed point and
                // `arrange` does not displace it on the following frame.
                let wa = self
                    .engine
                    .state
                    .monitors
                    .get(pmon)
                    .map_or(Rect::new(0, 0, 800, 600), |m| m.workarea);
                c.geom = normalize_float_request(centered, c.hints, wa, c.border_w);
                c.saved_geom = c.geom;
                // The WM claimed the geometry, so the client's authority stamp is
                // dropped.
                c.float_client_authority = false;
                c.geometry_dirty = true;
                // The parent owns the child on the parent's *View*, located by the
                // parent's own `ViewId` — the two are on the same monitor, so the
                // id space is shared.
                if let Some(pws_i) = self
                    .engine
                    .state
                    .monitors
                    .get(pmon)
                    .and_then(|m| m.view_index(pws))
                {
                    self.engine.state.monitors[pmon].workspaces[pws_i]
                        .floats
                        .push(child);
                    self.engine.state.monitors[pmon].focus_stack.push(child);
                }
                touched_mons.insert(from);
                touched_mons.insert(pmon);
            }
        }
        self.engine.state.pending_transients = still_waiting;
        for m in touched_mons {
            if m < self.engine.state.monitors.len() {
                self.arrange(m)?;
            }
        }
        Ok(())
    }

    pub(super) fn refresh_title(&mut self, win: Window) -> Result<(), Box<dyn std::error::Error>> {
        // Inline read without cloning the entire Client
        let name = read_title_value(&self.conn, win, &self.atoms)?;
        if let Some(name) = name {
            if let Some(c) = self.engine.state.clients.get_mut(&win) {
                c.name = name;
            }
        }
        Ok(())
    }

    /// Re-read `WM_HINTS` for `win` after the client rewrote it.
    ///
    /// Both facts are assigned, never OR-ed in: the input model is the client's
    /// current declaration, and ICCCM 4.1.2 requires a rewrite to carry the
    /// whole property with "no memory of the old value" kept by the WM. A
    /// window that declared `input = False` and then declares `input = True`
    /// must therefore be focus-eligible again the moment this returns.
    ///
    /// The urgency flag is deliberately *not* cleared here: unlike the input
    /// model it is a latched alarm the WM raises attention on and consumes when
    /// the window is focused, so a client clearing `UrgencyHint` does not
    /// retract an alert already shown.
    pub(super) fn refresh_hints(&mut self, win: Window) -> Result<(), Box<dyn std::error::Error>> {
        let hints = read_wm_hints_value(&self.conn, win)?;
        if let Some((wants_input, urgent)) = hints {
            if let Some(c) = self.engine.state.clients.get_mut(&win) {
                c.wants_input = wants_input;
                if urgent {
                    c.flags.set(WinFlags::URGENT);
                }
            }
        }
        Ok(())
    }

    /// Re-read `WM_NORMAL_HINTS` for `win` through the shared pure parser.
    /// Returns `None` when the property is absent, unreadable, or malformed —
    /// the caller then keeps the previous hints, because a transient read
    /// failure must never drop constraints.
    pub(super) fn read_size_hints(&self, win: Window) -> Option<SizeHints> {
        let reply = self
            .conn
            .get_property(
                false,
                win,
                AtomEnum::WM_NORMAL_HINTS,
                AtomEnum::WM_SIZE_HINTS,
                0,
                18,
            )
            .ok()?
            .reply()
            .ok()?;
        let words: Vec<u32> = reply.value32()?.collect();
        parse_wm_normal_hints(&words)
    }

    pub(super) fn find_client(&self, mut win: Window) -> Option<Window> {
        if self.engine.state.clients.contains_key(&win) {
            return Some(win);
        }
        let mut seen = std::collections::HashSet::new();
        loop {
            if !seen.insert(win) {
                return None;
            }
            let tree = self.conn.query_tree(win).ok()?.reply().ok()?;
            let parent = tree.parent;
            if parent == self.root || parent == win || parent == x11rb::NONE {
                return None;
            }
            win = parent;
            if self.engine.state.clients.contains_key(&win) {
                return Some(win);
            }
        }
    }

    pub(super) fn set_fullscreen(
        &mut self,
        win: Window,
        fs: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.forensic_state(win, "set_fullscreen", "OTHER");
        super::trace::trace!("fullscreen_effect", "win={win:#x} on={fs}");
        // All logical state — the `FULLSCREEN` flag, border width, `fs_snapshot`
        // and the scroll `camera` — is owned by the `ToggleFullscreen` Command,
        // so this handler must not mutate `State` at all. The Command has already
        // set the flag (so `write_net_wm_state` below reads it correctly),
        // snapshotted/restored the geometry, retargeted the camera and emitted
        // `ArrangeMonitor`.
        if !self.engine.state.clients.contains_key(&win) {
            return Ok(());
        }
        // `_NET_WM_BYPASS_COMPOSITOR` = 2 tells an external compositor (picom,
        // etc.) to skip its effect pass while the window is fullscreen, resuming
        // the moment it leaves. Without it a fullscreen video/game still gets
        // redirected + per-frame shadow work in picom → input lag and frame drops.
        if fs {
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                win,
                self.atoms.net_wm_bypass_compositor,
                AtomEnum::CARDINAL,
                &[2],
            );
        } else {
            let _ = self
                .conn
                .delete_property(win, self.atoms.net_wm_bypass_compositor);
        }
        // `write_net_wm_state` reads the `FULLSCREEN` flag (set by the Command)
        // and pushes the matching `_NET_WM_STATE_FULLSCREEN` atom.
        self.write_net_wm_state(win);
        Ok(())
    }

    /// Toggle the maximized presentation state of `win`, per axis.
    ///
    /// `vert`/`horiz` are `None` for "leave this axis alone" — EWMH clients
    /// routinely request only one of `_NET_WM_STATE_MAXIMIZED_VERT` /
    /// `_..._HORZ`, and folding both into a single boolean silently promoted a
    /// vertical maximize into a full one. Mirrors `set_fullscreen`, but a
    /// maximized window fills the monitor's `workarea` (bar/docks respected) on
    /// the requested axes and keeps its border — the geometry itself is
    /// produced by `core::present`, so here we only manage flags + EWMH + raise.
    pub(super) fn set_maximized(
        &mut self,
        win: Window,
        _vert: Option<bool>,
        _horiz: Option<bool>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if !self.engine.state.clients.contains_key(&win) {
            return Ok(());
        }
        // Logical state (MAXIMIZED_V/H, saved_geom, geom, geometry_dirty,
        // presented_maximize) is owned by `apply_maximize` (core). This sink
        // only reflects it on X11.
        self.write_net_wm_state(win);
        let mi = self.engine.state.clients.get(&win).map_or(0, |c| c.monitor);
        self.arrange(mi)?;
        if self
            .engine
            .state
            .monitors
            .get(mi)
            .and_then(|m| m.workspaces.get(m.active_index()))
            .and_then(|ws| ws.presented_maximize)
            == Some(win)
        {
            let _ = self
                .conn
                .configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        }
        Ok(())
    }

    /// Rewrite `_NET_WM_STATE` for `win` from the client's current flags, so
    /// every active EWMH state (fullscreen, maximized, demands-attention, …) is
    /// advertised consistently. Setting a single state must not clobber the
    /// others.
    pub(super) fn write_net_wm_state(&self, win: Window) {
        let Some(c) = self.engine.state.clients.get(&win) else {
            return;
        };
        let mut state_atoms: Vec<u32> = self
            .conn
            .get_property(false, win, self.atoms.net_wm_state, AtomEnum::ATOM, 0, 32)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                r.value32()
                    .map(Iterator::collect::<Vec<u32>>)
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        state_atoms.retain(|&a| {
            a != self.atoms.net_wm_state_fullscreen
                && a != self.atoms.net_wm_state_maximized_vert
                && a != self.atoms.net_wm_state_maximized_horiz
                && a != self.atoms.net_wm_state_demands_attention
        });
        if c.is_fullscreen() {
            state_atoms.push(self.atoms.net_wm_state_fullscreen);
        }
        if c.is_maximized_v() {
            state_atoms.push(self.atoms.net_wm_state_maximized_vert);
        }
        if c.is_maximized_h() {
            state_atoms.push(self.atoms.net_wm_state_maximized_horiz);
        }
        if c.flags.has(WinFlags::URGENT) {
            state_atoms.push(self.atoms.net_wm_state_demands_attention);
        }
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atoms.net_wm_state,
            AtomEnum::ATOM,
            &state_atoms,
        );
    }

    #[cfg(feature = "control-ipc")]
    fn register_window_incarnation(
        &mut self,
        win: Window,
        initial_geometry: Option<(maverick_sys::Geometry, u64)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incarnation = self
            .next_window_incarnation
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("window incarnation counter exhausted"))?;
        self.next_window_incarnation = incarnation;
        self.window_incarnations.insert(win, incarnation);
        self.conn
            .change_property32(
                PropMode::REPLACE,
                win,
                self.atoms.maverick_incarnation,
                AtomEnum::CARDINAL,
                &[incarnation as u32, (incarnation >> 32) as u32],
            )?
            .check()?;
        if let Some((geometry, sequence)) = initial_geometry {
            self.server_geometry
                .insert(win, (incarnation, sequence, geometry));
        }
        Ok(())
    }

    #[cfg(feature = "control-ipc")]
    pub(super) fn window_instance(&self, win: Window) -> Option<maverick_sys::WindowInstance> {
        Some(maverick_sys::WindowInstance {
            generation: self.wm_generation.clone(),
            incarnation: *self.window_incarnations.get(&win)?,
            xid: win,
        })
    }
}
