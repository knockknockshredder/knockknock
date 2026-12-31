# KnockKnock Limitations

KnockKnock performs deliberate **file-level local deletion**.

It does not provide a universal guarantee that every historical, physical, remote, synchronized, or system-managed copy of selected information is destroyed.

This document describes the most important technical limits.

## File-Level Deletion Is Not Media Sanitization

KnockKnock operates through operating-system and filesystem interfaces against selected files, folders, and supported local browser data.

It does not sanitize an entire disk.

A complete storage-device sanitization procedure operates at a different layer and may involve:

* device-native sanitize commands;
* cryptographic erase;
* whole-device overwrite where appropriate;
* destruction of encryption keys;
* physical destruction;
* organizational verification procedures.

Do not interpret a KnockKnock deletion method as certification that an entire device has been sanitized.

> KnockKnock's design is informed by modern media-sanitization guidance, including NIST SP 800-88 Rev. 2, but KnockKnock performs file-level local deletion and does not claim whole-device sanitization certification or compliance.

## HDDs

Traditional magnetic hard drives generally provide a more direct relationship between logical overwrites and physical sectors than modern flash storage.

KnockKnock can overwrite the selected logical file range before deleting its filesystem entry.

However, even on an HDD, this does not remove:

* copies in backups;
* snapshots;
* duplicate files;
* filesystem journals;
* remote copies;
* application-created copies;
* data stored outside the targeted allocation.

## SSDs and Flash Storage

SSDs use a flash translation layer controlled by the drive.

The controller may perform:

* wear leveling;
* garbage collection;
* block remapping;
* bad-block replacement;
* over-provisioning.

As a result, rewriting the logical blocks associated with a file does not prove that every physical flash cell that previously contained the data was overwritten.

### Multiple overwrite passes

Additional overwrite passes do not solve this problem.

The SSD controller may place later writes in different physical locations.

Multi-pass overwrite should therefore not be interpreted as increasing physical-erasure assurance on SSDs.

### Free-space cleanup (TRIM)

KnockKnock can optionally ask the operating system to trim free space on an affected volume after deletion. Free-space cleanup is off by default and never changes a deletion result.

* On Linux it runs `fstrim` for the affected mount point through `pkexec`, with one admin prompt per volume. A declined prompt, or a prompt that could not be shown, stops further prompts for that cleanup.
* On Windows it runs `Defrag.exe <drive> /L` through a UAC prompt, with one prompt per volume. Windows does not confirm whether the drive was trimmed, so a successful exit is reported as not checked.
* On macOS there is no supported on-demand trim command; the app offers only a hint to restart so the system can finish freeing space.

The cleanup covers all free space on the drive, including files deleted earlier and other free space, not only the selected targets. It does not remove snapshots, shadow copies, backups, or data in use.

TRIM is a request through the storage stack indicating that logical blocks are no longer needed. A successful trim command does not prove that:

* the flash was erased immediately;
* every historical copy disappeared;
* spare or remapped cells were cleared;
* a forensic laboratory cannot recover any remnant.

## Full-Disk Encryption

For modern SSDs, full-disk encryption enabled **before sensitive information is written** is generally stronger protection than relying on later file-level overwrite alone.

Examples include:

* BitLocker;
* FileVault;
* LUKS.

Full-disk encryption is not a solution to every problem.

It does not remove:

* cloud copies;
* backups;
* synchronized data;
* data already exported elsewhere.

It also provides much less protection when an attacker already controls an unlocked system and has access to active keys.

On macOS, when deleted data may be recoverable, the report says whether FileVault is on. This covers only the Mac's own drive, and it does not change the result: FileVault protects a lost or stolen Mac that is switched off, not data that someone with the password looks for.

## Filesystem Journals

Filesystems may record metadata or transactional information outside the contents of the selected file.

Examples include filesystems such as:

* NTFS;
* APFS;
* ext4.

KnockKnock cannot guarantee deletion of every journal entry through ordinary user-space file operations.

### File names

Deleting or renaming a file removes its directory entry, but the original file name can remain in filesystem metadata or journals. KnockKnock does not guarantee that every record of a file name is erased.

## Copy-on-Write Filesystems

Copy-on-write behavior can cause older data blocks to remain after a logical write creates new blocks.

Copy-on-write filesystems such as APFS, btrfs, and ZFS do not overwrite existing blocks in place. A removed file may remain recoverable from older blocks until they are reused or trimmed.

