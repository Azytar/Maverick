//! An isolated X11 server for one test, plus native client and oracle helpers.
//!
//! [`X11Laboratory`] never falls back to the developer's `DISPLAY`. Xvfb picks
//! its own display number through `-displayfd`, the server listens only on the
//! Unix socket, and a private `MIT-MAGIC-COOKIE-1` file is the sole authority.
//! Readiness means a completed X11 handshake and a round trip, not "the process
//! is still alive".

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use x11rb::rust_connection::{DefaultStream, PollMode, RustConnection, Stream};
use x11rb::utils::RawFdContainer;

use crate::{PrivateEnvironment, ProcessGuard};

pub mod client;
pub mod oracle;
pub mod scenario;

/// Serialises server startup within this process.
///
/// `Xvfb -displayfd` allocates a display by finding a free lock file, but two
/// servers starting at the same instant can both see the same number free
/// before either binds. Holding this only across spawn+readiness (not for the
/// laboratory's lifetime) makes concurrent laboratories in one test process
/// reliable while still letting them run independently afterwards.
static STARTUP: Mutex<()> = Mutex::new(());

/// The X11 authentication protocol and cookie length.
const AUTH_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
const COOKIE_LEN: usize = 16;
/// `FamilyLocal` from the Xauthority format.
const AUTH_FAMILY_LOCAL: u16 = 256;
/// Display numbers written into the private authority file. Xvfb chooses the
/// actual number only after it starts, so the file covers the range it can pick.
const AUTHORITY_DISPLAYS: u16 = 1024;
/// A display record is a decimal display number and a newline.
const MAX_DISPLAY_DIGITS: usize = 16;

/// Options for [`X11Laboratory::start_with`].
#[derive(Clone, Debug)]
pub struct LaboratoryOptions {
    /// Screen width in pixels.
    pub width: u16,
    /// Screen height in pixels.
    pub height: u16,
    /// Screen depth.
    pub depth: u8,
    /// Screen index passed to X11 clients.
    pub screen: usize,
    /// Time allowed for Xvfb to report its display.
    pub startup_timeout: Duration,
    /// Time allowed for one X11 connection to complete a request.
    pub connection_timeout: Duration,
}

impl Default for LaboratoryOptions {
    fn default() -> Self {
        Self {
            width: 800,
            height: 600,
            depth: 24,
            screen: 0,
            startup_timeout: Duration::from_secs(30),
            connection_timeout: Duration::from_secs(60),
        }
    }
}

/// An owned Xvfb with a private display, authority file and environment.
pub struct X11Laboratory {
    server: ProcessGuard,
    environment: PrivateEnvironment,
    xvfb_log: PathBuf,
    authority: PathBuf,
    cookie: [u8; COOKIE_LEN],
    display: String,
    screen: usize,
    connection_timeout: Duration,
}

impl X11Laboratory {
    /// Start a server with default geometry.
    pub fn start() -> io::Result<Self> {
        Self::start_with(LaboratoryOptions::default())
    }

    /// Start a server, select its display with `-displayfd`, and prove readiness
    /// with a real X11 handshake.
    pub fn start_with(options: LaboratoryOptions) -> io::Result<Self> {
        let _startup = STARTUP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Xvfb allocates its display by racing on lock files; under load or
        // with a second server starting, the announced display can reset
        // before the handshake. A few bounded retries turn that transient into
        // a diagnosis instead of a flaky test.
        let mut last_error = None;
        for _ in 0..3 {
            match Self::try_start(&options) {
                Ok(laboratory) => return Ok(laboratory),
                Err(error) => last_error = Some(error),
            }
        }
        let error = last_error.unwrap_or_else(|| io::Error::other("X11 laboratory did not start"));
        Err(io::Error::new(
            error.kind(),
            format!("X11 laboratory failed after 3 attempts: {error}"),
        ))
    }

