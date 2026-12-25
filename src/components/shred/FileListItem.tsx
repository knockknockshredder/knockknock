// src/components/shred/FileListItem.tsx
import { useId, useState, type ReactNode } from "react";
import {
  Check,
  CheckCircle,
  Folder,
  Minus,
  Spinner,
  Warning,
  WarningCircle,
  X,
} from "@phosphor-icons/react";
import { useShred } from "@/contexts/ShredContext";
import {
  FAILURE_REASON_COPY,
  isStoppedPartway,
  RECOVERABLE_REASON_COPY,
  ROOT_STATUS_COPY,
  rootStatusCopy,
  WRITE_CHECK_OUTCOME_COPY,
} from "@/lib/outcome-copy";
import { isVaultSaveError } from "@/lib/vault-errors";
import type { ShredFile } from "@/types";
import { ElevationPrompt } from "@/components/settings/ElevationPrompt";

function StatusGlyph({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <span
      role="img"
      aria-label={label}
      className="inline-flex shrink-0 items-center justify-center"
    >
      {children}
    </span>
  );
}

function StatusIcon({ file }: { file: ShredFile }) {
  const result = file.root_result;
  if (result) {
    switch (result.status) {
      case "overwritten":
        return (
          <StatusGlyph label={ROOT_STATUS_COPY.overwritten}>
            <Check
              size={16}
              aria-hidden="true"
              className="text-green-500"
            />
          </StatusGlyph>
        );
      case "may_be_recoverable":
        return (
          <StatusGlyph label={ROOT_STATUS_COPY.may_be_recoverable}>
            <Warning
              size={16}
              aria-hidden="true"
              className="text-amber-500"
            />
          </StatusGlyph>
        );
      case "failed":
        return (
          <StatusGlyph label={ROOT_STATUS_COPY.failed}>
            <X size={16} aria-hidden="true" className="text-red-500" />
          </StatusGlyph>
        );
      case "not_started":
        return (
          <StatusGlyph label={rootStatusCopy(result)}>
            <Minus
              size={16}
              aria-hidden="true"
              className="text-muted-foreground"
            />
          </StatusGlyph>
        );
    }
  }
  switch (file.status) {
    case "pending":
      return (
        <StatusGlyph label="Pending">
          <span aria-hidden="true" className="text-muted-foreground">
            —
          </span>
        </StatusGlyph>
      );
    case "shredding":
      return (
        <StatusGlyph label="Shredding">
          <Spinner
            size={16}
            aria-hidden="true"
            className="animate-spin text-accent"
          />
        </StatusGlyph>
      );
    case "done":
      return (
        <StatusGlyph label="Done">
          <CheckCircle
            size={16}
            aria-hidden="true"
            className="text-green-500"
          />
        </StatusGlyph>
      );
    case "error":
      return (
        <StatusGlyph label="Error">
          <WarningCircle
            size={16}
            aria-hidden="true"
            className="text-red-500"
          />
        </StatusGlyph>
      );
  }
}

function formatBytes(bytes: number): string {
  return bytes > 1073741824
    ? `${(bytes / 1073741824).toFixed(2)} GB`
    : `${(bytes / 1048576).toFixed(1)} MB`;
}

function OutcomeDetails({ id, file }: { id: string; file: ShredFile }) {
  const result = file.root_result;
  if (!result) return null;
  const showSsdNote = result.status === "overwritten" && result.on_ssd;
  const visibleCounts: Array<{ label: string; value: string }> = [];
  if (result.files_overwritten > 0) {
    visibleCounts.push({
      label: "Files overwritten",
      value: String(result.files_overwritten),
    });
  }
  if (result.files_may_be_recoverable > 0) {
    visibleCounts.push({
      label: "Files may be recoverable",
      value: String(result.files_may_be_recoverable),
    });
  }
  if (result.files_failed > 0) {
    visibleCounts.push({
      label: "Files failed",
      value: String(result.files_failed),
    });
  }
  if (result.files_not_started > 0) {
    visibleCounts.push({
      label: "Files not started",
      value: String(result.files_not_started),
    });
  }
  if (result.directories_removed > 0) {
    visibleCounts.push({
      label: "Folders removed",
      value: String(result.directories_removed),
    });
  }
  if (result.links_removed > 0) {
    visibleCounts.push({
      label: "Links removed",
      value: String(result.links_removed),
    });
  }
  if (result.bytes_overwritten > 0) {
    visibleCounts.push({
      label: "Bytes overwritten",
      value: formatBytes(result.bytes_overwritten),
    });
  }
  return (
    <div
      id={id}
      role="region"
      aria-label={`Details for ${file.name}`}
      className="border-t border-border bg-elevated/40 px-4 py-2 text-xs"
    >
      {file.error && <p className="text-red-500">{file.error}</p>}
      <p className="font-medium text-foreground">
        {rootStatusCopy(result)}
      </p>
      <p className="text-muted-foreground">
        {WRITE_CHECK_OUTCOME_COPY[result.write_check]}
      </p>
      {visibleCounts.length > 0 && (
        <ul aria-label="Counts" className="mt-1 text-muted-foreground">
          {visibleCounts.map((count) => (
            <li key={count.label}>{`${count.label}: ${count.value}`}</li>
          ))}
        </ul>
      )}
      {result.recoverable_reasons.length > 0 && (
        <ul aria-label="Reasons" className="mt-1 text-muted-foreground">
          {result.recoverable_reasons.map((entry) => (
            <li key={entry.reason}>
              {`${RECOVERABLE_REASON_COPY[entry.reason]}: ${entry.count}`}
            </li>
          ))}
        </ul>
      )}
      {result.failures.length > 0 && (
        <ul
          aria-label="Failed items"
          className="mt-1 max-h-48 overflow-y-auto font-mono text-muted-foreground"
        >
          {result.failures.map((failure, index) => (
            <li
              key={`${failure.path}:${index}`}
              className="border-t border-border/50 py-1 first:border-t-0"
            >
              <p className="break-all text-foreground">{failure.path}</p>
              <p>{FAILURE_REASON_COPY[failure.reason]}</p>
              {failure.content_overwritten && (
                <p>Not deleted, but its content was already changed</p>
              )}
              {failure.detail && <p className="break-all">{failure.detail}</p>}
            </li>
          ))}
        </ul>
      )}
      {showSsdNote && (
        <p className="mt-1 text-muted-foreground">
          This drive is an SSD; the drive itself may keep older copies.
        </p>
      )}
    </div>
  );
}