KnockKnock does not guarantee that file-level overwrite reaches every historical copy created by copy-on-write behavior.

## Extended Attributes and Resource Forks

KnockKnock overwrites the file's main content and, on Windows, the named (alternate) data streams of selected files and folders. Other attached metadata is not overwritten before deletion. This can include extended attributes on Unix and macOS, resource forks, file comments, and similar side data. Such metadata may contain portions of the data or other sensitive information.

## Snapshots and Previous Versions

Snapshots may preserve an earlier version of a file even after the live filesystem entry has been deleted.

Examples can include:

* APFS local Time Machine snapshots;
* btrfs and other filesystem snapshots;
* LVM snapshots;
* Windows Volume Shadow Copies;
* backup-system snapshots.

KnockKnock does not remove snapshots, shadow copies, or previous versions. Windows Volume Shadow Copies can keep old copies of deleted files and are not removed. Snapshots on other drives or made by backup tools are also outside its control.

## Backups

KnockKnock operates on selected local targets.

It does not automatically remove copies from:

* external backup drives;
* backup applications;
* NAS devices;
* cloud backups;
* system image backups;
* another computer.

## Cloud and Synchronization

Deleting a local file does not necessarily delete a synchronized or remote copy.

A synchronization client may also recreate local data after KnockKnock has deleted it.

This applies to file synchronization and browser synchronization.

Review the behavior of the relevant synchronization service separately.

## Browser Data

KnockKnock can target supported local browser profile data.

Browser storage is complex.

Data may also exist in:

* synchronized browser accounts;
* other devices;
* SQLite journals or WAL files;
* operating-system credential stores;
* application caches;
* browser-managed recovery/session data.

Before deleting browser data, KnockKnock closes the selected browser and confirms it has exited. Closing the selected browser also closes all of its profiles. If KnockKnock cannot close the browser or confirm it has exited, its data is not touched and browser cleanup is refused for that browser. The browser is checked again before every file; a browser started after a check is noticed at the next file.

KnockKnock ends only processes that belong to the selected browser's recognised installation and the current user, matching by executable path rather than name. Unrelated processes with similar names and other browsers are left alone.

Portable, Flatpak, Snap, Store, and AppImage installations are not recognised: their processes are not identified or ended, and a held profile lock blocks cleanup. Closing has been measured with Chrome, Edge, and Firefox; the same mechanism is used for other supported browsers but has not been measured.

KnockKnock's browser cleanup affects selected local data only. It does not represent deletion from an online account or another device.

Browser cleanup is confined to the selected profile: collection skips filesystem-link/reparse entries that it directly inspects, and a profile path that is itself a filesystem link is rejected. Inspection failures are surfaced rather than silently skipped. Collected candidates pass through the secure handle-relative root executor, which enforces component-level no-follow confinement before mutation. On Linux, profile paths are resolved from the home directory or from `XDG_CONFIG_HOME`; a profile path must lie inside the named browser's own data folders.

Firefox discovery currently supports conventional default profile roots only. Parsing `profiles.ini` for custom profiles and supporting Microsoft Store/MSIX Firefox profile locations are explicitly deferred; those locations are not currently discovered or cleaned by KnockKnock.

## Recycle Bin and Trash

* Only the current user's bins on local drives and volumes are listed. Network locations and other users' bins are left out.
* A bin that cannot be read is skipped and named. macOS may refuse access to the Trash without Full Disk Access.
* An item restored, removed or replaced after the confirmation is reported as failed. An item whose name is not valid Unicode cannot be deleted and is reported as failed.
* Results name an item as it is stored in the bin, which on Windows is not its original name.
* A bin's size may be too low when a folder in it cannot be read.
* If KnockKnock is killed right after the last item went, `.DS_Store` or `directorysizes` can stay in a bin that is shown as empty.
* On macOS, `.DS_Store` in a Trash folder can hold original names, including those of deleted items. It is deleted only once nothing else is left in that folder.
* A record left without its content counts as an item.
* Other places can still hold the names or copies of items that were in the bin, such as thumbnail caches, search indexes and recent lists.

## Clipboard

* Only the current clipboard content is emptied. Clipboard history (such as on Windows), copies synced to other devices, and copies held by other programs are not cleared.

## Hard Links

Multiple directory entries may refer to the same underlying file data.

