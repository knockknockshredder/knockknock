import type {
  CleanupStatus,
  FailureReason,
  RecoverableReason,
  RootResultDto,
  RootStatus,
  UnfinishedReason,
  WriteCheckOutcome,
} from "@/types";

/**
 * Interface copy for engine result codes. Each map is a `Record` keyed by the
 * exact union, so adding a code without copy breaks the type check.
 */
export const ROOT_STATUS_COPY: Record<RootStatus, string> = {
  overwritten: "Overwritten",
  may_be_recoverable: "Deleted, may be recoverable",
  failed: "Failed",
  not_started: "Not started",
};

/** Stop reports a root as not started even when part of it was processed. */
export function isStoppedPartway(result: RootResultDto): boolean {
  return (
    result.status === "not_started" &&
    [
      result.files_overwritten,
      result.files_may_be_recoverable,
      result.files_failed,
      result.directories_removed,
      result.links_removed,
      result.bytes_overwritten,
    ].some((count) => count > 0)
  );
}

export function rootStatusCopy(result: RootResultDto): string {
  return isStoppedPartway(result) ? "Stopped" : ROOT_STATUS_COPY[result.status];
}

export const RECOVERABLE_REASON_COPY: Record<RecoverableReason, string> = {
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
  download_note_in_metadata: "The small \"downloaded from\" note may remain",
  changed_after_overwrite: "May have changed after the overwrite",
};

export const FAILURE_REASON_COPY: Record<FailureReason, string> = {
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
};

export const UNFINISHED_REASON_COPY: Record<UnfinishedReason, string> = {
  ...FAILURE_REASON_COPY,
  unavailable: "The recorded location could not be confirmed",
  different_item: "A different item is there now",
  old_record: "Record from an older version cannot be checked",
  damaged_journal: "Recovery journal is damaged",
};

export const WRITE_CHECK_OUTCOME_COPY: Record<WriteCheckOutcome, string> = {
  not_run: "Write check not run",
  passed: "Write check passed",
  passed_cached: "Write check passed from the system cache, not read from the drive",
  failed: "Write check failed",
};

export const CLEANUP_STATUS_COPY: Record<CleanupStatus, string> = {
  done: "Free space was trimmed",
  not_checked: "Could not confirm whether free space was trimmed",
  declined: "Free-space cleanup was declined",
  unsupported: "Free-space cleanup is not supported",
  failed: "Free-space cleanup failed",
  not_started: "Free-space cleanup not started",
};

export const WINDOWS_CLEANUP_STATUS_COPY: Partial<
  Record<CleanupStatus, string>
> = {
  not_checked: "Windows does not confirm whether it worked",
};

export function cleanupStatusCopy(
  status: CleanupStatus,
  onWindows: boolean
): string {
  return (
    (onWindows ? WINDOWS_CLEANUP_STATUS_COPY[status] : undefined) ??
    CLEANUP_STATUS_COPY[status]
  );
}
