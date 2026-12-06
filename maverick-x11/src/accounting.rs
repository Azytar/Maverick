//! Opt-in accounting around the one `xcb_connection_t`.
//!
//! `CountingConn` wraps the `XCBConnection` the window manager already owns and
//! implements the same x11rb traits by delegation, recording every request that
//! crosses the x11rb boundary. It exists only with the `request-accounting`
//! feature: the default build keeps `XConn = XCBConnection`, so no per-request
//! branch, counter or wrapper exists in a Minimal build.
//!
//! # What is observed
//!
//! Only requests issued through this wrapper: the calls x11rb's generated
//! extension traits make on the connection they were given. That is the whole
//! traffic the window manager itself originates, but it is **not** the whole
//! traffic on the socket:
//!
//! * requests libX11 issues for the shared `Display*` (for example `XSync`)
//!   never pass through here;
//! * requests x11rb issues internally while bootstrapping an extension
//!   (`QueryExtension`) or enabling `BIG-REQUESTS` are sent by the inner
//!   connection and bypass the wrapper. Their *callers* are counted
//!   (`extension_information` calls), the wire requests are not;
//! * the connection setup handshake happens before the wrapper exists.
//!
//! The sequence-number span recorded here makes the gap visible: requests on
//! one X connection share one monotonically increasing sequence space, so
//! `sequence_span - counted` is the number of requests that reached the socket
//! without crossing this boundary (plus any request sent between the last
//! observed request and the snapshot).
//!
//! # Waiting versus blocking
//!
//! A wait is counted when the WM asks x11rb for a reply or checks a void
//! request's error. Whether that wait actually blocks cannot be decided at this
//! boundary: libxcb owns the reply queue and x11rb exposes no non-destructive
//! readiness query, so a poll would have to consume the reply. The counters
//! therefore report waits invoked, never round trips, and never claim a wait
//! slept.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::IoSlice;

use x11rb::connection::{
    BufWithFds, Connection, DiscardMode, ReplyOrError, RequestConnection, RequestKind,
    SequenceNumber,
};
use x11rb::cookie::{Cookie, CookieWithFds, VoidCookie};
use x11rb::errors::{ConnectionError, ParseError};
use x11rb::protocol::xproto::Setup;
use x11rb::protocol::Event;
use x11rb::utils::RawFdContainer;
use x11rb::x11_utils::{TryParse, TryParseFd, X11Error};
use x11rb::xcb_ffi::XCBConnection;

/// One request's category, as seen at the x11rb boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MajorCount {
    pub with_reply: u64,
    pub without_reply: u64,
}

/// Everything the wrapper observed, in a form that can be snapshotted and
/// diffed. Sequence numbers are x11rb's extended (non-wrapping) sequence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub send_with_reply: u64,
    pub send_with_reply_fds: u64,
    pub send_without_reply: u64,
    pub send_errors: u64,
    pub bytes_sent: u64,
    pub waits_with_reply: u64,
    pub waits_with_reply_fds: u64,
    pub checks: u64,
    pub flushes: u64,
    pub discards: u64,
    pub extension_information_calls: u64,
    pub extension_prefetch_calls: u64,
    /// Requests per major opcode. Extension opcodes are >= 128.
    pub major: BTreeMap<u8, MajorCount>,
    /// Extension requests per (major opcode, minor opcode). Core requests have
    /// no minor opcode in byte 1, so they are not recorded here.
    pub minor: BTreeMap<(u8, u8), u64>,
    /// Lowest sequence number observed, if any request was observed.
    pub sequence_low: Option<u64>,
    /// Highest sequence number observed.
    pub sequence_high: u64,
}

impl Counters {
    /// Number of requests counted at the boundary.
    pub fn requests(&self) -> u64 {
        self.send_with_reply + self.send_with_reply_fds + self.send_without_reply
    }

    /// Sequence numbers consumed between the lowest and highest observation.
    pub fn sequence_span(&self) -> u64 {
        match self.sequence_low {
            Some(low) if self.sequence_high >= low => self.sequence_high - low + 1,
            _ => 0,
        }
    }

