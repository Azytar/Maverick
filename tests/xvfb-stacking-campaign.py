#!/usr/bin/env python3
"""Owned-Xvfb stacking equivalence and separated request/wait/latency campaign."""
import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import x11_driver as x11
import platform
import select
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent


def line(pipe):
    if not select.select([pipe], [], [], 8)[0]:
        raise RuntimeError("private server/probe response timed out")
    value = pipe.readline()
    if not value:
        raise RuntimeError("private server/probe exited")
    return value.strip()


def wait_for(function, message):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        result = function()
        if result:
            return result
        time.sleep(0.005)
    raise AssertionError(message)


def distribution(values):
    return {"count": len(values), "median": statistics.median(values) if values else None,
            "min": min(values) if values else None, "max": max(values) if values else None}


def cpu_ticks(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
    return int(fields[11]) + int(fields[12])


class Session:
    def __init__(self, directory, helper, shim, wm, mode, count, instrumented):
        self.directory, self.mode = directory, mode
        directory.mkdir(mode=0o700)
        self.processes = []
        self.log = (directory / "session.log").open("w+")
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith("MAVERICK_") and k not in ("DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "LD_PRELOAD")}
        for key, short in (("HOME", "home"), ("XDG_RUNTIME_DIR", "rt"), ("XDG_CONFIG_HOME", "cfg"),
                           ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache")):
            path = directory / short
            path.mkdir(mode=0o700)
            self.env[key] = str(path)
        config = directory / "config.toml"
        config.write_text('[general]\nfocus_mouse = false\nwarp_cursor = false\n'
                          '[autostart]\ncommands = []\n[[rules]]\nclass = "stage11"\n'
                          f'float = {str(mode != "tiled").lower()}\ntrue_fullscreen = true\n'
                          + ('sticky = true\n' if mode == 'sticky' else ''))
        try:
            server = self.spawn(["Xvfb", "-displayfd", "1", "-screen", "0", "1280x800x24", "-nolisten", "tcp", "-noreset"],
                                stdout=subprocess.PIPE, stderr=self.log, text=True)
            self.env["DISPLAY"] = ":" + line(server.stdout)
            wm_env = dict(self.env)
            if instrumented:
                wm_env.update(LD_PRELOAD=str(shim), MAVERICK_XCB_PROFILE_PATH=str(directory / "requests.jsonl"))
            self.wm = self.spawn([wm, "--config", str(config)],
                                 env=wm_env, stdout=self.log, stderr=self.log)
            wait_for(lambda: "window id #" in x11.prop(self.env, "_NET_SUPPORTING_WM_CHECK"), "WM did not become ready")
            self.probe = self.spawn([str(helper)], env=self.env, stdin=subprocess.PIPE,
                                    stdout=subprocess.PIPE, stderr=self.log, text=True)
            self.first = int(line(self.probe.stdout))
            self.windows = self.command(f"many {count} {int(mode == 'transient')}")
            assert len(self.windows) == count
            self.settle(count)
            self.shortcuts = {}
            if mode in ("fullscreen", "maximize"):
                # Explicit user actions can focus peers above an overlay, whereas
                # EWMH activation of unrelated clients is deliberately refused.
                modifiers = ("Super", "Ctrl", "Alt", "Super+Ctrl", "Super+Alt",
                             "Ctrl+Alt", "Super+Ctrl+Alt", "Super+Shift")
                self.shortcuts = {win: f"{modifiers[i // 26]}+{chr(97 + i % 26)}"
                                  for i, win in enumerate(self.windows)}
                bindings = {f"focus_window:{win}": key for win, key in self.shortcuts.items()}
                bindings["toggle_fullscreen" if mode == "fullscreen" else "toggle_maximize"] = "Super+F1"
                with config.open("a") as output:
                    output.write(x11.bindings(bindings))
                subprocess.run([wm, "reload"], env=self.env, timeout=5, check=True)
                wait_for(lambda: "reload:" in (directory / "session.log").read_text(),
                         "focus shortcuts did not load")
                self.focus(self.first)
                x11.key(self.env, "super+F1")
                self.settle(count)
        except Exception:
            self.close()
            raise

    def spawn(self, *args, **kwargs):
        process = subprocess.Popen(*args, **kwargs)
        self.processes.append(process)
        return process

    def command(self, text):
        self.probe.stdin.write(text + "\n")
        self.probe.stdin.flush()
        value = line(self.probe.stdout)
        return {"ok": True} if value == "ok" else json.loads(value)

    def settle(self, count):
        def snapshot():
            value = self.command("stack")
            if not value["equal"] or len(value["managed"]) != count:
                return None
            if self.mode == "transient":
                for parent, child in zip(self.windows[::2], self.windows[1::2]):
                    assert value["real"].index(parent) < value["real"].index(child)
            return value
        return wait_for(snapshot, "published stacking differs from independent QueryTree")

    def focus(self, target):
        before = self.command("stack")
        needs_notification = before["active"] != target
        self.command("arm")
        if self.shortcuts:
            x11.key(self.env, self.shortcuts[target].lower())
        else:
            x11.activate(self.env, target)
        result = self.command(f"complete {target} {int(needs_notification)}")
        assert result["complete"], "WM action did not acquire real and active focus"
        return result["focus_ack_ns"]

    def close(self):
        if hasattr(self, "wm") and self.wm.poll() is None:
            self.wm.terminate()
            try:
                self.wm.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.wm.kill()
                self.wm.wait(timeout=3)
        for process in reversed(self.processes):
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=3)
        self.log.flush()
        self.log.close()


def measure(session, count, mode, pattern, actions, instrumented):
    # Warm all protocol/geometry caches, and leave the repeat target selected.
    session.focus(session.windows[-1])
    session.settle(count)
    start_cpu = cpu_ticks(session.wm.pid)
    start = time.monotonic_ns()
    latency = []
    for action in range(actions):
        target = session.windows[action % count] if pattern == "cycle" else session.windows[-1]
        latency.append(session.focus(target))
        # Equivalence is a separate eventual-publication endpoint. Sleep is
        # outside the focus acknowledgement timer and never used as latency.
        time.sleep(0.005)
        state = session.settle(count)
        assert state["active"] == target and state["focus"] == target
    end = time.monotonic_ns()
    ticks = cpu_ticks(session.wm.pid) - start_cpu
    result = dict(clients=count, mode=mode, pattern=pattern, instrumented=instrumented, actions=actions)
    if instrumented:
        records = [json.loads(row) for row in (session.directory / "requests.jsonl").read_text().splitlines()]
        measured = [row for row in records if start <= row["ns"] <= end]
        submits = [row for row in measured if row["kind"] == "submit"]
        replies = [row for row in measured if row["kind"] == "reply_wait"]
        checks = [row for row in measured if row["kind"] == "checked_void"]
        requests = {row["sequence"]: row["opcode"] for row in records if row["kind"] == "submit"}
        tree_waits = [row for row in replies if requests.get(row["sequence"]) == 15]
        assert len([row for row in submits if row["opcode"] == 42]) >= actions
        assert all(row["success"] for row in replies + checks), "X11 reply/check failed during workload"
        result.update(raw_submissions=dict(sorted(Counter(row["opcode"] for row in submits).items())),
                      successful_reply_waits=len(replies), checked_void_calls=len(checks),
                      query_tree_wait_ns=distribution([row["wait_ns"] for row in tree_waits]),
                      checked_void_wait_ns=distribution([row["wait_ns"] for row in checks]),
                      query_tree_wait_process_cpu_ns=sum(row["cpu_ns"] for row in tree_waits))
    else:
        metric = "repeat_settled_ns" if pattern == "repeat" else "focus_ack_ns"
        result[metric] = distribution(latency)
        result.update(campaign_wall_ns=end-start,
                      wm_cpu_ticks=ticks, clock_ticks_per_second=os.sysconf("SC_CLK_TCK"))
    return result


def external_cases(session):
    count = len(session.windows)
    target = session.windows[-1]
    session.focus(target)
    before = session.settle(count)
    # Ordinary requests are redirected: actual order must stay authoritative.
    session.command(f"external {target} 0 0")
    time.sleep(0.03)
    assert session.settle(count)["real"] == before["real"]
    def lower_and_expect_repair(window, original):
        # QueryTree inside the probe's server grab proves the lower actually
        # reached X11. After release, require both an independent readback and
        # the EWMH publication to recover with no intervening focus command.
        assert original["real"][-1] == window
        lowered = session.command(f"external {window} 1 0")
        assert lowered["real"] == [window, *original["real"][:-1]], lowered

        def repaired():
            current = session.command("stack")
            if current["real"] == original["real"] and current["equal"]:
                return current

        restored = wait_for(repaired, "external restack was not repaired and published")
        assert restored["managed"] == original["managed"]
        assert restored["focus"] == original["focus"]
        assert restored["active"] == original["active"]

    lower_and_expect_repair(target, before)
    print("PASS: external restack repaired and published without another WM action", flush=True)
    # Burst commands are deliberately not settled individually.
    for index in range(40):
        x11.activate(session.env, session.windows[index % count])
    session.focus(target)
    state = session.settle(count)
    assert state["focus"] == target and state["active"] == target
    session.command("dock")
    dock = session.command("dockid")
    state = session.settle(count)
    assert dock in state["published"]
    lower_and_expect_repair(dock, state)
    session.command("remove")
    session.settle(count)
    print("PASS: rapid focus and external dock restacking preserve server equivalence", flush=True)
    session.command(f"destroy-id {target}")
    session.settle(count - 1)
    print("PASS: destruction removes the client from the real and published stack", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wm", default=str(ROOT / "target/release/maverick"))
    parser.add_argument("--clients", type=int, nargs="+", default=[2, 10, 50])
    parser.add_argument("--actions", type=int, default=12)
    parser.add_argument("--modes", nargs="+", choices=["float", "tiled", "transient", "fullscreen", "maximize"],
                        default=["float", "tiled", "transient", "fullscreen", "maximize"])
    parser.add_argument("--external", action="store_true")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--power-source", choices=["unknown", "battery", "mains"], default="unknown",
                        help="operator-reported power source; never inferred from timings")
    args = parser.parse_args()
    if not all(2 <= n <= 200 for n in args.clients) or not 1 <= args.actions <= 1000:
        parser.error("expected 2..200 clients and 1..1000 actions")
    with tempfile.TemporaryDirectory(prefix="ms11-", dir="/tmp") as tmp:
        directory = Path(tmp)
        helper, shim = directory / "probe", directory / "requests.so"
        subprocess.run(["cc", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", str(ROOT / "tests/stacking-probe.c"),
                        "-o", str(helper), "-lX11"], check=True)
        subprocess.run(["cc", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC",
                        str(ROOT / "tests/xcb-request-profile.c"), "-o", str(shim), "-ldl"], check=True)
        rows = []
        for count in args.clients:
            for mode in args.modes:
                for instrumented in (False, True):
                    session = Session(directory / f"s{len(rows)}", helper, shim, args.wm, mode, count, instrumented)
                    try:
                        for pattern in ("cycle", "repeat"):
                            row = measure(session, count, mode, pattern, args.actions, instrumented)
                            rows.append(row)
                            print("STACKING_MEASUREMENT " + json.dumps(row), flush=True)
                    except Exception:
                        session.log.flush()
                        print((session.directory / "session.log").read_text()[-6000:], flush=True)
                        raise
                    finally:
                        session.close()
        cpu_model = next((row.split(":", 1)[1].strip() for row in Path("/proc/cpuinfo").read_text().splitlines()
                          if row.startswith("model name")), platform.machine())
        evidence = dict(schema=2, complete=True, revision=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                        wm_sha256=hashlib.sha256(Path(args.wm).read_bytes()).hexdigest(), kernel=platform.release(),
                        cpu_model=cpu_model, power_source=args.power_source,
                        external_checks_passed=False if args.external else None,
                        rows=rows, scope="RAW x11rb submissions; ABI reply/check waits are diagnostic, not server execution time. Uninstrumented focus acknowledgement includes xdotool and observer queries; CPU ticks are quantized.")
        if args.out:
            args.out.write_text(json.dumps(evidence, indent=2) + "\n")
        if args.external:
            session = Session(directory / "external", helper, shim, args.wm, "float", 2, False)
            try:
                external_cases(session)
            finally:
                session.close()
            session = Session(directory / "sticky", helper, shim, args.wm, "sticky", 2, False)
            try:
                for view in (2, 1, 2, 1):
                    x11.key(session.env, f"super+{view}")
                    state = session.settle(2)
                    assert set(state["real"]) == set(session.windows)
                print("PASS: sticky clients preserve stacking across View changes", flush=True)
            finally:
                session.close()
            evidence["external_checks_passed"] = True
            if args.out:
                args.out.write_text(json.dumps(evidence, indent=2) + "\n")


if __name__ == "__main__":
    main()
