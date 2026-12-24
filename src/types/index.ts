// src/types/index.ts

export type Section = "home" | "settings";

export interface ShredFile {
  id: string;
  path: string;
  name: string;
  size: number;
  status: "pending" | "shredding" | "done" | "error";
  error?: string;
  kind: TargetKind;
  is_shortcut: boolean;
  shortcut_target: string | null;
  /** Per-root result from the last typed execution result. */
  root_result?: RootResultDto;
}

/**
 * Metadata returned by the Rust `validate_paths` command.
 * `kind` is the classification the shredder will see: `directory` for a
 * preserved folder root, `link` for real filesystem links, `file` for regular
 * files and `.lnk` shell shortcuts (file data). `is_shortcut` flags `.lnk`
 * shell shortcuts, NTFS symlinks, junctions, and Unix symlinks. `shortcut_target`
 * is the resolved target path when classification found one (null for normal
 * files and directories).
 */
export interface FileMetadata {
  path: string;
  name: string;
  size: number;
  kind: TargetKind;
  is_shortcut: boolean;
  shortcut_target: string | null;
}

/** A selected path refused by `validate_paths`, with its stable reason code. */
export interface RefusedPath {
  path: string;
  reason: FailureReason;
}

/**
 * A deletion that recovery could not finish. `id` names the journal record for
 * discarding; `path` is the leftover file, absent when the journal itself
 * cannot be read.
 */
export interface UnfinishedRecordDto {
  id: string;
  path: string | null;
  reason: UnfinishedReason;
}

export interface UnfinishedReportDto {
  /** Files recovery removed since the last report; never "overwritten". */
  removed: number;
  records: UnfinishedRecordDto[];
}

export type UnfinishedReason =
  | FailureReason
  | "unavailable"
  | "different_item"
  | "old_record"
  | "damaged_journal";

export type LogLevel = "info" | "success" | "warning" | "error" | "command";

export interface LogEntry {
  id: string;
  timestamp: Date;
  level: LogLevel;
  message: string;
  /** Stays in the log when a finished run clears it automatically. */
  retain?: boolean;
}

/**
 * Stable code from the backend: the saved list was stored or removed, but its
 * old content could not be erased.
 */
export type EraseWarning = "saved_list_erase_failed";

export type PinWarning = "pin_changed_with_error";

/**
 * Deletion method (v2 policy). Mirrors backend `DeletionMethod` snake_case
 * serialization in `src-tauri/src/shredder/types.rs`.
 */
export type DeletionMethod = "automatic" | "legacy_three_pass";

/**
 * Final-state write check mode (v2 policy). Mirrors backend `WriteCheck`
 * snake_case serialization in `src-tauri/src/shredder/types.rs`.
 */
export type WriteCheck = "off" | "spot" | "full";

/**
 * Outcome of the final-state write check. Mirrors backend
 * `WriteCheckOutcome` snake_case serialization.
 */
export type WriteCheckOutcome =
  | "not_run"
  | "passed"
  | "passed_cached"
  | "failed";

/**
 * Per-file overwrite state. Mirrors backend `OverwriteState` snake_case
 * serialization (engine-internal).
 */
export type OverwriteStatus = "not_started" | "partial" | "completed";

export interface DetectedBrowser {
  id: string;
  name: string;
  icon: string;
  runningState: BrowserRunningStatus;
  profiles: BrowserProfile[];
}

/** Mirrors backend `BrowserRunningStatus`: only `closed` permits cleanup. */
export type BrowserRunningStatus = "closed" | "running" | "unknown";

/**
 * Mirrors backend `BrowserRunningCheck` (camelCase serialization) — the
 * lightweight running-state request for already-known browsers/profiles.
 */
export interface BrowserRunningCheck {
  browserId: string;
  profilePaths: string[];
}

/**
 * Mirrors backend `BrowserRunningState` (camelCase serialization). `unknown`
 * is fail-closed and is never treated as a browser being closed.
 */
export interface BrowserRunningState {
  browserId: string;
  state: BrowserRunningStatus;
}

export interface BrowserProfile {
  id: string;
  name: string;
  path: string;
  size: number;
  selected: boolean;
}

/** Matches backend ShredStatus tagged enum serialization */
export type ShredStatus =
  | { type: "Shredding" }
  | { type: "Complete" }
  | { type: "Warning"; message: string }
  | { type: "Error"; message: string };

export interface ProgressEvent {
  file_path: string;
  file_size: number;
  bytes_written: number;
  current_pass: number;
  total_passes: number;
  speed_bytes_per_sec: number;
  estimated_time_remaining_secs: number;
  status: ShredStatus;
}

export interface ProgressState {
  current: number;
  total: number;
  percent: number;
  currentFile: string;
}

/** Matches backend LogObfuscation enum. Serialized to backend as snake_case string. */
export type LogObfuscation = "none" | "numbered" | "partial_mask";

