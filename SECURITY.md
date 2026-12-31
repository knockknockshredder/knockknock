# Security Policy

KnockKnock performs destructive local filesystem operations. Security issues that could cause unintended deletion, unauthorized access to persisted target data, or execution against the wrong target are treated as high priority.

For the project's security assumptions and technical limits, also see:

* [THREAT_MODEL.md](THREAT_MODEL.md)
* [LIMITATIONS.md](LIMITATIONS.md)
* [ARCHITECTURE.md](ARCHITECTURE.md)

## Reporting a Vulnerability

**Do not open a public GitHub issue for a suspected security vulnerability.**

Report security issues by email:

**[security@knockknockapp.org](mailto:security@knockknockapp.org)**

Please include, where possible:

* a clear description of the vulnerability;
* affected KnockKnock version;
* operating system and filesystem;
* steps to reproduce using disposable test data;
* expected behavior;
* actual behavior;
* potential impact;
* relevant logs or screenshots with sensitive paths removed;
* a suggested fix, if you have one.

Please avoid testing vulnerabilities against data you cannot afford to lose.

We will review reports as soon as practical. This project does not currently provide a guaranteed response-time or remediation SLA.

## Supported Versions

| Version        | Security support       |
| -------------- | ---------------------- |
| Latest release | Supported              |
| Older releases | Not actively supported |

Users should reproduce security reports against the latest release or current `main` where practical.

## In Scope

Examples of security issues that are in scope include:

### Unintended target deletion

* path traversal;
* incorrect path canonicalization;
* symlink, junction, reparse-point, or shortcut handling that redirects deletion;
* TOCTOU issues that allow a validated target to be replaced with another target;
* directory traversal escaping a selected root;
* deletion of a target other than the one explicitly selected.

### Authorization and persisted target state

* bypassing required PIN gates;
* unauthorized loading or modification of the persisted target list;
* cryptographic integrity failures in persisted target data;
* incorrect PIN-change or rekey behavior that exposes or corrupts persisted targets;
* bypassing configured lockout behavior.

### Privilege boundaries

* unintended privilege escalation;
* elevated execution affecting targets beyond the user's selected scope;
* the administrator helper accepting a request it was not started for, or deleting anything that was not reviewed;
* elevated free-space cleanup affecting volumes outside the selected run;
* unsafe handling of privileged filesystem operations.

### Information disclosure

* leakage of sensitive target paths where masking is expected;
* sensitive data included unexpectedly in logs, errors, or crash artifacts controlled by KnockKnock;
* exposure of persisted target metadata or cryptographic material.

### Browser cleanup safety

* incorrect browser/profile detection causing the wrong profile to be targeted;
* cleanup escaping the selected browser profile;
* cleanup proceeding while the selected browser is running or its state cannot be confirmed;
* ending processes outside the selected browser and current user;

### Release and dependency security

* compromised release artifacts;
* dependency or build-chain issues that introduce unauthorized behavior;
* code execution caused by malicious or incorrectly trusted input.

## Generally Out of Scope

The following are generally not security vulnerabilities by themselves when KnockKnock behaves as documented:

* SSD wear leveling and controller remapping;
* inability to overwrite inaccessible physical flash cells;
* filesystem journal, metadata, or file-name retention;
* snapshots, Windows Volume Shadow Copies, or previous versions created or kept outside KnockKnock's control;
* extended attributes, resource forks, and similar metadata outside the main file content;
* data inside a virtual disk, disk image, or layered storage system;
* recently-used records kept by the operating system or desktop environment;
* backups or synchronized copies outside the selected local target;
* recovery from another device or cloud service;
* ordinary social engineering;
* limitations of a weak user-selected PIN against offline brute-force attempts;
* physical-device attacks that require an already-compromised operating system or storage controller;
* claims about whether deletion is lawful in a particular jurisdiction.

If KnockKnock behaves differently from its documented limitations, however, please report that inconsistency.

## Security Design Principles

### Explicit target selection

