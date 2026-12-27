"""Client for the line protocol of the GPUI Kit driver (`GPUI_KIT_DRIVER=socket:<path>`)."""

import json
import os
import socket
import sys
import time


class Driver:
    def __init__(self, path, process, limit=60):
        """Waits for the driver, which starts when the app opens its first window."""
        deadline = time.monotonic() + limit
        while True:
            if process.poll() is not None:
                raise RuntimeError(f"the app exited ({process.returncode}) before its window opened")
            try:
                self.stream = self._connect(path)
                return
            except OSError:
                if time.monotonic() > deadline:
                    raise RuntimeError(f"no window after {limit} s")
                time.sleep(0.2)

    @staticmethod
    def _connect(path):
        if sys.platform == "win32":
            # A named pipe on Windows: see driver/pipe.rs in gpui-kit.
            return open("\\\\.\\pipe\\" + path.replace("\\", "/"), "r+b", buffering=0)
        connection = socket.socket(socket.AF_UNIX)
        connection.settimeout(30)
        connection.connect(os.fspath(path))
        return connection.makefile("rwb", buffering=0)

    def send(self, line):
        self.stream.write((line + "\n").encode())
        reply = self.stream.readline()
        if not reply:
            raise RuntimeError(f"the app closed the connection at `{line}`")
        reply = json.loads(reply)
        if not reply["ok"]:
            raise RuntimeError(f"`{line}`: {reply['error']}")
        return reply

    def labels(self, selector):
        return [element["label"] or "" for element in self.send(f"find {selector}")["elements"]]

    def center(self, selector):
        """Window-local logical pixels of the middle of the one element matched."""
        elements = self.send(f"find {selector}")["elements"]
        if len(elements) != 1:
            raise RuntimeError(f"{selector} matches {len(elements)} elements")
        bounds = elements[0]["bounds"]
        return bounds["x"] + bounds["width"] / 2, bounds["y"] + bounds["height"] / 2
