// src/sections/ShredSection.test.tsx
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RootStatus } from "@/types";
import { ShredProvider, useShred } from "@/contexts/ShredContext";
import { ShredSection, computeProgressPercent } from "./ShredSection";
import { FileListItem } from "@/components/shred/FileListItem";
import { FileDropZone } from "@/components/shred/FileDropZone";
import type { ProgressEvent } from "@/types";

const { invokeMock, listenMock, browserState, browsersForContext, flushSettingsMock } =
  vi.hoisted(() => {
  const browserState = {
    browsers: [] as Array<{
      id: string;
      name: string;
      icon: string;
      isRunning: boolean;
      runningState?: "closed" | "running" | "unknown";
      profiles: Array<{
        id: string;
        name: string;
        path: string;
        size: number;
        selected: boolean;
      }>;
    }>,
    rescanBrowsers: vi.fn(),
  };
  const normalizedBrowserLists = new WeakMap<object, object[]>();
  const browsersForContext = () => {
    const cached = normalizedBrowserLists.get(browserState.browsers);
    if (cached) return cached;
    const normalized = browserState.browsers.map(({ isRunning, runningState, ...browser }) => ({
      ...browser,
      runningState: runningState ?? (isRunning ? "running" : "closed"),
    }));
    normalizedBrowserLists.set(browserState.browsers, normalized);
    return normalized;
  };
    return {
      invokeMock: vi.fn(),
      listenMock: vi.fn(),
      browserState,
      browsersForContext,
      flushSettingsMock: vi.fn(),
    };
});

vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (command: string, args?: unknown) => {
    const result = await (args === undefined
      ? invokeMock(command)
      : invokeMock(command, args));
    if (command === "review_deletion" && result === undefined) {
      return {
        read_only: [],
        protected: [],
        blocked: [],
        browsers_to_close: [],
        cleanup: { free_space: false, restart_to_finish: false },
        protect_system_files: true,
      };
    }
    if (command !== "check_browser_running_states" || result.length > 0) {
      return result;
    }
    return browserState.browsers.map((browser) => ({
      browserId: browser.id,
      state: browser.runningState ?? (browser.isRunning ? "running" : "closed"),
    }));
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

const dragDrop = vi.hoisted(() => ({
  handler: null as
    | null
    | ((event: { payload: { type: "drop"; paths: string[] } }) => void),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onDragDropEvent: (handler: typeof dragDrop.handler) => {
      dragDrop.handler = handler;
      return Promise.resolve(() => {});
    },
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

vi.mock("@/contexts/BrowserContext", () => ({
  useBrowser: () => ({
    getSelectedCount: () =>
      browserState.browsers.reduce(
        (sum, b) => sum + b.profiles.filter((p) => p.selected).length,
        0
      ),
    browsers: browsersForContext(),
    rescanBrowsers: browserState.rescanBrowsers,
  }),
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    logObfuscation: "none",
    autoClearLog: false,
    flushSettings: () => flushSettingsMock(),
  }),
}));

let latest: ReturnType<typeof useShred>;

function Probe() {
  latest = useShred();
  return null;
}

function FileRows() {
  const { files } = useShred();
  return (
    <>
      {files.map((file) => (
        <FileListItem key={file.id} file={file} />
      ))}
    </>
  );
}

function target(path: string) {
  return { path, kind: "file" as const };
}

function metadata(path: string) {
  return {
    path,
    kind: "file" as const,
    availability: "ready" as const,
    reason: null,
    name: path,
    size: 1,
  };
}

function readyFile(path: string) {
  return {
    path,
    name: path,
    size: 1,
    kind: "file" as const,
    is_shortcut: false,
    shortcut_target: null,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

function rootResult(status: RootStatus) {
  const removed = status === "overwritten" || status === "may_be_recoverable";
  return {
    target_id: "root-1",
    requested_path: "C:\\a.txt",
    kind: "file" as const,
    status,
    root_removed: removed,
    files_overwritten: status === "overwritten" ? 1 : 0,
    files_may_be_recoverable: status === "may_be_recoverable" ? 1 : 0,
    files_failed: status === "failed" ? 1 : 0,
    files_not_started: status === "not_started" ? 1 : 0,
    directories_removed: 0,
    links_removed: 0,
    bytes_overwritten: removed ? 1 : 0,
    write_check: "passed" as const,
    recoverable_reasons: [],
    failures: [],
    on_ssd: false,
  };
}

function lifecycleCommands() {
  return invokeMock.mock.calls
    .map(([command]) => command)
    .filter((command) =>
      [
        "begin_shred_operation",
        "execute_roots",
        "shred_browser_data",
        "send_notification",
      ].includes(command)
    );
}

describe("ShredSection executeShred", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    flushSettingsMock.mockReset();
    flushSettingsMock.mockResolvedValue(undefined);
    listenMock.mockResolvedValue(() => {});
    browserState.browsers = [];
    browserState.rescanBrowsers.mockReset();
    browserState.rescanBrowsers.mockResolvedValue(undefined);
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
  });

  it("aborts before execution when the pre-execution vault flush fails", async () => {
    let saveAttempts = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "save_vault") {
        saveAttempts += 1;
        return Promise.reject(new Error("vault write failed"));
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );

    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\b.txt")]);
    });
    // The auto-save attempt for the new file fails, so the writer is in an
    // error state and the pre-execution flush cannot succeed.
    await waitFor(() => expect(saveAttempts).toBeGreaterThanOrEqual(1));
    await waitFor(() => expect(latest.vaultState).toBe("error"));

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Delete Selected (2 files)" }));
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(
        latest.logEntries.some((entry) =>
          entry.message.includes("Refusing to shred")
        )
      ).toBe(true)
    );
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).toHaveBeenCalledWith("begin_shred_operation");
    expect(latest.files.every((file) => file.status === "pending")).toBe(true);
    expect(latest.isShredding).toBe(false);
  });

  it("restores execution state without starting destructive commands when beginning fails", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "begin_shred_operation") {
        return Promise.reject(new Error("session unavailable"));
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\b.txt")]);
    });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Delete Selected (2 files)" }));
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(
        latest.logEntries.some((entry) =>
          entry.message.includes("could not begin operation")
        )
      ).toBe(true)
    );
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith("shred_browser_data", expect.anything());
    expect(latest.isShredding).toBe(false);
  });
});