Destructive operations are limited to targets selected through KnockKnock's user-facing workflows. Only the targets and browser profiles shown when the confirmation opens are processed; items added later stay in their preset.

### Review before execution

Before destructive execution, a read-only review lists read-only files, protected and blocked items, browsers that will close, and available cleanup options. The code that runs the deletion repeats security-sensitive checks in the execution path rather than relying on the review alone.

### Fail closed

Authentication, persistence, target-validation, and destructive-operation failures should not silently fall back to less restrictive behavior.

### Fail visibly

Destructive failures should be surfaced to the user. Errors must not be silently treated as successful deletion.

### Path integrity

KnockKnock uses validation and platform-specific filesystem handling intended to prevent links, path substitution, or traversal from redirecting destructive operations. Network locations and network filesystems are refused, and a volume mounted inside a selected folder is refused.

### Protected locations

The Protect system files setting is on by default. It covers the running system and other accounts on it, and not another operating system installed on another drive. KnockKnock's own program and data folder are always refused. The protected and deliberately unprotected places for each system are listed in [ARCHITECTURE.md](ARCHITECTURE.md#protect-system-files).

### Least privilege

KnockKnock normally runs with the current user's privileges.

Administrator rights are used in three cases, each after the system's own prompt:

* **Reviewed items.** With a checkbox in the review, off by default, a one-time helper deletes the files and folders that need these rights. It takes only a request bound to that start by its hash, refuses entries that changed since the review, always protects system locations, and ends with the run. It is not installed.
* **Retry on Windows.** After a run failed because of insufficient permissions, KnockKnock can restart itself as administrator with one fixed argument.
* **Free-space cleanup**, described below.

Optional free-space cleanup asks the operating system to run the platform's trim tool through its own elevation prompt, one volume at a time; it does not install a resident privileged helper and never changes a deletion result. Stop skips a requested cleanup. Elevated privileges do not guarantee access to files held open or protected by other operating-system mechanisms.

### Local destructive pipeline

File and browser deletion operations do not require a remote service and are intended to operate on local targets.

KnockKnock must not transmit selected file contents or target paths to an external service as part of the deletion pipeline.

### No stealth or evasion

KnockKnock is not designed to hide itself, its process, or its destructive activity from the operating system.

### Authenticated persisted target state

Persisted target information is protected using authenticated encryption. Cryptographic integrity failures must be treated as errors. When the list changes, KnockKnock overwrites the previous saved copy; earlier copies may remain (see [LIMITATIONS.md](LIMITATIONS.md#encrypted-target-list)). An empty list removes the saved-list file. Removing the saved list does not remove the PIN or settings. Failed and not-started targets stay in the saved list.

### Crash-aware cleanup

Interrupted destructive operations are tracked so that unresolved cleanup work can be surfaced and handled deliberately.

Crash recovery in this context means recovery of the deletion workflow, not recovery of deleted user data.

## What KnockKnock Will Not Add

The project will not intentionally add:

* stealth mode;
* process-name hiding;
* process injection for concealment;
* features designed to evade forensic analysis;
* remote wipe capabilities;
* network-controlled destructive execution;
* unattended destructive triggers intended to activate without user review;
* backdoors;
* hidden telemetry;
* transmission of selected file contents to external servers;
* functionality specifically intended to conceal unlawful destruction of evidence.

## Responsible Disclosure

Please give maintainers a reasonable opportunity to investigate and prepare a fix before publicly disclosing a vulnerability.

When appropriate, a security fix may include:

* a patched release;
* updated documentation;
* regression tests;
* a security advisory;
* credit to the reporter, if requested.

Do not send sensitive or real-world private files as proof of concept. Reproduce issues using disposable data whenever possible.

## Security Is Not a Deletion Guarantee

Security controls inside KnockKnock do not make file-level deletion equivalent to complete storage-device sanitization.

Read [LIMITATIONS.md](LIMITATIONS.md) before relying on KnockKnock for sensitive data disposal.
