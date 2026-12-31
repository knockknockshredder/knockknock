# Changelog

All notable changes to KnockKnock will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.8.0] — 2026-12-31

### "Native interface and presets"

The interface is now native Rust, built with GPUI, and presets replace the single target list. The deletion methods and the limits of file-level deletion are unchanged.

### Upgrading from 0.7.1 or older

Close the old version and put the new application in the same folder, next to `KnockKnock-data`. The PIN, settings, and unfinished deletions are kept, and the saved list becomes the preset "Saved list". The release files have new names, so remove the old file yourself. Older versions cannot open the presets saved by 0.8.0.

### Added

- **Presets** — Named presets hold files, folders, browser profiles, and the Recycle Bin or Trash. Several can be deleted together; an item in more than one is deleted once. Removing a preset never touches the files in it.
- **Clipboard in a preset** — Deleting the preset empties the clipboard. Clipboard history, synced copies, and copies held by other programs are not cleared. The format of the saved list is new; the list of an older version is still read.
- **Administrator rights in the review** — Before anything is deleted, the review says how many items this user may not delete but an administrator (root) could, and lists them. With a checkbox, off by default, a one-time helper deletes them after one system prompt, on Windows, macOS, and Linux. The log says whether the rights were given and how many files and folders were deleted with them.
- **FileVault in the report** — On macOS, when deleted data may be recoverable, the report says whether FileVault protects the Mac's own drive.
- **Work without a PIN** — The first start no longer requires a PIN. Without one, presets last until the app closes.

### Changed

- **Native interface** — Tauri, React, and the system WebView are no longer used. The `webview` folder that older versions left in `KnockKnock-data` is removed at the first start.
- **Retry as administrator** — While KnockKnock runs, no other program can replace its `.exe` before the administrator prompt.
- **Saved list** — The list of an older version becomes the preset "Saved list". Settings, PIN, and unfinished deletions are kept.
- **Wrong PIN** — The fifth wrong try starts a wait of 30 seconds, doubled by each further one up to 5 minutes. Before, the third started a wait of 5 minutes.
- **PIN for Stop** — The PIN is now checked by the code that stops a deletion, not only asked for by the dialog.
- **Overwrite method and write check** — Now chosen in Settings.
- **Try again** — Retries only the items that were not deleted, after a new review.
- **Log** — Shows the real steps of each file while a deletion runs. It is kept in memory only.
- **Release files** — Now named `KnockKnock-Shredder-windows-x64.exe`, `KnockKnock-Shredder-macos-arm64.dmg`, and `KnockKnock-Shredder-linux-x64.AppImage`.

### Fixed