KnockKnock blocks hard-linked targets: a file with more than one directory entry (link count greater than one) is refused at preflight, and the already-open handle is rechecked before any destructive write. There is no override.

Deleting one directory entry does not remove every other entry referring to the same underlying object, so shredding one name of a multi-link file would silently leave the data reachable through the sibling.

A residual race remains: another process could create an additional hard link after the final check but before deletion. No user-space application can fully close that window without filesystem cooperation.

## Read-Only Files

KnockKnock clears the read-only mode or attribute of a file or folder where it can, then processes it. On Unix it changes only entries owned by the current user; on Windows, access rights decide, not ownership. A read-only file whose state cannot be cleared fails and stays in place. If a folder's read-only state cannot be cleared because of permissions, the folder is still processed and each item inside decides on its own. If an item stays, its read-only state is put back.

## Symlinks, Junctions, Reparse Points, and Shortcuts

KnockKnock contains safeguards intended to stop filesystem links from redirecting destructive execution to an unintended target.

Supported link/reparse scenarios are rejected or handled according to the platform execution model.

Named streams attached to a link itself are not overwritten.

On Windows, a file that carries a reparse point but is no link, as deduplication and cloud providers leave it, is deleted without being opened for writing and reported as may be recoverable.

If the first attempt to delete a file compressed with `compact /exe` failed, older copies of it may remain although a later attempt reports it overwritten.

No link-handling implementation should be treated as a reason to skip target review.

## Refused Locations

Some locations that may hold your own data are refused: `/srv` when a service account's home is there, a btrfs subvolume (treated as a mount root), `/var/tmp` and the macOS temporary folder (`$TMPDIR`).

Other accounts' home folders that sit one level deeper (`/home/<domain>/<user>` beside your own) or behind a link in `/home` are protected only when the account database lists them.

## Drives and Filesystem Roots

When a whole drive or filesystem root is selected, items the system keeps closed, such as `System Volume Information`, are listed as failures. A `subst` letter selected as a whole has the contents of the folder behind it deleted.

## Network Filesystems

KnockKnock refuses detected network filesystems in destructive execution paths. It also refuses a volume mounted inside a selected folder, whatever the protection setting. On Windows, only drives reported as fixed, removable or RAM disks are accepted as execution roots. On systems without `openat2`, a same-device bind mount created after detection is not seen. On Linux, shared folders of virtual machines (virtiofs, vboxsf) count as network filesystems, so a system whose own root is virtiofs is refused.

Network storage can have:

* remote caching;
* snapshots;
* server-side copies;
* different locking semantics;
* different deletion guarantees.

Unknown or unusual storage drivers may not always classify cleanly as ordinary local HDD or SSD media.

## Virtual, Encrypted, and Layered Storage

Virtual disks and disk images (such as VHD/VHDX files or VM disk files), storage pools, RAID systems, encrypted containers, filesystem overlays, and other layered storage systems may hide the behavior of the underlying physical media. A file inside a virtual disk is not a direct overwrite of the host drive.

Virtual disks (VHD/VHDX, virtio, Xen and other virtual machine disks) can report that data was overwritten in place while the host that stores them may keep older copies. KnockKnock cannot see through them.

On Windows, only drives on a locally attached bus count as overwritten in place; iSCSI, Fibre Channel, Storage Spaces and unknown buses do not. Hardware RAID behind a Windows RAID bus cannot be seen, so that bus is accepted. A network-backed disk that a driver reports as SCSI, SAS or RAID is not recognized.

On Linux, iSCSI, Fibre Channel, FCoE and USB/IP disks and network block devices that the kernel lists as virtual devices do not count as overwritten in place. InfiniBand SRP disks are not recognized and can be reported as overwritten.

On Linux, NVMe drives that use native multipath appear as virtual devices. They count as overwritten in place only if the kernel lists every path to the drive as PCIe. Network storage that a cloud provider presents as a PCIe drive cannot be told apart.

Media-type detection describes what KnockKnock can determine from the operating system; it is not a hardware attestation.

## Write Check

KnockKnock's write check reads back data from the final logical file range after the last overwrite pass. It runs once, at the end of the overwrite.

### Off

No read-back after the overwrite.

### Spot

Checks the final overwrite at deterministic distributed locations; files up to 64 KiB are checked in full.

### Full

Reads back the complete final logical file range.

