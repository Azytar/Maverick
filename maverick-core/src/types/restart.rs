//! One-shot logical layout handoff between two images of the same WM process.
//! Client properties and output reservations are read afresh by the backend.

use super::*;

/// Below the base X11 request limit, including the property request header.
pub const MAX_WORDS: usize = 60_000;

/// Marks the optional trailing row-weight extension. Absent extension words
/// keep the historical format byte-for-byte when every weight is the default.
/// A reader that does not know the marker sees a non-empty trailing section
/// and rejects the snapshot instead of misreading it.
const ROW_WEIGHT_MARKER: u32 = 0x524F_5757; // "ROWW"

// Sparse (monitor, View ID) pairs. Keep v1 snapshots unchanged unless a
// layer is parked and reject duplicate or dangling identities on decode.
const HIDDEN_FLOATS_MARKER: u32 = 0x464C5448; // "FLTH"

pub struct RestartState(State);

impl RestartState {
    pub fn encode(state: &State) -> Option<Vec<u32>> {
        let mut out = vec![1, state.sel_mon as u32, state.monitors.len() as u32];
        for mon in &state.monitors {
            put_rect(&mut out, mon.screen);
            let current = mon.view_navigator.current?;
            // The second View word was the retired origin View. Writing the
            // current View keeps the stream valid for an older reader, where
            // "return to origin" then simply stays put.
            out.extend([
                current.get(),
                current.get(),
                mon.view_navigator.next_id,
                mon.focused.unwrap_or(0),
            ]);
            put_list(&mut out, &mon.focus_stack);
            out.push(mon.workspaces.len() as u32);
            for ws in &mon.workspaces {
                out.extend([
                    ws.id.get(),
                    ws.focus.column_idx as u32,
                    ws.camera.position.to_bits(),
                    // Historical Viewport Zoom words, retired. The canonical
                    // settled values keep the stream readable by an older
                    // image of the same WM.
                    0,
                    1.0f32.to_bits(),
                    ws.presented_maximize.unwrap_or(0),
                    ws.columns.len() as u32,
                ]);
                for col in &ws.columns {
                    out.extend([col.weight.to_bits(), col.focused as u32]);
                    put_list(&mut out, &col.windows);
                }
                put_list(&mut out, &ws.floats);
                out.extend([
                    u32::from(ws.overview),
                    ws.overview_scale.to_bits(),
                    ws.overview_rects.len() as u32,
                ]);
                let mut rects: Vec<_> = ws.overview_rects.iter().collect();
                rects.sort_unstable_by_key(|(win, _)| **win);
                for (&win, &(rect, border)) in rects {
                    out.push(win);
                    put_rect(&mut out, rect);
                    out.push(border);
                }
            }
        }
        out.push(state.clients.len() as u32);
        // Stable ordering makes diagnostics and round trips comparable.
        let mut wins: Vec<_> = state.clients.keys().copied().collect();
        wins.sort_unstable();
        for win in wins {
            let c = &state.clients[&win];
            out.extend([
                win,
                c.monitor as u32,
                c.workspace.get(),
                c.flags.0 as u32,
                c.border_w,
                c.old_border_w,
                c.fullscreen_policy as u32,
                u32::from(c.float_client_authority),
                c.opacity.map(f32::to_bits).unwrap_or(u32::MAX),
            ]);
            put_rect(&mut out, c.geom);
            put_rect(&mut out, c.saved_geom);
            out.push(u32::from(c.fs_snapshot.is_some()));
            if let Some(fs) = c.fs_snapshot {
                out.extend([fs.prior as u32, fs.policy as u32]);
                put_rect(&mut out, fs.rect);
            }
        }
        // Optional extension: only non-default row weights are written, so a
        // state that never used them encodes exactly like the historical v1.
        let mut weights: Vec<_> = state
            .clients
            .values()
            .filter(|c| (c.effective_row_weight() - 1.0).abs() > f32::EPSILON)
            .map(|c| (c.window, c.effective_row_weight().to_bits()))
            .collect();
        if !weights.is_empty() {
            weights.sort_unstable();
            out.push(ROW_WEIGHT_MARKER);
            out.push(weights.len() as u32);
            for (win, bits) in weights {
                out.extend([win, bits]);
            }
        }
        let mut marker = None;
        for (mi, mon) in state.monitors.iter().enumerate() {
            for ws in mon.workspaces.iter().filter(|ws| ws.floats_hidden) {
                let count = *marker.get_or_insert_with(|| {
                    out.extend([HIDDEN_FLOATS_MARKER, 0]);
                    out.len() - 1
                });
                out[count] += 1;
                out.extend([mi as u32, ws.id.get()]);
            }
        }
        (out.len() < MAX_WORDS).then_some(out)
    }

