import { describe, expect, it } from "vitest";
import type { RootResultDto, RootStatus, ShredFile } from "@/types";
import { isNextRunTarget } from "./shred-targets";

function baseFile(overrides: Partial<ShredFile> = {}): ShredFile {
  return {
    id: "1",
    path: "C:\\a.txt",
    name: "a.txt",
    size: 1,
    status: "pending",
    kind: "file",
    is_shortcut: false,
    shortcut_target: null,
    ...overrides,
  };
}

function resultOf(status: RootStatus): RootResultDto {
  return {
    target_id: "1",
    requested_path: "C:\\a.txt",
    kind: "file",
    status,
    root_removed: status === "overwritten" || status === "may_be_recoverable",
    files_overwritten: 0,
    files_may_be_recoverable: 0,
    files_failed: 0,
    files_not_started: 0,
    directories_removed: 0,
    links_removed: 0,
    bytes_overwritten: 0,
    write_check: "not_run",
    recoverable_reasons: [],
    failures: [],
    on_ssd: false,
  };
}

function fileWithResult(status: RootStatus): ShredFile {
  const finished = status === "overwritten" || status === "may_be_recoverable";
  return baseFile({
    status: finished ? "done" : "error",
    root_result: resultOf(status),
  });
}

describe("isNextRunTarget", () => {
  it("includes pending, failed and not started targets", () => {
    expect(isNextRunTarget(baseFile())).toBe(true);
    expect(isNextRunTarget(fileWithResult("failed"))).toBe(true);
    expect(isNextRunTarget(fileWithResult("not_started"))).toBe(true);
  });

  it("excludes finished, blocked and running targets", () => {
    expect(isNextRunTarget(fileWithResult("overwritten"))).toBe(false);
    expect(isNextRunTarget(fileWithResult("may_be_recoverable"))).toBe(false);
    expect(
      isNextRunTarget(baseFile({ status: "error", error: "blocked" }))
    ).toBe(false);
    expect(isNextRunTarget(baseFile({ status: "shredding" }))).toBe(false);
  });
});
