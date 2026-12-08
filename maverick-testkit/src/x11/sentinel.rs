//! SENTINEL: an instrumented X11 client that records what a real application
//! would see, instead of asking the window manager to explain itself.
//!
//! The observer distinguishes server-generated from synthetic events with the
//! protocol's `send_event` bit ([`x11rb::protocol::Event::sent_event`]),
//! classifies every `ConfigureNotify` against the last *observed* geometry so a
//! notification without an effective change is not counted as one, and checks
//! the notified result against `GetGeometry` + `TranslateCoordinates`.
//!
//! Synchronization is a server round trip, never a sleep: [`SentinelClient::checkpoint`]
//! completes a request/reply barrier and only then drains, so every event the
//! server generated before the barrier is included in that checkpoint.
//!
//! The synthetic resize cost is a laboratory counter, not a claim about
//! Vulkan, Wine, Proton or DXVK.

use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

use super::client::{atom, TestResult};
use super::scenario::Scenario;
use super::Connection;

/// A client rectangle in root coordinates, from the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometry {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub border: u16,
}

impl Geometry {
    fn from_configure(event: &x11rb::protocol::xproto::ConfigureNotifyEvent) -> Self {
        Self {
            x: event.x,
            y: event.y,
            width: event.width,
            height: event.height,
            border: event.border_width,
        }
    }

    /// Whether the client's own dimensions (not its position) changed.
    pub fn resized_from(&self, previous: &Self) -> bool {
        self.width != previous.width || self.height != previous.height
    }

    pub fn moved_from(&self, previous: &Self) -> bool {
        self.x != previous.x || self.y != previous.y
    }
}

/// What one notification effectively changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Position only.
    Translation,
    /// Width or height (and possibly position).
    Resize,
    /// Border width only.
    Border,
    /// No effective geometry change.
    NoEffectiveChange,
}

/// One recorded observation, in arrival order.
#[derive(Clone, Debug)]
pub enum SentinelEvent {
    Configure {
        /// True when delivered with `SendEvent` (the WM's ICCCM notification).
        synthetic: bool,
        notified: Geometry,
        observed: Geometry,
        change: Change,
        sequence: u16,
        at: Duration,
    },
    FocusIn {
        sequence: u16,
        at: Duration,
    },
    FocusOut {
        sequence: u16,
        at: Duration,
    },
    Map {
        sequence: u16,
        at: Duration,
    },
    Unmap {
        sequence: u16,
        at: Duration,
    },
    Property {
        atom: Atom,
        sequence: u16,
        at: Duration,
    },
    /// The last notification and the physical geometry disagree at a
    /// checkpoint. A client that trusts only notifications would be wrong.
    Divergence {
        notified: Geometry,
        observed: Geometry,
        at: Duration,
    },
}

impl SentinelEvent {
    /// Short stable name for evidence tables.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Configure {
                synthetic, change, ..
            } => match (synthetic, change) {
                (_, Change::Resize) => "configure:resize",
                (_, Change::Border) => "configure:border",
                (false, Change::Translation) => "configure:server:translation",
                (true, Change::Translation) => "configure:synthetic:translation",
                (false, Change::NoEffectiveChange) => "configure:server:noop",
                (true, Change::NoEffectiveChange) => "configure:synthetic:noop",
            },
            Self::FocusIn { .. } => "focus-in",
            Self::FocusOut { .. } => "focus-out",
            Self::Map { .. } => "map",
            Self::Unmap { .. } => "unmap",
            Self::Property { .. } => "property",
            Self::Divergence { .. } => "divergence",
        }
    }
}

/// Laboratory profile of a client. The WM still decides the final policy;
/// these only set the protocol hints a real application would set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Tiled,
    /// Dialog/utility window type: the WM may float it.
    Floating,
    /// `_NET_WM_STATE_FULLSCREEN` requested before mapping.
    Fullscreen,
    /// `WM_NORMAL_HINTS` min == max.
    FixedSize,
    /// `WM_NORMAL_HINTS` aspect ratio.
    AspectRatio,
    /// ICCCM transient for a parent window.
    Transient,
    /// Counts synthetic work only when dimensions really change.
    ResizeSensitive,
}

/// What to create for one SENTINEL client.
#[derive(Clone, Debug)]
pub struct SentinelSpec {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub border_width: u16,
    pub profile: Profile,
    pub transient_for: Option<Window>,
    /// Map immediately after creating.
    pub map: bool,
}

impl Default for SentinelSpec {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 320,
            height: 200,
            border_width: 0,
            profile: Profile::Tiled,
            transient_for: None,
            map: true,
        }
    }
}