    /// Requests that consumed a sequence number in the span without crossing
    /// the boundary. Includes libX11 and x11rb-internal requests, and is a
    /// lower bound on what is unobserved only if nothing was sent after the
    /// last observation.
    pub fn unobserved_in_span(&self) -> u64 {
        self.sequence_span().saturating_sub(self.requests())
    }

    /// Fold `other` into these counters. Used to aggregate per-operation
    /// snapshots; sequence span keeps the union of both observations.
    pub fn merge(&mut self, other: &Counters) {
        self.send_with_reply += other.send_with_reply;
        self.send_with_reply_fds += other.send_with_reply_fds;
        self.send_without_reply += other.send_without_reply;
        self.send_errors += other.send_errors;
        self.bytes_sent += other.bytes_sent;
        self.waits_with_reply += other.waits_with_reply;
        self.waits_with_reply_fds += other.waits_with_reply_fds;
        self.checks += other.checks;
        self.flushes += other.flushes;
        self.discards += other.discards;
        self.extension_information_calls += other.extension_information_calls;
        self.extension_prefetch_calls += other.extension_prefetch_calls;
        for (&opcode, count) in &other.major {
            let slot = self.major.entry(opcode).or_default();
            slot.with_reply += count.with_reply;
            slot.without_reply += count.without_reply;
        }
        for (&key, &count) in &other.minor {
            *self.minor.entry(key).or_insert(0) += count;
        }
        if let Some(low) = other.sequence_low {
            self.sequence_low = Some(self.sequence_low.map_or(low, |mine| mine.min(low)));
        }
        self.sequence_high = self.sequence_high.max(other.sequence_high);
    }

    /// Counters observed after `before`, keyed the same way. `sequence_low`
    /// names the first sequence after `before`'s high-water mark.
    pub fn since(&self, before: &Counters) -> Counters {
        fn diff_map<K: Ord + Copy>(
            after: &BTreeMap<K, u64>,
            before: &BTreeMap<K, u64>,
        ) -> BTreeMap<K, u64> {
            after
                .iter()
                .filter_map(|(&k, &v)| {
                    let prior = before.get(&k).copied().unwrap_or(0);
                    (v > prior).then_some((k, v - prior))
                })
                .collect()
        }

        let mut major = BTreeMap::new();
        for (&opcode, count) in &self.major {
            let prior = before.major.get(&opcode).cloned().unwrap_or_default();
            if count.with_reply > prior.with_reply || count.without_reply > prior.without_reply {
                major.insert(
                    opcode,
                    MajorCount {
                        with_reply: count.with_reply - prior.with_reply,
                        without_reply: count.without_reply - prior.without_reply,
                    },
                );
            }
        }

        Counters {
            send_with_reply: self.send_with_reply - before.send_with_reply,
            send_with_reply_fds: self.send_with_reply_fds - before.send_with_reply_fds,
            send_without_reply: self.send_without_reply - before.send_without_reply,
            send_errors: self.send_errors - before.send_errors,
            bytes_sent: self.bytes_sent - before.bytes_sent,
            waits_with_reply: self.waits_with_reply - before.waits_with_reply,
            waits_with_reply_fds: self.waits_with_reply_fds - before.waits_with_reply_fds,
            checks: self.checks - before.checks,
            flushes: self.flushes - before.flushes,
            discards: self.discards - before.discards,
            extension_information_calls: self.extension_information_calls
                - before.extension_information_calls,
            extension_prefetch_calls: self.extension_prefetch_calls
                - before.extension_prefetch_calls,
            major,
            minor: diff_map(&self.minor, &before.minor),
            sequence_low: (self.sequence_high > before.sequence_high)
                .then_some(before.sequence_high + 1),
            sequence_high: self.sequence_high,
        }
    }
}

/// The X connection wrapper used when `request-accounting` is enabled.
#[derive(Debug)]
pub struct CountingConn {
    inner: XCBConnection,
    counters: RefCell<Counters>,
    /// major opcode -> extension name, learned whenever the WM successfully
    /// asks for an extension's information. Kept so a report can name an
    /// opcode without issuing a single extra request.
    extension_names: RefCell<BTreeMap<u8, &'static str>>,
}

