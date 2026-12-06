//! Opt-in semantic work counters and per-operation aggregation.
//!
//! The protocol wrapper in `maverick-x11` answers "how many X requests", but not
//! "which piece of the window manager caused them". This module adds cheap
//! semantic counters at the decisions the backend already makes and groups both
//! kinds of counter by the event or deferred pass that caused them:
//!
//! * totals over the whole session;
//! * one aggregate per operation label (`event:MapRequest`, `flush_pending`,
//!   ...): invocation count, protocol delta and semantic delta.
//!
//! Everything is behind `work-accounting`. Without it every call here is an
//! inline no-op and no thread-local, map or counter exists. Nothing is printed
//! per request: aggregation happens in memory and the report is written once,
//! at shutdown, to `MAVERICK_ACCOUNTING_PATH` when that variable is set.
//!
//! The counters are observations of the backend's own control flow, not proof
//! that the server accepted a request. They are meant to compare workloads and
//! find redundant work, never as a substitute for the X11 oracle.

#[cfg(feature = "work-accounting")]
use x11rb::protocol::Event;

#[cfg(feature = "work-accounting")]
use crate::core::Effect;

/// A semantic unit of work. Adding one here adds a counter and a report field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    EventsDispatched,
    Actions,
    Commands,
    Effects,
    Layouts,
    Presents,
    Reconciliations,
    ClientsInspected,
    WindowsModified,
    GeometriesEmitted,
    FocusUpdates,
    StackingUpdates,
    EwmhWrites,
    KeysResolved,
}

#[cfg(feature = "work-accounting")]
const WORK_COUNT: usize = 14;

#[cfg(feature = "work-accounting")]
const WORK_NAMES: [(&str, Work); WORK_COUNT] = [
    ("events_dispatched", Work::EventsDispatched),
    ("actions", Work::Actions),
    ("commands", Work::Commands),
    ("effects", Work::Effects),
    ("layouts", Work::Layouts),
    ("presents", Work::Presents),
    ("reconciliations", Work::Reconciliations),
    ("clients_inspected", Work::ClientsInspected),
    ("windows_modified", Work::WindowsModified),
    ("geometries_emitted", Work::GeometriesEmitted),
    ("focus_updates", Work::FocusUpdates),
    ("stacking_updates", Work::StackingUpdates),
    ("ewmh_writes", Work::EwmhWrites),
    ("keys_resolved", Work::KeysResolved),
];

#[cfg(feature = "work-accounting")]
impl Work {
    fn index(self) -> usize {
        self as usize
    }
}

/// Record one semantic event. Inline no-op without `work-accounting`.
#[inline]
pub(crate) fn bump(kind: Work) {
    #[cfg(feature = "work-accounting")]
    imp::bump(kind);
    #[cfg(not(feature = "work-accounting"))]
    let _ = kind;
}

/// Run `f` as one labelled operation, aggregating the protocol and semantic
/// counters it produces. Nested calls are transparent: only the outermost
/// operation is recorded, so an event's aggregate includes the layout and
/// presentation work it triggered.
#[cfg(feature = "work-accounting")]
#[inline]
pub(crate) fn operation<R>(
    label: &'static str,
    conn: &maverick_x11::XConn,
    f: impl FnOnce() -> R,
) -> R {
    #[cfg(feature = "work-accounting")]
    {
        imp::operation(label, conn, f)
    }
    #[cfg(not(feature = "work-accounting"))]
    {
        let _ = (label, conn);
        f()
    }
}

/// Write the aggregated report to `MAVERICK_ACCOUNTING_PATH`, if set.
pub(crate) fn dump(conn: &maverick_x11::XConn) {
    #[cfg(feature = "work-accounting")]
    imp::dump(conn);
    #[cfg(not(feature = "work-accounting"))]
    let _ = conn;
}

