#!/usr/bin/env python3
"""Check floating-window layers and focus on a private Xvfb display."""
import argparse
from collections import Counter
import json
import math
import os
from pathlib import Path
import x11_driver as x11
import re
import select
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent


def line(pipe):
    if not select.select([pipe], [], [], 5)[0]:
        raise RuntimeError("server or probe response timed out")
    value = pipe.readline().strip()
    if not value:
        raise RuntimeError("server or probe exited")
    return value


def wait_for(predicate, message):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.03)
    raise AssertionError(message)


def distribution(values):
    ordered = sorted(values)
    return {"count": len(ordered), "p50": round(statistics.median(ordered), 3),
            "p95": round(ordered[math.ceil(0.95 * len(ordered)) - 1], 3),
            "max": round(ordered[-1], 3)}


def process_sample(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    rss = int(Path(f"/proc/{pid}/statm").read_text().split()[1]) * os.sysconf("SC_PAGE_SIZE") / 1024
    return cpu, rss


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wm", default=str(ROOT / "target/release/maverick"))
    parser.add_argument("--case", choices=("layers", "focus", "vertical", "transients", "metadata", "profile", "urgency"), default="focus")
    parser.add_argument("--clients", type=int, default=10, help="profile: total clients, including two floats")
    parser.add_argument("--actions", type=int, default=100, help="profile: successive focus requests")
    parser.add_argument("--idle-seconds", type=float, default=2, help="profile: idle sampling interval")
    parser.add_argument("--trace-output", type=Path, help="profile: enable and save the existing WM trace")
    parser.add_argument("--request-output", type=Path, help="profile: save test-only raw XCB submission records")
    parser.add_argument("--focus-pattern", choices=("cycle", "repeat"), default="cycle")
    args = parser.parse_args()
    if not 2 <= args.clients <= 200 or not 1 <= args.actions <= 10000 or not 0 < args.idle_seconds <= 30:
        parser.error("expected 2..200 clients, 1..10000 actions and 0..30 idle seconds")
    if args.trace_output and args.case != "profile":
        parser.error("--trace-output requires --case profile")
    if args.request_output and (args.case != "profile" or args.trace_output):
        parser.error("--request-output requires profile without --trace-output")
    processes = []
    with tempfile.TemporaryDirectory(prefix="mfloat-", dir="/tmp") as directory:
        directory = Path(directory)
        env = {key: value for key, value in os.environ.items() if not key.startswith("MAVERICK_")}
        for key in ("XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"):
            path = directory / key
            path.mkdir(mode=0o700)
            env[key] = str(path)
        if args.trace_output:
            env["MAVERICK_TRACE"] = "1"
            env["MAVERICK_TRACE_PATH"] = str(directory / "wm.trace")
        config = directory / "config.toml"
        appearance = ("border_width = 3\n[colors]\nnormal = 0x222222\n"
                      "focused = 0x00ff00\nurgent = 0xff0000\n") if args.case == "urgency" else ""
        config.write_text("[general]\nfocus_mouse = false\nwarp_cursor = false\n" + appearance +
                          "[autostart]\ncommands = []\n")
        helper = directory / "probe"
        subprocess.run(["cc", "-Wall", "-Wextra", "-Werror", str(ROOT / "tests/stacking-probe.c"),
                        "-o", str(helper), "-lX11"], check=True)
        wm_env = dict(env)
        if args.request_output:
            shim = directory / "requests.so"
            subprocess.run(["cc", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC",
                            str(ROOT / "tests/xcb-request-profile.c"), "-o", str(shim), "-ldl"], check=True)
            wm_env["LD_PRELOAD"] = str(shim)
            wm_env["MAVERICK_XCB_PROFILE_PATH"] = str(directory / "requests.jsonl")
        with (directory / "wm.log").open("w+") as log:
            try:
                server = subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "800x600x24",
                                           "-nolisten", "tcp", "-noreset"], stdout=subprocess.PIPE,
                                          stderr=log, text=True, env=env)
                processes.append(server)
                env["DISPLAY"] = ":" + line(server.stdout)
                wm_env["DISPLAY"] = env["DISPLAY"]
                wm = subprocess.Popen([args.wm, "--config", str(config)],
                                      env=wm_env, stdout=log, stderr=log)
                processes.append(wm)

                def ready():
                    if wm.poll() is not None:
                        raise RuntimeError("Maverick exited during startup")

                    return "window id #" in x11.prop(env, "_NET_SUPPORTING_WM_CHECK")

                wait_for(ready, "WM did not claim the private display")
                probes = {}

                def launch(parent=None):
                    words = [str(helper)]
                    if parent is not None:
                        words += ["--transient-for", str(parent)]
                    probe = subprocess.Popen(words, env=env, stdin=subprocess.PIPE,
                                             stdout=subprocess.PIPE, stderr=log, text=True)
                    processes.append(probe)
                    win = int(line(probe.stdout))
                    probes[win] = probe
                    wait_for(lambda: len(x11.windows(env)) == len(probes),
                             "client was not managed")
                    return win

                def command(win, text):
                    probe = probes[win]
                    probe.stdin.write(text + "\n")
                    probe.stdin.flush()
                    return line(probe.stdout)

                def above(upper, lower):
                    first, second, *_ = map(int, command(upper, f"check {lower}").split())
                    if not first > second >= 0:
                        return False
                    if args.case == "metadata":
                        value = subprocess.check_output(["xprop", "-root", "_NET_CLIENT_LIST_STACKING"],
                                                        env=env, text=True, timeout=3)
                        order = [int(win, 16) for win in re.findall(r"0x[0-9a-fA-F]+", value)]
                        assert len(order) == len(set(order)), "stack metadata contains duplicate windows"
                        return upper in order and lower in order and order.index(upper) > order.index(lower)
                    return True

                def focus(win):
                    x11.activate(env, win)
                    wait_for(lambda: f"0x{win:x}" in subprocess.check_output(
                        ["xprop", "-root", "_NET_ACTIVE_WINDOW"], env=env, text=True, timeout=3),
                        "focus did not reach the requested window")

                a = launch()
                if args.case == "vertical":
                    b = launch()
                    focus(b)
                    x11.key(env, "super+ctrl+j")

                    def rows():
                        y = {w: int(command(w, "check").split()[3]) for w in (a, b)}
                        return sorted(y, key=y.get) if y[a] != y[b] else []

                    def key(chord):
                        subprocess.run(["xdotool", "key", "--clearmodifiers", chord],
                                       env=env, check=True, timeout=5)

                    def focused(win):
                        return f"0x{win:x}" in subprocess.check_output(
                            ["xprop", "-root", "_NET_ACTIVE_WINDOW"], env=env, text=True, timeout=3)

                    wait_for(lambda: rows() == [a, b], "columns were not merged")
                    key("super+k")
                    wait_for(lambda: focused(a), "Super+K did not navigate from the collapsed row")
                    key("super+j")
                    wait_for(lambda: focused(b), "Super+J did not navigate to the next row")
                    key("super+shift+k")
                    wait_for(lambda: rows() == [b, a] and focused(b), "Super+Shift+K did not move the focused row up")
                    key("super+shift+j")
                    wait_for(lambda: rows() == [a, b] and focused(b), "Super+Shift+J did not move the focused row down")
                    print("PASS: default vertical focus and movement shortcuts work after merging columns", flush=True)
                    wm.terminate()
                    assert wm.wait(timeout=5) == 0
                    return
                focus(a)
                x11.key(env, "super+shift+space")
                b = launch()
                wait_for(lambda: above(a, b), "new tile covered an existing float")
                focus(b)
                wait_for(lambda: above(a, b), "focusing a tile covered an existing float")
                print("PASS: a new or focused tile stays below an existing float", flush=True)
                if args.case == "urgency":
                    command(a, "state 1 _NET_WM_STATE_DEMANDS_ATTENTION")
                    wait_for(lambda: "_NET_WM_STATE_DEMANDS_ATTENTION" in subprocess.check_output(
                        ["xprop", "-id", str(a), "_NET_WM_STATE"], env=env, text=True, timeout=3),
                        "urgency was not established")
                    focus(a)
                    wait_for(lambda: "_NET_WM_STATE_DEMANDS_ATTENTION" not in subprocess.check_output(
                        ["xprop", "-id", str(a), "_NET_WM_STATE"], env=env, text=True, timeout=3),
                        "focus did not consume urgency")
                    wait_for(lambda: list(map(int, command(a, "focus-state").split())) == [a, a, 0x00ff00],
                             "focused urgent client did not acquire the focused border color")
                    print("PASS: urgent focus clears attention and paints the focused border", flush=True)
                if args.case != "layers":
                    focus(b)
                    x11.key(env, "super+shift+space")
                    if args.case == "profile":
                        targets = [a, b] + [launch() for _ in range(args.clients - 2)]
                        time.sleep(0.2)
                        idle_cpu, _ = process_sample(wm.pid)
                        idle_start = time.monotonic()
                        time.sleep(args.idle_seconds)
                        idle_wall = time.monotonic() - idle_start
                        after_idle_cpu, _ = process_sample(wm.pid)
                        busy_cpu, _ = process_sample(wm.pid)
                        busy_start = time.monotonic()
                        request_start = time.monotonic_ns()
                        latencies = []
                        for index in range(args.actions):
                            started = time.monotonic()
                            target = targets[index % len(targets)] if args.focus_pattern == "cycle" else targets[-1]
                            x11.activate(env, target)
                            latencies.append((time.monotonic() - started) * 1000)
                            if args.request_output:
                                wait_for(lambda: list(map(int, command(target, "focus-state").split()))[:2] == [target, target],
                                         "real input focus and active window disagree")
                        command(a, "state 1 _NET_WM_STATE_DEMANDS_ATTENTION")
                        wait_for(lambda: "_NET_WM_STATE_DEMANDS_ATTENTION" in subprocess.check_output(
                            ["xprop", "-id", str(a), "_NET_WM_STATE"], env=env, text=True, timeout=3),
                            "workload completion sentinel was not processed")
                        request_end = time.monotonic_ns()
                        busy_wall = time.monotonic() - busy_start
                        after_busy_cpu, rss = process_sample(wm.pid)
                        profile = {"clients": args.clients, "floats": 2, "actions": args.actions,
                                   "focus_pattern": args.focus_pattern,
                                   "request_instrumented": bool(args.request_output),
                                   "trace_enabled": bool(args.trace_output),
                                   "idle_wall_seconds": round(idle_wall, 3),
                                   "idle_wm_cpu_ms": round((after_idle_cpu - idle_cpu) * 1000, 3),
                                   "idle_wm_cpu_percent_one_core": round((after_idle_cpu - idle_cpu) / idle_wall * 100, 3),
                                   "workload_wall_seconds": round(busy_wall, 3),
                                   "workload_wm_cpu_ms": round((after_busy_cpu - busy_cpu) * 1000, 3),
                                   "wm_rss_kib": round(rss),
                                   "activation_round_trip_ms": distribution(latencies)}
                    elif args.case in ("focus", "metadata"):
                        for win, other in ((a, b), (b, a), (a, b)):
                            focus(win)
                            wait_for(lambda: above(win, other), "focused float stayed behind its peer")
                        print("PASS: focusing either float raises it above the other", flush=True)
                        c = launch()
                        wait_for(lambda: above(a, c) and above(b, c), "new tile covered a float")
                        focus(c)
                        # Activation requests from unrelated clients may not steal
                        # fullscreen focus. Explicit user shortcuts may.
                        with config.open("a") as bindings:
                            bindings.write(x11.bindings({f"focus_window:{a}": "Super+a",
                                                        f"focus_window:{c}": "Super+c",
                                                        "toggle_fullscreen": "Super+Shift+f"}))
                        subprocess.run([args.wm, "reload"], env=env, check=True, timeout=5)
                        wait_for(lambda: "reload:" in (directory / "wm.log").read_text(),
                                 "focus shortcuts did not load")
                        x11.key(env, "super+shift+f")
                        wait_for(lambda: above(c, a) and above(c, b), "fullscreen did not cover floats")
                        x11.key(env, "super+a")
                        wait_for(lambda: above(a, c), "focused float did not peek above fullscreen")
                        x11.key(env, "super+c")
                        wait_for(lambda: above(c, a), "fullscreen did not regain its layer")
                        if args.case == "metadata":
                            command(a, "dock")
                            dock = int(command(a, "dockid"))
                            wait_for(lambda: above(c, dock), "published stack put a dock above fullscreen")
                            print("PASS: published stack matches X11 for float focus, fullscreen and docks", flush=True)
                        print("PASS: fullscreen and focused floating peek retain their layers", flush=True)
                    elif args.case == "transients":
                        child = launch(a)
                        grandchild = launch(child)
                        focus(a)
                        wait_for(lambda: above(grandchild, child) and above(child, a) and above(a, b),
                                 "focusing a float buried it or one of its transient descendants")
                        focus(b)
                        wait_for(lambda: above(b, grandchild), "unrelated focused float stayed buried")
                        print("PASS: transient descendants stay above their raised parent", flush=True)
                wm.terminate()
                assert wm.wait(timeout=5) == 0
                if args.case == "profile":
                    if args.request_output:
                        raw = Path(wm_env["MAVERICK_XCB_PROFILE_PATH"]).read_text()
                        records = [json.loads(row) for row in raw.splitlines()]
                        assert records and all(row["sequence"] > 0 for row in records), "request observer failed"
                        measured = [row for row in records if request_start <= row["ns"] <= request_end
                                    and row.get("kind", "submit") == "submit"]
                        counts = Counter(row["opcode"] for row in measured)
                        assert counts[42] >= args.actions, "request observer missed direct focus submissions"
                        profile["raw_xcb_submissions"] = dict(sorted(counts.items()))
                        profile["request_window_monotonic_ns"] = [request_start, request_end]
                        profile["request_measurement_scope"] = "WM RAW submissions including completion sentinel; not flushes or server latency"
                        args.request_output.write_text(raw)
                        # The interceptor and native checks perturb timing. Keep
                        # those runs out of the uninstrumented latency series.
                        for key in list(profile):
                            if key.startswith(("activation_", "workload_", "idle_")):
                                del profile[key]
                    if args.trace_output:
                        trace = Path(env["MAVERICK_TRACE_PATH"]).read_text()
                        args.trace_output.write_text(trace)
                        spans = {}
                        for record in trace.splitlines():
                            if record.startswith("#"):
                                continue
                            _, _, event, fields = record.split("\t", 3)
                            duration = re.search(r"boundary=end duration_ns=(\d+)", fields)
                            if duration and event in ("state_action", "reconcile", "x_flush", "wait"):
                                spans.setdefault(event, []).append(int(duration[1]) / 1_000_000)
                        profile["trace_header"] = trace.splitlines()[0]
                        profile["trace_session_spans_ms"] = {event: distribution(values)
                                                             for event, values in spans.items()}
                    print(json.dumps(profile, indent=2))
            except Exception:
                if "wm" in locals() and wm.poll() is None:
                    print("STATE", x11.windows(env))
                    print(subprocess.check_output(["xprop", "-root", "_NET_CLIENT_LIST_STACKING"],
                                                  env=env, text=True, timeout=3))
                log.flush()
                log.seek(0)
                print(log.read())
                raise
            finally:
                for process in reversed(processes):
                    if process.poll() is None:
                        process.terminate()
                    try:
                        process.wait(timeout=4)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


if __name__ == "__main__":
    main()