    /// One startup attempt; the caller retries and owns the serialization.
    fn try_start(options: &LaboratoryOptions) -> io::Result<Self> {
        let environment = PrivateEnvironment::new("maverick-x11-")?;
        let authority = environment.root().join("Xauthority");
        let cookie = random_cookie()?;
        write_authority(&authority, &cookie)?;

        let xvfb_log = environment.root().join("xvfb.log");
        let geometry = format!("{}x{}x{}", options.width, options.height, options.depth);
        let mut command = Command::new("Xvfb");
        command
            .args(["-displayfd", "1", "-screen", "0", &geometry])
            .args(["-nolisten", "tcp", "-auth"])
            .arg(&authority)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(File::create(&xvfb_log)?));
        let mut server = ProcessGuard::spawn("Xvfb", &mut command)?;

        let stdout = server
            .take_stdout()
            .ok_or_else(|| io::Error::other("Xvfb started without a display pipe"))?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let reader = thread::spawn(move || {
            let _ = sender.send(read_display_record(stdout));
        });
        let number = match receiver.recv_timeout(options.startup_timeout) {
            Ok(Ok(number)) => number,
            Ok(Err(error)) => {
                let _ = reader.join();
                return Err(io::Error::new(
                    error.kind(),
                    format!(
                        "Xvfb display record failed: {error}\n{}",
                        log_tail(&xvfb_log)
                    ),
                ));
            }
            Err(_) => {
                // Kill the child first so the reader's pipe reaches EOF, then
                // join it: a blocked reader must not outlive the failure.
                drop(server);
                let _ = reader.join();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "Xvfb did not report a display within {:?}\n{}",
                        options.startup_timeout,
                        log_tail(&xvfb_log)
                    ),
                ));
            }
        };
        let _ = reader.join();

        let laboratory = Self {
            server,
            environment,
            xvfb_log,
            authority,
            cookie,
            display: format!(":{number}"),
            screen: options.screen,
            connection_timeout: options.connection_timeout,
        };

        // Readiness is the server answering a request, not a process existing.
        {
            use x11rb::protocol::xproto::ConnectionExt as _;
            let connection = laboratory.connect()?;
            connection
                .get_input_focus()
                .map_err(|error| io::Error::other(format!("Xvfb readiness request: {error}")))?
                .reply()
                .map_err(|error| io::Error::other(format!("Xvfb readiness round trip: {error}")))?;
        }

        Ok(laboratory)
    }

    /// The private display name, for example `:93`.
    pub fn display(&self) -> &str {
        &self.display
    }

    /// The private authority file.
    pub fn authority(&self) -> &Path {
        &self.authority
    }

    /// The screen index clients use.
    pub fn screen(&self) -> usize {
        self.screen
    }

    /// The private environment tree.
    pub fn environment(&self) -> &PrivateEnvironment {
        &self.environment
    }

    /// Point `command` at this server: private HOME/XDG, `DISPLAY`, `XAUTHORITY`.
    pub fn configure(&self, command: &mut Command) {
        self.environment.configure(command);
        command.env("DISPLAY", &self.display);
        command.env("XAUTHORITY", &self.authority);
    }

    /// Connect with a watchdog that unblocks the socket if a request stalls.
    pub fn connect(&self) -> io::Result<Connection> {
        let number = self
            .display
            .strip_prefix(':')
            .ok_or_else(|| io::Error::other("invalid private display"))?;
        let stream = UnixStream::connect(format!("/tmp/.X11-unix/X{number}"))?;
        let watchdog = ConnectionWatchdog::new(stream.try_clone()?, self.connection_timeout);
        let (inner, _) = DefaultStream::from_unix_stream(stream)?;
        RustConnection::connect_to_stream_with_auth_info(
            DeadlineStream {
                inner,
                _watchdog: watchdog,
            },
            self.screen,
            AUTH_NAME.to_vec(),
            self.cookie.to_vec(),
        )
        .map_err(|error| {
            io::Error::other(format!("X11 handshake failed on {}: {error}", self.display))
        })
    }

    /// Launch the window manager against this server with captured logs.
    pub fn launch_wm(&self, binary: &Path, config: &Path) -> io::Result<ProcessGuard> {
        self.launch_wm_with(binary, config, &[], &[])
    }

    /// Launch the window manager with extra environment variables.
    ///
    /// The variables are applied after [`configure`](Self::configure) has
    /// removed inherited `MAVERICK_*` state, so a caller can deliberately turn
    /// on a trace (`MAVERICK_CONFIG_TRACE=1`) without leaking the developer's
    /// own settings into the child.
    pub fn launch_wm_with_env(
        &self,
        binary: &Path,
        config: &Path,
        variables: &[(&str, &str)],
    ) -> io::Result<ProcessGuard> {
        self.launch_wm_with(binary, config, &[], variables)
    }

    /// Launch the window manager with extra arguments and environment.
    pub fn launch_wm_with(
        &self,
        binary: &Path,
        config: &Path,
        arguments: &[&str],
        variables: &[(&str, &str)],
    ) -> io::Result<ProcessGuard> {
        let mut command = Command::new(binary);
        command
            .arg("--config")
            .arg(config)
            .args(arguments)
            .stdin(Stdio::null());
        self.configure(&mut command);
        for (name, value) in variables {
            command.env(name, value);
        }
        ProcessGuard::spawn_logged("maverick", &mut command, self.environment.root())
    }

    /// Server state, Xvfb output and the private paths, for a failing assertion.
    pub fn diagnostics(&self) -> String {
        format!(
            "X11 laboratory {}\nXAUTHORITY {}\n{}\n--- xvfb.log ---\n{}",
            self.display,
            self.authority.display(),
            self.server.diagnostics(),
            log_tail(&self.xvfb_log)
        )
    }
}

