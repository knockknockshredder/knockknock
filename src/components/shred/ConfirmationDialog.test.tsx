// src/components/shred/ConfirmationDialog.test.tsx
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ConfirmationDialog } from "./ConfirmationDialog";
import type { DeletionReview } from "@/types";

const BROWSER_CLOSE_LINE =
  "Selected browsers will close completely, including other profiles.";

function emptyReview(overrides: Partial<DeletionReview> = {}): DeletionReview {
  return {
    read_only: [],
    protected: [],
    blocked: [],
    browsers_to_close: [],
    cleanup: { free_space: false, restart_to_finish: false },
    protect_system_files: true,
    forecast: [],
    shadow_copies_possible: false,
    ...overrides,
  };
}

interface RenderOptions {
  fileCount?: number;
  folderCount?: number;
  profileCount?: number;
  review?: DeletionReview | null;
  unknownSelectedBrowsers?: string[];
  cleanupSelected?: boolean;
  onCleanupSelectedChange?: (checked: boolean) => void;
}

function renderDialog({
  fileCount = 0,
  folderCount = 0,
  profileCount = 0,
  review = emptyReview(),
  unknownSelectedBrowsers = [],
  cleanupSelected = false,
  onCleanupSelectedChange = vi.fn(),
}: RenderOptions = {}) {
  const reviewState =
    review === null
      ? ({ status: "failed" } as const)
      : ({ status: "ready", review } as const);
  return render(
    <ConfirmationDialog
      open
      onOpenChange={vi.fn()}
      fileCount={fileCount}
      folderCount={folderCount}
      profileCount={profileCount}
      reviewState={reviewState}
      unknownSelectedBrowsers={unknownSelectedBrowsers}
      cleanupSelected={cleanupSelected}
      onCleanupSelectedChange={onCleanupSelectedChange}
      onConfirm={vi.fn()}
    />
  );
}

function descriptionText(): string | null | undefined {
  return document.querySelector(
    '[data-slot="alert-dialog-description"]'
  )?.textContent;
}

describe("ConfirmationDialog counts", () => {
  it("states files and folders together", () => {
    renderDialog({ fileCount: 2, folderCount: 1 });
    expect(descriptionText()).toBe(
      "This will overwrite and delete 2 files and 1 folder. KnockKnock has no Undo. File and folder targets will be processed using the currently selected deletion method and write-check settings."
    );
  });

  it("states files, folders, and browser profiles together", () => {
    renderDialog({ fileCount: 2, folderCount: 1, profileCount: 3 });
    expect(descriptionText()).toBe(
      "This will overwrite and delete 2 files and 1 folder and selected local data from 3 browser profiles. KnockKnock has no Undo. File and folder targets will be processed using the currently selected deletion method and write-check settings."
    );
  });

  it("states a folder-only selection", () => {
    renderDialog({ folderCount: 1 });
    expect(descriptionText()).toBe(
      "This will overwrite and delete 1 folder. KnockKnock has no Undo. File and folder targets will be processed using the currently selected deletion method and write-check settings."
    );
  });

  it("keeps the profiles-only wording", () => {
    renderDialog({ profileCount: 2 });
    expect(descriptionText()).toBe(
      "This will delete selected local data from 2 browser profiles. KnockKnock has no Undo. Browser account data, synchronized copies, and copies stored on other devices are not affected."
    );
  });

  it("falls back to Nothing selected when every count is zero", () => {
    renderDialog();
    expect(descriptionText()).toBe("Nothing selected.");
  });
});

