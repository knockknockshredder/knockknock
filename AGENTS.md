# KnockKnock — Agent Instructions

KnockKnock is an open-source local data deletion utility for Windows, macOS, and Linux.

**Stack:** Rust; interface with GPUI through `gpui-kit`  
**Rust:** edition 2021, minimum version 1.100 (engine crate: 1.86)

This repository contains destructive filesystem code. Treat changes that affect deletion, path validation, browser cleanup, persistence, authentication, recovery, or privilege boundaries as security-critical.

## Local operator instructions

If `AGENTS.local.md` exists at the repository root, read it **after this file**.

`AGENTS.local.md` contains private operator-specific workflow/tooling preferences and is not part of the public project contract. It may add workflow constraints, but it must not override the security, architecture, or correctness requirements in this file.

## Sources of truth

Do not duplicate or invent project behavior when an authoritative source exists.

Use:

- `README.md` — product overview, supported behavior, installation, usage
- `ARCHITECTURE.md` — component boundaries and destructive-operation architecture
- `THREAT_MODEL.md` — security goals, trust boundaries, adversaries, non-goals
- `LIMITATIONS.md` — storage/filesystem limitations and non-guarantees
- `SECURITY.md` — vulnerability reporting and security design principles
- `CONTRIBUTING.md` — development workflow and contribution requirements
- `crates/*/Cargo.toml` — Rust version, crate metadata, and dependencies
- `scripts/package-*` — application packages

If documentation and implementation disagree, do not silently choose one. Determine which is stale and update the appropriate source in the same change.

## Core engineering rules

- Make the smallest change that correctly solves the requested problem.
- Do not expand scope to unrelated refactoring or cleanup.
- Do not introduce new unused code, dead branches, or commented-out implementations.
- Remove code made unused by your own change.
- Do not hide or suppress relevant failures.
- Search for an existing implementation before writing a new one.
- Every number that affects behavior (limit, timeout, retry count) needs a source: a requirement, documentation, or a measurement.
- Comments explain why, not what. No placeholders and no `TODO` without an issue.
- Preserve existing behavior unless the task explicitly requires a behavior change.
- Prefer explicit typed state over stringly typed control flow.
- Do not weaken validation, error handling, confirmation, or fail-closed behavior for convenience.
- Read every file before editing it.
- Inspect related manifests/configuration when a change affects dependencies, packaging, permissions, or build behavior.

## Public repository rules

This repository is public.

Never commit:

- API keys, tokens, passwords, signing keys, private keys, or credentials
- `.env` files containing secrets
- personal file paths or personally identifiable information
- private infrastructure details
- private agent memory or conversation history
- local harness configuration
- private prompts containing sensitive information
- generated secrets or test credentials that resemble production credentials

Before a requested commit, inspect the diff for accidental secrets and unrelated files.

Repository-level `AGENTS.md` files are public engineering documentation. Local operator instructions belong in git-ignored `AGENTS.local.md`.

## Architecture boundaries

### Engine and core

`crates/knockknock-engine` deletes and has no interface dependency. `crates/knockknock/src/core` holds every rule of the app, has no GPUI in it, and is the only part that names the engine. Together they own security-sensitive and destructive behavior, including:

- target validation
- filesystem traversal and no-follow handling
- overwrite/delete execution
- drive/media detection
- browser-profile filesystem operations
- PIN verification and lockout behavior
- presets and their encrypted saved copy
- what a confirmed review covers
- cleanup journal and recovery
- privilege elevation
- platform-specific filesystem operations

Do not implement destructive filesystem logic or safety rules in `ui/`. When a PIN is on, the core checks it where a deletion starts and stops, not only in a dialog.

Use stable Rust and avoid `unsafe` unless platform integration genuinely requires it. Every `unsafe` block must document its safety assumptions.

### Interface

`crates/knockknock/src/ui` owns normal human-facing application copy and presentation.

It is responsible for:

- target review UI
- destructive confirmation
- settings presentation
- browser/profile selection
- user-facing error and warning copy
- progress presentation
- PIN dialogs
- tray, menu, and notifications