/// A connection whose socket is shut down if one request exceeds the watchdog.
pub struct DeadlineStream {
    inner: DefaultStream,
    _watchdog: ConnectionWatchdog,
}

/// The connection type used by the native X11 suite.
pub type Connection = RustConnection<DeadlineStream>;

impl Stream for DeadlineStream {
    fn poll(&self, mode: PollMode) -> io::Result<()> {
        self.inner.poll(mode)
    }

    fn read(&self, bytes: &mut [u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.inner.read(bytes, fds)
    }

    fn write(&self, bytes: &[u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.inner.write(bytes, fds)
    }
}

/// Cancels a blocked X11 read by shutting down a duplicate of its socket.
///
/// The watchdog owns a duplicate, never a PID: dropping it cancels and joins
/// the thread, and the connection's own descriptor is closed by `DeadlineStream`.
struct ConnectionWatchdog {
    cancel: Option<mpsc::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ConnectionWatchdog {
    fn new(stream: UnixStream, timeout: Duration) -> Self {
        let (cancel, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            if matches!(
                receiver.recv_timeout(timeout),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
        Self {
            cancel: Some(cancel),
            thread: Some(thread),
        }
    }
}

impl Drop for ConnectionWatchdog {
    fn drop(&mut self) {
        self.cancel.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn random_cookie() -> io::Result<[u8; COOKIE_LEN]> {
    let mut cookie = [0_u8; COOKIE_LEN];
    File::open("/dev/urandom")?.read_exact(&mut cookie)?;
    Ok(cookie)
}

fn hostname() -> io::Result<String> {
    if let Some(name) = std::env::var_os("HOSTNAME") {
        return Ok(name.to_string_lossy().into_owned());
    }
    Ok(fs::read_to_string("/proc/sys/kernel/hostname")?
        .trim()
        .to_string())
}

/// Write one Xauthority entry per display number Xvfb may choose.
///
/// The server needs the cookie before it starts, but the display number is only
/// known afterwards (`-displayfd`), so every possible number maps to the same
/// private cookie. The file is `0600`.
fn write_authority(path: &Path, cookie: &[u8; COOKIE_LEN]) -> io::Result<()> {
    let hostname = hostname()?;
    let mut file = File::create(path)?;
    for number in 0..AUTHORITY_DISPLAYS {
        let number = number.to_string();
        write_authority_entry(
            &mut file,
            AUTH_FAMILY_LOCAL,
            hostname.as_bytes(),
            number.as_bytes(),
            AUTH_NAME,
            cookie,
        )?;
    }
    file.sync_all()?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

fn write_authority_entry(
    output: &mut impl Write,
    family: u16,
    address: &[u8],
    number: &[u8],
    name: &[u8],
    data: &[u8],
) -> io::Result<()> {
    output.write_all(&family.to_be_bytes())?;
    for field in [address, number, name, data] {
        let length = u16::try_from(field.len())
            .map_err(|_| io::Error::other("Xauthority field exceeds u16"))?;
        output.write_all(&length.to_be_bytes())?;
        output.write_all(field)?;
    }
    Ok(())
}

/// Read exactly one bounded decimal display record.
fn read_display_record(mut input: impl Read) -> io::Result<u16> {
    let mut digits = Vec::with_capacity(4);
    loop {
        let mut byte = [0_u8];
        input.read_exact(&mut byte)?;
        match byte[0] {
            b'\n' if !digits.is_empty() => {
                let text = std::str::from_utf8(&digits)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                return text.parse().map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid display number {text:?}: {error}"),
                    )
                });
            }
            b'0'..=b'9' if digits.len() < MAX_DISPLAY_DIGITS => digits.push(byte[0]),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid or oversized Xvfb display record",
                ));
            }
        }
    }
}

fn log_tail(path: &Path) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::from("<unavailable>");
    };
    let start = bytes.len().saturating_sub(16 * 1024);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// Resolve a release window-manager binary for a scenario.
///
/// An explicit path must exist. Otherwise the shared target directory (or the
/// workspace `target/`) is searched for `release/maverick`. A missing binary is
/// an error, never a silent skip.
pub fn resolve_wm_binary(explicit: Option<PathBuf>, target_dir: PathBuf) -> io::Result<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path);
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("MAVERICK_WM_BIN={} is not a file", path.display()),
        ));
    }
    let candidate = target_dir.join("release/maverick");
    if candidate.is_file() {
        Ok(candidate)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "missing {}: build the release window manager first (cargo build --release -p maverick)",
                candidate.display()
            ),
        ))
    }
}

