import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsProvider, useSettings } from "./SettingsContext";

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

function Probe() {
  const settings = useSettings();
  const [flushDone, setFlushDone] = useState(false);
  const [flushFailed, setFlushFailed] = useState(false);
  return (
    <>
      <button type="button" onClick={() => settings.setAutoClearLog(true)}>
        change
      </button>
      <button
        type="button"
        onClick={() => settings.setProtectSystemFiles(false)}
      >
        protect off
      </button>
      <button
        type="button"
        onClick={() => settings.setProtectSystemFiles(true)}
      >
        protect on
      </button>
      <button
        type="button"
        onClick={() => {
          setFlushDone(false);
          setFlushFailed(false);
          void settings
            .flushSettings()
            .then(() => setFlushDone(true))
            .catch(() => setFlushFailed(true));
        }}
      >
        flush
      </button>
      <span data-testid="protect">{String(settings.protectSystemFiles)}</span>
      <span data-testid="flush-done">{String(flushDone)}</span>
      <span data-testid="flush-failed">{String(flushFailed)}</span>
    </>
  );
}

describe("SettingsContext", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_settings") {
        return Promise.resolve({
          auto_clear_log: false,
          log_obfuscation: "none",
          left_sidebar_width: 33.33,
          right_sidebar_width: 33.33,
          protect_system_files: false,
        });
      }
      return Promise.resolve(undefined);
    });
  });

  it("keeps the stored protection setting when saving another setting", async () => {
    const user = userEvent.setup();
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>
    );

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("get_settings")
    );
    await waitFor(() =>
      expect(screen.getByTestId("protect")).toHaveTextContent("false")
    );
    await user.click(screen.getByRole("button", { name: "change" }));

    await waitFor(
      () =>
        expect(invokeMock).toHaveBeenCalledWith("save_settings", {
          settings: {
            auto_clear_log: true,
            log_obfuscation: "none",
            left_sidebar_width: 33.33,
            right_sidebar_width: 33.33,
            protect_system_files: false,
          },
        }),
      { timeout: 2000 }
    );
  });

  it("saves a protection setting change through save_settings", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_settings") {
        return Promise.resolve({
          auto_clear_log: false,
          log_obfuscation: "none",
          left_sidebar_width: 33.33,
          right_sidebar_width: 33.33,
          protect_system_files: true,
        });
      }
      return Promise.resolve(undefined);
    });
    const user = userEvent.setup();
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>
    );

    await waitFor(() =>
      expect(screen.getByTestId("protect")).toHaveTextContent("true")
    );
    await user.click(screen.getByRole("button", { name: "protect off" }));

    await waitFor(
      () =>
        expect(invokeMock).toHaveBeenCalledWith("save_settings", {
          settings: {
            auto_clear_log: false,
            log_obfuscation: "none",
            left_sidebar_width: 33.33,
            right_sidebar_width: 33.33,
            protect_system_files: false,
          },
        }),
      { timeout: 2000 }
    );
  });

  it("defaults protection to on when the stored value is absent", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_settings") {
        return Promise.resolve({
          auto_clear_log: false,
          log_obfuscation: "none",
          left_sidebar_width: 33.33,
          right_sidebar_width: 33.33,
        });
      }
      return Promise.resolve(undefined);
    });
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>
    );

    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("get_settings")
    );
    expect(screen.getByTestId("protect")).toHaveTextContent("true");
  });

  it("flushSettings awaits a save already in flight before resolving", async () => {
    let resolveSave!: () => void;
    const save = new Promise<void>((resolve) => {
      resolveSave = resolve;
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_settings") {
        return Promise.resolve({
          auto_clear_log: false,
          log_obfuscation: "none",
          left_sidebar_width: 33.33,
          right_sidebar_width: 33.33,
          protect_system_files: false,
        });
      }
      if (command === "save_settings") return save;
      return Promise.resolve(undefined);
    });
    const user = userEvent.setup();
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>
    );
    await waitFor(() =>
      expect(screen.getByTestId("protect")).toHaveTextContent("false")
    );

    await user.click(screen.getByRole("button", { name: "protect on" }));
    await waitFor(
      () =>
        expect(invokeMock).toHaveBeenCalledWith("save_settings", {
          settings: {
            auto_clear_log: false,
            log_obfuscation: "none",
            left_sidebar_width: 33.33,
            right_sidebar_width: 33.33,
            protect_system_files: true,
          },
        }),
      { timeout: 2000 }
    );

    await user.click(screen.getByRole("button", { name: "flush" }));
    expect(screen.getByTestId("flush-done")).toHaveTextContent("false");
    await act(async () => {
      resolveSave();
    });
    await waitFor(() =>
      expect(screen.getByTestId("flush-done")).toHaveTextContent("true")
    );
  });
});