describe("ConfirmationDialog deletion review", () => {
  it("shows one line per finding and renders details only on click", async () => {
    const user = userEvent.setup();
    const readOnly = Array.from(
      { length: 150 },
      (_, index) => `/read-only/file-${index}.txt`
    );
    renderDialog({
      fileCount: 1,
      review: emptyReview({
        read_only: readOnly,
        protected: [
          { path: "/system/config", reason: "protected_system" },
        ],
        blocked: [
          { path: "/missing.txt", reason: "not_found" },
          { path: "/link", reason: "link" },
        ],
      }),
    });

    const readOnlyButton = screen.getByRole("button", {
      name: "150 read-only files",
    });
    const protectedButton = screen.getByRole("button", {
      name: "1 protected item will be refused",
    });
    const blockedButton = screen.getByRole("button", {
      name: "2 blocked items will be skipped",
    });
    for (const button of [readOnlyButton, protectedButton, blockedButton]) {
      expect(button).toHaveAttribute("aria-expanded", "false");
    }

    // Details are not mounted until opened, even for a very long list.
    expect(screen.queryByText("/read-only/file-0.txt")).not.toBeInTheDocument();
    expect(screen.queryByText("/system/config")).not.toBeInTheDocument();
    expect(screen.queryByText("/missing.txt")).not.toBeInTheDocument();
    expect(screen.queryByText("Not found")).not.toBeInTheDocument();

    await user.click(readOnlyButton);
    expect(readOnlyButton).toHaveAttribute("aria-expanded", "true");
    const readOnlyList = screen.getByRole("list", { name: "Read-only files" });
    expect(within(readOnlyList).getAllByRole("listitem")).toHaveLength(150);
    expect(readOnlyList).toHaveClass("overflow-y-auto");
    expect(screen.getByText("/read-only/file-0.txt")).toBeInTheDocument();

    await user.click(protectedButton);
    const protectedList = screen.getByRole("list", { name: "Protected items" });
    expect(within(protectedList).getByText("/system/config")).toBeInTheDocument();
    expect(
      within(protectedList).getByText(
        "System or other user location is protected"
      )
    ).toBeInTheDocument();

    await user.click(blockedButton);
    const blockedList = screen.getByRole("list", { name: "Blocked items" });
    expect(within(blockedList).getByText("/missing.txt")).toBeInTheDocument();
    expect(within(blockedList).getByText("Not found")).toBeInTheDocument();
    expect(within(blockedList).getByText("/link")).toBeInTheDocument();
    expect(
      within(blockedList).getByText("Links are not allowed as targets")
    ).toBeInTheDocument();
  });

  it("says protected items will be refused while protection is on", () => {
    renderDialog({
      fileCount: 1,
      review: emptyReview({
        protect_system_files: true,
        protected: [
          { path: "/system/config", reason: "protected_system" },
        ],
      }),
    });
    expect(
      screen.getByRole("button", {
        name: "1 protected item will be refused",
      })
    ).toBeInTheDocument();
  });

  it("says protected items will be deleted while protection is off", async () => {
    const user = userEvent.setup();
    renderDialog({
      fileCount: 1,
      review: emptyReview({
        protect_system_files: false,
        protected: [
          { path: "/system/config", reason: "protected_system" },
        ],
      }),
    });
    const summary = screen.getByRole("button", {
      name: "1 protected item will be deleted",
    });
    expect(summary).toBeInTheDocument();
    expect(
      screen.queryByRole("button", {
        name: "1 protected item will be refused",
      })
    ).not.toBeInTheDocument();

    await user.click(summary);
    expect(screen.getByText("/system/config")).toBeInTheDocument();
  });

  it("blocks confirming and shows that the check failed when review fails", () => {
    renderDialog({ fileCount: 1, review: null });
    expect(screen.getByText("Deletion check failed.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
  });

  it("keeps DELETE enabled when the review finds no blockers", () => {
    renderDialog({ fileCount: 1 });
    expect(screen.getByRole("button", { name: "DELETE" })).toBeEnabled();
  });
});

describe("ConfirmationDialog browser cleanup", () => {
  it("always says selected browsers will close completely", () => {
    renderDialog({ profileCount: 1 });
    expect(screen.getByText(BROWSER_CLOSE_LINE)).toBeInTheDocument();
    expect(screen.queryByText(/Running now and will close/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeEnabled();
  });

  it("does not mention browser closing without selected profiles", () => {
    renderDialog({ fileCount: 1 });
    expect(screen.queryByText(BROWSER_CLOSE_LINE)).not.toBeInTheDocument();
  });

  it("names the browsers running now as closing without blocking", () => {
    renderDialog({
      profileCount: 1,
      review: emptyReview({
        browsers_to_close: [
          { browser_id: "chrome", name: "Chrome" },
          { browser_id: "firefox", name: "Firefox" },
        ],
      }),
    });
    expect(
      screen.getByText(
        "Running now and will close: Chrome, Firefox (all editions)."
      )
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeEnabled();
  });

  it("blocks DELETE and shows the reason when the browser state is unknown", () => {
    renderDialog({
      fileCount: 1,
      profileCount: 1,
      unknownSelectedBrowsers: ["Unknown Browser"],
    });
    expect(
      screen.getByText(
        "KnockKnock could not confirm that Unknown Browser is closed. Browser data deletion is unavailable."
      )
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "DELETE" })).toBeDisabled();
  });
});

describe("ConfirmationDialog free-space cleanup", () => {
  it("offers one unchecked box and explains what it does when clicked", async () => {
    const onCleanupSelectedChange = vi.fn();
    const user = userEvent.setup();
    const { rerender } = render(
      <ConfirmationDialog
        open
        onOpenChange={vi.fn()}
        fileCount={1}
        folderCount={0}
        profileCount={0}
        reviewState={{
          status: "ready",
          review: emptyReview({
            cleanup: { free_space: true, restart_to_finish: false },
          }),
        }}
        unknownSelectedBrowsers={[]}
        cleanupSelected={false}
        onCleanupSelectedChange={onCleanupSelectedChange}
        onConfirm={vi.fn()}
      />
    );

    const checkboxes = screen.getAllByRole("checkbox");
    expect(checkboxes).toHaveLength(1);
    const checkbox = screen.getByRole("checkbox", {
      name: "Clear all free space on this disk",
    });
    expect(checkbox).not.toBeChecked();
    expect(
      screen.queryByText(
        "Covers the whole drive; other files deleted earlier may become unrecoverable."
      )
    ).not.toBeInTheDocument();

    await user.click(checkbox);
    expect(onCleanupSelectedChange).toHaveBeenCalledWith(true);

    rerender(
      <ConfirmationDialog
        open
        onOpenChange={vi.fn()}
        fileCount={1}
        folderCount={0}
        profileCount={0}
        reviewState={{
          status: "ready",
          review: emptyReview({
            cleanup: { free_space: true, restart_to_finish: false },
          }),
        }}
        unknownSelectedBrowsers={[]}
        cleanupSelected
        onCleanupSelectedChange={onCleanupSelectedChange}
        onConfirm={vi.fn()}
      />
    );
    expect(checkbox).toBeChecked();
    expect(
      screen.getByText(
        "Covers the whole drive; other files deleted earlier may become unrecoverable."
      )
    ).toBeInTheDocument();
  });

  it("does not offer a cleanup box when cleanup is not offered", () => {
    renderDialog({ fileCount: 1 });
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
  });

  it("shows only a hint when a restart is needed", () => {
    renderDialog({
      fileCount: 1,
      review: emptyReview({
        cleanup: { free_space: false, restart_to_finish: true },
      }),
    });
    expect(
      screen.getByText("Restart to finish freeing space.")
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /restart/i })
    ).not.toBeInTheDocument();
  });
});

describe("ConfirmationDialog forecast", () => {
  it("says in words how many items may stay recoverable and why", async () => {
    renderDialog({
      review: emptyReview({
        forecast: [
          { path: "C:\\a.txt", folder: false, reason: null },
          { path: "C:\\b.txt", folder: false, reason: "compressed" },
          { path: "C:\\dir", folder: true, reason: null },
        ],
        shadow_copies_possible: true,
      }),
    });

    await userEvent.click(
      screen.getByRole("button", {
        name: "Forecast: at least 1 of 3 items may stay recoverable",
      })
    );
    const list = screen.getByRole("list", { name: "Forecast" });
    expect(list).toHaveTextContent("C:\\b.txtFile is compressed");
    expect(list).toHaveTextContent("C:\\a.txtMain content: overwrite in place expected");
    expect(list).toHaveTextContent(
      "C:\\dirMain content: overwrite in place expected (drive check only)"
    );
    expect(
      screen.getByText("Windows shadow copies may keep older versions.")
    ).toBeInTheDocument();
  });

  it("gives an exact number when every item was looked at", () => {
    renderDialog({
      review: emptyReview({
        forecast: [
          { path: "/a", folder: false, reason: null },
          { path: "/dir", folder: true, reason: "filesystem_unknown" },
        ],
      }),
    });

    expect(
      screen.getByRole("button", {
        name: "Forecast: 1 of 2 items may stay recoverable",
      })
    ).toBeInTheDocument();
  });

  it("calls a clean forecast an expectation, without the shadow copy note", () => {
    renderDialog({
      review: emptyReview({
        forecast: [{ path: "/a", folder: false, reason: null }],
      }),
    });

    expect(
      screen.getByRole("button", {
        name: "Forecast for main content: overwrite in place expected for 1 file",
      })
    ).toBeInTheDocument();
    expect(screen.queryByText(/shadow copies/)).not.toBeInTheDocument();
  });

  it("limits a clean forecast to the files, not the selected profile", () => {
    renderDialog({
      profileCount: 1,
      review: emptyReview({
        forecast: [{ path: "/a", folder: false, reason: null }],
      }),
    });

    expect(
      screen.getByRole("button", { name: /Forecast/ })
    ).toHaveTextContent(/^Forecast for main content: overwrite in place expected for 1 file$/);
  });

  it("says that a folder was only checked by its drive", () => {
    renderDialog({
      review: emptyReview({
        forecast: [{ path: "/dir", folder: true, reason: null }],
      }),
    });

    expect(
      screen.getByRole("button", { name: /Forecast/ })
    ).toHaveTextContent(
      /^Forecast for main content: overwrite in place expected for 1 folder \(drive check only\)$/
    );
  });

  it("counts files and folders apart in a clean forecast", () => {
    renderDialog({
      review: emptyReview({
        forecast: [
          { path: "/a", folder: false, reason: null },
          { path: "/b", folder: false, reason: null },
          { path: "/c", folder: true, reason: null },
          { path: "/d", folder: true, reason: null },
        ],
      }),
    });

    expect(
      screen.getByRole("button", {
        name: "Forecast for main content: overwrite in place expected for 2 files and 2 folders (drive check only)",
      })
    ).toBeInTheDocument();
  });

  it("shows no forecast when nothing was forecast", () => {
    renderDialog();
    expect(screen.queryByText(/Forecast/)).not.toBeInTheDocument();
  });
});
