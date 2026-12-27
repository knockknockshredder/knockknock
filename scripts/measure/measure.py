"""Measures 0.7.1 and the new app side by side, one at a time.

    python measure.py --system windows|macos|x11|wayland --downloads <folder with
        the v0.7.1 release files> --new <release build without `driver`> --out <folder>

Each series copies an app into a new empty folder, where its data folder then
lands, starts it once (first start) and once more (later start)."""

import argparse
import gzip
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import time
import traceback
from pathlib import Path

import psutil

import outside

RELEASE_FILES = {
    "windows": "KnockKnock_0.7.1_x64.exe",
    "macos": "KnockKnock_0.7.1_aarch64.dmg",
    "x11": "KnockKnock_0.7.1_amd64.AppImage",
    "wayland": "KnockKnock_0.7.1_amd64.AppImage",
}
#: Memory is read this long after the window shows, and processor time is
#: counted over the same length after that. Both come from the task.
REST = 10


def checked_download(folder, name):
    """The release file, after its sum matches the published one."""
    path = folder / name
    lines = (folder / "SHA256SUMS.txt").read_text().splitlines()
    # The published list names each file with the folder it was built in.
    sums = {line.split()[1].rsplit("/", 1)[-1]: line.split()[0] for line in lines if line.strip()}
    expected = sums.get(name)
    actual = hashlib.sha256(path.read_bytes()).hexdigest()
    if actual != expected:
        raise SystemExit(f"checksum of {name} is {actual}, published {expected}")
    print(f"{name}: sha256 matches", flush=True)
    return path


def tree_size(folder):
    return sum(p.stat().st_size for p in folder.rglob("*") if p.is_file() and not p.is_symlink())


class Old:
    name = "old"

    def __init__(self, system, download, stage):
        self.system, self.download = system, download
        self.sizes = {"download": download.stat().st_size}
        if system == "macos":
            mount = stage / "mount"
            subprocess.run(["hdiutil", "attach", str(download), "-mountpoint", str(mount), "-nobrowse", "-readonly"], check=True)
            self.source = stage / "KnockKnock.app"
            subprocess.run(["ditto", str(next(mount.glob("*.app"))), str(self.source)], check=True)
            subprocess.run(["hdiutil", "detach", str(mount)], check=True)
            self.sizes["unpacked"] = tree_size(self.source)
        elif system == "windows":
            self.source = download
            self.sizes["unpacked"] = download.stat().st_size
        else:
            self.source = stage / download.name
            shutil.copy(download, self.source)
            self.source.chmod(0o755)
            subprocess.run([str(self.source), "--appimage-extract"], cwd=stage, check=True, stdout=subprocess.DEVNULL)
            self.sizes["unpacked"] = tree_size(stage / "squashfs-root")

    def install(self, folder):
        """A copy of the app in `folder`; returns what to run."""
        if self.system == "macos":
            app = folder / "KnockKnock.app"
            subprocess.run(["ditto", str(self.source), str(app)], check=True)
            return next((app / "Contents" / "MacOS").iterdir())
        target = folder / self.source.name
        shutil.copy2(self.source, target)
        return target


class New:
    name = "new"

    def __init__(self, exe):
        self.source = exe
        size = exe.stat().st_size
        # There is no package of the new app yet; gzip shows what one could be.
        self.sizes = {"unpacked": size, "gzip": len(gzip.compress(exe.read_bytes(), 9))}

    def install(self, folder):
        target = folder / self.source.name
        shutil.copy2(self.source, target)
        return target


def environment(system, folder, marker):
    env = dict(os.environ, KK_MEASURE=marker)
    env.pop("RUST_LOG", None)
    if system in ("x11", "wayland"):
        # Caches and settings of the web view and of the graphics driver.
        for kind in ("CACHE", "DATA", "CONFIG"):
            path = folder / f"xdg-{kind.lower()}"
            path.mkdir(exist_ok=True)
            env[f"XDG_{kind}_HOME"] = str(path)
    return env


def forget_web_data():
    """macOS keeps a web view's data in the home folder whatever the app asks.
    This is a throwaway runner, so it is removed before each first start."""
    library = Path.home() / "Library"
    for kind in ("WebKit", "Caches", "HTTPStorages", "Saved Application State"):
        for path in (library / kind).glob("*"):
            if "knockknock" in path.name.lower():
                shutil.rmtree(path, ignore_errors=True)
                print("removed", path, flush=True)


def stop(processes):
    for process in processes.values():
        try:
            process.kill()
        except psutil.Error:
            pass
    _, alive = psutil.wait_procs(list(processes.values()), timeout=20)
    if alive:
        raise RuntimeError(f"processes survived: {alive}")


def cpu_seconds(processes):
    result = {}
    for pid, process in processes.items():
        try:
            times = process.cpu_times()
            result[pid] = times.user + times.system
        except psutil.Error:
            pass
    return result


