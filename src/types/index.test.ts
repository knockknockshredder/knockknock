import { describe, expect, expectTypeOf, it } from "vitest";
import type {
  BatchRootResult,
  DeletionMethod,
  ExecuteRootRequest,
  ExecuteRootsRequest,
  FailureReason,
  FileFailureDto,
  RecoverableReason,
  OverwriteStatus,
  RootResultDto,
  RootStatus,
  ShredStatus,
  TargetAvailability,
  TargetKind,
  TargetMetadataDto,
  VaultSchemaSource,
  VaultTarget,
  WriteCheck,
  WriteCheckOutcome,
} from "./index";

describe("root execution contract", () => {
  it("defines exact snake-case enum unions", () => {
    expectTypeOf<TargetKind>().toEqualTypeOf<
      "file" | "directory" | "link" | "unknown_legacy"
    >();
    expectTypeOf<TargetAvailability>().toEqualTypeOf<"ready" | "missing" | "blocked">();
    expectTypeOf<RootStatus>().toEqualTypeOf<
      "overwritten" | "may_be_recoverable" | "failed" | "not_started"
    >();
    expectTypeOf<RecoverableReason>().toEqualTypeOf<
      | "filesystem_not_in_place"
      | "filesystem_unknown"
      | "shared_extents"
      | "compressed"
      | "sparse"
      | "data_journaling"
      | "stored_in_metadata"
      | "allocation_unknown"
      | "overwrite_incomplete"
      | "write_check_failed"
      | "stream_overwrite_failed"
      | "removal_not_confirmed"
      | "encrypted"
      | "download_note_in_metadata"
      | "changed_after_overwrite"
    >();
    expectTypeOf<FailureReason>().toEqualTypeOf<
      | "not_found"
      | "permission_denied"
      | "in_use"
      | "read_only_filesystem"
      | "hard_link"
      | "link"
      | "network"
      | "protected_system"
      | "protected_mount_root"
      | "protected_home"
      | "app_folder"
      | "other_mount"
      | "special_file"
      | "too_deep"
      | "changed"
      | "kind_mismatch"
      | "duplicate_target"
      | "invalid_path"
      | "unsupported_method"
      | "browser_not_closed"
      | "folder_not_empty"
      | "io"
    >();
    expectTypeOf<VaultSchemaSource>().toEqualTypeOf<"v1" | "v2">();
    expectTypeOf<DeletionMethod>().toEqualTypeOf<
      "automatic" | "legacy_three_pass"
    >();
    expectTypeOf<WriteCheck>().toEqualTypeOf<"off" | "spot" | "full">();
    expectTypeOf<WriteCheckOutcome>().toEqualTypeOf<
      "not_run" | "passed" | "passed_cached" | "failed"
    >();
    expectTypeOf<OverwriteStatus>().toEqualTypeOf<
      "not_started" | "partial" | "completed"
    >();
    expectTypeOf<ShredStatus>().toEqualTypeOf<
      | { type: "Shredding" }
      | { type: "Complete" }
      | { type: "Warning"; message: string }
      | { type: "Error"; message: string }
    >();
  });

  it("round-trips every DTO fixture without changing its shape", () => {
    const target: VaultTarget = { path: "C:\\selected\\root", kind: "directory" };
    const metadata: TargetMetadataDto = {
      path: target.path,
      kind: target.kind,
      availability: "ready",
      reason: null,
      name: "root",
      size: 42,
    };
    const request: ExecuteRootRequest = {
      target_id: "target-1",
      path: target.path,
      kind: target.kind,
    };
    const requests: ExecuteRootsRequest = { roots: [request] };
    const failure: FileFailureDto = {
      path: "C:\\selected\\root\\child",
      reason: "permission_denied",
      content_overwritten: false,
      detail: "Access is denied",
    };
    const result: RootResultDto = {
      target_id: "target-1",
      requested_path: target.path,
      kind: target.kind,
      status: "failed",
      root_removed: false,
      files_overwritten: 0,
      files_may_be_recoverable: 1,
      files_failed: 1,
      files_not_started: 0,
      directories_removed: 0,
      links_removed: 0,
      bytes_overwritten: 42,
      write_check: "failed",
      recoverable_reasons: [{ reason: "filesystem_unknown", count: 1 }],
      failures: [failure],
      on_ssd: false,
    };
    const batch: BatchRootResult = { run_id: "run-1", roots: [result] };

    for (const fixture of [target, metadata, request, requests, failure, result, batch]) {
      expect(JSON.parse(JSON.stringify(fixture))).toEqual(fixture);
    }
  });

  it("rejects invalid enum literals", () => {
    expectTypeOf<"unknown">().not.toMatchTypeOf<TargetKind>();
    expectTypeOf<"unavailable">().not.toMatchTypeOf<TargetAvailability>();
    expectTypeOf<"pending">().not.toMatchTypeOf<RootStatus>();
    expectTypeOf<"destroyed">().not.toMatchTypeOf<RootStatus>();
    expectTypeOf<"v3">().not.toMatchTypeOf<VaultSchemaSource>();
  });
});
