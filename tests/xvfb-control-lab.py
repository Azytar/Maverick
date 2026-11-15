#!/usr/bin/env python3
"""Correlated-operation and MCP smoke lab; never connects to the host display."""
import json
import ctypes
import ctypes.util
import os
import pathlib
import signal
import shutil
import socket
import subprocess
import tempfile
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
MAVERICK = pathlib.Path(os.environ.get("MAVERICK_BIN", ROOT / "target/debug/maverick"))
MAVERICKCTL = pathlib.Path(os.environ.get("MAVERICKCTL_BIN", ROOT.parent / "maverickctl/target/release/maverickctl"))


def free_display():
    for number in range(240, 280):
        if not pathlib.Path(f"/tmp/.X{number}-lock").exists() and not pathlib.Path(f"/tmp/.X11-unix/X{number}").exists():
            return f":{number}"
    raise RuntimeError("no free isolated X display in :240..:279")


def send(sock_path, line, v2=False, read_reply=True):
    client = socket.socket(socket.AF_UNIX)
    client.settimeout(4)
    client.connect(str(sock_path))
    reader = client.makefile("rb")
    if v2:
        client.sendall(b"protocol 2 operations 2\n")
        if reader.readline().strip() != b"protocol 2 operations 2":
            raise AssertionError("operations-v2 negotiation failed")
    client.sendall((line + "\n").encode())
    if not read_reply:
        client.close()
        return None
    result = reader.readline().decode().strip()
    client.close()
    if not result:
        raise AssertionError("missing control response")
    return result


def cancel_operation(sock_path, generation, lease, sequence):
    """Request the negotiated, atomic operations-v2 cancellation extension."""
    client = socket.socket(socket.AF_UNIX)
    client.settimeout(4)
    client.connect(str(sock_path))
    reader = client.makefile("rb")
    client.sendall(b"protocol 2 operations 2 cancel 1\n")
    if reader.readline().strip() != b"protocol 2 operations 2 cancel 1":
        raise AssertionError("operation-cancellation negotiation failed")
    client.sendall(f"cancel2 {generation} {lease} {sequence}\n".encode())
    result = reader.readline().decode().strip()
    client.close()
    if not result:
        raise AssertionError("missing operation-cancellation response")
    return json.loads(result)


def set_fullscreen_observed(sock_path, generation, lease, sequence, xid, on):
    """Use the separately negotiated targeted-fullscreen operation extension."""
    client = socket.socket(socket.AF_UNIX)
    client.settimeout(4)
    client.connect(str(sock_path))
    reader = client.makefile("rb")
    client.sendall(b"protocol 2 operations 2 fullscreen 1\n")
    if reader.readline().strip() != b"protocol 2 operations 2 fullscreen 1":
        raise AssertionError("targeted-fullscreen negotiation failed")
    client.sendall(
        f"set_fullscreen2 {generation} {lease} {sequence} {xid} {str(on).lower()}\n".encode()
    )
    result = reader.readline().decode().strip()
    client.close()
    if not result:
        raise AssertionError("missing targeted-fullscreen response")
    return json.loads(result)


def resize_window_observed(sock_path, generation, lease, sequence, xid, delta):
    """Use the separately negotiated targeted-column-resize extension."""
    client = socket.socket(socket.AF_UNIX)
    client.settimeout(4)
    client.connect(str(sock_path))
    reader = client.makefile("rb")
    client.sendall(b"protocol 2 operations 2 resize 1\n")
    if reader.readline().strip() != b"protocol 2 operations 2 resize 1":
        raise AssertionError("targeted-resize negotiation failed")
    client.sendall(
        f"resize_window2 {generation} {lease} {sequence} {xid} {delta}\n".encode()
    )
    result = reader.readline().decode().strip()
    client.close()
    if not result:
        raise AssertionError("missing targeted-resize response")
    return json.loads(result)


def begin_v2(sock_path, line):
    """Send a negotiated request but leave its response unread and connected."""
    client = socket.socket(socket.AF_UNIX)
    client.settimeout(4)
    client.connect(str(sock_path))
    reader = client.makefile("rb")
    client.sendall(b"protocol 2 operations 2\n")
    if reader.readline().strip() != b"protocol 2 operations 2":
        raise AssertionError("operations-v2 negotiation failed")
    client.sendall((line + "\n").encode())
    return client, reader


class DelayedOperationReply:
    """Transparent Unix-socket relay that delays one real WM response."""

    def __init__(self, public_path, lease, sequence, delay=5.0):
        self.public_path = pathlib.Path(public_path)
        self.upstream_path = self.public_path.with_name("u")
        self.lease = str(lease)
        self.sequence = str(sequence)
        self.delay = delay
        self.stop = threading.Event()
        self.listener = None
        self.acceptor = None
        self.workers = []
        self.errors = []
        self.delayed_disconnects = 0
        self.delayed_request_seen = threading.Event()

    def __enter__(self):
        if self.upstream_path.exists():
            self.upstream_path.unlink()
        os.replace(self.public_path, self.upstream_path)
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(str(self.public_path))
        self.listener.listen()
        self.listener.settimeout(0.1)
        self.acceptor = threading.Thread(target=self._accept, daemon=True)
        self.acceptor.start()
        return self

    def __exit__(self, exc_type, exc, traceback):
        self.stop.set()
        self.listener.close()
        self.acceptor.join(timeout=1)
        for worker in self.workers:
            worker.join(timeout=self.delay + 1)
        if self.public_path.exists():
            self.public_path.unlink()
        os.replace(self.upstream_path, self.public_path)
        if self.errors and exc is None:
            raise AssertionError(f"control socket relay failed: {self.errors}")
        if self.delayed_disconnects == 0 and exc is None:
            raise AssertionError("maverickctl did not time out before the delayed operation reply")
        return False

    def _accept(self):
        while not self.stop.is_set():
            try:
                client, _ = self.listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            worker = threading.Thread(target=self._relay, args=(client,), daemon=True)
            self.workers.append(worker)
            worker.start()

    def _relay(self, client):
        upstream = socket.socket(socket.AF_UNIX)
        client_reader = None
        upstream_reader = None
        delayed_response = False
        try:
            client.settimeout(8)
            upstream.settimeout(8)
            upstream.connect(str(self.upstream_path))
            client_reader = client.makefile("rb")
            upstream_reader = upstream.makefile("rb")
            while True:
                request = client_reader.readline()
                if not request:
                    return
                upstream.sendall(request)
                response = upstream_reader.readline()
                if not response:
                    return
                fields = request.decode(errors="replace").strip().split()
                if (
                    len(fields) >= 5
                    and fields[0] == "operate2"
                    and fields[2] == self.lease
                    and fields[3] == self.sequence
                ):
                    delayed_response = True
                    self.delayed_request_seen.set()
                    time.sleep(self.delay)
                client.sendall(response)
        except (OSError, TimeoutError) as error:
            if delayed_response:
                self.delayed_disconnects += 1
            else:
                self.errors.append((repr(error), self.lease, self.sequence))
        finally:
            if client_reader is not None:
                client_reader.close()
            if upstream_reader is not None:
                upstream_reader.close()
            upstream.close()
            client.close()


def proc_start_time(pid):
    """Read Linux /proc starttime (field 22) for a fixture-owned process."""
    stat = pathlib.Path(f"/proc/{pid}/stat").read_text()
    fields = stat[stat.rfind(")") + 2 :].split()
    return int(fields[19])


def wait_for(predicate, message, seconds=5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(message)


class MCPClient:
    """Small synchronous caller for maverickctl's stateless MCP stdio server."""

    def __init__(self, binary, env):
        mcp_env = env.copy()
        mcp_env["MAVERICKCTL_MCP_PERMISSION"] = "admin"
        self.process = subprocess.Popen(
            [str(binary), "mcp", "serve"], env=mcp_env, text=True,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            bufsize=1,
        )
        self.request_id = 0

    def call(self, name, arguments):
        self.request_id += 1
        request = {
            "jsonrpc": "2.0",
            "id": self.request_id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {},
                },
            },
        }
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise AssertionError("MCP server closed stdout: " + self.process.stderr.read())
        response = json.loads(line)
        assert "error" not in response, response
        result = response["result"]
        assert not result.get("isError", False), result
        return result["structuredContent"]

    def close(self):
        if self.process.stdin and not self.process.stdin.closed:
            self.process.stdin.close()
        status = self.process.wait(timeout=3)
        stderr = self.process.stderr.read()
        assert status == 0, (status, stderr)

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        if self.process.poll() is None:
            self.close()
        elif exc_type is None:
            self.close()


def query_x11_geometry(display_env, xid):
    """Read current server geometry over a separate X11 client connection."""
    output = subprocess.check_output(
        ["xwininfo", "-id", hex(xid)], env=display_env, text=True
    )
    fields = {}
    required = {
        "Absolute upper-left X",
        "Absolute upper-left Y",
        "Width",
        "Height",
        "Border width",
    }
    for line in output.splitlines():
        name, separator, value = line.strip().partition(":")
        if separator and name in required:
            fields[name] = int(value.strip())
    return {
        "x": fields["Absolute upper-left X"],
        "y": fields["Absolute upper-left Y"],
        "width": fields["Width"],
        "height": fields["Height"],
        "border_width": fields["Border width"],
    }


class XAspect(ctypes.Structure):
    _fields_ = [("x", ctypes.c_int), ("y", ctypes.c_int)]


class XSizeHints(ctypes.Structure):
    _fields_ = [
        ("flags", ctypes.c_long),
        ("x", ctypes.c_int), ("y", ctypes.c_int),
        ("width", ctypes.c_int), ("height", ctypes.c_int),
        ("min_width", ctypes.c_int), ("min_height", ctypes.c_int),
        ("max_width", ctypes.c_int), ("max_height", ctypes.c_int),
        ("width_inc", ctypes.c_int), ("height_inc", ctypes.c_int),
        ("min_aspect", XAspect), ("max_aspect", XAspect),
        ("base_width", ctypes.c_int), ("base_height", ctypes.c_int),
        ("win_gravity", ctypes.c_int),
    ]


