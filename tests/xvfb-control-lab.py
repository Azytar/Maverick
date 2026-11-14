#!/usr/bin/env python3
"""Stage-1 correlated-operation smoke lab; never connects to the host display."""
import json
import os
import pathlib
import shutil
import socket
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
MAVERICK = pathlib.Path(os.environ.get("MAVERICK_BIN", ROOT / "target/debug/maverick"))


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


def wait_for(predicate, message, seconds=5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(message)


def main():
    display = free_display()
    runtime = pathlib.Path(tempfile.mkdtemp(prefix="maverick-observed-lab-"))
    env = os.environ.copy()
    env.update(
        DISPLAY=display,
        XDG_RUNTIME_DIR=str(runtime),
        XDG_CONFIG_HOME=str(runtime / "config"),
        XDG_STATE_HOME=str(runtime / "state"),
        XDG_CACHE_HOME=str(runtime / "cache"),
    )
    config = runtime / "config/maverick"
    config.mkdir(parents=True)
    (config / "config.toml").write_text("[autostart]\ncommands = []\n")
    children = []

    def start(argv):
        child = subprocess.Popen(argv, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        children.append(child)
        return child

    try:
        start(["Xvfb", display, "-screen", "0", "1200x800x24", "-nolisten", "tcp"])
        wait_for(lambda: subprocess.run(["xdpyinfo"], env=env, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL).returncode == 0,
                 "isolated Xvfb did not start")
        start([str(MAVERICK), "--name", "stage1-observed"])
        control_dir = runtime / "maverick"
        sock_path = wait_for(
            lambda: next(control_dir.glob("*/control.sock"), None) if control_dir.exists() else None,
            "Maverick control socket did not start",
        )
        generation = json.loads(send(sock_path, "identify"))["session_id"]

        # A zero delta must remain a semantic no-op, with no fabricated server
        # observation when Maverick issued no ConfigureWindow request.
        start(["xterm", "-geometry", "80x24+20+20"])
        time.sleep(0.5)
        lease = 48101
        unchanged = json.loads(send(sock_path, f"operate2 {generation} {lease} 1 grow_col 0", v2=True))
        assert unchanged["execution"] == "completed_unchanged", unchanged
        recovered = json.loads(send(sock_path, f"result {generation} {lease} 1", v2=True))
        assert recovered == unchanged, (unchanged, recovered)

        # Two independently managed windows are in the fixed operation target
        # set. Drop the submitter before reading, then recover by the same key.
        start(["xterm", "-geometry", "80x24+300+20"])
        time.sleep(0.7)
        ids = subprocess.check_output(["xdotool", "search", "--class", "XTerm"], env=env, text=True).split()
        if len(ids) < 2:
            raise AssertionError(f"expected two XTerm windows, got {ids}")
        subprocess.run(["xdotool", "windowfocus", ids[-1]], env=env, check=True)
        time.sleep(0.1)
        lease = 48102
        send(sock_path, f"operate2 {generation} {lease} 1 grow_col 80", v2=True, read_reply=False)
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
        print(json.dumps({"generation": generation, "unchanged": unchanged, "multi_window": result}, sort_keys=True))
    finally:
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
