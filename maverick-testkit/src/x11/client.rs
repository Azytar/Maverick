//! Minimal native X11 client operations used by the scenarios.
//!
//! This is not a general client framework: each helper exists because a
//! stacking or lifecycle scenario needs it.

use std::error::Error;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, CreateWindowAux,
    EventMask, ImageFormat, InputFocus, PropMode, Window, WindowClass, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;

use super::Connection;

/// Test-side result; scenarios compose X11 and assertion errors freely.
pub type TestResult<T> = Result<T, Box<dyn Error>>;

/// A window to create for a scenario.
#[derive(Clone, Debug)]
pub struct ClientSpec {
    /// Left edge.
    pub x: i16,
    /// Top edge.
    pub y: i16,
    /// Width.
    pub width: u16,
    /// Height.
    pub height: u16,
    /// Border width.
    pub border_width: u16,
    /// Background pixel.
    pub background: u32,
    /// Border pixel.
    pub border: u32,
    /// Pre-set `_NET_WM_STATE_FULLSCREEN` before mapping.
    pub initial_fullscreen: bool,
    /// ICCCM transient parent.
    pub transient_for: Option<Window>,
    /// Map immediately after creation.
    pub map: bool,
}

impl Default for ClientSpec {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
            border_width: 0,
            background: 0x00ff_ffff,
            border: 0,
            initial_fullscreen: false,
            transient_for: None,
            map: true,
        }
    }
}

/// Intern `name` on this connection.
pub fn atom(connection: &Connection, name: &[u8]) -> TestResult<Atom> {
    Ok(connection.intern_atom(false, name)?.reply()?.atom)
}

/// A reply barrier: the server has processed everything sent before this.
pub fn round_trip(connection: &Connection) -> TestResult<()> {
    connection.get_input_focus()?.reply()?;
    Ok(())
}

/// Create a managed-looking client window and optionally map it.
pub fn create_client(
    connection: &Connection,
    root: Window,
    spec: &ClientSpec,
) -> TestResult<Window> {
    let window = connection.generate_id()?;
    let aux = CreateWindowAux::new()
        .background_pixel(spec.background)
        .border_pixel(spec.border)
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE | EventMask::EXPOSURE);
    connection
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            spec.x,
            spec.y,
            spec.width,
            spec.height,
            spec.border_width,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &aux,
        )?
        .check()?;
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"stage11\0stage11\0",
        )?
        .check()?;
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"stacking-probe",
        )?
        .check()?;
    if let Some(parent) = spec.transient_for {
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[parent],
            )?
            .check()?;
    }
    if spec.initial_fullscreen {
        let fullscreen = atom(connection, b"_NET_WM_STATE_FULLSCREEN")?;
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                atom(connection, b"_NET_WM_STATE")?,
                AtomEnum::ATOM,
                &[fullscreen],
            )?
            .check()?;
    }
    if spec.map {
        connection.map_window(window)?.check()?;
    }
    round_trip(connection)?;
    Ok(window)
}

/// Create and map a dock with a top strut.
pub fn create_dock(
    connection: &Connection,
    root: Window,
    width: u16,
    height: u16,
) -> TestResult<Window> {
    let window = connection.generate_id()?;
    let aux = CreateWindowAux::new()
        .background_pixel(0x00ff_0000)
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE);
    connection
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &aux,
        )?
        .check()?;
    let dock = atom(connection, b"_NET_WM_WINDOW_TYPE_DOCK")?;
    connection
        .change_property32(
            PropMode::REPLACE,
            window,
            atom(connection, b"_NET_WM_WINDOW_TYPE")?,
            AtomEnum::ATOM,
            &[dock],
        )?
        .check()?;
    let strut = [
        0,
        0,
        u32::from(height),
        0,
        0,
        0,
        0,
        0,
        0,
        u32::from(width.saturating_sub(1)),
        0,
        0,
    ];
    connection
        .change_property32(
            PropMode::REPLACE,
            window,
            atom(connection, b"_NET_WM_STRUT_PARTIAL")?,
            AtomEnum::CARDINAL,
            &strut,
        )?
        .check()?;
    connection.map_window(window)?.check()?;
    round_trip(connection)?;
    Ok(window)
}

/// Map, unmap or destroy a window.
pub fn map(connection: &Connection, window: Window) -> TestResult<()> {
    connection.map_window(window)?.check()?;
    round_trip(connection)
}

