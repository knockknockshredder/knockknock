import { act, render, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ShredProvider, useShred } from "./ShredContext";
import type {
  FileFailureDto,
  RootResultDto,
  RootStatus,
  TargetAvailability,
  TargetKind,
  TargetMetadataDto,
  VaultTarget,
  PinWarning,
} from "@/types";
import { PIN_CHANGED_LIST_NOT_SAVED_COPY } from "@/lib/vault-errors";

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

interface VaultLoadDto {
  source_schema: "v1" | "v2";
  migration_required: boolean;
  targets: VaultTarget[];
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason?: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve;
    reject = promiseReject;
  });
  return { promise, resolve, reject };
}

function target(path: string, kind: TargetKind = "file"): VaultTarget {
  return { path, kind };
}

function metadata(
  path: string,
  kind: TargetKind = "file",
  availability: TargetAvailability = "ready"
): TargetMetadataDto {
  return {
    path,
    kind,
    availability,
    reason: availability === "ready" ? null : `${availability} target`,
    name: path.split("\\")[path.split("\\").length - 1] ?? path,
    size: 1,
  };
}

function saveCalls(): Array<{
  targets: VaultTarget[];
  pin: string;
}> {
  return invokeMock.mock.calls
    .filter(([command]) => command === "save_vault")
    .map(([, args]) => args);
}

let latest: ReturnType<typeof useShred>;

function Probe() {
  latest = useShred();
  return <output data-testid="vault-state">{latest.vaultState}</output>;
}

function renderContext() {
  return render(
    <ShredProvider>
      <Probe />
    </ShredProvider>
  );
}

function readyFile(path: string, kind: TargetKind = "file") {
  return {
    path,
    name: path.split("\\")[path.split("\\").length - 1] ?? path,
    size: 1,
    kind,
    is_shortcut: false,
    shortcut_target: null,
  };
}

function configureLoadedVault(
  sourceSchema: "v1" | "v2",
  targets: VaultTarget[],
  validationTargets: TargetMetadataDto[] = targets.map(({ path, kind }) =>
    metadata(path, kind)
  )
) {
  invokeMock.mockImplementation((command: string) => {
    if (command === "vault_exists") return Promise.resolve(true);
    if (command === "load_vault") {
      return Promise.resolve<VaultLoadDto>({
        source_schema: sourceSchema,
        migration_required: sourceSchema === "v1",
        targets,
      });
    }
    if (command === "validate_targets") {
      return Promise.resolve(validationTargets);
    }
    return Promise.resolve(undefined);
  });
}

function resultFor(
  files: Array<{ id: string; path: string }>,
  path: string,
  status: RootStatus,
  rootRemoved: boolean,
  failures: FileFailureDto[] = [],
  writeCheck: RootResultDto["write_check"] = "not_run"
): RootResultDto {
  const file = files.find((candidate) => candidate.path === path);
  expect(file).toBeDefined();
  return {
    target_id: file!.id,
    requested_path: path,
    kind: "file",
    status,
    root_removed: rootRemoved,
    files_overwritten: 0,
    files_may_be_recoverable: 0,
    files_failed: failures.length,
    files_not_started: 0,
    directories_removed: 0,
    links_removed: 0,
    bytes_overwritten: 0,
    write_check: writeCheck,
    recoverable_reasons: [],
    failures,
    on_ssd: false,
  };
}

