import { describe, expect, it } from "vitest";
import type {
  RootResultDto,
  CleanupStatus,
  FailureReason,
  RecoverableReason,
  RootStatus,
  WriteCheckOutcome,
} from "@/types";
import {
  CLEANUP_STATUS_COPY,
  FAILURE_REASON_COPY,
  RECOVERABLE_REASON_COPY,
  ROOT_STATUS_COPY,
  rootStatusCopy,
  WINDOWS_CLEANUP_STATUS_COPY,
  WRITE_CHECK_OUTCOME_COPY,
  cleanupStatusCopy,
} from "./outcome-copy";

const ROOT_STATUSES: RootStatus[] = [
  "overwritten",
  "may_be_recoverable",
  "failed",
  "not_started",
];

const RECOVERABLE_REASONS: RecoverableReason[] = [
  "filesystem_not_in_place",
  "filesystem_unknown",
  "shared_extents",
  "compressed",
  "sparse",
  "data_journaling",
  "stored_in_metadata",
  "allocation_unknown",
  "overwrite_incomplete",
  "write_check_failed",
  "stream_overwrite_failed",
  "removal_not_confirmed",
  "encrypted",
  "download_note_in_metadata",
  "changed_after_overwrite",
];

const FAILURE_REASONS: FailureReason[] = [
  "not_found",
  "permission_denied",
  "in_use",
  "read_only_filesystem",
  "hard_link",
  "link",
  "network",
  "protected_system",
  "protected_mount_root",
  "protected_home",
  "app_folder",
  "other_mount",
  "special_file",
  "too_deep",
  "changed",
  "kind_mismatch",
  "duplicate_target",
  "invalid_path",
  "unsupported_method",
  "browser_not_closed",
  "folder_not_empty",
  "io",
];

const WRITE_CHECK_OUTCOMES: WriteCheckOutcome[] = [
  "not_run",
  "passed",
  "passed_cached",
  "failed",
];

const CLEANUP_STATUSES: CleanupStatus[] = [
  "done",
  "not_checked",
  "declined",
  "unsupported",
  "failed",
  "not_started",
];

function expectOneShortLinePerCode(
  map: Record<string, string>,
  codes: string[],
) {
  expect(Object.keys(map).sort()).toEqual([...codes].sort());
  for (const code of codes) {
    const copy = map[code];
    expect(copy.trim()).not.toBe("");
    expect(copy).not.toContain("\n");
  }
}