class XlibWindow:
    """A real X11 client used to force resource-id reuse across connections."""

    def __init__(self, display_name, fixed_hints=False, resize_redirect=False, hint_mode=None,
                 transient_for=None, background=0):
        self.x11 = ctypes.CDLL(ctypes.util.find_library("X11"))
        self.x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
        self.x11.XOpenDisplay.restype = ctypes.c_void_p
        self.x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
        self.x11.XDefaultRootWindow.restype = ctypes.c_ulong
        self.x11.XCreateSimpleWindow.argtypes = [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int,
            ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong,
        ]
        self.x11.XCreateSimpleWindow.restype = ctypes.c_ulong
        self.x11.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        self.x11.XRaiseWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        self.x11.XSetWindowBackground.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
        self.x11.XClearWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        self.x11.XSetTransientForHint.argtypes = [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong,
        ]
        self.x11.XSelectInput.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]
        self.x11.XDestroyWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        self.x11.XSetWMNormalHints.argtypes = [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XSizeHints),
        ]
        self.x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
        self.x11.XGrabServer.argtypes = [ctypes.c_void_p]
        self.x11.XUngrabServer.argtypes = [ctypes.c_void_p]
        self.x11.XPending.argtypes = [ctypes.c_void_p]
        self.x11.XPending.restype = ctypes.c_int
        self.x11.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        self.x11.XGetInputFocus.argtypes = [
            ctypes.c_void_p, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int),
        ]
        self.x11.XGetInputFocus.restype = ctypes.c_int
        self.x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
        self.x11.XInternAtom.restype = ctypes.c_ulong
        self.x11.XChangeProperty.argtypes = [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong,
            ctypes.c_int, ctypes.c_int, ctypes.c_void_p, ctypes.c_int,
        ]
        self.x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
        self.display = self.x11.XOpenDisplay(display_name.encode())
        if not self.display:
            raise RuntimeError("could not connect Xlib probe to isolated Xvfb")
        root = self.x11.XDefaultRootWindow(self.display)
        initial_size = {
            "minimum": (180, 120),
            "maximum": (500, 300),
            "increments": (187, 127),
        }.get(hint_mode, (180, 120))
        self.xid = int(self.x11.XCreateSimpleWindow(
            self.display, root, 30, 30, *initial_size, 0, 0, 0
        ))
        if background:
            self.x11.XSetWindowBackground(self.display, self.xid, background)
        if transient_for is not None:
            self.x11.XSetTransientForHint(self.display, self.xid, transient_for)
        if fixed_hints:
            hints = XSizeHints()
            hints.flags = (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8)
            hints.min_width = hints.max_width = hints.base_width = 200
            hints.min_height = hints.max_height = hints.base_height = 120
            hints.width_inc = hints.height_inc = 10
            hints.min_aspect = XAspect(5, 3)
            hints.max_aspect = XAspect(5, 3)
            self.x11.XSetWMNormalHints(self.display, self.xid, ctypes.byref(hints))
        elif hint_mode:
            hints = XSizeHints()
            if hint_mode == "minimum":
                hints.flags = 1 << 4  # PMinSize
                hints.min_width, hints.min_height = 240, 160
            elif hint_mode == "maximum":
                hints.flags = 1 << 5  # PMaxSize
                hints.max_width, hints.max_height = 260, 180
            elif hint_mode == "increments":
                hints.flags = (1 << 4) | (1 << 5) | (1 << 6) | (1 << 8)
                hints.min_width, hints.min_height = 100, 80
                hints.max_width, hints.max_height = 500, 400
                hints.base_width, hints.base_height = 100, 80
                hints.width_inc, hints.height_inc = 20, 10
            else:
                raise ValueError(f"unknown X11 size hint mode: {hint_mode}")
            self.x11.XSetWMNormalHints(self.display, self.xid, ctypes.byref(hints))
        if resize_redirect:
            self.set_resize_redirect()
        self.x11.XMapWindow(self.display, self.xid)
        if background:
            self.x11.XClearWindow(self.display, self.xid)
        self.x11.XSync(self.display, 0)

    def close(self):
        if self.display:
            self.x11.XCloseDisplay(self.display)
            self.display = None

    def set_resize_redirect(self):
        # XResizeRedirectMask: the server reports a ResizeRequest to this
        # client and preserves its current inside size when another client
        # tries to resize the window.
        self.x11.XSelectInput(self.display, self.xid, 1 << 18)
        self.x11.XSync(self.display, 0)

    def select_key_events(self):
        self.x11.XSelectInput(self.display, self.xid,
                              (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3))
        self.x11.XSync(self.display, 0)

    def raise_window(self):
        self.x11.XRaiseWindow(self.display, self.xid)
        self.x11.XSync(self.display, 0)

    def key_event_counts(self, keycode):
        class XKeyEvent(ctypes.Structure):
            _fields_ = [
                ("type", ctypes.c_int), ("serial", ctypes.c_ulong),
                ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
                ("window", ctypes.c_ulong), ("root", ctypes.c_ulong),
                ("subwindow", ctypes.c_ulong), ("time", ctypes.c_ulong),
                ("x", ctypes.c_int), ("y", ctypes.c_int),
                ("x_root", ctypes.c_int), ("y_root", ctypes.c_int),
                ("state", ctypes.c_uint), ("keycode", ctypes.c_uint),
                ("same_screen", ctypes.c_int),
            ]

        self.x11.XSync(self.display, 0)
        presses = releases = 0
        while self.x11.XPending(self.display):
            event = ctypes.create_string_buffer(192)
            self.x11.XNextEvent(self.display, ctypes.byref(event))
            key = ctypes.cast(event, ctypes.POINTER(XKeyEvent)).contents
            if key.window == self.xid and key.keycode == keycode:
                if key.type == 2:
                    presses += 1
                elif key.type == 3:
                    releases += 1
        return presses, releases

    def key_event_counts_many(self, keycodes):
        class XKeyEvent(ctypes.Structure):
            _fields_ = [
                ("type", ctypes.c_int), ("serial", ctypes.c_ulong),
                ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
                ("window", ctypes.c_ulong), ("root", ctypes.c_ulong),
                ("subwindow", ctypes.c_ulong), ("time", ctypes.c_ulong),
                ("x", ctypes.c_int), ("y", ctypes.c_int),
                ("x_root", ctypes.c_int), ("y_root", ctypes.c_int),
                ("state", ctypes.c_uint), ("keycode", ctypes.c_uint),
                ("same_screen", ctypes.c_int),
            ]

        self.x11.XSync(self.display, 0)
        counts = {keycode: [0, 0] for keycode in keycodes}
        while self.x11.XPending(self.display):
            event = ctypes.create_string_buffer(192)
            self.x11.XNextEvent(self.display, ctypes.byref(event))
            key = ctypes.cast(event, ctypes.POINTER(XKeyEvent)).contents
            if key.window == self.xid and key.keycode in counts and key.type in (2, 3):
                counts[key.keycode][key.type - 2] += 1
        return {keycode: tuple(value) for keycode, value in counts.items()}

    def button_event_counts(self, button):
        class XButtonEvent(ctypes.Structure):
            _fields_ = [
                ("type", ctypes.c_int), ("serial", ctypes.c_ulong),
                ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
                ("window", ctypes.c_ulong), ("root", ctypes.c_ulong),
                ("subwindow", ctypes.c_ulong), ("time", ctypes.c_ulong),
                ("x", ctypes.c_int), ("y", ctypes.c_int),
                ("x_root", ctypes.c_int), ("y_root", ctypes.c_int),
                ("state", ctypes.c_uint), ("button", ctypes.c_uint),
                ("same_screen", ctypes.c_int),
            ]

        self.x11.XSync(self.display, 0)
        presses = releases = 0
        while self.x11.XPending(self.display):
            event = ctypes.create_string_buffer(192)
            self.x11.XNextEvent(self.display, ctypes.byref(event))
            button_event = ctypes.cast(event, ctypes.POINTER(XButtonEvent)).contents
            if button_event.window == self.xid and button_event.button == button:
                if button_event.type == 4:
                    presses += 1
                elif button_event.type == 5:
                    releases += 1
        return presses, releases

    def pointer_position(self):
        self.x11.XQueryPointer.argtypes = [
            ctypes.c_void_p, ctypes.c_ulong,
            ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_uint),
        ]
        root_x = ctypes.c_int()
        root_y = ctypes.c_int()
        win_x = ctypes.c_int()
        win_y = ctypes.c_int()
        mask = ctypes.c_uint()
        root_return = ctypes.c_ulong()
        child_return = ctypes.c_ulong()
        root = self.x11.XDefaultRootWindow(self.display)
        if not self.x11.XQueryPointer(self.display, root,
                                      ctypes.byref(root_return), ctypes.byref(child_return),
                                      ctypes.byref(root_x), ctypes.byref(root_y),
                                      ctypes.byref(win_x), ctypes.byref(win_y),
                                      ctypes.byref(mask)):
            raise RuntimeError("XQueryPointer failed on isolated Xvfb")
        return root_x.value, root_y.value

    def input_focus(self):
        window = ctypes.c_ulong()
        revert = ctypes.c_int()
        if not self.x11.XGetInputFocus(self.display, ctypes.byref(window), ctypes.byref(revert)):
            raise RuntimeError("XGetInputFocus failed on isolated Xvfb")
        return int(window.value)

    def grab_server(self):
        self.x11.XGrabServer(self.display)
        self.x11.XSync(self.display, 0)

    def ungrab_server(self):
        self.x11.XUngrabServer(self.display)
        self.x11.XSync(self.display, 0)

    def replace_incarnation_marker(self, low, high):
        atom = self.x11.XInternAtom(self.display, b"_MAVERICK_WINDOW_INCARNATION", 0)
        cardinal = self.x11.XInternAtom(self.display, b"CARDINAL", 0)
        values = (ctypes.c_ulong * 2)(low, high)
        self.x11.XChangeProperty(
            self.display, self.xid, atom, cardinal, 32, 0,
            ctypes.cast(values, ctypes.c_void_p), 2,
        )
        self.x11.XSync(self.display, 0)

    def destroy(self):
        self.x11.XDestroyWindow(self.display, self.xid)
        self.x11.XSync(self.display, 0)


