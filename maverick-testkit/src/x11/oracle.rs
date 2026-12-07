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

/// Whether the root publishes a live supporting window manager.
///
/// EWMH 1.4 §WM Attributes requires the root's `_NET_SUPPORTING_WM_CHECK` to
/// name a child window that carries the same property pointing at itself.
/// The root property can outlive its window: a window manager that exits just
/// after flushing its teardown leaves the property set while the server has
/// already destroyed the child, so a non-empty value alone does not prove a
/// window manager is running. The child must exist *and* self-reference.
pub fn wm_present(connection: &Connection, root: Window) -> TestResult<bool> {
    for check in property_windows(connection, root, b"_NET_SUPPORTING_WM_CHECK")? {
        if !exists(connection, check)? {
            continue;
        }
        if property_windows(connection, check, b"_NET_SUPPORTING_WM_CHECK")?.contains(&check) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Per-window facts that a restart, reload or differential run must preserve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowFacts {
    /// The client window.
    pub id: Window,
    /// `_NET_WM_DESKTOP`, when published.
    pub desktop: Option<u32>,
    /// `_NET_WM_STATE` atoms, sorted for a stable comparison.
    pub state: Vec<Atom>,
    /// `(x, y, width, height, border_width)` from `GetGeometry`.
    pub geometry: (i16, i16, u16, u16, u16),
}

/// The session state an external observer can see: membership, order, focus
/// and per-window presentation. Internal caches are deliberately excluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    /// `_NET_CLIENT_LIST`.
    pub clients: Vec<Window>,
    /// `_NET_CLIENT_LIST_STACKING`.
    pub stacking: Vec<Window>,
    /// `_NET_ACTIVE_WINDOW`.
    pub active: Option<Window>,
    /// `GetInputFocus`.
    pub focus: Window,
    /// `_NET_CURRENT_DESKTOP`.
    pub current_desktop: Option<u32>,
    /// `_NET_NUMBER_OF_DESKTOPS`.
    pub desktop_count: Option<u32>,
    /// Facts for each window in client-list order.
    pub windows: Vec<WindowFacts>,
}

impl SessionSnapshot {
    /// Human-readable differences against an earlier snapshot.
    ///
    /// Returns one line per divergence so a failure names the observable that
    /// changed instead of only "snapshots differ".
    pub fn differences(&self, other: &Self) -> Vec<String> {
        let mut differences = Vec::new();
        if self.clients != other.clients {
            differences.push(format!(
                "client list: {:?} -> {:?}",
                self.clients, other.clients
            ));
        }
        if self.stacking != other.stacking {
            differences.push(format!(
                "stacking: {:?} -> {:?}",
                self.stacking, other.stacking
            ));
        }
        if self.active != other.active {
            differences.push(format!("active: {:?} -> {:?}", self.active, other.active));
        }
        if self.focus != other.focus {
            differences.push(format!("focus: {:?} -> {:?}", self.focus, other.focus));
        }
        if self.current_desktop != other.current_desktop {
            differences.push(format!(
                "current desktop: {:?} -> {:?}",
                self.current_desktop, other.current_desktop
            ));
        }
        if self.desktop_count != other.desktop_count {
            differences.push(format!(
                "desktop count: {:?} -> {:?}",
                self.desktop_count, other.desktop_count
            ));
        }
        for (before, after) in self.windows.iter().zip(&other.windows) {
            if before != after {
                differences.push(format!("window {before:?} -> {after:?}"));
            }
        }
        if self.windows.len() != other.windows.len() {
            differences.push(format!(
                "window count: {} -> {}",
                self.windows.len(),
                other.windows.len()
            ));
        }
        differences
    }
}

/// Capture the observable session state.
pub fn session_snapshot(connection: &Connection, root: Window) -> TestResult<SessionSnapshot> {
    let clients = property_windows(connection, root, b"_NET_CLIENT_LIST")?;
    let stacking = property_windows(connection, root, b"_NET_CLIENT_LIST_STACKING")?;
    let active = property_windows(connection, root, b"_NET_ACTIVE_WINDOW")?
        .into_iter()
        .next();
    let desktop = current_desktop(connection, root)?;
    let desktop_count = property_cardinals(connection, root, b"_NET_NUMBER_OF_DESKTOPS")?
        .into_iter()
        .next();
    let focus = connection.get_input_focus()?.reply()?.focus;
    let mut windows = Vec::with_capacity(clients.len());
    for id in &clients {
        let mut state = state_atoms(connection, *id)?;
        state.sort_unstable();
        let reply = geometry(connection, *id)?;
        windows.push(WindowFacts {
            id: *id,
            desktop: window_desktop(connection, *id)?,
            state,
            geometry: (
                reply.x,
                reply.y,
                reply.width,
                reply.height,
                reply.border_width,
            ),
        });
    }
    Ok(SessionSnapshot {
        clients,
        stacking,
        active,
        focus,
        current_desktop: desktop,
        desktop_count,
        windows,
    })
}

/// The string name of an interned atom.
///
/// Atom numbers are per-server, so a differential comparison must key on
/// names, never on the numeric values two servers happened to assign.
pub fn atom_name(connection: &Connection, atom: Atom) -> TestResult<String> {
    Ok(String::from_utf8_lossy(&connection.get_atom_name(atom)?.reply()?.name).into_owned())
}

/// The real X input focus.
pub fn focus(connection: &Connection) -> TestResult<Window> {
    Ok(connection.get_input_focus()?.reply()?.focus)
}

/// `_NET_ACTIVE_WINDOW`, when published.
pub fn active_window(connection: &Connection, root: Window) -> TestResult<Option<Window>> {
    Ok(property_windows(connection, root, b"_NET_ACTIVE_WINDOW")?
        .into_iter()
        .next())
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

/// `_NET_NUMBER_OF_DESKTOPS`, when published.
pub fn desktop_count(connection: &Connection, root: Window) -> TestResult<Option<u32>> {
    Ok(
        property_cardinals(connection, root, b"_NET_NUMBER_OF_DESKTOPS")?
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