Long work runs off the interface thread, and long lists are virtualized. The log shows only steps the engine reported.

### Between core and interface

- the core returns structured data, enums, and stable codes, not complete interface prose
- preserve the structured context the interface needs
- do not show Rust `Display` output as the primary user-facing error message
- keep technical details separate from presentation copy

Legacy internal names do not need cosmetic renaming unless the task explicitly targets them.

## Destructive-operation invariants

`ARCHITECTURE.md` is the source of truth for the current deletion pipeline.

Before modifying destructive execution, read:

- `ARCHITECTURE.md`
- `THREAT_MODEL.md`
- `LIMITATIONS.md`
- `SECURITY.md`

The following invariants must hold:

- Destructive execution operates only on explicitly selected targets.
- Validation in the core and engine is authoritative; validation in the interface alone is insufficient.
- Path protection and identity checks run in the execution path itself, immediately before deletion, not only when a target is added.
- System locations are protected by default. Only the user's stored setting can lift that protection.
- Links/reparse points must not redirect destructive execution to unintended targets.
- A selected directory traversal must not escape its validated root.
- Network storage remains unsupported unless a future explicit product decision changes that policy.
- A failed destructive operation must never be reported as successful.
- Report data as overwritten only when that is confirmed for the filesystem and file in question. Otherwise report that it may be recoverable.
- A problem with one item does not stop the others. Every failure is listed with its path and reason.
- A later step never upgrades a deletion result.
- Elevate one fixed operation at a time, with validated arguments and no shell. Never run the whole application as root, and never install a resident privileged helper. The one exception is "Retry as administrator" on Windows: after the user confirms, the application restarts itself with one fixed argument and deletes nothing without a new review.
- Cancellation is not Undo.
- Already processed data must never be represented as restored or recoverable by KnockKnock.
- Crash recovery refers to recovery of operation state, not recovery of deleted user data.
- Elevated privileges do not imply that locked/protected files become deletable.
- Destructive tests must use disposable temporary data only.

Do not add:

- stealth or process hiding
- remote wipe
- network-triggered destructive execution
- unattended destructive triggers
- automatic forced termination of unrelated processes
- forensic-evasion features
- behavior intended to conceal unlawful evidence destruction

Any effect beyond the selected data, such as on processes, snapshots, or free space, must be shown to the user and confirmed before it runs.

## Storage and overwrite claims

Do not describe file-level deletion as whole-device sanitization.

Do not claim that:

- a file-level overwrite makes data universally unrecoverable
- TRIM/deallocation proves physical flash erasure
- repeated overwrite passes solve SSD wear leveling or block remapping
- read-back verification proves that no other copy exists
- use of NIST or DoD terminology constitutes certification or compliance
- encryption primitive names prove that the application has been independently audited

Do not introduce additional overwrite passes for SSDs as a security improvement without an explicit architecture/product decision.

NIST/DoD references, if present, must be historically and technically accurate and must not be used as misleading assurance labels.

## Browser cleanup invariants

Browser cleanup must remain scoped to user-selected local profiles/data.

- Do not follow filesystem links outside the selected profile/root.
- Never end a process unless it belongs to the selected browser and the current user. A matching name alone is not proof.
- Never touch browser data while that browser is running or its state is unknown.
- Do not silently expand the selected data categories.
- Do not imply that local cleanup removes cloud-synchronized or remote account data.
- Do not touch OS-managed credential/keychain stores unless explicitly supported and reviewed.
- Browser product names, profile names, and paths are data; explanatory prose belongs in the interface.

## PIN and persisted target data

- PIN rules and lockout behavior are security-sensitive.
- Do not weaken fail-closed behavior.
- Do not change persisted schemas or cryptographic formats without migration and tests.
- The encrypted target store contains target metadata, not target file contents.
- Application lockout must not be presented as protection against all offline attacks.
- Changing PIN/rekey behavior requires targeted tests for success, rollback, and durability failures.

## Interface text

