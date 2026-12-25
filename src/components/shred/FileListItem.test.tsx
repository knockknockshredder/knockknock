// src/components/shred/FileListItem.test.tsx
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FileListItem } from "./FileListItem";
import {
  FAILURE_REASON_COPY,
  RECOVERABLE_REASON_COPY,
  ROOT_STATUS_COPY,
  WRITE_CHECK_OUTCOME_COPY,
} from "@/lib/outcome-copy";
import type {
  FailureReason,
  FileFailureDto,
  RecoverableReason,
  RootResultDto,
  RootStatus,
  ShredFile,
  WriteCheckOutcome,
} from "@/types";

const { removeFileMock } = vi.hoisted(() => ({
  removeFileMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@/contexts/ShredContext", () => ({
  useShred: () => ({ removeFile: removeFileMock }),
}));

function makeResult(overrides: Partial<RootResultDto> = {}): RootResultDto {
  return {
    target_id: "1",
    requested_path: "C:\\a.txt",
    kind: "file",
    status: "overwritten",
    root_removed: true,
    files_overwritten: 1,
    files_may_be_recoverable: 0,
    files_failed: 0,
    files_not_started: 0,
    directories_removed: 0,
    links_removed: 0,
    bytes_overwritten: 1024,
    write_check: "passed",
    recoverable_reasons: [],
    failures: [],
    on_ssd: false,
    ...overrides,
  };
}

function makeFile(overrides: Partial<ShredFile> = {}): ShredFile {
  return {
    id: "1",
    path: "C:\\a.txt",
    name: "a.txt",
    size: 1048576,
    status: "pending",
    kind: "file",
    is_shortcut: false,
    shortcut_target: null,
    ...overrides,
  };
}

function resultFile(
  status: RootStatus,
  overrides: Partial<RootResultDto> = {},
  fileOverrides: Partial<ShredFile> = {}
): ShredFile {
  return makeFile({
    status:
      status === "overwritten" || status === "may_be_recoverable"
        ? "done"
        : "error",
    root_result: makeResult({ status, ...overrides }),
    ...fileOverrides,
  });
}

function detailsButton(name = "a.txt", status: RootStatus = "overwritten") {
  return screen.getByRole("button", {
    name: `${ROOT_STATUS_COPY[status]} details for ${name}`,
  });
}

