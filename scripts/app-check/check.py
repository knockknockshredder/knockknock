"""Opens the built app on demo data and checks that it opens, draws and reacts.

    python check.py --system windows|macos|x11|wayland --exe <app> --out <folder>

The app must be built with `driver` and, for a release build, the kit's
`driver-in-release`. Moving the real pointer and typing happens only with
`--input`: never use it on a machine somebody is working on."""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import pngcheck
import systems
from driver import Driver

#: Time for the window to finish drawing and for memory to settle.
SETTLE = 5
#: The driver does not see the title bar's buttons. Their middles, from the right
#: edge of the window, as `ui/title_bar.rs` lays them out: 40 px wide, 6 px in.
BUTTONS = {"close": 26, "maximize": 66, "minimize": 106}


def button_center(system, button):
    return system.width() - BUTTONS[button], 20


def demo_folder(out):
    """The app's data folder for these checks, with the files it makes. Beside
    the results, not in them: the results are uploaded."""
    return str(out.resolve().parent / f"{out.name}-demo")


def self_check(exe, out):
    report_path = out / "self-check.json"
    report_path.unlink(missing_ok=True)
    # The app first makes its demo files, then gives up by itself after 60 s.
    command = [exe, "--demo", demo_folder(out), "--self-check", str(report_path)]
    result = subprocess.run(command, capture_output=True, text=True, timeout=180)
    (out / "self-check.log").write_text(result.stdout + result.stderr)
    if not report_path.exists():
        raise RuntimeError(f"no report (exit {result.returncode}): {result.stderr[-2000:]}")
    return json.loads(report_path.read_text())


def until(condition, what, limit=15):
    deadline = time.monotonic() + limit
    while not condition():
        if time.monotonic() > deadline:
            raise RuntimeError("timed out waiting for " + what)
        time.sleep(0.3)


class Checks:
    def __init__(self):
        self.results = {}

    def run(self, name, step, optional=False):
        """An optional step depends on permissions or services the runner may
        not give; its failure is recorded and does not fail the job."""
        try:
            self.results[name] = f"ok: {step() or ''}".rstrip(": ")
        except Exception as error:  # every step reports, then the next one runs
            self.results[name] = f"{'not possible here' if optional else 'FAILED'}: {error}"
        print(f"{name}: {self.results[name]}", flush=True)

    def skip(self, name, reason):
        self.results[name] = "not automated: " + reason
        print(f"{name}: {self.results[name]}", flush=True)


class Session:
    """One running copy of the app with the driver listening."""

    def __init__(self, exe, system_name, out):
        # A named pipe on Windows; elsewhere a socket, whose path must be short.
        path = f"kk-{os.getpid()}" if system_name == "windows" else tempfile.mktemp(prefix="kk-", dir="/tmp")
        environment = dict(
            os.environ,
            GPUI_KIT_DRIVER=f"socket:{path}",
            GPUI_KIT_DRIVER_SIZE="1200x800",
            GPUI_KIT_DRIVER_FOREGROUND="1",
            RUST_LOG="warn",
        )
        self.log = open(out / "app.log", "ab")
        command = [exe, "--demo", demo_folder(out)]
        self.process = subprocess.Popen(command, env=environment, stdout=self.log, stderr=self.log)
        # A call into a hung app would otherwise block until the job is killed.
        self.watchdog = threading.Timer(300, self.process.kill)
        self.watchdog.start()
        try:
            self.driver = Driver(path, self.process)
        except Exception:
            self.stop()
            raise
        self.system = systems.current(system_name, self.process.pid)

    def stop(self):
        self.watchdog.cancel()
        self.process.kill()
        self.process.wait()
        self.log.close()


def find_box(session, real):
    """Typing into Find narrows the list to the one matching item."""
    driver, system = session.driver, session.system
    rows = lambda: driver.labels("role:button within=list")
    before = rows()
    if real and system.real_input:
        system.click(*driver.center("id:find"))
    else:
        driver.send("click id:find")
    if real and hasattr(system, "type"):
        system.type("court")
        how = "real keyboard"
    else:
        driver.send("type court")
        how = "driver keyboard"
    until(lambda: rows() != before and rows() and all("Court documents" in row for row in rows()), f"the filter, rows: {rows()}")
    return how


def open_file_dialog(session):
    session.driver.send("click label:Add")
    session.driver.send("click label:Files")
    until(lambda: session.system.dialogs(), "the file dialog")
    time.sleep(2)  # let it take the keyboard
    return session.system.dialogs()[0]


def file_dialog(session):
    driver, system = session.driver, session.system
    system.cancel(open_file_dialog(session))
    until(lambda: not system.dialogs(), "the file dialog to close")
    driver.send("find id:find")
    return "opened and cancelled, the app still answers"


def shortcut_pick(session, out):
    """Windows: picking a shortcut adds the shortcut, not the file it points to."""
    driver, system = session.driver, session.system
    folder = Path(demo_folder(out)) / "shortcut"
    folder.mkdir(exist_ok=True)
    # "court" passes the filter an earlier check typed.
    target, link = folder / "court-target.txt", folder / "court-link.lnk"
    target.write_text("target")
    system.shortcut(link, target)
    system.choose(open_file_dialog(session), link)
    until(lambda: not system.dialogs(), "the file dialog to close")
    rows = lambda: " | ".join(driver.labels("role:button within=list"))
    until(lambda: "court-" in rows(), f"the picked file in the list: {rows()}")
    if link.name not in rows() or target.name in rows():
        raise RuntimeError(f"the wrong file was added: {rows()}")
    return "the list shows the shortcut itself"


