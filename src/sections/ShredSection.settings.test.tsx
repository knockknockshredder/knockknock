import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BrowserProvider } from "@/contexts/BrowserContext";
import { SettingsProvider } from "@/contexts/SettingsContext";
import { ShredProvider, useShred } from "@/contexts/ShredContext";
import { SettingsSection } from "./SettingsSection";
import { ShredSection } from "./ShredSection";

const { invokeMock, listenMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  listenMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

let latest: ReturnType<typeof useShred>;

function Probe() {
  latest = useShred();
  return null;
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function installInvoke(options: {
  protectSystemFiles: boolean;
  saveSettings: () => Promise<void>;
  reviewDeletion: () => Promise<unknown>;
}) {
  invokeMock.mockImplementation((command: string) => {
    if (command === "get_settings") {
      return Promise.resolve({
        auto_clear_log: false,
        log_obfuscation: "none",
        left_sidebar_width: 33.33,
        right_sidebar_width: 33.33,
        protect_system_files: options.protectSystemFiles,
      });
    }
    if (command === "save_settings") return options.saveSettings();
    if (command === "vault_exists") return Promise.resolve(true);
    if (command === "load_vault") {
      return Promise.resolve({
        source_schema: "v2",
        migration_required: false,
        targets: [{ path: "C:\\a.txt", kind: "file" as const }],
      });
    }
    if (command === "validate_targets") {
      return Promise.resolve([
        {
          path: "C:\\a.txt",
          kind: "file" as const,
          availability: "ready" as const,
          reason: null,
          name: "C:\\a.txt",
          size: 1,
        },
      ]);
    }
    if (command === "is_pin_enabled") return Promise.resolve(false);
    if (command === "has_pin") return Promise.resolve(false);
    if (command === "get_all_drive_info") return Promise.resolve([]);
    if (command === "check_browser_running_states") return Promise.resolve([]);
    if (command === "review_deletion") return options.reviewDeletion();
    return Promise.resolve(undefined);
  });
}

function renderApp() {
  render(
    <SettingsProvider>
      <ShredProvider>
        <BrowserProvider>
          <SettingsSection />
          <ShredSection />
          <Probe />
        </BrowserProvider>
      </ShredProvider>
    </SettingsProvider>
  );
}

describe("protection setting before review", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    listenMock.mockResolvedValue(() => {});
  });

  it("flushes protection on before review_deletion is invoked", async () => {
    const save = deferred<void>();
    const review = deferred<Record<string, unknown>>();
    installInvoke({
      protectSystemFiles: false,
      saveSettings: () => save.promise,
      reviewDeletion: () => review.promise,
    });
    renderApp();

    const toggle = screen.getByRole("switch", {
      name: "Protect system files",
    });
    await waitFor(() => expect(toggle).not.toBeChecked());
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(toggle);
    expect(toggle).toBeChecked();
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file)" })
    );

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("save_settings", {
        settings: {
          auto_clear_log: false,
          log_obfuscation: "none",
          left_sidebar_width: 33.33,
          right_sidebar_width: 33.33,
          protect_system_files: true,
        },
      })
    );
    expect(invokeMock).not.toHaveBeenCalledWith(
      "review_deletion",
      expect.anything()
    );

    await act(async () => {
      save.resolve();
    });
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "review_deletion",
        expect.anything()
      )
    );
    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands.indexOf("save_settings")).toBeLessThan(
      commands.indexOf("review_deletion")
    );

    await act(async () => {
      review.resolve({
        read_only: [],
        protected: [],
        blocked: [],
        browsers_to_close: [],
        cleanup: { free_space: false, restart_to_finish: false },
        protect_system_files: true,
      });
    });
    expect(
      await screen.findByRole("button", { name: "DELETE" })
    ).toBeEnabled();
  });

  it("blocks review and deletion when the protection save fails", async () => {
    const save = deferred<void>();
    installInvoke({
      protectSystemFiles: false,
      saveSettings: () => save.promise,
      reviewDeletion: () =>
        Promise.resolve({
          read_only: [],
          protected: [],
          blocked: [],
          browsers_to_close: [],
          cleanup: { free_space: false, restart_to_finish: false },
          protect_system_files: true,
        }),
    });
    renderApp();

    const toggle = screen.getByRole("switch", {
      name: "Protect system files",
    });
    await waitFor(() => expect(toggle).not.toBeChecked());
    await act(async () => {
      await latest.loadVault("pin");
    });

    const user = userEvent.setup();
    await user.click(toggle);
    await user.click(
      screen.getByRole("button", { name: "Delete Selected (1 file)" })
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "save_settings",
        expect.anything()
      )
    );
    await act(async () => {
      save.reject(new Error("save failed"));
    });

    expect(await screen.findByText("Deletion check failed.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "review_deletion",
      expect.anything()
    );
    expect(invokeMock).not.toHaveBeenCalledWith("begin_shred_operation");
    expect(invokeMock).not.toHaveBeenCalledWith(
      "execute_roots",
      expect.anything()
    );
  });
});