- The interface should explain itself. Use one short line per element at most and show details on click.
- Do not repeat warnings or add explanatory paragraphs.
- Do not distinguish results by color alone.

## Native UI exceptions

Some human-facing strings are shown outside the window:

- system tray labels and tooltip
- notifications
- fatal startup dialog shown when no window can be opened
- package/application metadata

Keep this copy centralized where practical. Do not scatter normal application prose through the core.

## Development commands

```bash
cargo run -p knockknock
cargo test -p knockknock
cargo test -p knockknock-engine
cargo fmt --all --check
```

Try the app with made-up data, without touching real files:

```bash
cargo run -p knockknock --features driver -- --demo <empty folder>
```

The `driver` feature is for development and must never be in a release build.

Clippy must pass without warnings:

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

## Testing

After a coherent change:

1. run the narrowest relevant test(s)
2. investigate and fix failures
3. run the repository checks applicable to the changed area before completion

For destructive code:

- use temporary directories/files only
- verify intended targets are affected
- verify nearby non-target files remain unchanged
- include failure-path coverage when practical
- changes to overwriting or deletion must pass the raw-disk test, which scans a disposable disk image for leftover data
- never weaken or delete a test to make it pass
- consider links/reparse points, hard links, permission errors, cancellation, interruption, and partial failure when relevant

Do not test against real user data.

A compilation success is not sufficient evidence that destructive behavior is correct.

## Change discipline

Make reasonable reversible implementation decisions independently when they stay within the requested scope.

Stop and seek a product/architecture decision before materially changing:

- destructive semantics
- public APIs
- persisted data formats
- cryptographic behavior
- security boundaries
- privilege behavior
- dependency strategy
- platform support
- behavior not implied by the task

Do not invent requirements merely to make a task larger.

If implementation and requested behavior conflict with a documented security invariant, surface the conflict rather than silently bypassing the invariant.

## Git safety

Unless the task explicitly requests committing/pushing:

- do not commit
- do not push

When a commit is requested:

- never use `git add .`
- stage only files intentionally changed for the task
- never discard, overwrite, reset, or stage unrelated user changes
- inspect `git diff` and `git status`
- use Conventional Commits unless the user specifies another convention
- do not add generated-by/co-author metadata unless repository policy explicitly requires it

## Documentation

Documentation is part of the security model.

Changes to any of the following require checking whether documentation must also change:

- deletion behavior
- overwrite/write-check behavior
- storage handling
- target validation
- link/reparse handling
- browser cleanup
- PIN behavior
- encrypted target persistence
- crash recovery
- cancellation
- privilege elevation
- boundary between core and interface
- platform support

Do not duplicate detailed architecture in this file. Update the authoritative document instead.

## Dependencies

Do not assume a dependency or plugin is installed.

Verify `Cargo.toml` first.

Adding a new dependency requires a concrete benefit. Prefer existing platform/library capabilities when they are sufficient.

## Recommended tools

Optional. They help agents work faster and catch common mistakes.

| Tool | Use it for |
|---|---|
| [CodeGraph](https://github.com/colbymchenry/codegraph) | Finding callers and the impact of a change |
| [jscpd](https://github.com/kucherenko/jscpd) | Finding copied code: `npx jscpd crates` |
| [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) | Known vulnerabilities and licenses in Rust dependencies |
| [stop-slop](https://github.com/hardikpandya/stop-slop) | Editing the README, changelog, docs, and release notes |

Read the findings before acting on them. Some repetition in tests and platform code is intentional.

When editing text, never remove words that limit a claim, such as "may", "most", or "cannot confirm".

## Interface checks

- `crates/knockknock/src/main.rs` should remain a thin entry point.
- Use only `gpui-kit` for the interface.
- Nothing animates at rest, and reduced motion is respected.
- Every control has a keyboard path, a visible focus, and a name for screen readers.

## Completion standard

Before declaring a task complete:

- review the final diff
- ensure only intended files changed
- run applicable verification
- report any verification that could not be run
- report any known limitation introduced by the change
- do not claim a fix is complete when relevant tests are failing
