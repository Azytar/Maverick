"""Input and observable X state for the private Xvfb harnesses."""
import re
import subprocess
import time


def prop(env, name, window=None):
    target = ["-root"] if window is None else ["-id", str(window)]
    return subprocess.check_output(["xprop", *target, name], env=env, text=True, timeout=3)


def windows(env, name="_NET_CLIENT_LIST"):
    return [int(value, 16) for value in re.findall(r"0x[0-9a-fA-F]+", prop(env, name))]


def key(env, chord):
    subprocess.run(["xdotool", "key", "--clearmodifiers", chord], env=env, timeout=5, check=True)
    time.sleep(0.07)  # WM debounces the same shortcut for 60 ms.


def activate(env, win):
    subprocess.run(["xdotool", "windowactivate", str(win)], env=env, timeout=5, check=True)


def bindings(actions):
    return "".join(f'\n[[keybindings]]\nkey = "{key}"\naction = "{action}"\n'
                   for action, key in actions.items())