    pub fn decode(words: &[u32]) -> Option<Self> {
        if words.len() >= MAX_WORDS {
            return None;
        }
        let mut r = Reader(words);
        if r.word()? != 1 {
            return None;
        }
        let mut state = State::new();
        state.sel_mon = r.word()? as usize;
        for _ in 0..r.count()? {
            let mut mon = Monitor::new(r.rect()?, 1);
            let current = ViewId::new(r.word()?);
            // Historical origin View, retired: consume the word so snapshots
            // from the compatible candidate stay readable, then discard it.
            let _origin = r.word()?;
            mon.view_navigator = ViewNavigator {
                current: Some(current),
                next_id: r.word()?,
            };
            mon.focused = r.window()?;
            mon.focus_stack = r.list()?;
            mon.workspaces.clear();
            for _ in 0..r.count()? {
                let mut ws = Workspace::new(ViewId::new(r.word()?));
                ws.focus.column_idx = r.word()? as usize;
                ws.camera = Camera::new(r.float()?);
                // Historical Viewport Zoom flag and factor. The capability was
                // retired, so both words are consumed to keep older snapshots
                // readable and then discarded; the factor is still validated so
                // a corrupt stream is rejected rather than silently adopted.
                let _zoomed = r.boolean()?;
                if r.float()? < 1.0 {
                    return None;
                }
                ws.presented_maximize = r.window()?;
                for _ in 0..r.count()? {
                    ws.columns.push(Column {
                        weight: r.float()?,
                        focused: r.word()? as usize,
                        windows: r.list()?,
                    });
                }
                ws.floats = r.list()?;
                ws.overview = r.boolean()?;
                ws.overview_scale = r.float()?;
                if ws.overview_scale <= 0.0 || ws.overview_scale > 1.0 {
                    return None;
                }
                for _ in 0..r.count()? {
                    let win = r.word()?;
                    if ws
                        .overview_rects
                        .insert(win, (r.rect()?, r.word()?))
                        .is_some()
                    {
                        return None;
                    }
                }
                mon.workspaces.push(ws);
            }
            if mon.workspaces.is_empty()
                || mon
                    .workspaces
                    .iter()
                    .any(|ws| ws.id.get() >= mon.view_navigator.next_id)
            {
                return None;
            }
            state.monitors.push(mon);
        }
        if state.monitors.is_empty() || state.sel_mon >= state.monitors.len() {
            return None;
        }
        for _ in 0..r.count()? {
            let win = r.word()?;
            let mut c = Client::new(win, r.word()? as usize, ViewId::new(r.word()?));
            c.flags = WinFlags(u16::try_from(r.word()?).ok()?);
            c.border_w = r.word()?;
            c.old_border_w = r.word()?;
            c.fullscreen_policy = r.policy()?;
            c.float_client_authority = r.boolean()?;
            let opacity = r.word()?;
            if opacity != u32::MAX {
                let opacity = f32::from_bits(opacity);
                if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
                    return None;
                }
                c.opacity = Some(opacity);
            }
            c.geom = r.rect()?;
            c.saved_geom = r.rect()?;
            if r.boolean()? {
                let prior = match r.word()? {
                    0 => WindowMode::Float,
                    1 => WindowMode::Tiled,
                    2 => WindowMode::Maximized,
                    _ => return None,
                };
                c.fs_snapshot = Some(FullscreenSnapshot {
                    prior,
                    policy: r.policy()?,
                    rect: r.rect()?,
                });
            }
            if win == 0 || state.clients.insert(win, c).is_some() {
                return None;
            }
        }
        // Optional trailing extension. A legacy snapshot ends here; a newer one
        // starts with the marker, so an unknown trailing word is still rejected.
        if r.0.first() == Some(&ROW_WEIGHT_MARKER) {
            r.word()?;
            for _ in 0..r.count()? {
                let win = r.word()?;
                let weight = f32::from_bits(r.word()?);
                if !weight.is_finite() || weight <= 0.0 {
                    return None;
                }
                let client = state.clients.get_mut(&win)?;
                client.set_row_weight(weight);
            }
        }
        if r.0.first() == Some(&HIDDEN_FLOATS_MARKER) {
            r.word()?;
            for _ in 0..r.count()? {
                let mon = state.monitors.get_mut(r.word()? as usize)?;
                let view = ViewId::new(r.word()?);
                let ws = mon.workspaces.iter_mut().find(|ws| ws.id == view)?;
                if ws.floats_hidden {
                    return None;
                }
                ws.floats_hidden = true;
            }
        }
        if !r.0.is_empty() || state.check_invariants().is_err() {
            return None;
        }
        Some(Self(state))
    }

    pub fn compatible(&self, monitors: &[Monitor]) -> bool {
        self.0.monitors.len() == monitors.len()
            && self
                .0
                .monitors
                .iter()
                .zip(monitors)
                .all(|(a, b)| a.screen == b.screen)
    }

    /// Restore only WM-owned fields; keep fresh hints, class, protocols and PID.
    pub fn restore_client(&self, client: &mut Client) -> bool {
        let Some(saved) = self.0.clients.get(&client.window) else {
            return false;
        };
        client.geom = saved.geom;
        client.saved_geom = saved.saved_geom;
        client.flags = saved.flags;
        client.border_w = saved.border_w;
        client.old_border_w = saved.old_border_w;
        client.fullscreen_policy = saved.fullscreen_policy;
        client.fs_snapshot = saved.fs_snapshot;
        client.float_client_authority = saved.float_client_authority;
        client.opacity = saved.opacity;
        client.row_weight = saved.row_weight;
        true
    }

    pub fn contains(&self, win: WindowId) -> bool {
        self.0.clients.contains_key(&win)
    }

    /// Reconcile the handoff with clients which survived the exec. New clients
    /// join the selected View; clients which closed during restart are dropped.
    pub fn apply(mut self, state: &mut State, column_width: f32) -> bool {
        let changed = state.clients.len() != self.0.clients.len()
            || state.clients.keys().any(|win| !self.contains(*win));
        let mut placed = std::collections::HashSet::new();
        for (mi, mon) in self.0.monitors.iter_mut().enumerate() {
            // Output ids are session-local. Take them from the live snapshot
            // after the geometry check, without changing the handoff format.
            mon.output_id = state.monitors[mi].output_id;
            // Docks may have changed while the process image was replaced.
            mon.reserved_regions = state.monitors[mi].reserved_regions.clone();
            mon.recalc_geometry();
            for ws in &mut mon.workspaces {
                let focused = ws.focused_win();
                for col in &mut ws.columns {
                    let selected = col.focused_win();
                    col.windows.retain(|w| state.clients.contains_key(w));
                    col.focused = selected
                        .and_then(|w| col.windows.iter().position(|&id| id == w))
                        .unwrap_or(0);
                }
                ws.columns.retain(|col| !col.windows.is_empty());
                ws.focus.column_idx = focused
                    .and_then(|w| ws.index_of_window(w).map(|(ci, _)| ci))
                    .unwrap_or_else(|| ws.focus.column_idx.min(ws.columns.len().saturating_sub(1)));
                ws.floats.retain(|w| state.clients.contains_key(w));
                ws.overview_rects
                    .retain(|w, _| state.clients.contains_key(w));
                ws.presented_maximize = ws
                    .presented_maximize
                    .filter(|w| state.clients.contains_key(w));
                for win in ws.columns.iter().flat_map(|c| &c.windows).chain(&ws.floats) {
                    placed.insert(*win);
                    let client = state.clients.get_mut(win).expect("retained client");
                    client.monitor = mi;
                    client.workspace = ws.id;
                }
            }
            mon.focus_stack.retain(|w| placed.contains(w));
            mon.focused = mon.focused.filter(|w| placed.contains(w));
            if mon.focused.is_none() {
                mon.focused = mon
                    .ws()
                    .focused_win()
                    .or_else(|| mon.ws().floats.last().copied());
            }
        }
        state.monitors = self.0.monitors;
        state.sel_mon = self.0.sel_mon;
        for client in state
            .clients
            .values_mut()
            .filter(|c| !placed.contains(&c.window))
        {
            client.monitor = state.sel_mon;
            let mon = &mut state.monitors[state.sel_mon];
            client.workspace = mon.ws().id;
            if client.is_float() {
                mon.ws_mut().floats.push(client.window);
            } else {
                mon.ws_mut().add_tiled(client.window, column_width);
            }
        }
        state.pending_focus = None;
        state.pending_transients.clear();
        for mi in 0..state.monitors.len() {
            let mon = &mut state.monitors[mi];
            if mon.focused.is_none() {
                mon.focused = mon
                    .ws()
                    .focused_win()
                    .or_else(|| mon.ws().floats.last().copied());
            }
            if mon.focused.is_some_and(|w| state.float_parked(w)) {
                state.monitors[mi].focused =
                    state.best_focus(mi).filter(|&w| !state.float_parked(w));
            }
            state.sync_presented_maximize(mi);
        }
        changed
    }
}

