import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsSection } from "./SettingsSection";

const { invokeMock, settingsState } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  settingsState: {
    autoClearLog: false,
    setAutoClearLog: vi.fn(),
    logObfuscation: "none" as const,
    setLogObfuscation: vi.fn(),
    protectSystemFiles: true,
    setProtectSystemFiles: vi.fn(),
  },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => settingsState,
}));

vi.mock("@/contexts/ShredContext", () => ({
  useShred: () => ({ setVaultPin: vi.fn(), addLogEntry: vi.fn() }),
}));

describe("SettingsSection protect system files", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "has_pin") return Promise.resolve(false);
      return Promise.resolve(undefined);
    });
    settingsState.protectSystemFiles = true;
    settingsState.setProtectSystemFiles.mockReset();
  });

  it("requires confirmation before turning protection off", async () => {
    const user = userEvent.setup();
    render(<SettingsSection />);
    const toggle = screen.getByRole("switch", {
      name: "Protect system files",
    });
    expect(toggle).toBeChecked();

    await user.click(toggle);

    expect(settingsState.setProtectSystemFiles).not.toHaveBeenCalled();
    expect(
      screen.getByRole("heading", {
        name: "Turn off system file protection?",
      })
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(settingsState.setProtectSystemFiles).not.toHaveBeenCalled();
    expect(
      screen.queryByRole("heading", {
        name: "Turn off system file protection?",
      })
    ).not.toBeInTheDocument();

    await user.click(toggle);
    await user.click(screen.getByRole("button", { name: "Turn off" }));
    expect(settingsState.setProtectSystemFiles).toHaveBeenCalledWith(false);
  });

  it("turns protection on without confirmation", async () => {
    settingsState.protectSystemFiles = false;
    const user = userEvent.setup();
    render(<SettingsSection />);
    const toggle = screen.getByRole("switch", {
      name: "Protect system files",
    });
    expect(toggle).not.toBeChecked();

    await user.click(toggle);

    expect(settingsState.setProtectSystemFiles).toHaveBeenCalledWith(true);
    expect(
      screen.queryByRole("heading", {
        name: "Turn off system file protection?",
      })
    ).not.toBeInTheDocument();
  });
});
