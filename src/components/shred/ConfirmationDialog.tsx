// src/components/shred/ConfirmationDialog.tsx
import { Fragment, useId, useState, type ReactNode } from "react";
import {
  FAILURE_REASON_COPY,
  RECOVERABLE_REASON_COPY,
} from "@/lib/outcome-copy";
import { Checkbox } from "@/components/ui/checkbox";
import type { DeletionReview } from "@/types";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";

export type ConfirmationReviewState =
  | { status: "ready"; review: DeletionReview }
  | { status: "failed" };

const BROWSER_CLOSE_COPY =
  "Selected browsers will close completely, including other profiles.";

interface ReviewDetailsProps {
  summary: string;
  listLabel: string;
  items: ReactNode[];
}

function ReviewDetails({ summary, listLabel, items }: ReviewDetailsProps) {
  const [open, setOpen] = useState(false);
  const listId = useId();

  return (
    <div className="flex flex-col items-start gap-1">
      <button
        type="button"
        aria-expanded={open}
        aria-controls={listId}
        onClick={() => setOpen((previous) => !previous)}
        className="text-left font-mono text-xs text-foreground underline decoration-dotted underline-offset-2 hover:text-accent focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
      >
        {summary}
      </button>
      {open && (
        <ul
          id={listId}
          aria-label={listLabel}
          tabIndex={0}
          className="max-h-32 w-full overflow-y-auto border border-border bg-background px-2 py-1 font-mono text-xs"
        >
          {items}
        </ul>
      )}
    </div>
  );
}

interface ConfirmationDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  fileCount: number;
  folderCount: number;
  profileCount: number;
  /** The ticked bin as it was listed for this confirmation. */
  bin?: { name: string; count: number; skipped: string[] };
  reviewState: ConfirmationReviewState;
  /** Selected browsers whose running state the backend reports as unknown. */
  unknownSelectedBrowsers: string[];
  cleanupSelected: boolean;
  onCleanupSelectedChange: (checked: boolean) => void;
  onConfirm: () => void;
}

