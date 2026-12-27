"""Why did one first frame take seconds? Repeats the new app's own self-check
(time from its start to its first frame) while taking away one kind of warmth at
a time. Needs a build with the `driver` feature.

    python first_frame.py --system x11|macos --exe <app> --out <folder>
        --label <what is different> [--runs N] [--drop shaders|fonts|files|copy] [--portal]
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import measure
import outside


def drop(system, what, exe):
    """Removes one kind of cache; returns the program to run."""
    if what == "copy":
        # A file the system has not seen: whatever it checks, it checks again.
        target = Path(tempfile.mkdtemp(prefix="kk-copy-")) / exe.name
        shutil.copy2(exe, target)
        return target
    if what == "files":
        command = ["sudo", "purge"] if system == "macos" else ["sudo", "sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches"]
        subprocess.run(command, check=True)
    elif what == "fonts":
        shutil.rmtree(Path.home() / ".cache" / "fontconfig", ignore_errors=True)
    elif what == "shaders":
        if system == "macos":
            base = Path(subprocess.run(["getconf", "DARWIN_USER_CACHE_DIR"], capture_output=True, text=True).stdout.strip())
            print("per user cache folders:", sorted(p.name for p in base.glob("*")), flush=True)
            caches = [*base.glob("*/com.apple.metal*"), *base.glob("com.apple.metal*")]
        else:
            caches = list((Path.home() / ".cache").glob("mesa_shader_cache*"))
        for path in caches:
            shutil.rmtree(path, ignore_errors=True)
        print("removed shader caches:", [str(p) for p in caches], flush=True)
    return exe


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--system", required=True, choices=["x11", "macos"])
    parser.add_argument("--exe", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--label", required=True)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--drop", choices=["shaders", "fonts", "files", "copy"])
    parser.add_argument("--portal", action="store_true", help="start the desktop portal before the first run")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    if not os.environ.get("GITHUB_ACTIONS"):
        sys.exit("this empties caches: it runs on CI runners only")
    if args.portal:
        measure.prepare_session(args.system)
    watch = outside.current(args.system, args.out.resolve())

    records = []
    for run in range(1, args.runs + 1):
        exe = drop(args.system, args.drop, args.exe.resolve()) if args.drop else args.exe.resolve()
        report = (args.out / "report.json").resolve()
        report.unlink(missing_ok=True)
        started = time.perf_counter()
        with open(args.out / "app.log", "w+") as log:
            process, visible, _, _ = watch.launch(
                [str(exe), "--self-check", str(report)], stdout=log, stderr=log
            )
            process.wait(timeout=180)
            log.seek(0)
            said = log.read()
        record = {"label": args.label, "run": run, "window_ms": visible * 1000,
                  "process_ms": (time.perf_counter() - started) * 1000}
        if report.exists():
            found = json.loads(report.read_text())
            record |= {key: found[key] for key in ("first_frame_ms", "scroll", "gpu")}
        else:
            record["error"] = said[-1000:]
        records.append(record)
        print(json.dumps(record), flush=True)
    with open(args.out / "first-frame.jsonl", "a") as log:
        log.writelines(json.dumps(record) + "\n" for record in records)


if __name__ == "__main__":
    main()