def mac_file_dialog(session):
    driver, system = session.driver, session.system
    before = system.windows()
    driver.send("click label:Add")
    driver.send("click label:Files")
    time.sleep(3)
    opened = system.windows()
    if len(opened) <= len(before):
        raise RuntimeError(f"no new window seen: {before} then {opened}")
    system.script("set frontmost to true\ndelay 1\nkey code 53")  # escape
    until(lambda: len(system.windows()) == len(before), "the file dialog to close")
    return f"opened ({opened}) and cancelled"


def window_buttons(session, checks):
    """Windows and X11: real clicks on the app's own title bar buttons."""
    driver, system = session.driver, session.system

    def press(button):
        system.click(*button_center(system, button))

    def maximize():
        press("maximize")
        until(system.maximized, "the window to maximise")
        time.sleep(1)
        press("maximize")
        until(lambda: not system.maximized(), "the window to restore")

    def minimize():
        press("minimize")
        until(system.minimized, "the window to minimise")
        system.restore()
        until(lambda: not system.minimized(), "the window to come back")

    def drag():
        time.sleep(1)
        before = system.position()
        # An empty stretch of the title bar.
        system.drag(500, 20, 100)
        until(lambda: system.position() != before, f"the window to move from {before}", 5)
        return f"{before} to {system.position()}"

    def close():
        press("close")
        session.process.wait(timeout=15)
        return f"the app exited with {session.process.returncode}"

    checks.run("maximize_and_restore", maximize)
    checks.run("minimize_and_restore", minimize)
    checks.run("window_drag", drag)
    checks.run("close", close)


def wayland_buttons(session, checks):
    driver = session.driver
    checks.skip("maximize_and_restore", "sway has no maximised state and there is no pointer")
    checks.skip("minimize_and_restore", "sway has no minimised state")
    checks.skip("window_drag", "a move needs a real pointer press; headless sway has no pointer")

    def close():
        x, y = button_center(session.system, "close")
        try:
            driver.send(f"click {x} {y}")
        except (OSError, RuntimeError):
            pass  # the app may be gone before it replies
        session.process.wait(timeout=15)
        return f"driver click, the app exited with {session.process.returncode}"

    checks.run("close", close)


def mac_buttons(session, checks):
    system = session.system
    size = lambda: system.script("get size of window 1")

    def zoom():
        before = size()
        system.zoom()
        until(lambda: size() != before, f"the window to zoom from {before}", 5)
        return f"{before} to {size()}"

    def minimize():
        system.button("AXMinimizeButton")
        until(lambda: not system.windows(), "the window to minimise", 5)
        system.script('set value of attribute "AXMinimized" of window 1 to false')
        until(lambda: system.windows(), "the window to come back", 5)

    def drag():
        raise RuntimeError("System Events cannot drag; posting events needs a permission the runner lacks")

    def close():
        system.button("AXCloseButton")
        until(lambda: session.process.poll() is not None or not system.windows(), "the window to close", 10)
        return "app exited" if session.process.poll() is not None else "window closed, app still running"

    checks.run("maximize_and_restore", zoom, optional=True)
    checks.run("minimize_and_restore", minimize, optional=True)
    checks.run("window_drag", drag, optional=True)
    # Last but one: a dialog that cannot be cancelled would block the buttons.
    checks.run("file_dialog", lambda: mac_file_dialog(session), optional=True)
    checks.run("close", close, optional=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--system", required=True, choices=["windows", "macos", "x11", "wayland"])
    parser.add_argument("--exe", required=True)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--input", action="store_true", help="move the real pointer and type")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    checks = Checks()
    result = {"system": args.system, "exe_bytes": os.path.getsize(args.exe), "checks": checks.results}

    def measured():
        report = result["self_check"] = self_check(args.exe, args.out)
        if report["rows"] != 100_000 or not report["scroll"]["frames"]:
            raise RuntimeError(f"the list did not draw: {report}")
        if report["idle_frames"]:
            raise RuntimeError(f"{report['idle_frames']} frames drawn at rest")
        return json.dumps(report)

    checks.run("self_check", measured)

    session = None

    def open_window():
        nonlocal session
        session = Session(args.exe, args.system, args.out)
        time.sleep(SETTLE)
        if not session.driver.send("windows").get("windows"):
            raise RuntimeError("the app has no window")
        return session.system.window()

    checks.run("window_opens", open_window)
    if session:
        shot, screen = args.out / "main.png", args.out / "screen.png"

        def screenshot():
            result["idle_memory_bytes"] = session.system.memory()
            # The kit can render its own window only on macOS; elsewhere the
            # picture comes from the system.
            if args.system == "macos":
                session.driver.send(f"screenshot {shot.resolve().as_posix()}")
            session.system.screenshot(shot, screen)
            found = pngcheck.check(shot)
            if screen.exists():
                found += "; screen " + pngcheck.check(screen)
            return found

        checks.run("screenshot", screenshot)
        checks.run("find_typing", lambda: find_box(session, args.input))
        checks.skip("file_drop", "no tool here can act as a drag source, and the driver has no drop command")
        if args.system == "macos":
            mac_buttons(session, checks)
        else:
            checks.run("file_dialog", lambda: file_dialog(session))
            if args.system == "windows":
                checks.run("shortcut_pick", lambda: shortcut_pick(session, args.out))
            if args.system == "wayland":
                wayland_buttons(session, checks)
            elif args.input:
                window_buttons(session, checks)
            else:
                checks.skip("window_buttons", "needs --input, which moves the real pointer")
        session.stop()

    (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    failed = [name for name, outcome in checks.results.items() if outcome.startswith("FAILED")]
    if failed:
        sys.exit("failed: " + ", ".join(failed))


if __name__ == "__main__":
    main()