/// Unmap a window.
pub fn unmap(connection: &Connection, window: Window) -> TestResult<()> {
    connection.unmap_window(window)?.check()?;
    round_trip(connection)
}

/// Destroy a window.
pub fn destroy(connection: &Connection, window: Window) -> TestResult<()> {
    connection.destroy_window(window)?.check()?;
    round_trip(connection)
}

/// Move and resize a window.
pub fn configure(
    connection: &Connection,
    window: Window,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> TestResult<()> {
    connection
        .configure_window(
            window,
            &ConfigureWindowAux::new()
                .x(x)
                .y(y)
                .width(width)
                .height(height),
        )?
        .check()?;
    round_trip(connection)
}

/// Set input focus directly, bypassing the window manager.
pub fn set_input_focus(connection: &Connection, window: Window) -> TestResult<()> {
    connection.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?;
    round_trip(connection)
}

/// Ask the window manager to activate `window` (EWMH source indication 1).
pub fn send_active_window(connection: &Connection, root: Window, window: Window) -> TestResult<()> {
    let message = atom(connection, b"_NET_ACTIVE_WINDOW")?;
    send_client_message(connection, root, window, message, [1, 0, 0, 0, 0])
}

/// Ask the window manager to close `window` through `_NET_CLOSE_WINDOW`.
///
/// The WM decides between `WM_DELETE_WINDOW` and `KillClient` from the window's
/// current `WM_PROTOCOLS`, which is exactly what a dynamic-protocol scenario
/// needs to observe.
pub fn send_close_window(connection: &Connection, root: Window, window: Window) -> TestResult<()> {
    let message = atom(connection, b"_NET_CLOSE_WINDOW")?;
    send_client_message(connection, root, window, message, [0, 1, 0, 0, 0])
}

/// Send an EWMH `_NET_WM_STATE` request for `first` (and optionally `second`).
pub fn send_wm_state(
    connection: &Connection,
    root: Window,
    window: Window,
    action: u32,
    first: Atom,
    second: Option<Atom>,
) -> TestResult<()> {
    let message = atom(connection, b"_NET_WM_STATE")?;
    send_client_message(
        connection,
        root,
        window,
        message,
        [action, first, second.unwrap_or(0), 1, 0],
    )
}

/// Replace `_NET_WM_STATE` on `window` directly.
pub fn set_wm_state(connection: &Connection, window: Window, states: &[Atom]) -> TestResult<()> {
    connection
        .change_property32(
            PropMode::REPLACE,
            window,
            atom(connection, b"_NET_WM_STATE")?,
            AtomEnum::ATOM,
            states,
        )?
        .check()?;
    round_trip(connection)
}

fn send_client_message(
    connection: &Connection,
    root: Window,
    window: Window,
    message: Atom,
    data: [u32; 5],
) -> TestResult<()> {
    let event = ClientMessageEvent::new(32, window, message, data);
    connection
        .send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )?
        .check()?;
    round_trip(connection)
}

/// The keycode whose primary keysym is `keysym`, per the server's keymap.
pub fn keycode_for_keysym(connection: &Connection, keysym: u32) -> TestResult<u8> {
    let setup = connection.setup();
    let mapping = connection
        .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)?
        .reply()?;
    let per_keycode = usize::from(mapping.keysyms_per_keycode);
    let index = mapping
        .keysyms
        .chunks(per_keycode)
        .position(|symbols| symbols.first() == Some(&keysym))
        .ok_or("keysym is absent from the Xvfb keymap")?;
    Ok(setup.min_keycode + u8::try_from(index)?)
}

/// The server's current core modifier mask, read from `QueryPointer`.
///
/// The pointer reply carries the keyboard modifier state, so this works even
/// while another client holds an active keyboard grab (unlike an XKB state
/// query, which the server refuses with `BadAccess` during a grab).
pub fn modifier_mask(connection: &Connection, root: Window) -> TestResult<u16> {
    Ok(u16::from(connection.query_pointer(root)?.reply()?.mask))
}