/// Stable label for the event being dispatched.
#[cfg(feature = "work-accounting")]
pub(crate) fn event_label(event: &Event) -> &'static str {
    match event {
        Event::ButtonPress(_) => "event:ButtonPress",
        Event::ButtonRelease(_) => "event:ButtonRelease",
        Event::ClientMessage(_) => "event:ClientMessage",
        Event::ConfigureNotify(_) => "event:ConfigureNotify",
        Event::ConfigureRequest(_) => "event:ConfigureRequest",
        Event::DestroyNotify(_) => "event:DestroyNotify",
        Event::EnterNotify(_) => "event:EnterNotify",
        Event::Expose(_) => "event:Expose",
        Event::FocusIn(_) => "event:FocusIn",
        Event::FocusOut(_) => "event:FocusOut",
        Event::KeyPress(_) => "event:KeyPress",
        Event::MapRequest(_) => "event:MapRequest",
        Event::MappingNotify(_) => "event:MappingNotify",
        Event::MotionNotify(_) => "event:MotionNotify",
        Event::PropertyNotify(_) => "event:PropertyNotify",
        Event::UnmapNotify(_) => "event:UnmapNotify",
        Event::XkbMapNotify(_) => "event:XkbMapNotify",
        Event::XkbNewKeyboardNotify(_) => "event:XkbNewKeyboardNotify",
        Event::XkbStateNotify(_) => "event:XkbStateNotify",
        Event::Error(_) => "event:Error",
        _ => "event:Other",
    }
}

/// Stable label for an effect being executed.
#[cfg(feature = "work-accounting")]
pub(crate) fn effect_label(effect: &Effect) -> &'static str {
    match effect {
        Effect::ArrangeMonitor(_) => "effect:ArrangeMonitor",
        Effect::MarkRestack(_) => "effect:MarkRestack",
        Effect::FocusWindow(_) => "effect:FocusWindow",
        Effect::Unfocus(_) => "effect:Unfocus",
        Effect::ConfigureWindow { .. } => "effect:ConfigureWindow",
        Effect::KillWindow(_) => "effect:KillWindow",
        Effect::SetFullscreen { .. } => "effect:SetFullscreen",
        Effect::SetMaximized { .. } => "effect:SetMaximized",
        Effect::SyncWindowPrefs(_) => "effect:SyncWindowPrefs",
        Effect::SyncWindowPresentation(_) => "effect:SyncWindowPresentation",
        Effect::SetCurrentDesktop(_) => "effect:SetCurrentDesktop",
        Effect::SetWindowDesktop { .. } => "effect:SetWindowDesktop",
        Effect::RefreshDesktops => "effect:RefreshDesktops",
        Effect::Spawn(_) => "effect:Spawn",
        Effect::Quit => "effect:Quit",
        Effect::Restart => "effect:Restart",
        Effect::Reload => "effect:Reload",
        #[cfg(any(feature = "control-ipc", test))]
        Effect::PublishIpcState => "effect:PublishIpcState",
    }
}

