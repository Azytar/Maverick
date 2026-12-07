//! Typed command surface for Maverick.
//!
//! What owns: the `Command` trait (`&mut State, &DomainConfig` → `CommandReport`)
//! plus every typed command (`FocusDirection`, `MoveWindow`, `ToggleFullscreen`,
//! `ToggleMaximize`, `RestoreLayout`, `GrowColumn`, `ViewportZoom`, `PageSnap`, …) and the pure
//! helpers they share (`apply_fullscreen_topology`, `apply_maximize`,
//! `decide_manage_focus`, `reconcile_pending_focus_after_transition`).
//!
//! Exposes: `Command`, the single mutation entry point for `Engine::execute`,
//! and the shared focus/overlay helpers used by both the keyboard and the EWMH
//! paths.
//!
//! Leaves to others: X11/GL execution (the backend drains the returned
//! `Effect`s in order), `layout::arrange` geometry, `present::present_into`
//! overlays, and `EventBus` dispatch.
//!
//! # The purity contract
//!
//! Every command is a pure transformation over `State`/`DomainConfig`:
//!
//! - It performs no I/O, makes no X11 round trip, and never reads the wall
//!   clock. Anything that must happen outside the process is *returned* as an
//!   ordered `Vec<Effect>` for the backend to apply, never performed inline.
//! - It returns at most one `Event` naming the domain fact it represents (see
//!   `core::event`). A command knows its own event, never its consumers; the
//!   backend, IPC hub, bars, hooks and tests all subscribe to the `Engine`'s
//!   `EventBus`.
//!
//! This is what makes the reducer testable at all: tests assert on the returned
//! `Effect` list with no X server and no timing. It also means
//! the returned order *is* the contract — the backend applies effects in
//! sequence, so `MarkRestack` before `ArrangeMonitor` when stacking changed and
//! `SetFullscreen`/`SetMaximized` after the arrange that the new presentation
//! state implies.
//!
//! The `pending_focus` safety net (`reconcile_pending_focus_after_transition`)
//! is the centralized post-condition check that `Engine::execute` and
//! `execute_batch` run after every command, before the debug-only
//! `assert_invariants`.

pub use maverick_core::commands::*;