/// Whether this connection can grab `mask`+`keycode` on `root`.
///
/// `false` means another client already owns the combination, which is how a
/// scenario proves the window manager installed its passive grab instead of
/// assuming it did.
pub fn can_grab_key(
    connection: &Connection,
    root: Window,
    keycode: u8,
    mask: u16,
) -> TestResult<bool> {
    use x11rb::protocol::xproto::{GrabMode, ModMask};
    let modifiers = ModMask::from(mask);
    let result = connection
        .grab_key(
            true,
            root,
            modifiers,
            keycode,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )?
        .check();
    match result {
        Ok(()) => {
            connection.ungrab_key(keycode, root, modifiers)?.check()?;
            Ok(true)
        }
        Err(x11rb::errors::ReplyError::X11Error(error))
            if error.error_kind == x11rb::protocol::ErrorKind::Access =>
        {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

/// Press and release a keysym chord through XTEST.
///
/// The caller decides how long to wait for the effect; this helper does not
/// sleep, because the window manager's debounce is observable state, not a
/// reason for an arbitrary delay.
pub fn chord(connection: &Connection, keysyms: &[u32]) -> TestResult<()> {
    let mut codes = Vec::with_capacity(keysyms.len());
    for keysym in keysyms {
        codes.push(keycode_for_keysym(connection, *keysym)?);
    }
    for code in &codes {
        connection
            .xtest_fake_input(KEY_PRESS_EVENT, *code, 0, x11rb::NONE, 0, 0, 0)?
            .check()?;
    }
    for code in codes.iter().rev() {
        connection
            .xtest_fake_input(KEY_RELEASE_EVENT, *code, 0, x11rb::NONE, 0, 0, 0)?
            .check()?;
    }
    connection.flush()?;
    Ok(())
}

/// Set `WM_HINTS` with the ICCCM `InputHint` bit and `input` value.
///
/// `None` writes hints without the `InputHint` bit, which ICCCM treats as the
/// focusable default; it is not the same as `Some(false)`.
pub fn declare_input(
    connection: &Connection,
    window: Window,
    input: Option<bool>,
) -> TestResult<()> {
    use x11rb::properties::WmHints;
    WmHints {
        input,
        ..WmHints::default()
    }
    .set(connection, window)?
    .check()?;
    round_trip(connection)
}

/// Delete the whole `WM_HINTS` property.
pub fn delete_wm_hints(connection: &Connection, window: Window) -> TestResult<()> {
    connection
        .delete_property(window, AtomEnum::WM_HINTS.into())?
        .check()?;
    round_trip(connection)
}

/// Replace `WM_PROTOCOLS` with the named protocols (for example
/// `WM_TAKE_FOCUS`, `WM_DELETE_WINDOW`).
pub fn set_wm_protocols(
    connection: &Connection,
    window: Window,
    protocols: &[&[u8]],
) -> TestResult<()> {
    let atoms = protocols
        .iter()
        .map(|name| atom(connection, name))
        .collect::<TestResult<Vec<_>>>()?;
    let protocols = atom(connection, b"WM_PROTOCOLS")?;
    connection
        .change_property32(PropMode::REPLACE, window, protocols, AtomEnum::ATOM, &atoms)?
        .check()?;
    round_trip(connection)
}

/// Select `mask` on `window` for this connection only (other clients keep
/// their own masks).
pub fn select_events(connection: &Connection, window: Window, mask: EventMask) -> TestResult<()> {
    use x11rb::protocol::xproto::ChangeWindowAttributesAux;
    connection
        .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask))?
        .check()?;
    round_trip(connection)
}

/// Every event already queued on this connection, without blocking.
pub fn drain_events(connection: &Connection) -> TestResult<Vec<x11rb::protocol::Event>> {
    let mut events = Vec::new();
    while let Some(event) = connection.poll_for_event()? {
        events.push(event);
    }
    Ok(events)
}

/// Read a 24-bit pixel from the root window.
///
/// The Xvfb screen is depth 24, TrueColor, 32 bits per pixel, least significant
/// byte first; the returned value keeps the low 24 bits (`0xRRGGBB`).
pub fn pixel(connection: &Connection, root: Window, x: i16, y: i16) -> TestResult<u32> {
    let reply = connection
        .get_image(ImageFormat::Z_PIXMAP, root, x, y, 1, 1, u32::MAX)?
        .reply()?;
    let bytes: [u8; 4] = reply
        .data
        .get(..4)
        .ok_or("short pixel reply")?
        .try_into()
        .map_err(|_| "short pixel reply")?;
    Ok(u32::from_le_bytes(bytes) & 0x00ff_ffff)
}
