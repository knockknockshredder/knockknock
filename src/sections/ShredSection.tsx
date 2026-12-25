// src/sections/ShredSection.tsx
import { useState, useEffect, useRef, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ShredButton } from "@/components/shred/ShredButton";
import { UnfinishedDeletions } from "@/components/shred/UnfinishedDeletions";
import { DeletionMethodSelector } from "@/components/shred/DeletionMethodSelector";
import { WriteCheckSelector } from "@/components/shred/WriteCheckSelector";
import { ConfirmationDialog, type ConfirmationReviewState } from "@/components/shred/ConfirmationDialog";
import { useShred } from "@/contexts/ShredContext";
import { useBrowser } from "@/contexts/BrowserContext";
import { useSettings } from "@/contexts/SettingsContext";
import { isNextRunTarget } from "@/lib/shred-targets";
import { binName, binReasonCopy } from "@/lib/trash-copy";
import {
  cleanupStatusCopy,
  FAILURE_REASON_COPY,
  isStoppedPartway,
  RECOVERABLE_REASON_COPY,
} from "@/lib/outcome-copy";
import { isWindows } from "@/lib/utils";
import {
  DELETED_ITEMS_NOT_SAVED_COPY,
  SavedListSaveError,
} from "@/lib/vault-errors";
import { PinVerify } from "@/components/settings/PinVerify";
import type {
  BatchRootResult,
  BinSelection,
  BrowserRunningState,
  CleanupStatus,
  CleanupStepDto,
  DeletionMethod,
  DeletionReview,
  DetectedBrowser,
  ExecuteRootRequest,
  FailureReason,
  ProgressEvent,
  RecoverableReason,
  RootResultDto,
  ShredStatus,
  TrashReport,
  WriteCheck,
} from "@/types";

function statusToString(status: ShredStatus): string {
  // Sent before the file is removed, and the removal can still fail.
  return status.type === "Complete" ? "Contents processed" : status.type;
}

function hasOverwritePass(currentPass: number, totalPasses: number): boolean {
  return (
    Number.isInteger(currentPass) &&
    Number.isInteger(totalPasses) &&
    currentPass > 0 &&
    totalPasses > 0 &&
    currentPass <= totalPasses
  );
}

/**
 * Pass-local progress percent (M5): completed passes plus the fraction of
 * the current pass, divided by the total pass count. Guarded so
 * `total_passes < 1` yields 0 and the result is clamped to 0..=100; a
 * zero-length file (file_size 0) contributes no fraction.
 */
export function computeProgressPercent(
  currentPass: number,
  totalPasses: number,
  bytesInPass: number,
  fileSize: number
): number {
  if (totalPasses < 1) return 0;
  const completedPasses = Math.max(0, currentPass - 1);
  const passFraction = fileSize > 0 ? Math.min(1, bytesInPass / fileSize) : 0;
  const percent = ((completedPasses + passFraction) / totalPasses) * 100;
  return Math.min(100, Math.max(0, percent));
}

/**
 * A root whose final write check did not pass is not a clean success — the
 * frontend renders a warning instead of a plain "Success" (M3).
 */
function isWriteCheckFailure(root: RootResultDto): boolean {
  return root.write_check === "failed";
}

function selectedBrowserProfiles(browsers: DetectedBrowser[]) {
  return browsers.flatMap((browser) =>
    browser.profiles
      .filter((profile) => profile.selected)
      .map((profile) => ({
        browser_name: browser.name,
        browser_id: browser.id,
        profile_path: profile.path,
        data_types: ["cache", "cookies", "history", "passwords"] as const,
      }))
  );
}

type RootClass =
  | "failed"
  | "stoppedPartway"
  | "notStarted"
  | "removed"
  | "unconfirmed";

/** What a result counts as, for files and bin items alike. */
function classifyRoot(root: RootResultDto): RootClass {
  if (root.status === "failed") return "failed";
  if (isStoppedPartway(root)) return "stoppedPartway";
  if (root.status === "not_started") return "notStarted";
  return root.root_removed ? "removed" : "unconfirmed";
}

/** What one confirmation shows and deletes; nothing added later joins it. */
interface ReviewSnapshot {
  roots: ExecuteRootRequest[];
  profiles: ReturnType<typeof selectedBrowserProfiles>;
  method: DeletionMethod;
  writeCheck: WriteCheck;
  /** Undefined when the bin was not ticked. */
  bin?: { selection: BinSelection[]; skipped: string[] };
}