export function FileListItem({ file }: { file: ShredFile }) {
  const { removeFile } = useShred();
  const [elevationOpen, setElevationOpen] = useState(false);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const detailsId = useId();

  const result = file.root_result;
  const hasExecutionResult = result !== undefined;
  const isDirectory = file.kind === "directory";
  // Retained failed roots carry a typed result. A blocked or missing target
  // was never executed, so elevation cannot fix it — the Retry-as-admin offer
  // is only valid for execution failures.
  const permissionDeniedFailure = result?.failures.find(
    (failure) => failure.reason === "permission_denied"
  );
  const showElevation =
    result?.status === "failed" && permissionDeniedFailure !== undefined;
  const canRemove = file.status !== "shredding";
  const saveErrorLine =
    result && isVaultSaveError(file.error)
      ? "Saved list was not updated"
      : null;
  const detailsLabel = result
    ? `${rootStatusCopy(result)} details for ${file.name}${
        saveErrorLine ? `, ${saveErrorLine.toLowerCase()}` : ""
      }`
    : undefined;

  const content = (
    <>
      <StatusIcon file={file} />
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1 min-w-0">
          {isDirectory && (
            <Folder
              size={14}
              aria-hidden="true"
              className="shrink-0 text-muted-foreground"
            />
          )}
          <span className="truncate font-mono text-sm text-foreground">
            {file.name}
          </span>
          {file.is_shortcut && (
            <span
              title={
                file.shortcut_target
                  ? `Shortcut to: ${file.shortcut_target}`
                  : "Shortcut"
              }
              className="shrink-0 text-amber-500"
            >
              ⚠️
            </span>
          )}
        </span>
        <span className="flex flex-wrap items-center gap-x-2">
          {isDirectory ? (
            <span className="font-mono text-xs text-muted-foreground">
              folder
            </span>
          ) : (
            <span className="whitespace-nowrap font-mono text-xs text-muted-foreground">
              {file.size > 0 ? formatBytes(file.size) : "—"}
            </span>
          )}
          {result && isStoppedPartway(result) && (
            <span className="text-xs font-medium text-foreground">
              {rootStatusCopy(result)}
            </span>
          )}
          {file.status === "error" && !hasExecutionResult && file.error && (
            <span className="truncate text-xs font-medium text-red-500">
              {file.error}
            </span>
          )}
          {saveErrorLine && (
            <span className="text-xs font-medium text-red-500">
              {saveErrorLine}
            </span>
          )}
        </span>
      </span>
    </>
  );

  return (
    <div className="flex flex-col border-b border-border bg-surface">
      <div className="flex items-center gap-3 px-4 py-2 hover:bg-elevated">
        <div className="flex min-w-0 flex-1 flex-col items-start">
          {result ? (
            <button
              type="button"
              onClick={() => setDetailsOpen((open) => !open)}
              aria-expanded={detailsOpen}
              aria-controls={detailsId}
              aria-label={detailsLabel}
              className="flex w-full min-w-0 items-center gap-3 text-left"
            >
              {content}
            </button>
          ) : (
            <div className="flex w-full min-w-0 items-center gap-3">
              {content}
            </div>
          )}
          {showElevation && (
            <button
              type="button"
              onClick={() => setElevationOpen(true)}
              className="ml-7 font-mono text-xs uppercase tracking-wider text-amber-500 transition-colors hover:text-amber-400"
            >
              Retry as admin
            </button>
          )}
        </div>
        {canRemove && (
          <button
            type="button"
            onClick={() => removeFile(file.id)}
            aria-label={`Remove ${file.name}`}
            className="p-1 text-muted-foreground hover:bg-elevated hover:text-foreground"
          >
            <X size={14} aria-hidden="true" />
          </button>
        )}
      </div>
      {result && detailsOpen && (
        <OutcomeDetails id={detailsId} file={file} />
      )}
      <ElevationPrompt
        open={elevationOpen}
        onOpenChange={setElevationOpen}
        errorMessage={permissionDeniedFailure?.detail ?? file.error}
      />
    </div>
  );
}
