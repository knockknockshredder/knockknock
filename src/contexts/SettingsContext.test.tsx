import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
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
  return (
    <button type="button" onClick={() => settings.setAutoClearLog(true)}>
      change
    </button>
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
});
