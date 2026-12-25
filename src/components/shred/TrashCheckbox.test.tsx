// src/components/shred/TrashCheckbox.test.tsx
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TrashCheckbox } from "./TrashCheckbox";
import type { TrashBin, TrashReason, TrashReport } from "@/types";

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

const WINDOWS_UA =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko)";
const MAC_UA =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko)";
const LINUX_UA =
  "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko)";

function setPlatform(ua: string) {
  Object.defineProperty(window.navigator, "userAgent", {
    value: ua,
    configurable: true,
  });
}

function bin(overrides: Partial<TrashBin> = {}): TrashBin {
  return { drive: "C:", error: null, items: [], bytes: 0, ...overrides };
}

function report(bins: TrashBin[]): TrashReport {
  return { bins };
}

function itemsReport(count = 3, bytes = 2048): TrashReport {
  const items = Array.from({ length: count }, (_, index) => `item-${index}`);
  return report([bin({ items, bytes })]);
}

function unreadableReport(error: TrashReason): TrashReport {
  return report([bin({ error })]);
}

function mockReport(result: TrashReport) {
  invokeMock.mockImplementation((command: string) => {
    if (command === "get_trash_report") return Promise.resolve(result);
    return Promise.resolve(undefined);
  });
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

function Harness({
  onCheckedChange,
}: {
  onCheckedChange?: (checked: boolean) => void;
}) {
  const [checked, setChecked] = useState(false);
  return (
    <TrashCheckbox
      checked={checked}
      onCheckedChange={(value) => {
        setChecked(value);
        onCheckedChange?.(value);
      }}
    />
  );
}

describe("TrashCheckbox", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    setPlatform(LINUX_UA);
  });

  it("labels the control Recycle Bin on Windows and Trash elsewhere", async () => {
    mockReport(itemsReport());
    setPlatform(WINDOWS_UA);
    const first = render(<Harness />);
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: "Recycle Bin" })).toBeEnabled()
    );
    first.unmount();

    setPlatform(MAC_UA);
    const second = render(<Harness />);
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: "Trash" })).toBeEnabled()
    );
    second.unmount();

    setPlatform(LINUX_UA);
    render(<Harness />);
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: "Trash" })).toBeEnabled()
    );
  });

  it("toggles with the keyboard and reports the change", async () => {
    mockReport(itemsReport());
    const onCheckedChange = vi.fn();
    const user = userEvent.setup();
    render(<Harness onCheckedChange={onCheckedChange} />);
    const checkbox = screen.getByRole("checkbox", { name: "Trash" });
    await waitFor(() => expect(checkbox).toBeEnabled());

    await user.tab();
    expect(checkbox).toHaveFocus();
    await user.keyboard(" ");
    expect(onCheckedChange).toHaveBeenCalledWith(true);
    expect(checkbox).toBeChecked();
  });

  it("shows the item count and size in one line and expands drives on click", async () => {
    mockReport(
      report([bin({ items: ["a", "b"], bytes: 2048 }), bin({ drive: "D:" })])
    );
    const user = userEvent.setup();
    render(<Harness />);

    const summary = await screen.findByRole("button", {
      name: "2 items · 2.00 KiB, show drives",
    });
    expect(summary).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("list", { name: "Trash by drive" })).not.toBeInTheDocument();

    await user.click(summary);
    expect(summary).toHaveAttribute("aria-expanded", "true");
    const drives = screen.getByRole("list", { name: "Trash by drive" });
    expect(drives).toHaveTextContent("C:");
    expect(drives).toHaveTextContent("2 items · 2.00 KiB");
    expect(drives).toHaveTextContent("D:");
    expect(drives).toHaveTextContent("Empty");

    await user.click(summary);
    expect(summary).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("list", { name: "Trash by drive" })).not.toBeInTheDocument();
  });

  it("is disabled with Empty when the bin is empty", async () => {
    mockReport(report([bin()]));
    const onCheckedChange = vi.fn();
    const user = userEvent.setup();
    render(<Harness onCheckedChange={onCheckedChange} />);

    const checkbox = screen.getByRole("checkbox", { name: "Trash" });
    await waitFor(() => expect(checkbox).toHaveAttribute("aria-disabled", "true"));
    expect(screen.getByText("Empty")).toBeInTheDocument();
    expect(checkbox).not.toBeChecked();
    await user.click(checkbox);
    expect(onCheckedChange).not.toHaveBeenCalled();

    const user2 = userEvent.setup();
    await user2.click(screen.getByRole("button", { name: "Empty, show drives" }));
    expect(screen.getByRole("list", { name: "Trash by drive" })).toHaveTextContent("Empty");
  });

  it.each<[string, TrashReason, string]>([
    [LINUX_UA, "link", "Location is a link"],
    [LINUX_UA, "not_a_directory", "Location is not a folder"],
    [LINUX_UA, "io", "Could not read location"],
    [LINUX_UA, "permission_denied", "Access denied"],
    [
      MAC_UA,
      "permission_denied",
      "Access denied — allow Full Disk Access in System Settings",
    ],
  ])("is disabled and says why (%#: %s %s)", async (ua, reason, copy) => {
    setPlatform(ua);
    mockReport(unreadableReport(reason));
    const user = userEvent.setup();
    render(<Harness />);

    const summary = await screen.findByRole("button", {
      name: `C: skipped: ${copy}, show drives`,
    });
    expect(screen.getByRole("checkbox", { name: "Trash" })).toHaveAttribute(
      "aria-disabled",
      "true"
    );
    await user.click(summary);
    expect(screen.getByRole("list", { name: "Trash by drive" })).toHaveTextContent(
      `Unreadable: ${copy}`
    );
  });

  it("disables the checkbox while loading and after a failed check", async () => {
    const pending = deferred<TrashReport>();
    invokeMock.mockImplementation(() => pending.promise);
    const first = render(<Harness />);
    const checkbox = screen.getByRole("checkbox", { name: "Trash" });
    expect(checkbox).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByText("Checking...")).toBeInTheDocument();
    first.unmount();

    invokeMock.mockRejectedValue(new Error("backend failed"));
    render(<Harness />);
    const failed = screen.getByRole("checkbox", { name: "Trash" });
    await waitFor(() => expect(failed).toHaveAttribute("aria-disabled", "true"));
    expect(screen.getByText("Trash could not be checked")).toBeInTheDocument();
  });

  it("keeps readable drives selectable and names the skipped one", async () => {
    mockReport(
      report([
        bin({ items: ["a"], bytes: 5 }),
        bin({ drive: "D:", error: "permission_denied" }),
      ])
    );
    const onCheckedChange = vi.fn();
    const user = userEvent.setup();
    render(<Harness onCheckedChange={onCheckedChange} />);
    const checkbox = screen.getByRole("checkbox", { name: "Trash" });
    await waitFor(() => expect(checkbox).toBeEnabled());

    await user.click(checkbox);
    expect(onCheckedChange).toHaveBeenCalledWith(true);
    await user.click(
      screen.getByRole("button", { name: "1 item · 5.00 B · D: skipped, show drives" })
    );
    expect(screen.getByRole("list", { name: "Trash by drive" })).toHaveTextContent(
      "Unreadable: Access denied"
    );
  });

  it("does not say Empty when an unreadable drive sits beside empty ones", async () => {
    mockReport(report([bin(), bin({ drive: "D:", error: "io" })]));
    render(<Harness />);

    expect(
      await screen.findByText("D: skipped: Could not read location")
    ).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "Trash" })).toHaveAttribute(
      "aria-disabled",
      "true"
    );
    expect(screen.queryByText("Empty")).not.toBeInTheDocument();
  });

  it("reads the bin again when the window gets the focus back", async () => {
    mockReport(report([bin()]));
    render(<Harness />);
    await screen.findByText("Empty");

    mockReport(itemsReport(1, 5));
    window.dispatchEvent(new Event("focus"));

    expect(await screen.findByText("1 item · 5.00 B")).toBeInTheDocument();
  });

  it("unticks itself when a refresh finds the bin empty", async () => {
    mockReport(itemsReport(1, 5));
    const onCheckedChange = vi.fn();
    const user = userEvent.setup();
    render(<Harness onCheckedChange={onCheckedChange} />);
    const checkbox = screen.getByRole("checkbox", { name: "Trash" });
    await waitFor(() => expect(checkbox).toBeEnabled());
    await user.click(checkbox);

    mockReport(report([bin()]));
    window.dispatchEvent(new Event("focus"));

    await waitFor(() => expect(onCheckedChange).toHaveBeenLastCalledWith(false));
    expect(checkbox).not.toBeChecked();
  });
});