export function ConfirmationDialog({
  open,
  onOpenChange,
  fileCount,
  folderCount,
  profileCount,
  bin,
  reviewState,
  unknownSelectedBrowsers,
  cleanupSelected,
  onCleanupSelectedChange,
  onConfirm,
}: ConfirmationDialogProps) {
  const hasFiles = fileCount > 0;
  const hasFolders = folderCount > 0;
  const hasProfiles = profileCount > 0;

  const filePart = hasFiles ? (
    <>
      <strong>
        {fileCount} file{fileCount !== 1 ? "s" : ""}
      </strong>
    </>
  ) : null;
  const folderPart = hasFolders ? (
    <>
      <strong>
        {folderCount} folder{folderCount !== 1 ? "s" : ""}
      </strong>
    </>
  ) : null;
  const profilePart = hasProfiles ? (
    <>
      <strong>
        {profileCount} browser profile{profileCount !== 1 ? "s" : ""}
      </strong>
    </>
  ) : null;

  const binPart =
    bin && bin.count > 0 ? (
      <>
        the{" "}
        <strong>
          {bin.count} item{bin.count !== 1 ? "s" : ""}
        </strong>{" "}
        in the <strong>{bin.name}</strong>
      </>
    ) : null;

  const shredParts = [filePart, folderPart, binPart].filter(Boolean);
  const hasShredTargets = shredParts.length > 0;
  const shredPhrase = shredParts.map((part, index) => (
    <Fragment key={index}>
      {index > 0 && (index === shredParts.length - 1 ? " and " : ", ")}
      {part}
    </Fragment>
  ));

  let description: ReactNode;

  if (hasShredTargets) {
    description = (
      <>
        This will overwrite and delete {shredPhrase}
        {hasProfiles ? (
          <> and selected local data from {profilePart}</>
        ) : null}
        . KnockKnock has no Undo. File and folder targets will be processed
        using the currently selected deletion method and write-check settings.
      </>
    );
  } else if (hasProfiles) {
    description = (
      <>
        This will delete selected local data from {profilePart}. KnockKnock has
        no Undo. Browser account data, synchronized copies, and copies stored on
        other devices are not affected.
      </>
    );
  } else {
    description = "Nothing selected.";
  }

  const reviewFailed = reviewState.status === "failed";
  const review = reviewState.status === "ready" ? reviewState.review : null;
  const confirmDisabled =
    reviewFailed ||
    unknownSelectedBrowsers.length > 0 ||
    (!hasShredTargets && !hasProfiles);
  const runningNow = review?.browsers_to_close ?? [];
  const forecast = review?.forecast ?? [];
  const atRisk = forecast.filter((item) => item.reason !== null).length;
  // A clean forecast names what was checked: it says nothing about browser
  // profiles, and a folder's files were not looked at.
  const checkedFolders = forecast.filter((item) => item.folder).length;
  const checkedFiles = forecast.length - checkedFolders;
  const mayBeMore = forecast.some((item) => item.folder && item.reason === null);
  const checked = [
    checkedFiles > 0 && `${checkedFiles} file${checkedFiles === 1 ? "" : "s"}`,
    checkedFolders > 0 &&
      `${checkedFolders} folder${
        checkedFolders === 1 ? "" : "s"
      } (drive check only)`,
  ]
    .filter(Boolean)
    .join(" and ");

  return (
    <AlertDialog open={open} onOpenChange={onOpenChange}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle className="font-mono">
            Confirm Deletion
          </AlertDialogTitle>
          <AlertDialogDescription>{description}</AlertDialogDescription>
          {bin?.skipped.map((line) => (
            <p key={line} className="mt-2 font-mono text-xs text-foreground">
              {line}
            </p>
          ))}
          {hasProfiles && (
            <p className="mt-2 font-mono text-xs text-muted-foreground">
              {BROWSER_CLOSE_COPY}
            </p>
          )}
          {hasProfiles && runningNow.length > 0 && (
            <p className="font-mono text-xs text-foreground">
              Running now and will close:{" "}
              {runningNow
                .map((browser) =>
                  // Every Firefox edition shares one data folder, so all close.
                  browser.browser_id === "firefox"
                    ? `${browser.name} (all editions)`
                    : browser.name
                )
                .join(", ")}
              .
            </p>
          )}
          {unknownSelectedBrowsers.map((name) => (
            <p
              key={name}
              className="mt-2 text-amber-500 font-mono text-xs"
              role="alert"
            >
              KnockKnock could not confirm that {name} is closed. Browser data
              deletion is unavailable.
            </p>
          ))}
          {reviewFailed && (
            <p className="mt-2 text-amber-500 font-mono text-xs" role="alert">
              Deletion check failed.
            </p>
          )}
          {review && (
            <div className="mt-2 flex flex-col items-start gap-2">
              {forecast.length > 0 && (
                <ReviewDetails
                  summary={
                    atRisk > 0
                      ? `Forecast: ${mayBeMore ? "at least " : ""}${atRisk} of ${forecast.length} item${
                          forecast.length === 1 ? "" : "s"
                        } may stay recoverable`
                      : `Forecast for main content: overwrite in place expected for ${checked}`
                  }
                  listLabel="Forecast"
                  items={forecast.map((item, index) => (
                    <li
                      key={`${item.path}-${index}`}
                      className="flex flex-wrap gap-x-2"
                    >
                      <span className="break-all">{item.path}</span>
                      <span className="text-muted-foreground">
                        {item.reason
                          ? RECOVERABLE_REASON_COPY[item.reason]
                          : "Main content: overwrite in place expected"}
                        {item.folder && " (drive check only)"}
                      </span>
                    </li>
                  ))}
                />
              )}
              {review.shadow_copies_possible && (
                <p className="font-mono text-xs text-muted-foreground">
                  Windows shadow copies may keep older versions.
                </p>
              )}
              {review.read_only.length > 0 && (
                <ReviewDetails
                  summary={`${review.read_only.length} read-only file${
                    review.read_only.length === 1 ? "" : "s"
                  }`}
                  listLabel="Read-only files"
                  items={review.read_only.map((path, index) => (
                    <li key={`${path}-${index}`} className="break-all">
                      {path}
                    </li>
                  ))}
                />
              )}
              {review.protected.length > 0 && (
                <ReviewDetails
                  summary={`${review.protected.length} protected item${
                    review.protected.length === 1 ? "" : "s"
                  } will be ${
                    review.protect_system_files ? "refused" : "deleted"
                  }`}
                  listLabel="Protected items"
                  items={review.protected.map((item, index) => (
                    <li
                      key={`${item.path}-${index}`}
                      className="flex flex-wrap gap-x-2"
                    >
                      <span className="break-all">{item.path}</span>
                      <span className="text-muted-foreground">
                        {FAILURE_REASON_COPY[item.reason]}
                      </span>
                    </li>
                  ))}
                />
              )}
              {review.blocked.length > 0 && (
                <ReviewDetails
                  summary={`${review.blocked.length} blocked item${
                    review.blocked.length === 1 ? "" : "s"
                  } will be skipped`}
                  listLabel="Blocked items"
                  items={review.blocked.map((item, index) => (
                    <li
                      key={`${item.path}-${index}`}
                      className="flex flex-wrap gap-x-2"
                    >
                      <span className="break-all">{item.path}</span>
                      <span className="text-muted-foreground">
                        {FAILURE_REASON_COPY[item.reason]}
                      </span>
                    </li>
                  ))}
                />
              )}
            </div>
          )}
          {review?.cleanup.free_space && (
            <div className="mt-2 flex flex-col gap-1">
              <div className="flex items-center gap-2">
                <Checkbox
                  id="free-space-cleanup"
                  aria-label="Clear all free space on this disk"
                  aria-describedby={
                    cleanupSelected ? "free-space-cleanup-note" : undefined
                  }
                  checked={cleanupSelected}
                  onCheckedChange={(checked) =>
                    onCleanupSelectedChange(checked === true)
                  }
                />
                <label
                  htmlFor="free-space-cleanup"
                  className="font-mono text-xs text-foreground"
                >
                  Clear all free space on this disk
                </label>
              </div>
              {cleanupSelected && (
                <p
                  id="free-space-cleanup-note"
                  className="font-mono text-xs text-muted-foreground"
                >
                  Covers the whole drive; other files deleted earlier may become
                  unrecoverable.
                </p>
              )}
            </div>
          )}
          {review?.cleanup.restart_to_finish && (
            <p className="font-mono text-xs text-muted-foreground">
              Restart to finish freeing space.
            </p>
          )}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction
            onClick={() => {
              onConfirm();
              onOpenChange(false);
            }}
            disabled={confirmDisabled}
            className="bg-red-600 text-white hover:bg-red-700"
          >
            DELETE
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
