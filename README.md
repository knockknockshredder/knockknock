# KnockKnock

[![Release](https://img.shields.io/github/v/release/knockknockshredder/knockknock)](https://github.com/knockknockshredder/knockknock/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey)](#install)

**Open-source local data deletion utility for files, folders, and selected browser data.**

> Prepare sensitive local data for deliberate, controlled deletion.

KnockKnock is a cross-platform desktop application for overwriting and deleting user-selected local data. It uses a Rust deletion engine and a native Rust interface. It supports presets for files, folders, browser profiles, the clipboard, and the Recycle Bin or Trash, storage-aware deletion methods, final-state write checks, optional PIN protection, and an encrypted saved copy of presets when a PIN is on.

![KnockKnock on made-up files: a new preset, files added, the review, the deletion, and the report](.github/media/demo.gif)

*Made-up files; the deletion itself is shown about five times faster.*

---

## Table of Contents

- [Important Limitations](#important-limitations)
- [Features](#features)
- [Supported Browsers](#supported-browsers)
- [Deletion Methods](#deletion-methods)
- [Write Check](#write-check)
- [Install](#install)
- [Upgrading](#upgrading)
- [Usage](#usage)
- [PIN Protection](#pin-protection)
- [Saved Presets](#saved-presets)
- [System Tray](#system-tray)
- [How Deletion Works](#how-deletion-works)
- [Cancellation Behavior](#cancellation-behavior)
- [SSD Limitations](#ssd-limitations)
- [Journaling Filesystems](#journaling-filesystems)
- [Safety Design](#safety-design)
- [Tech Stack](#tech-stack)
- [Project Structure](#project-structure)
- [Development](#development)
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

- **Presets** — keep named presets containing files, folders, browser profiles, the Recycle Bin or Trash, and the clipboard; an item in several presets is deleted once.
- **Files and folders** — add individual files or directory targets to a preset for deletion.
- **Deletion methods** — Automatic (one logical overwrite pass) and Legacy 3-pass (HDD-only compatibility), selected in Settings.
- **Write checks** — off, spot, or full final-state read-back after the overwrite, selected in Settings.
- **Recycle Bin / Trash** — a preset can include the current user's bin on local drives, deleted the same way as selected files. No system "empty bin" call is used. See [LIMITATIONS.md](LIMITATIONS.md#recycle-bin-and-trash).
- **Clipboard** — a preset can include the clipboard, which is emptied when the deletion starts. Clipboard history, synced copies, and copies held by other programs are not cleared.
- **Browser cleanup** — detects supported browser profiles, closes the selected browser and its other profiles, then deletes the local browser data.
- **Per-item results** — each item is processed on its own; one failure does not stop the rest, and failures stay listed with a path and reason.
- **Review before deletion** — the confirmation screen lists read-only files, protected and blocked items, browsers that will close, and available cleanup options.
- **Protect system files** — on by default; covers the running system and other accounts on it, the home folder, and mount roots. A second system on another drive is not covered. KnockKnock's own program and data folder are always refused. See [ARCHITECTURE.md](ARCHITECTURE.md#protect-system-files) for the exact protected and unprotected places.
- **Optional free-space cleanup** — off by default; asks the operating system to trim free space on affected volumes after deletion, without changing deletion results.
- **Cross-platform** — Windows, macOS, and Linux.
- **Storage-aware behavior** — media detection gates the Legacy 3-pass method to confirmed magnetic HDD storage.
- **Saved presets** — without a PIN, presets last until the app closes. With a PIN on, presets are saved encrypted with AES-256-GCM in the data folder.
- **PIN protection** — optional local PIN. When a PIN is on, it is needed to open the app, to start deletion, to stop a deletion, and to change it or turn it off. Wrong tries lead to growing waits that survive a restart.
- **System tray** — quick access to actions such as showing the window, deleting selected items, clearing the clipboard, opening Settings, and quitting.
- **Cancellation handling** — stops further overwrite work while preserving destructive cleanup semantics for already processed targets.
- **Crash recovery** — journal-based: a deletion interrupted after a file was renamed is finished at the next start; what cannot be finished is listed with a reason.
- **Hard-link blocking** — targets with multiple hard links are refused.
- **Log path display** — optional numbered or partially hidden file paths in operation logs.
- **Real-time progress** — per-file progress and status during deletion.
- **Administrator rights when needed** — the review says how many items need them; tick the checkbox, and after one system prompt a one-time helper deletes only those. Works on Windows, macOS, and Linux.
- **Administrator retry** — on Windows, items that fail because of permissions can be offered for retry as administrator.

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

A browser profile in a preset covers its cache, cookies, history, and saved passwords. Extensions and the rest of the profile are not deleted.

Safari browser cleanup is not currently exposed because KnockKnock does not yet have a reliable running-state policy for Safari.

> Before deleting browser data, KnockKnock closes the selected browser and confirms it has exited. Closing a browser also closes its other profiles. KnockKnock checks the browser again before every file. Browser data is never touched while the browser is running or its state cannot be confirmed.

---

## Deletion Methods

KnockKnock offers two deletion methods. Both overwrite the file's data and then remove its filesystem entry. Choose the method in **Settings**.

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

The write check reads back data from the final logical file range after the last overwrite pass. It checks the write result — that the expected data can be read back through the same logical storage interface. Choose the write check in **Settings**.

- **Off** — skips read-back after the overwrite.
- **Spot** — checks the final overwrite at distributed locations. Small files are checked in full.
- **Full** — reads back the entire final logical file range.

> The write check runs once, after the last pass. It verifies the write result, not physical-media erasure. It does not prove that inaccessible physical blocks, filesystem metadata, or other copies of the data no longer exist.

---

## Install

### Download Prebuilt Binaries

Download the latest release from the [Releases page](https://github.com/knockknockshredder/knockknock/releases/latest).

| Platform                | Release file                          | Run                                                         |
| ----------------------- | ---------------------------------------------- | ----------------------------------------------------------- |
| **Windows x64**         | `KnockKnock-Shredder-windows-x64.exe`          | Place in a writable folder and run                          |
| **macOS Apple Silicon** | `KnockKnock-Shredder-macos-arm64.dmg`          | Open the DMG and drag `KnockKnock Shredder.app` to a writable folder |
| **Linux x64**           | `KnockKnock-Shredder-linux-x64.AppImage`       | Make executable and run                                     |

KnockKnock keeps its data in `KnockKnock-data`, in the same folder as the application, so that folder has to be writable. The macOS build needs macOS 11 or newer. The Linux build is made on Ubuntu 22.04 and needs a system of that age or newer.

To check a download, compare its SHA-256 with `SHA256SUMS.txt` on the release page:

```bash
sha256sum KnockKnock-Shredder-linux-x64.AppImage              # Linux
shasum -a 256 KnockKnock-Shredder-macos-arm64.dmg             # macOS
Get-FileHash KnockKnock-Shredder-windows-x64.exe              # Windows PowerShell
```

> **Note:** current Windows builds are unsigned, and macOS builds are neither signed with an Apple developer certificate nor notarized, so the operating system may display a security warning.

#### Windows

Run the `.exe` directly. No installer is required.

Windows SmartScreen may warn about the current unsigned build.

#### macOS

1. Open the `.dmg`.
2. Drag `KnockKnock Shredder.app` to a writable folder.
3. macOS may block the first launch because the build is not notarized by Apple. If it does, open **System Settings → Privacy & Security** and choose **Open Anyway**.

#### Linux

```bash
chmod +x KnockKnock-Shredder-linux-x64.AppImage
./KnockKnock-Shredder-linux-x64.AppImage
```

---

## Upgrading

From 0.7.1 or older:

1. Close the old version.
2. Put the new application in the same folder as the old one, next to `KnockKnock-data`. The file names have changed, so the old file is not replaced; remove it yourself.
3. Start the new version and enter your PIN. The PIN, settings, and unfinished deletions are kept, and the saved list becomes the preset **Saved list**.

> Older versions cannot open the saved presets of 0.8.0. Do not run an older version on the same folder.

---

## Usage

### Presets, Files, and Folders

1. **Launch KnockKnock.**
2. **Create or open a preset.**
3. **Add items** — files, folders, browser profiles, the Recycle Bin / Trash, or the clipboard. Files and folders can also be dragged into the window.
4. **Review the preset.**
5. **Choose deletion method and write check in Settings if needed.**
6. **Confirm the destructive operation.** The confirmation screen lists read-only files, protected and blocked items, browsers that will close, items that need administrator rights, and available cleanup options.
7. KnockKnock processes each item on its own and reports a result for each item. Failures stay listed with their path and reason; one failure does not stop the rest.

### Files That Need Administrator Rights

When the review finds items that this user may not delete but an administrator could, it shows how many and lists them. Tick **Delete N items with administrator rights** to have them deleted too. The system asks for permission once; then a helper deletes only these reviewed items and ends. Nothing is installed, and KnockKnock itself keeps running without those rights. The log says whether the rights were given and what was deleted with them.

Without the tick, or if you decline, the other items are deleted and these are listed as not deleted. Browser data, the Recycle Bin / Trash, and protected system locations are not covered. See [LIMITATIONS.md](LIMITATIONS.md#administrator-elevation) for the rest.

> Files and folders on a local drive can be added; they do not have to be inside your home folder. On Windows, fixed, removable and RAM drives can be processed. A whole drive or filesystem root can be selected only with **Protect system files** off; its contents are deleted and the root stays. Network locations and volumes mounted inside a selected folder are refused.

> The confirmation covers the items shown when it opens. Items added later stay in the preset and are not deleted. Only the Recycle Bin or Trash items found by then are deleted; items added to the bin later stay.

> Symlinks are rejected as a safety measure.

### Browser Cleanup

1. KnockKnock detects supported installed browsers and profiles.
2. Add the browser profile data you want to process to a preset.
3. Review the confirmation screen before confirming. It lists read-only files, protected and blocked items, and browsers that will close.
4. On confirmation, KnockKnock closes the selected browser and confirms it has exited. Closing a browser also closes its other profiles.
5. Selected browser data is processed using the same per-item deletion pipeline as other targets. If KnockKnock cannot close the browser or confirm it has exited, its data is not touched.

> Browser cleanup is destructive. Review selected profiles carefully before confirming.

---

## PIN Protection

PIN protection can be enabled in **Settings**.

When a PIN is on:

- the PIN is needed to open the app;
- the PIN is needed to start deletion;
- the PIN is needed to stop a deletion;
- the PIN is needed to change it or turn it off.

When a PIN is off, presets last until the app closes.

The PIN is stored locally as a hash. The fifth wrong try starts a wait of 30 seconds; each further wrong try doubles it, up to 5 minutes. A damaged lockout file locks PIN entry for 24 hours. The wait persists across application restarts and also applies to stopping a deletion.

> The application lockout is intended to slow interactive guessing through KnockKnock. It should not be treated as a substitute for operating-system or full-disk encryption.

---

## Saved Presets

When PIN protection is enabled, KnockKnock can persist presets between application sessions.

The saved copy is encrypted using:

- AES-256-GCM
- PBKDF2-SHA256 key derivation
- 1,000,000 PBKDF2 iterations

After unlocking KnockKnock with the configured PIN, saved presets can be restored.

The saved copy is updated when presets change. When there are no presets to save, the saved preset file is removed; your PIN and settings stay. Successfully deleted items leave the saved presets; failed and not-started items stay so you can retry them. Earlier copies [may remain](LIMITATIONS.md#encrypted-target-list).

> The encrypted saved copy protects **KnockKnock's persisted preset information**. It does not move the target files into an encrypted container or encrypt the contents of those files.

---

## System Tray

KnockKnock can remain available from the system tray for quick access to supported actions without keeping the main window open.

Tray actions include showing the window, deleting selected items, clearing the clipboard, opening Settings, and quitting.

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
- Authenticated AES-256-GCM encryption for saved preset data when a PIN is on.
- Explicit user confirmation after a read-only pre-deletion review. Only the items present when the confirmation opens are processed.

> These protections reduce the risk of unintended deletion but do not replace careful review of the selected targets.

---

## Tech Stack

- **Deletion engine:** Rust (`crates/knockknock-engine`)
- **Desktop app:** Rust + GPUI (through the `gpui-kit` crate)
- **Saved preset encryption:** AES-256-GCM
- **Key derivation:** PBKDF2-SHA256
- **Random overwrite stream:** ChaCha20
- **PIN hashing:** bcrypt
- **File I/O:** platform-specific filesystem operations for Windows, macOS, and Linux

---

## Project Structure

```text
KnockKnock/
├── crates/
│   ├── knockknock-engine/
│   │   └── src/
│   │       ├── browser/
│   │       ├── cleanup/
│   │       ├── drive/
│   │       ├── paths.rs
│   │       ├── shredder/
│   │       └── trash/
│   └── knockknock/
│       └── src/
│           ├── core/   # presets, PIN, settings, runs, rules
│           ├── ui/     # window and screens
│           ├── demo.rs
│           └── main.rs
├── scripts/
│   ├── package-linux.sh
│   ├── package-macos.sh
│   └── package-windows.ps1
├── ARCHITECTURE.md
├── CHANGELOG.md
├── CONTRIBUTING.md
├── LIMITATIONS.md
├── README.md
├── SECURITY.md
└── THREAT_MODEL.md
```

---

## Development

### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) 1.100 or newer (the engine crate alone builds with 1.86)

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
sudo apt-get update
sudo apt-get install -y pkg-config libfontconfig-dev libfreetype-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev libx11-xcb-dev libvulkan-dev
```

### Setup

```bash
git clone https://github.com/knockknockshredder/knockknock.git
cd knockknock
```

### Commands

```bash
cargo run -p knockknock
cargo test -p knockknock
cargo test -p knockknock-engine
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

- `cargo run -p knockknock` — run the desktop application.
- `cargo test -p knockknock` — run app tests.
- `cargo test -p knockknock-engine` — run deletion engine tests.
- `cargo clippy --workspace --all-targets -- -D warnings` — run Rust lint checks.
- `cargo fmt --all --check` — check formatting.

For a safe demo with made-up data (driver feature), run:

```bash
cargo run -p knockknock --features driver -- --demo <empty folder>
```

See [ARCHITECTURE.md](ARCHITECTURE.md) for the component boundaries.

The demo uses that folder as its data and stands in for the computer; it does not read your browsers, Trash, or files.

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
