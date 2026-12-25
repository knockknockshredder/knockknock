# KnockKnock Threat Model

This document describes what KnockKnock is designed to protect, what security properties it attempts to provide, and what is intentionally outside its scope.

It should be read together with:

* [SECURITY.md](SECURITY.md)
* [LIMITATIONS.md](LIMITATIONS.md)
* [ARCHITECTURE.md](ARCHITECTURE.md)

## Scope

KnockKnock is a local desktop utility for deliberate deletion of user-selected local data.

Its security model primarily concerns:

* selecting the correct target;
* avoiding unintended path redirection;
* performing the configured local overwrite/deletion workflow;
* preserving the integrity and confidentiality of the persisted target list;
* requiring configured user authorization;
* handling interruption and partial failure predictably.

KnockKnock is **not** a whole-device sanitization product.

## Protected Assets

The main assets considered by this threat model are:

### User-selected file and folder targets

KnockKnock should operate only on targets explicitly selected by the user and accepted by its validation/execution layers.

### Target identity

Link, junction, and mount redirection is refused: selected links and junctions are rejected, a volume mounted inside a selection is refused, and each item is held and checked by its identity while it is processed.

The review identifies an item by path and kind only, so if another program replaces a selected folder at the same path between the review and its turn, the new folder at that path is deleted.

### Persisted target metadata

When persistence is enabled, KnockKnock stores selected target paths and target types for future sessions.

This information may itself be sensitive.

### PIN-related state

The locally configured PIN, verifier, lockout state, and cryptographic key-derivation inputs must be handled consistently with the application's authentication design.

### Application-controlled logs and settings

Target information should not be exposed through KnockKnock-controlled logging when the user has selected a masked logging mode.

## Security Goals

### G1 — Correct target execution

KnockKnock should delete only the file, folder, or local browser-profile data that the user selected and confirmed. Items added after the confirmation opens are not part of it.

### G2 — Path-redirection resistance

Links and other filesystem mechanisms must not be able to redirect a destructive operation to an unintended target.

### G3 — Explicit destructive authorization

Destructive execution should require explicit user action and any configured PIN gate.

### G4 — Fail-closed behavior

If KnockKnock cannot safely determine or persist the state required for a destructive operation, it should stop rather than silently weaken the safety model.

### G5 — Visible failure

A failed destructive operation must not be reported as successful.

### G6 — Persisted target confidentiality and integrity

The saved target list should not be stored as ordinary readable plaintext when PIN-backed persistence is active, and modifications must be detected by authenticated encryption.

### G7 — Predictable interruption handling

Cancellation, process interruption, or partial cleanup must not silently create an apparently successful result.

### G8 — Local operation

The destructive filesystem pipeline should not depend on a remote service or transmit target file contents or paths to an external service.

## Non-Goals

KnockKnock does not claim to:

### Defeat every forensic recovery technique

KnockKnock cannot guarantee that every physical or historical copy of selected information becomes unrecoverable.

### Sanitize an entire storage device

File-level deletion is different from device-level media sanitization. A file inside a virtual disk, disk image, or layered storage system is not a direct overwrite of the host drive.

### Control SSD firmware

KnockKnock cannot directly control flash translation layers, wear leveling, spare blocks, over-provisioned cells, or storage-controller remapping.

### Guarantee physical erasure through free-space cleanup

KnockKnock can optionally ask the operating system to trim free space on an affected volume after deletion. Free-space cleanup is off by default, covers all free space on that volume, and does not prove that data was physically erased or remove snapshots or other copies.

### Remove copies outside the selected local target

KnockKnock does not remove:

* backups it did not create;
* cloud copies;
* synchronized copies on other devices;
* remote browser-account data;
* snapshots outside its control;
* Windows Volume Shadow Copies or other previous versions.

### Remove every operating-system record

Operating systems and filesystems may retain:

* filesystem metadata, including file names;
* journal entries;
* indexing records;
* crash information;
* extended attributes, resource forks, and similar attached metadata;
* other system-managed records.

### Protect an already-compromised unlocked system

If an attacker already controls the operating system, user session, kernel, or KnockKnock process, this threat model no longer provides strong guarantees.

### Replace full-disk encryption

KnockKnock is not a substitute for BitLocker, FileVault, LUKS, or equivalent storage encryption.

### Provide stealth

KnockKnock does not attempt to conceal:

* its executable;
* its process;
* its UI;
* its tray presence;
* its filesystem activity.

### Provide legal or compliance guarantees

KnockKnock does not determine whether a deletion is lawful and does not itself establish compliance with GDPR, HIPAA, PCI DSS, or another regulatory framework.

## Adversary Classes

### A1 — Ordinary logical file recovery

An attacker attempts to recover a conventionally deleted file from accessible filesystem/storage space.

KnockKnock's overwrite pipeline is intended to reduce this form of recoverability on storage where logical overwrite maps meaningfully to the underlying data.

### A2 — Local user with access to KnockKnock application data

An attacker obtains files from `KnockKnock-data/` and attempts to inspect persisted target information or bypass application-level PIN protections.

Authenticated encryption and PIN-derived key material are relevant here, but PIN entropy remains an important limitation.

### A3 — Malicious filesystem state

An attacker or concurrent process attempts to replace, redirect, or mutate a selected target through filesystem links or race conditions.

KnockKnock's validation and platform-specific execution layers are intended to resist this class of attack.

### A4 — Process with control of an unlocked user session

A process already running with sufficient privileges may be able to:

* inspect application memory;
* read user-accessible targets;
* interfere with filesystem state;
* manipulate UI interactions;
* access unlocked application state.

KnockKnock does not claim strong isolation against this adversary.

