"""What each system offers from outside the app: finding its window, real pointer
and keyboard input, screenshots and memory. A method that is missing means the
system offers no way to automate that step here."""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).parent
TITLE = "KnockKnock"
APP_ID = "org.knockknockapp.shredder"


def run(*command, env=None):
    result = subprocess.run(command, capture_output=True, text=True, timeout=60, env=env)
    if result.returncode:
        raise RuntimeError(f"{command[0]} failed ({result.returncode}): {result.stderr.strip()[-500:]}")
    return result.stdout


def found(*command):
    """Like `run`, for a search that fails when nothing matches."""
    return subprocess.run(command, capture_output=True, text=True, timeout=60).stdout.split()


class System:
    #: Real OS input, as opposed to events the driver hands to the window.
    real_input = False

    def __init__(self, pid):
        self.pid = pid

    def memory(self):
        """Resident memory in bytes."""
        return int(run("ps", "-o", "rss=", "-p", str(self.pid))) * 1024


class X11(System):
    real_input = True

    def __init__(self, pid):
        super().__init__(pid)
        self.id = None

    def window(self):
        ids = found("xdotool", "search", "--onlyvisible", "--name", f"^{TITLE}$")
        if not ids:
            raise RuntimeError("no visible window named " + TITLE)
        self.id = ids[0]
        return f"X window {self.id}"

    def screenshot(self, window_png, screen_png):
        # The window itself, not the screen: the app's window has 32 bits per
        # pixel, and X leaves its area undefined when the 24 bit root is read.
        run("import", "-window", self.id, str(window_png))

    def info(self, name):
        lines = run("xwininfo", "-id", self.id).splitlines()
        return dict(line.strip().split(":", 1) for line in lines if ":" in line)[name]

    def origin(self):
        return int(self.info("Absolute upper-left X")), int(self.info("Absolute upper-left Y"))

    def width(self):
        return int(self.info("Width"))

    def move(self, x, y):
        left, top = self.origin()
        run("xdotool", "mousemove", str(round(left + x)), str(round(top + y)))
        time.sleep(0.2)

    def click(self, x, y):
        self.move(x, y)
        run("xdotool", "click", "1")

    def type(self, text):
        run("xdotool", "type", "--delay", "50", text)

    def drag(self, x, y, by):
        left, top = self.origin()
        run("xdotool", "mousemove", str(round(left + x)), str(round(top + y)))
        time.sleep(0.2)
        run("xdotool", "mousedown", "1")
        for step in range(1, 11):
            run("xdotool", "mousemove", str(round(left + x + by * step / 10)), str(round(top + y + by * step / 10)))
            time.sleep(0.05)
        run("xdotool", "mouseup", "1")

    def position(self):
        return self.origin()

    def maximized(self):
        return "_NET_WM_STATE_MAXIMIZED" in run("xprop", "-id", self.id, "_NET_WM_STATE")

    def minimized(self):
        return "Iconic" in run("xprop", "-id", self.id, "WM_STATE")

    def restore(self):
        run("xdotool", "windowactivate", self.id)

    def dialogs(self):
        return found("xdotool", "search", "--onlyvisible", "--class", "xdg-desktop-portal")

    def cancel(self, dialog):
        run("xdotool", "windowactivate", dialog)
        time.sleep(0.5)
        run("xdotool", "key", "Escape")


class Wayland(System):
    """sway without input devices: keys go in through wtype's virtual keyboard,
    but there is no way to move a pointer."""

    def nodes(self):
        pending = [json.loads(run("swaymsg", "-r", "-t", "get_tree"))]
        while pending:
            node = pending.pop()
            yield node
            pending += node.get("nodes", []) + node.get("floating_nodes", [])

    def node(self):
        for node in self.nodes():
            if node.get("app_id") == APP_ID and node.get("visible"):
                return node
        raise RuntimeError("sway shows no window of " + APP_ID)

    def window(self):
        node = self.node()
        return f"sway container {node['id']}, {node['rect']['width']}x{node['rect']['height']}"

    def width(self):
        return self.node()["rect"]["width"]

    def screenshot(self, window_png, screen_png):
        run("grim", str(screen_png))
        rect = self.node()["rect"]
        run("grim", "-g", f"{rect['x']},{rect['y']} {rect['width']}x{rect['height']}", str(window_png))

    def type(self, text):
        run("wtype", "-d", "50", text)

    def dialogs(self):
        return [node["id"] for node in self.nodes() if "portal" in (node.get("app_id") or "")]

    def cancel(self, dialog):
        # Closes the dialog's window: Escape from wtype does not reach it.
        run("swaymsg", f"[con_id={dialog}] kill")


class MacOS(System):
    def windows(self):
        return json.loads(run("swift", str(HERE / "windows.swift"), str(self.pid)))

    def window(self):
        windows = self.windows()
        if not windows:
            raise RuntimeError("the window server lists no window of the app")
        return f"window server lists {windows}"

    def screenshot(self, window_png, screen_png):
        run("screencapture", "-x", str(screen_png))

    def script(self, line):
        """System Events needs the accessibility permission of the runner."""
        return run(
            "osascript",
            "-e",
            f'tell application "System Events" to tell (first process whose unix id is {self.pid})\n{line}\nend tell',
        ).strip()

    def button(self, subrole):
        self.script(f'click (first button of window "{TITLE}" whose subrole is "{subrole}")')

    def zoom(self):
        # The green button is the full screen button where the window allows full
        # screen; its zoom is then a separate action.
        button = f'first button of window "{TITLE}" whose subrole is "AXFullScreenButton"'
        self.script(f'perform action "AXZoomWindow" of ({button})')