#[cfg(feature = "work-accounting")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    use maverick_x11::accounting::Counters;
    use maverick_x11::XConn;

    use super::{Work, WORK_COUNT, WORK_NAMES};
    use crate::log;

    /// A snapshot of the semantic counters.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct WorkCounters([u64; WORK_COUNT]);

    impl WorkCounters {
        fn since(&self, before: &Self) -> Self {
            let mut out = [0; WORK_COUNT];
            for (slot, (now, then)) in out.iter_mut().zip(self.0.iter().zip(&before.0)) {
                *slot = now.saturating_sub(*then);
            }
            Self(out)
        }

        fn merge(&mut self, other: &Self) {
            for (slot, add) in self.0.iter_mut().zip(&other.0) {
                *slot += add;
            }
        }
    }

    struct OpAggregate {
        invocations: u64,
        protocol: Counters,
        work: WorkCounters,
    }

    thread_local! {
        static CURRENT: RefCell<WorkCounters> = const { RefCell::new(WorkCounters([0; WORK_COUNT])) };
        static OPS: RefCell<BTreeMap<&'static str, OpAggregate>> = const { RefCell::new(BTreeMap::new()) };
        static DEPTH: Cell<u32> = const { Cell::new(0) };
    }

    pub(super) fn bump(kind: Work) {
        CURRENT.with(|current| current.borrow_mut().0[kind.index()] += 1);
    }

    pub(super) fn operation<R>(label: &'static str, conn: &XConn, f: impl FnOnce() -> R) -> R {
        let depth = DEPTH.with(|depth| {
            let value = depth.get();
            depth.set(value + 1);
            value
        });
        let protocol_before = conn.counters();
        let work_before = CURRENT.with(|current| *current.borrow());
        let result = f();
        if depth == 0 {
            let protocol = conn.counters().since(&protocol_before);
            let work = CURRENT.with(|current| current.borrow().since(&work_before));
            OPS.with(|ops| {
                let mut ops = ops.borrow_mut();
                let entry = ops.entry(label).or_insert_with(|| OpAggregate {
                    invocations: 0,
                    protocol: Counters::default(),
                    work: WorkCounters::default(),
                });
                entry.invocations += 1;
                entry.protocol.merge(&protocol);
                entry.work.merge(&work);
            });
        }
        DEPTH.with(|depth| depth.set(depth.get() - 1));
        result
    }

    pub(super) fn dump(conn: &XConn) {
        let Some(path) = std::env::var_os("MAVERICK_ACCOUNTING_PATH") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let protocol = conn.counters();
        let extensions = conn.extension_names();
        let work = CURRENT.with(|current| *current.borrow());
        let ops = OPS.with(|ops| std::mem::take(&mut *ops.borrow_mut()));

        let mut out = String::new();
        out.push_str("{\n  \"schema\": 1,\n  \"protocol\": ");
        protocol_json(&protocol, &extensions, &mut out);
        out.push_str(",\n  \"semantic\": ");
        work_json(&work, &mut out);
        out.push_str(",\n  \"operations\": {");
        for (index, (label, aggregate)) in ops.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "\n    \"{label}\": {{\"invocations\": {}, \"protocol\": ",
                aggregate.invocations
            );
            protocol_json(&aggregate.protocol, &extensions, &mut out);
            out.push_str(", \"semantic\": ");
            work_json(&aggregate.work, &mut out);
            out.push('}');
        }
        out.push_str("\n  }\n}\n");

        if let Some(parent) = path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                log::warn!("accounting: cannot create {}: {error}", parent.display());
                return;
            }
        }
        match std::fs::write(&path, out) {
            Ok(()) => log::info!("accounting: report written to {}", path.display()),
            Err(error) => log::warn!("accounting: cannot write {}: {error}", path.display()),
        }
    }

    fn protocol_json(
        counters: &Counters,
        extensions: &BTreeMap<u8, &'static str>,
        out: &mut String,
    ) {
        let _ = write!(
            out,
            "{{\"requests\": {}, \"with_reply\": {}, \"without_reply\": {}, \
             \"with_reply_fds\": {}, \"send_errors\": {}, \"bytes\": {}, \
             \"waits_invoked\": {}, \"waits_with_fds\": {}, \"checks\": {}, \
             \"flushes\": {}, \"discards\": {}, \"extension_info_calls\": {}, \
             \"extension_prefetch_calls\": {}, \"sequence_span\": {}, \
             \"unobserved_in_span\": {}",
            counters.requests(),
            counters.send_with_reply,
            counters.send_without_reply,
            counters.send_with_reply_fds,
            counters.send_errors,
            counters.bytes_sent,
            counters.waits_with_reply,
            counters.waits_with_reply_fds,
            counters.checks,
            counters.flushes,
            counters.discards,
            counters.extension_information_calls,
            counters.extension_prefetch_calls,
            counters.sequence_span(),
            counters.unobserved_in_span(),
        );
        out.push_str(", \"major\": {");
        for (index, (opcode, count)) in counters.major.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let name = extensions
                .get(opcode)
                .copied()
                .map(str::to_owned)
                .unwrap_or_else(|| core_opcode_name(*opcode).to_owned());
            let _ = write!(
                out,
                "\"{name}\": {{\"with_reply\": {}, \"without_reply\": {}}}",
                count.with_reply, count.without_reply
            );
        }
        out.push_str("}, \"minor\": {");
        for (index, ((major, minor), count)) in counters.minor.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let name = extensions.get(major).copied().unwrap_or("extension");
            let _ = write!(out, "\"{name}/{minor}\": {count}");
        }
        out.push_str("}}");
    }

    fn work_json(work: &WorkCounters, out: &mut String) {
        out.push('{');
        for (index, ((name, _), value)) in WORK_NAMES.iter().zip(&work.0).enumerate() {
            if index > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{name}\": {value}");
        }
        out.push('}');
    }

    /// Names for the core X11 opcodes the report can contain. Extension
    /// opcodes are named from the extensions the WM actually queried.
    fn core_opcode_name(opcode: u8) -> &'static str {
        match opcode {
            1 => "CreateWindow",
            2 => "ChangeWindowAttributes",
            3 => "GetWindowAttributes",
            4 => "DestroyWindow",
            5 => "DestroySubwindows",
            6 => "ChangeSaveSet",
            7 => "ReparentWindow",
            8 => "MapWindow",
            9 => "MapSubwindows",
            10 => "UnmapWindow",
            11 => "UnmapSubwindows",
            12 => "ConfigureWindow",
            13 => "CirculateWindow",
            14 => "GetGeometry",
            15 => "QueryTree",
            16 => "InternAtom",
            17 => "GetAtomName",
            18 => "ChangeProperty",
            19 => "DeleteProperty",
            20 => "GetProperty",
            21 => "ListProperties",
            22 => "SetSelectionOwner",
            23 => "GetSelectionOwner",
            24 => "ConvertSelection",
            25 => "SendEvent",
            26 => "GrabPointer",
            27 => "UngrabPointer",
            28 => "GrabButton",
            29 => "UngrabButton",
            30 => "ChangeActivePointerGrab",
            31 => "GrabKeyboard",
            32 => "UngrabKeyboard",
            33 => "GrabKey",
            34 => "UngrabKey",
            35 => "AllowEvents",
            36 => "GrabServer",
            37 => "UngrabServer",
            38 => "QueryPointer",
            39 => "GetMotionEvents",
            40 => "TranslateCoordinates",
            41 => "WarpPointer",
            42 => "SetInputFocus",
            43 => "GetInputFocus",
            44 => "QueryKeymap",
            45 => "OpenFont",
            46 => "CloseFont",
            47 => "QueryFont",
            48 => "QueryTextExtents",
            49 => "ListFonts",
            50 => "ListFontsWithInfo",
            51 => "SetFontPath",
            52 => "GetFontPath",
            53 => "CreatePixmap",
            54 => "FreePixmap",
            55 => "CreateGC",
            56 => "ChangeGC",
            57 => "CopyGC",
            58 => "SetDashes",
            59 => "SetClipRectangles",
            60 => "FreeGC",
            61 => "ClearArea",
            62 => "CopyArea",
            63 => "CopyPlane",
            64 => "PolyPoint",
            65 => "PolyLine",
            66 => "PolySegment",
            67 => "PolyRectangle",
            68 => "PolyArc",
            69 => "FillPoly",
            70 => "PolyFillRectangle",
            71 => "PolyFillArc",
            72 => "PutImage",
            73 => "GetImage",
            74 => "PolyText8",
            75 => "PolyText16",
            76 => "ImageText8",
            77 => "ImageText16",
            78 => "CreateColormap",
            79 => "FreeColormap",
            80 => "CopyColormapAndFree",
            81 => "InstallColormap",
            82 => "UninstallColormap",
            83 => "ListInstalledColormaps",
            84 => "AllocColor",
            85 => "AllocNamedColor",
            86 => "AllocColorCells",
            87 => "AllocColorPlanes",
            88 => "FreeColors",
            89 => "StoreColors",
            90 => "StoreNamedColor",
            91 => "QueryColors",
            92 => "LookupColor",
            93 => "CreateCursor",
            94 => "CreateGlyphCursor",
            95 => "FreeCursor",
            96 => "RecolorCursor",
            97 => "QueryBestSize",
            98 => "QueryExtension",
            99 => "ListExtensions",
            100 => "ChangeKeyboardMapping",
            101 => "GetKeyboardMapping",
            102 => "ChangeKeyboardControl",
            103 => "GetKeyboardControl",
            104 => "Bell",
            105 => "ChangePointerControl",
            106 => "GetPointerControl",
            107 => "SetScreenSaver",
            108 => "GetScreenSaver",
            109 => "ChangeHosts",
            110 => "ListHosts",
            111 => "SetAccessControl",
            112 => "SetCloseDownMode",
            113 => "KillClient",
            114 => "RotateProperties",
            115 => "ForceScreenSaver",
            116 => "SetPointerMapping",
            117 => "GetPointerMapping",
            118 => "SetModifierMapping",
            119 => "GetModifierMapping",
            127 => "NoOperation",
            _ => "Unknown",
        }
    }
}