/// The WM size-hint flags used by the laboratory profiles (ICCCM §4.1.2).
const PMIN_SIZE: u32 = 0x10;
const PMAX_SIZE: u32 = 0x20;
const PASPECT: u32 = 0x40;

/// An instrumented client on its own X11 connection.
pub struct SentinelClient {
    connection: Connection,
    root: Window,
    window: Window,
    profile: Profile,
    started: Instant,
    last_notified: Option<Geometry>,
    last_seen: Geometry,
    last_observed: Geometry,
    last_boundary: Option<u16>,
    events: Vec<SentinelEvent>,
    synthetic_resize_work: u64,
    checkpoints: u64,
}

impl SentinelClient {
    /// Create the client on a fresh connection to the scenario's private
    /// server, so its event stream is independent of the test harness's.
    pub fn open(scenario: &Scenario, spec: &SentinelSpec) -> TestResult<Self> {
        let connection = scenario.laboratory().connect()?;
        let root = scenario.root();
        let window = connection.generate_id()?;
        let aux = CreateWindowAux::new()
            .background_pixel(0x00ff_ffff)
            .border_pixel(0)
            .event_mask(
                EventMask::STRUCTURE_NOTIFY
                    | EventMask::FOCUS_CHANGE
                    | EventMask::PROPERTY_CHANGE
                    | EventMask::EXPOSURE,
            );
        connection.create_window(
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
        )?;
        connection.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"sentinel\0sentinel\0",
        )?;
        connection.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"sentinel-client",
        )?;
        if let Some(parent) = spec.transient_for {
            connection.change_property32(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[parent],
            )?;
        }
        match spec.profile {
            Profile::Floating => {
                let kind = atom(&connection, b"_NET_WM_WINDOW_TYPE_DIALOG")?;
                connection.change_property32(
                    PropMode::REPLACE,
                    window,
                    atom(&connection, b"_NET_WM_WINDOW_TYPE")?,
                    AtomEnum::ATOM,
                    &[kind],
                )?;
            }
            Profile::Fullscreen => {
                let fullscreen = atom(&connection, b"_NET_WM_STATE_FULLSCREEN")?;
                connection.change_property32(
                    PropMode::REPLACE,
                    window,
                    atom(&connection, b"_NET_WM_STATE")?,
                    AtomEnum::ATOM,
                    &[fullscreen],
                )?;
            }
            Profile::FixedSize => {
                let hints = [
                    PMIN_SIZE | PMAX_SIZE,
                    0,
                    0,
                    u32::from(spec.width),
                    u32::from(spec.height),
                    u32::from(spec.width),
                    u32::from(spec.height),
                    u32::from(spec.width),
                    u32::from(spec.height),
                    1,
                    1,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ];
                connection.change_property32(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_NORMAL_HINTS,
                    AtomEnum::WM_SIZE_HINTS,
                    &hints,
                )?;
            }
            Profile::AspectRatio => {
                let hints = [PASPECT, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 16, 9, 16, 9, 0, 0, 0];
                connection.change_property32(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_NORMAL_HINTS,
                    AtomEnum::WM_SIZE_HINTS,
                    &hints,
                )?;
            }
            Profile::Tiled | Profile::Transient | Profile::ResizeSensitive => {}
        }
        connection.map_window(window)?;
        connection.flush()?;

        let observed = Geometry {
            x: spec.x,
            y: spec.y,
            width: spec.width,
            height: spec.height,
            border: spec.border_width,
        };
        Ok(Self {
            connection,
            root,
            window,
            profile: spec.profile,
            started: Instant::now(),
            last_notified: None,
            last_seen: observed,
            last_observed: observed,
            last_boundary: None,
            events: Vec::new(),
            synthetic_resize_work: 0,
            checkpoints: 0,
        })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// Laboratory resize work: one unit per notification that actually changed
    /// width or height. Never derived from the raw notification count.
    pub fn synthetic_resize_work(&self) -> u64 {
        self.synthetic_resize_work
    }

    pub fn events(&self) -> &[SentinelEvent] {
        &self.events
    }

    pub fn checkpoints(&self) -> u64 {
        self.checkpoints
    }

    /// Sequence number of the last completed synchronization barrier.
    pub fn last_boundary(&self) -> Option<u16> {
        self.last_boundary
    }

    /// Physical rectangle: `GetGeometry` for size/border plus
    /// `TranslateCoordinates` for the root-relative origin.
    pub fn observe(&self) -> TestResult<Geometry> {
        let geometry = self.connection.get_geometry(self.window)?.reply()?;
        let translated = self
            .connection
            .translate_coordinates(self.window, self.root, 0, 0)?
            .reply()?;
        Ok(Geometry {
            x: translated.dst_x,
            y: translated.dst_y,
            width: geometry.width,
            height: geometry.height,
            border: geometry.border_width,
        })
    }

    /// Verifiable synchronization boundary: complete a server round trip, then
    /// drain everything queued before it. Returns the events of this interval.
    pub fn checkpoint(&mut self) -> TestResult<Vec<SentinelEvent>> {
        let barrier = self.connection.get_input_focus()?.reply()?.sequence;
        self.checkpoints += 1;
        let start = self.events.len();
        self.drain()?;
        let observed = self.observe()?;
        if let Some(notified) = self.last_notified {
            if notified != observed {
                self.events.push(SentinelEvent::Divergence {
                    notified,
                    observed,
                    at: self.started.elapsed(),
                });
            }
        }
        self.last_observed = observed;
        self.last_boundary = Some(barrier);
        Ok(self.events[start..].to_vec())
    }

    fn drain(&mut self) -> TestResult<()> {
        while let Some(event) = self.connection.poll_for_event()? {
            let at = self.started.elapsed();
            let synthetic = event.sent_event();
            match event {
                Event::ConfigureNotify(e) if e.window == self.window => {
                    let notified = Geometry::from_configure(&e);
                    let change = if notified.resized_from(&self.last_seen) {
                        Change::Resize
                    } else if notified.border != self.last_seen.border {
                        Change::Border
                    } else if notified.moved_from(&self.last_seen) {
                        Change::Translation
                    } else {
                        Change::NoEffectiveChange
                    };
                    self.last_seen = notified;
                    if change == Change::Resize && self.profile == Profile::ResizeSensitive {
                        self.synthetic_resize_work += 1;
                    }
                    self.last_notified = Some(notified);
                    self.events.push(SentinelEvent::Configure {
                        synthetic,
                        notified,
                        observed: self.last_observed,
                        change,
                        sequence: e.sequence,
                        at,
                    });
                }
                Event::FocusIn(e) if e.event == self.window => {
                    self.events.push(SentinelEvent::FocusIn {
                        sequence: e.sequence,
                        at,
                    });
                }
                Event::FocusOut(e) if e.event == self.window => {
                    self.events.push(SentinelEvent::FocusOut {
                        sequence: e.sequence,
                        at,
                    });
                }
                Event::MapNotify(e) if e.window == self.window => {
                    self.events.push(SentinelEvent::Map {
                        sequence: e.sequence,
                        at,
                    });
                }
                Event::UnmapNotify(e) if e.window == self.window => {
                    self.events.push(SentinelEvent::Unmap {
                        sequence: e.sequence,
                        at,
                    });
                }
                Event::PropertyNotify(e) if e.window == self.window => {
                    self.events.push(SentinelEvent::Property {
                        atom: e.atom,
                        sequence: e.sequence,
                        at,
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Current `_NET_WM_STATE` fullscreen bit, as published for the client.
    pub fn fullscreen(&self) -> TestResult<bool> {
        let fullscreen = atom(&self.connection, b"_NET_WM_STATE_FULLSCREEN")?;
        Ok(state_atoms(&self.connection, self.window)?.contains(&fullscreen))
    }

    /// Current `_NET_WM_DESKTOP` (View membership), when published.
    pub fn desktop(&self) -> TestResult<Option<u32>> {
        let reply = self
            .connection
            .get_property(
                false,
                self.window,
                atom(&self.connection, b"_NET_WM_DESKTOP")?,
                AtomEnum::CARDINAL,
                0,
                1,
            )?
            .reply()?;
        Ok(reply.value32().and_then(|mut values| values.next()))
    }

    /// Ask the client to be configured by the WM (ICCCM ConfigureRequest).
    pub fn request_configure(
        &self,
        x: Option<i16>,
        y: Option<i16>,
        width: Option<u16>,
        height: Option<u16>,
    ) -> TestResult<()> {
        let mut aux = ConfigureWindowAux::new();
        if let Some(x) = x {
            aux = aux.x(i32::from(x));
        }
        if let Some(y) = y {
            aux = aux.y(i32::from(y));
        }
        if let Some(width) = width {
            aux = aux.width(u32::from(width));
        }
        if let Some(height) = height {
            aux = aux.height(u32::from(height));
        }
        self.connection.configure_window(self.window, &aux)?;
        self.connection.flush()?;
        Ok(())
    }
}

fn state_atoms(connection: &Connection, window: Window) -> TestResult<Vec<Atom>> {
    let net_state = connection.get_property(
        false,
        window,
        atom(connection, b"_NET_WM_STATE")?,
        AtomEnum::ATOM,
        0,
        u32::MAX,
    )?;
    let reply = net_state.reply()?;
    Ok(reply
        .value32()
        .map(|values| values.collect())
        .unwrap_or_default())
}
