"""Prints the texts of the taskbar menu for tools/test-session.sh."""
import re
import subprocess


def call(dest, path, method, *args):
    command = ["gdbus", "call", "--session", "--timeout", "2", "--dest", dest, "--object-path", path, "--method", method, *args]
    return subprocess.run(command, capture_output=True, text=True).stdout


names = call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus.ListNames")
for name in re.findall(r"'(:\d+\.\d+)'", names):
    layout = call(name, "/MenuBar", "com.canonical.dbusmenu.GetLayout", "0", "--", "-1", "[]")
    if "label" in layout:
        for text, state in re.findall(r"'label': <'([^']*)'>|'toggle-state': <(\d)>", layout):
            print(text or f"  on: {state}")
        break