describe("outcome copy", () => {
  it("maps every root status to one short line", () => {
    expectOneShortLinePerCode(ROOT_STATUS_COPY, ROOT_STATUSES);
    expect(ROOT_STATUS_COPY).toEqual({
      overwritten: "Overwritten",
      may_be_recoverable: "Deleted, may be recoverable",
      failed: "Failed",
      not_started: "Not started",
    });
  });

  it("maps every recoverable reason to one short line", () => {
    expectOneShortLinePerCode(RECOVERABLE_REASON_COPY, RECOVERABLE_REASONS);
    expect(RECOVERABLE_REASON_COPY).toEqual({
      filesystem_not_in_place: "Filesystem does not overwrite files in place",
      filesystem_unknown: "Filesystem is not confirmed to overwrite in place",
      shared_extents: "Storage blocks are shared with another file",
      compressed: "File is compressed",
      sparse: "File is sparse",
      data_journaling: "Filesystem journal may hold older data",
      stored_in_metadata: "File data is stored in filesystem metadata",
      allocation_unknown: "Could not check where the file is stored",
      overwrite_incomplete: "Overwrite did not cover the whole file",
      write_check_failed: "Write check did not pass",
      stream_overwrite_failed: "Named data stream was not overwritten",
      removal_not_confirmed: "Removal could not be confirmed",
      encrypted: "File is encrypted",
      download_note_in_metadata:
        "The small \"downloaded from\" note may remain",
      changed_after_overwrite: "May have changed after the overwrite",
    });
  });

  it("maps every failure reason to one short line", () => {
    expectOneShortLinePerCode(FAILURE_REASON_COPY, FAILURE_REASONS);
    expect(FAILURE_REASON_COPY).toEqual({
      not_found: "Not found",
      permission_denied: "Permission denied",
      in_use: "File is in use",
      read_only_filesystem: "Drive is read-only",
      hard_link: "File has multiple hard links",
      link: "Links are not allowed as targets",
      network: "Network location is not supported",
      protected_system: "System or other user location is protected",
      protected_mount_root: "Mount root is protected",
      protected_home: "Home folder is protected",
      app_folder: "KnockKnock's own folder is protected",
      other_mount: "Inside another mounted drive",
      special_file: "Special file",
      too_deep: "Folder is nested too deeply",
      changed: "Item changed during deletion",
      kind_mismatch: "Item type does not match",
      duplicate_target: "Target is listed more than once",
      invalid_path: "Invalid path",
      unsupported_method: "Deletion method is not supported for this location",
      browser_not_closed: "Browser could not be closed",
      folder_not_empty: "Folder is not empty",
      io: "Input/output error",
    });
  });

  it("maps every write check outcome to one short line", () => {
    expectOneShortLinePerCode(WRITE_CHECK_OUTCOME_COPY, WRITE_CHECK_OUTCOMES);
    expect(WRITE_CHECK_OUTCOME_COPY).toEqual({
      not_run: "Write check not run",
      passed: "Write check passed",
      passed_cached: "Write check passed from the system cache, not read from the drive",
      failed: "Write check failed",
    });
  });

  it("maps every cleanup status to one short line", () => {
    expectOneShortLinePerCode(CLEANUP_STATUS_COPY, CLEANUP_STATUSES);
    expect(CLEANUP_STATUS_COPY).toEqual({
      done: "Free space was trimmed",
      not_checked: "Could not confirm whether free space was trimmed",
      declined: "Free-space cleanup was declined",
      unsupported: "Free-space cleanup is not supported",
      failed: "Free-space cleanup failed",
      not_started: "Free-space cleanup not started",
    });
    expect(WINDOWS_CLEANUP_STATUS_COPY).toEqual({
      not_checked: "Windows does not confirm whether it worked",
    });
    expect(cleanupStatusCopy("not_checked", true)).toBe(
      "Windows does not confirm whether it worked"
    );
    expect(cleanupStatusCopy("not_checked", false)).toBe(
      "Could not confirm whether free space was trimmed"
    );
    expect(cleanupStatusCopy("failed", true)).toBe("Free-space cleanup failed");
  });

  it("never claims more than the engine reports", () => {
    const allCopy = [
      ...Object.values(ROOT_STATUS_COPY),
      ...Object.values(RECOVERABLE_REASON_COPY),
      ...Object.values(FAILURE_REASON_COPY),
      ...Object.values(WRITE_CHECK_OUTCOME_COPY),
      ...Object.values(CLEANUP_STATUS_COPY),
    ].join(" ");
    expect(allCopy).not.toMatch(/securely|permanently|unrecoverable/i);
  });
});

describe("root status text", () => {
  const untouched: RootResultDto = {
    target_id: "1",
    requested_path: "/dir",
    kind: "directory",
    status: "not_started",
    root_removed: false,
    files_overwritten: 0,
    files_may_be_recoverable: 0,
    files_failed: 0,
    files_not_started: 3,
    directories_removed: 0,
    links_removed: 0,
    bytes_overwritten: 0,
    write_check: "not_run",
    recoverable_reasons: [],
    failures: [],
    on_ssd: false,
  };

  it("keeps Not started for an untouched item", () => {
    expect(rootStatusCopy(untouched)).toBe("Not started");
  });

  it.each([
    "files_overwritten",
    "files_may_be_recoverable",
    "files_failed",
    "directories_removed",
    "links_removed",
    "bytes_overwritten",
  ] as const)("says Stopped once %s is above zero", (count) => {
    expect(rootStatusCopy({ ...untouched, [count]: 1 })).toBe("Stopped");
  });

  it("leaves other statuses alone", () => {
    expect(
      rootStatusCopy({ ...untouched, status: "failed", files_failed: 1 })
    ).toBe("Failed");
  });
});
