// src/sections/ShredSection.trash.test.tsx
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ShredProvider, useShred } from "@/contexts/ShredContext";
import { ShredSection } from "./ShredSection";
import { TrashCheckbox } from "@/components/shred/TrashCheckbox";
import type { RootResultDto, TrashReport } from "@/types";

const { invokeMock, listenGate } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  listenGate: { wait: Promise.resolve() },
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => listenGate.wait.then(() => () => {}),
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
  return (
    <TrashCheckbox
      checked={latest.includeBin}
      onCheckedChange={latest.setIncludeBin}
      busy={latest.isShredding}
    />
  );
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

async function openDialog(beforeReview?: () => void) {
  const user = userEvent.setup();
  render(
    <ShredProvider>
      <Probe />
      <ShredSection />
    </ShredProvider>
  );
  await waitFor(() =>
    expect(screen.getByRole("checkbox", { name: "Trash" })).toBeEnabled()
  );
  act(() => latest.setIncludeBin(true));
  beforeReview?.();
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
    listenGate.wait = Promise.resolve();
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
    expect(document.body).toHaveTextContent("the 2 items in the Trash");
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
      // Nothing of it was touched; with work done it would count as stopped.
      result({
        target_id: "Home|d",
        status: "not_started",
        root_removed: false,
        files_overwritten: 0,
        bytes_overwritten: 0,
      }),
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

  it("counts items, not their records, and does not mention 0 files", async () => {
    const stored = { reason: "stored_in_metadata" as const, count: 2 };
    roots = ["Home|a", "Home|b"].map((target_id) =>
      result({
        target_id,
        status: "may_be_recoverable",
        recoverable_reasons: [stored],
      })
    );
    const user = await openDialog();
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(log()).toContain(
      "Trash: File data is stored in filesystem metadata (2 items)"
    );
    expect(log()).toContain("Processing 2 item(s) in the Trash...");
    expect(log().join("\n")).not.toContain("Processing 0 file(s)");
  });

  it.each([
    ["fails", () => Promise.reject(new Error("io"))],
    ["finds nothing", () => Promise.resolve({ bins: [] })],
  ])("deletes what was confirmed when a refresh %s", async (_, refresh) => {
    const user = await openDialog();
    report = refresh;
    act(() => void window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(latest.includeBin).toBe(false));
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(calls("shred_trash")).toHaveLength(1));
    expect(calls("shred_trash")[0][1]).toMatchObject({
      bins: [{ drive: "Home", items: ["a", "b"] }],
    });
  });

  it("counts a stopped, an unremoved and a link item for what they are", async () => {
    roots = [
      result({ target_id: "Home|a", status: "not_started", root_removed: false }),
      result({ target_id: "Home|b", root_removed: false }),
      result({
        target_id: "Home|c",
        kind: "bin_link",
        files_overwritten: 0,
        links_removed: 1,
      }),
    ];
    const user = await openDialog();
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(log().join("\n")).toContain(
      "Trash: 0 overwritten, 0 deleted but may be recoverable, 1 failed, 0 not started, 1 stopped, 1 link removed"
    );
  });

  it("says the bin items were not started after Stop", async () => {
    let open!: () => void;
    listenGate.wait = new Promise<void>((resolve) => {
      open = resolve;
    });
    const user = await openDialog();
    await user.click(screen.getByRole("button", { name: "DELETE" }));
    await user.click(await screen.findByRole("button", { name: /Stop|Cancel/ }));
    open();

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(log().join("\n")).toContain("Stopped: Trash: 2 not started");
    expect(calls("shred_trash")).toHaveLength(0);
  });

  it("counts every selected item as failed when the bin run is refused", async () => {
    const base = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, args: unknown) =>
      command === "shred_trash"
        ? Promise.reject("no")
        : base(command, args)
    );
    const user = await openDialog();
    await user.click(screen.getByRole("button", { name: "DELETE" }));

    await waitFor(() => expect(latest.isShredding).toBe(false));
    expect(log().join("\n")).toContain("Completed with issues: Trash: 2 failed");
  });

  it("blocks the confirmation when the bin cannot be listed", async () => {
    await openDialog(() => {
      report = () => Promise.reject(new Error("io"));
    });

    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
    expect(calls("shred_trash")).toHaveLength(0);
  });
});