describe("authoritative vault writer", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });
  });

  it("saves the first file when no vault exists", async () => {
    renderContext();

    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\first.txt")]);
    });

    await waitFor(() => expect(saveCalls()).toHaveLength(1));
    expect(saveCalls()[0]).toEqual({
      targets: [target("C:\\first.txt")],
      pin: "pin",
    });
  });

  it("replaces loaded files instead of merging them", async () => {
    renderContext();
    configureLoadedVault("v2", [target("C:\\old.txt")]);

    await act(async () => {
      await latest.loadVault("pin");
    });
    expect(latest.files.map((file) => file.path)).toEqual(["C:\\old.txt"]);

    configureLoadedVault("v2", [target("C:\\new.txt")]);
    await act(async () => {
      await latest.loadVault("pin");
    });

    expect(latest.files.map((file) => file.path)).toEqual(["C:\\new.txt"]);
  });

  it("coalesces revisions and keeps at most one save in flight", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    const firstSave = deferred<void>();
    invokeMock.mockImplementation((command: string) =>
      command === "save_vault" ? firstSave.promise : Promise.resolve(undefined)
    );

    await act(async () => {
      latest.addFiles([readyFile("C:\\first.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));
    await act(async () => {
      latest.addFiles([readyFile("C:\\second.txt")]);
    });

    expect(saveCalls()).toHaveLength(1);
    await act(async () => {
      firstSave.resolve();
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(2));
    expect(saveCalls()[1].targets.map(({ path }) => path)).toEqual([
      "C:\\first.txt",
      "C:\\second.txt",
    ]);
  });

  it("flushes the revision observed at call time", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    const save = deferred<void>();
    invokeMock.mockImplementation((command: string) =>
      command === "save_vault" ? save.promise : Promise.resolve(undefined)
    );

    await act(async () => {
      latest.addFiles([readyFile("C:\\flush.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));
    let flushed = false;
    const flushPromise = latest.flushVault().then(() => {
      flushed = true;
    });
    await Promise.resolve();
    expect(flushed).toBe(false);

    await act(async () => {
      save.resolve();
      await flushPromise;
    });
    expect(flushed).toBe(true);
  });

  it("rejects a flush when the PIN epoch changes in flight", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    const save = deferred<void>();
    invokeMock.mockImplementation((command: string) =>
      command === "save_vault" ? save.promise : Promise.resolve(undefined)
    );

    await act(async () => {
      latest.addFiles([readyFile("C:\\epoch.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));

    let flushPromise!: Promise<void>;
    await act(async () => {
      flushPromise = latest.flushVault();
      await Promise.resolve();
    });
    await act(async () => {
      latest.setVaultPin(null);
      save.resolve();
      await expect(flushPromise).rejects.toThrow(/epoch/i);
    });
  });

  it("flushes before PIN rekey and blocks stale old-PIN writes", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("old-pin");
    });
    const firstOldSave = deferred<void>();
    const newestOldSave = deferred<void>();
    const rekey = deferred<{ durability_warning: PinWarning | null }>();
    let saveAttempt = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "save_vault") {
        saveAttempt += 1;
        if (saveAttempt === 1) return firstOldSave.promise;
        if (saveAttempt === 2) return newestOldSave.promise;
        return Promise.resolve(undefined);
      }
      if (command === "change_pin") return rekey.promise;
      return Promise.resolve(undefined);
    });

    await act(async () => {
      latest.addFiles([readyFile("C:\\before-rekey.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));

    let changePromise!: ReturnType<typeof latest.changeVaultPin>;
    await act(async () => {
      changePromise = latest.changeVaultPin("old-pin", "new-pin");
      await Promise.resolve();
    });
    firstOldSave.resolve();
    await waitFor(() => expect(saveCalls()).toHaveLength(2));
    expect(saveCalls()[1].pin).toBe("old-pin");
    newestOldSave.resolve();
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("change_pin", {
        oldPin: "old-pin",
        newPin: "new-pin",
      })
    );
    expect(saveCalls()).toHaveLength(2);
    await act(async () => {
      latest.addFiles([readyFile("C:\\during-rekey.txt")]);
    });
    expect(saveCalls()).toHaveLength(2);

    rekey.resolve({ durability_warning: "pin_changed_with_error" });
    let changeOutcome!: { durability_warning: PinWarning | null };
    await act(async () => {
      changeOutcome = await changePromise;
    });
    expect(changeOutcome.durability_warning).toBe("pin_changed_with_error");
    expect(saveCalls().length).toBeGreaterThanOrEqual(3);
    expect(saveCalls()[0].pin).toBe("old-pin");
    expect(saveCalls()[1].pin).toBe("old-pin");
    expect(saveCalls()[2].pin).toBe("new-pin");
    expect(saveCalls()[2].targets.map(({ path }) => path)).toEqual([
      "C:\\before-rekey.txt",
      "C:\\during-rekey.txt",
    ]);
  });

  it("restores ready, missing, and blocked targets without filtering", async () => {
    renderContext();
    const targets = [
      target("C:\\ready.txt"),
      target("C:\\missing.txt"),
      target("C:\\blocked.txt"),
    ];
    configureLoadedVault("v2", targets, [
      metadata("C:\\ready.txt", "file", "ready"),
      metadata("C:\\missing.txt", "file", "missing"),
      metadata("C:\\blocked.txt", "file", "blocked"),
    ]);

    await act(async () => {
      await latest.loadVault("pin");
    });

    expect(
      latest.files.map(({ path, status, error }) => ({ path, status, error }))
    ).toEqual([
      { path: "C:\\ready.txt", status: "pending", error: undefined },
      { path: "C:\\missing.txt", status: "error", error: "missing target" },
      { path: "C:\\blocked.txt", status: "error", error: "blocked target" },
    ]);
  });

  it("retains a failed snapshot and retries it", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    const failedSave = deferred<void>();
    const retrySave = deferred<void>();
    let saveAttempt = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command !== "save_vault") return Promise.resolve(undefined);
      saveAttempt += 1;
      return saveAttempt === 1 ? failedSave.promise : retrySave.promise;
    });

    await act(async () => {
      latest.addFiles([readyFile("C:\\retry.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));
    await act(async () => {
      failedSave.reject(new Error("write failed"));
    });
    await waitFor(() => expect(latest.vaultState).toBe("error"));

    let flushPromise!: Promise<void>;
    await act(async () => {
      flushPromise = latest.flushVault();
      await Promise.resolve();
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(2));
    expect(saveCalls()[1].targets).toEqual([target("C:\\retry.txt")]);
    await act(async () => {
      retrySave.resolve();
      await flushPromise;
    });
    await waitFor(() => expect(latest.vaultState).toBe("clean"));
  });

  it("restarts the current-epoch queue when a stale save rejects", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("old-pin");
    });
    const oldSave = deferred<void>();
    const newSave = deferred<void>();
    let saveAttempt = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command !== "save_vault") return Promise.resolve(undefined);
      saveAttempt += 1;
      return saveAttempt === 1 ? oldSave.promise : newSave.promise;
    });

    await act(async () => {
      latest.addFiles([readyFile("C:\\old.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));
    await act(async () => {
      latest.addFiles([readyFile("C:\\queued-old.txt")]);
      latest.setVaultPin("new-pin");
    });
    await act(async () => {
      oldSave.reject(new Error("old PIN write failed"));
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(2));
    expect(saveCalls()[1].pin).toBe("new-pin");
    expect(saveCalls()[1].targets.map(({ path }) => path)).toEqual([
      "C:\\old.txt",
      "C:\\queued-old.txt",
    ]);
    await act(async () => {
      newSave.resolve();
    });
  });

  it("waits for complete V1 validation before migrating to V2", async () => {
    renderContext();
    const targets = [target("C:\\legacy.txt")];
    const validation = deferred<ReturnType<typeof metadata>[]>();
    const migrationSave = deferred<void>();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve<VaultLoadDto>({
          source_schema: "v1",
          migration_required: true,
          targets,
        });
      }
      if (command === "validate_targets") return validation.promise;
      if (command === "save_vault") return migrationSave.promise;
      return Promise.resolve(undefined);
    });

    let loaded = false;
    let loadPromise!: Promise<void>;
    await act(async () => {
      loadPromise = latest.loadVault("pin").then(() => {
        loaded = true;
      });
      await Promise.resolve();
    });
    await Promise.resolve();
    expect(saveCalls()).toHaveLength(0);
    expect(loaded).toBe(false);

    await act(async () => {
      validation.resolve([metadata("C:\\legacy.txt")]);
    });
    await waitFor(() => expect(saveCalls()).toHaveLength(1));
    expect(loaded).toBe(false);
    expect(saveCalls()[0]).toEqual({ targets, pin: "pin" });

    await act(async () => {
      migrationSave.resolve();
      await loadPromise;
    });
    expect(loaded).toBe(true);
    expect(latest.vaultState).toBe("clean");
  });

  it("keeps the writer locked after a failed load", async () => {
    renderContext();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") return Promise.reject(new Error("bad PIN"));
      return Promise.resolve(undefined);
    });

    await act(async () => {
      const loadPromise = latest.loadVault("bad-pin");
      await expect(loadPromise).rejects.toThrow("bad PIN");
    });
    expect(latest.vaultState).toBe("error");
    await act(async () => {
      latest.addFiles([readyFile("C:\\must-not-save.txt")]);
    });
    expect(saveCalls()).toHaveLength(0);
  });
});

describe("saved list erasing", () => {
  const COPY =
    "The old saved list could not be erased. Parts of it may remain on this drive.";
  const warnings = () =>
    latest.logEntries.filter((entry) => entry.message === COPY);

  beforeEach(() => {
    invokeMock.mockReset();
  });

  function configure(results: Record<string, unknown>) {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(false);
      return Promise.resolve(results[command]);
    });
  }

  it("saves an empty list after every target was removed", async () => {
    configure({});
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    act(() => latest.addFiles([readyFile("C:\\a.txt")]));
    await act(async () => {
      await latest.flushVault();
    });

    await act(async () => {
      await latest.applyRootResults([
        resultFor(latest.files, "C:\\a.txt", "overwritten", true),
      ]);
    });

    expect(saveCalls()[saveCalls().length - 1]!.targets).toEqual([]);
  });

  it("finishes interrupted saves before looking for the saved list", async () => {
    configure({ recover_vault: null });
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });

    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands).toContain("recover_vault");
    expect(commands.indexOf("recover_vault")).toBeLessThan(
      commands.indexOf("vault_exists")
    );
  });

  it("reports a failed erase at start and keeps it through the automatic clear", async () => {
    configure({ recover_vault: "saved_list_erase_failed" });
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    act(() => latest.addLogEntry("info", "other"));
    expect(warnings()).toHaveLength(1);

    act(() => latest.clearLog({ keepRetained: true }));
    expect(latest.logEntries.map((entry) => entry.message)).toEqual([COPY]);

    act(() => latest.clearLog());
    expect(latest.logEntries).toEqual([]);
  });

  it("reports a failed erase without changing the deletion result", async () => {
    configure({ save_vault: "saved_list_erase_failed" });
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    act(() => latest.addFiles([readyFile("C:\\a.txt")]));

    await act(async () => {
      await latest.applyRootResults([
        resultFor(latest.files, "C:\\a.txt", "overwritten", true),
      ]);
    });

    expect(latest.files[0]!.status).toBe("done");
    expect(latest.files[0]!.error).toBeUndefined();
    expect(latest.vaultState).toBe("clean");
    expect(warnings().length).toBeGreaterThan(0);
  });

  it("reports a failed erase after a PIN change", async () => {
    configure({
      change_pin: {
        durability_warning: null,
        erase_warning: "saved_list_erase_failed",
      },
    });
    renderContext();
    await act(async () => {
      await latest.loadVault("111111");
    });

    await act(async () => {
      await latest.changeVaultPin("111111", "222222");
    });

    expect(warnings()).toHaveLength(1);
  });

  it("rejects a second PIN change while one is running", async () => {
    const rekey = deferred<{ durability_warning: null; erase_warning: null }>();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(false);
      if (command === "change_pin") return rekey.promise;
      return Promise.resolve(undefined);
    });
    renderContext();
    await act(async () => {
      await latest.loadVault("111111");
    });

    let first!: Promise<unknown>;
    await act(async () => {
      first = latest.changeVaultPin("111111", "222222");
    });
    await act(async () => {
      await expect(
        latest.changeVaultPin("111111", "333333")
      ).rejects.toThrow("already running");
    });

    await act(async () => {
      rekey.resolve({ durability_warning: null, erase_warning: null });
      await first;
    });
  });

  it("returns a PIN change whose follow-up save fails and keeps the new PIN", async () => {
    let failSave = false;
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(false);
      if (command === "change_pin") {
        failSave = true;
        return Promise.resolve({
          durability_warning: "pin_changed_with_error",
          erase_warning: null,
        });
      }
      if (command === "save_vault" && failSave) {
        return Promise.reject("Failed to sync pin.json");
      }
      return Promise.resolve(undefined);
    });
    renderContext();
    await act(async () => {
      await latest.loadVault("111111");
    });

    await act(async () => {
      await latest.changeVaultPin("111111", "222222");
    });

    expect(
      latest.logEntries.filter(
        (entry) => entry.message === PIN_CHANGED_LIST_NOT_SAVED_COPY
      )
    ).toHaveLength(1);
    failSave = false;
    act(() => latest.addFiles([readyFile("C:\\after.txt")]));
    const lastSave = () => saveCalls()[saveCalls().length - 1]!;
    await waitFor(() => expect(lastSave().targets).toHaveLength(1));
    expect(lastSave().pin).toBe("222222");
  });
});

