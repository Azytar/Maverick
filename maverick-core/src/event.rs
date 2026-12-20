//! Commands return an optional domain event alongside ordered effects.
//! Library consumers can publish events through [`EventBus`]. The window
//! manager itself consumes only the effects.

use crate::effect::Effect;
use crate::types::WindowId;

/// Domain events: observable facts about WM state, NOT X11 calls. Granularity
/// is semantic, never imperative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A window just entered the managed set (`MapRequest` handled).
    WindowMapped(WindowId),
    /// A window left the managed set (destroyed/unmapped/withdrawn).
    WindowUnmapped(WindowId),
    /// Keyboard/directional focus moved between windows.
    FocusChanged {
        from: Option<WindowId>,
        to: Option<WindowId>,
    },
    /// The active workspace changed on a monitor.
    WorkspaceChanged {
        monitor: usize,
        from: usize,
        to: usize,
    },
    /// A workspace's layout changed.
    LayoutChanged { monitor: usize, workspace: usize },
    /// A window was moved (within a workspace, between rooms, or to a monitor).
    WindowMoved(WindowId),
    /// A window's floating state flipped.
    FloatToggled(WindowId),
    /// A window's fullscreen state flipped.
    FullscreenToggled { win: WindowId, on: bool },
    /// A window's maximized state flipped.
    MaximizeToggled { win: WindowId, on: bool },
    /// The inner/outer gaps changed globally.
    GapsChanged,
    /// The default border width changed globally.
    BorderChanged,
    /// The WM is about to quit.
    SessionQuit,
    /// The WM is about to re-exec itself.
    SessionRestart,
}

/// What `Command::execute` returns: the effects for the backend plus the
/// optional domain event to publish.
#[derive(Debug)]
pub struct CommandReport {
    pub effects: Vec<Effect>,
    pub event: Option<Event>,
}

impl CommandReport {
    pub fn new(effects: Vec<Effect>) -> Self {
        Self {
            effects,
            event: None,
        }
    }

    pub fn with_event(effects: Vec<Effect>, event: Event) -> Self {
        Self {
            effects,
            event: Some(event),
        }
    }
}

/// A subscriber of domain events. Consumers implement this and react to the
/// facts they care about; they never mutate state back into the command path.
pub trait EventHandler {
    fn on_event(&mut self, event: &Event);
}

/// Optional synchronous dispatch for consumers of command reports.
#[derive(Default)]
pub struct EventBus {
    handlers: Vec<Box<dyn EventHandler>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&mut self, handler: Box<dyn EventHandler>) {
        self.handlers.push(handler);
    }

    /// Notify every handler, in subscription order, on the publishing thread.
    pub fn publish(&mut self, event: &Event) {
        for h in &mut self.handlers {
            h.on_event(event);
        }
    }
}
