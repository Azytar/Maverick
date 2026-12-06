//! Pure domain model — authoritative logical state for placement, focus,
//! workspace membership, layout geometry, floats, cameras, and reservations.
//!
//! Everything here is `std`-only, `unsafe`-free, and deterministic: no X11,
//! no GL, no layout implementation, and no config types. That is what keeps
//! every transition testable without an X server or a GPU. Predicates that
//! genuinely need the layout live in the `maverick` crate behind
//! `StateExt` (e.g. the covering-fullscreen window) rather than here.
//!
//! # Ownership
//!
//! - Core owns `State` and all logical placement (`Client`, `Monitor`,
//!   `Workspace`, `Column`, `Camera`, `ReservedRegion`). The backend mirrors
//!   X11 state into the core and applies `Client::geom` via `ConfigureWindow`.
//!   Neither mutates `State` outside the command pipeline.
//! - `Client::geom` is WM-authoritative for floating windows and is the
//!   projected result of arrangement for tiled ones; `Client::saved_geom` and
//!   `FullscreenSnapshot` are transition stores, not the current geometry.
//!   `Monitor::workarea` is always derived from `Monitor::screen` minus
//!   `ReservedArea` (see `Monitor::recalc_geometry`).
//! - [`WindowId`] is backend-agnostic (`u32`) and stable for the lifetime of a
//!   managed window.
//!
//! # Invariants
//!
//! Checked by [`State::check_invariants`], which `State::assert_invariants`
//! runs after every transition in debug builds; see the crate docs for the
//! full list.

use std::collections::HashMap;

pub mod restart;
mod action;
mod camera;
mod client;
mod column;
mod geometry;
mod identity;
mod monitor;
mod state;
mod view;

pub use action::*;
pub use camera::*;
pub use client::*;
pub use column::*;
pub use geometry::*;
pub use identity::*;
pub use monitor::*;
pub use state::*;
pub use view::*;
