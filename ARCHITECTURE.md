# KnockKnock Architecture

This document describes the current high-level architecture of KnockKnock.

It focuses on component boundaries, destructive-operation flow, persistence, and security-relevant design.

For security assumptions and limitations, see:

* [THREAT_MODEL.md](THREAT_MODEL.md)
* [SECURITY.md](SECURITY.md)
* [LIMITATIONS.md](LIMITATIONS.md)

## Overview

KnockKnock is a native Rust desktop application with:

* a GPUI interface crate (`crates/knockknock`, built on `gpui-kit`) for the window and screens;
* a separate Rust deletion engine crate (`crates/knockknock-engine`) with no interface dependency;
* platform-specific filesystem adapters;
* local PIN and encrypted preset persistence;
* browser-profile detection, closing, and cleanup;
* drive/media detection;
* optional free-space cleanup after deletion.

The `knockknock` crate is split in two: `src/core/` holds every rule (PIN, presets, review, run, settings, elevation) and has no GPUI in it; only `core/` may name the deletion engine. `src/ui/` holds windows and screens and no safety rule. `src/core/boundary_tests.rs` checks this.

```text
┌─────────────────────────────────────────────┐
│          Interface (crates/knockknock)      │
│                    src/ui/                  │
│                                             │
│  Preset selection   Browser selection       │
│  Deletion options   PIN dialogs             │
│  Confirmation       Progress / logs         │
└───────────────────────┬─────────────────────┘
                        │
                    core API
                        │
┌───────────────────────▼─────────────────────┐
│            Core (crates/knockknock)         │
│                    src/core/                │
│                                             │
│  review / run / scan                        │
│     │                                       │
│     ├── deletion engine (crates/            │
│     │    knockknock-engine)                 │
│     ├── browser data                        │
│     ├── PIN / vault / settings              │
│     └── data dir / elevation                │
└───────────────────────┬─────────────────────┘
                        │
              OS / filesystem APIs
                        │
┌───────────────────────▼─────────────────────┐
│       Filesystem / storage / browser data   │
└─────────────────────────────────────────────┘
```

## Repository Layout

The primary source layout is:

```text
crates/
├── knockknock/
│   └── src/
│       ├── core/
│       │   ├── admin_helper/
│       │   ├── computer/
│       │   ├── elevation/
│       │   ├── pin/
│       │   ├── review/
│       │   ├── run/
│       │   ├── scan/
│       │   ├── vault/
│       │   ├── browser_data.rs
│       │   ├── boundary_tests.rs
│       │   ├── data_dir.rs
│       │   ├── settings.rs
│       │   ├── steps.rs
│       │   └── mod.rs
│       ├── ui/
│       │   ├── confirm/
│       │   ├── deleting/
│       │   ├── edit/
│       │   ├── elevate/
│       │   ├── filter_bar/
│       │   ├── gate/
│       │   ├── log_book/
│       │   ├── model/
│       │   ├── progress/
│       │   ├── report/
│       │   ├── settings_page/
│       │   ├── shell/
│       │   ├── app.rs
│       │   ├── session.rs
│       │   ├── work.rs
│       │   └── mod.rs
│       └── main.rs
├── knockknock-helper/
│   └── src/
│       └── main.rs
└── knockknock-engine/
    └── src/
        ├── browser/
        ├── cleanup/
        ├── drive/
        ├── elevated/
        ├── erase/
        ├── shredder/
        ├── trash/
        └── paths.rs

scripts/
├── package-linux.sh
├── package-macos.sh
└── package-windows.ps1
```

## Interface

The interface is built with Rust and GPUI through the `gpui-kit` crate.

Its responsibilities include:

* collecting user intent;
* displaying selected presets and items;
* presenting browser profiles;
* configuring deletion method and write check;
* showing the pre-deletion review and requesting destructive confirmation;
* requesting PIN authorization;
* displaying per-item results, progress, and errors.

`src/ui/` shows state and reports what the user asked for; it holds no safety rule and never names the deletion engine. It reaches the engine only through `src/core/` objects owned by `Session` (`PinStore`, `PresetStore`, `Reviews`, `Runner`, `Scanner`, `Computer`). Long work such as opening, counting, listing, saving, recovery, and deletion runs off the interface thread through background tasks. The item list is virtualized.

The interface should not be considered the final security boundary for filesystem operations.

Security-sensitive checks must also exist in `src/core/` and the deletion engine.

## Core

`src/core/` owns the application rules and is the only place in the `knockknock` crate that may name the deletion engine.