A successful write check means that KnockKnock could read back the expected data through the same logical storage interface after the overwrite. It checks the write result, not physical-media erasure. It reads from the drive, not from the system's memory. When the system does not allow that, the file is reported as may be recoverable, never as overwritten. The drive's own cache cannot be ruled out: no system says that data has left it.

It does **not** prove that:

* no remapped physical block exists;
* no snapshot exists;
* no backup exists;
* no synchronized copy exists;
* filesystem metadata contains no information;
* another device contains no copy.

## Cancellation

Cancellation is not Undo.

Cancellation is stop-after-current-file: the file currently being processed completes its destructive lifecycle — including its cleanup — and no further file or target is started. On large files, the stop takes effect only after the current file completes, so cancellation latency can be significant. Stop also skips optional free-space cleanup for the run.

Once a target has begun destructive processing:

* some data may already have been overwritten;
* the file in progress finishes its destructive lifecycle (rename and deletion included);
* files not yet started are not touched.

KnockKnock cannot restore already processed data.

## Crash and Power Loss

KnockKnock uses journal-based tracking for interrupted cleanup operations.

This is intended to make unresolved operations visible and recoverable at the **workflow** level.

* The files of a folder, up to its next subfolder, are overwritten before any of them is renamed. After an interruption, overwritten files can remain under their original names, without a record; delete them again.
* Recovery removes only the renamed files that the journal records. It cannot tell whether their content was overwritten, so it never reports them as overwritten.
* On Linux and macOS a different drive can reuse the device number and folder identifier of an unplugged one, such as at a drive root. The record is then dropped as already done, and the renamed file stays on the unplugged drive.
* Two running copies of the app are not coordinated: one can recover a file the other is deleting.
* If the journal cannot be used, files are deleted under their original names.
* Until startup recovery has finished, for example while a recorded drive does not respond, deletions wait.
* A change made to an overwritten file before its removal is noticed by size and write time only: a write that keeps both (coarse file times, a reset time, some memory-mapped writes, a program that still holds the file open) goes unnoticed.

Unexpected conditions can still occur, including:

* power loss;
* filesystem corruption;
* hardware failure;
* process termination;
* storage removal.

No application can guarantee successful completion after every possible hardware failure.

## PIN Protection

PIN protection is an application access and authorization mechanism.

A numeric PIN has limited entropy.

The application's persistent wait after wrong PINs slows repeated interactive attempts through KnockKnock, but setting the computer's clock forward ends a wait early, and an attacker who obtains local application data may have a different offline attack model.

For stronger device-level protection, use:

* a strong operating-system login;
* full-disk encryption;
* secure physical access controls.

## Encrypted Target List

KnockKnock encrypts the saved copy of the presets, called the saved list here, when a PIN is on. Without a PIN nothing is saved, and the presets are gone when the app closes.

This protects target metadata managed by KnockKnock.

It does **not** encrypt the target files themselves.

If a PIN change is interrupted, only one PIN works afterwards: the previous one if the saved list is still the one saved under it, otherwise the new one, including when the list is damaged or missing. While the saved list cannot be read, no PIN is accepted. Do not go back to version 0.6.0 while a change is unfinished: it only knows the new PIN, which may not open the list; unlock once in this version first. A list left unreadable by an interrupted PIN change in version 0.6.0 or earlier cannot be repaired.

The list is saved when a preset changes, and removing the last preset removes the saved-list file. Your PIN and settings stay when the saved list is removed. Failed and not-started targets stay in the saved list.

When the list changes, KnockKnock tries to overwrite its previous saved copy. This is best effort:

* SSDs, copy-on-write filesystems (such as APFS and Btrfs), snapshots, and backups may keep earlier copies;
* a power cut during a save on FAT32 or exFAT can lose the saved list;
* a power cut while the stored PIN is replaced on FAT32 or exFAT can damage it, so that no PIN is accepted and only a reset helps;
* if KnockKnock is interrupted between replacing a non-empty list and overwriting the old copy, the old copy stays in free space;
* a second copy of the app is refused while the first one runs, but version 0.7.1 and older do not take part in this: one of them running on the same folder can disturb saves and startup cleanup.

Turning the PIN off removes the saved list in the same best-effort way.

The recovery journal holds paths in plain text while deletions are unfinished. Its replaced content is overwritten in the same best-effort way.

## Picked Files and Recent Lists

On Windows, KnockKnock asks the file picker not to add picked items to the recent-files list.

Other records are outside its control or not changed by it:

* on Linux, the GTK file chooser may keep its own recent-files list;
* on macOS, the file panel may remember the last folder used in the app's preferences;
* drag and drop, the file manager, and the operating system keep their own records.

## Folder Depth

Folders are followed 50 levels deep. A folder below that is not opened: it stays, with everything in it and the folders above it, and is reported as not deleted.

## Protect System Files

The Protect system files setting covers the running system and other accounts on it. It does not cover another operating system installed on another drive. KnockKnock's own program and data folder are always refused. See [ARCHITECTURE.md](ARCHITECTURE.md#protect-system-files) for the protected and unprotected places on each system.

## Application Data

KnockKnock stores its own persistent state under:

```text
KnockKnock-data/
```

next to the application according to the current portable-storage design.

This directory contains application-managed state such as:

* PIN-related state;
* persisted target data;
* journal state;
* settings.

Version 0.7.1 and older also kept the data of their web interface there, in `webview`. Newer versions remove that folder at the start with ordinary deletion, not overwriting. On macOS the web interface kept its data in the user's `Library` folder; that copy is not removed.

Deleting KnockKnock-managed application data should not be described as "removing all traces."

The operating system or other software may independently retain:

* filesystem metadata;
* execution history;
* crash information;
* indexing records;
* security logs;
* recently-used information;
* backup copies.

## Recent Files Lists

File pickers and desktop environments may record selected file names in recent-file lists. On Linux, desktop portals can record chosen paths in `recently-used.xbel`; on Windows and macOS, recent items or jump lists may also hold entries. KnockKnock does not edit or clear these lists.

## Logs

KnockKnock supports path masking in its own operation log.

This controls KnockKnock's presentation of paths.

It cannot retroactively remove information that may have been recorded independently by:

* the operating system;
* filesystem;
* endpoint-security software;
* crash reporting;
* third-party tools.

## Administrator Elevation

Administrator privileges may resolve permission-related access failures.

Elevation does not:

* release a file held open by another process;
* bypass every operating-system protection;
* make an unsupported filesystem safe;
* guarantee successful deletion.

On Windows, "Retry as administrator" starts the application's own `.exe` again. While KnockKnock runs, other programs cannot replace that file. A program that replaced it before KnockKnock was started is not noticed: the file is not signed, so the Windows prompt cannot name its publisher.

The review's count of items that need administrator rights is an estimate from their permissions at that moment. It can be too low: entries whose permissions this user may not read (for example, much of another user's profile) are not counted. Files in use, protection by other software, and macOS privacy controls are not looked at. Administrator rights may still not be enough for a counted file.

With the checkbox in the review, one administrator prompt lets a helper delete the reviewed files and folders that need these rights. It does not cover links, protected system locations, browser data, or the Recycle Bin / Trash, and it takes at most 100,000 entries in one run. The rest goes through the normal deletion and is listed if it fails.

* An entry that changed since the review is refused by the helper. The normal deletion may still delete what took its place inside a chosen folder, if this user may.
* Without the helper's answer for a file, the file is reported as not deleted, even if it is gone.
* A helper that stays silent is not ended by the application, which lacks the rights to; closing the channel only ends the application's waiting.
* If both the application and then the helper end abnormally during one file, that file can be left under a generated name without a record.
* Linux: without `pkexec`, without a graphical prompt agent, or with `vm.memfd_noexec=2`, it cannot be started. A security module can also refuse it.
* macOS: it relies on a function Apple has deprecated and may remove. The copy in `/private/var/run` can stay behind until the next restart of the computer if the application is ended in the middle of the start.

## Compliance

KnockKnock may be one component in an authorized data-retention or disposal process.

Using KnockKnock does not by itself establish compliance with:

* GDPR;
* HIPAA;
* PCI DSS;
* legal-hold requirements;
* records-retention rules;
* another regulatory framework.

Compliance depends on the full organizational and technical process.

## Security Audit Status

KnockKnock should not be represented as independently security-audited unless and until such an audit has actually occurred and its scope is documented.

Use of established cryptographic primitives is not equivalent to an independent security audit.

## No Universal Irrecoverability Claim

The most important limitation is simple:

> KnockKnock can perform deliberate local overwrite and deletion of selected filesystem targets. It cannot prove that every possible copy or physical remnant of the information has ceased to exist.

For security assumptions, see [THREAT_MODEL.md](THREAT_MODEL.md).
