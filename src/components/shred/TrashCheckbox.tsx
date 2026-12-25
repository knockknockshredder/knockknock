// src/components/shred/TrashCheckbox.tsx
import { useEffect, useId, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { CaretDown, CaretUp } from "@phosphor-icons/react";
import { Checkbox } from "@/components/ui/checkbox";
import { cn, formatBytes, isMacOS, isWindows } from "@/lib/utils";
import type { TrashBin, TrashReason, TrashReport } from "@/types";

interface TrashCheckboxProps {
  onCheckedChange?: (checked: boolean) => void;
}

type LoadState = "loading" | "ready" | "error";

function reasonCopy(reason: TrashReason, onMac: boolean): string {
  switch (reason) {
    case "permission_denied":
      return onMac
        ? "Access denied — allow Full Disk Access in System Settings"
        : "Access denied";
    case "link":
      return "Location is a link";
    case "not_a_directory":
      return "Location is not a folder";
    case "io":
      return "Could not read location";
  }
}

function contentsLabel(count: number, bytes: number): string {
  return `${count} item${count === 1 ? "" : "s"} · ${formatBytes(bytes)}`;
}

function driveLine(bin: TrashBin, onMac: boolean): string {
  if (bin.error) {
    return `Unreadable: ${reasonCopy(bin.error, onMac)}`;
  }
  return bin.items.length === 0
    ? "Empty"
    : contentsLabel(bin.items.length, bin.bytes);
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

  const bins = report?.bins ?? [];
  // An unreadable bin lists no items, so it never counts towards these.
  const count = bins.reduce((total, bin) => total + bin.items.length, 0);
  const bytes = bins.reduce((total, bin) => total + bin.bytes, 0);
  const skipped = bins.filter((bin) => bin.error);
  const selectable = count > 0;

  useEffect(() => {
    if (!selectable && checked) {
      setChecked(false);
      onCheckedChange?.(false);
    }
  }, [selectable, checked, onCheckedChange]);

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
    summary = `${skippedDrives}: ${reasonCopy(skipped[0].error, onMac)}`;
  } else {
    summary = "Empty";
  }

  const showDetails = bins.length > 0;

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
              key={bin.drive}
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
