//! Independent observations of the X server.
//!
//! Nothing here asks the window manager to explain itself: stacking comes from
//! `QueryTree`, focus from `GetInputFocus`, geometry from `GetGeometry`, and
//! published state from root-window properties. A scenario compares those
//! sources, so a wrong internal expectation cannot make a test pass.

use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, GetGeometryReply, MapState, Window};

use super::client::{atom, TestResult};
use super::Connection;

/// One consistent look at the server's window state.
#[derive(Debug)]
pub struct StackSnapshot {
    /// Root children in server order, bottom to top.
    pub real: Vec<Window>,
    /// `_NET_CLIENT_LIST`.
    pub managed: Vec<Window>,
    /// `_NET_CLIENT_LIST_STACKING`.
    pub published: Vec<Window>,
    /// `_NET_ACTIVE_WINDOW`, when published.
    pub active: Option<Window>,
    /// `GetInputFocus`.
    pub focus: Window,
    /// `real` filtered to managed windows plus the caller's dock.
    pub expected_stack: Vec<Window>,
}

impl StackSnapshot {
    /// Whether the published stacking order matches the server's real order.
    pub fn consistent(&self) -> bool {
        self.expected_stack == self.published
    }

    /// Position in the real stack, bottom is 0.
    pub fn position(&self, window: Window) -> Option<usize> {
        self.real.iter().position(|candidate| *candidate == window)
    }

    /// Whether `a` is above `b`, from the real stack.
    pub fn above(&self, a: Window, b: Window) -> Option<bool> {
        Some(self.position(a)? > self.position(b)?)
    }
}

/// Snapshot the root window. `dock` is included in the expected stack because
/// docks appear in the real tree but not in `_NET_CLIENT_LIST`.
pub fn snapshot(
    connection: &Connection,
    root: Window,
    dock: Option<Window>,
) -> TestResult<StackSnapshot> {
    let real = connection.query_tree(root)?.reply()?.children;
    let managed = property_windows(connection, root, b"_NET_CLIENT_LIST")?;
    let published = property_windows(connection, root, b"_NET_CLIENT_LIST_STACKING")?;
    let active = property_windows(connection, root, b"_NET_ACTIVE_WINDOW")?
        .into_iter()
        .next();
    let focus = connection.get_input_focus()?.reply()?.focus;
    let expected_stack = real
        .iter()
        .copied()
        .filter(|candidate| managed.contains(candidate) || Some(*candidate) == dock)
        .collect();
    Ok(StackSnapshot {
        real,
        managed,
        published,
        active,
        focus,
        expected_stack,
    })
}

/// Whether the root publishes a supporting window manager.
pub fn wm_present(connection: &Connection, root: Window) -> TestResult<bool> {
    Ok(!property_windows(connection, root, b"_NET_SUPPORTING_WM_CHECK")?.is_empty())
}

/// A window's geometry.
pub fn geometry(connection: &Connection, window: Window) -> TestResult<GetGeometryReply> {
    Ok(connection.get_geometry(window)?.reply()?)
}

/// Whether a window is currently viewable.
pub fn mapped(connection: &Connection, window: Window) -> TestResult<bool> {
    Ok(connection.get_window_attributes(window)?.reply()?.map_state == MapState::VIEWABLE)
}

/// Whether the server still knows the window (false after `BadWindow`).
pub fn exists(connection: &Connection, window: Window) -> TestResult<bool> {
    Ok(connection.get_window_attributes(window)?.reply().is_ok())
}

/// `_NET_WM_STATE` atoms on a window.
pub fn state_atoms(connection: &Connection, window: Window) -> TestResult<Vec<Atom>> {
    property_atoms(connection, window, b"_NET_WM_STATE")
}

/// `_NET_WM_DESKTOP` for a window, when set.
pub fn window_desktop(connection: &Connection, window: Window) -> TestResult<Option<u32>> {
    Ok(property_cardinals(connection, window, b"_NET_WM_DESKTOP")?
        .into_iter()
        .next())
}

/// `_NET_CURRENT_DESKTOP` on the root.
pub fn current_desktop(connection: &Connection, root: Window) -> TestResult<Option<u32>> {
    Ok(
        property_cardinals(connection, root, b"_NET_CURRENT_DESKTOP")?
            .into_iter()
            .next(),
    )
}

/// Read a `WINDOW` property.
pub fn property_windows(
    connection: &Connection,
    window: Window,
    name: &[u8],
) -> TestResult<Vec<Window>> {
    let property = atom(connection, name)?;
    let reply = connection
        .get_property(false, window, property, AtomEnum::WINDOW, 0, 4096)?
        .reply()?;
    Ok(reply
        .value32()
        .map(|values| values.collect())
        .unwrap_or_default())
}

/// Read an `ATOM` property.
pub fn property_atoms(
    connection: &Connection,
    window: Window,
    name: &[u8],
) -> TestResult<Vec<Atom>> {
    let property = atom(connection, name)?;
    let reply = connection
        .get_property(false, window, property, AtomEnum::ATOM, 0, 4096)?
        .reply()?;
    Ok(reply
        .value32()
        .map(|values| values.collect())
        .unwrap_or_default())
}

/// Read a `CARDINAL` property.
pub fn property_cardinals(
    connection: &Connection,
    window: Window,
    name: &[u8],
) -> TestResult<Vec<u32>> {
    let property = atom(connection, name)?;
    let reply = connection
        .get_property(false, window, property, AtomEnum::CARDINAL, 0, 4096)?
        .reply()?;
    Ok(reply
        .value32()
        .map(|values| values.collect())
        .unwrap_or_default())
}
