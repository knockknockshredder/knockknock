import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { UnfinishedDeletions } from "@/components/shred/UnfinishedDeletions";
import type { UnfinishedRecordDto } from "@/types";

const { invokeMock, addLogEntry } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  addLogEntry: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@/contexts/ShredContext", () => ({
  useShred: () => ({ addLogEntry }),
}));

const RECORDS: UnfinishedRecordDto[] = [
  { id: "a", path: "/media/usb/.knockknock-01", reason: "unavailable" },
  { id: "b", path: "/data/.knockknock-02", reason: "protected_system" },
];

function backend(records: UnfinishedRecordDto[], removed = 0) {
  invokeMock.mockImplementation(async (command: string, args?: { id: string }) =>
    command === "discard_unfinished_record"
      ? records.filter((record) => record.id !== args?.id)
      : { removed, records }
  );
}

async function openDetails(user: ReturnType<typeof userEvent.setup>) {
  await user.click(
    await screen.findByRole("button", { name: /unfinished deletions: 2/i })
  );
}

describe("UnfinishedDeletions", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    addLogEntry.mockReset();
  });

  it("shows nothing when there are no records", async () => {
    backend([]);
    const { container } = render(<UnfinishedDeletions disabled={false} />);
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("unfinished_records")
    );
    expect(container).toBeEmptyDOMElement();
  });

  it("logs files recovery removed without calling them overwritten", async () => {
    backend([], 2);
    render(<UnfinishedDeletions disabled={false} />);
    await waitFor(() =>
      expect(addLogEntry).toHaveBeenCalledWith(
        "warning",
        "Leftover files removed after an interrupted deletion: 2. They may be recoverable.",
        { retain: true }
      )
    );
  });

  it("shows one line, and path and reason on request", async () => {
    const user = userEvent.setup();
    backend(RECORDS);
    render(<UnfinishedDeletions disabled={false} />);
    await screen.findByRole("button", { name: /unfinished deletions: 2/i });
    expect(screen.queryByText("/media/usb/.knockknock-01")).toBeNull();

    await openDetails(user);
    expect(screen.getByText("/media/usb/.knockknock-01")).toBeInTheDocument();
    expect(
      screen.getByText("The recorded location could not be confirmed")
    ).toBeInTheDocument();
    expect(
      screen.getByText("System or other user location is protected")
    ).toBeInTheDocument();
  });

  it("discards one record only after confirmation, by keyboard", async () => {
    const user = userEvent.setup();
    backend(RECORDS);
    render(<UnfinishedDeletions disabled={false} />);
    await openDetails(user);

    screen
      .getByRole("button", { name: "Discard /media/usb/.knockknock-01" })
      .focus();
    await user.keyboard("{Enter}");
    expect(
      await screen.findByText("Discarding does not delete any file.")
    ).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "discard_unfinished_record",
      expect.anything()
    );

    screen.getByRole("button", { name: "Discard record" }).focus();
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("discard_unfinished_record", {
        id: "a",
      })
    );
    await waitFor(() =>
      expect(screen.queryByText("/media/usb/.knockknock-01")).toBeNull()
    );
    expect(screen.getByText("/data/.knockknock-02")).toBeInTheDocument();
  });

  async function discardRecord(
    user: ReturnType<typeof userEvent.setup>,
    path: string
  ) {
    await user.click(
      screen.getByRole("button", { name: `Discard ${path}` })
    );
    await user.click(
      await screen.findByRole("button", { name: "Discard record" })
    );
  }

  it.each([
    ["/media/usb/.knockknock-01", "/data/.knockknock-02"],
    ["/data/.knockknock-02", "/media/usb/.knockknock-01"],
  ])("moves focus to a neighbouring record after discarding %s", async (gone, next) => {
    const user = userEvent.setup();
    backend(RECORDS);
    render(<UnfinishedDeletions disabled={false} />);
    await openDetails(user);

    await discardRecord(user, gone);

    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: `Discard ${next}` })
      ).toHaveFocus()
    );
  });

  it("hands focus back once the last record is discarded", async () => {
    const user = userEvent.setup();
    const onEmptied = vi.fn();
    backend([RECORDS[0]!]);
    render(<UnfinishedDeletions disabled={false} onEmptied={onEmptied} />);
    await user.click(
      await screen.findByRole("button", { name: /unfinished deletions: 1/i })
    );
    expect(onEmptied).not.toHaveBeenCalled();

    await discardRecord(user, RECORDS[0]!.path!);

    await waitFor(() => expect(onEmptied).toHaveBeenCalledOnce());
  });

  it("keeps the record when the confirmation is cancelled", async () => {
    const user = userEvent.setup();
    backend(RECORDS);
    render(<UnfinishedDeletions disabled={false} />);
    await openDetails(user);
    await user.click(
      screen.getByRole("button", { name: "Discard /data/.knockknock-02" })
    );
    await user.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(screen.getByText("/data/.knockknock-02")).toBeInTheDocument();
  });

  it("keeps the record and reports a failed discard", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "discard_unfinished_record") throw new Error("disk full");
      return { removed: 0, records: RECORDS };
    });
    render(<UnfinishedDeletions disabled={false} />);
    await openDetails(user);
    await user.click(
      screen.getByRole("button", { name: "Discard /data/.knockknock-02" })
    );
    await user.click(
      await screen.findByRole("button", { name: "Discard record" })
    );
    await waitFor(() =>
      expect(addLogEntry).toHaveBeenCalledWith(
        "error",
        expect.stringContaining("disk full")
      )
    );
    expect(screen.getByText("/data/.knockknock-02")).toBeInTheDocument();
  });

  it("names a damaged journal that has no path", async () => {
    const user = userEvent.setup();
    backend([{ id: "j", path: null, reason: "damaged_journal" }]);
    render(<UnfinishedDeletions disabled={false} />);
    await user.click(
      await screen.findByRole("button", { name: /unfinished deletions: 1/i })
    );
    expect(screen.getByText("Recovery journal is damaged")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Discard recovery journal" })
    ).toBeEnabled();
  });

  it("cannot discard while a deletion runs", async () => {
    const user = userEvent.setup();
    backend(RECORDS);
    render(<UnfinishedDeletions disabled />);
    await openDetails(user);
    expect(
      screen.getByRole("button", { name: "Discard /data/.knockknock-02" })
    ).toBeDisabled();
  });

  it("says so when the records cannot be read", async () => {
    invokeMock.mockRejectedValue(new Error("unavailable"));
    render(<UnfinishedDeletions disabled={false} />);
    await waitFor(() =>
      expect(addLogEntry).toHaveBeenCalledWith(
        "error",
        expect.stringContaining("Could not check for unfinished deletions")
      )
    );
  });
});
