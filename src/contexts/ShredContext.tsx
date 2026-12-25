// src/contexts/ShredContext.tsx
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { isNextRunTarget } from "@/lib/shred-targets";
import {
  isVaultSaveError,
  REMOVED_ITEMS_NOT_SAVED_COPY,
  PIN_CHANGED_LIST_NOT_SAVED_COPY,
  SAVED_LIST_ERASE_FAILED_COPY,
  SavedListSaveError,
  VAULT_SAVE_ERROR_PREFIX,
} from "@/lib/vault-errors";
import type {
  DeletionMethod,
  EraseWarning,
  PinWarning,
  ExecuteRootsRequest,
  FileMetadata,
  LogEntry,
  ProgressState,
  RootResultDto,
  ShredFile,
  TargetMetadataDto,
  TargetKind,
  VaultSchemaSource,
  VaultTarget,
  WriteCheck,
} from "@/types";

export type VaultState = "locked" | "loading" | "clean" | "dirty" | "saving" | "error";

export interface PinChangeOutcome {
  durability_warning: PinWarning | null;
  erase_warning: EraseWarning | null;
}

interface VaultLoadDto {
  source_schema: VaultSchemaSource;
  migration_required: boolean;
  targets: VaultTarget[];
}

interface VaultSnapshot {
  readonly revision: number;
  readonly pinEpoch: number;
  readonly pin: string;
  readonly targets: readonly VaultTarget[];
  /** A failed save of this snapshot must say that removals may return. */
  readonly reportFailure?: boolean;
}

interface WriterError {
  readonly revision: number;
  readonly pinEpoch: number;
  readonly error: Error;
}

interface ShredState {
  files: ShredFile[];
  deletionMethod: DeletionMethod;
  writeCheck: WriteCheck;
  isShredding: boolean;
  logEntries: LogEntry[];
  progress: ProgressState | null;
  /** Whether the next run also deletes the bin. Never saved. */
  includeBin: boolean;
  setIncludeBin: (include: boolean) => void;
  vaultLoaded: boolean;
  vaultPin: string | null;
  vaultState: VaultState;
  addFiles: (files: FileMetadata[]) => void;
  removeFile: (id: string) => void;
  clearFiles: () => void;
  setDeletionMethod: (method: DeletionMethod) => void;
  setWriteCheck: (writeCheck: WriteCheck) => void;
  setIsShredding: (v: boolean) => void;
  addLogEntry: (
    level: LogEntry["level"],
    message: string,
    options?: { retain: boolean }
  ) => void;
  clearLog: (options?: { keepRetained: boolean }) => void;
  setProgress: (progress: ProgressState | null) => void;
  updateFileStatus: (id: string, status: ShredFile["status"], error?: string) => void;
  setVaultPin: (pin: string | null) => void;
  changeVaultPin: (oldPin: string, newPin: string) => Promise<PinChangeOutcome>;
  loadVault: (pin: string) => Promise<void>;
  flushVault: () => Promise<void>;
  buildExecuteRootsRequest: () => ExecuteRootsRequest;
  applyRootResults: (results: RootResultDto[]) => Promise<void>;
  markFilesRunning: (ids: string[]) => void;
  resetRunningFiles: () => void;
}

const ShredContext = createContext<ShredState | null>(null);

function toError(reason: unknown): Error {
  return reason instanceof Error ? reason : new Error(String(reason));
}

/**
 * Finished roots stay visible until the user clears them, but leave the saved
 * target list as before (failed and not started targets stay in it).
 */
function leavesSavedList(file: ShredFile): boolean {
  const result = file.root_result;
  return (
    result !== undefined &&
    result.root_removed &&
    (result.status === "overwritten" || result.status === "may_be_recoverable")
  );
}

function fileStatusForResult(result: RootResultDto): ShredFile["status"] {
  return result.status === "overwritten" ||
    result.status === "may_be_recoverable"
    ? "done"
    : "error";
}

