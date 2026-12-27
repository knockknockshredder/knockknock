"""Turns the artifacts of the measuring jobs into one table (Markdown).

    python report.py <folder holding the downloaded artifacts>
"""

import json
import statistics
import sys
from pathlib import Path

MB = 1_000_000


def spread(values, scale=1, digits=0):
    if not values:
        return "not measured"
    values = [value / scale for value in values]
    return f"{statistics.median(values):.{digits}f} ({min(values):.{digits}f}–{max(values):.{digits}f}), n={len(values)}"


def main():
    folder = Path(sys.argv[1])
    lines = ["0.7.1 shows its PIN setup, the new app its main screen with made-up data.", "",
             "| system | measure (median, range) | 0.7.1 | new app |", "|---|---|---|---|"]  # fmt: skip
    details = []
    for path in sorted(folder.rglob("result.json")):
        result = json.loads(path.read_text())
        system, sizes = result["system"], result["sizes"]

        def row(name, old, new):
            lines.append(f"| {system} | {name} | {old} | {new} |")

        row("download, MB", f"{sizes['old']['download'] / MB:.1f}",
            f"none yet (binary gzipped: {sizes['new']['gzip'] / MB:.1f})")  # fmt: skip
        row("unpacked, MB", f"{sizes['old']['unpacked'] / MB:.1f}", f"{sizes['new']['unpacked'] / MB:.1f}")

        def pick(app, start, get):
            runs = (r for r in result["runs"] if r["app"] == app and r["start"] == start and "error" not in r)
            return [value for value in map(get, runs) if value is not None]

        for start in ("first", "later"):
            def both(name, get, scale=1, digits=0):
                row(f"{name}, {start} start", *(spread(pick(app, start, get), scale, digits) for app in ("old", "new")))

            both("window visible, ms", lambda r: r["window_ms"])
            both("window shows content, ms", lambda r: r["painted_ms"])
            both("working set, MB", lambda r: r["memory"]["working_set"], MB, 1)
            both("private memory, MB", lambda r: r["memory"]["private"], MB, 1)
            for extra, title in (("commit", "committed private memory, MB"), ("pss", "proportional set size, MB")):
                if any(extra in r.get("memory", {}) for r in result["runs"]):
                    both(title, lambda r: r["memory"].get(extra), MB, 1)
            both("processor time in 10 s at rest, ms", lambda r: r["cpu_ms"])
            both("processes", lambda r: len(r["processes"]))

        details.append(f"\n**{system}** ({result['machine']['cpus']} CPUs)")
        for app in ("old", "new"):
            runs = [r for r in result["runs"] if r["app"] == app]
            good = [r for r in runs if "error" not in r]
            if good:
                names = sorted(p["name"] for p in good[0]["processes"])
                sizes_seen = sorted({r["window_size"] for r in good})
                details.append(f"- {app}: window {', '.join(sizes_seen)}; processes: {', '.join(names)}")
                busy = sorted(good[0]["processes"], key=lambda p: -p.get("cpu_ms", 0))
                shares = ", ".join(f"{p['name']} {p.get('cpu_ms', 0):.0f}" for p in busy)
                details.append(f"- {app}: processor ms at rest by process, first run: {shares}")
            for start in ("first", "later"):
                times = [f"{r['window_ms']:.0f}" for r in runs if r["start"] == start and "error" not in r]
                details.append(f"- {app} {start} starts in order, window visible ms: {', '.join(times)}")
            details += [f"- {app} run {r['series']} {r['start']} failed: {r['error']}" for r in runs if "error" in r]
            errors = {r["painted_error"] for r in runs if "painted_error" in r}
            details += [f"- {app}: content not detected: {error}" for error in errors]

    for path in sorted(folder.rglob("first-frame.jsonl")):
        records = [json.loads(line) for line in path.read_text().splitlines()]
        details += ["", f"**First frame, new app, {path.parent.name}** (ms, runs in order)", "",
                    "| condition | window visible, seen from outside | app's own first frame | whole self-check |",
                    "|---|---|---|---|"]  # fmt: skip
        for label in dict.fromkeys(r["label"] for r in records):
            runs = [r for r in records if r["label"] == label]
            first = ", ".join(f"{r['first_frame_ms']:.0f}" if "first_frame_ms" in r else "failed" for r in runs)
            total = ", ".join(f"{r['process_ms']:.0f}" for r in runs)
            seen = ", ".join(f"{r['window_ms']:.0f}" for r in runs)
            details.append(f"| {label} | {seen} | {first} | {total} |")
        scroll = [r["scroll"] for r in records if "scroll" in r]
        details.append(f"\nScrolling 100,000 rows: average frame {spread([s['average_ms'] for s in scroll], 1, 1)} ms, "
                       f"worst frame {spread([s['worst_ms'] for s in scroll], 1, 1)} ms. "
                       f"Renderer: {next((r['gpu'] for r in records if r.get('gpu')), 'not reported')}")  # fmt: skip
    print("\n".join(lines + details))


if __name__ == "__main__":
    main()
