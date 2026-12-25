// src/components/shred/TrashCheckbox.tsx
import { useEffect, useId, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { CaretDown, CaretUp } from "@phosphor-icons/react";
import { Checkbox } from "@/components/ui/checkbox";
import { binName, binReasonCopy } from "@/lib/trash-copy";
import { cn, formatBytes } from "@/lib/utils";
import type { TrashBin, TrashReport } from "@/types";

interface TrashCheckboxProps {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  /** A run is going on: the box is locked, and the bin is read again after. */
  busy?: boolean;
}

type LoadState = "loading" | "ready" | "error";

function contentsLabel(count: number, bytes: number): string {
  return `${count} item${count === 1 ? "" : "s"} · ${formatBytes(bytes)}`;
}

function driveLine(bin: TrashBin): string {
  if (bin.error) {
    return `Unreadable: ${binReasonCopy(bin.error)}`;
  }
  return bin.items.length === 0
    ? "Empty"
    : contentsLabel(bin.items.length, bin.bytes);
}

export function TrashCheckbox({
  checked,
  onCheckedChange,
  busy = false,
}: TrashCheckboxProps) {
  const [loadState, setLoadState] = useState<LoadState>("loading");
  const [report, setReport] = useState<TrashReport | null>(null);
  const [expanded, setExpanded] = useState(false);
  const checkboxId = useId();
  const summaryId = useId();
  const detailsId = useId();

  const label = binName();

  // The bin changes outside the app, so it is read again when the window gets
  // the focus back and after a run.
  useEffect(() => {
    if (busy) return;
    let latest = 0;
    let cancelled = false;
    const load = () => {
      const request = ++latest;
      const isCurrent = () => !cancelled && request === latest;
      invoke<TrashReport>("get_trash_report")
        .then((result) => {
          if (!isCurrent()) return;
          setReport(result);
          setLoadState("ready");
        })
        .catch(() => {
          if (!isCurrent()) return;
          setReport(null);
          setLoadState("error");
        });
    };
    load();
    window.addEventListener("focus", load);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", load);
    };
  }, [busy]);

  const bins = report?.bins ?? [];
  // An unreadable bin lists no items, so it never counts towards these.
  const count = bins.reduce((total, bin) => total + bin.items.length, 0);
  const bytes = bins.reduce((total, bin) => total + bin.bytes, 0);
  const skipped = bins.filter((bin) => bin.error);
  const selectable = count > 0;

  useEffect(() => {
    if (loadState !== "loading" && !selectable && checked) {
      onCheckedChange(false);
    }
  }, [loadState, selectable, checked, onCheckedChange]);

  const skippedDrives = `${skipped.map((bin) => bin.drive).join(", ")} skipped`;
  let summary: string;
  if (loadState === "loading") {
    summary = "Checking...";
  } else if (loadState === "error") {
    summary = `${label} could not be checked`;
  } else if (count > 0) {
    summary = contentsLabel(count, bytes);
    if (skipped.length > 0) summary += ` · ${skippedDrives}`;
  } else if (skipped[0]?.error) {
    summary = `${skippedDrives}: ${binReasonCopy(skipped[0].error)}`;
  } else {
    summary = "Empty";
  }

  const showDetails = bins.length > 0;

  return (
    <div className="flex flex-col gap-1.5 w-full">
      <div className="flex items-center gap-2">
        <Checkbox
          id={checkboxId}
          aria-describedby={summaryId}
          checked={selectable && checked}
          disabled={!selectable || busy}
          onCheckedChange={(next) => onCheckedChange(next === true)}
        />
        <label
          htmlFor={checkboxId}
          className={cn(
            "font-mono text-xs",
            selectable ? "text-foreground" : "text-muted-foreground"
          )}
        >
          {label}
        </label>
      </div>
      {showDetails ? (
        <button
          type="button"
          aria-expanded={expanded}
          aria-controls={detailsId}
          onClick={() => setExpanded((previous) => !previous)}
          className="flex items-center gap-1 self-start text-left font-mono text-xs text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        >
          <span id={summaryId}>{summary}</span>
          <span className="sr-only">, show drives</span>
          {expanded ? (
            <CaretUp size={10} aria-hidden="true" />
          ) : (
            <CaretDown size={10} aria-hidden="true" />
          )}
        </button>
      ) : (
        <p id={summaryId} className="font-mono text-xs text-muted-foreground">
          {summary}
        </p>
      )}
      {showDetails && expanded && (
        <ul
          id={detailsId}
          aria-label={`${label} by drive`}
          className="border border-border bg-background px-2 py-1 font-mono text-xs"
        >
          {bins.map((bin) => (
            <li
              key={bin.drive}
              className="flex items-baseline justify-between gap-2"
            >
              <span className="break-all text-foreground">{bin.drive}</span>
              <span className="text-muted-foreground">
                {driveLine(bin)}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