function hasVaultSaveError(file: ShredFile): boolean {
  return isVaultSaveError(file.error);
}

function readQueuedSnapshot(ref: { current: VaultSnapshot | null }): VaultSnapshot | null {
  return ref.current;
}

export function ShredProvider({ children }: { children: ReactNode }) {
  const [files, setFiles] = useState<ShredFile[]>([]);
  // Deletion policy (v2). Not persisted — matches the pre-v2 behavior where
  // overwrite settings were session-local.
  const [deletionMethod, setDeletionMethod] = useState<DeletionMethod>("automatic");
  const [writeCheck, setWriteCheck] = useState<WriteCheck>("spot");
  const [isShredding, setIsShredding] = useState(false);
  const [logEntries, setLogEntries] = useState<LogEntry[]>([]);
  const [progress, setProgress] = useState<ProgressState | null>(null);
  const [includeBin, setIncludeBin] = useState(false);
  const [vaultLoaded, setVaultLoaded] = useState(false);
  const [vaultPin, setVaultPinState] = useState<string | null>(null);
  const [vaultState, setVaultState] = useState<VaultState>("locked");

  const filesRef = useRef<ShredFile[]>([]);
  const targetKindsRef = useRef<Map<string, TargetKind>>(new Map());
  const suppressFileEffectRef = useRef(false);
  const vaultLoadedRef = useRef(false);
  const vaultPinRef = useRef<string | null>(null);
  const writerLockedRef = useRef(true);
  const loadingRef = useRef(false);
  const revisionRef = useRef(0);
  const persistedRevisionRef = useRef(0);
  // The user took something out of the saved list and it is not queued yet.
  const removalRef = useRef(false);
  const pinEpochRef = useRef(0);
  const queuedSnapshotRef = useRef<VaultSnapshot | null>(null);
  const writerPromiseRef = useRef<Promise<void> | null>(null);
  const writerErrorRef = useRef<WriterError | null>(null);
  const pinChangePromiseRef = useRef<Promise<PinChangeOutcome> | null>(null);

  const addFiles = useCallback((newEntries: FileMetadata[]) => {
    setFiles((previous) => {
      const next = [...previous];
      const indexByPath = new Map(
        next.map((file, index) => [file.path, index])
      );
      for (const entry of newEntries) {
        const newFile: ShredFile = {
          id: crypto.randomUUID(),
          path: entry.path,
          name: entry.name,
          size: entry.size,
          status: "pending",
          kind: entry.kind,
          is_shortcut: entry.is_shortcut,
          shortcut_target: entry.shortcut_target,
        };
        const existingIndex = indexByPath.get(entry.path);
        if (existingIndex !== undefined) {
          // A finished row is replaced by the new entry (with a new id and
          // kind); every other duplicate is still skipped.
          if (next[existingIndex].root_result === undefined) continue;
          next[existingIndex] = newFile;
        } else {
          indexByPath.set(entry.path, next.length);
          next.push(newFile);
        }
        targetKindsRef.current.set(entry.path, entry.kind);
      }
      filesRef.current = next;
      return next;
    });
  }, []);

  const noteRemoval = useCallback((removed: ShredFile[]) => {
    if (
      !writerLockedRef.current &&
      removed.some((file) => !leavesSavedList(file))
    ) {
      removalRef.current = true;
    }
  }, []);

  const removeFile = useCallback((id: string) => {
    noteRemoval(filesRef.current.filter((file) => file.id === id));
    setFiles((previous) => {
      const removed = previous.find((file) => file.id === id);
      if (removed) targetKindsRef.current.delete(removed.path);
      const next = previous.filter((file) => file.id !== id);
      filesRef.current = next;
      return next;
    });
  }, [noteRemoval]);

  const clearFiles = useCallback(() => {
    noteRemoval(filesRef.current);
    targetKindsRef.current.clear();
    filesRef.current = [];
    setFiles([]);
  }, [noteRemoval]);

  const addLogEntry = useCallback(
    (level: LogEntry["level"], message: string, options?: { retain: boolean }) => {
      setLogEntries((previous) => [
        ...previous,
        {
          id: crypto.randomUUID(),
          timestamp: new Date(),
          level,
          message,
          retain: options?.retain,
        },
      ]);
    },
    []
  );

  const clearLog = useCallback((options?: { keepRetained: boolean }) => {
    setLogEntries((previous) =>
      options?.keepRetained ? previous.filter((entry) => entry.retain) : []
    );
  }, []);

  const reportEraseWarning = useCallback(
    (warning: EraseWarning | null | undefined) => {
      if (!warning) return;
      addLogEntry("warning", SAVED_LIST_ERASE_FAILED_COPY, { retain: true });
    },
    [addLogEntry]
  );

  const updateFileStatus = useCallback(
    (id: string, status: ShredFile["status"], error?: string) => {
      setFiles((previous) => {
        const next = previous.map((file) =>
          file.id === id ? { ...file, status, error } : file
        );
        filesRef.current = next;
        return next;
      });
    },
    []
  );

  const markFilesRunning = useCallback((ids: string[]) => {
    const runningIds = new Set(ids);
    const next = filesRef.current.map((file) =>
      runningIds.has(file.id)
        ? {
            ...file,
            status: "shredding" as const,
            error: undefined,
            root_result: undefined,
          }
        : file
    );
    filesRef.current = next;
    setFiles(next);
  }, []);

  const resetRunningFiles = useCallback(() => {
    if (!filesRef.current.some((file) => file.status === "shredding")) return;
    const next = filesRef.current.map((file) =>
      file.status === "shredding"
        ? {
            ...file,
            status: "pending" as const,
            error: undefined,
            root_result: undefined,
          }
        : file
    );
    filesRef.current = next;
    setFiles(next);
  }, []);

  const createSnapshot = useCallback(
    (pin: string, pinEpoch: number, revision: number, source = filesRef.current) => {
      const targets = Object.freeze(
        source
          .filter((file) => !leavesSavedList(file))
          .map((file) => ({
            path: file.path,
            kind: targetKindsRef.current.get(file.path) ?? file.kind,
          }))
      );
      return Object.freeze({ revision, pinEpoch, pin, targets });
    },
    []
  );

  const clearVaultSaveErrors = useCallback(() => {
    if (!filesRef.current.some(hasVaultSaveError)) return;
    const next = filesRef.current.map((file) =>
      hasVaultSaveError(file)
        ? {
            ...file,
            status: file.root_result
              ? fileStatusForResult(file.root_result)
              : file.status,
            error: undefined,
          }
        : file
    );
    filesRef.current = next;
    setFiles(next);
  }, []);

  const runWriter = useCallback(async () => {
    while (queuedSnapshotRef.current) {
      const snapshot = queuedSnapshotRef.current;
      queuedSnapshotRef.current = null;

      if (
        writerLockedRef.current ||
        snapshot.pinEpoch !== pinEpochRef.current ||
        snapshot.pin !== vaultPinRef.current
      ) {
        continue;
      }

      setVaultState("saving");
      try {
        reportEraseWarning(
          await invoke<EraseWarning | null>("save_vault", {
            targets: snapshot.targets.map(({ path, kind }) => ({ path, kind })),
            pin: snapshot.pin,
          })
        );
      } catch (reason) {
        const error = toError(reason);
        if (snapshot.pinEpoch !== pinEpochRef.current) {
          continue;
        }
        const queued = readQueuedSnapshot(queuedSnapshotRef);
        // One report for the failed save, whichever snapshot held the
        // removal; a later attempt at the same removal stays quiet.
        if (snapshot.reportFailure || queued?.reportFailure) {
          addLogEntry("warning", REMOVED_ITEMS_NOT_SAVED_COPY, {
            retain: true,
          });
        }
        const kept =
          queued && queued.revision >= snapshot.revision ? queued : snapshot;
        queuedSnapshotRef.current = { ...kept, reportFailure: false };
        writerErrorRef.current = {
          revision: snapshot.revision,
          pinEpoch: snapshot.pinEpoch,
          error,
        };
        setVaultState("error");
        return;
      }

      if (snapshot.pinEpoch !== pinEpochRef.current) continue;

      removalRef.current = false;
      clearVaultSaveErrors();

      persistedRevisionRef.current = Math.max(
        persistedRevisionRef.current,
        snapshot.revision
      );
      const writerError = writerErrorRef.current;
      if (
        writerError &&
        writerError.pinEpoch === snapshot.pinEpoch &&
        writerError.revision <= snapshot.revision
      ) {
        writerErrorRef.current = null;
      }

      if (queuedSnapshotRef.current) continue;
      setVaultState(
        persistedRevisionRef.current >= revisionRef.current ? "clean" : "dirty"
      );
    }
  }, [addLogEntry, clearVaultSaveErrors, reportEraseWarning]);

  const startWriter = useCallback(
    (forceRetry = false): Promise<void> => {
      if (writerPromiseRef.current) return writerPromiseRef.current;
      const queued = queuedSnapshotRef.current;
      if (!queued) return Promise.resolve();

      const writerError = writerErrorRef.current;
      if (
        !forceRetry &&
        writerError &&
        writerError.pinEpoch === queued.pinEpoch &&
        queued.revision <= writerError.revision
      ) {
        return Promise.resolve();
      }

      let tracked!: Promise<void>;
      tracked = runWriter().finally(() => {
        if (writerPromiseRef.current === tracked) {
          writerPromiseRef.current = null;
        }
      });
      writerPromiseRef.current = tracked;
      return tracked;
    },
    [runWriter]
  );

  const queueSnapshot = useCallback(
    (snapshot: VaultSnapshot, forceRetry = false) => {
      if (
        writerLockedRef.current ||
        snapshot.pinEpoch !== pinEpochRef.current ||
        snapshot.pin !== vaultPinRef.current
      ) {
        return;
      }

      const queued = queuedSnapshotRef.current;
      if (
        !queued ||
        queued.pinEpoch !== snapshot.pinEpoch ||
        queued.revision <= snapshot.revision
      ) {
        queuedSnapshotRef.current = queued?.reportFailure
          ? { ...snapshot, reportFailure: true }
          : snapshot;
      }

      if (!writerPromiseRef.current) {
        const writerError = writerErrorRef.current;
        if (
          forceRetry ||
          !writerError ||
          snapshot.revision > writerError.revision
        ) {
          void startWriter(forceRetry);
        }
      }
    },
    [startWriter]
  );

  const flushRevision = useCallback(
    async (pinEpoch: number, observedRevision: number) => {
      if (pinEpoch !== pinEpochRef.current) {
        throw new Error("Vault PIN epoch changed before flush completed");
      }
      if (
        writerLockedRef.current ||
        !vaultLoadedRef.current ||
        !vaultPinRef.current
      ) {
        throw new Error("Vault writer is locked");
      }
      if (
        persistedRevisionRef.current >= observedRevision &&
        !writerErrorRef.current
      ) {
        return;
      }

      const queued = queuedSnapshotRef.current;
      if (
        !queued ||
        queued.pinEpoch !== pinEpoch ||
        queued.revision < observedRevision
      ) {
        queueSnapshot(
          createSnapshot(
            vaultPinRef.current,
            pinEpoch,
            observedRevision,
            filesRef.current
          ),
          true
        );
      }

      await startWriter(true);
      if (pinEpoch !== pinEpochRef.current) {
        throw new Error("Vault PIN epoch changed during flush");
      }
      if (
        writerLockedRef.current ||
        !vaultLoadedRef.current ||
        !vaultPinRef.current
      ) {
        throw new Error("Vault writer became locked during flush");
      }
      if (persistedRevisionRef.current < observedRevision) {
        throw (
          writerErrorRef.current?.error ??
          new Error("Vault revision was not persisted")
        );
      }
    },
    [createSnapshot, queueSnapshot, startWriter]
  );

  const setVaultPin = useCallback(
    (pin: string | null) => {
      if (pinChangePromiseRef.current) return;
      if (pin === vaultPinRef.current && !loadingRef.current) return;

      pinEpochRef.current += 1;
      const pinEpoch = pinEpochRef.current;
      vaultPinRef.current = pin;
      setVaultPinState(pin);
      queuedSnapshotRef.current = null;
      writerErrorRef.current = null;

      if (pin === null) {
        writerLockedRef.current = true;
        vaultLoadedRef.current = false;
        setVaultLoaded(false);
        setVaultState("locked");
        return;
      }

      if (vaultLoadedRef.current && !loadingRef.current) {
        writerLockedRef.current = false;
        const revision = ++revisionRef.current;
        setVaultState("dirty");
        queueSnapshot(createSnapshot(pin, pinEpoch, revision), true);
      } else {
        writerLockedRef.current = true;
      }
    },
    [createSnapshot, queueSnapshot]
  );

  const changeVaultPin = useCallback(
    (oldPin: string, newPin: string): Promise<PinChangeOutcome> => {
      // Handing out the running change would report success for a PIN
      // that is being ignored.
      if (pinChangePromiseRef.current) {
        return Promise.reject(new Error("A PIN change is already running"));
      }

      let tracked!: Promise<PinChangeOutcome>;
      tracked = (async () => {
        if (
          oldPin !== vaultPinRef.current ||
          writerLockedRef.current ||
          !vaultLoadedRef.current
        ) {
          throw new Error("Vault PIN change requires an unlocked vault");
        }

        const oldEpoch = pinEpochRef.current;
        const observedRevision = ++revisionRef.current;
        queueSnapshot(
          createSnapshot(oldPin, oldEpoch, observedRevision),
          true
        );
        await flushRevision(oldEpoch, observedRevision);
        if (
          oldEpoch !== pinEpochRef.current ||
          oldPin !== vaultPinRef.current
        ) {
          throw new Error("Vault PIN changed before rekey could begin");
        }

        writerLockedRef.current = true;
        pinEpochRef.current += 1;
        const barrierEpoch = pinEpochRef.current;
        queuedSnapshotRef.current = null;
        writerErrorRef.current = null;
        setVaultState("saving");

        try {
          const outcome = await invoke<PinChangeOutcome>("change_pin", {
            oldPin,
            newPin,
          });
          reportEraseWarning(outcome.erase_warning);
          if (
            barrierEpoch !== pinEpochRef.current ||
            vaultPinRef.current !== oldPin
          ) {
            throw new Error("Vault PIN changed during rekey");
          }

          vaultPinRef.current = newPin;
          setVaultPinState(newPin);
          writerLockedRef.current = false;
          const postRevision = ++revisionRef.current;
          setVaultState("dirty");
          queueSnapshot(
            createSnapshot(newPin, barrierEpoch, postRevision),
            true
          );
          // The PIN has changed; a failed save must not say otherwise.
          try {
            await flushRevision(barrierEpoch, postRevision);
            setVaultState("clean");
          } catch {
            addLogEntry("warning", PIN_CHANGED_LIST_NOT_SAVED_COPY, {
              retain: true,
            });
          }
          return outcome;
        } catch (reason) {
          if (
            barrierEpoch === pinEpochRef.current &&
            vaultPinRef.current === oldPin
          ) {
            writerLockedRef.current = false;
            const recoveryRevision = ++revisionRef.current;
            setVaultState("dirty");
            queueSnapshot(
              createSnapshot(oldPin, barrierEpoch, recoveryRevision),
              true
            );
          }
          throw toError(reason);
        }
      })().finally(() => {
        if (pinChangePromiseRef.current === tracked) {
          pinChangePromiseRef.current = null;
        }
      });
      pinChangePromiseRef.current = tracked;
      return tracked;
    },
    [
      addLogEntry,
      createSnapshot,
      flushRevision,
      queueSnapshot,
      reportEraseWarning,
    ]
  );

  const replaceLoadedFiles = useCallback((metadata: TargetMetadataDto[]) => {
    const next = metadata.map((entry) => ({
      id: crypto.randomUUID(),
      path: entry.path,
      name: entry.name,
      size: entry.size,
      status: entry.availability === "ready" ? ("pending" as const) : ("error" as const),
      error:
        entry.availability === "ready"
          ? undefined
          : entry.reason ?? `Target is ${entry.availability}`,
      kind: entry.kind,
      is_shortcut: entry.kind === "link",
      shortcut_target: null,
    }));
    targetKindsRef.current = new Map(
      metadata.map((entry) => [entry.path, entry.kind])
    );
    filesRef.current = next;
    suppressFileEffectRef.current = true;
    setFiles(next);
  }, []);

  const loadVault = useCallback(
    async (pin: string) => {
      pinEpochRef.current += 1;
      const pinEpoch = pinEpochRef.current;
      writerLockedRef.current = true;
      loadingRef.current = true;
      queuedSnapshotRef.current = null;
      writerErrorRef.current = null;
      vaultLoadedRef.current = false;
      setVaultLoaded(false);
      setVaultPinState(null);
      setVaultState("loading");

      try {
        reportEraseWarning(await invoke<EraseWarning | null>("recover_vault"));
        if (pinEpoch !== pinEpochRef.current) return;

        const exists = await invoke<boolean>("vault_exists");
        if (pinEpoch !== pinEpochRef.current) return;

        if (!exists) {
          replaceLoadedFiles([]);
          const revision = ++revisionRef.current;
          persistedRevisionRef.current = revision;
          vaultPinRef.current = pin;
          vaultLoadedRef.current = true;
          writerLockedRef.current = false;
          loadingRef.current = false;
          setVaultPinState(pin);
          setVaultLoaded(true);
          setVaultState("clean");
          return;
        }

        const loaded = await invoke<VaultLoadDto>("load_vault", { pin });
        if (pinEpoch !== pinEpochRef.current) return;

        const validated = await invoke<TargetMetadataDto[]>("validate_targets", {
          targets: loaded.targets,
        });
        if (pinEpoch !== pinEpochRef.current) return;
        if (validated.length !== loaded.targets.length) {
          throw new Error("Vault validation returned an incomplete target set");
        }

        replaceLoadedFiles(validated);
        const revision = ++revisionRef.current;
        vaultPinRef.current = pin;
        vaultLoadedRef.current = true;
        writerLockedRef.current = false;
        loadingRef.current = false;
        setVaultPinState(pin);
        setVaultLoaded(true);

        if (loaded.source_schema === "v1") {
          setVaultState("dirty");
          queueSnapshot(
            createSnapshot(pin, pinEpoch, revision, filesRef.current),
            true
          );
          await flushRevision(pinEpoch, revision);
          if (pinEpoch !== pinEpochRef.current) return;
        } else {
          persistedRevisionRef.current = revision;
        }
        setVaultState("clean");
      } catch (reason) {
        if (pinEpoch !== pinEpochRef.current) return;
        const error = toError(reason);
        writerLockedRef.current = true;
        loadingRef.current = false;
        vaultLoadedRef.current = false;
        vaultPinRef.current = null;
        setVaultLoaded(false);
        setVaultPinState(null);
        setVaultState("error");
        addLogEntry("error", `Failed to restore session: ${error.message}`);
        throw error;
      }
    },
    [
      addLogEntry,
      createSnapshot,
      flushRevision,
      queueSnapshot,
      replaceLoadedFiles,
      reportEraseWarning,
    ]
  );

  const flushVault = useCallback(
    () => flushRevision(pinEpochRef.current, revisionRef.current),
    [flushRevision]
  );

  const buildExecuteRootsRequest = useCallback((): ExecuteRootsRequest => {
    const roots = filesRef.current
      .filter(isNextRunTarget)
      .map((file) => ({
        target_id: file.id,
        path: file.path,
        kind: targetKindsRef.current.get(file.path) ?? file.kind,
      }));
    return { roots };
  }, []);

  const applyRootResults = useCallback(
    async (results: RootResultDto[]): Promise<void> => {
      const previous = filesRef.current;
      const removedIds = new Set<string>();
      const next = previous.map((file) => {
        const result = results.find(
          (candidate) => candidate.target_id === file.id
        );
        if (!result) return file;
        if (
          result.root_removed &&
          (result.status === "overwritten" ||
            result.status === "may_be_recoverable")
        ) {
          removedIds.add(file.id);
        }
        return {
          ...file,
          status: fileStatusForResult(result),
          error: undefined,
          root_result: result,
        };
      });
      filesRef.current = next;
      setFiles(next);

      if (removedIds.size === 0 || !vaultPinRef.current) return;

      const revision = ++revisionRef.current;
      queueSnapshot(
        createSnapshot(vaultPinRef.current, pinEpochRef.current, revision, next),
        true
      );
      try {
        await flushRevision(pinEpochRef.current, revision);
      } catch (reason) {
        // The vault still lists the deleted targets on disk. The finished
        // items stay visible; surface the failed save on them.
        const error = toError(reason);
        const withSaveError = next.map((file) =>
          removedIds.has(file.id)
            ? {
                ...file,
                status: "error" as const,
                error: `${VAULT_SAVE_ERROR_PREFIX}${error.message}`,
              }
            : file
        );
        filesRef.current = withSaveError;
        setFiles(withSaveError);
        throw new SavedListSaveError(error.message);
      }
    },
    [createSnapshot, flushRevision, queueSnapshot]
  );

  useEffect(() => {
    filesRef.current = files;
    if (suppressFileEffectRef.current) {
      suppressFileEffectRef.current = false;
      return;
    }
    if (
      loadingRef.current ||
      writerLockedRef.current ||
      !vaultLoadedRef.current ||
      !vaultPinRef.current ||
      isShredding
    ) {
      return;
    }

    const revision = ++revisionRef.current;
    const snapshot = createSnapshot(
      vaultPinRef.current,
      pinEpochRef.current,
      revision,
      files
    );
    queueSnapshot(
      { ...snapshot, reportFailure: removalRef.current },
      false
    );
    removalRef.current = false;
  }, [createSnapshot, files, isShredding, queueSnapshot]);

  useEffect(() => {
    const hasFiles = files.length > 0;
    invoke("sync_tray_state", { hasFiles, isShredding }).catch((err) => {
      console.debug("[tray] sync_tray_state failed:", err);
    });
  }, [files, isShredding]);

  return (
    <ShredContext.Provider
      value={{
        files,
        deletionMethod,
        writeCheck,
        isShredding,
        logEntries,
        progress,
        includeBin,
        setIncludeBin,
        vaultLoaded,
        vaultPin,
        vaultState,
        addFiles,
        removeFile,
        clearFiles,
        setDeletionMethod,
        setWriteCheck,
        setIsShredding,
        addLogEntry,
        clearLog,
        setProgress,
        updateFileStatus,
        setVaultPin,
        changeVaultPin,
        loadVault,
        flushVault,
        buildExecuteRootsRequest,
        applyRootResults,
        markFilesRunning,
        resetRunningFiles,
      }}
    >
      {children}
    </ShredContext.Provider>
  );
}

export function useShred() {
  const ctx = useContext(ShredContext);
  if (!ctx) throw new Error("useShred must be used within ShredProvider");
  return ctx;
}