fn put_rect(out: &mut Vec<u32>, r: Rect) {
    out.extend([r.x as u32, r.y as u32, r.w, r.h]);
}
fn put_list(out: &mut Vec<u32>, items: &[u32]) {
    out.push(items.len() as u32);
    out.extend(items);
}

struct Reader<'a>(&'a [u32]);
impl Reader<'_> {
    fn word(&mut self) -> Option<u32> {
        let (&word, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(word)
    }
    fn count(&mut self) -> Option<usize> {
        let n = self.word()? as usize;
        (n <= self.0.len()).then_some(n)
    }
    fn list(&mut self) -> Option<Vec<u32>> {
        let n = self.count()?;
        let (list, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(list.to_vec())
    }
    fn window(&mut self) -> Option<Option<WindowId>> {
        Some(match self.word()? {
            0 => None,
            w => Some(w),
        })
    }
    fn boolean(&mut self) -> Option<bool> {
        match self.word()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn float(&mut self) -> Option<f32> {
        let f = f32::from_bits(self.word()?);
        f.is_finite().then_some(f)
    }
    fn rect(&mut self) -> Option<Rect> {
        let r = Rect::new(
            self.word()? as i32,
            self.word()? as i32,
            self.word()?,
            self.word()?,
        );
        (r.w > 0 && r.h > 0).then_some(r)
    }
    fn policy(&mut self) -> Option<FullscreenPolicy> {
        match self.word()? {
            0 => Some(FullscreenPolicy::Normal),
            1 => Some(FullscreenPolicy::Deny),
            2 => Some(FullscreenPolicy::True),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> State {
        let mut state = State::new();
        let mut mon = Monitor::new(Rect::new(0, 0, 800, 600), 3);
        mon.remove_view_at(1);
        mon.goto_view(mon.workspaces[1].id);
        for win in 1..=3 {
            let view = mon.workspaces[usize::from(win == 3)].id;
            let mut client = Client::new(win, 0, view);
            client.geom = Rect::new(120, 40, 320, 240);
            client.saved_geom = client.geom;
            if win == 3 {
                client.flags.set(WinFlags::FLOAT | WinFlags::MAXIMIZED);
                client.opacity = Some(0.8);
                mon.workspaces[1].floats.push(win);
                mon.workspaces[1].presented_maximize = Some(win);
            } else {
                client.flags.set(WinFlags::FULLSCREEN);
                client.fullscreen_policy = FullscreenPolicy::True;
                client.fs_snapshot = Some(FullscreenSnapshot {
                    prior: if win == 1 {
                        WindowMode::Maximized
                    } else {
                        WindowMode::Tiled
                    },
                    rect: client.geom,
                    policy: FullscreenPolicy::Normal,
                });
                let mut column = Column::new(0.3 + win as f32 * 0.1);
                column.windows.push(win);
                mon.workspaces[0].columns.push(column);
            }
            state.clients.insert(win, client);
        }
        mon.workspaces[0].camera.snap(73.25);
        mon.focused = Some(3);
        mon.focus_stack = vec![1, 2, 3];
        state.monitors.push(mon);
        state
            .monitors
            .push(Monitor::new(Rect::new(800, 0, 800, 600), 2));
        let mon = &mut state.monitors[1];
        let mut column = Column::new(0.77);
        column.windows = vec![4, 5];
        column.focused = 1;
        mon.ws_mut().columns.push(column);
        mon.focused = Some(5);
        mon.focus_stack = vec![4, 5];
        for win in [4, 5] {
            let mut client = Client::new(win, 1, mon.ws().id);
            client.geom = Rect::new(800, 0, 300, 300);
            client.saved_geom = client.geom;
            state.clients.insert(win, client);
        }
        mon.ws_mut().overview = true;
        mon.ws_mut().overview_scale = 0.76;
        for win in [4, 5] {
            mon.ws_mut()
                .overview_rects
                .insert(win, (state.clients[&win].geom, 2));
        }
        state.check_invariants().unwrap();
        state
    }

    fn adopted(snapshot: &RestartState, original: &State) -> State {
        let mut fresh = State::new();
        fresh.monitors = original
            .monitors
            .iter()
            .map(|m| Monitor::new(m.screen, 9))
            .collect();
        for &win in original.clients.keys() {
            let mut client = Client::new(win, 0, fresh.monitors[0].ws().id);
            client.name = "fresh X11 title".into();
            snapshot.restore_client(&mut client);
            fresh.clients.insert(win, client);
        }
        fresh
    }

    #[test]
    fn handoff_preserves_layout_and_transition_state_without_stale_client_metadata() {
        let original = layout();
        let words = RestartState::encode(&original).unwrap();
        let snapshot = RestartState::decode(&words).unwrap();
        let mut fresh = adopted(&snapshot, &original);
        assert!(snapshot.compatible(&fresh.monitors));
        assert!(!snapshot.apply(&mut fresh, 0.6));
        fresh.check_invariants().unwrap();
        assert_eq!(RestartState::encode(&fresh).unwrap(), words);
        assert_eq!(
            fresh.clients[&1].fs_snapshot,
            original.clients[&1].fs_snapshot
        );
        assert_eq!(fresh.clients[&3].name, "fresh X11 title");
        assert_eq!(fresh.monitors[0].create_view().get(), 3);
    }

    #[test]
    fn handoff_reconciles_clients_that_close_or_open_during_exec() {
        let original = layout();
        let snapshot = RestartState::decode(&RestartState::encode(&original).unwrap()).unwrap();
        let mut fresh = adopted(&snapshot, &original);
        fresh.clients.remove(&3);
        fresh.clients.remove(&1);
        let mut new = Client::new(10, 0, fresh.monitors[0].ws().id);
        new.geom = Rect::new(0, 0, 200, 200);
        new.saved_geom = new.geom;
        fresh.clients.insert(10, new);
        assert!(snapshot.apply(&mut fresh, 0.6));
        fresh.check_invariants().unwrap();
        assert_eq!(fresh.monitors[0].workspaces[0].columns[0].windows, [2]);
        assert_eq!(fresh.monitors[0].ws().columns[0].windows, [10]);
        assert_eq!(fresh.monitors[0].focused, Some(10));
        assert_eq!(fresh.clients[&10].workspace, fresh.monitors[0].ws().id);
    }

    #[test]
    fn row_weights_survive_the_handoff_and_legacy_snapshots_stay_readable() {
        let mut original = layout();
        // Default weights encode exactly like the historical format.
        let legacy = RestartState::encode(&original).unwrap();
        assert!(!legacy.contains(&ROW_WEIGHT_MARKER));
        let mut decoded = RestartState::decode(&legacy).unwrap();
        let fresh = adopted(&decoded, &original);
        assert_eq!(fresh.clients[&1].row_weight, 1.0);

        original.clients.get_mut(&1).unwrap().set_row_weight(2.5);
        original.clients.get_mut(&5).unwrap().set_row_weight(0.25);
        let words = RestartState::encode(&original).unwrap();
        assert!(words.contains(&ROW_WEIGHT_MARKER));
        decoded = RestartState::decode(&words).unwrap();
        let mut fresh = adopted(&decoded, &original);
        // `adopted` calls `restore_client`, which is where the preference lands.
        assert_eq!(fresh.clients[&1].row_weight, 2.5);
        assert_eq!(fresh.clients[&5].row_weight, 0.25);
        decoded.apply(&mut fresh, 0.6);
        fresh.check_invariants().unwrap();
    }

    #[test]
    fn malformed_row_weight_extensions_are_rejected() {
        let original = layout();
        let words = RestartState::encode(&original).unwrap();
        let base = words.len();

        let mut bad_marker = words.clone();
        bad_marker.push(0xDEAD_BEEF);
        assert!(RestartState::decode(&bad_marker).is_none());

        let mut bad_weight = words.clone();
        bad_weight.extend([ROW_WEIGHT_MARKER, 1, 1, f32::NAN.to_bits()]);
        assert!(RestartState::decode(&bad_weight).is_none());

        let mut unknown_window = words.clone();
        unknown_window.extend([ROW_WEIGHT_MARKER, 1, 9999, 1.0f32.to_bits()]);
        assert!(RestartState::decode(&unknown_window).is_none());

        assert!(RestartState::decode(&words[..base]).is_some());
    }

    #[test]
    fn row_weight_extension_rejects_every_unusable_weight() {
        let original = layout();
        let words = RestartState::encode(&original).unwrap();
        for bits in [
            f32::NAN.to_bits(),
            f32::INFINITY.to_bits(),
            f32::NEG_INFINITY.to_bits(),
            0.0f32.to_bits(),
            (-1.0f32).to_bits(),
        ] {
            let mut bad = words.clone();
            bad.extend([ROW_WEIGHT_MARKER, 1, 1, bits]);
            assert!(
                RestartState::decode(&bad).is_none(),
                "weight bits {bits:#x} must be rejected"
            );
        }
        let mut truncated = words.clone();
        truncated.extend([ROW_WEIGHT_MARKER, 1, 1]);
        assert!(RestartState::decode(&truncated).is_none());
    }

    #[test]
    fn floating_and_fullscreen_clients_keep_weights_across_restart() {
        let mut original = layout();
        // 1 is a tiled fullscreen, 3 is a floating maximized window.
        original.clients.get_mut(&1).unwrap().set_row_weight(3.0);
        original.clients.get_mut(&3).unwrap().set_row_weight(0.5);
        let snapshot = RestartState::decode(&RestartState::encode(&original).unwrap()).unwrap();
        let mut fresh = adopted(&snapshot, &original);
        assert_eq!(fresh.clients[&1].row_weight, 3.0);
        assert_eq!(fresh.clients[&3].row_weight, 0.5);
        assert!(fresh.clients[&1].is_fullscreen());
        assert!(fresh.clients[&3].is_float());
        snapshot.apply(&mut fresh, 0.6);
        fresh.check_invariants().unwrap();
        assert_eq!(fresh.clients[&1].row_weight, 3.0);
        assert_eq!(fresh.clients[&3].row_weight, 0.5);
    }

    #[test]
    fn parked_views_round_trip_alongside_weights_and_reject_invalid_ids() {
        let mut state = layout();
        state.monitors[0].workspaces[0].floats_hidden = true;
        state.clients.get_mut(&1).unwrap().set_row_weight(1.5);
        let mut encoded = RestartState::encode(&state).unwrap();
        let restored = RestartState::decode(&encoded).unwrap();
        assert_eq!(RestartState::encode(&restored.0).unwrap(), encoded);
        let end = encoded.len();
        encoded[end - 1] = u32::MAX;
        assert!(RestartState::decode(&encoded).is_none());
        assert!(RestartState::decode(&encoded[..end - 1]).is_none());
    }

    #[test]
    fn repeated_restart_is_a_fixed_point() {
        let mut original = layout();
        original.clients.get_mut(&1).unwrap().set_row_weight(2.5);
        original.clients.get_mut(&5).unwrap().set_row_weight(0.25);
        let mut words = RestartState::encode(&original).unwrap();
        for round in 0..4 {
            let snapshot = RestartState::decode(&words).unwrap();
            let mut fresh = adopted(&snapshot, &original);
            snapshot.apply(&mut fresh, 0.6);
            fresh.check_invariants().unwrap();
            let again = RestartState::encode(&fresh).unwrap();
            assert_eq!(again, words, "restart {round} changed the snapshot");
            words = again;
        }
    }

    #[test]
    fn the_row_weight_section_is_trailing_and_self_describing() {
        // An older reader consumes the historical stream and rejects any
        // remaining word. Two non-default weights must therefore account for
        // exactly the marker, the count and one (window, bits) pair each.
        let mut original = layout();
        let legacy = RestartState::encode(&original).unwrap();
        original.clients.get_mut(&1).unwrap().set_row_weight(2.0);
        original.clients.get_mut(&5).unwrap().set_row_weight(0.5);
        let extended = RestartState::encode(&original).unwrap();
        assert_eq!(extended.len(), legacy.len() + 2 + 2 * 2);
        assert_eq!(&extended[..legacy.len()], &legacy[..]);
        assert_eq!(extended[legacy.len()], ROW_WEIGHT_MARKER);
    }

    #[test]
    fn a_legacy_snapshot_with_viewport_zoom_still_decodes_and_drops_it() {
        // The compatible candidate encoded an active Viewport Zoom as a mode
        // flag plus a factor above 1.0. Both words are still consumed and the
        // factor validated, but the zoom itself is retired.
        let original = layout();
        let canonical = RestartState::encode(&original).unwrap();
        let mut words = canonical.clone();

        // Walk the fixed prefix to the first workspace's zoom words.
        let mut i = 0;
        i += 3; // version, sel_mon, monitor count
        i += 4; // screen rect
        i += 4; // current, origin, next_id, focused
        let stack_len = words[i] as usize;
        i += 1 + stack_len; // focus stack
        i += 1; // workspace count
        i += 3; // View id, focus column, camera
        let zoom_flag = i;
        let page_zoom = i + 1;
        assert_eq!(words[zoom_flag], 0, "canonical snapshots carry no zoom");
        assert_eq!(words[page_zoom], 1.0f32.to_bits());

        words[zoom_flag] = 1;
        words[page_zoom] = 2.0f32.to_bits();
        let decoded = RestartState::decode(&words).expect("a zoomed snapshot is readable");
        assert_eq!(
            RestartState::encode(&decoded.0).unwrap(),
            canonical,
            "the retired zoom must not survive the handoff"
        );

        // A corrupt factor is still rejected rather than silently adopted.
        words[page_zoom] = 0.5f32.to_bits();
        assert!(RestartState::decode(&words).is_none());
    }

    #[test]
    fn malformed_handoffs_are_rejected_before_state_is_applied() {
        let mut original = layout();
        let words = RestartState::encode(&original).unwrap();
        for length in 0..words.len() {
            assert!(RestartState::decode(&words[..length]).is_none());
        }
        let mut trailing = words.clone();
        trailing.push(0);
        assert!(RestartState::decode(&trailing).is_none());
        assert!(RestartState::decode(&vec![0; MAX_WORDS]).is_none());
        original.monitors[0].workspaces[0].camera.position = f32::NAN;
        assert!(RestartState::decode(&RestartState::encode(&original).unwrap()).is_none());
        original.monitors[0].workspaces[0].camera.snap(0.0);
        original.monitors[0].workspaces[0].columns[0]
            .windows
            .push(2);
        assert!(RestartState::decode(&RestartState::encode(&original).unwrap()).is_none());
    }
}