function binItemCount(selection: BinSelection[]): number {
  return selection.reduce((total, bin) => total + bin.items.length, 0);
}

/** What the confirmation and the result say the bin holds right now. */
async function listBin(): Promise<NonNullable<ReviewSnapshot["bin"]>> {
  const { bins } = await invoke<TrashReport>("get_trash_report");
  return {
    selection: bins
      .filter((bin) => bin.items.length > 0)
      .map(({ drive, items }) => ({ drive, items })),
    skipped: bins.flatMap((bin) =>
      bin.error ? [`${bin.drive} skipped: ${binReasonCopy(bin.error)}`] : []
    ),
  };
}

function profileKey(profile: { browser_id: string; profile_path: string }): string {
  return `${profile.browser_id}\0${profile.profile_path}`;
}

function cleanupStepLine(step: CleanupStepDto, onWindows: boolean): string {
  const status = cleanupStatusCopy(step.status, onWindows);
  return step.volume ? `${step.volume} ${status}` : status;
}

function cleanupLogLevel(
  status: CleanupStatus
): "success" | "warning" | "error" {
  if (status === "done") return "success";
  if (status === "failed") return "error";
  return "warning";
}

// Shared by every instance: opening Settings unmounts the section while its run
// goes on, and Stop then comes from the next instance.
const stopRequestedRef = { current: false };

