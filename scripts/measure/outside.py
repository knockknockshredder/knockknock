"""What can be learned about a running app from outside it, the same way for both
apps: when its window is visible, when the window shows something, which
processes belong to it and what they use. Needs psutil; for CI runners only."""

import ctypes
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import psutil

HERE = Path(__file__).parent
TITLE = "KnockKnock"
#: A window that has not drawn yet is one colour, give or take a border. Both
#: first screens have antialiased text, which gives far more than this.
PAINTED_COLOURS = 8
#: Windows narrower than this are tray icons and helpers, not the app window.
MIN_WIDTH = 400


def colours(data, size):
    """Distinct colours among every seventh pixel of raw pixel data."""
    return len({data[at : at + 3] for at in range(0, len(data) - size + 1, size * 7)})


def output(*command):
    return subprocess.run(command, capture_output=True, timeout=30).stdout


class System:
    #: Longest pause between two looks for the window.
    POLL = 0.005

    def __init__(self, work):
        self.work = work

    def launch(self, command, **options):
        """Starts the app and returns (process, seconds until its window is
        visible, window, start time)."""
        started = time.perf_counter()
        process = subprocess.Popen(command, **options)
        while True:
            window = self.find(process.pid)
            if window:
                return process, time.perf_counter() - started, window, started
            if process.poll() is not None:
                raise RuntimeError(f"the app exited ({process.returncode}) before its window showed")
            if time.perf_counter() - started > 60:
                process.kill()
                raise RuntimeError("no visible window after 60 s")
            time.sleep(self.POLL)

    def processes(self, pid, marker):
        """The app's process and everything that came from it."""
        root = psutil.Process(pid)
        return {p.pid: p for p in [root, *root.children(recursive=True)]}

    def memory(self, process):
        raise NotImplementedError


class Windows(System):
    def __init__(self, work):
        super().__init__(work)
        from ctypes import wintypes

        self.wintypes = wintypes
        self.user32, self.gdi32 = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32")
        self.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
        # Handles are pointer sized; ctypes would otherwise cut them to an int.
        handle, number = wintypes.HANDLE, wintypes.UINT
        for library, name, result, arguments in (
            (self.user32, "GetDC", handle, [handle]),
            (self.user32, "ReleaseDC", ctypes.c_int, [handle, handle]),
            (self.user32, "PrintWindow", wintypes.BOOL, [handle, handle, number]),
            (self.gdi32, "CreateCompatibleDC", handle, [handle]),
            (self.gdi32, "CreateCompatibleBitmap", handle, [handle, ctypes.c_int, ctypes.c_int]),
            (self.gdi32, "SelectObject", handle, [handle, handle]),
            (self.gdi32, "DeleteObject", wintypes.BOOL, [handle]),
            (self.gdi32, "DeleteDC", wintypes.BOOL, [handle]),
            (self.gdi32, "GetDIBits", ctypes.c_int, [handle, handle, number, number, ctypes.c_void_p, ctypes.c_void_p, number]),
        ):
            function = getattr(library, name)
            function.restype, function.argtypes = result, arguments

    def client_size(self, window):
        rect = self.wintypes.RECT()
        self.user32.GetClientRect(window, ctypes.byref(rect))
        return rect.right, rect.bottom

    def find(self, pid):
        found = []

        @ctypes.WINFUNCTYPE(self.wintypes.BOOL, self.wintypes.HWND, self.wintypes.LPARAM)
        def each(window, _):
            if self.user32.IsWindowVisible(window):
                title = ctypes.create_unicode_buffer(64)
                self.user32.GetWindowTextW(window, title, 64)
                owner = self.wintypes.DWORD()
                self.user32.GetWindowThreadProcessId(window, ctypes.byref(owner))
                if title.value == TITLE and owner.value == pid and self.client_size(window)[0] >= MIN_WIDTH:
                    found.append(window)
            return True

        self.user32.EnumWindows(each, 0)
        return found[0] if found else None

    def size(self, window):
        return "{}x{}".format(*self.client_size(window))

    def painted(self, window):
        width, height = self.client_size(window)
        screen = self.user32.GetDC(None)
        dc = self.gdi32.CreateCompatibleDC(screen)
        bitmap = self.gdi32.CreateCompatibleBitmap(screen, width, height)
        old = self.gdi32.SelectObject(dc, bitmap)
        # Client area only, including what Direct3D drew (PW_RENDERFULLCONTENT).
        self.user32.PrintWindow(window, dc, 3)
        self.gdi32.SelectObject(dc, old)
        # BITMAPINFOHEADER: top-down, 32 bits.
        header = (ctypes.c_uint32 * 11)(40, width, ctypes.c_uint32(-height).value, 1 | 32 << 16)
        data = ctypes.create_string_buffer(width * height * 4)
        self.gdi32.GetDIBits(dc, bitmap, 0, height, data, header, 0)
        self.gdi32.DeleteObject(bitmap)
        self.gdi32.DeleteDC(dc)
        self.user32.ReleaseDC(None, screen)
        return colours(data.raw, 4) >= PAINTED_COLOURS

    def screenshot(self, window, pid, path):
        subprocess.run(
            ["pwsh", "-NoProfile", "-File", str(HERE.parent / "app-check" / "capture.ps1"),
             "-ProcessId", str(pid), "-Out", str(path)],
            timeout=60,
        )  # fmt: skip

    def processes(self, pid, marker):
        found = super().processes(pid, marker)
        # WebView2 names its data folder on the command line of every process,
        # which finds any that is no longer a descendant.
        for process in psutil.process_iter(["cmdline"]):
            if marker["folder"] in " ".join(process.info["cmdline"] or []):
                found.setdefault(process.pid, process)
        return found

    def memory(self, process):
        info = process.memory_full_info()
        return {"working_set": info.wset, "private": info.uss, "commit": info.private}


