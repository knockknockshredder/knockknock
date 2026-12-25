# KnockKnock

[![Release](https://img.shields.io/github/v/release/knockknockshredder/knockknock)](https://github.com/knockknockshredder/knockknock/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey)](#install)

**Open-source local data deletion utility for files, folders, and selected browser data.**

> Prepare sensitive local data for deliberate, controlled deletion.

KnockKnock is a cross-platform desktop application for overwriting and deleting user-selected local data. It supports storage-aware deletion methods, final-state write checks, persistent encrypted target lists, browser profile cleanup, and storage-aware handling for HDDs and SSDs.

---

## Table of Contents

- [Important Limitations](#important-limitations)
- [Features](#features)
- [Supported Browsers](#supported-browsers)
- [Deletion Methods](#deletion-methods)
- [Write Check](#write-check)
- [Install](#install)
- [Usage](#usage)
- [PIN Protection](#pin-protection)
- [Encrypted Target List](#encrypted-target-list)
- [System Tray](#system-tray)
- [How Deletion Works](#how-deletion-works)
- [Cancellation Behavior](#cancellation-behavior)
- [SSD Limitations](#ssd-limitations)
- [Journaling Filesystems](#journaling-filesystems)
- [Safety Design](#safety-design)
- [Tech Stack](#tech-stack)
- [Project Structure](#project-structure)
- [Development](#development)
- [Architecture](#architecture)
- [Responsible Use](#responsible-use)
- [Data Loss Warning](#data-loss-warning)
- [Security](#security)
- [Support](#support)
- [Contributing](#contributing)
- [License](#license)

---

## Important Limitations

KnockKnock performs **file-level deletion**, not whole-device sanitization.

This distinction matters:

- **SSDs use wear leveling and block remapping.** Software operating at the filesystem level cannot reliably overwrite every physical flash cell that may previously have contained a file.
- **Filesystem journals may retain metadata, including file names.** Filesystems such as NTFS, APFS, and ext4 may preserve metadata outside the file data directly controlled by KnockKnock.
- **Snapshots and Windows shadow copies may keep old data.** KnockKnock does not remove them. Free-space cleanup does not remove them either. See [LIMITATIONS.md](LIMITATIONS.md).
- **Free-space cleanup does not guarantee physical erasure.** It is off by default and asks the operating system to trim free space on an affected volume after deletion. The drive controller and the operating system still manage the underlying flash.
- **KnockKnock has no Undo.** Once processing begins, already processed targets are not restored by cancelling the operation.

> **Recommended:** for sensitive data stored on modern SSDs, full-disk encryption such as BitLocker, FileVault, or LUKS provides substantially stronger protection than relying on file-level overwrite alone — particularly when encryption was enabled before the sensitive data was written.

---

## Features

- **Files and folders** — add individual files or directory targets for deletion.
- **Deletion methods** — Automatic (one logical overwrite pass) and Legacy 3-pass (HDD-only compatibility).
- **Write checks** — off, spot, or full final-state read-back after the overwrite.
- **Recycle Bin / Trash** — one checkbox deletes the current user's bin on local drives, the same way as selected files. No system "empty bin" call is used. See [LIMITATIONS.md](LIMITATIONS.md#recycle-bin-and-trash).
- **Browser cleanup** — detects supported browser profiles, closes the selected browser and its other profiles, then deletes selected local browser data.
- **Per-item results** — each item is processed on its own; one failure does not stop the rest, and failures stay listed with a path and reason.
- **Review before deletion** — the confirmation screen lists read-only files, protected and blocked items, browsers that will close, and available cleanup options.
- **Protect system files** — on by default; covers the running system and other accounts on it, the home folder, and mount roots. A second system on another drive is not covered. KnockKnock's own program and data folder are always refused. See [ARCHITECTURE.md](ARCHITECTURE.md#protect-system-files) for the exact protected and unprotected places.
- **Optional free-space cleanup** — off by default; asks the operating system to trim free space on affected volumes after deletion, without changing deletion results.
- **Cross-platform** — Windows, macOS, and Linux.
- **Storage-aware behavior** — media detection gates the Legacy 3-pass method to confirmed magnetic HDD storage.
- **Encrypted target list** — persists pending targets encrypted with AES-256-GCM when PIN protection is enabled.
- **PIN protection** — locally stored bcrypt-hashed PIN with a persistent 3-attempt / 5-minute lockout.
- **System tray** — quick access to application actions without keeping the main window open.
- **Cancellation handling** — stops further overwrite work while preserving destructive cleanup semantics for already processed targets.
- **Crash recovery** — journal-based recovery for interrupted deletion operations.
- **Hard-link blocking** — targets with multiple hard links are refused.
- **Log path masking** — optional numbered or partially masked file paths in operation logs.
- **Real-time progress** — per-file progress, speed, and ETA.
- **Administrator elevation** — can request elevated privileges on Windows when an operation fails because of insufficient permissions.

---

## Supported Browsers

KnockKnock can detect supported installations and profiles for:

- Chrome, including Beta and Canary
- Firefox
- Edge, including Beta
- Brave, including Beta
- Opera, including Next
- Vivaldi
- Tor Browser
- Chromium

Browser cleanup can target selected local data types such as cache, cookies, history, passwords, and extensions.

Safari browser cleanup is not currently exposed because KnockKnock does not yet have a reliable running-state policy for Safari.

> Before deleting browser data, KnockKnock closes the selected browser and confirms it has exited. Closing a browser also closes its other profiles. KnockKnock checks the browser again before every file. Browser data is never touched while the browser is running or its state cannot be confirmed.

---

## Deletion Methods

KnockKnock offers two deletion methods. Both overwrite the file's data and then remove its filesystem entry.

| Method            | Passes | Behavior                                                                       |
| ----------------- | -----: | ------------------------------------------------------------------------------ |
| **Automatic**     |      1 | One pseudorandom logical overwrite pass before removal. Works on any local storage. |
| **Legacy 3-pass** |      3 | Fixed zeros → ones → random sequence. Available only for confirmed magnetic HDD storage. |

- **Automatic** is the default and recommended method. It performs one pseudorandom logical overwrite pass before removal and requires no media classification.
- **Legacy 3-pass** is a compatibility mode for confirmed magnetic HDD storage. It writes the fixed zeros → ones → random sequence, reflecting the historical DoD 5220.22-M three-pass practice. It is presented as a compatibility option only — not as a certification or as a claim of physical-erasure assurance. Each target's storage is validated before that target is changed; a target on a volume not confirmed as a magnetic HDD fails, while other targets continue. A volume whose media cannot be classified fails closed, and none of its targets are changed.

KnockKnock exposes no arbitrary pass counts, pattern selection, or pass-repeat options. The pass sequence is fixed per method.

> KnockKnock's design is informed by modern media-sanitization guidance, including NIST SP 800-88 Rev. 2, but KnockKnock performs file-level local deletion and does not claim whole-device sanitization certification or compliance.

---

## Write Check

The write check reads back data from the final logical file range after the last overwrite pass. It checks the write result — that the expected data can be read back through the same logical storage interface.

- **Off** — skips read-back after the overwrite.
- **Spot** — checks the final overwrite at distributed locations. Small files are checked in full.
- **Full** — reads back the entire final logical file range.

> The write check runs once, after the last pass. It verifies the write result, not physical-media erasure. It does not prove that inaccessible physical blocks, filesystem metadata, or other copies of the data no longer exist.

---

## Install

### Download Prebuilt Binaries

Download the latest release from the [Releases page](https://github.com/knockknockshredder/knockknock/releases/latest).

| Platform                | Release file                          | Run                                                         |
| ----------------------- | ------------------------------------- | ----------------------------------------------------------- |
| **Windows x64**         | `KnockKnock_<version>_x64.exe`        | Place in a writable folder and run                          |
| **macOS Apple Silicon** | `KnockKnock_<version>_aarch64.dmg`    | Open the DMG and drag `KnockKnock.app` to a writable folder |
| **Linux x64**           | `KnockKnock_<version>_amd64.AppImage` | Make executable and run                                     |

> **Note:** current Windows builds are unsigned, and macOS builds are neither signed with an Apple developer certificate nor notarized, so the operating system may display a security warning.

#### Windows

Run the `.exe` directly. No installer is required.

Windows SmartScreen may warn about the current unsigned build.

#### macOS

1. Open the `.dmg`.
2. Drag `KnockKnock.app` to a writable folder.
3. macOS may block the first launch because the build is not notarized by Apple. If it does, open **System Settings → Privacy & Security** and choose **Open Anyway**.

#### Linux

```bash
chmod +x KnockKnock_*_amd64.AppImage
./KnockKnock_*_amd64.AppImage
```

---

## Usage

### Files and Folders

1. **Launch KnockKnock.**
2. **Add targets** by dragging files or folders into the application or using the file/folder picker.
3. **Review the target list.**
4. **Choose a deletion method.**
5. **Choose a write-check level (off, spot, or full) where applicable.**
6. **Confirm the destructive operation.** The confirmation screen lists read-only files, protected and blocked items, and available cleanup options.
7. KnockKnock processes each item on its own and reports a result for each item. Failures stay listed with their path and reason; one failure does not stop the rest.

> Files and folders on a local drive can be added; they do not have to be inside your home folder. On Windows, fixed, removable and RAM drives can be processed. A whole drive or filesystem root can be selected only with **Protect system files** off; its contents are deleted and the root stays. Network locations and volumes mounted inside a selected folder are refused.

> The confirmation covers the targets and browser profiles shown when the dialog opens. Items added later stay in the list and are not deleted.

> Symlinks are rejected as a safety measure.

To include the bin, tick **Recycle Bin** or **Trash** below the target list. The box is unticked each time. Only the items listed when the confirmation opens are deleted; items added to the bin later stay.

### Browser Cleanup

1. KnockKnock detects supported installed browsers and profiles.
2. Select the browser profile and local data types you want to process.
3. Review the confirmation screen before confirming. It lists read-only files, protected and blocked items, and browsers that will close.
4. On confirmation, KnockKnock closes the selected browser and confirms it has exited. Closing a browser also closes its other profiles.
5. Selected browser data is processed using the same per-item deletion pipeline as other targets. If KnockKnock cannot close the browser or confirm it has exited, its data is not touched.

> Browser cleanup is destructive. Review selected profiles and data types carefully before confirming.

---

## PIN Protection

PIN protection can be enabled in **Settings**.

The PIN is hashed with bcrypt and stored locally. After three failed attempts, PIN entry is locked for five minutes. The lockout state persists across application restarts.

> The application lockout is intended to slow interactive guessing through KnockKnock. It should not be treated as a substitute for operating-system or full-disk encryption.

---

## Encrypted Target List

When PIN protection is enabled, KnockKnock can persist the pending target list between application sessions.

The target list is encrypted using:

- AES-256-GCM
- PBKDF2-SHA256 key derivation
- 1,000,000 PBKDF2 iterations

After unlocking KnockKnock with the configured PIN, persisted targets can be restored.

The list is saved when it changes, and KnockKnock overwrites the previous saved copy. When the list is empty, the saved-list file is removed; your PIN and settings stay. Successfully deleted items leave the saved list; failed and not-started items stay so you can retry them. Earlier copies [may remain](LIMITATIONS.md#encrypted-target-list).

> The encrypted vault protects **KnockKnock's persisted target information**. It does not move the target files into an encrypted container or encrypt the contents of those files.

---

## System Tray

KnockKnock can remain available from the system tray for quick access to supported actions without keeping the main window open.

Tray functionality includes quick access to pending deletion operations and clipboard-related actions.

---

## How Deletion Works

A successful local file deletion generally follows this logical pipeline:

1. **Validate** — confirm the target exists and apply path-safety and protection checks.
2. **Block hard links** — targets with multiple hard links are refused; the check is repeated against the already-open handle before any write.
3. **Classify storage** — for the Legacy 3-pass method only, confirm the target's volume is a magnetic HDD before that target is changed.
4. **Open target** — open the file for destructive writes.
5. **Overwrite** — write the method's fixed pass sequence.
6. **Sync** — flush the overwritten data.
7. **Write check** — optionally read back the final logical range (spot or full).
8. **Journal** — record the pending names of a folder's files for crash recovery.
9. **Rename** — replace the original filename with a randomized name.
10. **Sync parent** — flush the directory change.
11. **Delete** — remove the filesystem entry.
12. **Sync parent** — flush the directory change again.
13. **Clear journal** — remove the completed cleanup record.
14. **Report** — return structured per-item results and failures.

Zero-length files skip the overwrite, sync, and write-check stages and proceed directly from journal to rename to deletion.

Each item is processed on its own. One failure does not stop the remaining items, and a folder stays when something inside it could not be deleted.

> Exact low-level behavior varies by platform, storage device, target type, and failure condition.

---

## Cancellation Behavior

Cancelling an active operation does **not** undo work that has already occurred.

KnockKnock uses stop-after-current-file cancellation. The file currently being processed completes its overwrite passes, optional final check, journal, rename, and destructive cleanup before Stop takes effect. No further file or target is started. A partly processed item with no failure is shown as Stopped, not Not started. On large files, cancellation can take until the active file completes. Stop also skips optional free-space cleanup; a volume already being trimmed finishes.

> Do not use cancellation as a recovery mechanism.

---

## SSD Limitations

SSDs do not behave like magnetic hard drives.

Their controllers use wear leveling and logical-to-physical block remapping. As a result, rewriting a logical file does not guarantee that every physical flash cell previously associated with that file has been overwritten. Extra overwrite passes cannot fix this: the controller may place later writes in different physical locations.

KnockKnock can optionally ask the operating system to trim free space on an affected volume after deletion. Free-space cleanup is off by default, covers the whole drive, and does not remove snapshots, shadow copies, backups, or data in use. A successful trim request does not prove that physical flash cells were erased. See [LIMITATIONS.md](LIMITATIONS.md#free-space-cleanup-trim) for per-system behavior.

Neither file-level overwrite nor operating-system deallocation provides a universal physical-erasure guarantee on SSD hardware.

> For stronger protection of sensitive data on SSDs, use full-disk encryption such as BitLocker, FileVault, or LUKS.

---

## Journaling Filesystems

Filesystems including NTFS, APFS, and ext4 may retain file metadata, including file names, in journals or other filesystem structures outside the target file itself.

KnockKnock operates on the selected file data and filesystem entry. It cannot erase every filesystem-maintained record from normal application space.

---

## Safety Design

KnockKnock includes multiple safeguards around destructive filesystem operations:

- Path validation before processing.
- Path protection re-checked in the deletion path. KnockKnock's own program and data folder are always refused.
- The Protect system files setting, on by default; a missing, unreadable, or corrupt settings file keeps it on.
- Per-item results: one failure does not stop the remaining items, and a folder stays if something inside it could not be deleted.
- Rejection of symlinks.
- Rejection of network locations and of volumes mounted inside a selected folder.
- Blocking of hard-linked targets (preflight plus open-handle recheck).
- Per-target HDD-only validation for the Legacy 3-pass method.
- Browser data cleaned only after the selected browser is closed and confirmed exited.
- Optional free-space cleanup, off by default, that never changes a deletion result.
- Destructive cleanup handling after cancellation.
- Journal-based recovery of interrupted cleanup operations.
- Persistent PIN lockout state.
- Authenticated AES-256-GCM encryption for persisted target data.
- Explicit user confirmation after a read-only pre-deletion review. Only the targets present when the confirmation opens are processed.

> These protections reduce the risk of unintended deletion but do not replace careful review of the selected targets.

---

## Tech Stack

- **Backend:** Rust deletion engine crate + Tauri 2.x desktop layer
- **Frontend:** React 19 + TypeScript + Tailwind CSS 4
- **Vault encryption:** AES-256-GCM
- **Key derivation:** PBKDF2-SHA256
- **Random overwrite stream:** ChaCha20
- **PIN hashing:** bcrypt
- **File I/O:** platform-specific filesystem operations for Windows, macOS, and Linux

---

## Project Structure

```text
KnockKnock/
├── crates/
│   └── knockknock-engine/
│       └── src/
│           ├── browser/
│           ├── cleanup/
│           ├── drive/
│           ├── paths.rs
│           └── shredder/
├── src-tauri/
│   ├── src/
│   │   ├── commands/
│   │   ├── notifications/
│   │   ├── pin/
│   │   ├── progress.rs
│   │   ├── tray/
│   │   ├── vault/
│   │   ├── lib.rs
│   │   └── main.rs
│   ├── Cargo.toml
│   └── tauri.conf.json
├── src/
│   ├── components/
│   ├── contexts/
│   ├── hooks/
│   ├── sections/
│   └── types/
├── package.json
└── README.md
```

---

## Development

### Prerequisites

- [Node.js](https://nodejs.org/) 22 recommended to match CI
- [pnpm](https://pnpm.io/) 10
- [Rust](https://www.rust-lang.org/tools/install) 1.86 or newer
- Tauri 2

Platform-specific build dependencies are also required.

#### Windows

Visual Studio Build Tools with the C++ workload.

#### macOS

Xcode Command Line Tools:

```bash
xcode-select --install
```

#### Linux

For Debian/Ubuntu-based development environments:

```bash
sudo apt install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libgtk-4-dev
```

### Setup

```bash
git clone https://github.com/knockknockshredder/knockknock.git
cd knockknock
pnpm install
```

### Commands

```bash
pnpm dev
pnpm tauri dev
pnpm build
pnpm tauri build
pnpm test
pnpm lint
```

- `pnpm dev` — start the Vite frontend development server.
- `pnpm tauri dev` — run the desktop application in development mode.
- `pnpm build` — build the frontend.
- `pnpm tauri build` — build the desktop application.
- `pnpm test` — run the configured Rust and frontend test suites.
- `pnpm lint` — run the configured static/type checks.

---

## Architecture

The application separates the React frontend, the Tauri command layer, and the deletion engine crate (`crates/knockknock-engine`).

The engine crate has no Tauri dependency. It provides policy-driven deletion methods, final-state write checks, platform-specific I/O, validation, protection checks, per-item results, review, browser handling, optional cleanup, journaling, cancellation handling, and progress reporting. The Tauri layer adds commands, persistence, PIN, tray, and notifications.

Frontend commands are sent to the Tauri layer through IPC, while progress updates are emitted back to the UI as application events.

```text
React UI
   │
   │ Tauri invoke
   ▼
Tauri command layer (src-tauri)
   │
   ▼
Engine crate: shredder / browser / drive / cleanup
   │
   │ progress events
   ▼
React UI
```

---

## Responsible Use

KnockKnock is intended for legitimate privacy, security, and authorized data-disposal purposes.

Examples include:

- disposing of personal files before transferring or retiring storage;
- removing sensitive local data from shared workstations;
- clearing selected local browser data;
- supporting authorized organizational data-disposal workflows;
- protecting sensitive personal or professional information.

You are responsible for the targets you select and for complying with applicable law.

Do not use KnockKnock to:

- delete data you do not have authority to delete;
- intentionally destroy evidence unlawfully;
- obstruct justice;
- perform any other unlawful activity.

> The software does not itself establish compliance with GDPR, HIPAA, PCI DSS, or any other legal or industry framework.

---

## Data Loss Warning

> **KnockKnock performs destructive operations and has no Undo function.**

Once a target has been processed, KnockKnock cannot restore it.

File-level overwrite and deletion also do not constitute a guarantee that every physical remnant, filesystem record, or separate copy of the information has ceased to exist.

**Review every target carefully before confirming an operation.**

---

## Security

Security vulnerabilities should not be reported through public issues.

See [SECURITY.md](SECURITY.md) for the project's vulnerability reporting policy and security design principles.

---

## Support

If KnockKnock is useful to you:

- **Star the repository** — helps others discover the project.
- **Report bugs** — through [GitHub Issues](https://github.com/knockknockshredder/knockknock/issues).
- **Contribute** — by following [CONTRIBUTING.md](CONTRIBUTING.md).

---

## Contributing

Contributions are welcome.

See [CONTRIBUTING.md](CONTRIBUTING.md) for setup instructions, development conventions, testing guidance, and vulnerability-reporting rules.

---

## License

KnockKnock is released under the [MIT License](LICENSE).

The MIT License permits personal and commercial use, modification, distribution, and sublicensing subject to the terms of the license.

---

**Website:** [knockknockapp.org](https://knockknockapp.org)