export function ShredSection() {
  const {
    files,
    deletionMethod,
    writeCheck,
    isShredding,
    setIsShredding,
    addLogEntry,
    clearLog,
    progress,
    setProgress,
    vaultPin,
    setVaultPin,
    flushVault,
    buildExecuteRootsRequest,
    applyRootResults,
    markFilesRunning,
    resetRunningFiles,
    includeBin,
    setIncludeBin,
  } = useShred();

  const { getSelectedCount, browsers } = useBrowser();
  const { logObfuscation, autoClearLog, flushSettings } = useSettings();

  // Where focus lands when a control under it disappears for good.
  const headingRef = useRef<HTMLHeadingElement>(null);
  const focusHeading = useCallback(() => headingRef.current?.focus(), []);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [reviewState, setReviewState] = useState<ConfirmationReviewState>({
    status: "failed",
  });
  const [unknownSelectedBrowsers, setUnknownSelectedBrowsers] = useState<string[]>([]);
  const [freeSpaceCleanup, setFreeSpaceCleanup] = useState(false);
  const [cleanupLines, setCleanupLines] = useState<string[]>([]);
  const [snapshot, setSnapshot] = useState<ReviewSnapshot | null>(null);
  const reviewTokenRef = useRef(0);
  const unlistenRef = useRef<(() => void) | null>(null);
  const isExecutingRef = useRef(false); // guards against StrictMode double-fire
  const completedCountRef = useRef(0);

  // PIN verification gates
  const [pinNeeded, setPinNeeded] = useState(false);
  const [shredPinOpen, setShredPinOpen] = useState(false);
  const [cancelPinOpen, setCancelPinOpen] = useState(false);

  // Check if PIN is enabled on mount
  useEffect(() => {
    invoke<boolean>("is_pin_enabled")
      .then(setPinNeeded)
      .catch(() => setPinNeeded(true));  // fail closed — assume PIN required
  }, []);

  const pendingFiles = files.filter(isNextRunTarget);
  const pendingFileCount = pendingFiles.filter(
    (f) => f.kind !== "directory"
  ).length;
  const pendingFolderCount = pendingFiles.filter(
    (f) => f.kind === "directory"
  ).length;
  const selectedProfileCount = getSelectedCount();

  /**
   * Review the pending deletion and the fresh browser running states before
   * opening the destructive confirmation. The dialog never opens for an
   * unchecked or stale result; a failed review blocks confirmation.
   */
  const openConfirmationDialog = useCallback(async () => {
    const token = reviewTokenRef.current + 1;
    reviewTokenRef.current = token;
    setDialogOpen(false);
    setFreeSpaceCleanup(false);

    const { roots } = buildExecuteRootsRequest();
    const targets = roots.map((root) => root.path);
    const profiles = selectedBrowserProfiles(browsers);
    const reviewed: ReviewSnapshot = {
      roots,
      profiles,
      method: deletionMethod,
      writeCheck,
    };
    const profilePathsByBrowser = new Map<string, string[]>();
    const browserNames = new Map<string, string>();
    for (const profile of profiles) {
      browserNames.set(profile.browser_id, profile.browser_name);
      const paths = profilePathsByBrowser.get(profile.browser_id) ?? [];
      paths.push(profile.profile_path);
      profilePathsByBrowser.set(profile.browser_id, paths);
    }
    const reviewBrowsers = Array.from(
      profilePathsByBrowser,
      ([browser_id, profile_paths]) => ({ browser_id, profile_paths })
    );
    const runningRequests = reviewBrowsers.map(
      ({ browser_id, profile_paths }) => ({
        browserId: browser_id,
        profilePaths: profile_paths,
      })
    );

    let nextReviewState: ConfirmationReviewState;
    let nextUnknownBrowsers: string[] = [];
    try {
      await flushSettings();
      if (token !== reviewTokenRef.current) return;
      if (includeBin) reviewed.bin = await listBin();
      if (token !== reviewTokenRef.current) return;
      const reviewPromise = invoke<DeletionReview>("review_deletion", {
        request: {
          targets,
          browsers: reviewBrowsers,
          ...(reviewed.bin && { bins: reviewed.bin.selection }),
        },
      });
      const statesPromise: Promise<BrowserRunningState[] | null> =
        runningRequests.length === 0
          ? Promise.resolve([])
          : invoke<BrowserRunningState[]>("check_browser_running_states", {
              requests: runningRequests,
            }).catch(() => null);
      const [review, states] = await Promise.all([
        reviewPromise,
        statesPromise,
      ]);
      if (token !== reviewTokenRef.current) return;

      nextReviewState = { status: "ready", review };
      if (runningRequests.length > 0) {
        if (states === null) {
          nextUnknownBrowsers = Array.from(browserNames.values());
        } else {
          const stateById = new Map(
            states.map((state) => [state.browserId, state.state])
          );
          nextUnknownBrowsers = Array.from(
            browserNames,
            ([browserId, name]) => {
              const state = stateById.get(browserId);
              return state === "closed" || state === "running" ? null : name;
            }
          ).filter((name): name is string => name !== null);
        }
      }
    } catch {
      if (token !== reviewTokenRef.current) return;
      nextReviewState = { status: "failed" };
    }

    setSnapshot(reviewed);
    setReviewState(nextReviewState);
    setUnknownSelectedBrowsers(nextUnknownBrowsers);
    setDialogOpen(true);
  }, [
    browsers,
    buildExecuteRootsRequest,
    deletionMethod,
    flushSettings,
    includeBin,
    writeCheck,
  ]);

  // A PIN prompt stays open while the list changes, so what runs after it
  // must be the function of the latest render, not of the click.
  const openDialogRef = useRef(openConfirmationDialog);
  openDialogRef.current = openConfirmationDialog;
  const browsersRef = useRef(browsers);
  browsersRef.current = browsers;

  // Handle tray menu "Quick Shred" — triggers the same PIN→confirmation
  // flow as clicking the Shred button, using the existing executeShred
  // pipeline so there is no second code path for the destructive work.
  useEffect(() => {
    const unlistenPromise = listen("quick-shred-request", () => {
      // Nothing to shred — notify instead of opening an empty dialog.
      // The window was already shown and focused by the tray action.
      if (
        pendingFiles.length === 0 &&
        selectedProfileCount === 0 &&
        !includeBin
      ) {
        invoke("send_notification", {
          title: "KnockKnock",
          body: "No targets selected",
        }).catch(() => {});
        return;
      }

      if (pinNeeded) {
        setShredPinOpen(true);
      } else {
        openDialogRef.current();
      }
    });
    return () => {
      unlistenPromise.then((fn) => fn());
    };
  }, [pinNeeded, pendingFiles.length, selectedProfileCount, includeBin]);

  // Cleanup progress listener on unmount
  useEffect(() => {
    return () => {
      if (unlistenRef.current) {
        unlistenRef.current();
      }
    };
  }, []);

  const handleShredClick = () => {
    if (pinNeeded) {
      setShredPinOpen(true);
    } else {
      openConfirmationDialog();
    }
  };

  const handleConfirm = () => {
    // The DELETE action confirms the deletion reviewed in the dialog. The
    // fresh running-state check below still blocks an unknown browser state.
    if (!snapshot || reviewState.status !== "ready") return;
    const { protect_system_files, cleanup } = reviewState.review;
    void executeShred(
      snapshot,
      protect_system_files,
      freeSpaceCleanup && cleanup.free_space
    );
  };

  const executeShred = async (
    reviewed: ReviewSnapshot,
    protectSystemFiles: boolean,
    cleanupRequested: boolean
  ) => {
    // A run started before a remount shows only in isShredding. A second one
    // would clear its Stop.
    if (isExecutingRef.current || isShredding) return;
    if (
      reviewed.roots.length === 0 &&
      reviewed.profiles.length === 0 &&
      !reviewed.bin
    ) {
      return;
    }

    isExecutingRef.current = true;
    stopRequestedRef.current = false;
    try {
      await flushSettings();
    } catch {
      isExecutingRef.current = false;
      setReviewState({ status: "failed" });
      setDialogOpen(true);
      return;
    }
    setCleanupLines([]);

    let selectedProfiles = reviewed.profiles;

    // Running-state precondition: a running browser can be closed by the
    // backend, so it does not block cleanup. Only an unknown state is
    // fail-closed and blocks the whole operation before any mutation.
    if (selectedProfiles.length > 0) {
      const requests = Array.from(
        selectedProfiles.reduce((byBrowser, profile) => {
          const paths = byBrowser.get(profile.browser_id) ?? [];
          paths.push(profile.profile_path);
          byBrowser.set(profile.browser_id, paths);
          return byBrowser;
        }, new Map<string, string[]>())
      ).map(([browserId, profilePaths]) => ({ browserId, profilePaths }));

      let blockedBrowser: string | null = null;
      let checkFailed = false;
      try {
        const states = await invoke<BrowserRunningState[]>(
          "check_browser_running_states",
          { requests }
        );
        const stateById = new Map(states.map((state) => [state.browserId, state.state]));
        const blockedProfile = selectedProfiles.find((profile) => {
          const state = stateById.get(profile.browser_id);
          return state !== "closed" && state !== "running";
        });
        if (blockedProfile) {
          blockedBrowser = blockedProfile.browser_name;
        }
      } catch {
        checkFailed = true;
      }

      if (checkFailed) {
        addLogEntry(
          "error",
          "Could not confirm that the selected browser is closed. Browser data was not deleted."
        );
        isExecutingRef.current = false;
        return;
      }
      if (blockedBrowser !== null) {
        addLogEntry(
          "warning",
          "Could not confirm that the selected browser is closed. Browser data was not deleted."
        );
        isExecutingRef.current = false;
        return;
      }
    }

    // Create the shared cancellation session before any asynchronous
    // preparation. This lets Stop target the same session while vault
    // persistence is in flight.
    try {
      await invoke<void>("begin_shred_operation");
    } catch (err) {
      addLogEntry("error", `Refusing to shred: could not begin operation: ${String(err)}`);
      setIsShredding(false);
      isExecutingRef.current = false;
      return;
    }

    setIsShredding(true);
    // Persist the pending shred list one last time before the destructive
    // operation. The auto-save effect is suppressed while isShredding is
    // true, so this explicit flush is the final checkpoint. If the flush
    // fails we MUST abort — proceeding would shred the files without a
    // recoverable session backup.
    if (vaultPin) {
      try {
        await flushVault();
      } catch (err) {
        addLogEntry("error", `Refusing to shred: vault save failed: ${String(err)}`);
        setIsShredding(false);
        isExecutingRef.current = false;
        return;
      }
    }

    const outcome = {
      removed: 0,
      failed: 0,
      notStarted: 0,
      stoppedPartway: 0,
      unconfirmed: 0,
      browserProfilesCompleted: 0,
      browserProfilesFailed: 0,
      browserProfilesCancelled: 0,
      hasWriteCheckFailure: false,
      savedListFailed: false,
      binSkipped: false,
      stopped: false,
    };

    const shouldStartNextPhase = async () => {
      const backendCancelled = await invoke<boolean>("is_shred_operation_cancelled");
      return !backendCancelled && !stopRequestedRef.current;
    };

    const recordRootOutcome = (report: BatchRootResult) => {
      for (const root of report.roots) outcome[classifyRoot(root)] += 1;
      outcome.hasWriteCheckFailure ||= report.roots.some(isWriteCheckFailure);
    };

    const recordBrowserProfileOutcome = (report: BatchRootResult) => {
      if (report.roots.some((root) => root.status === "not_started")) {
        outcome.browserProfilesCancelled += 1;
      } else if (report.roots.some((root) => root.status === "failed")) {
        outcome.browserProfilesFailed += 1;
      } else {
        outcome.browserProfilesCompleted += 1;
      }
      outcome.hasWriteCheckFailure ||= report.roots.some(isWriteCheckFailure);
    };

    let unlisten: (() => void) | null = null;
    const runIds: string[] = [];
    let binSummary = "";

    // Bin items have no rows of their own, so the log names every failure.
    const recordBinOutcome = (report: BatchRootResult) => {
      const count = {
        overwritten: 0,
        recoverable: 0,
        failed: 0,
        notStarted: 0,
        stopped: 0,
        links: 0,
      };
      const reasons = new Map<RecoverableReason, number>();
      for (const root of report.roots) {
        const outcomeClass = classifyRoot(root);
        if (outcomeClass === "stoppedPartway") count.stopped += 1;
        else if (outcomeClass === "notStarted") count.notStarted += 1;
        // An item still in the bin is a failure, whatever its status says.
        else if (outcomeClass !== "removed") count.failed += 1;
        // A link holds no data, so none of it was overwritten.
        else if (root.kind === "bin_link") count.links += 1;
        else if (root.status === "may_be_recoverable") count.recoverable += 1;
        else count.overwritten += 1;
        for (const failure of root.failures) {
          addLogEntry(
            "error",
            `${binName()}: ${failure.path}: ${FAILURE_REASON_COPY[failure.reason]}`
          );
        }
        // The counts include each item's record and the files in a folder, so
        // items are counted instead, as in the summary.
        for (const { reason } of root.recoverable_reasons) {
          reasons.set(reason, (reasons.get(reason) ?? 0) + 1);
        }
      }
      for (const [reason, items] of reasons) {
        addLogEntry(
          "warning",
          `${binName()}: ${RECOVERABLE_REASON_COPY[reason]} (${items} item${items === 1 ? "" : "s"})`,
          { retain: true }
        );
      }
      outcome.failed += count.failed;
      outcome.notStarted += count.notStarted;
      outcome.stoppedPartway += count.stopped;
      outcome.hasWriteCheckFailure ||= report.roots.some(isWriteCheckFailure);
      binSummary = `${binName()}: ${count.overwritten} overwritten, ${count.recoverable} deleted but may be recoverable, ${count.failed} failed, ${count.notStarted} not started`;
      if (count.stopped > 0) binSummary += `, ${count.stopped} stopped`;
      if (count.links > 0) {
        binSummary += `, ${count.links} link${count.links === 1 ? "" : "s"} removed`;
      }
    };

    try {
      // Reset completed count before listening.
      completedCountRef.current = 0;

      // Listen for progress events.
      unlisten = await listen<ProgressEvent>("shred-progress", (event) => {
        const {
          file_path,
          status,
          current_pass,
          total_passes,
          bytes_written,
          file_size,
        } = event.payload;
        const statusStr = statusToString(status);
        // Pass numbers are only meaningful while an overwrite pass is in
        // progress; completion events can carry valid-looking pass values
        // (e.g. Automatic 1/1, Legacy 3/3) and must not render a suffix.
        const passSuffix =
          status.type === "Shredding" &&
          hasOverwritePass(current_pass, total_passes)
            ? ` (pass ${current_pass}/${total_passes})`
            : "";
        const message =
          status.type === "Error"
            ? `[${file_path}] error: ${status.message}`
            : status.type === "Warning"
              ? `[${file_path}] warning: ${status.message}`
              : `[${file_path}] ${statusStr}${passSuffix}`;
        const level =
          status.type === "Error"
            ? "error"
            : status.type === "Warning"
              ? "warning"
              : "info";
        addLogEntry(level, message);

        if (status.type === "Complete") {
          completedCountRef.current += 1;
        }

        // Pass-local progress percent (M5): completed passes plus the fraction
        // of the current pass over the total pass count, guarded and clamped.
        setProgress({
          current: completedCountRef.current,
          total:
            reviewed.roots.length + binItemCount(reviewed.bin?.selection ?? []),
          percent: computeProgressPercent(
            current_pass,
            total_passes,
            bytes_written,
            file_size
          ),
          currentFile: file_path,
        });
      });

      unlistenRef.current = unlisten;

      // Last, after every wait: whatever was removed or deselected since the
      // review is left alone.
      const listed = new Set(
        buildExecuteRootsRequest().roots.map((root) => root.target_id)
      );
      const request = {
        roots: reviewed.roots.filter((root) => listed.has(root.target_id)),
      };
      const selected = new Set(
        selectedBrowserProfiles(browsersRef.current).map(profileKey)
      );
      selectedProfiles = selectedProfiles.filter((profile) =>
        selected.has(profileKey(profile))
      );
      const folders = request.roots.filter(
        (root) => root.kind === "directory"
      ).length;
      // What was confirmed: the box can untick itself while the dialog is open.
      const bin = reviewed.bin;
      // A run of the bin alone has its own line.
      if (request.roots.length > 0 || selectedProfiles.length > 0 || !bin) {
        addLogEntry(
          "command",
          `Processing ${request.roots.length - folders} file(s), ${folders} folder(s), and ${selectedProfiles.length} browser profile(s)...`
        );
      }
      let canStartNextPhase = !stopRequestedRef.current;

      if (request.roots.length > 0 && canStartNextPhase) {
        markFilesRunning(request.roots.map((root) => root.target_id));
        const report: BatchRootResult = await invoke<BatchRootResult>("execute_roots", {
          request,
          method: reviewed.method,
          writeCheck: reviewed.writeCheck,
          logObfuscation,
          protectSystemFiles,
        });
        if (report.run_id) runIds.push(report.run_id);

        recordRootOutcome(report);
        // Apply typed per-root results: destroyed roots with root_removed are
        // removed from the list, everything else is retained with error details.
        try {
          await applyRootResults(report.roots);
        } catch (err) {
          if (!(err instanceof SavedListSaveError)) throw err;
          // The items are deleted either way, so the run goes on.
          outcome.savedListFailed = true;
          addLogEntry("warning", DELETED_ITEMS_NOT_SAVED_COPY, {
            retain: true,
          });
        }

        // The backend token is authoritative between destructive phases. Check
        // after persistence has applied the root results, immediately before
        // browser cleanup can begin, even when Stop is already known locally.
        canStartNextPhase = await shouldStartNextPhase();
      }

      if (bin) {
        for (const line of bin.skipped) {
          outcome.binSkipped = true;
          addLogEntry("warning", `${binName()}: ${line}`, { retain: true });
        }
      }

      const binItems = binItemCount(bin?.selection ?? []);
      if (bin && binItems > 0 && !canStartNextPhase) {
        outcome.notStarted += binItems;
        binSummary = `${binName()}: ${binItems} not started`;
      } else if (bin && binItems > 0) {
        addLogEntry(
          "command",
          `Processing ${binItems} item(s) in the ${binName()}...`
        );
        try {
          const report = await invoke<BatchRootResult>("shred_trash", {
            bins: bin.selection,
            method: reviewed.method,
            writeCheck: reviewed.writeCheck,
            logObfuscation,
            protectSystemFiles,
          });
          if (report.run_id) runIds.push(report.run_id);
          recordBinOutcome(report);
        } catch (err) {
          // How far it got is unknown, so none counts as untouched.
          outcome.failed += binItems;
          binSummary = `${binName()}: ${binItems} failed`;
          addLogEntry("error", `Failed to delete the ${binName()}: ${String(err)}`);
        }
        canStartNextPhase = await shouldStartNextPhase();
      }

      for (const profile of selectedProfiles) {
        if (!canStartNextPhase) break;

        try {
          addLogEntry(
            "info",
            `Deleting selected local data from ${profile.browser_name} profile: ${profile.profile_path}`
          );
          const browserReport: BatchRootResult = await invoke<BatchRootResult>(
            "shred_browser_data",
            {
              request: {
                browser_id: profile.browser_id,
                browser_name: profile.browser_name,
                profile_path: profile.profile_path,
                data_types: profile.data_types,
                method: reviewed.method,
                write_check: reviewed.writeCheck,
              },
              protectSystemFiles,
            }
          );
          if (browserReport.run_id) runIds.push(browserReport.run_id);
          recordBrowserProfileOutcome(browserReport);
          // Browser results have no rows of their own, so the log says why
          // data was left.
          const reasons = new Map<FailureReason, number>();
          for (const root of browserReport.roots) {
            for (const failure of root.failures ?? []) {
              reasons.set(failure.reason, (reasons.get(failure.reason) ?? 0) + 1);
            }
          }
          for (const [reason, count] of reasons) {
            addLogEntry(
              "error",
              `${profile.browser_name}: ${FAILURE_REASON_COPY[reason]} (${count})`
            );
          }
        } catch (err) {
          outcome.browserProfilesFailed += 1;
          addLogEntry(
            "error",
            `Failed to clean ${profile.browser_name} profile: ${err}`
          );
        }

        // Always query the shared backend session after a browser phase before
        // considering another profile, including after a local Stop request.
        canStartNextPhase = await shouldStartNextPhase();
      }

      if (!canStartNextPhase || stopRequestedRef.current) {
        outcome.stopped = true;
      }

      const unconfirmedSummary =
        outcome.unconfirmed > 0
          ? `, ${outcome.unconfirmed} removal not confirmed`
          : "";
      const stoppedSummary =
        outcome.stoppedPartway > 0
          ? `, ${outcome.stoppedPartway} stopped`
          : "";
      const rootSummary = `${outcome.removed} removed, ${outcome.failed} failed, ${outcome.notStarted} not started${stoppedSummary}${unconfirmedSummary}`;
      const browserSummary =
        selectedProfiles.length > 0
          ? `; ${outcome.browserProfilesCompleted} browser profiles completed, ${outcome.browserProfilesFailed} failed, ${outcome.browserProfilesCancelled} cancelled`
          : "";
      const writeCheckSummary = outcome.hasWriteCheckFailure
        ? "; requested write check did not pass"
        : "";
      // A run of the bin alone has no files to count.
      const targetSummary = [
        (reviewed.roots.length > 0 || !binSummary) && rootSummary,
        binSummary,
      ]
        .filter(Boolean)
        .join("; ");
      const summary = `${targetSummary}${browserSummary}${writeCheckSummary}`;
      const hasFailures =
        outcome.failed > 0 ||
        outcome.unconfirmed > 0 ||
        outcome.browserProfilesFailed > 0;
      const wasStopped =
        outcome.stopped ||
        outcome.notStarted > 0 ||
        outcome.stoppedPartway > 0 ||
        outcome.browserProfilesCancelled > 0;
      const hasWarnings =
        outcome.hasWriteCheckFailure ||
        outcome.savedListFailed ||
        outcome.binSkipped;
      const cleanSuccess = !hasFailures && !wasStopped && !hasWarnings;

      if (wasStopped) {
        addLogEntry("warning", `Stopped: ${summary}`);
        invoke("send_notification", {
          title: "Deletion Stopped",
          body: summary,
        }).catch(() => {});
      } else if (hasFailures) {
        addLogEntry("error", `Completed with issues: ${summary}`);
        invoke("send_notification", {
          title: "Deletion Completed with Issues",
          body: summary,
        }).catch(() => {});
      } else if (hasWarnings) {
        addLogEntry("warning", `Completed with warnings: ${summary}`);
        invoke("send_notification", {
          title: "Deletion Completed with Warnings",
          body: summary,
        }).catch(() => {});
      } else {
        addLogEntry("success", `Complete: ${summary}`);
        invoke("send_notification", {
          title: "Deletion Complete",
          body: summary,
        }).catch(() => {});
      }

      if (autoClearLog && cleanSuccess) {
        clearLog({ keepRetained: true });
      }
    } catch (err) {
      addLogEntry(
        "error",
        `Deletion terminated unexpectedly. Technical detail: ${String(err)}`
      );
      invoke("send_notification", {
        title: "Deletion Failed",
        body: `Operation terminated unexpectedly: ${String(err).slice(0, 200)}`,
      }).catch(() => {});
    } finally {
      unlisten?.();
      unlistenRef.current = null;
      if (cleanupRequested) {
        const windows = isWindows();
        const show = (level: "success" | "warning" | "error", line: string) => {
          setCleanupLines((lines) => [...lines, line]);
          addLogEntry(level, line);
        };
        if (stopRequestedRef.current) {
          show("warning", "Free-space cleanup skipped");
        } else {
          try {
            const steps =
              runIds.length === 0
                ? []
                : ((await invoke<CleanupStepDto[]>("run_cleanup", {
                    request: { run_ids: runIds },
                  })) ?? []);
            if (steps.length === 0) {
              show("warning", "Free-space cleanup: nothing to do");
            }
            for (const step of steps) {
              show(cleanupLogLevel(step.status), cleanupStepLine(step, windows));
            }
          } catch (err) {
            setCleanupLines([cleanupStatusCopy("failed", windows)]);
            addLogEntry(
              "error",
              `${cleanupStatusCopy("failed", windows)}: ${String(err)}`
            );
          }
        }
      }
      resetRunningFiles();
      // Every run of the bin is ticked anew.
      if (reviewed.bin) setIncludeBin(false);
      setProgress(null);
      setIsShredding(false);
      isExecutingRef.current = false;
    }
  };

  const requestStop = async () => {
    stopRequestedRef.current = true;
    try {
      await invoke<void>("cancel_shred");
      addLogEntry("warning", "Stop requested. Already processed targets will not be restored.");
    } catch (err) {
      addLogEntry("error", `Stop request failed: ${err}`);
    }
  };

  const handleCancel = async () => {
    if (pinNeeded) {
      setCancelPinOpen(true);
      return; // Shredding continues if PIN not entered
    }
    await requestStop();
  };

  return (
    <div className="flex flex-col gap-4">
      <h1
        ref={headingRef}
        tabIndex={-1}
        className="font-mono text-xl font-semibold tracking-tight"
      >
  Local Data Deletion
</h1>
      <div className="flex flex-col gap-4 w-full max-w-lg mx-auto">
        <DeletionMethodSelector />
        <WriteCheckSelector />
        <ShredButton
          fileCount={pendingFileCount}
          folderCount={pendingFolderCount}
          profileCount={selectedProfileCount}
          bin={includeBin ? binName() : undefined}
          isShredding={isShredding}
          onClick={handleShredClick}
          onCancel={handleCancel}
          progress={progress}
        />
        <UnfinishedDeletions
          disabled={isShredding}
          onEmptied={focusHeading}
        />
        {cleanupLines.length > 0 && (
          <div
            role="status"
            aria-label="Free-space cleanup"
            className="border border-border bg-surface px-3 py-2 font-mono text-xs text-muted-foreground"
          >
            {cleanupLines.map((line, index) => (
              <p key={`${line}-${index}`}>{line}</p>
            ))}
          </div>
        )}
      </div>
      <ConfirmationDialog
        open={dialogOpen}
        onOpenChange={setDialogOpen}
        fileCount={
          snapshot?.roots.filter((root) => root.kind !== "directory").length ?? 0
        }
        folderCount={
          snapshot?.roots.filter((root) => root.kind === "directory").length ?? 0
        }
        profileCount={snapshot?.profiles.length ?? 0}
        bin={
          snapshot?.bin && {
            name: binName(),
            count: binItemCount(snapshot.bin.selection),
            skipped: snapshot.bin.skipped,
          }
        }
        reviewState={reviewState}
        unknownSelectedBrowsers={unknownSelectedBrowsers}
        cleanupSelected={freeSpaceCleanup}
        onCleanupSelectedChange={setFreeSpaceCleanup}
        onConfirm={handleConfirm}
      />
      <PinVerify
        open={shredPinOpen}
        onOpenChange={setShredPinOpen}
        onVerified={(pin) => {
          setVaultPin(pin);
          setShredPinOpen(false);
          openDialogRef.current();
        }}
        purpose="shred"
      />
      <PinVerify
        open={cancelPinOpen}
        onOpenChange={setCancelPinOpen}
        onVerified={(pin) => {
          setVaultPin(pin);
          setCancelPinOpen(false);
          void requestStop();
        }}
        purpose="cancel"
      />
    </div>
  );
}
