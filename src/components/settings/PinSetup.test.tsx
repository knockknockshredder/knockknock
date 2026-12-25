import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { PinSetup } from "./PinSetup";

vi.mock("@/contexts/ShredContext", () => ({
  // A change that never finishes.
  useShred: () => ({ changeVaultPin: () => new Promise(() => {}) }),
}));

describe("PinSetup", () => {
  it("cannot be dismissed while the PIN is being changed", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    render(
      <PinSetup open requireOldPin onOpenChange={onOpenChange} onPinSet={vi.fn()} />,
    );

    await user.type(screen.getByLabelText("Old PIN"), "111111");
    await user.type(screen.getByLabelText("NEW PIN"), "222222");
    await user.type(screen.getByLabelText("CONFIRM NEW PIN"), "222222");
    await user.click(screen.getByRole("button", { name: "Save PIN" }));
    await user.keyboard("{Escape}");
    await user.click(screen.getByRole("button", { name: "Close" }));

    expect(onOpenChange).not.toHaveBeenCalled();
  });
});
