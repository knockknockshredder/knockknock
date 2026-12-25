import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ShredProvider } from "@/contexts/ShredContext";
import { RightSidebar } from "./RightSidebar";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: () => Promise.resolve({ bins: [] }),
}));
vi.mock("@/components/shred/FileDropZone", () => ({
  FileDropZone: () => null,
}));

describe("RightSidebar", () => {
  it("offers the Trash below the targets", async () => {
    render(
      <ShredProvider>
        <RightSidebar />
      </ShredProvider>
    );
    expect(await screen.findByText("Empty")).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "Trash" })).toBeInTheDocument();
  });
});