describe("ShredSection policy wiring", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    flushSettingsMock.mockReset();
    flushSettingsMock.mockResolvedValue(undefined);
    listenMock.mockResolvedValue(() => {});
    browserState.browsers = [];
    browserState.rescanBrowsers.mockReset();
    browserState.rescanBrowsers.mockResolvedValue(undefined);
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "execute_roots") {
        return Promise.resolve({ roots: [] });
      }
      if (command === "shred_browser_data") {
        return Promise.resolve({ roots: [] });
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
  });

  async function renderWithOneFile() {
    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\b.txt")]);
    });
  }

  async function confirmDeletion() {
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: /Delete Selected/ })
    );
    await user.click(await screen.findByRole("button", { name: "DELETE" }));
  }

  it("does not rescan browsers when opening the confirmation or deleting files", async () => {
    await renderWithOneFile();
    await confirmDeletion();
    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(browserState.rescanBrowsers).not.toHaveBeenCalled();
  });

  it("sends the selected deletion method and write check to execute_roots", async () => {
    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything())
    );
    const [, args] = invokeMock.mock.calls.find(
      ([command]) => command === "execute_roots"
    ) as [string, unknown];
    expect(args).toMatchObject({
      method: "automatic",
      writeCheck: "spot",
      logObfuscation: "none",
    });
  });

  it("sends the policy to the browser flow without any running-browser override flag", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    // Browser-only selection: the vault holds no file targets.
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [],
        });
      }
      if (command === "validate_targets") return Promise.resolve([]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "execute_roots") return Promise.resolve({ roots: [] });
      if (command === "shred_browser_data") {
        return Promise.resolve({ roots: [] });
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Clean Selected Browser Data (1 profile)" })
    );
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "shred_browser_data",
        expect.anything()
      )
    );
    const [, args] = invokeMock.mock.calls.find(
      ([command]) => command === "shred_browser_data"
    ) as [string, unknown];
    expect(args).toEqual({
      request: {
        browser_id: "chrome",
        browser_name: "Chrome",
        profile_path: "C:\\chrome\\default",
        data_types: ["cache", "cookies", "history", "passwords"],
        method: "automatic",
        write_check: "spot",
      },
      protectSystemFiles: true,
    });
    expect(JSON.stringify(args)).not.toContain("explicit_consent");
  });

  it("skips the browser running-state check for file-only deletion", async () => {
    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(invokeMock).not.toHaveBeenCalledWith(
      "check_browser_running_states",
      expect.anything()
    );
    expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything());
  });

  it("reviews deletion before showing confirmation with targets and selected browsers", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    const review = deferred<Record<string, unknown>>();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "review_deletion") return review.promise;
      if (command === "check_browser_running_states") {
        return Promise.resolve([{ browserId: "chrome", state: "closed" }]);
      }
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" })
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("review_deletion", {
        request: {
          targets: ["C:\\a.txt"],
          browsers: [
            { browser_id: "chrome", profile_paths: ["C:\\chrome\\default"] },
          ],
        },
      })
    );
    expect(
      screen.queryByRole("button", { name: "DELETE" })
    ).not.toBeInTheDocument();

    await act(async () => {
      review.resolve({
        read_only: ["C:\\a.txt"],
        protected: [],
        blocked: [],
        browsers_to_close: [],
        cleanup: { free_space: false, restart_to_finish: false },
        protect_system_files: true,
      });
    });
    expect(
      await screen.findByRole("button", { name: "1 read-only file" })
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeEnabled();
  });

  it("blocks confirming and does not start deletion when review fails", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "review_deletion") {
        return Promise.reject(new Error("review unavailable"));
      }
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file)" })
    );
    expect(await screen.findByText("Deletion check failed.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
  });

  it("blocks executing and shows the check failed state when the pre-execution settings save fails", async () => {
    flushSettingsMock
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("save failed"));
    await renderWithOneFile();

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: /Delete Selected/ })
    );
    const deleteButton = await screen.findByRole("button", { name: "DELETE" });
    expect(deleteButton).toBeEnabled();
    expect(flushSettingsMock).toHaveBeenCalledTimes(1);
    await user.click(deleteButton);

    expect(await screen.findByText("Deletion check failed.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
    expect(flushSettingsMock).toHaveBeenCalledTimes(2);
    expect(invokeMock).not.toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
  });

  it("allows the whole operation when a selected browser is running and names it as closing", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        // Cached state is stale on purpose: the fresh check below decides.
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "review_deletion") {
        return Promise.resolve({
          read_only: [],
          protected: [],
          blocked: [],
          browsers_to_close: [{ browser_id: "chrome", name: "Chrome" }],
          cleanup: { free_space: false, restart_to_finish: false },
          protect_system_files: true,
        });
      }
      if (command === "check_browser_running_states") {
        return Promise.resolve([{ browserId: "chrome", state: "running" }]);
      }
      if (command === "execute_roots") {
        return Promise.resolve({ run_id: "run-roots", roots: [] });
      }
      if (command === "shred_browser_data") {
        return Promise.resolve({ run_id: "run-browser", roots: [] });
      }
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" })
    );
    const deleteButton = await screen.findByRole("button", { name: "DELETE" });
    expect(deleteButton).toBeEnabled();
    expect(
      screen.getByText("Running now and will close: Chrome.")
    ).toBeInTheDocument();
    await user.click(deleteButton);

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(invokeMock).toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).toHaveBeenCalledWith(
      "shred_browser_data",
      expect.anything()
    );
  });

  it("blocks the whole operation before any mutation when browser state is unknown", async () => {
    browserState.browsers = [
      {
        id: "unknown-browser",
        name: "Unknown Browser",
        icon: "",
        // The cached value is deliberately stale. The fresh state below is
        // authoritative and must not be reduced to "closed".
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\unknown-browser\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "check_browser_running_states") {
        return Promise.resolve([
          { browserId: "unknown-browser", state: "unknown" },
        ]);
      }
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" })
    );
    const deleteButton = await screen.findByRole("button", { name: "DELETE" });
    expect(deleteButton).toBeDisabled();
    expect(invokeMock.mock.calls.map(([command]) => command)).toContain(
      "check_browser_running_states"
    );
    expect(
      screen.getByText(
        "KnockKnock could not confirm that Unknown Browser is closed. Browser data deletion is unavailable."
      )
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith(
      "shred_browser_data",
      expect.anything()
    );
  });

  it("still blocks before mutation when the fresh pre-execution check reports unknown", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    let checks = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "check_browser_running_states") {
        checks += 1;
        return Promise.resolve([
          { browserId: "chrome", state: checks === 1 ? "closed" : "unknown" },
        ]);
      }
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" })
    );
    const deleteButton = await screen.findByRole("button", { name: "DELETE" });
    expect(deleteButton).toBeEnabled();
    await user.click(deleteButton);

    await waitFor(() =>
      expect(
        latest.logEntries.some((entry) =>
          entry.message.includes(
            "Could not confirm that the selected browser is closed"
          )
        )
      ).toBe(true)
    );
    expect(invokeMock).not.toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith(
      "shred_browser_data",
      expect.anything()
    );
  });

  it("allows browser cleanup when the fresh check reports the selected browser closed", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [],
        });
      }
      if (command === "validate_targets") return Promise.resolve([]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "check_browser_running_states") {
        return Promise.resolve([{ browserId: "chrome", state: "closed" }]);
      }
      if (command === "shred_browser_data") {
        return Promise.resolve({ roots: [rootResult("may_be_recoverable")] });
      }
      if (command === "is_shred_operation_cancelled") {
        return Promise.resolve(false);
      }
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Clean Selected Browser Data (1 profile)" })
    );
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(invokeMock).toHaveBeenCalledWith("check_browser_running_states", {
      requests: [{ browserId: "chrome", profilePaths: ["C:\\chrome\\default"] }],
    });
    expect(invokeMock).toHaveBeenCalledWith(
      "shred_browser_data",
      expect.anything()
    );
    const [, args] = invokeMock.mock.calls.find(
      ([command]) => command === "shred_browser_data"
    ) as [string, unknown];
    expect(JSON.stringify(args)).not.toContain("explicit_consent");
  });

  it("fails closed when the fresh running-state check cannot confirm the browser is closed", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "check_browser_running_states") {
        return Promise.reject(new Error("inspection failed"));
      }
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" })
    );
    const deleteButton = await screen.findByRole("button", { name: "DELETE" });
    expect(deleteButton).toBeDisabled();
    expect(
      screen.getByText(
        "KnockKnock could not confirm that Chrome is closed. Browser data deletion is unavailable."
      )
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith(
      "shred_browser_data",
      expect.anything()
    );
  });

  it("begins once and defers the final notification until browser cleanup completes", async () => {
    const browserCleanup = deferred<{ roots: ReturnType<typeof rootResult>[] }>();
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "begin_shred_operation") return Promise.resolve(undefined);
      if (command === "execute_roots") return Promise.resolve({ roots: [] });
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "shred_browser_data") return browserCleanup.promise;
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("shred_browser_data", expect.anything())
    );
    expect(lifecycleCommands()).toEqual([
      "begin_shred_operation",
      "execute_roots",
      "shred_browser_data",
    ]);
    expect(invokeMock).not.toHaveBeenCalledWith("send_notification", expect.anything());

    browserCleanup.resolve({ roots: [] });

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("send_notification", expect.anything())
    );
    expect(lifecycleCommands()).toEqual([
      "begin_shred_operation",
      "execute_roots",
      "shred_browser_data",
      "send_notification",
    ]);
    expect(
      invokeMock.mock.calls.filter(([command]) => command === "begin_shred_operation")
    ).toHaveLength(1);
  });

  it("queries cancellation status after roots even when Stop was requested and skips browser cleanup", async () => {
    const roots = deferred<{ roots: ReturnType<typeof rootResult>[] }>();
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") return roots.promise;
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything()));

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Stop Processing" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("cancel_shred"));
    roots.resolve({ roots: [rootResult("may_be_recoverable")] });

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("is_shred_operation_cancelled")
    );
    expect(invokeMock).not.toHaveBeenCalledWith("shred_browser_data", expect.anything());
  });

  it("queries cancellation status after each browser profile and skips later profiles after Stop", async () => {
    const statusAfterFirstProfile = deferred<boolean>();
    let statusCalls = 0;
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
          {
            id: "p2",
            name: "Profile 2",
            path: "C:\\chrome\\profile-2",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [],
        });
      }
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [],
        });
      }
      if (command === "validate_targets") return Promise.resolve([]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "shred_browser_data") return Promise.resolve({ roots: [rootResult("may_be_recoverable")] });
      if (command === "is_shred_operation_cancelled") {
        statusCalls += 1;
        return statusCalls === 1 ? statusAfterFirstProfile.promise : Promise.resolve(false);
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Clean Selected Browser Data (2 profiles)" })
    );
    await user.click(await screen.findByRole("button", { name: "DELETE" }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("is_shred_operation_cancelled")
    );

    await user.click(screen.getByRole("button", { name: "Stop Processing" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("cancel_shred"));
    statusAfterFirstProfile.resolve(false);

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(
      invokeMock.mock.calls.filter(([command]) => command === "shred_browser_data")
    ).toHaveLength(1);
  });

  it("does not start browser cleanup when the root cancellation status query fails", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") return Promise.resolve({ roots: [rootResult("may_be_recoverable")] });
      if (command === "is_shred_operation_cancelled") {
        return Promise.reject(new Error("status unavailable"));
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(invokeMock).not.toHaveBeenCalledWith("shred_browser_data", expect.anything());
  });

  it("applies completed roots before reporting a rejected root cancellation status query", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") {
        const root = (args as { request: { roots: Array<{ target_id: string; path: string; kind: "file" }> } })
          .request.roots[0];
        return Promise.resolve({
          roots: [
            {
              ...rootResult("may_be_recoverable"),
              target_id: root.target_id,
              requested_path: root.path,
              kind: root.kind,
            },
          ],
        });
      }
      if (command === "is_shred_operation_cancelled") {
        return Promise.reject(new Error("status unavailable"));
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" }));
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(latest.files).toHaveLength(1);
    expect(latest.files[0].root_result?.status).toBe("may_be_recoverable");
    expect(
      latest.logEntries.some((entry) => entry.message.includes("status unavailable"))
    ).toBe(true);
    expect(invokeMock).not.toHaveBeenCalledWith("shred_browser_data", expect.anything());
  });

  it("rechecks cancellation after applying roots before starting browser cleanup", async () => {
    const rootSave = deferred<void>();
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") {
        const root = (args as { request: { roots: Array<{ target_id: string; path: string; kind: "file" }> } })
          .request.roots[0];
        return Promise.resolve({
          roots: [
            {
              ...rootResult("may_be_recoverable"),
              target_id: root.target_id,
              requested_path: root.path,
              kind: root.kind,
            },
          ],
        });
      }
      if (command === "save_vault") return rootSave.promise;
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Delete Selected (1 file + 1 profile)" }));
    await user.click(await screen.findByRole("button", { name: "DELETE" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("save_vault", expect.anything()));

    await user.click(screen.getByRole("button", { name: "Stop Processing" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("cancel_shred"));
    rootSave.resolve();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(invokeMock).not.toHaveBeenCalledWith("shred_browser_data", expect.anything());
  });

  it.each([false, true])(
    "finishes the run when the saved list cannot be updated (Stop: %s)",
    async (stop) => {
      const resultSave = deferred<void>();
      let executed = false;
      let failingSaves = 0;
      browserState.browsers = [
        {
          id: "chrome",
          name: "Chrome",
          icon: "",
          isRunning: false,
          profiles: [
            {
              id: "p1",
              name: "Default",
              path: "C:\\chrome\\default",
              size: 1,
              selected: true,
            },
          ],
        },
      ];
      invokeMock.mockImplementation((command: string, args?: unknown) => {
        if (command === "vault_exists") return Promise.resolve(true);
        if (command === "load_vault") {
          return Promise.resolve({
            source_schema: "v2",
            migration_required: false,
            targets: [target("C:\\a.txt")],
          });
        }
        if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
        if (command === "is_pin_enabled") return Promise.resolve(false);
        if (command === "get_all_drive_info") return Promise.resolve([]);
        if (command === "execute_roots") {
          const [root] = (args as { request: { roots: Array<{ target_id: string }> } })
            .request.roots;
          executed = true;
          return Promise.resolve({
            roots: [{ ...rootResult("overwritten"), target_id: root!.target_id }],
          });
        }
        if (command === "shred_browser_data") {
          return Promise.resolve({ roots: [rootResult("overwritten")] });
        }
        // The save of the deletion results fails.
        if (command === "save_vault" && executed) {
          failingSaves += 1;
          return resultSave.promise;
        }
        if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
        if (command === "check_browser_running_states") return Promise.resolve([]);
        return Promise.resolve(undefined);
      });

      render(
        <ShredProvider>
          <ShredSection />
          <Probe />
        </ShredProvider>
      );
      await act(async () => {
        await latest.loadVault("pin");
      });
      const user = userEvent.setup();
      await user.click(screen.getByRole("button", { name: /Delete Selected/ }));
      await user.click(await screen.findByRole("button", { name: "DELETE" }));
      await waitFor(() => expect(failingSaves).toBe(1));
      if (stop) {
        await user.click(screen.getByRole("button", { name: "Stop Processing" }));
        await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("cancel_shred"));
      }
      await act(async () => resultSave.reject(new Error("disk full")));
      await waitFor(() => expect(latest.isShredding).toBe(false));

      const messages = latest.logEntries.map((entry) => entry.message);
      expect(
        messages.filter((message) => /saved list/i.test(message))
      ).toEqual([
        "The saved list was not updated. Deleted items may still be listed at the next start.",
      ]);
      expect(messages.join("\n")).not.toContain("terminated unexpectedly");
      expect(messages).toContain(
        stop
          ? "Stopped: 1 removed, 0 failed, 0 not started; 0 browser profiles completed, 0 failed, 0 cancelled"
          : "Completed with warnings: 1 removed, 0 failed, 0 not started; 1 browser profiles completed, 0 failed, 0 cancelled"
      );
      expect(
        invokeMock.mock.calls.filter(([command]) => command === "shred_browser_data")
      ).toHaveLength(stop ? 0 : 1);
      expect(invokeMock).toHaveBeenCalledWith(
        "send_notification",
        expect.objectContaining({
          title: stop ? "Deletion Stopped" : "Deletion Completed with Warnings",
        })
      );
    }
  );

  it("keeps Stop effective while the vault flush is pending because the shared operation starts first", async () => {
    const vaultSave = deferred<void>();
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "save_vault") return vaultSave.promise;
      if (command === "is_shred_operation_cancelled") return Promise.resolve(true);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("save_vault", expect.anything()));
    await confirmDeletion();
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("begin_shred_operation"));

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Stop Processing" }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("cancel_shred"));
    vaultSave.resolve();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    const beginIndex = invokeMock.mock.calls.findIndex(
      ([command]) => command === "begin_shred_operation"
    );
    const cancelIndex = invokeMock.mock.calls.findIndex(([command]) => command === "cancel_shred");
    expect(beginIndex).toBeLessThan(cancelIndex);
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
  });

  it("runs browser-only cleanup without execute_roots and sends one final notification", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({ source_schema: "v2", migration_required: false, targets: [] });
      }
      if (command === "validate_targets") return Promise.resolve([]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "shred_browser_data") return Promise.resolve({ roots: [rootResult("may_be_recoverable")] });
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Clean Selected Browser Data (1 profile)" })
    );
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(invokeMock).not.toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(
      invokeMock.mock.calls.filter(([command]) => command === "send_notification")
    ).toHaveLength(1);
  });

  it("sends one final notification for file-only cleanup", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") return Promise.resolve({ roots: [rootResult("may_be_recoverable")] });
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(
      invokeMock.mock.calls.filter(([command]) => command === "send_notification")
    ).toHaveLength(1);
  });

  it("logs lifecycle progress without synthetic pass numbers", async () => {
    const roots = deferred<{ roots: ReturnType<typeof rootResult>[] }>();
    let progressListener: ((event: { payload: ProgressEvent }) => void) | undefined;
    listenMock.mockImplementation(
      async (
        eventName: string,
        callback: (event: { payload: ProgressEvent }) => void
      ) => {
        if (eventName === "shred-progress") progressListener = callback;
        return () => {};
      }
    );
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") return roots.promise;
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();
    await waitFor(() => expect(progressListener).toBeDefined());

    const progressEvent = (
      status: ProgressEvent["status"],
      current_pass: number,
      total_passes: number
    ): { payload: ProgressEvent } => ({
      payload: {
        file_path: "C:\\a.txt",
        file_size: 1,
        bytes_written: 0,
        current_pass,
        total_passes,
        speed_bytes_per_sec: 0,
        estimated_time_remaining_secs: 0,
        status,
      },
    });

    act(() => {
      progressListener?.(progressEvent({ type: "Shredding" }, 0, 0));
      progressListener?.(progressEvent({ type: "Shredding" }, 1, 1));
      progressListener?.(progressEvent({ type: "Shredding" }, 2, 3));
      progressListener?.(progressEvent({ type: "Complete" }, 0, 0));
      progressListener?.(progressEvent({ type: "Complete" }, 1, 1));
      progressListener?.(progressEvent({ type: "Complete" }, 3, 3));
      progressListener?.(progressEvent({ type: "Warning", message: "w1" }, 2, 3));
      progressListener?.(progressEvent({ type: "Error", message: "e1" }, 2, 3));
    });

    const messages = latest.logEntries.map((entry) => entry.message);
    expect(messages).toContain("[C:\\a.txt] Shredding");
    expect(messages).toContain("[C:\\a.txt] Shredding (pass 1/1)");
    expect(messages).toContain("[C:\\a.txt] Shredding (pass 2/3)");
    expect(messages).toContain("[C:\\a.txt] Contents processed");
    expect(messages).toContain("[C:\\a.txt] warning: w1");
    expect(messages).toContain("[C:\\a.txt] error: e1");
    expect(messages).not.toContain(expect.stringContaining("pass 0/0"));
    // Realistic backend completion events (Automatic 1/1, Legacy 3/3) must
    // not render a pass suffix.
    expect(messages).not.toContain("[C:\\a.txt] Contents processed (pass 1/1)");
    expect(messages).not.toContain("[C:\\a.txt] Contents processed (pass 3/3)");
    // Error/Warning entries never receive synthetic pass suffixes.
    expect(messages).not.toContain(expect.stringContaining("warning: w1 (pass"));
    expect(messages).not.toContain(expect.stringContaining("error: e1 (pass"));

    await act(async () => {
      roots.resolve({ roots: [] });
      await Promise.resolve();
    });
  });

  it("records a rejected root command as an operation failure without starting browser cleanup", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") return Promise.reject(new Error("backend unavailable"));
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    const errors = latest.logEntries.filter((entry) => entry.level === "error");
    expect(errors).toHaveLength(1);
    expect(errors[0].message).toContain("Deletion terminated unexpectedly");
    expect(errors[0].message).toContain("backend unavailable");
    expect(invokeMock).not.toHaveBeenCalledWith("shred_browser_data", expect.anything());
    expect(latest.files.every((file) => file.status === "pending")).toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("send_notification", {
      title: "Deletion Failed",
      body: expect.stringContaining("backend unavailable"),
    });
    expect(invokeMock).not.toHaveBeenCalledWith("send_notification", {
      title: "Deletion Complete",
      body: expect.anything(),
    });
  });
  it("counts removed, failed and not started roots in the summary", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") {
        return Promise.resolve({
          run_id: "run",
          roots: [
            rootResult("may_be_recoverable"),
            rootResult("failed"),
            rootResult("not_started"),
          ],
        });
      }
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();

    await waitFor(() =>
      expect(
        latest.logEntries.map((entry) => entry.message)
      ).toContain("Stopped: 1 removed, 1 failed, 1 not started")
    );
  });

  it("counts a partly processed item as stopped, not as not started", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") return Promise.resolve([metadata("C:\\a.txt")]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "execute_roots") {
        return Promise.resolve({
          run_id: "run",
          roots: [{ ...rootResult("not_started"), files_overwritten: 1 }],
        });
      }
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });

    await renderWithOneFile();
    await confirmDeletion();

    const summary = "0 removed, 0 failed, 0 not started, 1 stopped";
    await waitFor(() =>
      expect(
        latest.logEntries.map((entry) => entry.message)
      ).toContain(`Stopped: ${summary}`)
    );
    expect(invokeMock).toHaveBeenCalledWith("send_notification", {
      title: "Deletion Stopped",
      body: summary,
    });
  });

  it("retries failed and not started targets with the normal confirmation and shows them running", async () => {
    const secondRun = deferred<{ run_id: string; roots: ReturnType<typeof rootResult>[] }>();
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      void args;
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [
            target("C:\\a.txt"),
            target("C:\\b.txt"),
            target("C:\\c.txt"),
            target("C:\\d.txt"),
          ],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([
          metadata("C:\\a.txt"),
          metadata("C:\\b.txt"),
          metadata("C:\\c.txt"),
          {
            path: "C:\\d.txt",
            kind: "file" as const,
            availability: "blocked" as const,
            reason: "blocked",
            name: "C:\\d.txt",
            size: 1,
          },
        ]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "execute_roots") return secondRun.promise;
      return Promise.resolve(undefined);
    });
    render(
      <ShredProvider>
        <ShredSection />
        <FileRows />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const files = latest.files;
    const idFor = (path: string) =>
      files.find((file) => file.path === path)!.id;
    await act(async () => {
      await latest.applyRootResults([
        {
          ...rootResult("failed"),
          target_id: idFor("C:\\a.txt"),
          requested_path: "C:\\a.txt",
        },
        {
          ...rootResult("not_started"),
          target_id: idFor("C:\\b.txt"),
          requested_path: "C:\\b.txt",
        },
        {
          ...rootResult("overwritten"),
          target_id: idFor("C:\\c.txt"),
          requested_path: "C:\\c.txt",
        },
      ]);
    });

    expect(
      screen.getByRole("button", { name: "Delete Selected (2 files)" })
    ).toBeInTheDocument();
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (2 files)" })
    );
    expect(await screen.findByText("2 files")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "DELETE" }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything())
    );
    const executeCall = invokeMock.mock.calls.find(
      ([command]) => command === "execute_roots"
    ) as [string, { request: { roots: Array<{ target_id: string; path: string; kind: string }> } }];
    expect(executeCall[1].request.roots).toEqual([
      { target_id: idFor("C:\\a.txt"), path: "C:\\a.txt", kind: "file" },
      { target_id: idFor("C:\\b.txt"), path: "C:\\b.txt", kind: "file" },
    ]);

    const during = latest.files;
    for (const path of ["C:\\a.txt", "C:\\b.txt"]) {
      const file = during.find((candidate) => candidate.path === path)!;
      expect(file.status).toBe("shredding");
      expect(file.root_result).toBeUndefined();
    }
    expect(screen.getAllByRole("img", { name: "Shredding" })).toHaveLength(2);
    expect(screen.queryByRole("img", { name: "Failed" })).not.toBeInTheDocument();
    expect(
      screen.queryByRole("img", { name: "Not started" })
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("img", { name: "Overwritten" })
    ).toBeInTheDocument();

    await act(async () => {
      secondRun.resolve({
        run_id: "run-2",
        roots: [
          {
            ...rootResult("overwritten"),
            target_id: idFor("C:\\a.txt"),
            requested_path: "C:\\a.txt",
          },
          {
            ...rootResult("may_be_recoverable"),
            target_id: idFor("C:\\b.txt"),
            requested_path: "C:\\b.txt",
          },
        ],
      });
    });
    await waitFor(() => expect(latest.isShredding).toBe(false));
    const after = latest.files;
    expect(
      after.find((file) => file.path === "C:\\a.txt")?.root_result?.status
    ).toBe("overwritten");
    expect(
      after.find((file) => file.path === "C:\\b.txt")?.root_result?.status
    ).toBe("may_be_recoverable");
    expect(
      after.find((file) => file.path === "C:\\a.txt")?.status
    ).toBe("done");
    expect(
      after.find((file) => file.path === "C:\\b.txt")?.status
    ).toBe("done");
    expect(screen.queryByRole("img", { name: "Shredding" })).not.toBeInTheDocument();
    expect(screen.getAllByRole("img", { name: "Overwritten" })).toHaveLength(2);
    expect(
      screen.getByRole("img", { name: "Deleted, may be recoverable" })
    ).toBeInTheDocument();
    await waitFor(() => {
      const saves = invokeMock.mock.calls.filter(
        ([command]) => command === "save_vault"
      );
      const last = saves[saves.length - 1];
      expect(last?.[1]).toEqual({
        targets: [{ path: "C:\\d.txt", kind: "file" }],
        pin: "pin",
      });
    });
  });

  it("returns a retried row to pending without an old result when the run throws", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "check_browser_running_states") return Promise.resolve([]);
      if (command === "execute_roots") {
        return Promise.reject(new Error("backend unavailable"));
      }
      return Promise.resolve(undefined);
    });
    render(
      <ShredProvider>
        <ShredSection />
        <FileRows />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const files = latest.files;
    await act(async () => {
      await latest.applyRootResults([
        {
          ...rootResult("failed"),
          target_id: files[0].id,
          requested_path: "C:\\a.txt",
        },
      ]);
    });
    expect(latest.files[0].root_result?.status).toBe("failed");

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file)" })
    );
    await user.click(await screen.findByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(latest.files[0].status).toBe("pending");
    expect(latest.files[0].root_result).toBeUndefined();
    expect(latest.files[0].error).toBeUndefined();
    expect(screen.getByRole("img", { name: "Pending" })).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Failed" })).not.toBeInTheDocument();
    expect(
      latest.logEntries.some((entry) =>
        entry.message.includes("Deletion terminated unexpectedly")
      )
    ).toBe(true);
  });
});

