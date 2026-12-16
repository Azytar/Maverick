"""Summarize live X11 clients for the Xephyr compatibility and two-monitor fixtures."""
import os
import subprocess

from x11_driver import prop, windows


def xdo(*args):
    return subprocess.check_output(["xdotool", *args], text=True, timeout=3)


def main():
    active = windows(os.environ, "_NET_ACTIVE_WINDOW")
    focus = int(xdo("getwindowfocus", "-f"))
    for win in windows(os.environ):
        try:
            state = prop(os.environ, "_NET_WM_STATE", win)
            fields = dict(line.split("=", 1) for line in
                          xdo("getwindowgeometry", "--shell", str(win)).splitlines())
        except subprocess.CalledProcessError:
            continue  # Client exited between the list and the geometry request.
        x, y, w, h = (int(fields[k]) for k in ("X", "Y", "WIDTH", "HEIGHT"))
        # The dual-monitor fixture uses two 1280px halves.
        print(win, int(x + w // 2 >= 1280), int("_NET_WM_STATE_FULLSCREEN" in state),
              int("_NET_WM_STATE_MAXIMIZED" in state), x, y, w, h, "-",
              int(win in active), int(win == focus))


if __name__ == "__main__":
    main()