class Windows(System):
    real_input = True

    def __init__(self, pid):
        super().__init__(pid)
        import ctypes
        from ctypes import wintypes

        self.ctypes, self.wintypes = ctypes, wintypes
        self.user32 = ctypes.WinDLL("user32")
        # Window coordinates in physical pixels.
        self.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
        self.id = None

    def memory(self):
        out = run("pwsh", "-NoProfile", "-Command", f"(Get-Process -Id {self.pid}).WorkingSet64")
        return int(out)

    def own_windows(self):
        """Visible top level windows of the app as (handle, class, title)."""
        ctypes, wintypes, user32 = self.ctypes, self.wintypes, self.user32
        result = []

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def each(window, _):
            pid = wintypes.DWORD()
            user32.GetWindowThreadProcessId(window, ctypes.byref(pid))
            if pid.value == self.pid and user32.IsWindowVisible(window):
                name, title = ctypes.create_unicode_buffer(256), ctypes.create_unicode_buffer(256)
                user32.GetClassNameW(window, name, 256)
                user32.GetWindowTextW(window, title, 256)
                result.append((window, name.value, title.value))
            return True

        user32.EnumWindows(each, 0)
        return result

    def window(self):
        for window, name, title in self.own_windows():
            if title == TITLE:
                self.id = window
                return f"window class {name}"
        raise RuntimeError("no visible window titled " + TITLE)

    def screenshot(self, window_png, screen_png):
        run(
            "pwsh", "-NoProfile", "-File", str(HERE / "capture.ps1"),
            "-ProcessId", str(self.pid), "-Out", str(window_png),
        )  # fmt: skip

    def width(self):
        rect = self.wintypes.RECT()
        self.user32.GetClientRect(self.id, self.ctypes.byref(rect))
        return rect.right * 96 / self.user32.GetDpiForWindow(self.id)

    def screen_point(self, x, y):
        point = self.wintypes.POINT(0, 0)
        self.user32.ClientToScreen(self.id, self.ctypes.byref(point))
        scale = self.user32.GetDpiForWindow(self.id) / 96
        return round(point.x + x * scale), round(point.y + y * scale)

    def move(self, x, y):
        self.user32.SetForegroundWindow(self.id)
        self.user32.SetCursorPos(*self.screen_point(x, y))
        # Placing the pointer is not a mouse move: without one the app does not
        # know which of its buttons is under it.
        self.user32.mouse_event(1, 1, 0, 0, 0)
        self.user32.mouse_event(1, -1, 0, 0, 0)
        time.sleep(0.5)

    def mouse(self, flags):
        self.user32.mouse_event(flags, 0, 0, 0, 0)
        time.sleep(0.05)

    def click(self, x, y):
        self.move(x, y)
        self.mouse(2)  # left down
        self.mouse(4)  # left up

    def type(self, text):
        for character in text:
            key = self.user32.VkKeyScanW(self.wintypes.WCHAR(character)) & 0xFF
            self.user32.keybd_event(key, 0, 0, 0)
            self.user32.keybd_event(key, 0, 2, 0)
            time.sleep(0.05)

    def drag(self, x, y, by):
        self.move(x, y)
        left, top = self.screen_point(x, y)
        self.mouse(2)
        for step in range(1, 11):
            self.user32.SetCursorPos(left + by * step // 10, top + by * step // 10)
            self.mouse(1)  # move
        self.mouse(4)

    def position(self):
        rect = self.wintypes.RECT()
        self.user32.GetWindowRect(self.id, self.ctypes.byref(rect))
        return rect.left, rect.top

    def maximized(self):
        return bool(self.user32.IsZoomed(self.id))

    def minimized(self):
        return bool(self.user32.IsIconic(self.id))

    def restore(self):
        self.user32.ShowWindow(self.id, 9)  # SW_RESTORE

    def dialogs(self):
        return [window for window, name, _ in self.own_windows() if name == "#32770"]

    def cancel(self, dialog):
        self.user32.PostMessageW(dialog, 0x10, 0, 0)  # WM_CLOSE

    def choose(self, dialog, path):
        """Puts the path into the dialog's name box and presses its main button."""
        box = self.user32.GetDlgItem(dialog, 1148)  # cmb13, the file name
        text = self.ctypes.c_wchar_p(str(path.resolve()))
        self.user32.SendMessageW(box, 0x0C, 0, text)  # WM_SETTEXT
        self.user32.PostMessageW(dialog, 0x111, 1, 0)  # WM_COMMAND, IDOK

    def shortcut(self, link, target):
        run(
            "pwsh", "-NoProfile", "-Command",
            "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:LINK);"
            "$s.TargetPath = $env:TARGET; $s.Save()",
            env=dict(os.environ, LINK=str(link.resolve()), TARGET=str(target.resolve())),
        )  # fmt: skip


def current(name, pid):
    if (name == "windows") != (sys.platform == "win32"):
        raise SystemExit(f"--system {name} does not fit {sys.platform}")
    return {"windows": Windows, "macos": MacOS, "x11": X11, "wayland": Wayland}[name](pid)
