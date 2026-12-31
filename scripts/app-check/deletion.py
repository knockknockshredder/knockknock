"""Deletes the demo files through the built app and checks what is left on disk.

    python deletion.py --exe <app> --out <folder>

`--demo` runs the real engine on made-up files inside its own folder; browsers,
the bin and the free-space cleanup are stand-ins there. A last case opens the
files of 0.7.1 and deletes nothing. The cases run at the same time, each on its own folder. The app must be a release
build with `driver`: a debug build overwrites too slowly for the time limits."""

import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from driver import Driver

PIN, WRONG = "123456", "000000"
#: What the preset "Sources" of `demo.rs` holds. `Drafts/sealed` cannot be read,
#: so it must stay and be reported.
SOURCES = [
    "Documents/Interviews",
    "Documents/Court documents",
    "Documents/Mail archive",
    "Documents/Drafts",
    "Pictures/Photos",
]
LOOSE = ["Desktop", "Downloads", "Documents"]
FINISH = 120
#: Written by the unchanged code of 0.7.1, under `OLD_PIN`.
OLD_DATA = Path(__file__).resolve().parents[2] / "crates/knockknock/src/core/vault/tests/0.7.1"
OLD_PIN = "111111"


class App:
    def __init__(self, exe, folder):
        self.folder = folder
        # A named pipe on Windows; elsewhere a socket, whose path must be short.
        path = f"kk-{folder.name}-{os.getpid()}-{time.monotonic_ns()}"
        if sys.platform != "win32":
            path = f"/tmp/{path}"
        environment = dict(os.environ, GPUI_KIT_DRIVER=f"socket:{path}", GPUI_KIT_DRIVER_SIZE="1200x800")
        self.log = open(folder.parent / f"{folder.name}.log", "ab")
        command = [exe, "--demo", str(folder), "--with-pin"]
        self.process = subprocess.Popen(command, env=environment, stdout=self.log, stderr=self.log)
        self.watchdog = threading.Timer(300, self.process.kill)
        self.watchdog.start()
        try:
            self.driver = Driver(path, self.process)
        except Exception:
            self.stop()
            raise

    def stop(self):
        self.watchdog.cancel()
        self.process.kill()
        self.process.wait()
        self.log.close()

    def send(self, line):
        return self.driver.send(line)

    def labels(self, role):
        return self.driver.labels("role:" + role)

    def has(self, selector):
        return bool(self.send("find " + selector)["elements"])

    def until(self, condition, what, limit=30):
        deadline = time.monotonic() + limit
        while not condition():
            if time.monotonic() > deadline:
                raise RuntimeError(f"timed out waiting for {what}; status {self.labels('status')}")
            time.sleep(0.1)

    def press(self, selector):
        self.until(lambda: self.has(selector), selector)
        self.send("click " + selector)

    def enter_pin(self, pin, button):
        """The button wakes up when the PIN is complete and none is being checked."""
        deadline = time.monotonic() + 30
        while True:
            self.send("type " + pin)
            try:
                self.send("click " + button)
                return
            except RuntimeError as error:
                if "is disabled" not in str(error) or time.monotonic() > deadline:
                    raise
            time.sleep(0.3)

    def named(self, screen):
        """A screen reader needs a name for every button."""
        labels = self.labels("button") + self.labels("checkbox")
        expect(all(labels), f"a button without a name on {screen}: {labels}")

    def ready(self, preset="Sources"):
        return preset in self.labels("button")

    def unlock(self, preset="Sources", pin=PIN):
        self.until(lambda: self.has("id:pin-input"), "the PIN screen")
        expect(not self.ready(preset), "the app opened without its PIN")
        self.send("type " + pin)
        self.send("key enter")
        self.until(lambda: self.ready(preset), "the main screen")

    def confirm(self):
        """Opens the confirmation; only the made-up preset may take part."""
        self.press("id:main-button")
        self.until(lambda: self.has("id:confirm-delete"), "the confirmation")
        # The button is ready when the review is.
        self.until(lambda: any(label.startswith("Sources, ") for label in self.labels("status")), "the review")

    def percent(self):
        for label in self.labels("status"):
            if label.startswith("Deleting ") and label.endswith("%"):
                return int(label.split()[1][:-1])
        return None

    def counts(self):
        """The groups of the report, from its tabs such as "Overwritten 564"."""
        found = {}
        for label in self.labels("tab"):
            name, _, count = label.rpartition(" ")
            if count.isdigit():
                found[name] = int(count)
        return found

    def report(self, limit=FINISH):
        def over():
            if self.labels("dialog"):
                return []
            return [label for label in self.labels("status") if not label.startswith("Deleting ")]

        self.until(over, "the report", limit)
        time.sleep(1)
        return over()


