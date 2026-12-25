// src/sections/ShredSection.trash.test.tsx
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ShredProvider, useShred } from "@/contexts/ShredContext";
import { ShredSection } from "./ShredSection";
import type { RootResultDto, TrashReport } from "@/types";

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));
vi.mock("@/contexts/BrowserContext", () => ({
  useBrowser: () => ({ getSelectedCount: () => 0, browsers: [] }),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    logObfuscation: "none",
    autoClearLog: false,
    flushSettings: () => Promise.resolve(),
  }),
}));

let latest: ReturnType<typeof useShred>;

function Probe() {
  latest = useShred();
  return null;
}

function result(overrides: Partial<RootResultDto>): RootResultDto {
  return {
    target_id: "Home|a",
    requested_path: "/home/u/.local/share/Trash/files/a",
    kind: "file",
    status: "overwritten",
    root_removed: true,
    files_overwritten: 1,
    files_may_be_recoverable: 0,
    files_failed: 0,
    files_not_started: 0,
    directories_removed: 0,
    links_removed: 0,
    bytes_overwritten: 1,
    write_check: "passed",
    recoverable_reasons: [],
    failures: [],
    on_ssd: false,
    ...overrides,
  };
}

const LISTED: TrashReport = {
  bins: [
    { drive: "Home", error: null, items: ["a", "b"], bytes: 10 },
    { drive: "/mnt/x", error: "permission_denied", items: [], bytes: 0 },
  ],
};

let report: () => Promise<TrashReport>;
let roots: RootResultDto[];

function calls(command: string) {
  return invokeMock.mock.calls.filter(([name]) => name === command);
}

function log() {
  return latest.logEntries.map((entry) => entry.message);
}

async function openDialog() {
  const user = userEvent.setup();
  render(
    <ShredProvider>
      <Probe />
      <ShredSection />
    </ShredProvider>
  );
  act(() => latest.setIncludeBin(true));
  await user.click(screen.getByRole("button", { name: /Delete Selected \(Trash\)/ }));
  await screen.findByRole("button", { name: "DELETE" });
  return user;
}

describe("ShredSection bin deletion", () => {
  beforeEach(() => {
    Object.defineProperty(window.navigator, "userAgent", {
      value: "Mozilla/5.0 (X11; Linux x86_64)",
      configurable: true,
    });
    report = () => Promise.resolve(LISTED);
    roots = [result({})];
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_trash_report") return report();
      if (command === "is_pin_enabled") return Promise.resolve(false);
      if (command === "is_shred_operation_cancelled") return Promise.resolve(false);
      if (command === "shred_trash") return Promise.resolve({ run_id: "r", roots });
      if (command === "review_deletion") {
        return Promise.resolve({
          read_only: [],
          protected: [],
          blocked: [],
          browsers_to_close: [],
          cleanup: { free_space: false, restart_to_finish: false },
          protect_system_files: true,
          forecast: [],
          shadow_copies_possible: false,
        });
      }
      return Promise.resolve(undefined);
    });
  });

  it("is not ticked until the user ticks it", () => {
    render(
      <ShredProvider>
        <Probe />
        <ShredSection />
      </ShredProvider>
    );
    expect(latest.includeBin).toBe(false);
  });

  it("names the bin and its count, and deletes only what was listed then", async () => {
    const user = await openDialog();
    expect(document.body).toHaveTextContent("Trash (2 items)");
    expect(document.body).toHaveTextContent(
      "/mnt/x skipped: Access denied"
    );
    expect(calls("review_deletion")[0][1]).toEqual({
      request: {
        targets: [],
        browsers: [],
        bins: [{ drive: "Home", items: ["a", "b"] }],
      },
    });

    // An item lands in the bin while the confirmation is open.
    report = () =>
      Promise.resolve({
        bins: [{ drive: "Home", error: null, items: ["a", "b", "c"], bytes: 12 }],
      });
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(calls("shred_trash")).toHaveLength(1));
    expect(calls("shred_trash")[0][1]).toMatchObject({
      bins: [{ drive: "Home", items: ["a", "b"] }],
      method: "automatic",
      writeCheck: "spot",
      protectSystemFiles: true,
    });
    expect(calls("execute_roots")).toHaveLength(0);
    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(latest.includeBin).toBe(false);
  });

  it("reports each outcome in the words used for files", async () => {
    roots = [
      result({ target_id: "Home|a" }),
      result({
        target_id: "Home|b",
        status: "may_be_recoverable",
        recoverable_reasons: [{ reason: "filesystem_unknown", count: 1 }],
      }),
      result({
        target_id: "Home|c",
        status: "failed",
        root_removed: false,
        failures: [
          {
            path: "/trash/files/c",
            reason: "hard_link",
            content_overwritten: false,
            detail: "",
          },
        ],
      }),
      result({ target_id: "Home|d", status: "not_started", root_removed: false }),
    ];
    const user = await openDialog();
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    const lines = log().join("\n");
    expect(lines).toContain(
      "Trash: 1 overwritten, 1 deleted but may be recoverable, 1 failed, 1 not started"
    );
    expect(lines).toContain("/trash/files/c");
    expect(lines).toContain("/mnt/x skipped: Access denied");
    expect(lines).not.toContain("Complete:");
  });

  it("leaves the bin alone when it was unticked after the review", async () => {
    const user = await openDialog();
    act(() => latest.setIncludeBin(false));
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(log().join("\n")).toContain("Complete"));
    expect(calls("shred_trash")).toHaveLength(0);
  });

  it("blocks the confirmation when the bin cannot be listed", async () => {
    report = () => Promise.reject(new Error("io"));
    await openDialog();

    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
    expect(calls("shred_trash")).toHaveLength(0);
  });
});