describe("FileListItem", () => {
  beforeEach(() => {
    removeFileMock.mockReset();
  });

  it("renders a folder row with a folder affordance and no file-like size", () => {
    render(
      <FileListItem
        file={makeFile({
          name: "docs",
          path: "C:\\docs",
          kind: "directory",
          size: 0,
        })}
      />
    );

    expect(screen.getByText("docs")).toBeInTheDocument();
    expect(screen.getByText("folder")).toBeInTheDocument();
    expect(screen.queryByText(/MB|GB/)).not.toBeInTheDocument();
  });

  it("renders a file row with its size", () => {
    render(<FileListItem file={makeFile({ size: 2097152 })} />);

    expect(screen.getByText("2.0 MB")).toBeInTheDocument();
    expect(screen.queryByText("folder")).not.toBeInTheDocument();
  });

  it("renders a blocked target with the reason emphasized and no Retry as admin", () => {
    render(
      <FileListItem
        file={makeFile({
          status: "error",
          error: "Network roots are not safe execution roots",
        })}
      />
    );

    expect(
      screen.getByText("Network roots are not safe execution roots")
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Retry as admin" })
    ).not.toBeInTheDocument();
  });

  it("never offers Retry as admin for a blocked reason that mentions access denial", () => {
    render(
      <FileListItem
        file={makeFile({
          status: "error",
          error: "Cannot inspect target: Access is denied",
        })}
      />
    );

    expect(
      screen.getByText("Cannot inspect target: Access is denied")
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Retry as admin" })
    ).not.toBeInTheDocument();
  });

  it("renders every finished status with a text label for screen readers", () => {
    const statuses: RootStatus[] = [
      "overwritten",
      "may_be_recoverable",
      "failed",
      "not_started",
    ];
    for (const status of statuses) {
      const { unmount } = render(
        <FileListItem file={resultFile(status, status === "not_started" ? { files_overwritten: 0, bytes_overwritten: 0 } : {}, { id: status, name: `${status}.txt` })} />
      );
      expect(
        screen.getByRole("img", { name: ROOT_STATUS_COPY[status] })
      ).toBeInTheDocument();
      unmount();
    }
  });

  it("says Stopped when a not started folder was partly processed", async () => {
    const user = userEvent.setup();
    render(
      <FileListItem
        file={resultFile(
          "not_started",
          { files_overwritten: 1, files_not_started: 2 },
          { name: "dir", kind: "directory" }
        )}
      />
    );

    expect(screen.getByRole("img", { name: "Stopped" })).toBeInTheDocument();
    expect(
      screen.queryByRole("img", { name: "Not started" })
    ).not.toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Stopped details for dir" })
    );
    expect(
      within(
        screen.getByRole("region", { name: "Details for dir" })
      ).getByText("Stopped")
    ).toBeInTheDocument();
  });

  it("shows Stopped on the closed row of a partly processed item only", () => {
    const { rerender } = render(<FileListItem file={resultFile("not_started")} />);
    expect(screen.getByText("Stopped")).toBeInTheDocument();

    rerender(
      <FileListItem
        file={resultFile("not_started", {
          files_overwritten: 0,
          bytes_overwritten: 0,
        })}
      />
    );
    expect(screen.queryByText("Stopped")).not.toBeInTheDocument();
  });

  it("keeps failure details and technical text out of the main row until opened", async () => {
    const user = userEvent.setup();
    const failure: FileFailureDto = {
      path: "C:\\locked\\a.txt",
      reason: "permission_denied",
      content_overwritten: false,
      detail: "open for writing: refused",
    };
    render(
      <FileListItem
        file={resultFile("failed", { failures: [failure] }, {
          name: "a.txt",
        })}
      />
    );

    expect(screen.getByRole("img", { name: "Failed" })).toBeInTheDocument();
    expect(screen.queryByText("open for writing: refused")).not.toBeInTheDocument();
    expect(screen.queryByText("Permission denied")).not.toBeInTheDocument();
    expect(screen.queryByText("C:\\locked\\a.txt")).not.toBeInTheDocument();

    const toggle = detailsButton("a.txt", "failed");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);

    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const details = screen.getByRole("region", {
      name: "Details for a.txt",
    });
    expect(within(details).getByText("C:\\locked\\a.txt")).toBeInTheDocument();
    expect(within(details).getByText("Permission denied")).toBeInTheDocument();
    expect(
      within(details).getByText("open for writing: refused")
    ).toBeInTheDocument();
  });

  it("opens and closes the details with the keyboard", async () => {
    const user = userEvent.setup();
    render(<FileListItem file={resultFile("overwritten")} />);

    const toggle = detailsButton();
    toggle.focus();
    expect(toggle).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByRole("region", { name: "Details for a.txt" })
    ).toBeInTheDocument();

    await user.keyboard(" ");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByRole("region", { name: "Details for a.txt" })
    ).not.toBeInTheDocument();

    await user.keyboard("{Enter}");
    expect(
      screen.getByRole("region", { name: "Details for a.txt" })
    ).toBeInTheDocument();
  });

  it("shows reasons, counts, write check and every failed path in the details", async () => {
    const user = userEvent.setup();
    const failures: FileFailureDto[] = [
      {
        path: "C:\\dir\\locked.txt",
        reason: "permission_denied",
        content_overwritten: false,
        detail: "open for writing: refused",
      },
      {
        path: "C:\\dir\\busy.log",
        reason: "in_use",
        content_overwritten: true,
        detail: "sharing violation",
      },
    ];
    render(
      <FileListItem
        file={resultFile(
          "failed",
          {
            files_overwritten: 2,
            files_may_be_recoverable: 1,
            files_failed: 2,
            files_not_started: 3,
            directories_removed: 4,
            links_removed: 5,
            bytes_overwritten: 2097152,
            write_check: "passed_cached",
            recoverable_reasons: [
              { reason: "filesystem_not_in_place", count: 1 },
              { reason: "sparse", count: 2 },
            ],
            failures,
          },
          { name: "a.txt" }
        )}
      />
    );

    await user.click(detailsButton("a.txt", "failed"));
    const details = screen.getByRole("region", {
      name: "Details for a.txt",
    });

    expect(
      within(details).getByText(WRITE_CHECK_OUTCOME_COPY.passed_cached)
    ).toBeInTheDocument();
    for (const line of [
      "Files overwritten: 2",
      "Files may be recoverable: 1",
      "Files failed: 2",
      "Files not started: 3",
      "Folders removed: 4",
      "Links removed: 5",
      "Bytes overwritten: 2.0 MB",
    ]) {
      expect(within(details).getByText(line)).toBeInTheDocument();
    }
    const reasons = within(details).getByRole("list", { name: "Reasons" });
    expect(
      within(reasons).getByText("Filesystem does not overwrite files in place: 1")
    ).toBeInTheDocument();
    expect(
      within(reasons).getByText("File is sparse: 2")
    ).toBeInTheDocument();

    const failedList = within(details).getByRole("list", {
      name: "Failed items",
    });
    const items = within(failedList).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(within(items[0]).getByText("C:\\dir\\locked.txt")).toBeInTheDocument();
    expect(within(items[0]).getByText("Permission denied")).toBeInTheDocument();
    expect(
      within(items[0]).queryByText("Not deleted, but its content was already changed")
    ).not.toBeInTheDocument();
    expect(
      within(items[0]).getByText("open for writing: refused")
    ).toBeInTheDocument();
    expect(within(items[1]).getByText("C:\\dir\\busy.log")).toBeInTheDocument();
    expect(within(items[1]).getByText("File is in use")).toBeInTheDocument();
    expect(
      within(items[1]).getByText("Not deleted, but its content was already changed")
    ).toBeInTheDocument();
    expect(
      within(items[1]).getByText("sharing violation")
    ).toBeInTheDocument();
  });

  it("renders the copy for every recoverable reason and failure reason", async () => {
    const user = userEvent.setup();
    const recoverableReasons = (
      Object.keys(RECOVERABLE_REASON_COPY) as RecoverableReason[]
    ).map((reason, index) => ({ reason, count: index + 1 }));
    const failures: FileFailureDto[] = (
      Object.keys(FAILURE_REASON_COPY) as FailureReason[]
    ).map((reason, index) => ({
      path: `C:\\list\\${index}.txt`,
      reason,
      content_overwritten: false,
      detail: "",
    }));
    render(
      <FileListItem
        file={resultFile("failed", {
          recoverable_reasons: recoverableReasons,
          failures,
        })}
      />
    );

    await user.click(detailsButton("a.txt", "failed"));
    const details = screen.getByRole("region", {
      name: "Details for a.txt",
    });
    for (const [reason, copy] of Object.entries(RECOVERABLE_REASON_COPY)) {
      const count = recoverableReasons.find((entry) => entry.reason === reason)!.count;
      expect(within(details).getByText(`${copy}: ${count}`)).toBeInTheDocument();
    }
    for (const [index, copy] of Object.values(FAILURE_REASON_COPY).entries()) {
      const item = within(details)
        .getAllByRole("listitem")
        .find((element) => within(element).queryByText(`C:\\list\\${index}.txt`));
      expect(item).toBeDefined();
      expect(within(item!).getByText(copy)).toBeInTheDocument();
    }
  });

  it("renders the copy for every write check outcome", async () => {
    const user = userEvent.setup();
    const outcomes: WriteCheckOutcome[] = [
      "not_run",
      "passed",
      "passed_cached",
      "failed",
    ];
    for (const outcome of outcomes) {
      const { unmount } = render(
        <FileListItem
          file={resultFile("overwritten", { write_check: outcome })}
        />
      );
      await user.click(detailsButton());
      expect(
        screen.getByText(WRITE_CHECK_OUTCOME_COPY[outcome])
      ).toBeInTheDocument();
      unmount();
    }
  });

  it("keeps a long failure list complete and scrollable", async () => {
    const user = userEvent.setup();
    const failures: FileFailureDto[] = Array.from({ length: 150 }, (_, index) => ({
      path: `C:\\long\\file-${String(index).padStart(3, "0")}.txt`,
      reason: "io",
      content_overwritten: false,
      detail: `failure ${index}`,
    }));
    render(
      <FileListItem
        file={resultFile("failed", { failures })}
      />
    );

    await user.click(detailsButton("a.txt", "failed"));
    const failedList = screen.getByRole("list", { name: "Failed items" });
    expect(within(failedList).getAllByRole("listitem")).toHaveLength(150);
    expect(
      within(failedList).getByText("C:\\long\\file-149.txt")
    ).toBeInTheDocument();
    expect(failedList.className).toContain("overflow-y-auto");
    expect(failedList.className).toContain("max-h-48");
  });

  it("notes older copies on an SSD only for an overwritten result", async () => {
    const user = userEvent.setup();
    const note = "This drive is an SSD; the drive itself may keep older copies.";
    const { unmount } = render(
      <FileListItem file={resultFile("overwritten", { on_ssd: true })} />
    );
    expect(screen.queryByText(note)).not.toBeInTheDocument();
    await user.click(detailsButton());
    expect(screen.getByText(note)).toBeInTheDocument();
    unmount();

    render(
      <FileListItem file={resultFile("may_be_recoverable", { on_ssd: true })} />
    );
    await user.click(detailsButton("a.txt", "may_be_recoverable"));
    expect(screen.queryByText(note)).not.toBeInTheDocument();
  });

  it("offers Retry as admin only for a permission-denied execution failure", () => {
    const { unmount } = render(
      <FileListItem
        file={resultFile("failed", {
          failures: [
            {
              path: "C:\\locked\\a.txt",
              reason: "permission_denied",
              content_overwritten: false,
              detail: "open for writing: refused",
            },
          ],
        })}
      />
    );

    expect(
      screen.getByRole("button", { name: "Retry as admin" })
    ).toBeInTheDocument();
    unmount();

    render(
      <FileListItem
        file={resultFile("failed", {
          failures: [
            {
              path: "C:\\a.txt",
              reason: "in_use",
              content_overwritten: false,
              detail: "sharing violation",
            },
          ],
        })}
      />
    );
    expect(
      screen.queryByRole("button", { name: "Retry as admin" })
    ).not.toBeInTheDocument();
  });

  it("omits zero counts and formats bytes like the row", async () => {
    const user = userEvent.setup();
    const size = 2684354560;
    const { unmount } = render(
      <FileListItem
        file={resultFile(
          "overwritten",
          {
            files_overwritten: 1,
            files_may_be_recoverable: 0,
            files_failed: 0,
            files_not_started: 0,
            directories_removed: 2,
            links_removed: 0,
            bytes_overwritten: size,
          },
          { size }
        )}
      />
    );
    expect(screen.getByText("2.50 GB")).toBeInTheDocument();
    await user.click(detailsButton());
    const details = screen.getByRole("region", {
      name: "Details for a.txt",
    });
    expect(within(details).getByText("Files overwritten: 1")).toBeInTheDocument();
    expect(within(details).getByText("Folders removed: 2")).toBeInTheDocument();
    expect(
      within(details).getByText("Bytes overwritten: 2.50 GB")
    ).toBeInTheDocument();
    for (const hidden of [
      /Files may be recoverable/,
      /Files failed:/,
      /Files not started:/,
      /Links removed/,
    ]) {
      expect(within(details).queryByText(hidden)).not.toBeInTheDocument();
    }
    unmount();

    render(
      <FileListItem
        file={resultFile("overwritten", {
          files_overwritten: 0,
          files_may_be_recoverable: 0,
          files_failed: 0,
          files_not_started: 0,
          directories_removed: 0,
          links_removed: 0,
          bytes_overwritten: 0,
        })}
      />
    );
    await user.click(detailsButton());
    expect(
      screen.queryByRole("list", { name: "Counts" })
    ).not.toBeInTheDocument();
  });

  it("shows a save error in the row without hiding the result icon and clears it when resolved", async () => {
    const user = userEvent.setup();
    const saveError = "Deleted but vault save failed: boom";
    const { unmount } = render(
      <FileListItem
        file={resultFile("overwritten", {}, { status: "error", error: saveError })}
      />
    );

    expect(
      screen.getByRole("img", { name: "Overwritten" })
    ).toBeInTheDocument();
    expect(screen.getByText("Saved list was not updated")).toBeInTheDocument();
    expect(screen.queryByText(saveError)).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Details for a.txt" })).not.toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: "Overwritten details for a.txt, saved list was not updated",
      })
    );
    expect(screen.getByText(saveError)).toBeInTheDocument();
    unmount();

    render(
      <FileListItem
        file={resultFile("overwritten", {}, { status: "done" })}
      />
    );
    expect(screen.queryByText("Saved list was not updated")).not.toBeInTheDocument();
    expect(
      screen.getByRole("img", { name: "Overwritten" })
    ).toBeInTheDocument();
  });

  it("allows removing pending, blocked and finished rows", async () => {
    const user = userEvent.setup();
    const pending = makeFile({ name: "a.txt" });
    const blocked = makeFile({
      id: "2",
      name: "dead",
      status: "error",
      error: "Legacy target is missing",
    });
    const finished = resultFile("overwritten", {}, { id: "3", name: "done.txt" });

    const { rerender } = render(<FileListItem file={pending} />);
    const removePending = screen.getByRole("button", {
      name: "Remove a.txt",
    });
    expect(removePending).toHaveAttribute("type", "button");
    await user.click(removePending);
    expect(removeFileMock).toHaveBeenCalledWith("1");

    rerender(<FileListItem file={blocked} />);
    await user.click(screen.getByRole("button", { name: "Remove dead" }));
    expect(removeFileMock).toHaveBeenCalledWith("2");

    rerender(<FileListItem file={finished} />);
    await user.click(screen.getByRole("button", { name: "Remove done.txt" }));
    expect(removeFileMock).toHaveBeenCalledWith("3");
  });
});