describe("deletion policy state", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });
  });

  it("defaults to the automatic method with a spot write check", async () => {
    renderContext();
    expect(latest.deletionMethod).toBe("automatic");
    expect(latest.writeCheck).toBe("spot");
  });

  it("updates the deletion method and write check via setters", async () => {
    renderContext();
    await act(async () => {
      latest.setDeletionMethod("legacy_three_pass");
      latest.setWriteCheck("full");
    });
    expect(latest.deletionMethod).toBe("legacy_three_pass");
    expect(latest.writeCheck).toBe("full");
    await act(async () => {
      latest.setDeletionMethod("automatic");
      latest.setWriteCheck("off");
    });
    expect(latest.deletionMethod).toBe("automatic");
    expect(latest.writeCheck).toBe("off");
  });
});

describe("typed execution results", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });
  });

  function shortcutFile(path: string, target: string | null) {
    return {
      path,
      name: path.split("\\")[path.split("\\").length - 1] ?? path,
      size: 1,
      // Backend `validate_paths` kinds `.lnk` shell shortcuts as file data
      // and real filesystem links as `link`; the fixture mirrors that.
      kind: path.toLowerCase().endsWith(".lnk")
        ? ("file" as const)
        : ("link" as const),
      is_shortcut: true,
      shortcut_target: target,
    };
  }

  it("builds an execute request from only pending targets with correct kinds", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    configureLoadedVault(
      "v2",
      [target("C:\\plain.txt"), target("C:\\blocked.txt")],
      [
        metadata("C:\\plain.txt", "file", "ready"),
        metadata("C:\\blocked.txt", "file", "blocked"),
      ]
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([
        shortcutFile("C:\\app.lnk", "C:\\target.exe"),
        shortcutFile("C:\\unix-link", null),
      ]);
    });

    const request = latest.buildExecuteRootsRequest();

    const byPath = new Map(request.roots.map((root) => [root.path, root]));
    expect(request.roots).toHaveLength(3);
    expect(byPath.get("C:\\plain.txt")?.kind).toBe("file");
    expect(byPath.get("C:\\plain.txt")?.target_id).toBe(
      latest.files.find((file) => file.path === "C:\\plain.txt")?.id
    );
    expect(byPath.get("C:\\app.lnk")?.kind).toBe("file");
    expect(byPath.get("C:\\unix-link")?.kind).toBe("link");
    expect(request.roots.some((root) => root.path === "C:\\blocked.txt")).toBe(
      false
    );
  });

  it("carries a directory kind from added metadata onto the visible model and the execute request", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\folder", "directory")]);
    });

    const visible = latest.files.find((file) => file.path === "C:\\folder")!;
    expect(visible.kind).toBe("directory");
    const request = latest.buildExecuteRootsRequest();
    expect(request.roots).toHaveLength(1);
    expect(request.roots[0].kind).toBe("directory");
  });

  it("keeps finished roots in the list and leaves them out of the saved list", async () => {
    renderContext();
    const paths = [
      "C:\\a.txt",
      "C:\\b.txt",
      "C:\\c.txt",
      "C:\\d.txt",
      "C:\\e.txt",
      "C:\\f.txt",
    ];
    configureLoadedVault(
      "v2",
      paths.map((path) => target(path)),
      paths.map((path) => metadata(path))
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const failure: FileFailureDto = {
      path: "C:\\c.txt",
      reason: "permission_denied",
      content_overwritten: false,
      detail: "Access is denied",
    };
    const files = latest.files;
    await act(async () => {
      await latest.applyRootResults([
        resultFor(files, "C:\\a.txt", "overwritten", true),
        resultFor(files, "C:\\f.txt", "may_be_recoverable", true),
        resultFor(files, "C:\\b.txt", "may_be_recoverable", false),
        resultFor(files, "C:\\c.txt", "failed", false, [failure], "failed"),
        resultFor(files, "C:\\d.txt", "not_started", false),
        resultFor(files, "C:\\e.txt", "failed", true),
      ]);
    });

    expect(latest.files.map((file) => file.path)).toEqual(paths);
    const a = latest.files.find((file) => file.path === "C:\\a.txt")!;
    expect(a.status).toBe("done");
    expect(a.root_result?.status).toBe("overwritten");
    expect(a.root_result?.root_removed).toBe(true);
    const f = latest.files.find((file) => file.path === "C:\\f.txt")!;
    expect(f.status).toBe("done");
    expect(f.root_result?.status).toBe("may_be_recoverable");
    const b = latest.files.find((file) => file.path === "C:\\b.txt")!;
    expect(b.status).toBe("done");
    expect(b.root_result?.status).toBe("may_be_recoverable");
    expect(b.root_result?.root_removed).toBe(false);
    const c = latest.files.find((file) => file.path === "C:\\c.txt")!;
    expect(c.status).toBe("error");
    expect(c.root_result?.status).toBe("failed");
    expect(c.root_result?.write_check).toBe("failed");
    expect(c.root_result?.failures).toEqual([failure]);
    const d = latest.files.find((file) => file.path === "C:\\d.txt")!;
    expect(d.status).toBe("error");
    expect(d.root_result?.status).toBe("not_started");
    const e = latest.files.find((file) => file.path === "C:\\e.txt")!;
    expect(e.status).toBe("error");
    expect(e.root_result?.status).toBe("failed");
    expect(e.root_result?.root_removed).toBe(true);

    await waitFor(() => expect(saveCalls().length).toBeGreaterThanOrEqual(1));
    const lastSave = saveCalls()[saveCalls().length - 1];
    expect(lastSave!.targets.map((entry) => entry.path)).toEqual([
      "C:\\b.txt",
      "C:\\c.txt",
      "C:\\d.txt",
      "C:\\e.txt",
    ]);
    expect(
      latest.buildExecuteRootsRequest().roots.map((root) => root.path)
    ).toEqual(["C:\\c.txt", "C:\\d.txt", "C:\\e.txt"]);
  });

  it("builds the next run from pending, failed and not started targets only", async () => {
    renderContext();
    const paths = [
      "C:\\pending.txt",
      "C:\\failed.txt",
      "C:\\not-started.txt",
      "C:\\overwritten.txt",
      "C:\\recoverable.txt",
      "C:\\blocked.txt",
    ];
    configureLoadedVault(
      "v2",
      paths.map((path) =>
        target(path, path === "C:\\failed.txt" ? "directory" : "file")
      ),
      [
        metadata("C:\\pending.txt", "file", "ready"),
        metadata("C:\\failed.txt", "directory", "ready"),
        metadata("C:\\not-started.txt", "file", "ready"),
        metadata("C:\\overwritten.txt", "file", "ready"),
        metadata("C:\\recoverable.txt", "file", "ready"),
        metadata("C:\\blocked.txt", "file", "blocked"),
      ]
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const files = latest.files;
    await act(async () => {
      await latest.applyRootResults([
        resultFor(files, "C:\\failed.txt", "failed", false),
        resultFor(files, "C:\\not-started.txt", "not_started", false),
        resultFor(files, "C:\\overwritten.txt", "overwritten", true),
        resultFor(files, "C:\\recoverable.txt", "may_be_recoverable", true),
      ]);
    });

    const request = latest.buildExecuteRootsRequest();
    expect(request.roots.map((root) => root.path)).toEqual([
      "C:\\pending.txt",
      "C:\\failed.txt",
      "C:\\not-started.txt",
    ]);
    expect(
      request.roots.find((root) => root.path === "C:\\failed.txt")?.kind
    ).toBe("directory");
    expect(
      request.roots.find((root) => root.path === "C:\\pending.txt")?.target_id
    ).toBe(files.find((file) => file.path === "C:\\pending.txt")?.id);
  });

  it("replaces items with a result when the same path is added again", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([
        readyFile("C:\\item.txt"),
        readyFile("C:\\failed.txt"),
      ]);
    });
    const files = latest.files;
    await act(async () => {
      await latest.applyRootResults([
        resultFor(files, "C:\\item.txt", "overwritten", true),
        resultFor(files, "C:\\failed.txt", "failed", false),
      ]);
    });
    const oldItem = latest.files.find((file) => file.path === "C:\\item.txt")!;
    const oldFailed = latest.files.find(
      (file) => file.path === "C:\\failed.txt"
    )!;

    await act(async () => {
      latest.addFiles([
        {
          path: "C:\\item.txt",
          name: "item.txt",
          size: 2,
          kind: "directory",
          is_shortcut: false,
          shortcut_target: null,
        },
        {
          path: "C:\\failed.txt",
          name: "failed.txt",
          size: 3,
          kind: "directory",
          is_shortcut: false,
          shortcut_target: null,
        },
      ]);
    });

    expect(latest.files).toHaveLength(2);
    const newItem = latest.files.find((file) => file.path === "C:\\item.txt")!;
    expect(newItem.id).not.toBe(oldItem.id);
    expect(newItem.kind).toBe("directory");
    expect(newItem.status).toBe("pending");
    expect(newItem.root_result).toBeUndefined();
    const newFailed = latest.files.find(
      (file) => file.path === "C:\\failed.txt"
    )!;
    expect(newFailed.id).not.toBe(oldFailed.id);
    expect(newFailed.kind).toBe("directory");
    expect(newFailed.root_result).toBeUndefined();
    expect(
      latest.buildExecuteRootsRequest().roots.map((root) => [root.path, root.kind])
    ).toEqual([
      ["C:\\item.txt", "directory"],
      ["C:\\failed.txt", "directory"],
    ]);
    await waitFor(() => {
      const last = saveCalls()[saveCalls().length - 1];
      expect(last?.targets).toEqual([
        target("C:\\item.txt", "directory"),
        target("C:\\failed.txt", "directory"),
      ]);
    });
  });

  it("skips duplicates for pending and blocked items", async () => {
    renderContext();
    configureLoadedVault(
      "v2",
      [target("C:\\pending.txt"), target("C:\\blocked.txt")],
      [
        metadata("C:\\pending.txt", "file", "ready"),
        metadata("C:\\blocked.txt", "file", "blocked"),
      ]
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const before = latest.files;
    expect(before.map((file) => file.status)).toEqual(["pending", "error"]);

    await act(async () => {
      latest.addFiles([
        {
          path: "C:\\pending.txt",
          name: "pending.txt",
          size: 9,
          kind: "directory",
          is_shortcut: false,
          shortcut_target: null,
        },
        {
          path: "C:\\blocked.txt",
          name: "blocked.txt",
          size: 9,
          kind: "directory",
          is_shortcut: false,
          shortcut_target: null,
        },
        readyFile("C:\\new.txt"),
        readyFile("C:\\new.txt"),
      ]);
    });

    expect(latest.files).toHaveLength(3);
    expect(
      latest.files.find((file) => file.path === "C:\\pending.txt")?.id
    ).toBe(before[0].id);
    expect(
      latest.files.find((file) => file.path === "C:\\pending.txt")?.kind
    ).toBe("file");
    expect(
      latest.files.find((file) => file.path === "C:\\blocked.txt")?.id
    ).toBe(before[1].id);
    expect(
      latest.files.find((file) => file.path === "C:\\blocked.txt")?.kind
    ).toBe("file");
    expect(
      latest.files.filter((file) => file.path === "C:\\new.txt")
    ).toHaveLength(1);
  });

  it("clears a failed-save message after the next successful save", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\a.txt")]);
    });
    await waitFor(() => expect(saveCalls().length).toBeGreaterThanOrEqual(1));

    let failSaves = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "save_vault") {
        return failSaves
          ? Promise.reject(new Error("disk full"))
          : Promise.resolve(undefined);
      }
      return Promise.resolve(undefined);
    });
    const files = latest.files;
    let rejected = false;
    await act(async () => {
      try {
        await latest.applyRootResults([
          resultFor(files, "C:\\a.txt", "overwritten", true),
        ]);
      } catch {
        rejected = true;
      }
    });
    expect(rejected).toBe(true);
    expect(latest.files[0].status).toBe("error");
    expect(latest.files[0].error).toContain("Deleted but vault save failed");

    failSaves = false;
    await act(async () => {
      await latest.flushVault();
    });
    await waitFor(() => {
      expect(latest.files[0].error).toBeUndefined();
      expect(latest.files[0].status).toBe("done");
    });
    expect(latest.files[0].root_result?.status).toBe("overwritten");
  });

  it("stores the full typed result on the kept file", async () => {
    renderContext();
    configureLoadedVault(
      "v2",
      [target("C:\\a.txt")],
      [metadata("C:\\a.txt")]
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const failure: FileFailureDto = {
      path: "C:\\a.txt",
      reason: "in_use",
      content_overwritten: true,
      detail: "sharing violation",
    };
    const files = latest.files;
    const result: RootResultDto = {
      ...resultFor(files, "C:\\a.txt", "failed", true, [failure], "passed_cached"),
      files_overwritten: 2,
      files_may_be_recoverable: 1,
      files_failed: 1,
      files_not_started: 3,
      directories_removed: 4,
      links_removed: 5,
      bytes_overwritten: 4096,
      recoverable_reasons: [{ reason: "sparse", count: 2 }],
      on_ssd: true,
    };

    await act(async () => {
      await latest.applyRootResults([result]);
    });

    expect(latest.files).toHaveLength(1);
    expect(latest.files[0].root_result).toEqual(result);
  });

  it("excludes finished targets from later saved snapshots", async () => {
    renderContext();
    configureLoadedVault(
      "v2",
      [target("C:\\a.txt"), target("C:\\b.txt"), target("C:\\c.txt")],
      [metadata("C:\\a.txt"), metadata("C:\\b.txt"), metadata("C:\\c.txt")]
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const files = latest.files;
    await act(async () => {
      await latest.applyRootResults([
        resultFor(files, "C:\\a.txt", "overwritten", true),
        resultFor(files, "C:\\b.txt", "failed", false),
        resultFor(files, "C:\\c.txt", "not_started", false),
      ]);
    });
    await waitFor(() =>
      expect(
        saveCalls()[saveCalls().length - 1]?.targets.map((entry) => entry.path)
      ).toEqual(["C:\\b.txt", "C:\\c.txt"])
    );

    await act(async () => {
      latest.addFiles([readyFile("C:\\d.txt")]);
    });
    await waitFor(() =>
      expect(
        saveCalls()[saveCalls().length - 1]?.targets.map((entry) => entry.path)
      ).toEqual(["C:\\b.txt", "C:\\c.txt", "C:\\d.txt"])
    );
    expect(latest.files.map((file) => file.path)).toEqual([
      "C:\\a.txt",
      "C:\\b.txt",
      "C:\\c.txt",
      "C:\\d.txt",
    ]);
  });

  it("keeps finished targets until removed or cleared", async () => {
    renderContext();
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([
        readyFile("C:\\a.txt"),
        readyFile("C:\\b.txt"),
      ]);
    });
    const files = latest.files;
    await act(async () => {
      await latest.applyRootResults([
        resultFor(files, "C:\\a.txt", "overwritten", true),
        resultFor(files, "C:\\b.txt", "failed", false),
      ]);
    });
    expect(latest.files.map((file) => file.path)).toEqual([
      "C:\\a.txt",
      "C:\\b.txt",
    ]);
    await waitFor(() =>
      expect(saveCalls()[saveCalls().length - 1]?.targets).toEqual([
        target("C:\\b.txt"),
      ])
    );

    const aId = latest.files.find((file) => file.path === "C:\\a.txt")!.id;
    await act(async () => {
      latest.removeFile(aId);
    });
    expect(latest.files.map((file) => file.path)).toEqual(["C:\\b.txt"]);

    await act(async () => {
      latest.clearFiles();
    });
    expect(latest.files).toEqual([]);
    await waitFor(() =>
      expect(saveCalls()[saveCalls().length - 1]?.targets).toEqual([])
    );
  });

  it("keeps finished targets visible and surfaces the error when the post-result save fails", async () => {
    renderContext();
    const paths = ["C:\\a.txt", "C:\\b.txt"];
    configureLoadedVault(
      "v2",
      paths.map((path) => target(path)),
      paths.map((path) => metadata(path))
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "save_vault") return Promise.reject(new Error("disk full"));
      return Promise.resolve(undefined);
    });

    const files = latest.files;
    let rejected = false;
    let rejection: unknown;
    await act(async () => {
      try {
        await latest.applyRootResults([
          resultFor(files, "C:\\a.txt", "may_be_recoverable", true),
          resultFor(files, "C:\\b.txt", "may_be_recoverable", true),
        ]);
      } catch (reason) {
        rejected = true;
        rejection = reason;
      }
    });

    expect(rejected).toBe(true);
    expect((rejection as Error).message).toBe("disk full");
    expect(latest.files.map((file) => file.path).sort()).toEqual([
      "C:\\a.txt",
      "C:\\b.txt",
    ]);
    expect(latest.files.every((file) => file.status === "error")).toBe(true);
    expect(
      latest.files.every(
        (file) => file.root_result?.status === "may_be_recoverable"
      )
    ).toBe(true);
    expect(
      latest.files.every((file) =>
        file.error?.includes("Deleted but vault save failed")
      )
    ).toBe(true);
  });
});