describe("ShredSection free-space cleanup", () => {
  const ORIGINAL_UA = window.navigator.userAgent;
  const LINUX_UA =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko)";
  const WINDOWS_UA =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko)";

  function setPlatform(ua: string) {
    Object.defineProperty(window.navigator, "userAgent", {
      value: ua,
      configurable: true,
    });
  }

  function commandMock(runCleanup: () => Promise<unknown>) {
    return (command: string, args?: unknown) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "review_deletion") {
        return Promise.resolve({
          read_only: [],
          protected: [],
          blocked: [],
          browsers_to_close: [],
          cleanup: { free_space: true, restart_to_finish: false },
          protect_system_files: true,
        });
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      if (command === "execute_roots") {
        const root = (
          args as {
            request: {
              roots: Array<{
                target_id: string;
                path: string;
                kind: "file";
              }>;
            };
          }
        ).request.roots[0];
        return Promise.resolve({
          run_id: "run-1",
          roots: [
            {
              ...rootResult("may_be_recoverable"),
              target_id: root.target_id,
              requested_path: root.path,
              kind: root.kind,
            },
          ],
        });
      }
      if (command === "is_shred_operation_cancelled") {
        return Promise.resolve(false);
      }
      if (command === "shred_browser_data") {
        return Promise.resolve({ run_id: "run-browser", roots: [] });
      }
      if (command === "run_cleanup") return runCleanup();
      return Promise.resolve(undefined);
    };
  }

  beforeEach(() => {
    setPlatform(LINUX_UA);
    invokeMock.mockReset();
    listenMock.mockReset();
    flushSettingsMock.mockReset();
    flushSettingsMock.mockResolvedValue(undefined);
    listenMock.mockResolvedValue(() => {});
    browserState.browsers = [];
    browserState.rescanBrowsers.mockReset();
    browserState.rescanBrowsers.mockResolvedValue(undefined);
    invokeMock.mockImplementation(
      commandMock(() =>
        Promise.resolve([{ volume: "C:", status: "done", detail: "" }])
      )
    );
  });

  afterEach(() => {
    setPlatform(ORIGINAL_UA);
  });

  async function renderReadyWithCleanupBox() {
    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file)" })
    );
    await screen.findByRole("checkbox", { name: "Clear all free space on this disk" });
    return user;
  }

  it("never calls run_cleanup when the box is left unticked", async () => {
    const user = await renderReadyWithCleanupBox();
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    await waitFor(() =>
      expect(latest.files[0].root_result?.status).toBe("may_be_recoverable")
    );
    expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith(
      "run_cleanup",
      expect.anything()
    );
  });

  it("runs cleanup with the run id after a ticked box and shows its outcome separately", async () => {
    const user = await renderReadyWithCleanupBox();
    await user.click(
      screen.getByRole("checkbox", { name: "Clear all free space on this disk" })
    );
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("run_cleanup", {
        request: { run_ids: ["run-1"] },
      })
    );
    await waitFor(() => expect(latest.isShredding).toBe(false));

    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands.indexOf("execute_roots")).toBeLessThan(
      commands.indexOf("run_cleanup")
    );
    expect(latest.files[0].status).toBe("done");
    expect(latest.files[0].root_result?.status).toBe("may_be_recoverable");
    const messages = latest.logEntries.map((entry) => entry.message);
    expect(messages).toContain("Complete: 1 removed, 0 failed, 0 not started");
    expect(messages).toContain("C: Free space was trimmed");
    expect(invokeMock).toHaveBeenCalledWith("send_notification", {
      title: "Deletion Complete",
      body: "1 removed, 0 failed, 0 not started",
    });
    const status = screen.getByRole("status", { name: "Free-space cleanup" });
    expect(status).toHaveTextContent("C: Free space was trimmed");
  });

  it("passes every run id of the confirmation to one cleanup call", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", {
        name: "Delete Selected (1 file + 1 profile)",
      })
    );
    await screen.findByRole("checkbox", { name: "Clear all free space on this disk" });
    await user.click(
      screen.getByRole("checkbox", { name: "Clear all free space on this disk" })
    );
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("run_cleanup", {
        request: { run_ids: ["run-1", "run-browser"] },
      })
    );
    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(
      invokeMock.mock.calls.filter(([command]) => command === "run_cleanup")
    ).toHaveLength(1);
  });

  it("offers and runs cleanup for a browser-only deletion", async () => {
    browserState.browsers = [
      {
        id: "chrome",
        name: "Chrome",
        icon: "",
        isRunning: false,
        profiles: [
          {
            id: "p1",
            name: "Default",
            path: "C:\\chrome\\default",
            size: 1,
            selected: true,
          },
        ],
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [],
        });
      }
      if (command === "validate_targets") return Promise.resolve([]);
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "review_deletion") {
        return Promise.resolve({
          read_only: [],
          protected: [],
          blocked: [],
          browsers_to_close: [],
          cleanup: { free_space: true, restart_to_finish: false },
          protect_system_files: true,
        });
      }
      if (command === "check_browser_running_states") {
        return Promise.resolve([{ browserId: "chrome", state: "closed" }]);
      }
      if (command === "shred_browser_data") {
        return Promise.resolve({ run_id: "run-browser", roots: [] });
      }
      if (command === "is_shred_operation_cancelled") {
        return Promise.resolve(false);
      }
      if (command === "run_cleanup") {
        return Promise.resolve([{ volume: "C:", status: "done", detail: "" }]);
      }
      return Promise.resolve(undefined);
    });
    render(
      <ShredProvider>
        <ShredSection />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", {
        name: "Clean Selected Browser Data (1 profile)",
      })
    );
    await screen.findByRole("checkbox", { name: "Clear all free space on this disk" });
    await user.click(
      screen.getByRole("checkbox", { name: "Clear all free space on this disk" })
    );
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("run_cleanup", {
        request: { run_ids: ["run-browser"] },
      })
    );
    await waitFor(() => expect(latest.isShredding).toBe(false));
  });

  it("leaves deletion results unchanged when cleanup fails", async () => {
    invokeMock.mockImplementation(
      commandMock(() => Promise.reject(new Error("trim unavailable")))
    );
    const user = await renderReadyWithCleanupBox();
    await user.click(
      screen.getByRole("checkbox", { name: "Clear all free space on this disk" })
    );
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("run_cleanup", expect.anything())
    );
    await waitFor(() => expect(latest.isShredding).toBe(false));

    expect(latest.files[0].status).toBe("done");
    expect(latest.files[0].root_result?.status).toBe("may_be_recoverable");
    const messages = latest.logEntries.map((entry) => entry.message);
    expect(messages).toContain("Complete: 1 removed, 0 failed, 0 not started");
    expect(messages).toContain(
      "Free-space cleanup failed: Error: trim unavailable"
    );
    expect(messages).not.toContain(
      "Deletion terminated unexpectedly. Technical detail: Error: trim unavailable"
    );
    expect(invokeMock).toHaveBeenCalledWith("send_notification", {
      title: "Deletion Complete",
      body: "1 removed, 0 failed, 0 not started",
    });
    expect(
      invokeMock.mock.calls.filter(([command]) => command === "send_notification")
    ).toHaveLength(1);
    expect(
      screen.getByRole("status", { name: "Free-space cleanup" })
    ).toHaveTextContent("Free-space cleanup failed");
  });

  it("says on Windows that Windows does not confirm whether it worked", async () => {
    setPlatform(WINDOWS_UA);
    invokeMock.mockImplementation(
      commandMock(() =>
        Promise.resolve([{ volume: "C:", status: "not_checked", detail: "" }])
      )
    );
    const user = await renderReadyWithCleanupBox();
    await user.click(
      screen.getByRole("checkbox", { name: "Clear all free space on this disk" })
    );
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    await waitFor(() =>
      expect(
        screen.getByRole("status", { name: "Free-space cleanup" })
      ).toHaveTextContent("C: Windows does not confirm whether it worked")
    );
    expect(
      latest.logEntries.map((entry) => entry.message)
    ).toContain("C: Windows does not confirm whether it worked");
  });
});