/// [`resolve_wm_binary`] using this process's environment and workspace target.
pub fn release_wm_binary() -> io::Result<PathBuf> {
    let explicit = std::env::var_os("MAVERICK_WM_BIN").map(PathBuf::from);
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("workspace root")
                .join("target")
        });
    resolve_wm_binary(explicit, target)
}

#[cfg(test)]
mod tests {
    use super::{read_display_record, resolve_wm_binary, write_authority_entry};
    use std::io::ErrorKind;
    use std::path::PathBuf;

    #[test]
    fn a_missing_wm_binary_is_an_error_not_a_skip() {
        let target = PathBuf::from("/nonexistent-target");
        let explicit = PathBuf::from("/nonexistent-maverick");
        assert_eq!(
            resolve_wm_binary(Some(explicit), target.clone())
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            resolve_wm_binary(None, target).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn an_existing_explicit_wm_binary_wins() {
        let existing = std::env::current_exe().unwrap();
        assert_eq!(
            resolve_wm_binary(Some(existing.clone()), PathBuf::from("/nonexistent-target"))
                .unwrap(),
            existing
        );
    }

    #[test]
    fn a_display_record_is_bounded_decimal_input() {
        assert_eq!(read_display_record(&b"93\n"[..]).unwrap(), 93);
        for bad in [
            &b"\n"[..],
            &b"a1\n"[..],
            &b"93x\n"[..],
            &b"12345678901234567\n"[..],
        ] {
            assert_eq!(
                read_display_record(bad).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
        assert_eq!(
            read_display_record(&b"21"[..]).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn authority_entries_use_network_order_lengths() {
        let mut bytes = Vec::new();
        write_authority_entry(&mut bytes, 256, b"host", b"7", b"NAME", b"abcd").unwrap();
        assert_eq!(&bytes[..2], &[1, 0]);
        assert_eq!(&bytes[2..4], &[0, 4]);
        assert_eq!(&bytes[4..8], b"host");
        assert_eq!(&bytes[8..10], &[0, 1]);
        assert_eq!(bytes[10], b'7');
    }
}
