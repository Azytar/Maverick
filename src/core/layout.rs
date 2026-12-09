//! Columnar layout engine (niri-style) — pure coordinate computation.
//!
//! The algorithm now lives in `maverick-core::layout`; this module keeps the
//! historical `crate::core::layout::…` paths valid for the application and
//! hosts the layout tests that still exercise application fixtures (commands,
//! `Cfg`). Pure layout tests live with the algorithm in `maverick-core`.
//!
//! Geometry is *computed*, never stored: `arrange` is a pure function of
//! `State` + `LayoutConfig` with no I/O, no X11 and no wall-clock.
//!
//! Not owned here: the presentation overlay, the reconciler and
//! `AppliedState`, and the X11 backend.

pub use maverick_core::layout::*;

// Kept at their historical paths for callers that name the layout policy
// constants directly; the domain config module is the authority.
#[cfg(test)]
pub(crate) use maverick_core::config::ALPHA_MIN;
pub use maverick_core::config::DEFAULT_OVERVIEW_SCALE;

#[cfg(test)]
mod tests {
    use super::*;
    // The tests configure layout in isolation; alias the domain config so their
    // field-level fixtures read exactly as they did against the full `Cfg`.
    use crate::types::{
        Client, Column, Edge, Focus, LayoutKind, Monitor, Rect, State, ViewId, WinFlags, WindowId,
    };
    use maverick_core::config::LayoutConfig as Cfg;

    /// Build a one-monitor state whose workarea is optionally inset on the left
    /// by a dock strut, with a single fullscreen window in a sole column.
    fn one_fs_state(left_strut: u32) -> State {
        let screen = Rect::new(0, 0, 1920, 1080);
        let mut mon = Monitor::new(screen, 1);
        if left_strut > 0 {
            mon.set_reserved_region(0xDEAD, Edge::Left, left_strut);
        }
        let mut state = State::new();
        state.monitors.push(mon);
        let ws = &mut state.monitors[0].workspaces[0];
        ws.columns.push(Column {
            windows: vec![1],
            focused: 0,
            weight: 1.0,
        });
        ws.focus = Focus { column_idx: 0 };
        let mut c = Client::new(1, 0, ViewId::new(0));
        c.border_w = 0;
        c.flags.set(WinFlags::FULLSCREEN);
        state.add_client(c);
        state
    }

    /// Arrange the active workspace and return the placements.
    fn place(state: &mut State, cfg: &Cfg) -> Placements {
        let fs = fs_ctx(
            &state.clients,
            state.monitors[0].ws(),
            state.monitors[0].screen,
        );
        let scroll = ideal_scroll(state.monitors[0].ws(), cfg, state.monitors[0].workarea, fs);
        state.monitors[0].workspaces[0].camera.position = scroll;
        let mut out = Placements::new();
        let mut scratch = RibbonScratch::default();
        arrange_columns(
            state,
            &state.monitors[0],
            state.monitors[0].ws(),
            cfg,
            &mut out,
            &mut scratch,
        );
        out
    }

    /// `place_all` runs the real entry point (`arrange`), so these tests exercise
    /// the same path the reconciler does — including the navigator lookup — rather
    /// than a hand-called `arrange_columns`.
    fn place_all(state: &State, cfg: &Cfg) -> Placements {
        let mut out = Placements::new();
        let mut scratch = RibbonScratch::default();
        arrange(state, 0, cfg, &mut out, &mut scratch);
        out
    }

    /// Add a tiled client to View `pos` and return its window id.
    fn add_tiled_at(state: &mut State, win: WindowId, pos: usize, width: f32) {
        let view = state.monitors[0].workspaces[pos].id;
        state.monitors[0].workspaces[pos].add_tiled(win, width);
        let mut c = Client::new(win, 0, view);
        c.border_w = 0;
        state.add_client(c);
    }

    /// Add a floating client to View `pos` and return its window id.
    ///
    /// Placed on the float list, never in a column — which is precisely the
    /// structural reason a float cannot reach tiled layout input.
    fn add_float_at(state: &mut State, win: WindowId, pos: usize) {
        let view = state.monitors[0].workspaces[pos].id;
        state.monitors[0].workspaces[pos].floats.push(win);
        let mut c = Client::new(win, 0, view);
        c.border_w = 0;
        c.flags.set(WinFlags::FLOAT);
        c.geom = Rect::new(120, 130, 200, 140);
        state.add_client(c);
    }

    fn active_pos(state: &State) -> usize {
        state.monitors[0].active_index()
    }

    fn wins(placed: &[(WindowId, Rect, u32)]) -> Vec<WindowId> {
        let mut v: Vec<WindowId> = placed.iter().map(|p| p.0).collect();
        v.sort_unstable();
        v
    }

    // --- Scroll consumes only the active View ------------------------------