* `admin_helper` - starts the administrator helper and returns the channel to it, for a run with consent.
* `boundary_tests` - checks that nothing outside `core/` names the deletion engine.
* `browser_data` - finds which browsers a chosen file or folder concerns, so such an item is deleted only while they are closed.
* `computer` - chooses the computer a session works on (this one, or a stand-in for tests/demo) and provides browsers, review, run, and restart-as-administrator access.
* `data_dir` - owns the portable data folder, its lock, and the claims that keep runs and PIN changes from conflicting.
* `elevation` - starts the app again through the Windows administrator prompt for "Retry as admin", with one fixed argument and nothing else.
* `pin` - PIN hashing, verification, persistent lockout, and the proof that a check passed.
* `review` - freezes selected presets and current settings into a review that a run can take; nothing not reviewed can be deleted.
* `run` - the only way to start or stop a deletion; it takes a frozen review, asks for the PIN itself, runs the engine, and reports events.
* `scan` - reads names, metadata, and permissions inside preset items for display; it changes nothing.
* `settings` - loads and saves `settings.json` in the data folder.
* `steps` - shared write and erase steps for PIN files and the saved preset list.
* `vault` - the presets in memory and their encrypted saved copy, opened and saved under the PIN proof.

## Engine, PIN and Vault Modules

The engine crate registers these modules:

```text
browser
cleanup
drive
erase
paths
shredder
trash
```

### `shredder`

Contains the core destructive filesystem engine.

Current submodules include:

```text
cancel
direct_read
engine
errors
journal
logging
platform
policy
progress
review
root_execution
storage
streams
traits
types
validation
verification
```

### `cleanup`

Contains optional free-space cleanup after deletion.

It:

* keeps an in-memory record of volumes where targets were removed, never serialized;
* offers free-space cleanup only where the platform and filesystem support it;
* runs at most once per volume;
* uses the system's own tools by absolute path, with validated arguments, no shell, and one operating-system elevation prompt per volume;
* keeps cleanup status separate from deletion results, so cleanup never changes what a deletion reported.

On macOS no supported on-demand trim is available; the app offers only a hint to restart.

### `browser`

Contains browser detection, profile discovery, browser closing, and browser-data cleanup support.

### `drive`

Handles storage/media information used by storage-aware behavior.

### `pin` (`crates/knockknock/src/core/pin/`)

Handles:

* PIN configuration;
* PIN verification;
* interactive lockout;
* persisted lockout state.

### `vault` (`crates/knockknock/src/core/vault/`)

Handles encrypted persistence of presets and their items.

The vault contains target metadata.

It does not contain or encrypt the contents of the target files themselves.