- **PIN switch** — A PIN created at the first start is shown as on in Settings ([#11](https://github.com/knockknockshredder/knockknock/issues/11)).
- **Delete button** — Its text stays on one line whatever is selected ([#10](https://github.com/knockknockshredder/knockknock/issues/10)).
- **Find inside folders** — Find also lists files and folders at any depth inside the added folders. It does not change what is deleted.
- **Notification name on Windows** — Notifications show "KnockKnock" instead of the app's identifier.
- **NVMe drives on Linux** — A local drive that Linux lists as a multipath device is no longer reported as "may be recoverable" for that reason alone.
- **Trash on Linux** — A single mounted file is no longer listed as a drive that could not be read ([#9](https://github.com/knockknockshredder/knockknock/issues/9)).

## [0.7.1] — 2026-12-26

### Fixed

- **macOS signature** — The app bundle now has a complete ad-hoc signature. In 0.7.0 it was incomplete, so macOS could report a downloaded copy as damaged. The app is still not notarized by Apple, so macOS may ask for approval on first launch; see the [README](https://github.com/knockknockshredder/knockknock/blob/main/README.md#macos).
- **First PIN screen** — It no longer says that the PIN is asked for before every deletion, which is a setting that is off at first. Cancel and ✕, which did nothing there, are gone.
- **Recycle Bin / Trash messages** — The log counts items instead of items plus their hidden records, and no longer starts with a line about 0 files.
- **Forecast** — It says "at least" when a selected folder's files were not looked at, since more items may stay recoverable.

## [0.7.0] — 2026-12-25

### "Reliable Deletion & Honest Results"

One failed item no longer stops the rest, each result says whether data was really overwritten, and the Recycle Bin / Trash can be deleted from the Files section.

### Added

- **Recycle Bin / Trash** — A checkbox in the Files section deletes the current user's Recycle Bin (Windows) or Trash (macOS, Linux) the same way as selected files: same confirmation, PIN, per-item results, Stop and free-space cleanup. It is unticked by default and never ticked by KnockKnock. Network drives and other users' bins are left out. See [LIMITATIONS.md](LIMITATIONS.md#recycle-bin-and-trash).
- **Unfinished deletions** — Deletions interrupted after a file was renamed are finished at the next start. What cannot be finished is listed with a reason and can be discarded.
- **Review before deletion** — The confirmation screen lists read-only files, protected and blocked items, browsers that will close, and available cleanup options.
- **Per-item results** — Each selected item is processed on its own; a failure does not stop the remaining items, and every failure stays listed with its path and reason. A folder remains if something inside it could not be removed.
- **Protect system files setting** — On by default. Covers the running system and other accounts on it, the home folder, and mount roots; a second system installed on another drive is not covered. Protected locations are re-checked in the deletion path, and KnockKnock's own program and data folder are always refused. The protected and deliberately unprotected places for each system are listed in [ARCHITECTURE.md](ARCHITECTURE.md#protect-system-files).
- **Optional free-space cleanup** — Off by default. After deletion, KnockKnock can ask the operating system to trim free space on affected volumes. It covers all free space on the volume and never changes a deletion result. Stop skips a requested cleanup. On Linux it uses `fstrim` with one admin prompt per volume; on Windows it uses `Defrag.exe /L` and does not confirm whether the trim happened; on macOS it offers only a restart hint.
- **Browser closing before cleanup** — Before deleting selected browser data, KnockKnock closes the selected browser and confirms it has exited. Closing the browser also closes its other profiles. KnockKnock checks the browser again before every file. If the browser cannot be confirmed closed before cleanup, its data is not touched. If it runs again, cleanup stops before writing further files. Only processes in the selected browser's recognised installation and owned by the current user are ended.
- **Saved list erasure** — When the list changes, KnockKnock overwrites the previous saved copy; an empty list removes the saved-list file. The PIN and settings stay. Failed and not-started targets stay in the list. Some copies may remain; see [LIMITATIONS.md](LIMITATIONS.md#encrypted-target-list).
- **Overwrite forecast** — Before deletion, the confirmation lists items whose main content may stay recoverable after the overwrite and why, and notes when Windows shadow copies may exist.
- **Read-only files** — Read-only files and folders that KnockKnock can change are made writable for deletion; changed read-only state is put back if an item stays. On Unix only entries owned by the current user are changed; on Windows, access rights decide, not ownership.
- **Named streams** — On Windows, named data streams of selected files and folders are overwritten before removal.

### Changed

- **Overwritten results** — A removed item is reported as overwritten only when the storage kept its content and streams in place, the length is unchanged, every pass and sync succeeded, the write check did not fail and the removal was confirmed. Otherwise it is reported as may be recoverable with a reason; recovery never reports a removed file as overwritten.
- **Write check source** — The write check reads from the drive itself. A file that could only be read back from memory is reported as may be recoverable, not as overwritten.
- **Stopped items** — A partly processed item with no failure is shown as Stopped, not Not started.
- **Removal of a folder's files** — The files are overwritten one by one, then renamed and deleted together, with random temporary names. The recovery journal's replaced content is overwritten.
- **Deletion locations** — Files and folders on any local drive can be selected, not only inside the home folder. On Windows, fixed, removable and RAM drives can be processed. With **Protect system files** off, a whole drive or filesystem root can be selected; its contents are deleted and the root stays. Network locations and volumes mounted inside a selected folder are refused.
- **Confirmation scope** — Only targets and browser profiles shown when the confirmation opens are processed; items added later stay in the list.
- **Legacy 3-pass validation** — Each target's volume is checked before that target is changed. A volume not confirmed as a magnetic HDD fails that target while other targets continue.

### Fixed

- **Linux startup** — The app no longer exits during startup with "a webview with label `main` already exists", and no longer creates a web data folder in `~/.local/share` while starting.
- **Interrupted PIN change** — If KnockKnock closes during a PIN change, one PIN still opens the saved list afterwards. Before, the list could become unreadable. A second PIN change is refused while one is running.
- **FAT32 and exFAT on Windows** — A mounted FAT32 volume no longer stops deletion, and a drive that cannot answer for its system folders no longer stops deletion on other drives.

## [0.6.0] — 2026-08-16

### "Secure Shredding Engine V2 & Browser Cleanup Safety"

This release completes the V2 shredding pipeline and applies the same fail-closed safety model to selected browser data. It adds policy-driven deletion and write-check controls, stronger cancellation and verification behavior, and clearer progress and failure reporting.

### Added

- **Secure root execution** — Files and folders are processed through the handle-relative V2 engine with identity checks, no-follow semantics, journaling, and platform-specific safeguards.
- **Deletion method selection** — Choose the automatic storage-aware method or the legacy three-pass HDD compatibility method.
- **Final-state write checks** — Configure no check, a spot check, or a full read-back check after the final overwrite pass.
- **Browser running-state detection** — Supported browser profiles are inspected before cleanup and cleanup is blocked when the browser is running or its state cannot be determined.
- **Regression coverage** — Added frontend and backend coverage for deletion policies, browser detection and cleanup gates, cancellation, verification, and non-target preservation.

### Changed

- **Browser support scope** — Unsupported and unreliable browser integrations are no longer exposed; Safari cleanup is deferred until a reliable running-state policy exists.
- **Progress and review UI** — Progress stages and overwrite pass information now reflect the active operation, while final review and confirmation copy describe the actual deletion policy.
- **Fail-closed cleanup** — Browser inspection and fixed-path failures remain visible and prevent destructive cleanup instead of being treated as safe-to-proceed conditions.

### Fixed

- **Cancellation lifecycle** — Cancellation respects active-file boundaries and preserves operation/session state across concurrent or repeated requests.
- **Write-check safety** — Spot verification avoids buffer overflows and final write-check outcomes are enforced before reporting success.
- **Link and media safeguards** — Link targets and unsupported USB/media conditions are rejected before destructive execution.
- **Browser cleanup reporting** — Collection, inspection, and cleanup failures are propagated through IPC and completion notifications are emitted only after cleanup finishes.

## [0.5.0] — 2026-08-02

### "Secure Folder Shredding & Persistent Vault Targets"

This release delivers two headline capabilities: folders are now first-class shred targets executed through a new handle-relative secure engine, and vault targets persist across restarts as typed, encrypted entries that auto-restore after PIN unlock. The tray gains quick-shred, notifications, and clipboard wipe, and the startup gate now offers forgot-PIN recovery.

### Added

#### Secure folder shredding
- **Folder shredding** — Folders are now first-class shred targets. The shred list can contain files and folders together, and each folder is recursively shredded through a single secure root execution engine.
- **Handle-relative execution engine** — Every component in a folder tree is opened relative to an open directory handle with no-follow semantics, eliminating the time-of-check/time-of-use race window between validation and deletion.
- **Native platform adapters** — Windows uses `NtOpenFile` with `OBJ_DONT_REPARSE` and enumerated child handles; Unix uses `openat2`/rustix with no-symlink resolution, so links and reparse points can never redirect a shred.
- **Durable cleanup journal** — A journal binds the post-overwrite cleanup (rename → truncate → delete) to node identity, so an interrupted operation is either recovered exactly or reported loudly — never cleaned up by pathname alone.
- **Folder pickers** — Native folder selection dialogs with `FOS_NODEREFERENCELINKS` and multi-select, replacing the previous file-only picker.
- **Target-state review UI** — The shred list now shows per-target state (added / restored / removed) so users can review exactly what will be shredded before confirming.

#### Persistent vault
- **Typed encrypted V2 vault** — Targets persist as typed entries (file / folder) encrypted at rest, written atomically with versioned decode and automatic V1 migration.
- **Auto-restore after unlock** — On startup, persisted targets are restored into the shred list once the PIN unlock gate is passed.
- **Mandatory PIN unlock** — When a PIN is configured, vault operations require the PIN; the unlock gate is no longer skippable.
- **Authoritative frontend writer** — A single serialized writer coordinates all vault mutations, preventing interleaved concurrent saves from corrupting the vault.

#### Tray, notifications & PIN recovery
- **Quick shred from tray** — Shred the current list from the tray with the PIN gate applied; the window focuses when the action completes.
- **Completion notifications** — System notifications on shred completion and failure.
- **Clipboard wipe from tray** — Tray action to wipe the clipboard; tray state syncs with the shred list and active operations.
- **Forgot-PIN recovery** — The startup gate offers a recovery path when the PIN is forgotten.

### Changed
- **Linked-target execution removed** — The legacy option to shred a linked target was removed; link resolution is now always rejected at validation.
- **Known network filesystems denied on Linux** — Linux execution refuses known network filesystem magics (NFS, SMB, …) at the adapter level, matching Windows/macOS behavior.
- **Directory roots preserved** — Folder roots stay intact through the add path and execute in place; only contents are shredded.
- **Dev builds slimmed** — Line-tables-only debug info keeps `target/` growth in check.

### Fixed
- **PIN survives rekey** — Rekey is coordinated with the writer barrier and the PIN is preserved after a committed rekey, with injected-failure tests asserting the vault stays consistent.
- **Atomic save cleanup surfaced** — Errors while cleaning up atomic-save temp files are now reported instead of swallowed.
- **Windows opens hardened** — Non-destructive component opens no longer request DELETE; `GET_DELETE` is only requested at the destructive step.
- **macOS build annotations** — `MNT_LOCAL` cast annotated for the current SDK; Unix adapter tests use home-dir fixtures to avoid `/private/var` symlink surprises.
- **ES2020 compatibility** — Frontend array indexing replaced `.at()` calls that broke builds on older WebKit targets.
- **Empty-list quick shred guarded** — Quick shred with an empty list no longer no-ops silently.
- **Sequential wrappers on Windows** — Windows test wrappers run sequentially to avoid cross-test file locking.

### Security
- **Never shred the wrong file** — Execution is handle-relative and identity-verified: paths are validated before opening, and each open is re-checked for identity before deletion.
- **Links can't redirect a shred** — Symlinks, junctions, and reparse points are resolved only to be rejected; `FOS_NODEREFERENCELINKS` on every picker.
- **Encrypted at rest** — Vault targets are encrypted (AES-GCM/ChaCha20 derived keys), with keys zeroized after use.

## [0.4.2] — 2026-07-24

### "Shredder Hardening & Bugfix Release"

This release focuses on correctness fixes in the shredding pipeline, async safety in PIN/vault operations, and removal of unused UI components. The shredder now correctly zerofies cryptographic buffers after use, threads real file paths through all error messages, and runs the cleanup pipeline on *every* error path — not just successful shreds.

### Fixed

#### Shredder Correctness
- **Buffer zeroing before keystream** — Shredder buffer now zeroed before applying ChaCha20 keystream, preventing stale data leakage between passes.
- **All error paths run cleanup** — The cleanup pipeline (rename → truncate → delete) now runs on every error exit, not just successful shreds. Previously some early-exit paths left partially overwritten files.
- **Real path in error messages** — `sync_to_disk` and `truncate_to_zero` errors now report the resolved real path instead of the original path, making diagnostics actionable.
- **File path threaded through verification errors** — Verification and write errors now include the actual file path so users can identify which file failed in a batch.
- **TOCTOU race prevention** — All metadata reads now use `symlink_metadata` instead of `metadata`, preventing a time-of-check/time-of-use race where a symlink could be swapped in between validation and shredding.
- **Pattern validation** — Shredder now validates that the selected pattern is accepted by the chosen algorithm before starting, preventing silent fallback behavior.
- **Total passes correction** — Progress tracking now correctly computes `total_passes` across multi-file batches, fixing a progress bar under-count.

#### Frontend
- **Missing `invoke()` type parameters** — All Tauri `invoke()` calls now include full type parameters (`invoke<Input, Result>`), fixing silent runtime errors on strict TypeScript builds.
- **BrowserWarning checkbox binding** — Checkbox state now correctly wired to parent component via `checked`/`onCheckedChange` instead of a stale ref.
- **ARIA labels on icon buttons** — All icon-only buttons now have descriptive `aria-label` attributes for accessibility.
- **Auto-clear log setting** — New `autoClearLog` setting lets users automatically clear the operation log after each shred.
- **`use client` removed** — Removed cargo-cult `'use client'` directives from non-client components.

### Changed
- **`lazy_static` → `std::sync::LazyLock`** — Replaced the `lazy_static` crate dependency with `std::sync::LazyLock` (stable in Rust 1.86), removing a dependency.
- **Cleanup pipeline extracted** — Shredder cleanup (rename → truncate → delete) refactored into a single `run_cleanup_pipeline()` function, eliminating duplicate error-handling logic.

### Security
- **AES key zeroization** — Derived AES keys in the vault module are now explicitly zeroed (`zeroize`) after use, reducing key lifetime in memory.
- **PIN/vault operations offloaded to `spawn_blocking`** — PIN verification and vault encrypt/decrypt now run on the blocking thread pool, preventing long-running crypto operations from blocking the async runtime.
- **Remaining unused UI components deleted** — alert, badge, select, separator, tabs, and terminal UI primitives (79 + 52 + 201 + 25 + 80 + 298 = 735 lines) removed — none were used in production code.

### Removed
- **735 lines of unused UI code** — Deleted six unused shadcn/ui components: `alert.tsx`, `badge.tsx`, `select.tsx`, `separator.tsx`, `tabs.tsx`, `terminal.tsx`.
- **Dead code eliminated** — Unused dependencies and vestigial Rust code removed (`noUnusedLocals` cleanup).

## [0.4.1] — 2026-07-23

### "Drive Detection & Window Polish"

This release adds cross-platform drive type detection (SSD/HDD), removes the confusing default algorithm setting in favor of per-algorithm tooltips, improves window draggability throughout the app, and tightens PIN change UX.

### Added

#### Drive Type Detection
- **Linux drive detection** — `/sys/block` rotational flag check, NVMe detection, fallback to `lsblk -d -o ROTA`.
- **macOS drive detection** — `IOKit` property `Solid State` via `IORegistryEntryCreateCFProperty`.
- **Windows NVMe fix** — Use `FILE_READ_ATTRIBUTES` instead of `GENERIC_READ` for NVMe SSD detection query, preventing access-denied on NVMe drives.
- **Windows legacy HDD/SSD detection** — Drive module's `IOCTL_STORAGE_QUERY_PROPERTY` and rotational rate check, gated by admin elevation.

#### Window Draggability
- **Pre-gate screen drag regions** — Loading, config-error, onboarding, PIN gate, and vault-restore screens now draggable via `data-tauri-drag-region`. These render before `TitleBar`/`AppShell`, so the window was previously undraggable.
- **Dialog backdrop drag passthrough** — Dialog backdrop (`fixed inset-0`) now passes clicks through to the gate screen's drag region, so dialog-closed users can move the window.

#### Onboarding
- **First-launch onboarding flow** — New first-run experience guides users through initial PIN setup before they can use the app.

### Changed

- **Per-algorithm tooltips** — Removed the global default algorithm setting. Each algorithm now has a (?) tooltip with detailed description, giving users context *when they choose* rather than hiding it in settings.
- **Sidebar width to percentage-based** — Sidebar widths reworked from fixed pixel values to percentage-based with dampened resize, better adapting to window size.
- **PIN disable confirmation** — Disabling PIN now shows a confirmation dialog. "Change PIN" button hidden when PIN is disabled. Labels clarified.

### Fixed
- **Dialog backdrop blocking drag** — `data-tauri-drag-region` on backdrop allows clicks through (dialog closes on outside click).
- **Settings scrollbar visibility** — Added native scrollbar styling (`::-webkit-scrollbar`, `scrollbar-width`) to match the dark theme.

### Refactored
- **Dead code removal** — Unused `acknowledgedBrowsers` state, `useCallback` import, map index parameters, and vestigial React imports removed as exposed by `noUnusedLocals`.

### CI/CD
- **macOS x64 runner retired** — `macos-13` (Intel) build matrix entry removed; macOS ARM64 (`macos-14`) remains for `aarch64-apple-darwin`.
- **Versioned Windows artifacts** — `.exe` output renamed to `KnockKnock_${VERSION}_x64.exe` for distinguishable release downloads.

## [0.4.0] — 2026-07-21

### "Portable App & Shortcut Awareness"

This release converts KnockKnock into a fully portable application with no localStorage dependency, adds Windows shortcut awareness for the shredder, and hardens PIN security with fail-closed gates and atomic config writes.

### Added

#### Portable App Architecture
- **Portable data paths** — Settings, vault, journal, and lockout state now stored alongside the executable (Windows) or in `~/.local/share/KnockKnock` (macOS/Linux). No AppData or localStorage dependency.
- **Rust-backed settings** — `get_settings` / `save_settings` Tauri commands replace localStorage. Settings validated on save and stored as JSON via `serde_json`.
- **macOS dataStoreIdentifier** — WKWebView data namespaced per app install on macOS 14+, preventing Safari data collisions.
- **Windows WebView2 embed** — Portable Windows .exe bundles the WebView2 bootstrapper, removing the runtime dependency.
- **Portable release artifacts** — Windows: raw `.exe` via `--no-bundle`. macOS: `.dmg` via `--bundles dmg`. Linux: AppImage via `--bundles appimage`.

#### Shortcut Awareness
- **`lnks` crate integration** — Windows shortcut (.lnk) resolution via the `lnks` crate.
- **`FileMetadata` type** — New struct with `is_shortcut` and `shortcut_target` fields for shortcut-aware file handling.
- **`ShortcutDetected` error** — New error variant for Windows shortcuts pointing to unexpected targets.
- **Shortcut-aware UI** — `FileDropZone` and `FileListItem` now display shortcut indicators and resolve targets.

#### PIN Security Hardening
- **Fail-closed PIN gates** — PIN verification dialogs cannot be bypassed by closing; app remains locked until valid PIN entered.
- **Atomic config writes** — Settings and lockout state written to temp file then renamed, preventing corruption on crash.
- **Vault auto-save reliability** — Vault persisted on every file list change with 500ms debounce.

### Changed
- **Dependencies upgraded** — `native-dialog` 0.7 → 0.9 (deadlock fix, modern objc2 bindings).
- **Version bumped** — `0.3.0` → `0.4.0` in `package.json`, `Cargo.toml`, and about dialog.

### Fixed
- **PIN arg names** — `PinVerify` and `PinSetup` now pass `snake_case` parameter names matching Rust backend.
- **macOS startup guidance** — `startup_fatal` now includes writable-folder tip for macOS users.
- **PIN lock bypass** — Closing PIN dialog no longer reveals the full app.
- **Vault decryption after PIN change** — Vault re-encrypted when user changes PIN.
- **Double-shred from React StrictMode** — Dialog re-fire no longer triggers duplicate shred operations.
- **File handle read access** — Verification step now opens files with read permissions.

## [0.3.0] — 2026-07-17

### "PIN-Protected Emergency Preparation"

This release introduces PIN-based security, encrypted session persistence, drive-aware file grouping, and ergonomic improvements throughout the UI. Users can now prepare files for emergency shredding across app restarts with military-grade encryption.

### Added

#### Security & Authentication
- **PIN protection system** — 6-32 digit PIN with bcrypt-hashed storage. PIN required on app open, before shred operations, and before cancellation.
- **Brute-force lockout** — 3 failed attempts trigger a 5-minute lockout. Lockout state is persisted to disk (`lockout.json`), surviving app restarts.
- **PIN setup UI** — Full digits-only PIN entry with confirmation field, validation (6-32 digits, numeric-only), and disclaimer about safe storage.
- **PIN verification dialogs** — Three-purpose dialog (app open / shred / cancel) with live lockout countdown and "Forgot PIN?" reset flow.

#### Session Persistence
- **Encrypted vault** — File/folder paths are encrypted to disk with AES-256-GCM and PBKDF2-HMAC-SHA256 (1,000,000 iterations). Vault format includes a version field for future migrations.
- **Auto-save on file changes** — Vault is automatically saved (500ms debounce) whenever the shred list changes, so user preparations survive app restarts.
- **Auto-load on startup** — After PIN verification, vault is decrypted and previous file selection is restored. Invalid/missing paths are silently dropped.

#### Drive Type Grouping
- **Drive-aware file grouping** — Files in the sidebar are grouped by drive letter (Windows) or mount point (macOS/Linux). Each group header shows drive type: SSD, HDD, Network, USB HDD, or Unknown.
- **Collapsible groups** — Each drive group can be collapsed/expanded independently.
- **Platform-aware key extraction** — `getDriveKey()` handles Windows drive letters, UNC paths, and Unix mount paths.

#### Folder Selection
- **Add Files / Add Folder buttons** — Separate buttons for selecting files or entire directories. Backend already handled recursive directory traversal.
- **Updated drop zone text** — "Drop files or folders here" with two explicit action buttons.

### Improved

#### Confirmation & Progress
- **Immediate dialog close** — Confirmation dialog closes as soon as the user clicks DESTROY, preventing the stale "Nothing to destroy" message.
- **Real-time progress display** — Progress bar and file count (N/M files) shown under the shred button during operation.
- **Cancel button** — During shredding, button turns into amber "Cancel Shredding" (requires PIN).

#### Error Handling
- **Permission denied distinction** — `ShredError` now distinguishes `FileLocked` (held by another process) from `PermissionDenied` (ACL/privilege), offering the right UI remedy for each.
- **Elevation prompt** — New `ElevationPrompt` dialog guides the user to restart as administrator when insufficient privileges are detected.

#### File Path Privacy
- **Log filepath masking** — User-configurable obfuscation in Settings: Full Paths / Numbered (File_1) / Partial Mask (C:\***.txt). Applied to all progress events emitted during shredding.
- **Log Path Display setting** — Configured in Settings section, persisted in localStorage.

### Changed
- **Log path selector moved to Settings** — The Log Path Display selector appears only in Settings section (not on the main shred page per user feedback).
- **Version bumped** — `0.2.0` → `0.3.0` in `package.json`, `Cargo.toml`, and about dialog.

### Removed
- **All dead code** — ~356 lines of unused code removed across the codebase: unused enum variants (`Hdd`, `UsbSsd`, `HardLinksDetected`, `Verifying`, `Renaming`, etc.), unused functions (`detect_data_types`, `init_logging`, `byte_value`), unused trait methods (`write_data`, `schedule_delete_on_reboot`), unused struct/impl (`NoopProgressReporter`), unused imports, and stale TODO comments.

### Security
- **PIN brute-force protection persisted** — Lockout state stored to disk prevents bypass via app restart.
- **AES-256-GCM vault** — Paths encrypted with AEAD authentication (tampering detected). Key derived via PBKDF2-SHA256 at 1M iterations.
- **`reset_app` requires PIN** — Unauthorized wipe of settings and vault prevented.
- **Digits-only PIN enforcement** — Three-layer validation: HTML `inputMode="numeric"`, JS `replace(/\D/g, "")`, and Rust `is_ascii_digit()`.

## [0.2.0] — 2025-07-10

### "Unstoppable Shredding"

This release makes the shredding pipeline robust against locked files, permission errors, power loss, and crashes. Every critical bug from the codebase audit is fixed, missing platform features are implemented, and the app now recovers from interruptions.

### Added

#### Verification & Correctness
- **ChaCha20 seeded PRNG verification** — Random pattern verification now uses a deterministic seeded PRNG (`chacha20` crate) with `StreamCipherSeek::try_seek()` for O(1) seeking. Previously, verification only checked for all-zeros/all-ones blocks (a false-negative machine that passed unshredded files).
- **Per-chunk random buffer regeneration** — Random data buffers are now regenerated every 4 MB during overwrite passes. Previously, the same 256 KB random pattern was repeated across the entire file.
- **1 MB write buffer** — Increased from 256 KB to 1 MB for ~4x throughput improvement on NVMe drives.
- **DoD verification pattern mismatch fix** — Fixed-sequence algorithms (DoD 5220.22-M) now verify against the actual final pass pattern, not the user-selected pattern.
- **`final_pattern()` trait method** — `ShredAlgorithm` trait now reports which pattern the final pass uses, enabling correct verification for fixed-sequence algorithms.

#### Crash Recovery & Resilience
- **Orphan tracking journal** — Sidecar journal (`.knockknock-journal.json`) tracks in-progress shred operations. If a crash occurs mid-shred, orphaned renamed files are cleaned up on next launch via the `cleanup_orphans` Tauri command.
- **Journal atomicity** — Journal writes use temp-file-then-rename to prevent corruption on crash.
- **Journal entry TTL** — Orphan entries older than 7 days are auto-expired on cleanup.
- **Cancellation support** — New `cancel_shred` Tauri command allows cancelling in-progress shred operations. Uses `AtomicBool` for lock-free per-chunk cancellation checks in the write loop.
- **Cancellation-safe cleanup** — When cancellation triggers during a fixed-sequence algorithm, the file is still renamed, truncated, and deleted. Partially-shredded files are never left under their original name.

#### Platform Completeness (Windows)
- **Hard link detection** — `GetFileInformationByHandle` API for accurate hard link counts. Previously hardcoded to 1, silently missing multi-hard-link data leakage.
- **`schedule_delete_on_reboot`** — `MoveFileExW` with `MOVEFILE_DELAY_UNTIL_REBOOT` for locked files that can't be shredded immediately.
- **`find_locking_processes`** — Exclusive open test to detect if a file is locked by another process.
- **`FILE_FLAG_WRITE_THROUGH`** — Bypasses OS write cache for guaranteed disk persistence.
- **Mapped network drive detection** — `GetDriveTypeW` detects `DRIVE_REMOTE` mapped drives (e.g., `Z:\` → `\\server\share`).
- **Windows reserved name filtering** — `generate_random_name` now filters out CON, PRN, AUX, NUL, COM1-9, LPT1-9.
- **Rename collision retry** — 100-attempt loop for random name generation (matching macOS/Linux behavior).

#### Platform Completeness (macOS)
- **`F_FULLFSYNC` durability** — Replaced `fsync()` with `fcntl(F_FULLFSYNC)` for power-loss-safe writes. Apple's own docs explicitly call out `fsync` as insufficient.
- **`F_NOCACHE` error handling** — Logs warning when `fcntl(F_NOCACHE)` fails instead of silently ignoring.
- **`find_locking_processes`** — `lsof` integration to identify processes holding file locks.
- **`detect_media_type`** — `diskutil info -plist` parsing for SSD detection.

#### Platform Completeness (Linux)
- **Network drive detection** — Parses `/proc/mounts` for NFS, CIFS, SSHFS, and other network filesystem types.
- **`detect_media_type`** — Reads `/sys/block/*/queue/rotational` for SSD vs HDD detection.
- **`find_locking_processes`** — `lsof` integration to identify processes holding file locks.
- **SSD TRIM** — `fstrim` integration on the mount point after shredding. Runs as best-effort (non-fatal if unavailable).

#### Error Handling & IPC
- **`ShredError` derives `Serialize`** — Error types now cross Tauri IPC without losing information.
- **`ShredErrorDto`** — IPC-safe error DTO with `error_type`, `message`, `path`, and `actionable` fields. Every error variant maps to user-friendly guidance (e.g., "Run as administrator", "Close the application using this file").
- **`ShredErrorDto` wired into batch reports** — `ShredReport.errors` now carries actionable error messages.

#### Progress & Logging
- **`on_pass_complete` events** — Pass completion events now emit to the frontend (was an empty body).
- **Emit error logging** — All Tauri event emissions use `emit_or_log` helper. Emit failures are logged to stderr instead of silently discarded.
- **Poison-safe mutex locking** — All `Mutex::lock()` calls use `unwrap_or_else(|e| e.into_inner())` to survive thread panics.
- **Structured logging module** — New `logging.rs` with `LogObfuscation` enum: `None` (full paths), `Numbered` (File_1, File_2), or `PartialMask` (first 3 + last 5 chars with `***`).

#### Safety & Validation
- **Directory depth limit** — `validate_paths` caps recursive directory traversal at 50 levels deep.
- **Symlink protection** — `validate_paths` now uses `symlink_metadata` to detect and skip symlinks, matching the backend's `SymlinkDetected` rejection.
- **`symlink_metadata` in hard link check** — `check_hard_links` no longer follows symlinks.
- **`issue_trim` path fix** — TRIM now targets the renamed path (was using the original path after rename).
- **`issue_trim` ordering** — TRIM runs before file deletion so the FTL sees the LBA range while the file still exists.
- **Hard link detection warnings** — Emits `eprintln!` warnings when hard link count detection falls back to assuming 1 link.
- **UNC path network drive detection** — Extended to catch `\\?\UNC\` prefix (case-insensitive).
- **Network drive check before canonicalization** — Prevents Windows `canonicalize()` from injecting `\\?\` prefix that bypasses the check.

#### Frontend
- **`validate_paths` tuple destructuring** — Frontend now correctly handles the new `(Vec<FileMetadata>, Vec<String>)` return type, surfacing validation errors to the user.

### Changed
- **Buffer size** — 256 KB → 1 MB (algorithms/common.rs).
- **`write_pass` signature** — Now accepts `PatternType`, `&mut [u8]` buffer, and `Option<&PrngSeed>`.
- **`VerificationStrategy::verify` signature** — Now accepts `Option<&PrngSeed>`.
- **`ShredAlgorithm::shred` signature** — Now accepts `Option<&PrngSeed>`.
- **`shred_file` signature** — Now accepts `&CancellationToken`.
- **`validate_paths` return type** — `Vec<FileMetadata>` → `(Vec<FileMetadata>, Vec<String>)`.

### Fixed
- **Random data pattern repeating** — Same 256 KB random block was written repeatedly across the entire file.
- **`issue_trim` using wrong path** — Called on original path after rename; original path no longer exists.
- **`on_pass_complete` empty body** — Pass completion events never reached the frontend.
- **Emit errors silently discarded** — `let _ = self.app.emit(...)` dropped all progress, warning, and error events.
- **DoD double-emit** — DoD algorithm emitted `on_pass_complete` internally, then the pipeline emitted it again.
- **Windows rename collision** — No retry loop (macOS/Linux had 100 attempts; Windows had 1).
- **`check_hard_links` using `metadata` instead of `symlink_metadata`** — Followed symlinks when it shouldn't have.
- **Cancellation leaving partially-shredded files** — Fixed-sequence algorithms skipped cleanup on cancellation, leaving damaged files under original names.

### Security
- **No sensitive data in logs** — File paths can be obfuscated in logs. Journal uses path hashes, not actual paths.
- **No sensitive data in journal** — Only obfuscated references stored on disk.

## [0.1.0] — 2025-06-01

### Initial Release
- File shredding with multiple algorithms (NIST 800-88 Clear, DoD 5220.22-M, Random Only)
- Browser profile detection and cleanup (Chrome, Firefox, Edge, Brave, Opera, Vivaldi, Tor)
- System path protection (Windows, macOS, Linux)
- Progress reporting via Tauri IPC
- Cross-platform support (Windows, macOS, Linux)