### A5 — Physical or laboratory forensic access

An attacker has specialized hardware, firmware access, storage-level tooling, or forensic capabilities beyond normal filesystem APIs.

KnockKnock does not claim to defeat this adversary across all storage technologies.

## Trust Boundaries

### React frontend

The frontend presents:

* target selection;
* the pre-deletion review and destructive confirmation;
* overwrite settings;
* browser selection;
* PIN interactions;
* per-item results, status, and errors.

It is not the final authority for filesystem safety.

### Tauri IPC boundary

Frontend requests cross into the Rust backend through registered Tauri commands.

Security-sensitive validation must not rely only on frontend state.

### Rust backend

The Rust engine crate and Tauri command layer are the authority for:

* path validation and protection;
* destructive execution and per-item results;
* drive classification;
* browser closing and cleanup;
* optional free-space cleanup;
* PIN verification;
* vault persistence;
* journal operations;
* settings persistence.

### Operating system and filesystem

KnockKnock relies on operating-system filesystem semantics and platform APIs.

The threat model assumes the kernel and filesystem implementation are not themselves malicious.

### Storage hardware

KnockKnock does not control internal storage-controller behavior.

This is particularly important for SSDs.

## Primary Threats and Mitigations

The Recycle Bin / Trash is deleted by id: the backend looks every item up again in the current user's own bins, so the frontend cannot name a path through this command, and another user's bin is not reachable through it.

| Threat                                                  | Current mitigation                                                |
| ------------------------------------------------------- | ----------------------------------------------------------------- |
| Path points to an unsafe or protected target            | Backend path validation; protection setting on by default (running system and other accounts, not another system on another drive); protection rechecked in the deletion path; app program and data folder always refused; exact places in [ARCHITECTURE.md](ARCHITECTURE.md#protect-system-files) |
| Link redirects deletion                                 | Link/reparse handling and no-follow execution safeguards          |
| Directory traversal escapes selected root               | Root-scoped platform execution                                    |
| Target changes between validation and deletion          | Identity checks and handle-relative execution in folder workflows |
| Entry swapped between check and removal on Unix         | Identity verified immediately before rename/unlink; short window remains if another process can write to the parent directory |
| Network filesystem behaves unpredictably                | Detected network filesystems are rejected; a volume mounted inside a selected folder is refused |
| Multiple hard links create ambiguous deletion semantics | Hard links are blocked at preflight and rechecked at execution  |
| Process interruption during cleanup                     | Durable cleanup journal tracks unresolved operations; recovery deletes only a generated name with the recorded identifiers, after the protection check |
| Authentication bypass                                   | PIN verification gates configured operations                      |
| Repeated interactive PIN guessing                       | Persistent lockout state                                          |
| Persisted target list disclosure/tampering              | Authenticated encryption with PIN-derived keys                    |
| Sensitive paths exposed in KnockKnock log UI            | User-selectable path masking                                      |
| Browser modified while being cleaned                    | Selected browser is closed first and confirmed exited; the check repeats before every file; cleanup stops when it cannot be confirmed closed or runs again |
| SSD overwrite interpreted as physical erasure           | SSD-specific warnings and documented limitations                  |

The browser is confirmed closed before each browser file is written, so one that starts between that check and the write is noticed only at the next file; on Windows, a program under a name the installation did not have at the start is then noticed only by its profile lock.

A drive swapped for another with the same device number and mount path, or a swap while the password prompt is open, may not be detected by the identity check.

## PIN Model

The PIN is an application authorization mechanism and an input to persisted-target protection.

A numeric PIN has lower entropy than a strong random password.

While a PIN change with a saved list is unfinished, `pin.json` holds the hashes of both the previous and the new PIN. Only one of the two is accepted. The previous hash is removed when the change is settled, and overwritten in the same best-effort way as other replaced files.

Rate limiting and lockout help against interactive attempts through KnockKnock, but should not be interpreted as proof against unlimited offline guessing by an attacker who can copy local application data.

Users with a high-risk threat model should also rely on operating-system account security and full-disk encryption.

## Persisted Target Data

KnockKnock's encrypted target persistence protects target paths and related metadata.

It does **not** encrypt the contents of the target files.

The target files remain wherever the user originally stored them.

KnockKnock overwrites the previous saved copy when the list changes; earlier copies may remain (see [LIMITATIONS.md](LIMITATIONS.md#encrypted-target-list)). An empty list removes the saved-list file. Removing the saved list does not remove the PIN or settings. Failed and not-started targets stay in the list.

## Cancellation Model

Cancellation means:

> stop further destructive processing as soon as the implementation can do so safely.

Cancellation does **not** mean:

> restore data already overwritten or processed.

Cancellation is stop-after-current-file: the file in progress completes its destructive lifecycle and cleanup, and no further file or target is started. Stop also skips optional free-space cleanup for the run.

## Crash Recovery Model

KnockKnock's journal exists to track unresolved destructive cleanup.

"Recovery" in this context means recovering the operation's state so cleanup can be handled consistently.

It does not mean reconstructing user data that has already been overwritten.

## Assumptions

This threat model assumes:

* the KnockKnock binary being executed is trusted;
* the operating system has not already been fully compromised;
* the user is authorized to operate on selected targets;
* filesystem APIs behave according to documented platform semantics;
* hardware may have behaviors not visible through logical filesystem APIs;
* the user reviews targets before confirming deletion.

## Updating This Document

Changes affecting any of the following should include a threat-model review:

* path validation;
* link/reparse handling;
* root execution;
* PIN behavior;
* vault encryption;
* browser cleanup;
* privilege elevation;
* cancellation;
* journal/recovery behavior;
* platform I/O;
* remote/network functionality.