describe("unsaved removals", () => {
  const COPY =
    "The saved list was not updated. Removed items may return at the next start.";

  const reports = () =>
    latest.logEntries.filter((entry) => entry.message === COPY);

  async function loadTwo() {
    renderContext();
    configureLoadedVault("v2", [target("C:\\a.txt"), target("C:\\b.txt")]);
    await act(async () => {
      await latest.loadVault("pin");
    });
  }

  function failSaves() {
    invokeMock.mockImplementation((command: string) =>
      command === "save_vault"
        ? Promise.reject(new Error("disk full"))
        : Promise.resolve(undefined)
    );
  }

  it("reports a failed save after an item is removed, and keeps the warning", async () => {
    await loadTwo();
    failSaves();

    await act(async () => latest.removeFile(latest.files[0]!.id));

    expect(reports()).toHaveLength(1);
    expect(reports()[0]).toMatchObject({ level: "warning", retain: true });
  });

  it("reports a failed save after the list is cleared", async () => {
    await loadTwo();
    failSaves();

    await act(async () => latest.clearFiles());

    expect(reports()).toHaveLength(1);
  });

  it.each(["save after an added item", "save after an earlier removal"])(
    "reports once when a removal waits behind a failing %s",
    async (first) => {
      await loadTwo();
      const save = deferred<void>();
      invokeMock.mockImplementation((command: string) =>
        command === "save_vault" ? save.promise : Promise.resolve(undefined)
      );
      await act(async () => {
        if (first === "save after an added item") {
          latest.addFiles([readyFile("C:\\c.txt")]);
        } else {
          latest.removeFile(latest.files[1]!.id);
        }
      });
      await act(async () => latest.removeFile(latest.files[0]!.id));

      await act(async () => save.reject(new Error("disk full")));

      expect(reports()).toHaveLength(1);
    }
  );

  it("does not report a failed save that removed nothing", async () => {
    await loadTwo();
    failSaves();

    await act(async () => latest.addFiles([readyFile("C:\\c.txt")]));

    expect(reports()).toHaveLength(0);
  });

  it("leaves a failed save of deletion results to its caller", async () => {
    await loadTwo();
    failSaves();

    await act(async () => {
      await latest
        .applyRootResults([
          resultFor(latest.files, "C:\\a.txt", "overwritten", true),
        ])
        .catch(() => {});
    });

    expect(reports()).toHaveLength(0);
  });
});