describe("ShredSection deletes only what was reviewed", () => {
  const chrome = () => [
    {
      id: "chrome",
      name: "Chrome",
      icon: "",
      isRunning: false,
      profiles: [
        {
          id: "p1",
          name: "Default",
          path: "C:\\chrome\\default",
          size: 1,
          selected: true,
        },
      ],
    },
  ];

  /** Commands answered by default; a test may hold one of them back. */
  function answer(
    overrides: Record<string, (args?: unknown) => Promise<unknown>> = {},
    options: { pin?: boolean; protect?: boolean; cleanup?: boolean } = {}
  ) {
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (overrides[command]) return overrides[command](args);
      if (command === "vault_exists") return Promise.resolve(true);
      if (command === "load_vault") {
        return Promise.resolve({
          source_schema: "v2",
          migration_required: false,
          targets: [target("C:\\a.txt")],
        });
      }
      if (command === "validate_targets") {
        return Promise.resolve([metadata("C:\\a.txt")]);
      }
      if (command === "is_pin_enabled") {
        return Promise.resolve(options.pin ?? false);
      }
      if (command === "verify_pin") return Promise.resolve(true);
      if (command === "get_lockout_remaining") return Promise.resolve(0);
      if (command === "get_all_drive_info") return Promise.resolve([]);
      if (command === "review_deletion") {
        return Promise.resolve({
          read_only: [],
          protected: [],
          blocked: [],
          browsers_to_close: [],
          cleanup: {
            free_space: options.cleanup ?? false,
            restart_to_finish: false,
          },
          protect_system_files: options.protect ?? true,
        });
      }
      if (command === "execute_roots") {
        return Promise.resolve({ run_id: "run-1", roots: [] });
      }
      if (command === "shred_browser_data") {
        return Promise.resolve({ run_id: "run-browser", roots: [] });
      }
      if (command === "is_shred_operation_cancelled") {
        return Promise.resolve(false);
      }
      if (command === "check_browser_running_states") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
  }

  let trayRequest: (() => void) | null = null;

  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    flushSettingsMock.mockReset();
    flushSettingsMock.mockResolvedValue(undefined);
    trayRequest = null;
    listenMock.mockImplementation((event: string, handler: () => void) => {
      if (event === "quick-shred-request") trayRequest = handler;
      return Promise.resolve(() => {});
    });
    browserState.browsers = [];
    browserState.rescanBrowsers.mockReset();
    answer();
  });

  async function renderWithTwoFiles() {
    const view = render(
      <ShredProvider>
        <ShredSection />
        <FileDropZone />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      await latest.loadVault("pin");
    });
    await act(async () => {
      latest.addFiles([readyFile("C:\\b.txt")]);
    });
    return view;
  }

  const add = (path: string) =>
    act(async () => {
      latest.addFiles([readyFile(path)]);
    });

  const remove = (path: string) =>
    act(async () => {
      latest.removeFile(latest.files.find((file) => file.path === path)!.id);
    });

  async function openDialog() {
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /Delete Selected/ }));
    await screen.findByRole("button", { name: "DELETE" });
    return user;
  }

  const pressDelete = () =>
    userEvent.setup().click(screen.getByRole("button", { name: "DELETE" }));

  async function executedPaths(): Promise<string[]> {
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything())
    );
    await waitFor(() => expect(latest.isShredding).toBe(false));
    const [, args] = invokeMock.mock.calls.find(
      ([command]) => command === "execute_roots"
    ) as [string, { request: { roots: Array<{ path: string }> } }];
    return args.request.roots.map((root) => root.path);
  }

  const reviewedTwo = ["C:\\a.txt", "C:\\b.txt"];

  const expectStillPending = (path: string) =>
    expect(latest.files.find((file) => file.path === path)?.status).toBe(
      "pending"
    );

  const logged = () => latest.logEntries.map((entry) => entry.message);

  const expectReviewed = (paths: string[]) =>
    expect(invokeMock).toHaveBeenLastCalledWith("review_deletion", {
      request: { targets: paths, browsers: [] },
    });

  async function enterPin() {
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText("PIN"), "123456");
    await user.keyboard("{Enter}");
  }

  it("leaves an item added while the dialog is open", async () => {
    await renderWithTwoFiles();
    await openDialog();
    await add("C:\\late.txt");

    expect(screen.getByText("2 files")).toBeInTheDocument();
    await pressDelete();

    expect(await executedPaths()).toEqual(reviewedTwo);
    expectStillPending("C:\\late.txt");
    expect(logged()).toContain(
      "Processing 2 file(s), 0 folder(s), and 0 browser profile(s)..."
    );
  });

  it("reviews the current list when the PIN prompt closes", async () => {
    answer({}, { pin: true });
    await renderWithTwoFiles();
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /Delete Selected/ }));
    await screen.findByLabelText("PIN");
    await add("C:\\during-pin.txt");
    await enterPin();

    expect(await screen.findByText("3 files")).toBeInTheDocument();
    expectReviewed([...reviewedTwo, "C:\\during-pin.txt"]);
    await pressDelete();
    expect(await executedPaths()).toEqual([
      ...reviewedTwo,
      "C:\\during-pin.txt",
    ]);
  });

  it("reviews the current list when the tray request waits for the PIN", async () => {
    answer({}, { pin: true });
    await renderWithTwoFiles();
    await act(async () => {
      trayRequest!();
    });
    await screen.findByLabelText("PIN");
    await add("C:\\during-pin.txt");
    await enterPin();

    expect(await screen.findByText("3 files")).toBeInTheDocument();
    expectReviewed([...reviewedTwo, "C:\\during-pin.txt"]);
  });

  it("freezes the list for a tray request as for the button", async () => {
    await renderWithTwoFiles();
    await act(async () => {
      trayRequest!();
    });
    await screen.findByRole("button", { name: "DELETE" });
    await add("C:\\late.txt");
    await pressDelete();

    expect(await executedPaths()).toEqual(reviewedTwo);
  });

  it.each(["flushSettings", "begin_shred_operation", "save_vault", "listen"])(
    "leaves an item added while %s is pending after DELETE",
    async (stage) => {
      const held = deferred<undefined>();
      let holding = false;
      await renderWithTwoFiles();
      await openDialog();
      await waitFor(() => expect(latest.vaultState).toBe("clean"));
      if (stage === "flushSettings") {
        flushSettingsMock.mockImplementation(() => {
          holding = true;
          return held.promise;
        });
      } else if (stage === "listen") {
        listenMock.mockImplementation(async (event: string) => {
          if (event === "shred-progress") {
            holding = true;
            await held.promise;
          }
          return () => {};
        });
      } else {
        answer({
          [stage]: () => {
            holding = true;
            return held.promise;
          },
        });
      }
      if (stage === "save_vault") {
        // The pre-execution flush only writes when something changed.
        await add("C:\\b2.txt");
        await waitFor(() => expect(holding).toBe(true));
      }
      await pressDelete();
      await waitFor(() => expect(holding).toBe(true));
      await add("C:\\late.txt");
      await act(async () => {
        held.resolve(undefined);
      });

      expect(await executedPaths()).toEqual(reviewedTwo);
      expectStillPending("C:\\late.txt");
    }
  );

  it("leaves an item added while the browser state is being checked", async () => {
    browserState.browsers = chrome();
    const held = deferred<never[]>();
    await renderWithTwoFiles();
    await openDialog();
    answer({ check_browser_running_states: () => held.promise });
    await pressDelete();
    await add("C:\\late.txt");
    await act(async () => {
      held.resolve([]);
    });

    expect(await executedPaths()).toEqual(reviewedTwo);
    expectStillPending("C:\\late.txt");
  });

  it.each(["before DELETE", "after DELETE"])(
    "leaves a path whose validation ends %s",
    async (when) => {
      const validation = deferred<unknown>();
      const session = deferred<undefined>();
      answer({
        validate_paths: () => validation.promise,
        begin_shred_operation: () => session.promise,
      });
      await renderWithTwoFiles();
      await act(async () => {
        dragDrop.handler!({
          payload: { type: "drop", paths: ["C:\\dropped.txt"] },
        });
      });
      await openDialog();
      const arrive = () =>
        act(async () => {
          validation.resolve([[readyFile("C:\\dropped.txt")], []]);
        });
      if (when === "before DELETE") await arrive();
      await pressDelete();
      if (when === "after DELETE") await arrive();
      await act(async () => {
        session.resolve(undefined);
      });

      expect(await executedPaths()).toEqual(reviewedTwo);
      expectStillPending("C:\\dropped.txt");
    }
  );

  it.each(["before DELETE", "after DELETE"])(
    "does not delete an item removed %s",
    async (when) => {
      const session = deferred<undefined>();
      answer({ begin_shred_operation: () => session.promise });
      await renderWithTwoFiles();
      await openDialog();
      if (when === "before DELETE") await remove("C:\\b.txt");
      await pressDelete();
      if (when === "after DELETE") await remove("C:\\b.txt");
      await act(async () => {
        session.resolve(undefined);
      });

      expect(await executedPaths()).toEqual(["C:\\a.txt"]);
      expect(logged()).toContain(
        "Processing 1 file(s), 0 folder(s), and 0 browser profile(s)..."
      );
    }
  );

  it("does not clean a profile deselected after DELETE", async () => {
    browserState.browsers = chrome();
    const session = deferred<undefined>();
    answer({ begin_shred_operation: () => session.promise });
    const view = await renderWithTwoFiles();
    await openDialog();
    await pressDelete();
    const deselected = chrome();
    deselected[0].profiles[0].selected = false;
    browserState.browsers = deselected;
    view.rerender(
      <ShredProvider>
        <ShredSection />
        <FileDropZone />
        <Probe />
      </ShredProvider>
    );
    await act(async () => {
      session.resolve(undefined);
    });

    expect(await executedPaths()).toEqual(reviewedTwo);
    expect(invokeMock).not.toHaveBeenCalledWith(
      "shred_browser_data",
      expect.anything()
    );
  });

  it.each([true, false])(
    "sends the reviewed protection value %s to both commands",
    async (protect) => {
      browserState.browsers = chrome();
      answer({}, { protect });
      await renderWithTwoFiles();
      await openDialog();
      await pressDelete();
      await waitFor(() =>
        expect(invokeMock).toHaveBeenCalledWith(
          "shred_browser_data",
          expect.objectContaining({ protectSystemFiles: protect })
        )
      );
      expect(invokeMock).toHaveBeenCalledWith(
        "execute_roots",
        expect.objectContaining({ protectSystemFiles: protect })
      );
    }
  );

  async function confirmWithCleanup() {
    await renderWithTwoFiles();
    await openDialog();
    await userEvent
      .setup()
      .click(screen.getByRole("checkbox", { name: "Clear all free space on this disk" }));
    await pressDelete();
  }

  const cleanupLine = () =>
    screen.getByRole("status", { name: "Free-space cleanup" }).textContent;

  it("skips the ticked cleanup after Stop and says so", async () => {
    const run = deferred<unknown>();
    answer({ execute_roots: () => run.promise }, { cleanup: true });
    await confirmWithCleanup();
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything())
    );
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Stop Processing" }));
    await act(async () => {
      run.resolve({ run_id: "run-1", roots: [] });
    });
    await waitFor(() => expect(latest.isShredding).toBe(false));

    expect(invokeMock).not.toHaveBeenCalledWith(
      "run_cleanup",
      expect.anything()
    );
    expect(cleanupLine()).toBe("Free-space cleanup skipped");
  });

  // Opening Settings unmounts the section, so Stop reaches another instance
  // than the one that is running the deletion.
  it.each(["listen", "execute_roots"])(
    "starts nothing more after Stop from a remounted section while %s is pending",
    async (stage) => {
      browserState.browsers = chrome();
      const held = deferred<undefined>();
      let holding = false;
      let cancelled = false;
      const hold = async () => {
        holding = true;
        await held.promise;
      };
      answer(
        {
          cancel_shred: async () => {
            cancelled = true;
          },
          is_shred_operation_cancelled: async () => cancelled,
          ...(stage === "execute_roots" && {
            execute_roots: async () => {
              await hold();
              return { run_id: "run-1", roots: [] };
            },
          }),
        },
        { cleanup: true }
      );
      if (stage === "listen") {
        listenMock.mockImplementation(async (event: string) => {
          if (event === "shred-progress") await hold();
          return () => {};
        });
      }
      const app = (shown: boolean) => (
        <ShredProvider>
          {shown && <ShredSection />}
          <Probe />
        </ShredProvider>
      );
      const view = render(app(true));
      await act(async () => {
        await latest.loadVault("pin");
      });
      const user = userEvent.setup();
      await user.click(
        screen.getByRole("button", { name: /^Delete Selected/ })
      );
      await user.click(
        await screen.findByRole("checkbox", { name: "Clear all free space on this disk" })
      );
      await pressDelete();
      await waitFor(() => expect(holding).toBe(true));

      view.rerender(app(false));
      view.rerender(app(true));
      await user.click(screen.getByRole("button", { name: "Stop Processing" }));
      await waitFor(() => expect(cancelled).toBe(true));
      await act(async () => {
        held.resolve(undefined);
      });
      await waitFor(() => expect(latest.isShredding).toBe(false));

      const commands = invokeMock.mock.calls.map(([command]) => command);
      expect(commands).not.toContain("run_cleanup");
      expect(commands).not.toContain("shred_browser_data");
      if (stage === "listen") expect(commands).not.toContain("execute_roots");
    }
  );

  it("does not let a remounted section start a second run over a running one", async () => {
    const run = deferred<unknown>();
    answer({ execute_roots: () => run.promise });
    const app = (shown: boolean) => (
      <ShredProvider>
        {shown && <ShredSection />}
        <Probe />
      </ShredProvider>
    );
    const view = render(app(true));
    await act(async () => {
      await latest.loadVault("pin");
    });
    await openDialog();
    await pressDelete();
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("execute_roots", expect.anything())
    );

    view.rerender(app(false));
    view.rerender(app(true));
    await act(async () => {
      latest.addFiles([readyFile("C:\\b.txt")]);
    });
    await act(async () => {
      trayRequest!();
    });
    await pressDelete();

    const begun = invokeMock.mock.calls.filter(
      ([command]) => command === "begin_shred_operation"
    );
    expect(begun).toHaveLength(1);
    await act(async () => {
      run.resolve({ run_id: "run-1", roots: [] });
    });
  });

  it("still runs the ticked cleanup after a later phase fails", async () => {
    answer(
      {
        is_shred_operation_cancelled: () =>
          Promise.reject(new Error("status unavailable")),
        run_cleanup: () =>
          Promise.resolve([{ volume: "C:", status: "done", detail: "" }]),
      },
      { cleanup: true }
    );
    await confirmWithCleanup();

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("run_cleanup", {
        request: { run_ids: ["run-1"] },
      })
    );
  });

  it.each([
    ["no run was recorded", { roots: [] }],
    ["no drive qualifies", { run_id: "run-1", roots: [] }],
  ])("says so when %s for the ticked cleanup", async (_, report) => {
    answer(
      {
        execute_roots: () => Promise.resolve(report),
        run_cleanup: () => Promise.resolve([]),
      },
      { cleanup: true }
    );
    await confirmWithCleanup();
    await waitFor(() => expect(latest.isShredding).toBe(false));

    expect(cleanupLine()).toBe("Free-space cleanup: nothing to do");
  });

  it("logs why browser data was left", async () => {
    browserState.browsers = chrome();
    const failure = (path: string) => ({
      path,
      reason: "browser_not_closed",
      content_overwritten: false,
      detail: "",
    });
    answer({
      shred_browser_data: () =>
        Promise.resolve({
          run_id: "run-browser",
          roots: ["one", "two"].map((path) => ({
            ...rootResult("failed"),
            failures: [failure(path)],
          })),
        }),
    });
    await renderWithTwoFiles();
    await openDialog();
    await pressDelete();
    await waitFor(() => expect(latest.isShredding).toBe(false));

    expect(
      logged().filter(
        (message) => message === "Chrome: Browser could not be closed (2)"
      )
    ).toHaveLength(1);
  });
});

describe("computeProgressPercent", () => {
  it("combines completed passes with the pass-local fraction (M5)", () => {
    expect(computeProgressPercent(1, 3, 0, 100)).toBe(0);
    expect(computeProgressPercent(2, 3, 50, 100)).toBeCloseTo(50);
    expect(computeProgressPercent(3, 3, 100, 100)).toBe(100);
    expect(computeProgressPercent(2, 2, 100, 100)).toBe(100);
  });

  it("guards invalid pass counts and zero-size files without NaN", () => {
    expect(computeProgressPercent(1, 0, 10, 10)).toBe(0);
    expect(computeProgressPercent(0, 3, 0, 0)).toBe(0);
    expect(computeProgressPercent(1, 3, 0, 0)).toBe(0);
  });

  it("clamps overshoot into 0..=100", () => {
    expect(computeProgressPercent(1, 3, 500, 100)).toBeLessThanOrEqual(100);
    expect(computeProgressPercent(2, 1, 100, 100)).toBe(100);
  });

});