/**
 * Drive classification. Mirrors backend `DriveType` snake_case
 * serialization in `src-tauri/src/drive/mod.rs`.
 */
export type DriveType =
  | "ssd"
  | "hdd"
  | "network"
  | "usb_ssd"
  | "usb_hdd"
  | "unknown";

/** Mirrors backend `DriveInfo` in `src-tauri/src/drive/mod.rs`. */
export interface DriveInfo {
  drive_letter: string;
  drive_type: DriveType;
  label: string;
  total_bytes: number;
  free_bytes: number;
}

export type TargetKind = "file" | "directory" | "link" | "unknown_legacy";

export type TargetAvailability = "ready" | "missing" | "blocked";

export type RootStatus =
  | "overwritten"
  | "may_be_recoverable"
  | "failed"
  | "not_started";

export type RecoverableReason =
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
  | "changed_after_overwrite";

export type FailureReason =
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
  | "io";

export interface ProtectedReviewItem {
  path: string;
  reason: FailureReason;
}

export interface BlockedReviewItem {
  path: string;
  reason: FailureReason;
}

export interface ReviewBrowserToClose {
  browser_id: string;
  name: string;
}

export interface CleanupOffer {
  free_space: boolean;
  restart_to_finish: boolean;
}

/** Expected before the run, not a result. */
export interface ForecastItem {
  path: string;
  /** Judged by its drive only; the files inside were not looked at. */
  folder: boolean;
  /** `null` when overwriting in place is expected. */
  reason: RecoverableReason | null;
}

export interface DeletionReview {
  read_only: string[];
  protected: ProtectedReviewItem[];
  blocked: BlockedReviewItem[];
  browsers_to_close: ReviewBrowserToClose[];
  cleanup: CleanupOffer;
  protect_system_files: boolean;
  forecast: ForecastItem[];
  shadow_copies_possible: boolean;
}

export type CleanupStatus =
  | "done"
  | "not_checked"
  | "declined"
  | "unsupported"
  | "failed"
  | "not_started";

export interface CleanupStepDto {
  volume: string;
  status: CleanupStatus;
  detail: string;
}

export type VaultSchemaSource = "v1" | "v2";

export interface VaultTarget {
  path: string;
  kind: TargetKind;
}

export interface TargetMetadataDto {
  path: string;
  kind: TargetKind;
  availability: TargetAvailability;
  reason: string | null;
  name: string;
  size: number;
}

export interface ExecuteRootRequest {
  target_id: string;
  path: string;
  kind: TargetKind;
}

export interface ExecuteRootsRequest {
  roots: ExecuteRootRequest[];
}

export interface FileFailureDto {
  path: string;
  reason: FailureReason;
  content_overwritten: boolean;
  /** Technical diagnostic, not interface copy. */
  detail: string;
}

export interface ReasonCountDto {
  reason: RecoverableReason;
  count: number;
}

export interface RootResultDto {
  target_id: string;
  requested_path: string;
  kind: TargetKind;
  status: RootStatus;
  root_removed: boolean;
  files_overwritten: number;
  files_may_be_recoverable: number;
  files_failed: number;
  files_not_started: number;
  directories_removed: number;
  links_removed: number;
  bytes_overwritten: number;
  /** Aggregate final-state write check across the root's files. */
  write_check: WriteCheckOutcome;
  /** Also counts folders and links. */
  recoverable_reasons: ReasonCountDto[];
  failures: FileFailureDto[];
  on_ssd: boolean;
}

export interface BatchRootResult {
  run_id: string;
  roots: RootResultDto[];
}

/** Mirrors backend `TrashReason` snake_case serialization. */
export type TrashReason =
  | "permission_denied"
  | "link"
  | "not_a_directory"
  | "unsafe_trash"
  | "io";

/** Mirrors backend `TrashBinState` snake_case serialization. */
export type TrashBinState = "readable" | "unreadable";

/** Mirrors backend `TrashItem` in `crates/knockknock-engine/src/trash/mod.rs`. */
export interface TrashItem {
  id: string;
  content_path: string;
  info_path: string | null;
  original_path: string | null;
  size: number;
}

/** Mirrors backend `TrashBin` in `crates/knockknock-engine/src/trash/mod.rs`. */
export interface TrashBin {
  id: string;
  drive: string;
  location: string;
  state: TrashBinState;
  reason: TrashReason | null;
  items: TrashItem[];
  bytes: number;
}

/** Mirrors backend `TrashTotals` in `crates/knockknock-engine/src/trash/mod.rs`. */
export interface TrashTotals {
  items: number;
  bytes: number;
}

/** Mirrors backend `TrashReport` in `crates/knockknock-engine/src/trash/mod.rs`. */
export interface TrashReport {
  bins: TrashBin[];
  totals: TrashTotals;
}