def contents(folder):
    """Every readable file with its hash; an unreadable one counts by its size."""
    found = {}
    for top, _, names in os.walk(folder):
        for name in names:
            path = Path(top) / name
            try:
                found[path.relative_to(folder).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
            except OSError:
                found[path.relative_to(folder).as_posix()] = "unreadable"
    return found


def selected(name):
    parent = name.rsplit("/", 1)[0]
    return parent in LOOSE or any(name.startswith(source + "/") for source in SOURCES)


def state(folder):
    """The files of the preset that are left, and everything beside it."""
    files = contents(folder / "files")
    beside = {name: value for name, value in files.items() if not selected(name)}
    for other in ("browsers", "bin"):
        beside |= {f"{other}/{name}": value for name, value in contents(folder / other).items()}
    # `sealed` can be read only while no app holds it.
    return {name for name in files if selected(name) and "/sealed/" not in name}, beside


def expect(condition, what):
    if not condition:
        raise RuntimeError(what)


def grow(folder):
    """Makes the deletion long enough to stop or break off."""
    for source in ("Documents/Interviews", "Pictures/Photos"):
        for path in (folder / "files" / source).iterdir():
            path.write_bytes(b"0" * 6_000_000)


def full_deletion(exe, folder):
    app = App(exe, folder)
    try:
        app.until(app.ready, "the main screen")
        before, beside = state(folder)
        app.named("the main screen")
        app.confirm()
        app.named("the confirmation")
        app.enter_pin(WRONG, "id:confirm-delete")
        time.sleep(3)
        expect(app.has("id:confirm-delete"), "a wrong PIN closed the confirmation")
        expect(state(folder) == (before, beside), "a wrong PIN deleted something")
        app.enter_pin(PIN, "id:confirm-delete")
        status = app.report()
        left, beside_after = state(folder)
        expect(beside_after == beside, "something outside the preset changed")
        expect(not left, f"reported as finished but still there: {sorted(left)[:5]}")
        expect((folder / "files/Documents/Drafts/sealed").exists(), "the unreadable folder is gone")
        expect(status == ["Not everything was deleted"], f"the headline is {status}")
        app.named("the report")
        counts = app.counts()
        # Which of the two it is depends on the file system of this computer.
        deleted = counts.get("Overwritten", 0) + counts.get("May be recoverable", 0)
        expect(counts.get("Not deleted") == 1, f"the locked folder is not reported: {counts}")
        expect(deleted == len(before), f"{len(before)} files deleted, the report says {counts}")
        return f"{len(before) - len(left)} of {len(before)} files deleted, {len(beside)} others unchanged; {status} {counts}"
    finally:
        app.stop()


def stop_with_pin(exe, folder):
    App(exe, folder).stop()  # makes the files
    grow(folder)
    app = App(exe, folder)
    try:
        app.unlock()
        before, beside = state(folder)
        app.confirm()
        app.enter_pin(PIN, "id:confirm-delete")
        app.until(lambda: (app.percent() or 0) > 0, "the deletion to begin")
        app.send("click id:main-button")
        app.until(lambda: app.has("id:stop-confirm"), "the stop dialog")
        app.enter_pin(WRONG, "id:stop-confirm")
        time.sleep(1)
        at_wrong = app.percent()
        expect(at_wrong is not None, "a wrong PIN stopped the deletion")
        app.until(lambda: (app.percent() or 101) > at_wrong, "the deletion to go on after a wrong PIN")
        app.enter_pin(PIN, "id:stop-confirm")
        status = app.report(60)
        left, beside_after = state(folder)
        expect(beside_after == beside, "something outside the preset changed")
        expect(left, "nothing was left: the stop came too late to prove anything")
        time.sleep(2)
        expect(state(folder)[0] == left, "files went on disappearing after the stop")
        return f"{len(left)} of {len(before)} files left; {status}"
    finally:
        app.stop()


def crash(exe, folder):
    App(exe, folder).stop()
    grow(folder)
    app = App(exe, folder)
    try:
        app.unlock()
        before, beside = state(folder)
        app.confirm()
        app.enter_pin(PIN, "id:confirm-delete")
        app.until(lambda: len(state(folder)[0]) < len(before) - 20, "files to disappear")
    finally:
        app.stop()  # kills the process
    left, beside_after = state(folder)
    expect(left - before or len(left) > 20, f"the kill came too late: {len(left)} files left")
    expect(beside_after == beside, "something outside the preset changed")
    app = App(exe, folder)
    try:
        app.unlock()
        time.sleep(2)
        now, beside_now = state(folder)
        expect(now == left, f"the restart changed files by itself: {sorted(now ^ left)[:5]}")
        changed = [name for name in beside | beside_now if beside.get(name) != beside_now.get(name)]
        expect(not changed, f"the restart changed other files: {changed[:5]}")
        return f"killed with {len(left)} of {len(before)} files left, {len(left - before)} of them renamed; the restart asks for the PIN, has the presets and deletes nothing"
    finally:
        app.stop()


def upgrade_from_0_7_1(exe, folder):
    old = {name: (OLD_DATA / name).read_bytes() for name in ("pin.json", "vault.json")}
    for name, content in old.items():
        (folder / name).write_bytes(content)
    app = App(exe, folder)
    try:
        app.until(lambda: app.has("id:pin-input"), "the PIN screen")
        app.send("type " + WRONG)
        app.send("key enter")
        time.sleep(3)
        expect(not app.ready("Saved list"), "a wrong PIN opened the old list")
        expect((folder / "vault.json").read_bytes() == old["vault.json"], "a wrong PIN changed the old list")
        app.unlock("Saved list", OLD_PIN)
        app.until(lambda: (folder / "vault.json").read_bytes() != old["vault.json"], "the new format on disk")
    finally:
        app.stop()
    app = App(exe, folder)
    try:
        app.unlock("Saved list", OLD_PIN)
        # A small window has no unfold buttons, but always the checkboxes.
        names = [label for label in app.labels("checkbox") if label.startswith("Include ")]
        expect(names == ["Include Saved list"], f"the presets are {names}")
        return "the old PIN opens the old list as the preset Saved list, also after a restart"
    finally:
        app.stop()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", required=True)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    exe = str(Path(args.exe).resolve())

    def run(case):
        folder = out / case.__name__
        folder.mkdir()  # must be new
        try:
            return True, case(exe, folder)
        except Exception as error:  # the other cases still count
            return False, error
        finally:
            sealed = folder / "files/Documents/Drafts/sealed"
            if sealed.exists():
                sealed.chmod(0o700)
            shutil.rmtree(folder, ignore_errors=True)

    cases = [full_deletion, stop_with_pin, crash, upgrade_from_0_7_1]
    with ThreadPoolExecutor(len(cases)) as pool:
        results = list(pool.map(run, cases))
    for case, (good, text) in zip(cases, results):
        print(f"{case.__name__}: {'ok' if good else 'FAILED'}: {text}", flush=True)
    if not all(good for good, _ in results):
        sys.exit(1)


if __name__ == "__main__":
    main()