    /// Only the **active** View's tiled clients enter Scroll. A client on an
    /// inactive View is not placed at all.
    ///
    /// This is the campaign's core layout contract, and it is stated as
    /// observable geometry: an inactive View's windows get no placement, so the
    /// reconciler cannot write them a rect.
    #[test]
    fn scroll_places_only_the_active_views_tiled_clients() {
        let cfg = Cfg::default();
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 3));
        add_tiled_at(&mut state, 1, 0, 0.5);
        add_tiled_at(&mut state, 2, 0, 0.5);
        add_tiled_at(&mut state, 3, 1, 0.5);
        add_tiled_at(&mut state, 4, 2, 0.5);

        assert_eq!(active_pos(&state), 0);
        let placed = place_all(&state, &cfg);
        assert_eq!(
            wins(&placed),
            vec![1, 2],
            "only the active View's tiled clients may be placed"
        );

        // Switch the navigator and the projection follows it — with no layout
        // state touched in between.
        let v1 = state.monitors[0].workspaces[1].id;
        state.monitors[0].goto_view(v1);
        assert_eq!(wins(&place_all(&state, &cfg)), vec![3]);

        let v2 = state.monitors[0].workspaces[2].id;
        state.monitors[0].goto_view(v2);
        assert_eq!(wins(&place_all(&state, &cfg)), vec![4]);
    }

    /// A floating client is excluded from **tiled** layout input: the ribbon never
    /// derives a column rect for it, its rect comes from `Client::geom`, and adding
    /// it does not move a single tile.
    ///
    /// "Excluded from tiled input" is about the *tiled* computation, not about
    /// being absent from the projection: a float on the active View still needs a
    /// placement (its own rect) or it would be left at stale geometry. The
    /// structural reason it cannot reach the tiling is that it lives in
    /// `Workspace::floats`, not in `Workspace::columns`.
    #[test]
    fn a_floating_client_is_excluded_from_tiled_layout_input() {
        let cfg = Cfg::default();
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 2));

        // The same tiled arrangement, once without a float and once with one.
        add_tiled_at(&mut state, 1, 0, 0.5);
        add_tiled_at(&mut state, 2, 0, 0.5);
        let without = place_all(&state, &cfg);

        add_float_at(&mut state, 3, 0);
        let with = place_all(&state, &cfg);

        // Not in any column — the tiled tree never saw it.
        assert!(
            !state.monitors[0].workspaces[0]
                .columns
                .iter()
                .any(|c| c.windows.contains(&3)),
            "a float must not be in the tiled column tree"
        );
        // Its rect is its own, not a slice of the ribbon.
        let float_rect = with
            .iter()
            .find(|p| p.0 == 3)
            .expect("the float is still placed from its View's float list")
            .1;
        assert_eq!(
            float_rect, state.clients[&3].geom,
            "a float's rect comes from Client::geom, never from the tiled layout"
        );
        // And the tiles did not move — compared on the tiled entries only, since
        // the float's own placement is legitimately new.
        let tiles_of = |p: &Placements| -> Vec<(WindowId, Rect, u32)> {
            p.iter().copied().filter(|e| e.0 != 3).collect()
        };
        assert_eq!(
            tiles_of(&with),
            tiles_of(&without),
            "a float must not change the tiled arrangement of its View"
        );
    }

    /// A float keeps floating, and keeps its geometry, across a View change and
    /// across a layout change.
    #[test]
    fn a_float_keeps_its_state_across_view_and_layout_changes() {
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 3));
        add_tiled_at(&mut state, 1, 0, 0.5);
        add_float_at(&mut state, 9, 0);
        add_float_at(&mut state, 8, 1);

        let geom = state.clients[&9].geom;
        assert!(state.clients[&9].is_float());

        // Moving the float between Views is a membership change only. Driven
        // through the public helper the backend's reload path uses. Both clients
        // on View 0 move (the tile and the float) — that is what re-homing a View
        // means — and what is asserted below is that neither changed *kind*.
        let src = state.monitors[0].workspaces[0].id;
        let dst = state.monitors[0].workspaces[1].id;
        let mut moved = state.rehome_clients(0, src, dst);
        moved.sort_unstable();
        assert_eq!(moved, vec![1, 9], "View 0's clients moved to View 1");

        assert!(
            state.clients[&9].is_float(),
            "changing View must not retile a floating client"
        );
        assert_eq!(state.clients[&9].geom, geom, "a float keeps its geometry");
        assert_eq!(state.clients[&9].workspace, dst);
        assert!(
            state.monitors[0].workspaces[1].floats.contains(&9),
            "the float is on the destination View's float list"
        );
        assert!(
            !state.monitors[0].workspaces[1]
                .columns
                .iter()
                .any(|c| c.windows.contains(&9)),
            "a float must never appear in a column"
        );

        // Changing the layout must not touch membership or floating state.
        for ws in &mut state.monitors[0].workspaces {
            ws.layout = LayoutKind::Column;
        }
        assert!(state.clients[&9].is_float());
        assert_eq!(state.clients[&9].workspace, dst);
        assert!(state.clients[&8].is_float());
        assert_eq!(
            state.clients[&8].workspace,
            state.monitors[0].workspaces[1].id
        );
        state.check_invariants().expect("state invariants");
    }

    /// An empty View and a single-tile View both produce valid layout state.
    #[test]
    fn an_empty_and_a_single_client_view_both_arrange_cleanly() {
        let cfg = Cfg::default();
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 3));

        // Empty active View: no placements, and no panic.
        let empty = place_all(&state, &cfg);
        assert!(
            empty.is_empty(),
            "an empty View must place nothing, got {empty:?}"
        );

        // Single tiled client: exactly one placement, with a real rect.
        add_tiled_at(&mut state, 1, 0, 1.0);
        let one = place_all(&state, &cfg);
        assert_eq!(wins(&one), vec![1]);
        assert!(
            one[0].1.w > 0 && one[0].1.h > 0,
            "a single client must get a non-degenerate rect, got {:?}",
            one[0].1
        );

        // Multiple tiled clients: all placed, each with its own rect.
        add_tiled_at(&mut state, 2, 0, 0.5);
        add_tiled_at(&mut state, 3, 0, 0.5);
        let many = place_all(&state, &cfg);
        assert_eq!(wins(&many), vec![1, 2, 3]);
        assert!(
            many.iter().all(|p| p.1.w > 0 && p.1.h > 0),
            "every placement must be a real rect: {many:?}"
        );
        // Distinct columns really do get distinct x.
        let xs: Vec<i32> = many.iter().map(|p| p.1.x).collect();
        let mut sorted = xs.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(xs.len(), sorted.len(), "columns overlap: {xs:?}");
    }

    /// Changing the layout changes geometry only — never View membership,
    /// identity, the navigator pointers, floating state, or client identity.
    ///
    /// `LayoutKind` has exactly one variant today, so the transition itself is
    /// not expressible yet; the invariant is therefore asserted at the
    /// state/model level the campaign specifies, which is what a future Mosaic
    /// will have to preserve.
    #[test]
    fn changing_layout_never_touches_logical_state() {
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 3));
        add_tiled_at(&mut state, 1, 0, 0.5);
        add_tiled_at(&mut state, 2, 0, 0.5);
        add_float_at(&mut state, 9, 0);
        let at = state.monitors[0].workspaces[2].id;
        state.monitors[0].goto_view(at);

        // Snapshot every piece of logical state the invariant names.
        let before = (
            state.monitors[0].view_navigator.current(),
            state.monitors[0].view_navigator.origin(),
            state.monitors[0]
                .workspaces
                .iter()
                .map(|w| {
                    (
                        w.id,
                        w.columns
                            .iter()
                            .map(|c| c.windows.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>(),
            state.clients[&9].is_float(),
            state.clients[&9].geom,
            state.clients[&1].workspace,
            state.clients[&9].workspace,
        );

        // Apply the layout change through the real command.
        crate::core::commands::Command::execute(
            &mut crate::core::commands::SetLayout(LayoutKind::Column),
            &mut state,
            &crate::config::Cfg::default().domain(),
        );

        let after = (
            state.monitors[0].view_navigator.current(),
            state.monitors[0].view_navigator.origin(),
            state.monitors[0]
                .workspaces
                .iter()
                .map(|w| {
                    (
                        w.id,
                        w.columns
                            .iter()
                            .map(|c| c.windows.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>(),
            state.clients[&9].is_float(),
            state.clients[&9].geom,
            state.clients[&1].workspace,
            state.clients[&9].workspace,
        );
        assert_eq!(
            before, after,
            "changing the layout must leave membership, identity, the navigator and \
             floating state untouched"
        );
        state.check_invariants().expect("state invariants");
    }

    /// Scroll must not have learned about navigation: the layout module contains
    /// no navigation, origin or View-lifecycle vocabulary at all.
    ///
    /// Asserted on the *production* portion of this file (everything above the
    /// `mod tests` block, so the assertions below do not match themselves),
    /// because the behavioural alternative cannot detect a navigation call that
    /// happens to be unreachable today.
    #[test]
    fn the_layout_module_knows_nothing_about_navigation() {
        let src = include_str!("layout.rs");
        let production = src
            .split_once("\nmod tests {")
            .map(|(head, _)| head)
            .expect("layout.rs has a `mod tests` block");
        let code: String = production
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("//")
            })
            .collect::<Vec<_>>()
            .join("\n");
        for forbidden in [
            "next_view",
            "previous_view",
            "return_to_origin",
            "create_view",
            "remove_view",
            "goto_view",
            "set_origin",
            "navigator.origin",
            "Action::View",
        ] {
            assert!(
                !code.contains(forbidden),
                "the layout must not reference `{forbidden}`: it receives the View \
                 it must arrange and computes geometry, nothing else"
            );
        }
    }

    #[test]
    fn fullscreen_column_fills_screen_when_centered() {
        let cfg = Cfg::default();
        let mut state = one_fs_state(0);
        let p = place(&mut state, &cfg);
        assert_eq!(p.len(), 1, "exactly the fullscreen window is placed");
        let (win, rect, bw) = p[0];
        assert_eq!(win, 1);
        assert_eq!(bw, 0, "fullscreen uses border 0");
        assert_eq!(
            rect, state.monitors[0].screen,
            "centered fullscreen must exactly fill the screen"
        );
    }

    #[test]
    fn fullscreen_column_aligns_to_screen_edge_with_asymmetric_struts() {
        let cfg = Cfg::default();
        // A left dock pushes the workarea right, but the fullscreen column must
        // still align to `screen.x` (0), not to `workarea.x`.
        let mut state = one_fs_state(120);
        let p = place(&mut state, &cfg);
        let (_, rect, _) = p[0];
        assert_eq!(
            rect.x, state.monitors[0].screen.x,
            "fullscreen left edge must equal screen.x even with a left strut"
        );
        assert_eq!(rect, state.monitors[0].screen);
    }

    #[test]
    fn fullscreen_column_scrolls_away() {
        let cfg = Cfg::default();
        let mut state = State::new();
        let screen = Rect::new(0, 0, 1920, 1080);
        state.monitors.push(Monitor::new(screen, 1));
        // Two columns: [fs col 0] [normal col 1].
        {
            let ws = &mut state.monitors[0].workspaces[0];
            ws.columns.push(Column {
                windows: vec![1],
                focused: 0,
                weight: 1.0,
            });
            ws.columns.push(Column {
                windows: vec![2],
                focused: 0,
                weight: 0.5,
            });
            ws.focus = Focus { column_idx: 0 };
        }
        let mut cf = Client::new(1, 0, ViewId::new(0));
        cf.flags.set(WinFlags::FULLSCREEN);
        cf.border_w = 0;
        state.add_client(cf);
        let cn = Client::new(2, 0, ViewId::new(0));
        state.add_client(cn);

        // Focused on the fullscreen column: it fills the screen.
        let fs0 = fs_ctx(&state.clients, state.monitors[0].ws(), screen);
        let scroll0 = ideal_scroll(
            state.monitors[0].ws(),
            &cfg,
            state.monitors[0].workarea,
            fs0,
        );
        state.monitors[0].workspaces[0].camera.position = scroll0;
        let mut out = Placements::new();
        let mut scratch = RibbonScratch::default();
        arrange_columns(
            &state,
            &state.monitors[0],
            state.monitors[0].ws(),
            &cfg,
            &mut out,
            &mut scratch,
        );
        let (_, fs_rect_focused, _) = out.iter().find(|e| e.0 == 1).copied().unwrap();
        assert_eq!(
            fs_rect_focused.x, screen.x,
            "fullscreen on its own column aligns to screen.x"
        );

        // Focus moves to the neighbour column → the fullscreen scrolls away (its
        // left edge slides left of `screen.x`; it is no longer pinned on the
        // screen, which is exactly the niri behaviour).
        state.monitors[0].workspaces[0].focus.column_idx = 1;
        state.monitors[0].focused = Some(2);
        let fs1 = fs_ctx(&state.clients, state.monitors[0].ws(), screen);
        let scroll1 = ideal_scroll(
            state.monitors[0].ws(),
            &cfg,
            state.monitors[0].workarea,
            fs1,
        );
        state.monitors[0].workspaces[0].camera.position = scroll1;
        let mut out2 = Placements::new();
        let mut scratch = RibbonScratch::default();
        arrange_columns(
            &state,
            &state.monitors[0],
            state.monitors[0].ws(),
            &cfg,
            &mut out2,
            &mut scratch,
        );
        let (_, fs_rect_away, _) = out2.iter().find(|e| e.0 == 1).copied().unwrap();
        assert!(
            fs_rect_away.x < screen.x,
            "fullscreen must scroll left (away) when a neighbour column is focused: {fs_rect_away:?}"
        );
    }

    #[test]
    fn fullscreen_hides_column_siblings() {
        let cfg = Cfg::default();
        let mut state = State::new();
        let screen = Rect::new(0, 0, 1920, 1080);
        state.monitors.push(Monitor::new(screen, 1));
        {
            let ws = &mut state.monitors[0].workspaces[0];
            // One column with two stacked windows, the first fullscreen.
            ws.columns.push(Column {
                windows: vec![1, 2],
                focused: 0,
                weight: 1.0,
            });
            ws.focus = Focus { column_idx: 0 };
        }
        let mut c1 = Client::new(1, 0, ViewId::new(0));
        c1.flags.set(WinFlags::FULLSCREEN);
        c1.border_w = 0;
        state.add_client(c1);
        state.add_client(Client::new(2, 0, ViewId::new(0)));

        let fs = fs_ctx(&state.clients, state.monitors[0].ws(), screen);
        let scroll = ideal_scroll(state.monitors[0].ws(), &cfg, state.monitors[0].workarea, fs);
        state.monitors[0].workspaces[0].camera.position = scroll;
        let mut out = Placements::new();
        let mut scratch = RibbonScratch::default();
        arrange_columns(
            &state,
            &state.monitors[0],
            state.monitors[0].ws(),
            &cfg,
            &mut out,
            &mut scratch,
        );

        assert_eq!(out.len(), 1, "only the fullscreen window is placed");
        assert_eq!(out[0].0, 1, "the sibling is hidden, not placed");
    }

    /// The three ribbon consumers must agree for a fullscreen column: two
    /// columns, col 0 fullscreen and focused. The placement's left edge,
    /// `column_screen_extents`' left edge and the centered/aligned camera all
    /// derive from `ribbon_geom`, the single geometry source of truth.
    #[test]
    fn ribbon_invariants_hold_with_fullscreen() {
        let cfg = Cfg::default();
        let mut state = State::new();
        let screen = Rect::new(50, 0, 1920, 1080); // asymmetric strut on the left
        let mut mon = Monitor::new(screen, 1);
        mon.set_reserved_region(0xDEAD, Edge::Left, 50);
        state.monitors.push(mon);
        {
            let ws = &mut state.monitors[0].workspaces[0];
            ws.columns.push(Column {
                windows: vec![1],
                focused: 0,
                weight: 1.0,
            });
            ws.columns.push(Column {
                windows: vec![2],
                focused: 0,
                weight: 0.5,
            });
            ws.focus = Focus { column_idx: 0 };
        }
        let mut c1 = Client::new(1, 0, ViewId::new(0));
        c1.flags.set(WinFlags::FULLSCREEN);
        c1.border_w = 0;
        state.add_client(c1);
        state.add_client(Client::new(2, 0, ViewId::new(0)));

        let fs = fs_ctx(&state.clients, state.monitors[0].ws(), screen);
        let scroll = ideal_scroll(
            state.monitors[0].ws(),
            &cfg,
            state.monitors[0].workarea,
            fs.clone(),
        );
        state.monitors[0].workspaces[0].camera.position = scroll;

        let mut out = Placements::new();
        let mut scratch = RibbonScratch::default();
        arrange_columns(
            &state,
            &state.monitors[0],
            state.monitors[0].ws(),
            &cfg,
            &mut out,
            &mut scratch,
        );
        let (_, rect, _) = out.iter().find(|e| e.0 == 1).copied().unwrap();

        let extents = column_screen_extents(
            state.monitors[0].ws(),
            &cfg,
            state.monitors[0].workarea,
            &fs,
        );

        // `column_screen_extents` agrees with the arrange placement.
        let (el, er) = extents[0];
        assert!(
            (el - rect.x as f32).abs() <= 2.0,
            "extents left {el} != arrange left {}",
            rect.x
        );
        assert!(
            (er - (rect.x + rect.w as i32) as f32).abs() <= 2.0,
            "extents right {er} != arrange right {}",
            rect.x + rect.w as i32
        );

        // The aligned camera target yields a fullscreen left edge equal to
        // `screen.x` (the whole point of the asymmetric-strut fix).
        assert_eq!(
            rect.x, screen.x,
            "fullscreen left must equal screen.x under the aligned camera; got {}",
            rect.x
        );
    }
    // Extreme layout inputs (giant gaps, tiny workarea, many columns) must
    // still produce valid geometry: no overflow, no negative projection
    // coordinates escaping the saturating math, no NaN/inf. The layout has to
    // survive degenerate inputs without panicking and without absurd rects.

    /// Build a state with `n` single-window columns on a `screen` monitor.
    fn many_columns_state(n: usize) -> State {
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 9));
        let ws = &mut state.monitors[0].workspaces[0];
        for i in 0..n {
            let win = (i + 1) as u32;
            ws.columns.push(Column {
                windows: vec![win],
                focused: 0,
                weight: 1.0 / n as f32,
            });
        }
        for i in 0..n {
            state.add_client(Client::new((i + 1) as u32, 0, ViewId::new(0)));
        }
        state.monitors[0].workspaces[0].focus = Focus { column_idx: 0 };
        state
    }

    fn assert_geometry_sane(state: &mut State, cfg: &Cfg) {
        let p = place(state, cfg);
        for (_, rect, _) in &p {
            assert!(rect.w < 1 << 30, "width overflowed: {rect:?}");
            assert!(rect.h < 1 << 30, "height overflowed: {rect:?}");
            assert!(rect.x.abs() < 1 << 24, "x exploded: {rect:?}");
            assert!(rect.y.abs() < 1 << 24, "y exploded: {rect:?}");
        }
    }

    #[test]
    fn giant_gaps_tiny_workarea_stay_valid() {
        let cfg = Cfg {
            // Gaps larger than the workarea itself.
            gaps_inner: 5_000,
            gaps_outer: 5_000,
            ..Cfg::default()
        };
        let mut state = many_columns_state(4);
        // Shrink the workarea below the gaps via a dock reservation.
        state.monitors[0].set_reserved_region(0xBEEF, crate::types::Edge::Left, 1900);
        assert_geometry_sane(&mut state, &cfg);
    }

    #[test]
    fn many_rows_and_columns_with_extreme_gaps_never_produce_invalid_geometry() {
        let cfg = Cfg {
            gaps_inner: 2_000,
            gaps_outer: 2_000,
            ..Cfg::default()
        };
        let mut state = many_columns_state(40);
        assert_geometry_sane(&mut state, &cfg);

        // A 1x1 workarea: every resource consumed by gaps/borders, geometry
        // must clamp instead of wrapping or going negative.
        let mut tiny = many_columns_state(3);
        tiny.monitors[0].screen = Rect::new(0, 0, 1, 1);
        tiny.monitors[0].workarea = Rect::new(0, 0, 1, 1);
        assert_geometry_sane(&mut tiny, &cfg);
    }

    /// Build a state with `cols` columns × `rows` windows per column on a
    /// `w`×`h` monitor.
    fn grid_state(w: u32, h: u32, cols: usize, rows: usize) -> State {
        let mut state = State::new();
        state.monitors.push(Monitor::new(Rect::new(0, 0, w, h), 9));
        let ws = &mut state.monitors[0].workspaces[0];
        let mut next_win: u32 = 1;
        for _ in 0..cols {
            ws.columns.push(Column {
                windows: (0..rows)
                    .map(|_| {
                        let id = next_win;
                        next_win += 1;
                        id
                    })
                    .collect(),
                focused: 0,
                weight: 1.0 / cols as f32,
            });
        }
        ws.focus = Focus { column_idx: 0 };
        for i in 0..(cols * rows) as u32 {
            state.add_client(Client::new(i + 1, 0, ViewId::new(0)));
        }
        state
    }

    /// A geometry-validity predicate stronger than `assert_geometry_sane`:
    /// finite/reasonable coordinates, non-degenerate sizes, per-window fit
    /// inside the workarea, and vertical stacking that stays inside the
    /// workarea (or within the unavoidable 1px-per-window floor when the
    /// workarea is smaller than the row count — n windows of ≥ 1 px each
    /// simply cannot fit into fewer than n pixels; the layout must then stay
    /// valid and *bounded*, not escape to absurdity).
    ///
    /// Horizontal containment is intentionally NOT asserted: the column
    /// ribbon is scrollable by design, so a column lying outside the workarea
    /// on the x axis is legitimate (the camera scrolls to it), unlike a
    /// vertical escape which nothing can recover.
    fn assert_gaps_geometry_within_workarea(state: &mut State, cfg: &Cfg, rows: usize) {
        let wa = state.monitors[0].workarea;
        let p = place(state, cfg);
        assert!(!p.is_empty(), "every client must receive a placement");
        let one_px = |v: u32| (v as i32).max(1) as u32;
        for (win, rect, _) in &p {
            assert!(
                state.clients.contains_key(win),
                "placement emitted for an unknown client"
            );
            assert!(rect.x.abs() < 1 << 24, "x not reasonable: {rect:?}");
            assert!(rect.y.abs() < 1 << 24, "y not reasonable: {rect:?}");
            assert!(rect.w >= 1 && rect.h >= 1, "degenerate rectangle: {rect:?}");
            assert!(
                rect.w <= one_px(wa.w) && rect.h <= one_px(wa.h),
                "window larger than the workarea: {rect:?} wa={wa:?}"
            );
            let v_room = (wa.h as i32).max(rows as i32);
            assert!(rect.y >= wa.y, "row above the workarea: {rect:?} wa={wa:?}");
            assert!(
                rect.y + rect.h as i32 <= wa.y + v_room,
                "rows escaped the workarea: {rect:?} wa={wa:?}"
            );
        }
    }

    /// 1x1 workarea + 2 clients + huge gap: the most degenerate shape.
    /// Validity and a bounded, documented 1px-per-row floor are the only
    /// possible guarantees here.
    #[test]
    fn one_by_one_workarea_two_clients_huge_gap_stay_valid() {
        let cfg = Cfg {
            gaps_inner: 5_000,
            gaps_outer: 5_000,
            ..Cfg::default()
        };
        let mut state = grid_state(1, 1, 1, 2);
        assert_gaps_geometry_within_workarea(&mut state, &cfg, 2);
    }

    /// 100x100 workarea + 100 clients + huge gap: exactly one pixel per row —
    /// the vertical gap clamp must collapse to 0 and every row must land
    /// precisely inside the workarea.
    #[test]
    fn hundred_square_workarea_hundred_clients_huge_gap_stay_valid() {
        let cfg = Cfg {
            gaps_inner: 5_000,
            gaps_outer: 5_000,
            ..Cfg::default()
        };
        let mut state = grid_state(100, 100, 1, 100);
        assert_gaps_geometry_within_workarea(&mut state, &cfg, 100);
    }

    /// 1920x1080 + 3 clients + huge gap: a real monitor consumed entirely by
    /// gaps must clamp, not produce absurd rectangles.
    #[test]
    fn full_hd_three_clients_huge_gap_stay_valid() {
        let cfg = Cfg {
            gaps_inner: 5_000,
            gaps_outer: 5_000,
            ..Cfg::default()
        };
        let mut state = grid_state(1920, 1080, 1, 3);
        assert_gaps_geometry_within_workarea(&mut state, &cfg, 3);
    }

    /// Gap sweep: 0, the normal default, the clamp ceiling, and values above
    /// `i32::MAX` that would wrap NEGATIVE in the u32→i32 conversion and push
    /// the workarea in the wrong direction.
    #[test]
    fn gap_sweep_zero_normal_ceiling_and_beyond_i32_stay_valid() {
        for (inner, outer) in [
            (0u32, 0u32),
            (6, 6),
            (1_000_000, 1_000_000),
            (u32::MAX, u32::MAX),
        ] {
            let cfg = Cfg {
                gaps_inner: inner,
                gaps_outer: outer,
                ..Cfg::default()
            };
            let mut state = grid_state(1920, 1080, 2, 3);
            assert_gaps_geometry_within_workarea(&mut state, &cfg, 3);
        }
    }

    /// Border sweep over every `u32` a user can type in `border_width`:
    /// realistic widths, the clamp ceiling, the value that makes `2 * bw`
    /// overflow `i32`, and the two that wrap NEGATIVE through `u32 as i32`.
    ///
    /// The contract: the projection never panics and never emits a rectangle
    /// larger than the workarea — a border that wrapped negative would *add* the
    /// frame to a row instead of reserving it, which on a 1x1 workarea is a
    /// three-pixel window — and every placement reports the border actually
    /// reserved, never the raw config value.
    #[test]
    fn border_w_sweep_extreme_config_stays_valid() {
        let assert_valid = |state: &mut State, cfg: &Cfg, border_w: u32| {
            let wa = state.monitors[0].workarea;
            let p = place(state, cfg);
            assert!(!p.is_empty(), "every client must receive a placement");
            for (_, rect, bw) in &p {
                assert!(
                    rect.w >= 1 && rect.h >= 1,
                    "degenerate rectangle for border_w={border_w}: {rect:?}"
                );
                assert!(
                    rect.w <= wa.w && rect.h <= wa.h,
                    "window larger than the workarea for border_w={border_w}: \
                     {rect:?} wa={wa:?}"
                );
                assert!(
                    rect.x.abs() < 1 << 24 && rect.y.abs() < 1 << 24,
                    "coordinates escaped for border_w={border_w}: {rect:?}"
                );
                assert!(
                    *bw <= MAX_CFG_BORDER as u32,
                    "placement must report the reserved border, not the raw config \
                     value (border_w={border_w}, reported={bw})"
                );
            }
        };

        for border_w in [
            0u32,
            1,
            2,
            4,
            1_000_000,               // the ceiling
            1_000_001,               // first value the ceiling actually clamps
            i32::MAX as u32 / 2 + 1, // `2 * bw` no longer fits in `i32`
            i32::MAX as u32,
            u32::MAX, // `as i32` wraps to -1: the frame would be *added*
        ] {
            let cfg = Cfg {
                border_w,
                ..Cfg::default()
            };
            assert_valid(&mut grid_state(1920, 1080, 2, 3), &cfg, border_w);
            // A 1x1 workarea: one pixel per row, so any frame arithmetic that is
            // not exactly right shows up as a window that no longer fits.
            assert_valid(&mut grid_state(1, 1, 2, 2), &cfg, border_w);
        }
    }

    /// A `border_w` the user can actually type must reach the layout untouched:
    /// the placement reports exactly that border and keeps the geometry the
    /// unclamped projection produced, so nothing between the config and the
    /// rectangle rewrites an observable value.
    ///
    /// The expected rectangles are the projection's own output for a 1920x1080
    /// monitor with one column of two rows, pinned so a later bound cannot move
    /// a realistic border by a single pixel.
    #[test]
    fn realistic_border_w_is_passed_through_unchanged() {
        for (border_w, expected) in [
            (0u32, [(1, 8, 8, 1904, 530), (2, 8, 542, 1904, 530)]),
            (1, [(1, 8, 8, 1902, 528), (2, 8, 542, 1902, 528)]),
            (2, [(1, 8, 8, 1900, 526), (2, 8, 542, 1900, 526)]),
            (4, [(1, 8, 8, 1896, 522), (2, 8, 542, 1896, 522)]),
        ] {
            let cfg = Cfg {
                border_w,
                ..Cfg::default()
            };
            let mut state = grid_state(1920, 1080, 1, 2);
            let p = place(&mut state, &cfg);
            let got: Vec<_> = p
                .iter()
                .map(|&(win, rect, bw)| {
                    assert_eq!(
                        bw, border_w,
                        "the reported border must be the configured one (border_w={border_w})"
                    );
                    (win, rect.x, rect.y, rect.w, rect.h)
                })
                .collect();
            assert_eq!(got, expected, "border_w={border_w} changed the projection");
        }
    }
    #[test]
    fn opening_a_new_column_scrolls_every_existing_column() {
        // The world widths are column-count independent (the test above), but
        // the camera centers the focused column: appending one column moves the
        // target by that column's width plus the gap, so every existing
        // column's *screen* x changes. This is the inherent share of the
        // quadratic manage cost, and it is a Scroll policy consequence, not a
        // reconciler defect.
        let cfg = Cfg::default();
        let mut state = State::new();
        state
            .monitors
            .push(Monitor::new(Rect::new(0, 0, 1920, 1080), 1));
        for win in 1..=6 {
            add_tiled_at(&mut state, win, 0, 0.5);
        }
        state.monitors[0].workspaces[0].focus = Focus { column_idx: 5 };
        let before = place(&mut state, &cfg);

        add_tiled_at(&mut state, 7, 0, 0.5);
        state.monitors[0].workspaces[0].focus = Focus { column_idx: 6 };
        let after = place(&mut state, &cfg);

        assert_eq!(after.len(), before.len() + 1);
        for (old, new) in before.iter().zip(&after) {
            assert_eq!(old.0, new.0);
            assert_eq!(old.1.w, new.1.w, "a new column must not resize the others");
            assert_eq!(old.2, new.2);
            assert_ne!(
                old.1.x, new.1.x,
                "the camera moved, so every existing column moved on screen"
            );
        }
    }
}

/// Property-based coverage of the arrangement contracts.
///
/// The generators build states through the *public* core API (`Monitor::new`,
/// `set_reserved_region`, `Client::new`, the `Workspace` view fields), so every
/// input is a state the core itself considers well formed; the properties then
/// assert what this module documents rather than what the code happens to do:
///
/// * the projection is total, pure and idempotent over a caller-owned buffer;
/// * the camera is an input, never a source of truth (core invariant C);
/// * every emitted rect is a rect X11 can carry (`w >= 1`, `h >= 1`);
/// * the gap/border ceilings hold for *every* `u32` a config file can carry,
///   and the outer-gap inset never leaves the workarea it insets;
/// * `ribbon_geom` stays the single geometry source, so the renderer, the
///   camera target and the hit-test extents cannot drift apart;
/// * the float policy separates the two authorities: an adopted client rect is
///   projected back verbatim, a WM-decided one is normalized idempotently.
#[cfg(test)]
mod proptests {
    use super::*;
    use crate::types::{
        Client, Column, Edge, Focus, Monitor, Rect, SizeHints, State, ViewId, ViewportMode,
        WinFlags, WindowId,
    };
    use maverick_core::config::LayoutConfig as Cfg;
    use proptest::prelude::*;

    /// A screen rect spanning the shapes a `RandR` report can produce: a
    /// typical 1080p panel, a 1x1 or 0x0 degenerate output, a very wide
    /// ultrawide, and a secondary monitor with a non-zero origin.
    fn screen_rect() -> impl Strategy<Value = Rect> {
        (
            -3840i32..=3840,
            -2160i32..=2160,
            prop_oneof![0u32..=1, 0u32..=64, 320u32..=3840, 8000u32..=16384],
            prop_oneof![0u32..=1, 0u32..=64, 240u32..=2160, 8000u32..=16384],
        )
            .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
    }

    /// A user-configurable gap: the everyday values, the documented ceiling,
    /// the first value the ceiling clamps, and the `u32`s whose `u32 as i32`
    /// cast would wrap negative at the representation boundary.
    fn cfg_gap() -> impl Strategy<Value = u32> {
        prop_oneof![
            0u32..=16,
            Just(0),
            Just(1),
            100u32..=2_000,
            Just(MAX_CFG_GAP as u32),
            Just(MAX_CFG_GAP as u32 + 1),
            Just(i32::MAX as u32),
            Just(u32::MAX),
        ]
    }

    /// A user-configurable border width, swept over the same boundaries as
    /// [`cfg_gap`]: the ceiling, the first clamped value, and the `u32`s that
    /// make the `2 * bw` frame cost overflow `i32`.
    fn cfg_border() -> impl Strategy<Value = u32> {
        prop_oneof![
            0u32..=8,
            Just(MAX_CFG_BORDER as u32),
            Just(MAX_CFG_BORDER as u32 + 1),
            Just(i32::MAX as u32 / 2 + 1),
            Just(i32::MAX as u32),
            Just(u32::MAX),
        ]
    }

    /// A finite camera offset, including the fractional and negative values a
    /// a poisoned scroll would produce. `Camera`'s finiteness is a `State` invariant
    /// (core invariant C), so non-finite inputs are not generated here.
    fn camera_offset() -> impl Strategy<Value = f32> {
        prop_oneof![
            0.0f32..=1.0,
            -20000.0f32..=20000.0,
            crate::core::test_support::positive_f32(0.05, 4.0)
        ]
    }

    /// A dock reservation: a realistic thickness plus the `u32::MAX` a hostile
    /// `_NET_WM_STRUT_PARTIAL` can carry.
    fn reservation() -> impl Strategy<Value = (Edge, u32)> {
        (
            prop_oneof![
                Just(Edge::Top),
                Just(Edge::Bottom),
                Just(Edge::Left),
                Just(Edge::Right)
            ],
            prop_oneof![0u32..=120, 1000u32..=4000, Just(u32::MAX)],
        )
    }

    /// `WM_NORMAL_HINTS` as a client can declare them, including the hostile
    /// shapes the float policy has to survive: `min > max`, increments far
    /// larger than any workarea, and `base = i32::MIN`.
    fn size_hints() -> impl Strategy<Value = SizeHints> {
        (
            any::<bool>(),
            prop_oneof![0i32..=64, 1i32..=100_000, Just(i32::MIN), Just(i32::MAX)],
            prop_oneof![0i32..=64, 1i32..=100_000, Just(i32::MIN), Just(i32::MAX)],
            prop_oneof![0i32..=64, 1i32..=100_000, Just(i32::MIN), Just(i32::MAX)],
            prop_oneof![0i32..=64, 1i32..=100_000, Just(i32::MIN), Just(i32::MAX)],
            prop_oneof![0i32..=8, 1i32..=4_000, Just(i32::MIN), Just(i32::MAX)],
            prop_oneof![0i32..=8, 1i32..=4_000, Just(i32::MIN), Just(i32::MAX)],
            prop_oneof![0i32..=64, Just(i32::MIN), Just(i32::MAX)],
        )
            .prop_map(
                |(valid, min_w, min_h, max_w, max_h, inc_w, inc_h, base_w)| SizeHints {
                    valid,
                    min_w,
                    min_h,
                    max_w,
                    max_h,
                    inc_w,
                    inc_h,
                    base_w,
                    base_h: base_w.wrapping_neg(),
                    min_aspect: 0.0,
                    max_aspect: 0.0,
                    flags: 0,
                },
            )
    }

    /// One generated workspace: a ribbon of `(weight, rows, boost)` columns plus
    /// every piece of per-workspace view state the projection reads.
    #[derive(Debug, Clone)]
    struct Ribbon {
        screen: Rect,
        reserved: Vec<(Edge, u32)>,
        gaps_inner: u32,
        gaps_outer: u32,
        border_w: u32,
        smart_gaps: bool,
        accordion_boost: f32,
        columns: Vec<(f32, usize)>,
        focus_col: usize,
        cam: f32,
        overview: bool,
        /// The viewport zoom axis, orthogonal to Overview: `Zoomed` feeds
        /// `page_zoom` into `alpha` and a value above 1 deliberately enlarges
        /// the ribbon past the workarea.
        zoomed: bool,
        page_zoom: f32,
        /// The stored Overview entry scale, projected verbatim while `overview`
        /// is set. Generated across the whole legal range so the properties
        /// cover reduced scales as well as the full-size one.
        oscale: f32,
        /// The Overview floor, which bounds the entry scale a command computes;
        /// the projection itself only ever reads the stored `oscale`.
        floor: f32,
    }

    /// A column tree that is *always* a legal `Workspace`: weights inside the
    /// documented `[0.05, 1.0]` and a focus pointer that indexes the columns.
    /// Row counts reach 0 so the empty-column branch is exercised, and the
    /// column list itself may be empty, which is the zero-window workspace.
    fn ribbon() -> impl Strategy<Value = Ribbon> {
        let columns = prop::collection::vec(
            (
                crate::core::test_support::positive_f32(0.05, 1.0),
                0usize..=6,
            ),
            0..=8,
        );
        (
            screen_rect(),
            prop::collection::vec(reservation(), 0..=2),
            cfg_gap(),
            cfg_gap(),
            cfg_border(),
            any::<bool>(),
            0.0f32..=1.0,
            columns,
            (camera_offset(), camera_offset()),
            (
                any::<bool>(),
                any::<bool>(),
                1.0f32..=4.0,
                crate::core::test_support::positive_f32(0.05, 1.0),
                // The floor across its whole legal range plus both ends, so
                // the property tests cover "no reduction allowed" and "reduce
                // as far as legal" as well as the interior.
                prop_oneof![
                    crate::core::test_support::positive_f32(0.05, 1.0),
                    Just(1.0),
                    Just(0.05)
                ],
            ),
        )
            .prop_map(
                |(
                    screen,
                    reserved,
                    gaps_inner,
                    gaps_outer,
                    border_w,
                    smart_gaps,
                    accordion_boost,
                    columns,
                    (cam, focus_seed),
                    (overview, zoomed, page_zoom, oscale, floor),
                )| {
                    // Derive the focus pointer from a generated value so it is
                    // not correlated with the column count the shrinker also
                    // touches, then clamp it into range.
                    let focus_col = (focus_seed.abs() as usize) % (columns.len() + 1);
                    Ribbon {
                        screen,
                        reserved,
                        gaps_inner,
                        gaps_outer,
                        border_w,
                        smart_gaps,
                        accordion_boost,
                        columns,
                        focus_col,
                        cam,
                        overview,
                        zoomed,
                        page_zoom,
                        oscale,
                        floor,
                    }
                },
            )
    }

    impl Ribbon {
        /// Materialize the workspace. Window ids are handed out in column order
        /// from 1 upwards and every one of them is registered in
        /// `state.clients`, so the projection has no stale references to
        /// filter — `arrange_never_places_an_unmanaged_window` covers that case
        /// on its own.
        fn state(&self) -> State {
            let mut state = State::new();
            state.monitors.push(Monitor::new(self.screen, 2));
            let mut next: WindowId = 1;
            {
                let ws = &mut state.monitors[0].workspaces[0];
                for &(weight, rows) in &self.columns {
                    let mut windows: Vec<WindowId> = Vec::with_capacity(rows);
                    for _ in 0..rows {
                        windows.push(next);
                        next += 1;
                    }
                    ws.columns.push(Column {
                        windows,
                        focused: 0,
                        weight,
                    });
                }
                ws.focus = Focus {
                    column_idx: self.effective_focus(),
                };
                ws.camera.position = self.cam;
                ws.overview = self.overview;
                ws.overview_scale = if self.overview { self.oscale } else { 1.0 };
                ws.viewport_mode = if self.zoomed {
                    ViewportMode::Zoomed
                } else {
                    ViewportMode::Normal
                };
                ws.page_zoom = self.page_zoom;
            }
            for &(edge, thickness) in &self.reserved {
                state.monitors[0].set_reserved_region(0xD0C, edge, thickness);
            }
            for win in 1..next {
                state.add_client(Client::new(win, 0, ViewId::new(0)));
            }
            state
        }

        fn cfg(&self) -> Cfg {
            Cfg {
                gaps_inner: self.gaps_inner,
                gaps_outer: self.gaps_outer,
                border_w: self.border_w,
                smart_gaps: self.smart_gaps,
                accordion_boost: self.accordion_boost,
                overview_min_scale: self.floor,
                ..Cfg::default()
            }
        }

        /// The number of windows the column tree asks for, whether or not they
        /// end up managed.
        fn tiled_windows(&self) -> usize {
            self.columns.iter().map(|c| c.1).sum()
        }

        /// The focus pointer after the projection's own clamping, i.e. the
        /// column the workspace actually rests on.
        fn effective_focus(&self) -> usize {
            self.focus_col.min(self.columns.len().saturating_sub(1))
        }

        /// The same ribbon with one extra single-window column appended, which
        /// is the "the user opened another window" transition. The focus
        /// pointer is pinned to the column it already named, so the new column
        /// is a pure addition rather than a focus change.
        fn with_extra_column(&self) -> Ribbon {
            let mut grown = self.clone();
            grown.focus_col = self.effective_focus();
            grown.columns.push((0.5, 1));
            grown
        }
    }

    /// Project monitor 0 of `state` through the public `arrange` entry point —
    /// the path the reconciler uses to write geometry to X.
    fn project(state: &State, cfg: &Cfg) -> Placements {
        let mut out = Placements::new();
        arrange(state, 0, cfg, &mut out, &mut RibbonScratch::default());
        out
    }

    /// The gap-inset workarea the projection actually anchors geometry to. It
    /// is `ribbon_geom`'s `wa`, not `mon.workarea`: the outer gap is part of the
    /// layout, so containment is asserted against the area tiles are fitted
    /// into rather than against the area that area was derived from.
    fn inset_workarea(state: &State, cfg: &Cfg) -> Rect {
        let mon = &state.monitors[0];
        let fs = fs_ctx(&state.clients, mon.ws(), mon.screen);
        ribbon_geom(mon.ws(), cfg, mon.workarea, &fs).wa
    }

    /// `arrange` documents itself as idempotent over a caller-owned buffer: the
    /// the backend runs it once per monitor per turn into a buffer
    /// that already holds the previous frame. Every frame must therefore
    /// produce exactly the frame it would have produced into an empty buffer —
    /// a second run over the same buffer, or a run over a buffer still holding
    /// the previous frame's placements, must not append, reorder or drop
    /// anything.
    #[test]
    fn arrange_is_idempotent_over_a_reused_buffer() {
        proptest!(|(r in ribbon())| {
            let state = r.state();
            let cfg = r.cfg();
            let mut out: Placements = vec![(u32::MAX, Rect::new(-9, -9, 3, 3), 7)];
            arrange(
                &state,
                0,
                &cfg,
                &mut out,
                &mut RibbonScratch::default(),
            );
            let first = out.clone();
            prop_assert_eq!(
                &out,
                &project(&state, &cfg),
                "a dirty buffer must not leak the previous frame into the projection"
            );
            arrange(
                &state,
                0,
                &cfg,
                &mut out,
                &mut RibbonScratch::default(),
            );
            prop_assert_eq!(&out, &first, "arranging twice over one buffer must not accumulate");
        });
    }

    /// A hotplugged-away monitor index is a documented outcome, not a panic:
    /// `arrange` clears the buffer and emits nothing, so the reconciler keeps
    /// the last applied frame instead of configuring ghost geometry. The buffer
    /// has to be cleared on that path too — leaking the previous monitor's
    /// placements is exactly the "a fullscreen window reappears over the
    /// current workspace" failure the clear exists for.
    #[test]
    fn a_stale_monitor_index_clears_the_buffer_instead_of_panicking() {
        proptest!(|(r in ribbon())| {
            let state = r.state();
            let cfg = r.cfg();
            let stale = state.monitors.len();
            let mut out = project(&state, &cfg);
            arrange(
                &state,
                stale,
                &cfg,
                &mut out,
                &mut RibbonScratch::default(),
            );
            prop_assert!(
                out.is_empty(),
                "a stale monitor index must place nothing, left {:?}",
                out
            );
        });
    }

    /// `Rect`'s contract is `w >= 1 && h >= 1` for every arranged window: a
    /// `ConfigureWindow` with a zero extent is `BadValue`, the server drops the
    /// request, and `AppliedState` drifts ahead of reality with no event left to
    /// correct it. Every tiling shape, gap and border the config can carry must
    /// still floor at one pixel.
    #[test]
    fn no_arranged_rect_is_degenerate() {
        proptest!(|(r in ribbon())| {
            let state = r.state();
            let cfg = r.cfg();
            {
                for (win, rect, bw) in project(&state, &cfg) {
                    prop_assert!(
                        rect.w >= 1 && rect.h >= 1,
                        "a degenerate rect for window {}: {:?} (bw={})",
                        win,
                        rect,
                        bw
                    );
                }
            }
        });
    }

    /// The outer gap is the one layout input that anchors real geometry: it
    /// insets the workarea on all four edges, so a gap larger than half the
    /// workarea would push the inset area off the monitor entirely (a window at
    /// y=5000 on a 1080 px display). The projection clamps it to the largest gap
    /// that keeps the inset inside the workarea, so the inset area is contained
    /// in the workarea for *every* gap — including the `u32::MAX` that would
    /// otherwise wrap negative at the `u32 as i32` boundary.
    #[test]
    fn the_outer_gap_never_pushes_the_inset_off_the_workarea() {
        proptest!(|(r in ribbon())| {
            let state = r.state();
            let cfg = r.cfg();
            let wa = state.monitors[0].workarea;
            let inset = inset_workarea(&state, &cfg);
            prop_assert!(
                inset.x >= wa.x && inset.y >= wa.y,
                "the gap inset escaped the workarea origin: inset={:?} wa={:?}",
                inset,
                wa
            );
            prop_assert!(
                inset.right() <= wa.right() && inset.bottom() <= wa.bottom(),
                "the gap inset escaped the workarea: inset={:?} wa={:?}",
                inset,
                wa
            );
        });
    }

    /// A user-supplied `border_w` reaches the layout from the config file
    /// without validation, so it is only safe because of the documented ceiling: past `i32::MAX / 2` the `2 * bw`
    /// the frame costs overflows `i32`, and past `i32::MAX` the `u32 as i32`
    /// cast wraps negative and *adds* the frame to a row instead of reserving
    /// it. The placement must therefore report exactly the clamped value — a
    /// window configured with a border its geometry was not computed from gets
    /// a frame that does not match its rect — and the geometry must stay valid
    /// and bounded for every input on both sides of the ceiling.
    #[test]
    fn every_accepted_border_width_preserves_the_geometry_contract() {
        proptest!(|(r in ribbon())| {
            // These assertions describe client rectangles, not image placements.
            prop_assume!(!r.overview);
            // The viewport zoom enlarges the ribbon past the workarea on
            // purpose; the border contract is about the tiling path.
            prop_assume!(!r.zoomed);
            let state = r.state();
            let cfg = r.cfg();
            let expected = cfg.border_w.min(MAX_CFG_BORDER as u32);
            let wa = inset_workarea(&state, &cfg);
            {
                for (win, rect, bw) in project(&state, &cfg) {
                    prop_assert_eq!(
                        bw,
                        expected,
                        "reported a border the geometry was not computed from \
                         (window {}, cfg.border_w={}, reported={})",
                        win,
                        cfg.border_w,
                        bw
                    );
                    prop_assert!(
                        rect.w >= 1 && rect.h >= 1,
                        "border_w={} degenerated the rect of window {}: {:?}",
                        cfg.border_w,
                        win,
                        rect
                    );
                    prop_assert!(
                        rect.w <= wa.w.max(1) && rect.h <= wa.h.max(1),
                        "border_w={} made window {} larger than the area it is fitted into: \
                         {:?} wa={:?}",
                        cfg.border_w,
                        win,
                        rect,
                        wa
                    );
                }
            }
        });
    }

    /// Tiles are stacked into the gap-inset workarea, and the vertical gap is
    /// clamped so a run of rows can never be pushed out of it. The documented
    /// exceptions are the viewport zoom, which deliberately enlarges the ribbon
    /// past the workarea, and the one-pixel-per-row floor: a workarea shorter
    /// than the row count cannot fit `n` windows of at least a pixel each, so
    /// the stack may exceed the area by up to one pixel per row — and by no
    /// more.
    ///
    /// Horizontal containment is deliberately *not* asserted: the ribbon
    /// scrolls, so a column sitting outside the workarea on x is the camera's
    /// job, not a layout error (see `Workspace::camera` and `ideal_scroll`).
    #[test]
    fn tiles_stay_within_the_gap_inset_workarea_on_the_vertical_axis() {
        proptest!(|(r in ribbon())| {
            // These assertions describe client rectangles, not image placements.
            prop_assume!(!r.overview);
            // `ViewportMode::Zoomed` with `page_zoom > 1` exists to enlarge the
            // ribbon past the workarea, so containment is a property of the
            // tiling path this module owns.
            prop_assume!(!r.zoomed);
            let state = r.state();
            let cfg = r.cfg();
            let wa = inset_workarea(&state, &cfg);
            for (win, rect, _) in project(&state, &cfg) {
                // The floor is one pixel per row of the column this window is
                // in; the generous bound is `tiled_windows`, which every column
                // fits under.
                let floor = (r.tiled_windows() as i32).max(1);
                prop_assert!(
                    rect.y >= wa.y - 1,
                    "window {} starts above the area it is fitted into: {:?} wa={:?}",
                    win,
                    rect,
                    wa
                );
                prop_assert!(
                    rect.bottom() <= wa.bottom() + floor,
                    "window {} escaped the bottom of the area it is fitted into: {:?} wa={:?} \
                     (rows per column={:?})",
                    win,
                    rect,
                    wa,
                    r.columns.iter().map(|c| c.1).collect::<Vec<_>>()
                );
            }
        });
    }

    /// `smart_gaps` is a documented user preference with an exact contract:
    /// "collapse to 0 when exactly one tiled window" and no floats. With the
    /// collapse in effect the lone tile fills the whole workarea at rest; with
    /// the configured gaps it is inset by the outer gap instead. Both branches
    /// are asserted, so a preference that stops collapsing is caught as well as
    /// one that stops being honoured.
    #[test]
    fn smart_gaps_hand_a_lone_window_the_whole_gap_inset_workarea() {
        proptest!(|(screen in screen_rect(),
                     inner in cfg_gap(),
                     outer in cfg_gap(),
                     smart in any::<bool>())| {
            // No border: the assertion is about the gap, and a frame reserved
            // on both sides would legitimately shrink the tile.
            let cfg = Cfg {
                gaps_inner: inner,
                gaps_outer: outer,
                border_w: 0,
                smart_gaps: smart,
                ..Cfg::default()
            };
            let mut state = State::new();
            state.monitors.push(Monitor::new(screen, 2));
            state.monitors[0].workspaces[0].columns.push(Column {
                windows: vec![1],
                focused: 0,
                weight: 1.0,
            });
            state.add_client(Client::new(1, 0, ViewId::new(0)));

            let p = project(&state, &cfg);
            prop_assert_eq!(p.len(), 1, "a lone tiled window must be placed");
            let (_, rect, _) = p[0];
            let workarea = state.monitors[0].workarea;
            let wa = inset_workarea(&state, &cfg);
            // The tile takes the whole inset area, up to the protocol floor of
            // one pixel that applies when the area itself is empty.
            prop_assert_eq!(
                (rect.y, rect.h),
                (wa.y, wa.h.max(1)),
                "a lone window must fill the gap-inset workarea: rect={:?} wa={:?}",
                rect,
                wa
            );
            if smart {
                prop_assert_eq!(
                    (wa.y, wa.h),
                    (workarea.y, workarea.h),
                    "smart_gaps must collapse the gap for a lone window: wa={:?} workarea={:?}",
                    wa,
                    workarea
                );
            } else {
                // The configured outer gap is still honoured whenever the
                // workarea is wide and tall enough for it to inset something.
                let twice = i64::from(outer) * 2 + 1;
                prop_assume!(
                    outer > 0
                        && i64::from(workarea.h) > twice
                        && i64::from(workarea.w) > twice
                );
                prop_assert!(
                    wa.h < workarea.h,
                    "gaps_outer={} was not applied to a lone window: wa={:?} workarea={:?}",
                    outer,
                    wa,
                    workarea
                );
            }
        });
    }

    /// Every column draws its width from a *fraction of the full workarea
    /// width*, independent of how many columns exist: opening another window
    /// grows the ribbon and the camera scrolls to it, instead of shrinking the
    /// windows already on screen. The widths and x positions of the pre-existing
    /// columns are therefore invariants, not artifacts of the column count.
    #[test]
    fn adding_a_column_leaves_the_existing_columns_untouched() {
        proptest!(|(r in ribbon())| {
            // `smart_gaps` is documented to collapse the gap at exactly one
            // tiled window, so appending a column legitimately changes the gap
            // itself; the column-count independence asserted here is about the
            // fixed-gap configuration.
            prop_assume!(!r.smart_gaps);
            let state = r.state();
            let cfg = r.cfg();
            let base = project(&state, &cfg);

            let grown = r.with_extra_column().state();
            let after = project(&grown, &cfg);
            prop_assert!(
                after.len() >= base.len(),
                "appending a column dropped placements: {} -> {}",
                base.len(),
                after.len()
            );
            prop_assert_eq!(
                &base[..],
                &after[..base.len()],
                "an extra column must not reflow the columns before it"
            );

            // The same independence in world space, where the camera has not
            // been applied yet.
            let mon = &state.monitors[0];
            let before = ribbon_geom(
                mon.ws(),
                &cfg,
                mon.workarea,
                &fs_ctx(&state.clients, mon.ws(), mon.screen),
            );
            let gmon = &grown.monitors[0];
            let gws = gmon.ws();
            let after = ribbon_geom(
                gws,
                &cfg,
                gmon.workarea,
                &fs_ctx(&grown.clients, gws, gmon.screen),
            );
            prop_assert_eq!(
                &before.cols[..],
                &after.cols[..before.cols.len()],
                "column widths are a fraction of the workarea, not of the column count"
            );
        });
    }

    /// A column with a legal weight (the documented `[0.05, 1.0]`) always gets
    /// a positive share of the workarea and never more than the whole of it:
    /// the accordion boost is a *bonus* on top of the base weight, so a boost
    /// of up to 0.9 must not push a column past the workarea it lives in.
    #[test]
    fn every_column_gets_a_bounded_positive_share_of_the_workarea() {
        proptest!(|(r in ribbon())| {
            let state = r.state();
            let cfg = r.cfg();
            let mon = &state.monitors[0];
            let g = ribbon_geom(
                mon.ws(),
                &cfg,
                mon.workarea,
                &fs_ctx(&state.clients, mon.ws(), mon.screen),
            );
            prop_assert_eq!(g.cols.len(), r.columns.len());
            for (i, &(_, w)) in g.cols.iter().enumerate() {
                let weight = r.columns[i].0;
                // A zero-extent workarea has no width to share; every column
                // must still get a positive share of whatever width there is.
                prop_assume!(g.wa.w > 0);
                prop_assert!(
                    w.is_finite() && w > 0.0,
                    "column {} (weight={}) got no share of the workarea",
                    i,
                    weight
                );
                prop_assert!(
                    w <= g.wa.w as f32 + f32::EPSILON,
                    "column {} (weight={}, rows={}) is wider than the workarea: {} > {}",
                    i,
                    weight,
                    r.columns[i].1,
                    w,
                    g.wa.w
                );
            }
        });
    }

    /// The column tree and `state.clients` are updated by independent event
    /// paths, so a window id can be referenced by a column that no longer owns
    /// a client. Such a window must receive no placement at all — projecting a
    /// rect for it would make the reconciler configure a window it does not
    /// manage — and no placement may ever name an id absent from `clients`.
    #[test]
    fn arrange_never_places_an_unmanaged_window() {
        proptest!(|(r in ribbon(), ghost in 0u32..=4)| {
            prop_assume!(r.tiled_windows() > 0);
            let mut state = r.state();
            let cfg = r.cfg();
            let ghost_id = u32::MAX - ghost;
            let ws = &mut state.monitors[0].workspaces[0];
            if let Some(col) = ws.columns.iter_mut().find(|c| !c.windows.is_empty()) {
                col.windows.push(ghost_id);
            }
            {
                for (win, _, _) in project(&state, &cfg) {
                    prop_assert!(
                        state.clients.contains_key(&win),
                        "placed window {}, which is not a managed client",
                        win
                    );
                    prop_assert_ne!(win, ghost_id, "a stale tree reference was projected");
                }
            }
        });
    }

    /// A workarea change must re-derive the scroll target.
    ///
    /// The camera is a pixel offset, not a fraction: it is only meaningful
    /// against the ribbon it was computed for, so any event that changes the
    /// workarea invalidates it. A value that is not re-derived afterwards points
    /// into a ribbon that no longer exists. That is not cosmetic. Park the camera
    /// on the last of twelve full-width columns, then shrink the screen the way a
    /// real `RandR` mode change does, and the target lands thousands of pixels past
    /// the end of the shorter ribbon: the focused column is drawn off the side of
    /// the monitor, and because `hide_offscreen` never parks the *active*
    /// workspace, every other window stays mapped too. The user is left with an
    /// empty desktop that nothing recovers, until an unrelated focus, grow,
    /// workspace or dock command happens to call `ideal_scroll` itself.
    ///
    /// The oracle is the observable — does the focused window still land inside
    /// the monitor — so it holds whatever mechanism re-derives the target. A dock
    /// strut, a resolution change and a monitor hotplug all have to satisfy it,
    /// and only the first two did.
    #[test]
    fn a_workarea_change_leaves_the_focused_column_on_the_screen() {
        let r = Ribbon {
            screen: Rect::new(0, 0, 1920, 1080),
            reserved: vec![],
            gaps_inner: 4,
            gaps_outer: 0,
            border_w: 2,
            smart_gaps: false,
            accordion_boost: 0.0,
            // Twelve full-width columns, so the ribbon is twelve screens long and
            // the camera is genuinely scrolled away from the origin.
            columns: vec![(1.0, 1); 12],
            focus_col: 11,
            cam: 0.0,
            overview: false,
            zoomed: false,
            page_zoom: 1.0,
            oscale: 1.0,
            floor: 0.25,
        };
        let mut state = r.state();
        let cfg = r.cfg();

        // Park the camera on the focus the way every command does, so the target
        // under test is a real one rather than a free draw.
        let old_target = {
            let State {
                clients, monitors, ..
            } = &mut state;
            let mon = &mut monitors[0];
            let fs = fs_ctx(clients, mon.ws(), mon.screen);
            let want = ideal_scroll(mon.ws(), &cfg, mon.workarea, fs);
            mon.ws_mut().camera.snap(want);
            want
        };
        let focused = state.monitors[0]
            .ws()
            .focused_win()
            .expect("a column is focused");
        assert!(
            old_target > 1_000.0,
            "fixture must leave the camera genuinely scrolled, got {old_target}"
        );

        // A RandR mode change: the screen moves and `recalc_geometry` is the only
        // writer — the two statements the RandR handler performs, and then it
        // re-derives the target, which is the whole of the fix.
        let old_screen = state.monitors[0].screen;
        let new_screen = Rect::new(0, 0, 800, 1080);
        {
            let State {
                clients, monitors, ..
            } = &mut state;
            monitors[0].screen = new_screen;
            monitors[0].recalc_geometry();
            let mon = &mut monitors[0];
            let fs = fs_ctx(clients, mon.ws(), mon.screen);
            let want = ideal_scroll(mon.ws(), &cfg, mon.workarea, fs);
            mon.ws_mut().camera.set_offset(want);
        }

        assert!(
            state.monitors[0].ws().camera.position < old_target,
            "a shorter ribbon must target a smaller offset, not keep {old_target}"
        );

        let mut placements = Vec::new();
        let mut scratch = RibbonScratch::default();
        arrange(&state, 0, &cfg, &mut placements, &mut scratch);
        let rect = placements
            .iter()
            .find(|p| p.0 == focused)
            .map(|p| p.1)
            .expect("the focused window of the active workspace is placed");
        assert!(
            rect.right() > new_screen.x && rect.x < new_screen.right(),
            "the focused window is at {rect:?} after {}x{} -> {}x{}: entirely off \
             the monitor, so the desktop looks empty while every window is mapped",
            old_screen.w,
            old_screen.h,
            new_screen.w,
            new_screen.h
        );
    }

    /// `ideal_scroll` exists for one reason: the focused column must end up
    /// fully visible. The projection it feeds maps a camera offset `cam` to the
    /// world span `[cam - cx/alpha, cam - cx/alpha + wa.w/alpha]`, so a correct
    /// target always contains the focused column's world span once it has been
    /// clamped to `[cam_min, cam_max]`.
    #[test]
    fn the_camera_target_keeps_the_focused_column_visible() {
        proptest!(|(r in ribbon())| {
            let state = r.state();
            let cfg = r.cfg();
            let mon = &state.monitors[0];
            let fs = fs_ctx(&state.clients, mon.ws(), mon.screen);
            let g = ribbon_geom(mon.ws(), &cfg, mon.workarea, &fs);
            prop_assume!(!g.cols.is_empty());
            let cam = ideal_scroll(mon.ws(), &cfg, mon.workarea, fs.clone());
            prop_assert!(cam.is_finite(), "the camera target must be finite, got {}", cam);
            let visible_left = cam - g.cx / g.alpha;
            let visible_right = visible_left + g.wa.w as f32 / g.alpha;
            let i = mon.ws().focus.column_idx.min(g.cols.len() - 1);
            let (x, w) = g.cols[i];
            // A fullscreen column is `screen.w` wide and is targeted at
            // `screen.x` rather than centred in the workarea, so it is checked
            // for overlap only; the placement-level agreement is asserted by
            // the hit-test property instead.
            if !fs.cols.contains(&i) {
                // Whenever the column is narrow enough to fit in the visible
                // world span, the target must reveal all of it — that is the
                // whole point of `ideal_scroll`.
                let span = g.wa.w as f32 / g.alpha;
                if w <= span + 1.0 {
                    prop_assert!(
                        x >= visible_left - 1.0 && x + w <= visible_right + 1.0,
                        "the focused column fits but is not fully visible: col={} \
                         span=({}, {}) visible=({}, {}) cam={} alpha={} wa={:?}",
                        i,
                        x,
                        x + w,
                        visible_left,
                        visible_right,
                        cam,
                        g.alpha,
                        g.wa
                    );
                }
            }
            // A column wider than the view can never be fully visible, but the
            // target must still overlap it: clamped to the left bound the view
            // starts at world 0, clamped to the right bound it ends at
            // `total_w`, so the focused column is never scrolled off entirely.
            prop_assert!(
                x <= visible_right + 1.0 && x + w >= visible_left - 1.0,
                "the focused column was scrolled off screen: col={} span=({}, {}) \
                 visible=({}, {}) cam={} alpha={} wa={:?} total_w={}",
                i,
                x,
                x + w,
                visible_left,
                visible_right,
                cam,
                g.alpha,
                g.wa,
                g.total_w
            );
        });
    }

    /// `ribbon_geom` is the single geometry source: the renderer
    /// (`arrange_columns`), the camera target (`ideal_scroll`) and the hit-test
    /// extents (`column_screen_extents`) all read the same table, and the
    /// extents are documented to match what is actually drawn — the right edge
    /// is the *inner* width, the border already subtracted, because that is the
    /// rect X11 hit-tests against. Any drift leaves the Mod4+wheel stepping to a
    /// column the pointer is not over.
    #[test]
    fn the_hit_test_extents_agree_with_the_drawn_placement() {
        proptest!(|(r in ribbon())| {
            // These assertions describe client rectangles, not image placements.
            prop_assume!(!r.overview);
            let state = r.state();
            let cfg = r.cfg();
            let placements = project(&state, &cfg);
            let mon = &state.monitors[0];
            let fs = fs_ctx(&state.clients, mon.ws(), mon.screen);
            let extents = column_screen_extents(mon.ws(), &cfg, mon.workarea, &fs);
            prop_assert_eq!(extents.len(), mon.ws().columns.len());

            // Placements arrive column-major: each column's managed windows in
            // order, then the floats. A fullscreen column contributes only its
            // own tile, so it consumes a single slot.
            let mut idx = 0usize;
            for (ci, col) in mon.ws().columns.iter().enumerate() {
                let slots = if fs.cols.contains(&ci) { 1 } else { col.windows.len() };
                let rows: Vec<(WindowId, Rect)> = placements[idx..]
                    .iter()
                    .take(slots)
                    .map(|&(win, rect, _)| (win, rect))
                    .collect();
                idx += rows.len();
                let (l, right) = extents[ci];
                for &(win, rect) in &rows {
                    if !col.windows.contains(&win) {
                        continue;
                    }
                    prop_assert!(
                        (l - rect.x as f32).abs() <= 2.0,
                        "column {} (window {}): hit-test left {} != drawn left {}",
                        ci,
                        win,
                        l,
                        rect.x
                    );
                    prop_assert!(
                        (right - (rect.x as f32 + rect.w as f32)).abs() <= 2.0,
                        "column {} (window {}): hit-test right {} != drawn right {} \
                         (cfg.border_w={})",
                        ci,
                        win,
                        right,
                        rect.x + rect.w as i32,
                        cfg.border_w
                    );
                }
            }
        });
    }

    /// `adopt_client_float_geometry` is the WM's promise to a client that asked
    /// for a geometry: it keeps whatever X11 can actually represent — `w`/`h`
    /// inside `1..=u16::MAX`, `x`/`y` inside the `i16` range `ConfigureNotify`
    /// transports — and changes nothing else. For a rect that is already
    /// representable the function must be the identity, because any rewrite
    /// restarts the configure ping-pong with the client.
    #[test]
    fn adopting_a_client_float_is_the_identity_for_representable_rects() {
        proptest!(|(x in i16::MIN as i32..=i16::MAX as i32,
                     y in i16::MIN as i32..=i16::MAX as i32,
                     w in 1u32..=u16::MAX as u32,
                     h in 1u32..=u16::MAX as u32)| {
            let g = Rect::new(x, y, w, h);
            prop_assert_eq!(adopt_client_float_geometry(g), g);
        });
    }

    /// The WM-side float policy is `snap_float_to_hints` → `clamp_float_geom` →
    /// `settle_to_grid`, and its output has to be a rect the workarea and the
    /// protocol both accept: never degenerate (`w`/`h >= 1`, a zero extent is
    /// `BadValue`) and never outside the workarea the clamp reserved the
    /// `2 * border_w` frame in. Both hold for every hint set a client can
    /// declare, including hostile ones (`base = i32::MIN`, `min > max`,
    /// increments larger than the workarea).
    #[test]
    fn the_wm_float_normalization_stays_inside_the_workarea() {
        proptest!(|(wa in screen_rect(), h in size_hints(), bw in 0u32..=64, g in screen_rect())| {
            let once = normalize_float_geom(g, h, wa, bw);
            prop_assert!(
                once.w >= 1 && once.h >= 1,
                "a degenerate float rect was projected: {:?} -> {:?} (hints={:?} bw={})",
                g,
                once,
                h,
                bw
            );
            prop_assert!(
                once.x >= wa.x && once.y >= wa.y,
                "a float escaped the workarea origin: {:?} -> {:?} wa={:?}",
                g,
                once,
                wa
            );
            prop_assert!(
                once.w == 1 || once.right() <= wa.right(),
                "a float escaped the workarea's right edge: {:?} -> {:?} wa={:?}",
                g,
                once,
                wa
            );
            prop_assert!(
                once.h == 1 || once.bottom() <= wa.bottom(),
                "a float escaped the workarea's bottom edge: {:?} -> {:?} wa={:?}",
                g,
                once,
                wa
            );
        });
    }

    /// `normalize_float_geom` is documented as idempotent — `f(f(x)) == f(x)` —
    /// and the float-stability argument rests on it: a float that has not moved
    /// must project to the identical rect on every arrange, or the reconciler
    /// emits a `ConfigureWindow` for a window that did not change, which is
    /// the "float that moves on its own" the policy exists to prevent.
    ///
    /// The domain includes a zero-extent rect, which is not hypothetical: a
    /// freshly managed client carries `Rect::default()` until the WM assigns a
    /// geometry, and `State::check_invariants` deliberately does not reject it
    /// ("valid intermediate states ... legitimately carry a default rect").
    ///
    /// The two ways this used to fail are pinned deterministically below
    /// (`the_clamp_and_the_min_hint_agree_on_one_size`,
    /// `the_protocol_floor_lands_on_the_client_grid`); a random hint set is a
    /// weak oracle for either, so the seeds this property shrunk to are kept in
    /// `proptest-regressions/core/layout.txt`.
    #[test]
    fn the_wm_float_normalization_is_a_fixed_point() {
        proptest!(|(wa in screen_rect(), h in size_hints(), bw in 0u32..=64, g in screen_rect())| {
            let once = normalize_float_geom(g, h, wa, bw);
            let twice = normalize_float_geom(once, h, wa, bw);
            prop_assert_eq!(
                once,
                twice,
                "the float projection is not a fixed point: {:?} -> {:?} -> {:?} (hints={:?} bw={})",
                g,
                once,
                twice,
                h,
                bw
            );
        });
    }

    /// The reported interaction, pinned: a client that publishes base / inc /
    /// min / max (xterm, foot, most GTK dialogs) inside a workarea too small for
    /// its `max` — a dock reservation, a small panel. The `2 * border_w` frame
    /// leaves 116 px of height, which is not on the client's 11 px grid, and the
    /// grid line below it (111) is under the client's own `min` of 113, so the
    /// grid and the minimum cannot both be honoured inside the workarea.
    ///
    /// The canonical answer is therefore 113: the one size under the clamp that
    /// the grid, the hard bounds and the workarea all hold at once. Keeping the
    /// clamped 116 (it is inside the workarea, which is what made it look safe)
    /// is what used to cost a second configure and a 3 px jump one arrange
    /// later, because the next call's snap rounded it onto the grid and the
    /// minimum pulled it back up: `116 -> 113 -> 113`.
    #[test]
    fn the_clamp_and_the_min_hint_agree_on_one_size() {
        let h = SizeHints {
            base_h: 12,
            inc_h: 11,
            max_h: 118,
            min_h: 113,
            valid: true,
            ..SizeHints::default()
        };
        let wa = Rect::new(0, 0, 0, 124);
        let bw = 4;
        let once = normalize_float_geom(Rect::new(0, 0, 0, 118), h, wa, bw);
        assert_eq!(once.h, 113, "the minimum is the only size left to agree on");
        assert_eq!(
            once,
            normalize_float_geom(once, h, wa, bw),
            "not a fixed point"
        );
        assert_eq!(
            snap_float_to_hints(once, h),
            once,
            "the answer must be the size the client's own correction asks for"
        );
        assert!(
            once.h + 2 * bw <= wa.h,
            "the answer stayed inside the workarea the frame was reserved from: {once:?}"
        );
        // The zero-extent width axis, clamped to the 1 px the protocol can
        // represent out of a workarea with no width at all.
        assert_eq!(once.w, 1, "a `ConfigureWindow` of 0 is BadValue");
    }

    /// The other way the same two stages could disagree: the 1 px protocol floor
    /// is not on the client's grid. A zero-extent request (the geometry a
    /// freshly managed client carries) for a client with no min and no max but
    /// an increment of 2 has no grid line at or below 1, so flooring the
    /// clamped 1 onto the grid is impossible and the 1 px floor has to be taken
    /// onto the grid instead — as 2, the line a `1` rounds to.
    ///
    /// Flooring *after* the increment round (the previous order) left the
    /// answer at 1, which the next call's snap then grew to 2: the float
    /// enlarged itself a whole increment after the first arrange.
    #[test]
    fn the_protocol_floor_lands_on_the_client_grid() {
        let h = SizeHints {
            base_w: 0,
            base_h: 0,
            inc_w: 2,
            inc_h: 2,
            valid: true,
            ..SizeHints::default()
        };
        let wa = Rect::new(0, 0, 200, 100);
        let once = normalize_float_geom(Rect::new(0, 0, 0, 0), h, wa, 0);
        assert_eq!((once.w, once.h), (2, 2), "the floor must land on the grid");
        assert_eq!(
            once,
            normalize_float_geom(once, h, wa, 0),
            "not a fixed point"
        );
        assert_eq!(snap_float_to_hints(once, h), once);
    }

    /// `float_client_authority` is the seal that ends the configure ping-pong:
    /// while it is set the WM adopted the client's own rect, so `arrange` must
    /// project that rect back with only protocol-level sanity applied — never
    /// re-normalizing it against the workarea and the hint grid, which is what
    /// makes a float "jump around by itself". Without the seal the WM is the
    /// authority again, and the same normalization applies; the placement also
    /// reports the *client's* border width, so a `Rule::border_w` override
    /// takes effect for floats.
    #[test]
    fn a_sealed_float_is_projected_back_verbatim() {
        proptest!(|(wa in screen_rect(), geom in screen_rect(), h in size_hints())| {
            let mut state = State::new();
            state.monitors.push(Monitor::new(wa, 2));
            state.monitors[0].workspaces[0].floats.push(7);
            let mut c = Client::new(7, 0, ViewId::new(0));
            c.geom = geom;
            c.hints = h;
            c.flags.set(WinFlags::FLOAT);
            c.border_w = 3;
            c.float_client_authority = true;
            state.add_client(c);

            let p = project(&state, &Cfg::default());
            prop_assert_eq!(p.len(), 1);
            prop_assert_eq!(p[0].0, 7);
            prop_assert_eq!(p[0].2, 3, "a float reports its own border width");
            prop_assert_eq!(
                p[0].1,
                adopt_client_float_geometry(geom),
                "a sealed float must be projected back as adopted, not re-normalized"
            );

            // Releasing the seal hands the authority back to the WM, which
            // normalizes the same rect against the workarea and the hints.
            state.clients.get_mut(&7).unwrap().float_client_authority = false;
            let q = project(&state, &Cfg::default());
            prop_assert_eq!(
                q[0].1,
                normalize_float_geom(geom, h, wa, 3),
                "an unsealed float must go through the WM's normalization"
            );
        });
    }
}

/// Cross-monitor float geometry.
///
/// `normalize_float_geom` is pure over `(geom, hints, workarea, border_w)` and
/// `clamp_float_geom` pins `g.x` into `[wa.x, wa.x + wa.w]`, so a float's
/// projection is bounded by the workarea it was handed and is blind to every
/// other monitor. The monitor-level contract that follows is what a genuine
/// cross-monitor bug would break, and it is deliberately stated on placements
/// rather than on the projection function so the tests are not the
/// implementation's own oracle:
///
/// * a float's placement for monitor `M` is inside `monitors[M].workarea`,
///   even when the geometry the model holds lies far outside it;
/// * that placement does not depend on any other monitor's screen, so no
///   neighbour's origin can drag a float across;
/// * moving a float to another monitor is a *state transition*: it re-settles
///   the client's own geometry into the destination workarea, so the record and
///   the placement agree afterwards.
#[cfg(test)]
mod cross_monitor_float {
    use crate::core::commands::{Command, MoveWindowToMonitor};
    use crate::core::layout::{arrange, Placements, RibbonScratch};
    use crate::types::{Client, Dir, LayoutKind, Monitor, Rect, State, ViewId, WinFlags, WindowId};
    use maverick_core::config::LayoutConfig as Cfg;
    use proptest::prelude::*;

    /// Run a full `arrange` for `mon_idx` and return the rects it produced.
    fn arrange_for(state: &State, mon_idx: usize) -> Placements {
        let mut out = Placements::default();
        arrange(
            state,
            mon_idx,
            &Cfg::default(),
            &mut out,
            &mut RibbonScratch::default(),
        );
        out
    }

    fn rect_of(placements: &Placements, win: WindowId) -> Option<Rect> {
        placements.iter().find(|p| p.0 == win).map(|p| p.1)
    }

    fn inside(r: Rect, wa: Rect) -> bool {
        r.x >= wa.x
            && r.y >= wa.y
            && r.x + r.w as i32 <= wa.x + wa.w as i32
            && r.y + r.h as i32 <= wa.y + wa.h as i32
    }

    /// Two side-by-side monitors with one float placed on the first.
    ///
    /// `geom` is what the model records, deliberately placed *outside* the
    /// first monitor's workarea so the clamp has real work to do.
    fn two_monitors_with_float(geom: Rect) -> State {
        let mut state = State::new();
        for screen in [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)] {
            let mut mon = Monitor::new(screen, 1);
            mon.workspaces[0].layout = LayoutKind::Column;
            state.monitors.push(mon);
        }
        let mut c = Client::new(7, 0, ViewId::new(0));
        c.geom = geom;
        c.saved_geom = geom;
        c.flags.set(WinFlags::FLOAT);
        state.add_client(c);
        state.monitors[0].workspaces[0].floats.push(7);
        state.monitors[0].focus_stack.push(7);
        state.monitors[0].focused = Some(7);
        state.sel_mon = 0;
        state
    }

    /// A float whose recorded geometry lies entirely outside its own monitor is
    /// clamped into that monitor's workarea — and into *that* one, even though a
    /// second monitor sits immediately to its right with a reachable origin.
    ///
    /// This is the case that was previously misread as a cross-monitor
    /// re-anchoring: the coordinate moved to the workarea's left edge because
    /// the clamp bounds `g.x` by `wa.x`, not because another monitor was
    /// consulted. The monitor never changed here either.
    #[test]
    fn a_float_lands_in_its_own_monitor_workarea_not_a_neighbours() {
        // x/y sit inside the *right* monitor's workarea, which is the trap: the
        // float's own monitor must still win.
        let state = two_monitors_with_float(Rect::new(2000, 300, 300, 200));
        assert_eq!(
            state.clients[&7].monitor, 0,
            "the fixture must start on the left monitor"
        );
        let placed = rect_of(&arrange_for(&state, 0), 7).expect("the float is placed");
        let wa = state.monitors[0].workarea;
        assert!(
            inside(placed, wa),
            "a float on monitor 0 was placed outside its own workarea: {placed:?} not in {wa:?}"
        );
        assert!(
            state.monitors[1]
                .workspaces
                .iter()
                .all(|ws| ws.floats.is_empty()),
            "the float must not appear on the monitor it does not belong to"
        );
        assert!(
            rect_of(&arrange_for(&state, 1), 7).is_none(),
            "arranging monitor 1 must not produce a placement for monitor 0's float"
        );
    }

    /// A float that already fits its monitor keeps its position. This is the
    /// case that separates the clamp from a re-anchor: an implementation that
    /// pinned every float to the workarea origin would pass the
    /// out-of-workarea case above (the clamp lands on the origin there anyway)
    /// and fail only here, so both directions of the contract are pinned.
    #[test]
    fn a_float_inside_its_workarea_keeps_its_position() {
        let state = two_monitors_with_float(Rect::new(400, 300, 300, 200));
        let placed = rect_of(&arrange_for(&state, 0), 7).expect("the float is placed");
        let wa = state.monitors[0].workarea;
        assert!(
            inside(placed, wa),
            "a fitting float was placed outside its workarea: {placed:?} not in {wa:?}"
        );
        assert_ne!(
            placed.x, wa.x,
            "a float at x=400 was re-anchored to the workarea origin x={}",
            wa.x
        );
        assert_ne!(
            placed.y, wa.y,
            "a float at y=300 was re-anchored to the workarea origin y={}",
            wa.y
        );
    }

    /// The placement produced for one monitor does not depend on where the other
    /// monitor is. A neighbour's origin can therefore never drag a float across,
    /// which is the whole of the cross-monitor contract on the projection side.
    #[test]
    fn a_neighbouring_monitor_cannot_move_another_monitors_float() {
        // The float's own monitor is fixed at (0, 0, 1920, 1080) throughout; only
        // the neighbour varies — origin, size, a negative origin, and one far
        // away. The left monitor's placement must not move.
        let reference = {
            let base = two_monitors_with_float(Rect::new(2000, 300, 300, 200));
            rect_of(&arrange_for(&base, 0), 7).expect("placed")
        };
        for right in [
            Rect::new(1920, 0, 1920, 1080),
            Rect::new(0, 0, 640, 480),
            Rect::new(-2560, 300, 1280, 1024),
            Rect::new(11_000, -700, 400, 300),
        ] {
            let mut moved = two_monitors_with_float(Rect::new(2000, 300, 300, 200));
            moved.monitors[1] = Monitor::new(right, 1);
            moved.monitors[1].workspaces[0].layout = LayoutKind::Column;
            assert_eq!(
                rect_of(&arrange_for(&moved, 0), 7),
                Some(reference),
                "monitor 1's screen {right:?} changed monitor 0's float placement"
            );
        }
    }

    /// Moving a float to another monitor is a state transition, not a
    /// projection: the client's own record is re-settled into the destination
    /// workarea, so what the model records and what gets placed agree. The
    /// projection alone never performs this ownership change.
    #[test]
    fn moving_a_float_between_monitors_resettles_the_record() {
        let mut state = two_monitors_with_float(Rect::new(200, 200, 300, 200));
        let before = state.clients[&7].geom;
        assert_eq!(state.clients[&7].monitor, 0);

        let report = MoveWindowToMonitor(7, Dir::Right)
            .execute(&mut state, &crate::config::Cfg::default().domain());
        assert!(
            !report.effects.is_empty(),
            "the move must be reported as work done"
        );
        let after = state.clients[&7].geom;
        assert_eq!(state.clients[&7].monitor, 1, "ownership follows the move");
        assert_ne!(
            before, after,
            "the destination workarea must re-settle the float"
        );
        let wa = state.monitors[1].workarea;
        assert!(
            inside(after, wa),
            "the re-settled rect {after:?} is outside the destination workarea {wa:?}"
        );
        assert_eq!(
            rect_of(&arrange_for(&state, 1), 7),
            Some(after),
            "the placement must match the record the transition wrote"
        );
        assert!(
            state.monitors[0]
                .workspaces
                .iter()
                .all(|ws| ws.floats.is_empty()),
            "the float must not stay on the monitor it left"
        );
    }

    fn arb_monitor_screen() -> impl Strategy<Value = Rect> {
        (-3840i32..7680, -2160i32..4320, 320u32..5120, 240u32..2880)
            .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
    }

    fn arb_float_geom() -> impl Strategy<Value = Rect> {
        (-7680i32..15360, -4320i32..8640, 1u32..5120, 1u32..2880)
            .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
    }

    // Across arbitrary monitor layouts — overlapping, negative origins,
    // different sizes and orders — a float's placement for its own monitor is
    // always inside that monitor's workarea, whatever geometry the record
    // holds. The workarea is the bound because that is what `clamp_float_geom`
    // clamps against; the point of the property is that no *other* monitor's
    // geometry can take part in the decision.
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn every_float_lands_inside_its_own_monitor_workarea(
            home in arb_monitor_screen(),
            other in arb_monitor_screen(),
            geom in arb_float_geom(),
        ) {
            let mut state = State::new();
            for screen in [home, other] {
                let mut mon = Monitor::new(screen, 1);
                mon.workspaces[0].layout = LayoutKind::Column;
                state.monitors.push(mon);
            }
            let mut c = Client::new(7, 0, ViewId::new(0));
            c.geom = geom;
            c.saved_geom = geom;
            c.flags.set(WinFlags::FLOAT);
            state.add_client(c);
            state.monitors[0].workspaces[0].floats.push(7);
            state.monitors[0].focus_stack.push(7);
            state.monitors[0].focused = Some(7);

            let placed = rect_of(&arrange_for(&state, 0), 7).expect("the float is placed");
            let wa = state.monitors[0].workarea;
            prop_assert!(
                inside(placed, wa),
                "float {:?} was placed at {:?}, outside monitor 0's workarea {:?} (other monitor {:?})",
                geom, placed, wa, other
            );
            prop_assert!(
                rect_of(&arrange_for(&state, 1), 7).is_none(),
                "monitor 1 produced a placement for monitor 0's float"
            );
        }
    }
}