class Linux(System):
    def processes(self, pid, marker):
        """Also those carrying the run's environment variable: an AppImage's
        mount process and anything re-parented are not descendants."""
        found = super().processes(pid, marker)
        for process in psutil.process_iter():
            try:
                if process.environ().get("KK_MEASURE") == marker["id"]:
                    found.setdefault(process.pid, process)
            except (psutil.Error, OSError):
                pass
        return found

    def memory(self, process):
        info = process.memory_full_info()
        return {"working_set": info.rss, "private": info.uss, "pss": info.pss}


class X11(Linux):
    def find(self, pid):
        ids = output("xdotool", "search", "--onlyvisible", "--name", f"^{TITLE}$").split()
        return ids[0].decode() if ids else None

    def size(self, window):
        lines = output("xwininfo", "-id", window).decode().splitlines()
        values = dict(line.strip().split(":", 1) for line in lines if ":" in line)
        return f"{values['Width'].strip()}x{values['Height'].strip()}"

    def painted(self, window):
        return colours(output("import", "-window", window, "-depth", "8", "rgb:-"), 3) >= PAINTED_COLOURS

    def screenshot(self, window, pid, path):
        output("import", "-window", window, str(path))


class Wayland(Linux):
    def node(self):
        pending = [json.loads(output("swaymsg", "-r", "-t", "get_tree"))]
        while pending:
            node = pending.pop()
            if node.get("name") == TITLE and node.get("visible") and node["rect"]["width"] >= MIN_WIDTH:
                return node
            pending += node.get("nodes", []) + node.get("floating_nodes", [])
        return None

    def find(self, pid):
        node = self.node()
        if not node:
            return None
        rect = node["rect"]
        return {
            "area": f"{rect['x']},{rect['y']} {rect['width']}x{rect['height']}",
            "size": f"{rect['width']}x{rect['height']}",
            "shell": node.get("shell"),
        }

    def size(self, window):
        return f"{window['size']} ({window['shell']})"

    def painted(self, window):
        picture = output("grim", "-g", window["area"], "-t", "ppm", "-")
        # A PPM starts with three header lines.
        return colours(picture.split(b"\n", 3)[-1], 3) >= PAINTED_COLOURS

    def screenshot(self, window, pid, path):
        output("grim", "-g", window["area"], str(path))


class RusageInfo(ctypes.Structure):
    """The start of `rusage_info_v2` from <sys/resource.h>, padded to its size."""

    _fields_ = [("uuid", ctypes.c_uint8 * 16), ("first", ctypes.c_uint64 * 7),
                ("phys_footprint", ctypes.c_uint64), ("rest", ctypes.c_uint64 * 11)]  # fmt: skip


class MacOS(System):
    def __init__(self, work):
        super().__init__(work)
        self.watcher = Path(tempfile.gettempdir()) / "kk-window-watch"
        subprocess.run(["swiftc", "-O", str(HERE / "window.swift"), "-o", str(self.watcher)], check=True, timeout=300)
        self.libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        self.webkit_before = set()

    def webkit(self):
        return {p.pid: p for p in psutil.process_iter(["name"]) if (p.info["name"] or "").startswith("com.apple.WebKit")}

    def launch(self, command, **options):
        # The watcher runs before the app starts, so its own start is not timed.
        self.webkit_before = set(self.webkit())
        watch = subprocess.Popen([str(self.watcher)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        watch.stdout.readline()
        started = time.perf_counter()
        process = subprocess.Popen(command, **options)
        watch.stdin.write(f"{process.pid}\n")
        watch.stdin.flush()
        line = watch.stdout.readline().split()
        seconds = time.perf_counter() - started
        watch.wait()
        if not line:
            process.kill()
            raise RuntimeError("no visible window after 60 s")
        return process, seconds, {"id": line[0], "size": line[1]}, started

    def size(self, window):
        return window["size"]

    def painted(self, window):
        path = self.work / "painted.bmp"
        path.unlink(missing_ok=True)
        output("screencapture", "-x", "-o", "-t", "bmp", "-l", window["id"], str(path))
        if not path.exists():
            raise RuntimeError("screencapture gave no picture")
        data = path.read_bytes()
        # BMP: the offset of the pixels is at byte 10, bits per pixel at 28.
        return colours(data[int.from_bytes(data[10:14], "little") :], data[28] // 8) >= PAINTED_COLOURS

    def screenshot(self, window, pid, path):
        output("screencapture", "-x", "-o", "-l", window["id"], str(path))

    def processes(self, pid, marker):
        """WebKit runs its processes as XPC services, children of launchd. They
        are the com.apple.WebKit processes that appeared since this launch."""
        found = super().processes(pid, marker)
        for key, process in self.webkit().items():
            # Another user's WebKit process is not this app's, and cannot be read.
            if key not in self.webkit_before and process.uids().real == os.getuid():
                found.setdefault(key, process)
        return found

    def memory(self, process):
        usage = RusageInfo()
        if self.libc.proc_pid_rusage(process.pid, 2, ctypes.byref(usage)):
            raise RuntimeError(f"proc_pid_rusage failed for {process.pid}")
        # The footprint is what Activity Monitor calls memory.
        return {"working_set": process.memory_info().rss, "private": usage.phys_footprint}


def current(name, work):
    if not os.environ.get("GITHUB_ACTIONS"):
        sys.exit("measuring starts apps and clears caches: it runs on CI runners only")
    return {"windows": Windows, "macos": MacOS, "x11": X11, "wayland": Wayland}[name](work)