def main():
    display = free_display()
    runtime = pathlib.Path(tempfile.mkdtemp(prefix="maverick-observed-lab-"))
    env = os.environ.copy()
    env.pop("XAUTHORITY", None)
    env.update(
        DISPLAY=display,
        XDG_RUNTIME_DIR=str(runtime),
        XDG_CONFIG_HOME=str(runtime / "config"),
        XDG_STATE_HOME=str(runtime / "state"),
        XDG_CACHE_HOME=str(runtime / "cache"),
    )
    config = runtime / "config/maverick"
    config.mkdir(parents=True)
    # Non-zero borders exercise the X11 distinction between the configured
    # client interior and the server's complete geometry observation.
    (config / "config.toml").write_text(
        "[general]\nborder_width = 4\n[autostart]\ncommands = []\n"
    )
    children = []
    xlib_clients = []

    def start(argv):
        child = subprocess.Popen(argv, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        children.append(child)
        return child

    try:
        start(["Xvfb", display, "-screen", "0", "1200x800x24", "-nolisten", "tcp"])
        wait_for(lambda: subprocess.run(["xdpyinfo"], env=env, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL).returncode == 0,
                 "isolated Xvfb did not start")
        wm_process = start([str(MAVERICK), "--name", "stage1-observed"])
        control_dir = runtime / "maverick"
        sock_path = wait_for(
            lambda: next(control_dir.glob("*/control.sock"), None) if control_dir.exists() else None,
            "Maverick control socket did not start",
        )
        initial_identity = json.loads(send(sock_path, "identify"))
        generation = initial_identity["wm_generation"]
        session_id = initial_identity["session_id"]
        # Route maverickctl through the ordinary managed-session resolver even
        # while the socket path is temporarily fronted by the test relay.
        session_dir = runtime / "maverick" / session_id
        session_dir.mkdir(parents=True, exist_ok=True)
        (session_dir / "session.json").write_text(json.dumps({
            "name": session_id,
            "owner_uid": os.getuid(),
            "wm_pid": wm_process.pid,
            "wm_start_time": proc_start_time(wm_process.pid),
            "state": "running",
            "display": display,
        }))
        unnegotiated = send(sock_path, f"operate2 {generation} 48000 1 grow_col 1")
        assert unnegotiated.startswith("error protocol:"), unnegotiated

        # A zero delta must remain a semantic no-op, with no fabricated server
        # observation when Maverick issued no ConfigureWindow request.
        start(["xterm", "-geometry", "80x24+20+20"])
        first_id = wait_for(
            lambda: (value if (value := subprocess.run(
                ["xdotool", "search", "--class", "XTerm"],
                env=env, text=True, capture_output=True,
            )).returncode == 0 else None),
            "first XTerm window did not start",
        ).stdout.strip().split()[0]
        first_xid = int(first_id)
        wait_for(
            lambda: any(
                window["id"] == first_xid
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            ),
            "first XTerm was not managed before the initial resize",
        )
        lease = 48101
        unchanged = json.loads(send(sock_path, f"operate2 {generation} {lease} 1 grow_col 0", v2=True))
        assert unchanged["execution"] == "completed_unchanged", unchanged
        recovered = json.loads(send(sock_path, f"result {generation} {lease} 1", v2=True))
        assert recovered == unchanged, (unchanged, recovered)
        too_late = cancel_operation(sock_path, generation, lease, 1)
        assert too_late["cancellation"] == "too_late", too_late
        single_submit = json.loads(
            send(sock_path, f"operate2 {generation} 48108 1 grow_col -40", v2=True)
        )
        single = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48108 1", v2=True)
            ))["observation"] != "pending" else None),
            "single-window resize observation did not settle",
        )
        assert single_submit["execution"] == "completed_changed", single_submit
        assert single["execution"] == "completed_changed", single
        assert single["observation"] == "matched", single
        assert len(single["windows"]) == 1, single
        assert single["windows"][0]["expected"] == single["windows"][0]["observed"], single
        assert single["windows"][0]["observed"]["border_width"] == 4, single
        assert query_x11_geometry(env, single["windows"][0]["window"]["xid"]) == single["windows"][0]["observed"], single
        subprocess.run(["xdotool", "windowclose", first_id], env=env, check=True)
        wait_for(
            lambda: not any(
                column["windows"]
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
            ),
            "destroyed target stayed managed",
        )
        gone = json.loads(send(sock_path, f"operate2 {generation} 48103 1 grow_col 5", v2=True))
        assert gone["execution"] == "rejected" and gone["reason"] == "no_target_column", gone
        assert gone["windows"] == [], gone

        # A real XResizeRedirect client refuses the requested interior size.
        # The server still applies the requested position and reports the
        # resulting geometry, which must be a mismatch rather than a match.
        redirect_client = XlibWindow(display, resize_redirect=True)
        xlib_clients.append(redirect_client)

        def redirected_window_tree():
            tree = json.loads(send(sock_path, "query tree"))
            found = any(
                window["id"] == redirect_client.xid
                for monitor in tree["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            )
            return tree if found else None

        wait_for(redirected_window_tree, "ResizeRedirect client was not managed")
        mismatch_submit = json.loads(
            send(sock_path, f"operate2 {generation} 48109 1 grow_col -40", v2=True)
        )
        mismatch = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48109 1", v2=True)
            ))["observation"] != "pending" else None),
            "ResizeRedirect geometry did not produce an observation",
        )
        assert mismatch_submit["execution"] == "completed_changed", mismatch_submit
        assert mismatch["execution"] == "completed_changed", mismatch
        assert mismatch["observation"] == "mismatch", mismatch
        assert len(mismatch["windows"]) == 1, mismatch
        mismatch_window = mismatch["windows"][0]
        assert mismatch_window["expected"] != mismatch_window["observed"], mismatch
        assert mismatch_window["expected"]["width"] != mismatch_window["observed"]["width"], mismatch
        assert query_x11_geometry(env, redirect_client.xid) == mismatch_window["observed"], mismatch
        redirect_client.close()
        wait_for(
            lambda: not any(
                column["windows"]
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
            ),
            "destroyed ResizeRedirect target stayed managed",
        )

        # Keep a ResizeRedirect target in the left column. First shrink it
        # normally, then add a right-hand column and grow the left column while
        # its x coordinate stays fixed. The server applies no geometry change
        # for the refused width/height and therefore emits no ConfigureNotify
        # for that target; destroying it while its evidence is pending must
        # settle that member as target_closed.
        close_during_observation_client = XlibWindow(display)
        xlib_clients.append(close_during_observation_client)
        close_xid = close_during_observation_client.xid
        wait_for(
            lambda: any(
                window["id"] == close_xid
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            ),
            "target-close fixture was not managed",
        )
        shrink = json.loads(
            send(sock_path, f"operate2 {generation} 48111 1 grow_col -40", v2=True)
        )
        shrink = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48111 1", v2=True)
            ))["observation"] != "pending" else None),
            "target-close fixture did not shrink",
        )
        assert shrink["execution"] == "completed_changed", shrink
        assert shrink["observation"] == "matched", shrink
        assert len(shrink["windows"]) == 1, shrink

        start(["xterm", "-geometry", "80x24+300+20"])
        second_xterm_id = wait_for(
            lambda: (value if (value := subprocess.run(
                ["xdotool", "search", "--class", "XTerm"],
                env=env,
                text=True,
                capture_output=True,
            )).returncode == 0 else None),
            "second column window did not start",
        ).stdout.strip().split()[-1]
        second_xid = int(second_xterm_id)
        wait_for(
            lambda: any(
                window["id"] == second_xid
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            ),
            "second column window was not managed",
        )
        assert send(sock_path, f"dispatch focus_window:{hex(close_xid)}") == "ok"
        close_during_observation_client.set_resize_redirect()
        wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, "query focused")
            ))["window"] == close_xid else None),
            "ResizeRedirect target did not regain focus",
        )

        def focused_left_column():
            tree = json.loads(send(sock_path, "query tree"))
            windows = [
                window
                for monitor in tree["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            ]
            return next((window for window in windows if window["id"] == close_xid), None)

        left_before_grow = wait_for(
            focused_left_column,
            "ResizeRedirect target disappeared before the growth operation",
        )
        close_submit = json.loads(
            send(sock_path, f"operate2 {generation} 48111 2 grow_col 20", v2=True)
        )
        pending_close = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48111 2", v2=True)
            ))["observation"] == "pending" and any(
                item["window"]["xid"] == second_xid and item["status"] == "matched"
                for item in value["windows"]
            ) else None),
            "ResizeRedirect target did not remain pending alongside its matched sibling",
        )
        assert close_submit["execution"] == "completed_changed", close_submit
        assert len(pending_close["windows"]) == 2, pending_close
        closing_member = next(
            item for item in pending_close["windows"] if item["window"]["xid"] == close_xid
        )
        assert closing_member["before"]["x"] == closing_member["expected"]["x"], pending_close
        assert closing_member["before"]["width"] != closing_member["expected"]["width"], pending_close
        assert closing_member["status"] == "pending", pending_close
        assert left_before_grow["geom"][0] == closing_member["before"]["x"], pending_close
        assert query_x11_geometry(env, close_xid) == closing_member["before"], pending_close
        close_during_observation_client.destroy()
        closed_during_observation = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48111 2", v2=True)
            ))["observation"] != "pending" else None),
            "destroyed pending target did not settle",
        )
        assert closed_during_observation["observation"] == "target_closed", closed_during_observation
        assert next(
            item for item in closed_during_observation["windows"]
            if item["window"]["xid"] == close_xid
        )["status"] == "target_closed", closed_during_observation
        close_during_observation_client.close()
        subprocess.run(["xdotool", "windowclose", second_xterm_id], env=env, check=True)
        wait_for(
            lambda: not any(
                column["windows"]
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
            ),
            "target-close fixture left managed windows behind",
        )

        # Two independently managed windows are in the fixed operation target
        # set. Drop the submitter before reading, then recover by the same key.
        start(["xterm", "-geometry", "80x24+20+20"])
        time.sleep(0.5)
        start(["xterm", "-geometry", "80x24+300+20"])
        time.sleep(0.7)
        ids = subprocess.check_output(["xdotool", "search", "--class", "XTerm"], env=env, text=True).split()
        if len(ids) < 2:
            raise AssertionError(f"expected two XTerm windows, got {ids}")
        subprocess.run(["xdotool", "windowfocus", ids[-1]], env=env, check=True)
        time.sleep(0.1)

        hinted_client = XlibWindow(display, fixed_hints=True)
        xlib_clients.append(hinted_client)
        constrained_clients = {
            mode: XlibWindow(display, hint_mode=mode, transient_for=int(ids[0]))
            for mode in ("minimum", "maximum", "increments")
        }
        xlib_clients.extend(constrained_clients.values())

        def hinted_float_tree():
            tree = json.loads(send(sock_path, "query tree"))
            found = any(
                window["id"] == hinted_client.xid
                for monitor in tree["monitors"]
                for workspace in monitor["workspaces"]
                for window in workspace["floats"]
            )
            return tree if found else None

        hinted_tree = wait_for(hinted_float_tree, "fixed-size ICCCM client was not managed as a float")
        hinted_window = next(
            window
            for monitor in hinted_tree["monitors"]
            for workspace in monitor["workspaces"]
            for window in workspace["floats"]
            if window["id"] == hinted_client.xid
        )
        assert hinted_window["geom"][2:] == [200, 120], hinted_window

        def constrained_float_tree():
            tree = json.loads(send(sock_path, "query tree"))
            floats = {
                window["id"]: window
                for monitor in tree["monitors"]
                for workspace in monitor["workspaces"]
                for window in workspace["floats"]
            }
            return (tree, floats) if all(
                client.xid in floats for client in constrained_clients.values()
            ) else None

        _, constrained_floats = wait_for(
            constrained_float_tree, "ICCCM constrained transients were not managed as floats"
        )
        minimum_geom = constrained_floats[constrained_clients["minimum"].xid]["geom"]
        assert minimum_geom[2] >= 240 and minimum_geom[3] >= 160, minimum_geom
        maximum_geom = constrained_floats[constrained_clients["maximum"].xid]["geom"]
        assert maximum_geom[2] <= 260 and maximum_geom[3] <= 180, maximum_geom
        increment_geom = constrained_floats[constrained_clients["increments"].xid]["geom"]
        assert increment_geom[2] >= 100 and increment_geom[3] >= 80, increment_geom
        assert (increment_geom[2] - 100) % 20 == 0, increment_geom
        assert (increment_geom[3] - 80) % 10 == 0, increment_geom
        assert all(
            query_x11_geometry(env, client.xid) == {
                "x": geom[0], "y": geom[1], "width": geom[2], "height": geom[3],
                "border_width": 4,
            }
            for client in constrained_clients.values()
            for geom in [constrained_floats[client.xid]["geom"]]
        ), constrained_floats

        lease = 48102
        delayed_socket, delayed_reader = begin_v2(
            sock_path, f"operate2 {generation} {lease} 1 grow_col 80"
        )
        result = wait_for(
            lambda: json.loads(send(sock_path, f"result {generation} {lease} 1", v2=True)),
            "operation result was not retained",
        )
        result = wait_for(
            lambda: (value if (value := json.loads(send(sock_path, f"result {generation} {lease} 1", v2=True)))
                     ["observation"] != "pending" else None),
            "X11 observations did not settle",
        )
        assert result["execution"] == "completed_changed", result
        assert result["observation"] == "matched", result
        assert len(result["windows"]) >= 2, result
        assert all(item["status"] == "matched" for item in result["windows"]), result
        assert all(item["expected"] == item["observed"] for item in result["windows"]), result
        assert all(item["observed"]["border_width"] == 4 for item in result["windows"]), result
        assert all(
            query_x11_geometry(env, item["window"]["xid"]) == item["observed"]
            for item in result["windows"]
        ), result
        excluded_hint_xids = {hinted_client.xid} | {
            client.xid for client in constrained_clients.values()
        }
        assert all(
            item["window"]["xid"] not in excluded_hint_xids for item in result["windows"]
        ), result
        # The WM settled every X11 event while this client held its socket open
        # and did not read the operation reply.
        delayed_reply = json.loads(delayed_reader.readline())
        delayed_socket.close()
        assert delayed_reply["execution"] == "completed_changed", delayed_reply
        cli_result = None
        timeout_result = None
        if MAVERICKCTL.is_file():
            submit = subprocess.run(
                [str(MAVERICKCTL), "resize-observed", session_id, "20", str(lease), "2"],
                env=env, text=True, capture_output=True, check=True,
            )
            assert json.loads(submit.stdout)["sequence"] == 2, submit.stdout
            cli_result = wait_for(
                lambda: (value if (value := json.loads(subprocess.run(
                    [str(MAVERICKCTL), "operation-result", session_id, str(lease), "2"],
                    env=env, text=True, capture_output=True, check=True,
                ).stdout))["observation"] != "pending" else None),
                "maverickctl could not recover its observed resize",
            )
            assert cli_result["observation"] == "matched", cli_result
            assert all(item["expected"] == item["observed"] for item in cli_result["windows"]), cli_result
            sequence_tree = json.loads(send(sock_path, "query tree"))
            sequence_managed = {
                window["id"]
                for monitor in sequence_tree["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            }
            sequence_focused = json.loads(send(sock_path, "query focused"))["window"]
            sequence_xid = next(
                (
                    int(candidate)
                    for candidate in ids
                    if int(candidate) in sequence_managed
                    and int(candidate) != sequence_focused
                ),
                None,
            )
            assert sequence_xid is not None, sequence_tree
            sequence_width = query_x11_geometry(env, sequence_xid)["width"]
            sequence_delta = -45 if sequence_width > 500 else 45
            sequence_plan = runtime / "sequence.json"
            sequence_plan.write_text(json.dumps({
                "version": 1,
                "steps": [
                    {"run": {"kind": "resize_column", "xid": sequence_xid, "delta": sequence_delta}},
                    {"require": {"observation": "matched"}},
                ],
            }))
            sequence_run = subprocess.run(
                [str(MAVERICKCTL), "sequence", "run", session_id, str(sequence_plan)],
                env=env, text=True, capture_output=True, check=True,
            )
            sequence_records = [json.loads(line) for line in sequence_run.stdout.splitlines()]
            assert sequence_records[0]["status"] == "started", sequence_records
            assert sequence_records[0]["generation"] == generation, sequence_records
            assert sequence_records[1]["sequence"] == 1, sequence_records
            sequence_evidence = sequence_records[1]["result"]
            assert sequence_evidence["execution"] == "completed_changed", sequence_evidence
            assert sequence_evidence["observation"] == "matched", sequence_evidence
            assert sequence_evidence["windows"], sequence_evidence
            assert all(
                item["status"] == "matched" and item["expected"] == item["observed"]
                for item in sequence_evidence["windows"]
            ), sequence_evidence
            assert sequence_records[-1]["status"] == "completed", sequence_records
            assert sequence_records[-1]["operations"] == 1, sequence_records
            with DelayedOperationReply(sock_path, lease, 3) as relay:
                timed_out_process = subprocess.Popen(
                    [str(MAVERICKCTL), "resize-observed", session_id, "20", str(lease), "3"],
                    env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                )
                assert relay.delayed_request_seen.wait(timeout=2), (
                    "control relay did not hold the coordinator response"
                )
                # Keep the request coordinator blocked past execution while the
                # WM continues to consume X11 map and destroy events.
                during_delay_client = XlibWindow(display, fixed_hints=True)
                xlib_clients.append(during_delay_client)

                def delayed_client_is_managed():
                    tree = json.loads(send(sock_path, "query tree"))
                    return any(
                        window["id"] == during_delay_client.xid
                        for monitor in tree["monitors"]
                        for workspace in monitor["workspaces"]
                        for window in workspace["floats"]
                    )

                wait_for(
                    delayed_client_is_managed,
                    "WM did not process X11 map while the coordinator response was delayed",
                )
                during_delay_client.destroy()
                wait_for(
                    lambda: not delayed_client_is_managed(),
                    "WM did not process X11 destroy while the coordinator response was delayed",
                )
                timed_out_stdout, timed_out_stderr = timed_out_process.communicate(timeout=6)
                timed_out_submit = subprocess.CompletedProcess(
                    timed_out_process.args,
                    timed_out_process.returncode,
                    timed_out_stdout,
                    timed_out_stderr,
                )
            assert timed_out_submit.returncode == 0, (
                timed_out_submit.stdout,
                timed_out_submit.stderr,
            )
            timeout_result = json.loads(timed_out_submit.stdout)
            assert timeout_result["sequence"] == 3, timeout_result
            assert timeout_result["execution"] == "completed_changed", timeout_result
            assert timeout_result["observation"] == "matched", timeout_result
            assert all(
                item["expected"] == item["observed"] for item in timeout_result["windows"]
            ), timeout_result
            assert json.loads(send(sock_path, f"result {generation} {lease} 3", v2=True)) == timeout_result
            retry_after_timeout = json.loads(
                send(sock_path, f"operate2 {generation} {lease} 3 grow_col 999", v2=True)
            )
            assert retry_after_timeout == timeout_result, (retry_after_timeout, timeout_result)
        send(sock_path, f"operate2 {generation} 48106 1 grow_col 20", v2=True)
        send(sock_path, f"operate2 {generation} 48106 2 grow_col 20", v2=True)
        successive = wait_for(
            lambda: (value if (value := json.loads(send(sock_path, f"result {generation} 48106 1", v2=True)))
                     ["observation"] != "pending" else None),
            "first successive operation did not settle",
        )
        successive_latest = wait_for(
            lambda: (value if (value := json.loads(send(sock_path, f"result {generation} 48106 2", v2=True)))
                     ["observation"] != "pending" else None),
            "second successive operation did not settle",
        )
        assert successive["observation"] in ("matched", "superseded"), successive
        assert all(item["status"] in ("matched", "superseded") for item in successive["windows"]), successive
        assert successive_latest["observation"] in ("matched", "superseded"), successive_latest
        assert all(
            item["status"] in ("matched", "superseded") for item in successive_latest["windows"]
        ), successive_latest

        # Exercise the real bounded history through Maverick's IPC path. A
        # single monotonically increasing sequence avoids consuming one lease
        # slot per request; after overflow the oldest evidence must be reported
        # unavailable while the newest result remains recoverable.
        newest_pressure_record = None
        for sequence in range(1, 301):
            newest_pressure_record = json.loads(
                send(sock_path, f"operate2 {generation} 48107 {sequence} grow_col 0", v2=True)
            )
            assert newest_pressure_record["execution"] == "completed_unchanged", newest_pressure_record
        evicted_pressure_record = json.loads(
            send(sock_path, f"result {generation} 48107 1", v2=True)
        )
        retained_pressure_record = json.loads(
            send(sock_path, f"result {generation} 48107 300", v2=True)
        )
        assert evicted_pressure_record["observation"] == "unavailable", evicted_pressure_record
        assert retained_pressure_record == newest_pressure_record, (
            retained_pressure_record,
            newest_pressure_record,
        )

        # Xlib's client resource base is reused after disconnect on Xvfb. Keep
        # the old operation key and verify the new lifecycle receives a new
        # Maverick incarnation even though the numeric XID repeats.
        old_client = XlibWindow(display)
        xlib_clients.append(old_client)
        reused_xid = old_client.xid
        def reused_xid_managed():
            return any(
                window["id"] == reused_xid
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            )

        wait_for(reused_xid_managed, "old XID instance was not managed")
        send(sock_path, f"operate2 {generation} 48105 1 grow_col 30", v2=True, read_reply=False)
        old_execution = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48105 1", v2=True)
            ))["execution"] in ("completed_changed", "completed_unchanged") else None),
            "old XID operation was not executed",
        )
        assert any(
            item["window"]["xid"] == reused_xid for item in old_execution["windows"]
        ), old_execution
        old_client.close()
        wait_for(lambda: not reused_xid_managed(), "old XID instance stayed managed after close")
        new_client = XlibWindow(display)
        xlib_clients.append(new_client)
        assert new_client.xid == reused_xid, (hex(reused_xid), hex(new_client.xid))
        wait_for(reused_xid_managed, "reused XID was not managed as a new instance")
        old_result = wait_for(
            lambda: (value if (value := json.loads(send(sock_path, f"result {generation} 48105 1", v2=True)))
                     ["observation"] != "pending" else None),
            "old incarnation evidence did not settle",
        )
        duplicate_after_lost_reply = json.loads(
            send(sock_path, f"operate2 {generation} 48105 1 grow_col 999", v2=True)
        )
        assert duplicate_after_lost_reply == old_result, (
            duplicate_after_lost_reply,
            old_result,
        )
        old_window = next(
            (item for item in old_result["windows"] if item["window"]["xid"] == reused_xid), None
        )
        assert old_window is not None, old_result
        old_incarnation = old_window["window"]["incarnation"]
        old_lifecycle_status = old_window["status"]
        assert old_lifecycle_status in ("matched", "target_closed", "superseded", "timeout"), old_window
        wait_for(
            lambda: any(
                window["id"] == reused_xid
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            ),
            "XID-reused window was not newly managed",
        )
        reused_operation = json.loads(
            send(sock_path, f"operate2 {generation} 48105 2 grow_col 15", v2=True)
        )
        reused_operation = wait_for(
            lambda: (value if (value := json.loads(send(sock_path, f"result {generation} 48105 2", v2=True)))
                     ["observation"] != "pending" else None),
            "new XID incarnation evidence did not settle",
        )
        new_window = next(
            (item for item in reused_operation["windows"] if item["window"]["xid"] == reused_xid), None
        )
        assert new_window is not None, reused_operation
        assert new_window["window"]["incarnation"] != old_incarnation, (old_result, reused_operation)
        assert json.loads(send(sock_path, f"result {generation} 48105 1", v2=True)) == old_result
        old_capture_target = next(
            item for item in old_result["windows"]
            if item["window"]["xid"] == reused_xid
        )
        if old_capture_target["status"] == "matched":
            stale_capture_path = runtime / "stale-incarnation.ppm"
            stale_capture = subprocess.run(
                [str(MAVERICKCTL), "window", "capture-observed", session_id,
                 hex(reused_xid), "48105", "1", str(stale_capture_path)],
                env=env, text=True, capture_output=True,
            )
            assert stale_capture.returncode != 0, stale_capture.stdout
            assert "incarnation changed" in stale_capture.stderr, stale_capture.stderr
            assert not stale_capture_path.exists()
        new_client.close()

        focused_before_resize = json.loads(send(sock_path, "query focused"))["window"]
        resize_xid = next(int(value) for value in ids if int(value) != focused_before_resize)
        resize_before = query_x11_geometry(env, resize_xid)
        resize_delta = -45 if resize_before["width"] > 500 else 45
        targeted_resize = resize_window_observed(
            sock_path, generation, 48113, 1, resize_xid, resize_delta
        )
        targeted_resize = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48113 1", v2=True)
            ))["observation"] != "pending" else None),
            "targeted resize did not settle",
        )
        assert targeted_resize["execution"] == "completed_changed", targeted_resize
        assert targeted_resize["observation"] == "matched", targeted_resize
        resize_window = next(
            item for item in targeted_resize["windows"]
            if item["window"]["xid"] == resize_xid
        )
        assert resize_window["status"] == "matched", targeted_resize
        assert resize_window["before"] != resize_window["expected"], targeted_resize
        assert resize_window["expected"] == resize_window["observed"], targeted_resize
        assert json.loads(send(sock_path, "query focused"))["window"] == focused_before_resize

        resize_cli_submit = subprocess.run(
            [str(MAVERICKCTL), "resize-window-observed", session_id,
             hex(resize_xid), "-20", "48113", "2"],
            env=env, text=True, capture_output=True, check=True,
        )
        assert json.loads(resize_cli_submit.stdout)["sequence"] == 2, resize_cli_submit.stdout
        targeted_resize_cli = wait_for(
            lambda: (value if (value := json.loads(subprocess.run(
                [str(MAVERICKCTL), "operation-result", session_id, "48113", "2"],
                env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ).stdout))["observation"] != "pending" else None),
            "maverickctl targeted resize did not settle",
        )
        assert targeted_resize_cli["execution"] == "completed_changed", targeted_resize_cli
        assert targeted_resize_cli["observation"] == "matched", targeted_resize_cli
        assert any(item["window"]["xid"] == resize_xid
                   and item["expected"] == item["observed"]
                   for item in targeted_resize_cli["windows"]), targeted_resize_cli
        capture_path = runtime / "matched-window.ppm"
        capture_cli = subprocess.run(
            [str(MAVERICKCTL), "window", "capture-observed", session_id,
             hex(resize_xid), "48113", "2", str(capture_path)],
            env=env, text=True, capture_output=True, check=True,
        )
        capture_result = json.loads(capture_cli.stdout)
        assert capture_result["captured"] is True, capture_result
        assert capture_result["synchronized_after_observation"] is True, capture_result
        assert capture_result["xid"] == resize_xid, capture_result
        ppm = capture_path.read_bytes()
        ppm_header = ppm.split(b"\n", 3)
        header, pixels = ppm_header[0], ppm_header[3]
        assert header == b"P6", ppm[:32]
        dimensions = ppm_header[1].split()
        assert tuple(map(int, dimensions)) == (
            capture_result["width"], capture_result["height"]
        ), capture_result
        assert len(pixels) == capture_result["width"] * capture_result["height"] * 3
        assert capture_path.stat().st_mode & 0o777 == 0o600
        overwrite = subprocess.run(
            [str(MAVERICKCTL), "window", "capture-observed", session_id,
             hex(resize_xid), "48113", "2", str(capture_path)],
            env=env, text=True, capture_output=True,
        )
        assert overwrite.returncode != 0, "capture unexpectedly overwrote an existing file"

        wide_key = str(2**64 - 1)
        wide_submit = subprocess.run(
            [str(MAVERICKCTL), "resize-window-observed", session_id,
             hex(resize_xid), "-10", wide_key, wide_key],
            env=env, text=True, capture_output=True,
        )
        assert wide_submit.returncode == 0, wide_submit.stderr
        assert json.loads(wide_submit.stdout)["sequence"] == 2**64 - 1
        wide_evidence = wait_for(
            lambda: (value if (value := json.loads(subprocess.run(
                [str(MAVERICKCTL), "operation-result", session_id, wide_key, wide_key],
                env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ).stdout))["observation"] != "pending" else None),
            "full-width operation key did not settle",
        )
        assert wide_evidence["execution"] == "completed_changed", wide_evidence
        assert wide_evidence["observation"] == "matched", wide_evidence
        wide_capture_path = runtime / "wide-key.ppm"
        wide_capture = subprocess.run(
            [str(MAVERICKCTL), "window", "capture-observed", session_id,
             hex(resize_xid), wide_key, wide_key, str(wide_capture_path)],
            env=env, text=True, capture_output=True, check=True,
        )
        assert json.loads(wide_capture.stdout)["captured"] is True

        capture_client = XlibWindow(display, background=0x0000FF00)
        xlib_clients.append(capture_client)
        wait_for(
            lambda: any(
                window["id"] == capture_client.xid
                for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
            ),
            "green capture target was not managed",
        )
        green_resize = resize_window_observed(
            sock_path, generation, 48114, 1, capture_client.xid, 15
        )
        green_resize = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48114 1", v2=True)
            ))["observation"] != "pending" else None),
            "green target resize did not settle",
        )
        assert green_resize["observation"] == "matched", green_resize
        green_capture_path = runtime / "green-window.ppm"
        green_capture = subprocess.run(
            [str(MAVERICKCTL), "window", "capture-observed", session_id,
             hex(capture_client.xid), "48114", "1", str(green_capture_path)],
            env=env, text=True, capture_output=True, check=True,
        )
        green_result = json.loads(green_capture.stdout)
        green_payload = green_capture_path.read_bytes().split(b"\n", 3)[3]
        assert any(
            green_payload[offset] < 8
            and green_payload[offset + 1] > 247
            and green_payload[offset + 2] < 8
            for offset in range(0, len(green_payload), 3)
        ), (green_result, green_resize, "root capture omitted the target's green pixels")

        targeted_xid = int(ids[0])
        targeted_enter = set_fullscreen_observed(
            sock_path, generation, 48112, 1, targeted_xid, True
        )
        targeted_enter = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48112 1", v2=True)
            ))["observation"] != "pending" else None),
            "targeted fullscreen enter did not settle",
        )
        assert targeted_enter["execution"] == "completed_changed", targeted_enter
        assert targeted_enter["observation"] == "matched", targeted_enter
        assert targeted_enter["windows"], targeted_enter
        assert all(item["status"] == "matched" for item in targeted_enter["windows"]), targeted_enter
        assert all(item["expected"] == item["observed"] for item in targeted_enter["windows"]), targeted_enter
        assert any(item["window"]["xid"] == targeted_xid for item in targeted_enter["windows"]), targeted_enter
        targeted_repeat = set_fullscreen_observed(
            sock_path, generation, 48112, 2, targeted_xid, True
        )
        assert targeted_repeat["execution"] == "completed_unchanged", targeted_repeat
        assert targeted_repeat["observation"] == "unavailable", targeted_repeat
        assert not targeted_repeat["windows"], targeted_repeat
        targeted_leave = set_fullscreen_observed(
            sock_path, generation, 48112, 3, targeted_xid, False
        )
        targeted_leave = wait_for(
            lambda: (value if (value := json.loads(
                send(sock_path, f"result {generation} 48112 3", v2=True)
            ))["observation"] != "pending" else None),
            "targeted fullscreen clear did not settle",
        )
        assert targeted_leave["execution"] == "completed_changed", targeted_leave
        assert targeted_leave["observation"] == "matched", targeted_leave

        if MAVERICKCTL.is_file():
            with MCPClient(MAVERICKCTL, env) as mcp:
                mcp_identity = mcp.call("identify_instance", {"session": session_id})
                assert mcp_identity["wm_generation"] == generation, mcp_identity
                mcp_resize_xid = int(ids[-1])
                mcp_resize_delta = (
                    -100 if query_x11_geometry(env, mcp_resize_xid)["width"] > 600 else 100
                )
                cancelled_automation = mcp.call(
                    "automation_start",
                    {"session": session_id, "plan": {
                        "version": 1,
                        "steps": [
                            {"sleep_ms": 5000},
                            {"run": {"kind": "resize_column", "xid": mcp_resize_xid,
                                     "delta": mcp_resize_delta}},
                        ],
                    }},
                )
                assert cancelled_automation["state"] == "running", cancelled_automation
                automation_dir = runtime / "state/maverickctl/automations"
                automation_record = automation_dir / (cancelled_automation["id"] + ".json")
                automation_record = wait_for(
                    lambda: automation_record if automation_record.is_file() else None,
                    "automation journal was not created",
                )
                assert automation_dir.stat().st_mode & 0o777 == 0o700
                assert automation_record.stat().st_mode & 0o777 == 0o600
                # Workers and journals outlive the MCP stdio process.
                mcp.close()
                mcp = MCPClient(MAVERICKCTL, env)
                assert mcp.call("identify_instance", {"session": session_id})[
                    "wm_generation"
                ] == generation
                persisted_status = mcp.call(
                    "automation_status", {"id": cancelled_automation["id"]}
                )
                assert persisted_status["state"] == "running", persisted_status
                stop_request = mcp.call(
                    "automation_stop", {"id": cancelled_automation["id"]}
                )
                assert stop_request["stop_requested"] is True, stop_request
                cancelled_status = wait_for(
                    lambda: (value if (value := mcp.call(
                        "automation_status", {"id": cancelled_automation["id"]}
                    ))["state"] == "cancelled" else None),
                    "MCP automation did not observe cancellation during its delay",
                )
                assert len(cancelled_status["events"]) == 1, cancelled_status
                assert cancelled_status["events"][0]["status"] == "started", cancelled_status
                automation_plan = {
                    "version": 1,
                    "steps": [
                        {"run": {"kind": "resize_column", "xid": mcp_resize_xid,
                                 "delta": mcp_resize_delta}},
                        {"sleep_ms": 5000},
                        {"require": {"observation": "matched"}},
                    ],
                }
                completed_automation = mcp.call(
                    "automation_start", {"session": session_id, "plan": automation_plan}
                )
                automation_record = automation_dir / (completed_automation["id"] + ".json")

                def operation_checkpoint():
                    if not automation_record.is_file():
                        return None
                    value = json.loads(automation_record.read_text())
                    if value["state"] == "running" and any(
                        "result" in event for event in value["events"]
                    ):
                        return value
                    return None

                checkpoint = wait_for(
                    operation_checkpoint,
                    "automation did not persist the completed operation before its delay",
                )
                timer_checkpoint_path = automation_dir / (completed_automation["id"] + ".timer")

                def active_timer_checkpoint():
                    if not timer_checkpoint_path.is_file():
                        return None
                    value = json.loads(timer_checkpoint_path.read_text())
                    return value["active"] if value.get("active") else None

                original_timer = wait_for(
                    active_timer_checkpoint,
                    "automation did not persist its timer deadline",
                )
                time.sleep(2)
                worker_pid = checkpoint["pid"]
                assert worker_pid > 0, checkpoint
                assert proc_start_time(worker_pid) == checkpoint["process_start"], checkpoint
                os.kill(worker_pid, signal.SIGKILL)
                mcp.close()
                mcp = MCPClient(MAVERICKCTL, env)
                recovery_started = time.monotonic()
                resumed_status = wait_for(
                    lambda: (value if (value := mcp.call(
                        "automation_status", {"id": completed_automation["id"]}
                    ))["state"] == "running" else None),
                    "MCP automation worker was not restarted after its recovery backoff",
                )
                resumed_timer = wait_for(
                    active_timer_checkpoint,
                    "recovered automation lost its active timer checkpoint",
                )
                assert resumed_timer == original_timer, (original_timer, resumed_timer)
                automation_result = wait_for(
                    lambda: (value if (value := mcp.call(
                        "automation_status", {"id": completed_automation["id"]}
                    ))["state"] == "completed" else None),
                    "MCP automation failed to complete its observed operation",
                )
                assert time.monotonic() - recovery_started < 4.5, automation_result
                assert not timer_checkpoint_path.exists(), timer_checkpoint_path
                assert automation_result["result"]["operations"] == 1, automation_result
                assert automation_result["events"][1]["result"]["observation"] == "matched", automation_result
                assert automation_result["events_total"] == 2, automation_result
                assert automation_result["event_offset"] == 0, automation_result
                operation_evidence = automation_result["events"][1]["result"]
                assert operation_evidence["windows"], operation_evidence
                assert all(
                    query_x11_geometry(env, item["window"]["xid"]) == item["observed"]
                    for item in operation_evidence["windows"]
                ), operation_evidence
                mcp.close()
                mcp = MCPClient(MAVERICKCTL, env)
                automation_result = mcp.call(
                    "automation_status", {"id": completed_automation["id"]}
                )
                assert automation_result["state"] == "completed", automation_result
                assert automation_result["events"][1]["result"]["observation"] == "matched", automation_result
                retained_automations = mcp.call("automation_list", {})
                assert {item["id"] for item in retained_automations["automations"]} >= {
                    cancelled_automation["id"], completed_automation["id"]
                }, retained_automations
                mcp_submit = mcp.call(
                    "resize_window_column",
                    {"session": session_id, "generation": generation,
                     "xid": mcp_resize_xid, "delta_pixels": mcp_resize_delta,
                     "lease": 48120, "sequence": 1},
                )
                assert mcp_submit["execution"] == "completed_changed", mcp_submit
                mcp_evidence = wait_for(
                    lambda: (value if (value := mcp.call(
                        "operation_result",
                        {"session": session_id, "generation": generation,
                         "lease": 48120, "sequence": 1},
                    ))["observation"] != "pending" else None),
                    "MCP operation evidence did not settle",
                )
                assert mcp_evidence["observation"] == "matched", mcp_evidence
                assert len(mcp_evidence["windows"]) >= 2, mcp_evidence
                assert all(item["status"] == "matched" for item in mcp_evidence["windows"]), mcp_evidence
                assert all(item["expected"] == item["observed"] for item in mcp_evidence["windows"]), mcp_evidence
                assert json.loads(send(
                    sock_path, f"result {generation} 48120 1", v2=True
                )) == mcp_evidence
                mcp_capture_path = runtime / "mcp-window.ppm"
                mcp_capture = mcp.call(
                    "capture_observed_window",
                    {"session": session_id, "generation": generation,
                     "xid": mcp_resize_xid, "lease": 48120, "sequence": 1,
                     "output": str(mcp_capture_path)},
                )
                assert mcp_capture["captured"] is True, mcp_capture
                assert mcp_capture["synchronized_after_observation"] is True, mcp_capture
                assert mcp_capture_path.is_file(), mcp_capture
                focus_before = json.loads(send(sock_path, "query focused"))["window"]
                mcp_focus_xid = int(ids[0])
                if mcp_focus_xid == focus_before:
                    mcp_focus_xid = int(ids[-1])
                mcp_focus_submit = mcp.call(
                    "focus_window",
                    {"session": session_id, "generation": generation,
                     "xid": mcp_focus_xid, "lease": 48115, "sequence": 1},
                )
                assert mcp_focus_submit["execution"] == "completed_changed", mcp_focus_submit
                mcp_focus_result = wait_for(
                    lambda: (value if (value := mcp.call(
                        "operation_result",
                        {"session": session_id, "generation": generation,
                         "lease": 48115, "sequence": 1},
                    ))["observation"] != "pending" else None),
                    "MCP focus evidence did not settle",
                )
                focus_evidence = mcp_focus_result["focus"]
                assert mcp_focus_result["observation"] == "matched", mcp_focus_result
                assert focus_evidence["status"] == "matched", mcp_focus_result
                assert focus_evidence["expected"]["xid"] == mcp_focus_xid, mcp_focus_result
                assert focus_evidence["observed"]["xid"] == mcp_focus_xid, mcp_focus_result
                assert focus_evidence["observed_sequence"] >= focus_evidence["request_sequence"], mcp_focus_result
                assert json.loads(send(sock_path, "query focused"))["window"] == mcp_focus_xid
                if focus_before is not None:
                    restore_focus = mcp.call(
                        "focus_window",
                        {"session": session_id, "generation": generation,
                         "xid": focus_before, "lease": 48115, "sequence": 2},
                    )
                    assert restore_focus["execution"] == "completed_changed", restore_focus
                    restored_focus = wait_for(
                        lambda: (value if (value := mcp.call(
                            "operation_result",
                            {"session": session_id, "generation": generation,
                             "lease": 48115, "sequence": 2},
                        ))["observation"] != "pending" else None),
                        "MCP focus restoration evidence did not settle",
                    )
                    assert restored_focus["observation"] == "matched", restored_focus
                    assert json.loads(send(sock_path, "query focused"))["window"] == focus_before

        if MAVERICKCTL.is_file():
            key_target = XlibWindow(display)
            xlib_clients.append(key_target)
            key_target.select_key_events()
            wait_for(
                lambda: any(
                    window["id"] == key_target.xid
                    for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                    for workspace in monitor["workspaces"]
                    for column in workspace["columns"]
                    for window in column["windows"]
                ),
                "key input target was not managed",
            )
            tree_for_focus = json.loads(send(sock_path, "query tree"))
            active_workspace = next(
                workspace
                for monitor in tree_for_focus["monitors"]
                for workspace in monitor["workspaces"]
                if workspace["index"] == monitor["active_ws"]
            )
            prior_focus = next(
                window["id"]
                for column in active_workspace["columns"]
                for window in column["windows"]
                if window["id"] != key_target.xid
            )
            subprocess.run(
                [str(MAVERICKCTL), "focus-window-observed", session_id,
                 hex(prior_focus), "48118", "1"],
                env=env, text=True, capture_output=True, check=True,
            )
            wait_for(
                lambda: key_target.input_focus() == prior_focus,
                "could not establish the pre-input server focus",
            )
            old_focus = key_target.input_focus()
            assert old_focus == prior_focus, (old_focus, prior_focus)
            keycode = 38
            key_target.grab_server()
            try:
                key_input = subprocess.Popen(
                    [str(MAVERICKCTL), "input-keycode-observed", session_id,
                     hex(key_target.xid), str(keycode), "48116", "1"],
                    env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                )
                wait_for(
                    lambda: json.loads(send(
                        sock_path, "result " + generation + " 48116 1", v2=True
                    )).get("execution") == "queued",
                    "XTEST worker did not remain queued behind the server grab",
                )
                busy_result = subprocess.run(
                    [str(MAVERICKCTL), "input-keycode-observed", session_id,
                     hex(key_target.xid), str(keycode), "48116", "2"],
                    env=env, text=True, capture_output=True, check=True,
                )
                busy_evidence = json.loads(busy_result.stdout)
                assert busy_evidence["execution"] == "rejected", busy_evidence
                assert busy_evidence["reason"] == "input_worker_busy", busy_evidence
                started = time.monotonic()
                json.loads(send(sock_path, "query tree"))
                assert time.monotonic() - started < 0.5, "WM blocked behind the XTEST worker"
                stdout, stderr = key_input.communicate(timeout=6)
                assert key_input.returncode == 0, (stdout, stderr)
                timed_out_input = json.loads(stdout)
                assert timed_out_input["execution"] == "queued", timed_out_input
                assert timed_out_input["input"]["server_processed"] is False, timed_out_input
            finally:
                key_target.ungrab_server()
            input_evidence = wait_for(
                lambda: (value if (value := json.loads(send(
                    sock_path, f"result {generation} 48116 1", v2=True
                )))["execution"] != "queued" else None),
                "timed-out key input did not complete after recovery",
            )
            assert input_evidence["execution"] == "completed_changed", input_evidence
            assert input_evidence["observation"] == "unavailable", input_evidence
            assert input_evidence["reason"] == \
                "server_input_processed_application_handling_unverified", input_evidence
            assert input_evidence["input"] == {
                "window": input_evidence["input"]["window"],
                "keycode": keycode,
                "keycodes": [keycode],
                "server_processed": True,
                "pointer": None,
            }, input_evidence
            assert input_evidence["input"]["window"]["xid"] == key_target.xid, input_evidence
            assert input_evidence["input"]["window"]["generation"] == generation, input_evidence
            assert key_target.key_event_counts(keycode) == (1, 1), input_evidence
            assert key_target.input_focus() == old_focus, input_evidence
            chord_codes = [37, 38]
            chord = subprocess.run(
                [str(MAVERICKCTL), "input-keycodes-observed", session_id,
                 hex(key_target.xid), ",".join(map(str, chord_codes)), "48119", "1"],
                env=env, text=True, capture_output=True, check=True,
            )
            chord_evidence = json.loads(chord.stdout)
            assert chord_evidence["execution"] == "completed_changed", chord_evidence
            assert chord_evidence["input"]["keycodes"] == chord_codes, chord_evidence
            assert chord_evidence["input"]["server_processed"] is True, chord_evidence
            assert key_target.key_event_counts_many(chord_codes) == {
                code: (1, 1) for code in chord_codes
            }, chord_evidence
            assert key_target.input_focus() == old_focus, chord_evidence
            with MCPClient(MAVERICKCTL, env) as mcp:
                mcp_chord = mcp.call(
                    "input_keycodes",
                    {"session": session_id, "generation": generation,
                     "xid": key_target.xid, "keycodes": chord_codes,
                     "lease": 48122, "sequence": 1},
                )
                assert mcp_chord["execution"] == "completed_changed", mcp_chord
                assert mcp_chord["input"]["keycodes"] == chord_codes, mcp_chord
                assert mcp_chord["input"]["server_processed"] is True, mcp_chord
            assert key_target.key_event_counts_many(chord_codes) == {
                code: (1, 1) for code in chord_codes
            }, mcp_chord
            assert key_target.input_focus() == old_focus, mcp_chord
            chord_plan_path = runtime / "key-chord-sequence.json"
            chord_plan_path.write_text(json.dumps({
                "version": 1,
                "steps": [{"run": {"kind": "keycodes", "xid": key_target.xid,
                                     "keycodes": chord_codes}}],
            }))
            chord_sequence = subprocess.run(
                [str(MAVERICKCTL), "sequence", "run", session_id,
                 str(chord_plan_path), "--allow-input"],
                env=env, text=True, capture_output=True, check=True,
            )
            chord_sequence_records = [json.loads(line) for line in chord_sequence.stdout.splitlines()]
            assert any(
                item.get("result", item).get("execution") == "completed_changed"
                and item.get("result", item).get("input", {}).get("keycodes") == chord_codes
                for item in chord_sequence_records
            ), chord_sequence.stdout
            assert key_target.key_event_counts_many(chord_codes) == {
                code: (1, 1) for code in chord_codes
            }, chord_sequence.stdout
            assert key_target.input_focus() == old_focus, chord_sequence.stdout
            with MCPClient(MAVERICKCTL, env) as mcp:
                chord_automation = mcp.call(
                    "automation_start",
                    {"session": session_id, "plan": {
                        "version": 1,
                        "steps": [{"run": {"kind": "keycodes", "xid": key_target.xid,
                                             "keycodes": chord_codes}}],
                    }},
                )
                chord_automation_result = wait_for(
                    lambda: (value if (value := mcp.call(
                        "automation_status", {"id": chord_automation["id"]}
                    ))["state"] == "completed" else None),
                    "persistent automation did not complete its key chord",
                )
                automation_evidence = chord_automation_result["events"][1]["result"]
                assert automation_evidence["execution"] == "completed_changed", automation_evidence
                assert automation_evidence["input"]["keycodes"] == chord_codes, automation_evidence
                assert automation_evidence["input"]["server_processed"] is True, automation_evidence
            assert key_target.key_event_counts_many(chord_codes) == {
                code: (1, 1) for code in chord_codes
            }, chord_automation_result
            assert key_target.input_focus() == old_focus, chord_automation_result
            with MCPClient(MAVERICKCTL, env) as mcp:
                mcp_input = mcp.call(
                    "input_keycode",
                    {"session": session_id, "generation": generation,
                     "xid": key_target.xid, "keycode": keycode,
                     "lease": 48117, "sequence": 1},
                )
                assert mcp_input["execution"] == "completed_changed", mcp_input
                assert mcp_input["input"]["server_processed"] is True, mcp_input
            assert key_target.key_event_counts(keycode) == (1, 1)
            assert key_target.input_focus() == old_focus
            subprocess.run(
                [str(MAVERICKCTL), "focus-window-observed", session_id,
                 hex(key_target.xid), "48118", "2"],
                env=env, text=True, capture_output=True, check=True,
            )
            wait_for(lambda: key_target.input_focus() == key_target.xid,
                     "pointer target could not be made visible and focused")
            pointer_prior_focus = key_target.input_focus()
            key_target.raise_window()
            old_pointer = key_target.pointer_position()
            key_geometry = query_x11_geometry(env, key_target.xid)
            click_x = key_geometry["width"] // 2
            click_y = key_geometry["height"] // 2
            pointer_result = subprocess.run(
                [str(MAVERICKCTL), "input-pointer-observed", session_id,
                 hex(key_target.xid), str(click_x), str(click_y), "1", "48116", "4"],
                env=env, text=True, capture_output=True, check=True,
            )
            pointer_evidence = json.loads(pointer_result.stdout)
            assert pointer_evidence["execution"] == "completed_changed", pointer_evidence
            assert pointer_evidence["observation"] == "unavailable", pointer_evidence
            assert pointer_evidence["input"]["keycode"] is None, pointer_evidence
            assert pointer_evidence["input"]["pointer"] == {"x": click_x, "y": click_y, "button": 1}, pointer_evidence
            assert pointer_evidence["input"]["server_processed"] is True, pointer_evidence
            assert key_target.button_event_counts(1) == (1, 1), pointer_evidence
            assert key_target.pointer_position() == old_pointer, pointer_evidence
            assert key_target.input_focus() == pointer_prior_focus, pointer_evidence
            with MCPClient(MAVERICKCTL, env) as mcp:
                mcp_pointer = mcp.call(
                    "input_pointer",
                    {"session": session_id, "generation": generation,
                     "xid": key_target.xid, "x": click_x, "y": click_y, "button": 1,
                     "lease": 48117, "sequence": 2},
                )
                assert mcp_pointer["execution"] == "completed_changed", mcp_pointer
                assert mcp_pointer["input"]["pointer"] == {"x": click_x, "y": click_y, "button": 1}, mcp_pointer
            assert key_target.button_event_counts(1) == (1, 1), mcp_pointer
            assert key_target.pointer_position() == old_pointer, mcp_pointer
            assert key_target.input_focus() == pointer_prior_focus, mcp_pointer
            subprocess.run(
                [str(MAVERICKCTL), "focus-window-observed", session_id,
                 hex(old_focus), "48118", "3"],
                env=env, text=True, capture_output=True, check=True,
            )
            wait_for(lambda: key_target.input_focus() == old_focus,
                     "could not restore the pre-pointer laboratory focus")
            key_target.grab_server()
            try:
                stale_input = subprocess.Popen(
                    [str(MAVERICKCTL), "input-keycode-observed", session_id,
                     hex(key_target.xid), str(keycode), "48116", "5"],
                    env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                )
                def stale_input_status():
                    reply = json.loads(send(
                        sock_path, f"result {generation} 48116 5", v2=True
                    ))
                    return reply if reply.get("execution") is not None else None

                stale_queued = wait_for(
                    stale_input_status,
                    "stale-incarnation input did not enter operation history",
                )
                assert stale_queued.get("execution") == "queued", stale_queued
                key_target.replace_incarnation_marker(0xDEADBEEF, 0xDEADBEEF)
            finally:
                key_target.ungrab_server()
            stale_stdout, stale_stderr = stale_input.communicate(timeout=5)
            assert stale_input.returncode == 0, (stale_stdout, stale_stderr)
            stale_evidence = json.loads(stale_stdout)
            assert stale_evidence["execution"] == "failed", stale_evidence
            assert stale_evidence["reason"] == "target_incarnation_mismatch", stale_evidence
            assert key_target.key_event_counts(keycode) == (0, 0), stale_evidence
            assert key_target.input_focus() == old_focus, stale_evidence

        # Send a named, non-focused window to a different View on its own
        # monitor. The legacy CLI reply is only a queue receipt, so verify the
        # resulting WM tree and unchanged focus separately.
        tree_before_move = json.loads(send(sock_path, "query tree"))
        monitor = next(item for item in tree_before_move["monitors"] if item["index"] == 0)
        active_index = monitor["active_ws"]
        active_workspace = next(item for item in monitor["workspaces"] if item["index"] == active_index)
        focus_before_view_move = json.loads(send(sock_path, "query focused"))["window"]
        move_target = next(
            window["id"] for column in active_workspace["columns"]
            for window in column["windows"]
            if window["id"] != focus_before_view_move
        )
        source_column_width = next(
            column["width"] for column in active_workspace["columns"]
            if any(window["id"] == move_target for window in column["windows"])
        )
        destination_index = (active_index + 1) % len(monitor["workspaces"])
        destination_view = destination_index + 1
        subprocess.run(
            [str(MAVERICKCTL), "window", "send-view", session_id,
             hex(move_target), str(destination_view)],
            env=env, text=True, capture_output=True, check=True,
        )
        def moved_target_to_destination():
            tree = json.loads(send(sock_path, "query tree"))
            locations = [
                (workspace["index"], column)
                for monitor in tree["monitors"]
                for workspace in monitor["workspaces"]
                for column in workspace["columns"]
                for window in column["windows"]
                if window["id"] == move_target
            ]
            return tree if len(locations) == 1 and locations[0][0] == destination_index else None

        moved_tree = wait_for(
            moved_target_to_destination,
            "targeted View move did not reach its destination",
        )
        destination_column = next(
            column for monitor in moved_tree["monitors"]
            for workspace in monitor["workspaces"]
            if workspace["index"] == destination_index
            for column in workspace["columns"]
            if any(window["id"] == move_target for window in column["windows"])
        )
        assert abs(destination_column["width"] - source_column_width) < 1.0, (
            source_column_width, destination_column["width"]
        )
        assert json.loads(send(sock_path, "query focused"))["window"] == focus_before_view_move

        observed_destination_index = (destination_index + 1) % len(monitor["workspaces"])
        observed_destination_view = observed_destination_index + 1
        observed_view_move = json.loads(subprocess.run(
            [str(MAVERICKCTL), "window", "send-view-observed", session_id,
             hex(move_target), str(observed_destination_view), "48130", "1"],
            env=env, text=True, capture_output=True, check=True,
        ).stdout)
        assert observed_view_move["execution"] == "completed_changed", observed_view_move
        observed_view_move = wait_for(
            lambda: (value if (value := json.loads(send(
                sock_path, f"result {generation} 48130 1", v2=True
            )))['observation'] != "pending" else None),
            "CLI View-move observation did not settle",
        )
        assert observed_view_move["observation"] == "matched", observed_view_move
        view_evidence = observed_view_move["view_move"]
        assert view_evidence["window"]["xid"] == move_target, observed_view_move
        assert view_evidence["window"]["incarnation"] > 0, observed_view_move
        assert view_evidence["expected_view"] > 0, observed_view_move
        assert view_evidence["expected_desktop"] == observed_destination_index, observed_view_move
        assert view_evidence["observed_desktop"] == observed_destination_index, observed_view_move
        assert view_evidence["observed_sequence"] == view_evidence["request_sequence"], observed_view_move
        desktop_property = subprocess.check_output(
            ["xprop", "-id", hex(move_target), "_NET_WM_DESKTOP"],
            env=env, text=True,
        )
        assert desktop_property.rstrip().endswith(f"= {observed_destination_index}"), desktop_property
        assert json.loads(send(sock_path, "query focused"))["window"] == focus_before_view_move
        with MCPClient(MAVERICKCTL, env) as mcp:
            mcp_view_move = mcp.call(
                "move_window_to_view",
                {"session": session_id, "generation": generation,
                 "xid": move_target, "view": destination_view,
                 "lease": 48131, "sequence": 1},
            )
            assert mcp_view_move["execution"] == "completed_changed", mcp_view_move
            mcp_view_move = wait_for(
                lambda: (value if (value := mcp.call(
                    "operation_result",
                    {"session": session_id, "generation": generation,
                     "lease": 48131, "sequence": 1},
                ))["observation"] != "pending" else None),
                "MCP View-move observation did not settle",
            )
            assert mcp_view_move["observation"] == "matched", mcp_view_move
            assert mcp_view_move["view_move"]["window"]["incarnation"] == view_evidence["window"]["incarnation"], mcp_view_move
            assert mcp_view_move["view_move"]["observed_sequence"] == mcp_view_move["view_move"]["request_sequence"], mcp_view_move

        geometry_target = constrained_clients["increments"].xid
        tree_before_float_geometry = json.loads(send(sock_path, "query tree"))
        geometry_target_location = next(
            (monitor, workspace)
            for monitor in tree_before_float_geometry["monitors"]
            for workspace in monitor["workspaces"]
            if any(window["id"] == geometry_target for window in workspace["floats"])
        )
        assert geometry_target_location[1]["index"] == geometry_target_location[0]["active_ws"]
        tiled_target = next(
            window["id"] for column in geometry_target_location[1]["columns"]
            for window in column["windows"]
            if window["id"] != move_target
        )
        tiled_geometry = json.loads(subprocess.run(
            [str(MAVERICKCTL), "window", "geometry-observed", session_id,
             hex(tiled_target), "80", "100", "440", "280", "48134", "1"],
            env=env, text=True, capture_output=True, check=True,
        ).stdout)
        assert tiled_geometry["execution"] == "rejected", tiled_geometry
        assert tiled_geometry["reason"] == "target_not_floating", tiled_geometry
        assert tiled_geometry["observation"] == "unavailable" and not tiled_geometry["windows"], tiled_geometry
        cli_float_geometry = json.loads(subprocess.run(
            [str(MAVERICKCTL), "window", "geometry-observed", session_id,
             hex(geometry_target), "80", "100", "440", "280", "48132", "1"],
            env=env, text=True, capture_output=True, check=True,
        ).stdout)
        assert cli_float_geometry["execution"] == "completed_changed", cli_float_geometry
        cli_float_geometry = wait_for(
            lambda: (value if (value := json.loads(send(
                sock_path, f"result {generation} 48132 1", v2=True
            )))['observation'] != "pending" else None),
            "CLI floating geometry observation did not settle",
        )
        assert cli_float_geometry["observation"] == "matched", cli_float_geometry
        cli_float_window = cli_float_geometry["windows"][0]
        assert cli_float_window["expected"] == cli_float_window["observed"], cli_float_geometry
        assert cli_float_window["observed"] == query_x11_geometry(env, geometry_target), cli_float_geometry
        assert (cli_float_window["observed"]["width"] - 100) % 20 == 0, cli_float_geometry
        assert (cli_float_window["observed"]["height"] - 80) % 10 == 0, cli_float_geometry

        with MCPClient(MAVERICKCTL, env) as mcp:
            mcp_float_geometry = mcp.call(
                "set_window_geometry",
                {"session": session_id, "generation": generation,
                 "xid": geometry_target, "x": 160, "y": 140,
                 "width": 400, "height": 300, "lease": 48133, "sequence": 1},
            )
            assert mcp_float_geometry["execution"] == "completed_changed", mcp_float_geometry
            mcp_float_geometry = wait_for(
                lambda: (value if (value := mcp.call(
                    "operation_result",
                    {"session": session_id, "generation": generation,
                     "lease": 48133, "sequence": 1},
                ))["observation"] != "pending" else None),
                "MCP floating geometry observation did not settle",
            )
            assert mcp_float_geometry["observation"] == "matched", mcp_float_geometry
            assert mcp_float_geometry["windows"][0]["expected"] == mcp_float_geometry["windows"][0]["observed"], mcp_float_geometry
            assert mcp_float_geometry["windows"][0]["observed"] == query_x11_geometry(env, geometry_target), mcp_float_geometry

        fullscreen_id = json.loads(send(sock_path, "query focused"))["window"]
        subprocess.run(
            [str(MAVERICKCTL), "focus-window-observed", session_id,
             hex(int(fullscreen_id)), "48119", "1"],
            env=env, text=True, capture_output=True, check=True,
        )
        subprocess.run(
            ["wmctrl", "-i", "-r", hex(int(fullscreen_id)), "-b", "add,fullscreen"],
            env=env, check=True,
        )
        wait_for(
            lambda: (
                json.loads(send(sock_path, "query focused"))["window"] == int(fullscreen_id)
                and any(
                    window["id"] == int(fullscreen_id) and window["fullscreen"]
                    for monitor in json.loads(send(sock_path, "query tree"))["monitors"]
                    for workspace in monitor["workspaces"]
                    for column in workspace["columns"]
                    for window in column["windows"]
                )
            ),
            "fullscreen target was not focused with fullscreen policy applied",
        )
        fullscreen = json.loads(send(sock_path, f"operate2 {generation} 48104 1 grow_col 25", v2=True))
        assert fullscreen["execution"] == "rejected", fullscreen
        assert fullscreen["reason"] == "fullscreen_policy", fullscreen
        assert fullscreen["observation"] == "unavailable" and not fullscreen["windows"], fullscreen
        assert send(sock_path, "restart") == "ok"

        def restarted_identity():
            try:
                return json.loads(send(sock_path, "identify"))
            except (OSError, json.JSONDecodeError):
                return None

        new_identity = wait_for(
            lambda: (value if (value := restarted_identity())
                     and value["wm_generation"] != generation else None),
            "WM restart did not publish a fresh generation",
            seconds=10,
        )
        assert new_identity["session_id"] == session_id, new_identity
        after_restart = json.loads(
            send(sock_path, f"result {generation} {lease} 1", v2=True)
        )
        assert after_restart["observation"] == "unavailable", after_restart
        print(json.dumps({"generation": generation, "unchanged": unchanged,
                          "single_window": single,
                          "geometry_mismatch": mismatch,
                          "destroyed_during_observation": closed_during_observation,
                          "destroyed_before_execute": gone, "multi_window": result,
                          "maverickctl": cli_result,
                          "client_timeout_recovery": timeout_result,
                          "successive": [successive, successive_latest],
                          "targeted_resize": {"protocol": targeted_resize,
                                               "maverickctl": targeted_resize_cli,
                                               "focus_before": focused_before_resize,
                                               "target_xid": resize_xid,
                                               "before": resize_before},
                          "targeted_fullscreen": {"enter": targeted_enter,
                                                  "repeat": targeted_repeat,
                                                  "leave": targeted_leave},
                          "xid_reuse": {"xid": reused_xid, "old_incarnation": old_incarnation,
                                        "new_incarnation": new_window["window"]["incarnation"],
                                        "old_status": old_lifecycle_status,
                                        "duplicate_recovery": duplicate_after_lost_reply},
                          "fullscreen": fullscreen,
                          "view_move": {"window": move_target,
                                        "destination_view": destination_view,
                                        "preserved_column_width": destination_column["width"],
                                        "focus": focus_before_view_move,
                                        "observed": observed_view_move,
                                        "mcp": mcp_view_move},
                          "floating_geometry": {"window": geometry_target,
                                                "tiled_rejection": tiled_geometry,
                                                "cli": cli_float_geometry,
                                                "mcp": mcp_float_geometry},
                          "restart": {"new_generation": new_identity["wm_generation"],
                                      "session_id": new_identity["session_id"],
                                      "old_result": after_restart}}, sort_keys=True))
    finally:
        # Close probe connections before stopping Xvfb; Xlib otherwise prints
        # a fatal I/O error during interpreter shutdown and hides assertions.
        for xlib_client in xlib_clients:
            xlib_client.close()
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
        shutil.rmtree(runtime, ignore_errors=True)


if __name__ == "__main__":
    main()