def one_run(system, watch, exe, folder, marker, out, label):
    with open(out / f"{label}.log", "wb") as log:
        process, visible, window, started = watch.launch(
            [str(exe)], cwd=folder, env=environment(system, folder, marker), stdout=log, stderr=log
        )
    shown = started + visible
    marks = {"id": marker, "folder": str(folder)}
    processes = {process.pid: psutil.Process(process.pid)}
    try:
        record = {"window_ms": visible * 1000, "painted_ms": None}
        try:
            while time.perf_counter() - shown < REST - 1:
                if watch.painted(window):
                    record["painted_ms"] = (time.perf_counter() - started) * 1000
                    break
                time.sleep(0.02)
        except Exception as error:  # the runner may not allow a capture
            record["painted_error"] = str(error)
        time.sleep(max(0, shown + REST - time.perf_counter()))

        processes = watch.processes(process.pid, marks)
        memory = []
        for pid, member in processes.items():
            try:
                memory.append({"pid": pid, "name": member.name(), **watch.memory(member)})
            except (psutil.Error, RuntimeError):
                if member.is_running():  # a helper that has just ended is not at rest
                    raise
        record["processes"] = memory
        record["memory"] = {key: sum(m[key] for m in memory) for key in memory[0] if key not in ("pid", "name")}

        before, since = cpu_seconds(processes), time.perf_counter()
        time.sleep(REST)
        processes = watch.processes(process.pid, marks)
        after = cpu_seconds(processes)
        record["cpu_ms"] = sum(value - before.get(pid, 0) for pid, value in after.items()) * 1000
        for member in memory:
            member["cpu_ms"] = (after.get(member["pid"], 0) - before.get(member["pid"], 0)) * 1000
        record["cpu_window_s"] = time.perf_counter() - since
        record["window_size"] = watch.size(window)
        watch.screenshot(window, process.pid, out / f"{label}.png")
        return record
    finally:
        processes.update(watch.processes(process.pid, marks) if process.poll() is None else {})
        stop(processes)
        process.wait()


def prepare_session(system, watch=None):
    """The session services a signed-in desktop already runs, so that whichever
    app starts first does not pay for starting them."""
    if system == "macos":
        # The runner's screen is smaller than the app's window, which shrinks
        # one app and not the other.
        subprocess.run([str(watch.watcher), "display"], check=True)
    if system == "wayland":
        # sway tiles new windows; both apps should keep their own 1200x800.
        for criteria in ('app_id=".*"', 'class=".*"'):
            subprocess.run(["swaymsg", f"for_window [{criteria}] floating enable"], check=True)
    if system in ("x11", "wayland"):
        result = subprocess.run(
            ["gdbus", "call", "--session", "--timeout", "60", "--dest", "org.freedesktop.portal.Desktop",
             "--object-path", "/org/freedesktop/portal/desktop",
             "--method", "org.freedesktop.portal.Settings.ReadAll", "['org.freedesktop.appearance']"],
            capture_output=True, text=True,
        )  # fmt: skip
        print("portal:", result.stdout.strip() or result.stderr.strip(), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--system", required=True, choices=list(RELEASE_FILES))
    parser.add_argument("--downloads", required=True, type=Path)
    parser.add_argument("--new", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    args.out = args.out.resolve()

    # Resolved: a short Windows name or a macOS link would not match what the
    # processes report.
    root = Path(tempfile.mkdtemp(prefix="kk-measure-")).resolve()
    watch = outside.current(args.system, root)
    stage = root / "stage"
    stage.mkdir()
    download = checked_download(args.downloads, RELEASE_FILES[args.system])
    apps = [Old(args.system, download.resolve(), stage), New(args.new.resolve())]
    result = {
        "system": args.system,
        "machine": {"cpus": os.cpu_count(), "memory": psutil.virtual_memory().total},
        "sizes": {app.name: app.sizes for app in apps},
        "runs": [],
    }
    prepare_session(args.system, watch)
    failures = 0
    for series in range(1, args.runs + 1):
        for app in apps:
            folder = root / f"{app.name}-{series}"
            folder.mkdir()
            exe = app.install(folder)
            if args.system == "macos" and app.name == "old":
                forget_web_data()
            time.sleep(2)  # let the copy and the previous app's exit settle
            for start in ("first", "later"):
                label = f"{app.name}-{series}-{start}"
                record = {"app": app.name, "series": series, "start": start}
                try:
                    record |= one_run(args.system, watch, exe, folder, label, args.out, label)
                except Exception as error:
                    traceback.print_exc()
                    log = args.out / f"{label}.log"
                    tail = log.read_text(errors="replace")[-600:] if log.exists() else ""
                    record["error"] = f"{error} | {' '.join(tail.split())}"
                    failures += 1
                result["runs"].append(record)
                print(json.dumps({k: v for k, v in record.items() if k != "processes"}), flush=True)
                (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
                time.sleep(2)
            data = folder / "KnockKnock-data"
            made = sorted(p.name for p in data.iterdir()) if data.is_dir() else []
            print(f"{app.name}-{series} data folder: {made}", flush=True)
    if failures:
        raise SystemExit(f"{failures} runs failed")


if __name__ == "__main__":
    main()