impl CountingConn {
    pub fn new(inner: XCBConnection) -> Self {
        Self {
            inner,
            counters: RefCell::new(Counters::default()),
            extension_names: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn counters(&self) -> Counters {
        self.counters.borrow().clone()
    }

    pub fn extension_names(&self) -> BTreeMap<u8, &'static str> {
        self.extension_names.borrow().clone()
    }

    /// The connection's own record of having failed, delegated unchanged.
    pub fn has_error(&self) -> Option<ConnectionError> {
        self.inner.has_error()
    }

    pub fn reset_counters(&self) {
        *self.counters.borrow_mut() = Counters::default();
    }

    /// The major opcode the server assigned to `name`, if the extension is
    /// present. The query runs on the inner connection, so it is not counted:
    /// this is reporting work, not window-manager work.
    pub fn extension_major(&self, name: &'static str) -> Option<u8> {
        self.inner
            .extension_information(name)
            .ok()
            .flatten()
            .map(|info| info.major_opcode)
    }

    fn record(&self, bufs: &[IoSlice<'_>], sequence: u64, with_reply: bool, fds: bool) {
        let mut counters = self.counters.borrow_mut();
        let bytes: usize = bufs.iter().map(|buf| buf.len()).sum();
        counters.bytes_sent += bytes as u64;
        if fds {
            counters.send_with_reply_fds += 1;
        } else if with_reply {
            counters.send_with_reply += 1;
        } else {
            counters.send_without_reply += 1;
        }
        let opcode = bufs
            .first()
            .and_then(|buf| buf.first())
            .copied()
            .unwrap_or(0);
        let slot = counters.major.entry(opcode).or_default();
        if with_reply {
            slot.with_reply += 1;
        } else {
            slot.without_reply += 1;
        }
        // Byte 1 is a minor opcode only in the extension opcode space; for core
        // requests it is request data and must not be reported as one.
        if opcode >= 128 {
            if let Some(minor) = bufs.first().and_then(|buf| buf.get(1)).copied() {
                *counters.minor.entry((opcode, minor)).or_insert(0) += 1;
            }
        }
        counters.sequence_low = Some(
            counters
                .sequence_low
                .map_or(sequence, |low| low.min(sequence)),
        );
        counters.sequence_high = counters.sequence_high.max(sequence);
    }

    fn record_send_error(&self) {
        self.counters.borrow_mut().send_errors += 1;
    }
}

impl RequestConnection for CountingConn {
    type Buf = <XCBConnection as RequestConnection>::Buf;

    fn send_request_with_reply<R>(
        &self,
        bufs: &[IoSlice<'_>],
        fds: Vec<RawFdContainer>,
    ) -> Result<Cookie<'_, Self, R>, ConnectionError>
    where
        R: TryParse,
    {
        match self.inner.send_request_with_reply::<R>(bufs, fds) {
            Ok(cookie) => {
                let sequence = cookie.sequence_number();
                // The inner cookie's Drop would discard a reply we still intend
                // to read through the cookie returned below. The cookie holds
                // only the connection reference and the sequence number, so
                // forgetting it transfers that obligation to the new cookie.
                std::mem::forget(cookie);
                self.record(bufs, sequence, true, false);
                Ok(Cookie::new(self, sequence))
            }
            Err(error) => {
                self.record_send_error();
                Err(error)
            }
        }
    }

    fn send_request_with_reply_with_fds<R>(
        &self,
        bufs: &[IoSlice<'_>],
        fds: Vec<RawFdContainer>,
    ) -> Result<CookieWithFds<'_, Self, R>, ConnectionError>
    where
        R: TryParseFd,
    {
        match self.inner.send_request_with_reply_with_fds::<R>(bufs, fds) {
            Ok(cookie) => {
                let sequence = cookie.sequence_number();
                std::mem::forget(cookie);
                self.record(bufs, sequence, true, true);
                Ok(CookieWithFds::new(self, sequence))
            }
            Err(error) => {
                self.record_send_error();
                Err(error)
            }
        }
    }

    fn send_request_without_reply(
        &self,
        bufs: &[IoSlice<'_>],
        fds: Vec<RawFdContainer>,
    ) -> Result<VoidCookie<'_, Self>, ConnectionError> {
        match self.inner.send_request_without_reply(bufs, fds) {
            Ok(cookie) => {
                let sequence = cookie.sequence_number();
                std::mem::forget(cookie);
                self.record(bufs, sequence, false, false);
                Ok(VoidCookie::new(self, sequence))
            }
            Err(error) => {
                self.record_send_error();
                Err(error)
            }
        }
    }

    fn discard_reply(&self, sequence: SequenceNumber, kind: RequestKind, mode: DiscardMode) {
        self.counters.borrow_mut().discards += 1;
        self.inner.discard_reply(sequence, kind, mode);
    }

    fn prefetch_extension_information(
        &self,
        extension_name: &'static str,
    ) -> Result<(), ConnectionError> {
        self.counters.borrow_mut().extension_prefetch_calls += 1;
        self.inner.prefetch_extension_information(extension_name)
    }

    fn extension_information(
        &self,
        extension_name: &'static str,
    ) -> Result<Option<x11rb::x11_utils::ExtensionInformation>, ConnectionError> {
        self.counters.borrow_mut().extension_information_calls += 1;
        let information = self.inner.extension_information(extension_name)?;
        if let Some(info) = information {
            self.extension_names
                .borrow_mut()
                .insert(info.major_opcode, extension_name);
        }
        Ok(information)
    }

    fn wait_for_reply_or_raw_error(
        &self,
        sequence: SequenceNumber,
    ) -> Result<ReplyOrError<Self::Buf>, ConnectionError> {
        self.counters.borrow_mut().waits_with_reply += 1;
        self.inner.wait_for_reply_or_raw_error(sequence)
    }

    fn wait_for_reply(
        &self,
        sequence: SequenceNumber,
    ) -> Result<Option<Self::Buf>, ConnectionError> {
        self.counters.borrow_mut().waits_with_reply += 1;
        self.inner.wait_for_reply(sequence)
    }

    fn wait_for_reply_with_fds_raw(
        &self,
        sequence: SequenceNumber,
    ) -> Result<ReplyOrError<BufWithFds<Self::Buf>, Self::Buf>, ConnectionError> {
        self.counters.borrow_mut().waits_with_reply_fds += 1;
        self.inner.wait_for_reply_with_fds_raw(sequence)
    }

    fn check_for_raw_error(
        &self,
        sequence: SequenceNumber,
    ) -> Result<Option<Self::Buf>, ConnectionError> {
        self.counters.borrow_mut().checks += 1;
        self.inner.check_for_raw_error(sequence)
    }

    fn prefetch_maximum_request_bytes(&self) {
        self.inner.prefetch_maximum_request_bytes();
    }

    fn maximum_request_bytes(&self) -> usize {
        self.inner.maximum_request_bytes()
    }

    fn parse_error(&self, error: &[u8]) -> Result<X11Error, ParseError> {
        self.inner.parse_error(error)
    }

    fn parse_event(&self, event: &[u8]) -> Result<Event, ParseError> {
        self.inner.parse_event(event)
    }
}

impl Connection for CountingConn {
    fn wait_for_raw_event_with_sequence(
        &self,
    ) -> Result<x11rb::connection::RawEventAndSeqNumber<Self::Buf>, ConnectionError> {
        self.inner.wait_for_raw_event_with_sequence()
    }

    fn poll_for_raw_event_with_sequence(
        &self,
    ) -> Result<Option<x11rb::connection::RawEventAndSeqNumber<Self::Buf>>, ConnectionError> {
        self.inner.poll_for_raw_event_with_sequence()
    }

    fn flush(&self) -> Result<(), ConnectionError> {
        self.counters.borrow_mut().flushes += 1;
        self.inner.flush()
    }

    fn setup(&self) -> &Setup {
        self.inner.setup()
    }

    fn generate_id(&self) -> Result<u32, x11rb::errors::ReplyOrIdError> {
        self.inner.generate_id()
    }
}

#[cfg(unix)]
impl std::os::fd::AsRawFd for CountingConn {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.inner.as_raw_fd()
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for CountingConn {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.inner.as_fd()
    }
}
