// src/components/shred/TrashCheckbox.tsx
import { useEffect, useId, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { CaretDown, CaretUp } from "@phosphor-icons/react";
import { Checkbox } from "@/components/ui/checkbox";
import { cn, isMacOS, isWindows } from "@/lib/utils";
import type { TrashBin, TrashReason, TrashReport } from "@/types";

interface TrashCheckboxProps {
  onCheckedChange?: (checked: boolean) => void;
}

type LoadState = "loading" | "ready" | "error";

function reasonCopy(reason: TrashReason | null, onMac: boolean): string {
  switch (reason) {
    case "permission_denied":
      return onMac
        ? "Access denied — allow Full Disk Access in System Settings"
        : "Access denied";
    case "link":
      return "Location is a link";
    case "not_a_directory":
      return "Location is not a folder";
    case "unsafe_trash":
      return "Unsafe Trash permissions";
    case "io":
    case null:
      return "Could not read location";
  }
}

function countLabel(count: number): string {
  return `${count} item${count === 1 ? "" : "s"}`;
}

/** Binary IEC formatter, matching the drive group headers. */
function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : value >= 10 ? 1 : 2)} ${units[unitIndex]}`;
}

function driveLine(bin: TrashBin, onMac: boolean): string {
  if (bin.state === "unreadable") {
    return `Unreadable: ${reasonCopy(bin.reason, onMac)}`;
  }
  if (bin.items.length === 0) {
    return "Empty";
  }
  return `${countLabel(bin.items.length)} · ${formatBytes(bin.bytes)}`;
}

export function TrashCheckbox({ onCheckedChange }: TrashCheckboxProps) {
  const [checked, setChecked] = useState(false);
  const [loadState, setLoadState] = useState<LoadState>("loading");
  const [report, setReport] = useState<TrashReport | null>(null);
  const [expanded, setExpanded] = useState(false);
  const checkboxId = useId();
  const summaryId = useId();
  const detailsId = useId();

  const onMac = isMacOS();
  const label = isWindows() ? "Recycle Bin" : "Trash";

  useEffect(() => {
    let cancelled = false;
    invoke<TrashReport>("get_trash_report")
      .then((result) => {
        if (cancelled) return;
        setReport(result);
        setLoadState("ready");
      })
      .catch(() => {
        if (!cancelled) setLoadState("error");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const unreadableBin =
    report?.bins.find((bin) => bin.state === "unreadable") ?? null;
  const hasUnreadable = unreadableBin !== null;
  const isEmpty =
    loadState === "ready" &&
    !hasUnreadable &&
    (report?.totals.items ?? 0) === 0;
  const selectable =
    loadState === "ready" && !hasUnreadable && !isEmpty;

  useEffect(() => {
    if (!selectable && checked) {
      setChecked(false);
      onCheckedChange?.(false);
    }
  }, [selectable, checked, onCheckedChange]);

  let summary: string;
  if (loadState === "loading") {
    summary = "Checking...";
  } else if (loadState === "error") {
    summary = `${label} could not be checked`;
  } else if (hasUnreadable) {
    summary = reasonCopy(unreadableBin?.reason ?? null, onMac);
  } else if (isEmpty) {
    summary = "Empty";
  } else {
    const totals = report?.totals ?? { items: 0, bytes: 0 };
    summary = `${countLabel(totals.items)} · ${formatBytes(totals.bytes)}`;
  }

  const bins = report?.bins ?? [];
  const showDetails = loadState === "ready" && bins.length > 0;

  return (
    <div className="flex flex-col gap-1.5 w-full">
      <div className="flex items-center gap-2">
        <Checkbox
          id={checkboxId}
          aria-label={label}
          aria-describedby={summaryId}
          checked={selectable && checked}
          disabled={!selectable}
          onCheckedChange={(next) => {
            const value = next === true;
            setChecked(value);
            onCheckedChange?.(value);
          }}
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
          id={summaryId}
          aria-expanded={expanded}
          aria-controls={detailsId}
          onClick={() => setExpanded((previous) => !previous)}
          className="flex items-center gap-1 self-start text-left font-mono text-xs text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        >
          <span>{summary}</span>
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
              key={bin.id}
              className="flex items-baseline justify-between gap-2"
            >
              <span className="break-all text-foreground">{bin.drive}</span>
              <span className="text-muted-foreground">
                {driveLine(bin, onMac)}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