Content the vault no longer holds is overwritten with one pass of the deletion engine, not only unlinked (`knockknock-engine`'s `erase` module):

* before the vault is removed, every temporary file is renamed to an erase name and the rename is synced, so none can be restored; if that fails, the vault is kept and the save or clear reports an error;
* a save that replaced the vault but could not sync the replacement leaves the old content unerased, and the next successful save in the same run reports that old content was not erased;
* an empty list is saved by renaming the vault to `.vault.json.erase-*.tmp`, syncing the rename, overwriting it and removing it; a missing vault loads as an empty list;
* a non-empty list is replaced atomically, and the old content is then overwritten through a handle opened before the replacement;
* nothing is overwritten until the rename or replacement was synced;
* at the next unlock, a complete temporary file is restored if the vault is missing, and every other temporary or erase file is erased.

PIN change, PIN removal, app reset and clearing the vault use the same code. A failed erase is reported and never changes a deletion result.

The saved preset list is saved when it changes. Items whose root was removed leave the saved preset list; failed and not-started items stay. An empty preset list removes the saved-list file. Removing the saved-list file does not remove the PIN or settings. See [LIMITATIONS.md](LIMITATIONS.md#encrypted-target-list) for what can remain.

### `paths`

Defines where KnockKnock-managed persistent application data is stored.

## Target Persistence

KnockKnock currently uses a portable-storage design.

Application-managed persistent state is rooted at:

```text
KnockKnock-data/
```

next to the application.

The path resolver creates this directory and treats an unwritable application location as a startup error rather than silently falling back to another storage location.

The directory is used for application-managed persistent state including:

* PIN-related state;
* encrypted preset persistence (`vault.json`);
* cleanup journal;
* settings.

This storage model does not imply that the operating system keeps no external records of KnockKnock's execution.

See [LIMITATIONS.md](LIMITATIONS.md).

## Application Startup

At startup, the application:

1. resolves the portable application-data directory (`DataDir::portable()`) and locks it; a second copy or an unwritable location is a startup error;
2. builds the core `Session` (`PinStore`, `PresetStore`, `Reviews`, `Runner`, `Scanner`, `Computer`) for that data folder;
3. initializes the GPUI application, assets, and theme;
4. creates the main window with the `Shredder` view;
5. installs tray integration unless the driver/self-check path disables it;
6. determines the initial gate off the interface thread (`Session::gate`): first start, locked, list without PIN, open, or a failure.

Lockout state is persisted in the data folder and is read by the PIN store when attempts are checked; it is not kept only in memory.

## PIN and Unlock Flow

When a PIN is configured, the interface gates access through the gate screen and the core `PinStore`.

The PIN design includes:

* local PIN verification;
* persistent failed-attempt lockout state;
* use of the PIN in persisted-preset encryption/key-derivation workflows;
* explicit rekey behavior when the PIN changes.

A PIN change spans two files, so it has a recorded middle state. The new hash is written first; while a saved preset list exists, `pin.json` keeps the previous hash and the salt of the list beside it until the re-encrypted list is durably in place. If the change is interrupted, the next PIN check or list save settles it from the disk alone: a list with the recorded salt is still under the previous PIN, so the previous hash is restored; otherwise the new hash stays. Only one PIN is accepted at any time. A list that cannot be read leaves the change unsettled and no PIN is accepted. Settling and saving the list share one lock with the change. The PIN files are written to a temporary file, synced, renamed and the rename synced; the replaced content of `pin.json` is then overwritten, and reset and PIN removal erase `pin.json` and its leftover copies, all best effort.

The gate and other PIN dialogs are user-interface gates.

The `PinStore` in `src/core/` remains responsible for actual PIN validation and for issuing the `Authorized` proof that preset and run operations require.

## Persisted Preset List

The `PresetStore` maintains the presets in memory and, when a PIN is on, their encrypted saved copy in `vault.json`.

The persistence layer tracks revisions so that preset changes can be written in a controlled order.

Important design goals include:

* avoiding interleaved preset-list writes;
* avoiding stale writes after PIN changes;
* ensuring a pending preset list is durably saved before destructive execution when persistence is active (`Runner` flushes the presets before taking a review);
* failing the destructive operation if the required final persistence checkpoint fails.

## Destructive Root Execution

Current folder/root execution is designed around selected roots rather than blindly recursively following path strings.

The execution layer is responsible for:

* preserving the selected root identity;
* traversing within the selected root;
* rejecting unsafe redirection;
* checking path protection on the handles used for deletion, not only when a target is added;
* processing each item on its own, so a failure on one item does not stop the remaining items;
* keeping a folder in place when something inside it could not be removed;
* reporting per-item results, with failures and their reasons;
* preserving actionable failures.

Selected roots may be on any local drive and do not have to be inside the home folder. On Windows, fixed, removable and RAM drives are accepted; network, CD-ROM and unrecognised drives are refused. A network location is refused, including a `subst` letter that points to a share, and a volume mounted inside a selected folder is refused whatever the protection setting. A drive or filesystem root is a mount root: it can be selected only with [Protect System Files](#protect-system-files) off.

A run takes only the items and browser profiles captured in the review when the confirmation opened. Items added later stay in the preset and are not part of the run.

Platform-specific filesystem adapters provide the native operations required to enforce the execution model.

## Recycle Bin and Trash

`trash` lists the current user's bin on each local drive or volume: `$Recycle.Bin/<SID>` on Windows, the XDG home trash and `.Trash/<uid>` / `.Trash-<uid>` on Linux, `~/.Trash` and `.Trashes/<uid>` on macOS. Network filesystems are left out. An unreadable bin is reported as unreadable, never as empty, and does not stop the others.

A review holds only drive and item ids. The run lists the bins again and deletes an id only if it still names an item directly inside the user's own bin. On Linux and macOS an id includes the file's inode and change time, so a new item under an old name does not match.

Each item runs through the same root execution as a selected file. A link that is itself a bin item is removed, never followed; this target kind cannot come from a preset. An item's record (`$I…`, `info/*.trashinfo`) is deleted in a second run only after its content is gone, so a failed or stopped item keeps its record. Stop does not apply to that second run. Result paths follow the log masking setting; free-space cleanup takes the real paths first. The bin folders and `desktop.ini` stay. `directorysizes` on Linux is deleted when anything was; `.DS_Store` on macOS only once nothing else is left in that folder.

## Clipboard

A preset can hold the clipboard. Its content is never read by the scan or the review. The interface empties it and reads it back once the core has started the run (`RunEvent::Started`), so a later Stop does not restore it. Clipboard history, synced copies, and copies held by other programs are not cleared.

## Single-File Deletion Pipeline

At a high level, a normal file operation performs:

```text
validate
   ↓
network-storage check
   ↓
hard-link block (preflight; rechecked on the open handle)
   ↓
media classification (Legacy 3-pass only, per target volume)
   ↓
inspect the target without write access
   ↓
open target for writing and record where its content is stored
   ↓
overwrite named streams (Windows)
   ↓
overwrite pass(es) — fixed per method
   ↓
sync
   ↓
final write check (off / spot / full)
   ↓
ask again where the content and streams are stored
   ↓
close destructive write handle
   ↓
note the file's size and write time
   ↓
journal the pending names (one write for a run of a folder's files)
   ↓
randomized rename
   ↓
sync parent
   ↓
delete
   ↓
sync parent
   ↓
clear the journal entries
```

Zero-length files skip the overwrite, sync, and write-check stages of their main content.

A file is reported overwritten only when the storage kept its content and streams in place, the length is unchanged, every pass and sync succeeded, the write check was off or read the expected data from the drive itself, and the removal was confirmed. Right before the unlink the size and write time are compared with those noted after the overwrite; a file that differs, or cannot be read, is still removed and reported as may be recoverable. On Windows, a folder's named streams are overwritten after its contents and before it is removed, and a reparse file that is no link is removed without being written to.

The v2 lifecycle contains no truncate step and does not request TRIM or other deallocation. Optional free-space cleanup is a separate step after deletion (see `cleanup`).

Exact platform behavior can differ.

See [LIMITATIONS.md](LIMITATIONS.md) for what this pipeline does and does not guarantee.

## Validation

Validation exists to reduce the risk that destructive execution reaches an unintended target.

Current validation concepts include:

* protected path checks;
* application-path protection;
* link/reparse handling;
* network-filesystem rejection;
* hard-link blocking;
* target existence/type validation.

Validation must be repeated at security-sensitive boundaries when a race between validation and execution could otherwise change target identity.

The stored `protect_system_files` setting (on by default) decides whether protected system locations, mount roots, and the home folder are refused. A missing, unreadable, or corrupt settings file keeps protection on. KnockKnock's own program and data folder are refused regardless of the setting. The deletion path repeats the protection check before mutating an item. See [Protect System Files](#protect-system-files) for the exact places.

## Protect System Files

The `protect_system_files` setting is on by default. It covers the running system and other accounts on it. It does not cover another operating system installed on another drive. On Windows, another drive only has the named files and folders at its root protected.

A protected system location and every folder that contains it are refused. Protected paths are also matched under the path they resolve to. On Unix, the protected folder above a removable volume mounted under `/run/media` or `/Volumes` does not apply to what is on that volume; the mount point itself stays protected.

| System | Protected system locations | Other accounts |
| --- | --- | --- |
| Windows | `C:\Windows`, `C:\Program Files`, `C:\Program Files (x86)`, `C:\ProgramData`, and the system's known-folder paths for them; `Windows.old` next to `Windows`; on the root of each fixed, removable, or RAM drive: `System Volume Information`, `Recovery`, `Boot`, `EFI`, `bootmgr`, `$WinREAgent`, `$WINDOWS.~BT`, `$Windows.~WS`, `pagefile.sys`, `hiberfil.sys`, `swapfile.sys`; `WindowsApps` and `WpSystem` on the root of every such drive other than the system one | profile folders in the system's Users folder, other than your own home folder and `Public` |
| macOS | `/System`, `/Applications`, `/Library`, `/usr`, `/etc`, `/bin`, `/sbin`, `/boot`, `/dev`, `/proc`, `/sys`, `/lib`, `/lib64`, `/opt`, `/var`, `/private/etc`, `/private/var`, `/cores`, `/Volumes`, `/nix` | folders in `/Users`, other than your own home folder and `/Users/Shared` |
| Linux | `/System`, `/Applications`, `/Library`, `/usr`, `/etc`, `/bin`, `/sbin`, `/boot`, `/dev`, `/proc`, `/sys`, `/lib`, `/lib64`, `/opt`, `/var`, `/root`, `/run`, `/nix`, `/gnu`, `/snap`, `/ostree`, `/sysroot`, `/efi`, `/lib32`, `/libx32`, `/swapfile`, `/swap.img` | home folders from the account database, and every folder directly in `/home` (under `sudo` this includes the invoking user's); not your own and not one that contains it |

Linux and macOS use the shared Unix list, so some listed names may not exist on that system.

The setting also protects mount roots, and the home folder and every folder that contains it. Your own files inside the home folder stay deletable.

KnockKnock's own program (its executable, macOS app bundle, or Linux AppImage) and its data folder are always refused, with the setting on or off.

The setting does not protect these places:

* the Recycle Bin;
* the `Public` folder and `/Users/Shared`;
* `/srv` and `/mnt` (`/srv` is refused when a service account's home is there);
* your own `~/Library` (it is inside your home folder).

With the setting off, protected system locations, mount roots, and the home folder can be selected. A selected mount root, such as a drive root, stays in place and its contents are deleted. The refusals under [Destructive Root Execution](#destructive-root-execution) still apply, and KnockKnock's own program and data folder stay refused.

## Link and Path Safety

Link handling is a security-sensitive part of the architecture.

Folder/root execution uses platform-specific mechanisms intended to prevent links or reparse points from redirecting traversal outside the selected target tree.

The implementation should prefer:

* handle-relative execution;
* no-follow semantics;
* target identity checks;

over validate-by-string-then-reopen patterns.

## Platform I/O

The shredder abstracts operating-system-specific filesystem behavior behind platform adapters.

Responsibilities include operations such as:

* opening a target for destructive writes;
* synchronizing writes;
* randomized rename;
* deletion;
* media detection;
* hard-link count queries.

Platform differences are intentionally isolated from the higher-level deletion policy.

## Deletion Methods

Overwrite behavior is policy-driven. Each method fixes its pass sequence; no arbitrary pass counts, patterns, or pass repeats exist.

* **Automatic** — one pseudorandom logical overwrite pass before removal. No media classification is performed.
* **Legacy 3-pass** — the fixed zeros → ones → random sequence, reflecting the historical DoD 5220.22-M three-pass practice. It is available only on confirmed magnetic HDD storage: each target's volume is classified before that target is changed, an unconfirmed volume fails only its own targets, and classifier errors fail closed. It is a compatibility option, not a certification.

TRIM/fstrim is not part of the deletion pipeline. Optional free-space cleanup can ask the operating system to trim free space on affected volumes after deletion; it is off by default and never changes a deletion result.

User-facing descriptions should follow [LIMITATIONS.md](LIMITATIONS.md).

> KnockKnock's design is informed by modern media-sanitization guidance, including NIST SP 800-88 Rev. 2, but KnockKnock performs file-level local deletion and does not claim whole-device sanitization certification or compliance.

## Write Check

The write check is separate from overwrite behavior and runs once, after the last pass, against the final logical file state.

Current write-check modes are:

### Off

No read-back after the overwrite.

### Spot

Deterministic distributed read-back of the final range; files up to 64 KiB are checked in full.

### Full

Reads the complete final logical file range.

Both methods end with a pseudorandom stream, so the implementation can reproduce the expected ChaCha20 stream for deterministic comparison.

The write check verifies that the overwrite's write result can be read back through the same logical storage interface.

The check bypasses the system cache: `FILE_FLAG_NO_BUFFERING` on Windows, `O_DIRECT` on Linux. Where Linux does not say that `O_DIRECT` is honoured, the file is dropped from memory and read only after the kernel confirms that no page of it stayed. macOS has no such promise. A check that could only read memory leaves the file reported as may be recoverable. On NTFS that never concerns a file whose content is in its own clusters.

It is not proof of physical-media sanitization, and no mode is ranked as providing stronger assurance than another.

## Cancellation

Cancellation is coordinated through a shared cancellation token observed at safe file and root boundaries.

Stop is stop-after-current-file: an active file completes its overwrite passes, optional final check, journal, rename, and deletion before Stop takes effect. Files of the folder that are already overwritten and waiting are still renamed and deleted. No further file or target is started. Items not started are reported as not started. A root with no failed item that was partly processed when Stop took effect is reported as not started with its counts. On large files, cancellation latency is bounded by the time to finish the current file. Stop also skips optional free-space cleanup for the run; once that has begun, the volume in progress finishes and no further one is started.

The design intentionally does not present cancellation as data restoration.

## Cleanup Journal

The journal tracks destructive operations that have been renamed but not fully cleaned up.

The files of one folder are first overwritten one by one, then removed together. A subfolder ends such a run: the files before it are removed before it is entered:

```text
persist one entry per file, in one write
   ↓
rename each to a random .knockknock-<32 hex> name
   ↓
sync parent
   ↓
delete each
   ↓
sync parent
   ↓
remove the entries, in one write
```

Each file is identified and checked against the protected locations again before its rename and before its deletion. A read-only file and a selected file are removed on their own, through the handle they were overwritten with. A file whose name already has the generated form is not renamed. If a name cannot be generated or the journal cannot be written, the files are deleted under their own names and a warning is raised. On FAT32 and exFAT nothing is renamed or journaled.

The journal exists so that interruption between rename and deletion does not silently leave an unresolved operation with no tracking state.

The journal is a destructive-workflow recovery mechanism.

It is not a deleted-file recovery system.

The journal records the trusted parent path in plaintext — metadata required to locate and recover a renamed entry. It contains target metadata, not target file contents. On Unix, journal files are created with owner-only permissions (0600); on Windows, access control relies on the configured KnockKnock data directory ACLs. Replaced journal content is overwritten, best effort, like the saved preset list.

### Recovery

Recovery runs once at each start, off the UI thread; deletion commands wait for it. It deletes a file only when all of the following hold:

* the recorded name has the exact generated form;
* the folder opens without following a link and has the recorded file identifier;
* the name is a regular file with the recorded identifier and a single link, on the folder's volume;
* the protected-location check, with the stored setting, passes on the open handles immediately before deletion.

Device numbers can change between starts, so a difference in them alone is accepted only for a random name. Records written by version 0.6.0, whose names are not random, need the same device number. A record is removed after the deletion, or the earlier disappearance of the name, was synced. A missing folder, another folder at its path, or a missing name on another device keeps the record. One record never blocks the others. Records that remain can be discarded in the app, which deletes no file. A file removed by recovery is never reported as overwritten.

## Browser Cleanup

Browser support consists of two stages:

```text
browser detection
      ↓
profile discovery / selection
      ↓
explicit destructive confirmation
      ↓
browser-data processing in the engine
```

Before deleting browser data, KnockKnock closes the selected browser and confirms it has exited. Closing the browser also closes its other profiles.

The engine:

* asks the browser to quit, waits for it to exit, and ends it if it does not;
* ends only processes whose executable lies in a recognised installation of that browser and whose owner is the current user, matching by executable path rather than name;
* rescans and checks profile locks before touching data;
* refuses browser cleanup when the browser is still running after that, or its state cannot be confirmed; data is never touched in an uncertain state;
* checks the browser again before writing each file, and refuses further writes when it runs again or cannot be confirmed closed.

If the browser cannot be closed, that browser's profile cleanup fails; other selected items continue. The running-state check is also exposed through `check_browser_running_states`, which reuses the same lock check without running installed-browser discovery or profile enumeration.

Portable, Flatpak, Snap, Store, and AppImage installations are not recognised: their processes are not identified or ended, and a held profile lock blocks cleanup as running or unknown.

Browser cleanup is confined to the selected profile: collection skips filesystem-link/reparse entries that it directly inspects, and a profile path that is itself a filesystem link is rejected. Inspection failures are surfaced rather than silently skipped. Collected candidates pass through the secure handle-relative root executor, which enforces component-level no-follow confinement before mutation; destructive cleanup requires explicit user consent.

Browser cleanup operates on local profile data and does not control remote browser-account synchronization.

## Drive Detection

The drive subsystem attempts to classify storage so KnockKnock can adapt warnings and behavior for different media.

Relevant categories include local magnetic and solid-state storage.

Storage classification is advisory and platform-dependent.

It does not provide proof about the physical storage device behind every virtual or layered filesystem.

For the Legacy 3-pass method, the engine's checks are authoritative: a target on a volume not confirmed as a magnetic HDD fails before that target is changed, while other targets continue. A classifier error fails closed.

## Progress and Errors

The engine emits progress information to the interface during destructive operations.

Besides the byte counts, the engine reports each step as it starts: overwrite, write check (in full or sampled), rename and removal. A step that does not happen is not reported, and only the file's result says whether it worked. A file that is refused before it is opened, or removed without being written to, has no start event. The files of one folder are overwritten first and renamed and removed together, so their events interleave; the path tells them apart. Folders and links report their removal only. The named streams of a file report their steps under the file's path; the streams of a folder report none. The app's own files and the bin's records report nothing.

Errors are intended to remain typed internally and actionable to the user.

A destructive operation must not be reported as successful merely because part of the pipeline completed.

Per-item results record counts and reasons for each item, and failed or unresolved items remain visible with their reason rather than disappearing from the preset as though deletion had succeeded. A folder's result is not better than its worst item. Optional cleanup results are reported separately and never change a deletion result.

## Privilege Elevation

KnockKnock normally executes with the current user's permissions.

On Windows, the application can request administrator elevation when an operation fails because of insufficient permissions. It restarts itself with one fixed argument. The program file stays open without write or delete sharing for the whole run, so nothing can take its place before the prompt, and the libraries it is linked with load only from System32.

With consent in the review, a one-time helper deletes the reviewed entries that need administrator rights; see "Administrator rights in a run".

Optional free-space cleanup runs the platform's system trim tool through the operating system's own elevation prompt, one volume at a time. It does not install a resident privileged helper.

Elevation is explicit.

It does not:

* release files locked by another process;
* bypass every operating-system protection;
* change unsupported storage into supported storage;
* change a deletion result.

### What needs administrator rights

While a review is made, `scan/access` looks at every chosen file, everything in chosen folders, and what a browser profile item deletes, off the interface thread and cancelled with the review. The review says how many entries this user may not delete by their permissions but the same user with administrator rights (root on Linux and macOS) could, and lists their paths. The bin and the clipboard are not looked at. The line only informs; no screen asks for consent yet.

The count is made for a review (`Reviews::count`). The review keeps, under its id, the entries the helper may be given, each with the identity found then, and `take` hands them over with the run. A newer or discarded review never gets an older list, and the interface passes no path in. Left out, and so to the normal run: entries in protected locations (the data folder too), links, what browser profile items delete, chosen items that hold browser data, and everything when the helper cannot be started.

The rule follows what the engine opens each entry with:

* **Windows** - the folder holding an entry needs list and add-file rights (files are renamed in it before removal); the entry needs read data, write data, write attributes, and synchronize, plus `DELETE` and read attributes unless the folder grants them; folders above need list rights. The security descriptor is read with `READ_CONTROL` only and checked with `AccessCheck` against this process's token and its linked administrator token. Nothing is looked for when the process is elevated or has no linked token.
* **Linux and macOS** - folders on the way need read and search; a folder's entries need write on it (the engine first gives a folder it deletes the owner's write bit) and respect the sticky bit; a file needs read and write after the same change. Checked with `faccessat` for the effective user. What root could not delete either is left out: read-only file systems, immutable and append-only entries, System Integrity Protection, hard-linked and special files, and files without the owner's write bit that belong to neither this user nor root. Nothing is looked for when running as root.

Links are not followed and other volumes are not entered. An entry whose permissions cannot be read is not counted, so the number can be too low. Being counted does not mean administrator rights are enough to delete it.

### Administrator rights in a run

The helper is started only with `Consents::admin_rights`, only for a run that passed the PIN and review checks, and only if something of the chosen files and folders without browser data is in the list. Otherwise the run is the one described above. The order, in `run/admin.rs`:

1. The prompt, asked once. Declined or failed, or a helper that takes no request: an event with the reason, then the normal run alone.
2. The helper deletes the files.
3. The normal run over the chosen roots, without those the helper removed.
4. The helper removes the folders that are empty by then.
5. If it removed one and there was no Stop, the normal run once more over the roots that are still there.

`run/merge.rs` makes one result per chosen root: counts are added, the content status is the worst of all passes, and the failures are those of the last pass that looked. An item without a believed helper answer stays failed, also when it is gone. A Stop while the prompt is open sends the helper nothing.

### Administrator helper

`knockknock-engine::elevated` is the part of a one-time helper that deletes reviewed items with rights the application does not have. `knockknock-helper` is the same as a small program for Linux and macOS, on standard input and output; it first writes one greeting line. `core/admin_helper` starts either one. The Linux and macOS packages ship it beside the application.

* One request per start, bound to it by its SHA-256. Unknown fields and versions, extra data and requests over the size and item limits are refused.
* A request lists items with the volume and file number found for them. An item that is no longer that one is refused. A folder is never walked: it is removed only if it is empty.
* A request names the chosen item each entry lies in. The helper opens the way down from there one folder at a time and enters no mount on it, as the normal run does. The review leaves such entries out of the list.
* Items run through the root execution path above with system protection always on. The application can add protected homes and folders, never remove one.
* The helper writes no journal file. It sends each crash record to the application before the first byte of a file is written; without the acknowledgement the file is not touched. A file in a folder whose path is not text gets no record and is removed under its own name.
* The application accepts a result only as far as the messages before it show it. An item without an accepted answer is reported as failed, with its content not known.
* Stop is taken between items. A closed channel lets the current file finish and starts nothing more.

Starting it asks once for administrator rights and runs one program with one checked argument, without a shell:

* **Windows:** the application's own `.exe`, held against replacement under the path the system has for the running file, through `runas` with a hidden option, the request hash and a random pipe name. That start is handled before anything else in the program and refused without administrator rights; from then on libraries load only from System32. The application creates the pipe: one instance, this computer only, open to the user, administrators and SYSTEM. It accepts only the process the prompt started; the helper accepts only a pipe served by its own program file. The wait ends if the helper process ends.
* **Linux:** the helper file beside the application is read into a memory file, which is sealed and then compared with what was read, and `pkexec` (system folders only, empty environment, no terminal prompt) runs it through `/proc/<application>/fd/<n>`. The channel is one socket as its standard input and output, which other programs of the user cannot open through `/proc`.
* **macOS:** one authorization. Root makes a folder with a random name in `/private/var/run` and copies the bundled helper into it. The copy is started only if it and its folder belong to root, others cannot write them, and its SHA-256 is that of the bundled helper. Copy and folder are removed as soon as it runs or fails to.

A read or write waits as long as the helper takes; there is no timeout, so a Stop during a file takes effect when the file is finished. Closing the channel ends the helper when it next reads.

## Tray and Notifications

Tray support provides convenient access to application actions and local notifications.

Tray-triggered destructive operations should route through the same authorization and confirmation path as equivalent actions in the main UI rather than maintaining a separate destructive implementation.

## Network Boundary

The destructive pipeline is local.

Selected file contents and target paths are not intended to be sent to an external service as part of deletion.

Features that open external links or otherwise use ordinary desktop integration are separate from the destructive data path.

Any future network feature must be reviewed against:

* [SECURITY.md](SECURITY.md)
* [THREAT_MODEL.md](THREAT_MODEL.md)

## Security-Critical Invariants

The architecture should preserve these invariants:

1. The core and engine, not the interface alone, validate destructive targets.
2. Link handling must not redirect deletion outside the selected target.
3. Failed destructive operations remain visible as failures.
4. Cancellation is never treated as Undo.
5. The encrypted target store never represents itself as encryption of target-file contents.
6. PIN lockout is not represented as protection against all offline attacks.
7. Storage-aware behavior does not become a claim of physical-erasure certainty.
8. Browser cleanup remains limited to selected local browser data.
9. Elevation remains explicit and least-privilege by default.
10. Destructive execution must not gain a hidden, remote, or unattended alternate path.
11. Hard-linked targets are blocked: a target with a link count greater than one is refused at preflight and rechecked against the already-open handle before destructive writes; no override exists.
12. TRIM/fstrim is not part of the deletion pipeline. Optional free-space cleanup is a separate, off-by-default step that never changes a deletion result.
13. One failed item does not stop the remaining items; every failure stays visible with its path and reason.
14. Path protection is rechecked in the deletion path, and KnockKnock's own program and data folder are always refused.

## Build and Test Architecture

Primary commands are driven by Cargo (see `README.md`, section Development):

```bash
cargo run -p knockknock
cargo test -p knockknock
cargo test -p knockknock-engine
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

The test suite currently includes:

* Rust tests in the `knockknock` and `knockknock-engine` crates;
* raw-disk residue tests that use disposable disk images and are ignored by default.

Destructive tests should use disposable temporary data. See [CONTRIBUTING.md](CONTRIBUTING.md) for the disposable-test feature, raw-disk test setup, and safe test instructions.

## Release Architecture

Release packaging is produced by the scripts in `scripts/`:

* `scripts/package-windows.ps1` - builds `dist/KnockKnock-Shredder-windows-x64.exe`
* `scripts/package-macos.sh` - builds `dist/KnockKnock-Shredder-macos-arm64.dmg`
* `scripts/package-linux.sh` - builds `dist/KnockKnock-Shredder-linux-x64.AppImage`

Code-signing and notarization status should be documented separately from source-level security and must never be implied when not present.

## Updating This Document

Update `ARCHITECTURE.md` whenever a change materially alters:

* module boundaries;
* path validation and protection;
* target execution and per-item results;
* persistence;
* PIN behavior;
* browser closing and cleanup;
* optional cleanup;
* cancellation;
* journaling;
* platform storage handling;
* privilege boundaries;
* network behavior;
* release trust model.
