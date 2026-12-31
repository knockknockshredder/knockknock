//! The one protection check: whether a path may be deleted.
//!
//! Deletion applies it to the handles its walk really uses. A protected folder
//! is recognised three ways, because another name defeats any one of them:
//! by the identity recorded for it, by the path the system reports for an open
//! handle and, on Linux, by where that path lies inside its filesystem.

use crate::shredder::errors::ShredError;
use crate::shredder::root_execution::{DirHandle, SecureTreeIo};
use crate::shredder::types::FailureReason;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

/// The system locations that stay protected even if the system reports none.
#[cfg(windows)]
const SYSTEM_PATHS: &[&str] = &[
    r"C:\Windows",
    r"C:\Program Files",
    r"C:\Program Files (x86)",
    r"C:\ProgramData",
];
#[cfg(unix)]
const SYSTEM_PATHS: &[&str] = &[
    // macOS
    "/System",
    "/Applications",
    "/Library",
    // Linux
    "/usr",
    "/etc",
    "/bin",
    "/sbin",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/lib",
    "/lib64",
    "/opt",
    "/var",
];

/// The running Linux system: root's account, runtime state, packages and
/// swap files.
#[cfg(any(target_os = "linux", test))]
const LINUX_SYSTEM_PATHS: &[&str] = &[
    "/root",
    "/run",
    "/nix",
    "/gnu",
    "/snap",
    "/ostree",
    "/sysroot",
    "/efi",
    "/lib32",
    "/libx32",
    "/swapfile",
    "/swap.img",
];

/// The running macOS system: configuration, core dumps and mounted volumes.
#[cfg(any(target_os = "macos", test))]
const MACOS_SYSTEM_PATHS: &[&str] = &["/private/etc", "/private/var", "/cores", "/Volumes", "/nix"];

/// What must not be deleted on this computer.
#[derive(Debug, Default)]
pub struct ProtectedLocations {
    pub system: Vec<PathBuf>,
    pub mount_roots: Vec<PathBuf>,
    /// The home under its account name and, if different, what it resolves to.
    pub home: Vec<PathBuf>,
    /// The running program and its data folder.
    pub app: Vec<PathBuf>,
    /// Folders for every account inside a protected users folder.
    pub shared: Vec<PathBuf>,
    /// Folders that stay, with every folder above them, while their contents
    /// are open to whatever the other rules allow. Unlike `home` they exempt
    /// nothing, so they can come from someone else.
    pub(crate) kept: Vec<PathBuf>,
    pub(crate) identities: HashMap<Identity, Marks>,
    /// The mount table; empty where paths are not views into a filesystem.
    pub(crate) mounts: Vec<Mount>,
    /// The same locations as positions inside their filesystems.
    pub(crate) in_filesystem: Option<Box<ProtectedLocations>>,
}

/// The locations and the stored protection setting one run uses.
#[derive(Debug)]
pub struct Protection {
    pub locations: ProtectedLocations,
    /// Off allows system locations, mount roots and the home. The program and
    /// its data folder are refused either way.
    pub protect_system_files: bool,
}

/// A mounted filesystem, as the Linux mount table lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mount {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    id: u64,
    /// `major:minor` of the filesystem.
    device: String,
    /// The directory of the filesystem that is visible at `point`.
    root: PathBuf,
    pub(crate) point: PathBuf,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) filesystem: String,
}

/// Every mount point with whether it is a network filesystem and, on Linux,
/// the mount table they come from.
pub(crate) type Mounts = (Vec<(PathBuf, bool)>, Vec<Mount>);

/// A device or volume with a file number on it.
pub(crate) type Identity = (u64, u128);

/// What a recorded identity is.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Marks {
    app: bool,
    mount_root: bool,
    /// A volume mounted under the removable-media folder: its content is
    /// the user's, not part of the system above it.
    media: bool,
    home: bool,
    shared: bool,
    above_home: bool,
    system: bool,
    above_system: bool,
}

/// Whether a walk is inside a system directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Place {
    in_system: bool,
}

impl Place {
    /// The place inside a directory with these marks.
    fn inside(self, marks: Marks) -> Self {
        // The home may itself lie under a system prefix. A home that is, or
        // contains, a system directory exempts nothing. A removable volume
        // mounted under a system folder is a place of its own.
        let leaves_system =
            (marks.home || marks.shared || marks.media) && !marks.system && !marks.above_system;
        Self {
            in_system: !leaves_system && (self.in_system || marks.system),
        }
    }
}

/// Removable volumes are mounted below these folders; their content stays the
/// user's and only the mount point itself is protected.
fn is_media_mount(point: &Path) -> bool {
    ["/run/media", "/Volumes"].iter().any(|folder| {
        let folder = Path::new(folder);
        within(point, folder, IGNORES_CASE) && key(point, IGNORES_CASE) != key(folder, IGNORES_CASE)
    })
}

/// The rules that refuse a path, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rule {
    App,
    MountRoot,
    Home,
    System,
}

impl Rule {
    fn reason(self) -> FailureReason {
        match self {
            Rule::App => FailureReason::AppFolder,
            Rule::MountRoot => FailureReason::ProtectedMountRoot,
            Rule::Home => FailureReason::ProtectedHome,
            Rule::System => FailureReason::ProtectedSystem,
        }
    }
}

fn enforce(rule: Option<Rule>, protect_system_files: bool) -> Result<(), FailureReason> {
    match rule {
        Some(rule) if protect_system_files || rule == Rule::App => Err(rule.reason()),
        _ => Ok(()),
    }
}

/// Windows and macOS filesystems usually ignore case.
const IGNORES_CASE: bool = cfg!(any(windows, target_os = "macos"));

fn key(path: &Path, fold: bool) -> Vec<OsString> {
    path.components()
        .map(|component| {
            let part = component.as_os_str();
            if fold {
                part.to_string_lossy().to_lowercase().into()
            } else {
                part.to_os_string()
            }
        })
        .collect()
}

/// Whether `inner` is `outer` or lies inside it.
fn within(inner: &Path, outer: &Path, fold: bool) -> bool {
    key(inner, fold).starts_with(&key(outer, fold))
}

impl ProtectedLocations {
    fn rule(&self, path: &Path, fold: bool) -> Option<Rule> {
        if self.app.iter().any(|app| within(path, app, fold)) {
            return Some(Rule::App);
        }
        if path.parent().is_none()
            || self
                .mount_roots
                .iter()
                .any(|root| key(root, fold) == key(path, fold))
        {
            return Some(Rule::MountRoot);
        }
        if self
            .home
            .iter()
            .chain(&self.kept)
            .any(|home| within(home, path, fold))
        {
            return Some(Rule::Home);
        }
        // As in `Place::inside`, for text.
        if self.home.iter().chain(&self.shared).any(|open| {
            within(path, open, fold) && !self.system.iter().any(|system| within(system, open, fold))
        }) {
            return None;
        }
        self.system
            .iter()
            .any(|system| {
                (within(path, system, fold) && !self.inside_media_mount(path, fold))
                    || within(system, path, fold)
            })
            .then_some(Rule::System)
    }

    /// Whether `path` lies inside a removable volume mounted below one of the
    /// media folders: the protected folder above it does not apply there.
    fn inside_media_mount(&self, path: &Path, fold: bool) -> bool {
        self.mount_roots
            .iter()
            .any(|root| is_media_mount(root) && within(path, root, fold))
    }

    /// Where `path` lies inside its filesystem. Bind mounts and second mounts
    /// give one position several paths.
    fn position(&self, path: &Path) -> Option<PathBuf> {
        // The last of several mounts on one point is the visible one.
        let mount = self
            .mounts
            .iter()
            .filter(|mount| path.starts_with(&mount.point))
            .max_by_key(|mount| mount.point.components().count())?;
        let mut position = Path::new("/").join(&mount.device);
        position.extend(
            mount
                .root
                .components()
                .filter(|component| matches!(component, Component::Normal(_))),
        );
        position.extend(path.strip_prefix(&mount.point).ok()?.components());
        Some(position)
    }

    /// The strongest rule that refuses this text, as a path and as a position.
    fn text_rule(&self, path: &Path, fold: bool) -> Result<Option<Rule>, FailureReason> {
        let by_path = self.rule(path, fold);
        let Some(in_filesystem) = &self.in_filesystem else {
            return Ok(by_path);
        };
        // Without a position an alias cannot be ruled out.
        let position = self.position(path).ok_or(FailureReason::Io)?;
        let by_position = in_filesystem.rule(&position, fold);
        Ok(by_path.into_iter().chain(by_position).min())
    }

    /// Record the identity of every location, so that another name for one of
    /// them is still recognised.
    pub(crate) fn record(
        mut self,
        mounts: Vec<Mount>,
        network_mounts: &[PathBuf],
        identity_of: &dyn Fn(&Path) -> io::Result<Identity>,
    ) -> io::Result<Self> {
        let mut identities: HashMap<Identity, Marks> = HashMap::new();
        let mut mark = |path: &Path, set: fn(&mut Marks)| match identity_of(path) {
            Ok(identity) => {
                set(identities.entry(identity).or_default());
                Ok(())
            }
            // What does not exist cannot be reached by another name, and
            // neither can what lies on a volume that cannot be read or, on
            // Unix, below a folder this user may not search. Windows has
            // already tried the parent's listing.
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || is_unreadable_volume(&error)
                    || (cfg!(unix) && is_unopenable(&error)) =>
            {
                Ok(())
            }
            Err(error) => Err(io::Error::new(
                error.kind(),
                format!("{}: {error}", path.display()),
            )),
        };
        for path in &self.system {
            let marked = mark(path, |marks| marks.system = true);
            if !is_drive_place(path) {
                marked?;
            }
            for above in path.ancestors().skip(1) {
                let marked = mark(above, |marks| marks.above_system = true);
                if !is_drive_place(above) {
                    marked?;
                }
            }
        }
        for home in &self.home {
            mark(home, |marks| marks.home = true)?;
            for above in home.ancestors().skip(1) {
                mark(above, |marks| marks.above_home = true)?;
            }
        }
        for path in &self.app {
            mark(path, |marks| marks.app = true)?;
        }
        for path in &self.kept {
            for kept in path.ancestors() {
                mark(kept, |marks| marks.above_home = true)?;
            }
        }
        for path in &self.shared {
            // Without its identity the folder only stays protected.
            let _ = mark(path, |marks| marks.shared = true);
        }
        for path in &self.mount_roots {
            // A volume that cannot be opened now (locked, not ready, another
            // user's) cannot be walked into either; its path stays protected.
            // A network filesystem is not asked, since it may never answer.
            if !network_mounts.contains(path) {
                let _ = mark(path, |marks| marks.mount_root = true);
                if is_media_mount(path) {
                    let _ = mark(path, |marks| marks.media = true);
                }
            }
        }
        self.identities = identities;

        self.mounts = mounts;
        if !self.mounts.is_empty() {
            self.in_filesystem = Some(Box::new(self.positions()));
        }
        Ok(self)
    }

    fn positions(&self) -> ProtectedLocations {
        let home: Vec<PathBuf> = self
            .home
            .iter()
            .filter_map(|home| self.position(home))
            .collect();
        // A filesystem mounted inside a protected folder is part of it, unless
        // the home is on it or above it or it is a removable volume.
        let mounted_inside = |folders: &[PathBuf]| -> Vec<PathBuf> {
            self.mounts
                .iter()
                .map(|mount| &mount.point)
                .filter(|point| !is_media_mount(point))
                .filter(|point| {
                    folders
                        .iter()
                        .any(|folder| point.starts_with(folder) && *point != folder)
                })
                .filter(|point| {
                    let related = |home: &Path, other: &Path| {
                        other.starts_with(home) || home.starts_with(other)
                    };
                    let by_path = self.home.iter().any(|h| related(h, point));
                    let by_position = self
                        .position(point)
                        .is_some_and(|position| home.iter().any(|h| related(h, &position)));
                    !by_path && !by_position
                })
                .cloned()
                .collect()
        };
        let positions = |folders: &[PathBuf]| -> Vec<PathBuf> {
            folders
                .iter()
                .chain(&mounted_inside(folders))
                .filter_map(|folder| self.position(folder))
                .collect()
        };
        ProtectedLocations {
            system: positions(&self.system),
            app: positions(&self.app),
            kept: positions(&self.kept),
            home,
            shared: self
                .shared
                .iter()
                .filter_map(|shared| self.position(shared))
                .collect(),
            ..ProtectedLocations::default()
        }
    }

    /// The text of the requested path, before anything is opened.
    pub(crate) fn check_requested(
        &self,
        path: &Path,
        protect_system_files: bool,
    ) -> Result<(), FailureReason> {
        enforce(self.text_rule(path, IGNORES_CASE)?, protect_system_files)
    }

    /// The directories passed on the way to an item, from the volume root to
    /// the one that holds it.
    pub(crate) fn enter(&self, ancestors: &[Identity]) -> Result<Place, FailureReason> {
        ancestors.iter().try_fold(Place::default(), |place, id| {
            let marks = self.marks(*id);
            if marks.app {
                return Err(FailureReason::AppFolder);
            }
            Ok(place.inside(marks))
        })
    }

    /// A selected root, by the identity and the reported path of its open
    /// handle. `fold_case` marks a volume without stable identifiers and
    /// `mount_crossing` a target on another volume than its containing
    /// directory. Ok holds the place inside it and whether the root itself
    /// must stay: a mount root the setting allows keeps its entry while its
    /// contents are deleted.
    pub(crate) fn check_root(
        &self,
        place: Place,
        identity: Identity,
        reported: &Path,
        fold_case: bool,
        protect_system_files: bool,
        mount_crossing: bool,
    ) -> Result<(Place, bool), FailureReason> {
        let marks = self.marks(identity);
        let by_identity = if marks.app {
            Some(Rule::App)
        } else if marks.mount_root {
            Some(Rule::MountRoot)
        } else if marks.home || marks.above_home {
            Some(Rule::Home)
        } else {
            (marks.system || marks.above_system || (place.in_system && !marks.shared))
                .then_some(Rule::System)
        };
        let by_path = self.text_rule(reported, IGNORES_CASE || fold_case)?;
        let rule = by_identity
            .into_iter()
            .chain(by_path)
            .chain(mount_crossing.then_some(Rule::MountRoot))
            .min();
        enforce(rule, protect_system_files)?;
        Ok((place.inside(marks), rule == Some(Rule::MountRoot)))
    }

    /// A child met inside the selection. A mount point there is refused
    /// whatever the setting: only a selected root may be a mount root.
    pub(crate) fn check_child(
        &self,
        place: Place,
        identity: Identity,
        reported: &Path,
        fold_case: bool,
        protect_system_files: bool,
    ) -> Result<Place, FailureReason> {
        let (place, mount_root) = self.check_root(
            place,
            identity,
            reported,
            fold_case,
            protect_system_files,
            false,
        )?;
        if mount_root {
            return Err(Rule::MountRoot.reason());
        }
        Ok(place)
    }

    fn marks(&self, identity: Identity) -> Marks {
        self.identities.get(&identity).copied().unwrap_or_default()
    }

    /// Add the identities and the mount table to a list of locations.
    #[cfg(test)]
    pub(crate) fn recorded(self) -> Result<Self, ShredError> {
        let mounts = mounts().map_err(detection_error)?;
        self.recorded_on(mounts)
    }

    fn recorded_on(self, (points, table): Mounts) -> Result<Self, ShredError> {
        let network: Vec<PathBuf> = points
            .into_iter()
            .filter_map(|(path, network)| network.then_some(path))
            .collect();
        self.record(table, &network, &identity_of)
            .map_err(detection_error)
    }

    /// Also protect `homes` and everything above them, and `folders` with
    /// their contents. Only ever refuses more. Call before the identities are
    /// recorded.
    pub(crate) fn with_kept(
        mut self,
        homes: &[PathBuf],
        folders: &[PathBuf],
    ) -> Result<Self, ShredError> {
        self.kept
            .extend(with_resolved(homes.to_vec(), resolve).map_err(detection_error)?);
        // The app's own program may lie where this process may not enter, as
        // below the mount of an AppImage: its name still protects it.
        self.app
            .extend(with_resolved(folders.to_vec(), resolve_system).map_err(detection_error)?);
        Ok(self)
    }

    /// The protected locations of this computer.
    pub fn detect() -> Result<Self, ShredError> {
        Self::detect_for(None, &[], &[])
    }

    /// The protected locations as the account `user` has them, for a process
    /// that runs as another one, together with `homes` and `folders` as in
    /// `with_kept`. Windows has no user numbers and always takes its own.
    pub(crate) fn detect_for(
        user: Option<u32>,
        homes: &[PathBuf],
        folders: &[PathBuf],
    ) -> Result<Self, ShredError> {
        #[cfg(unix)]
        let home = match user {
            Some(user) => home_of(user),
            None => account_home(),
        };
        #[cfg(windows)]
        let home = {
            let _ = user;
            account_home()
        };
        let home = home.map_err(detection_error)?;
        let mounts = mounts().map_err(detection_error)?;
        let mut locations = Self::from_paths(
            system_paths(&home, &mounts.0).map_err(detection_error)?,
            Some(home),
            app_locations().map_err(detection_error)?,
            mounts.0.iter().map(|(path, _)| path.clone()).collect(),
        )
        .map_err(detection_error)?;
        if cfg!(target_os = "macos") {
            locations.shared = vec![PathBuf::from("/Users/Shared")];
        }
        locations.with_kept(homes, folders)?.recorded_on(mounts)
    }

    /// The protected locations from the names the system reports. Each
    /// location is protected under its reported name and under what that name
    /// resolves to, so a link to it and the link's parents stay protected.
    pub(crate) fn from_paths(
        system: Vec<PathBuf>,
        home: Option<PathBuf>,
        app: Vec<PathBuf>,
        mount_roots: Vec<PathBuf>,
    ) -> io::Result<Self> {
        Ok(Self {
            system: with_resolved(system, resolve_system)?,
            home: with_resolved(home, resolve)?,
            app: with_resolved(app, resolve)?,
            mount_roots,
            ..Self::default()
        })
    }
}

/// Each path and, if different, the path it resolves to.
fn with_resolved(
    paths: impl IntoIterator<Item = PathBuf>,
    resolver: fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<Vec<PathBuf>> {
    let mut all = Vec::new();
    for path in paths {
        let resolved = resolver(&path)?;
        if resolved != path {
            all.push(resolved);
        }
        all.push(path);
    }
    Ok(all)
}

/// An account's folder, a paging file or a volume's system folder may not be
/// openable by this account; its reported path stays protected.
fn resolve_system(path: &Path) -> io::Result<PathBuf> {
    resolve_system_with(path, resolve)
}

fn resolve_system_with(
    path: &Path,
    resolve: impl FnOnce(&Path) -> io::Result<PathBuf>,
) -> io::Result<PathBuf> {
    match resolve(path) {
        Ok(resolved) => Ok(resolved),
        Err(error)
            if is_unopenable(&error) || is_unreadable_volume(&error) || is_drive_place(path) =>
        {
            Ok(path.to_path_buf())
        }
        Err(error) => Err(error),
    }
}

/// A drive root, or one of the system names at a drive's root. Its path
/// protects it, by name and as an open handle reports it, so a locked or
/// unsupported drive that cannot answer for it must not stop all deletion.
#[cfg(windows)]
fn is_drive_place(path: &Path) -> bool {
    match path.parent() {
        None => true,
        Some(drive) => {
            drive.parent().is_none()
                && path.file_name().is_some_and(|name| {
                    ROOT_SYSTEM_NAMES
                        .iter()
                        .chain(OTHER_DRIVE_APP_NAMES)
                        .any(|system| name.eq_ignore_ascii_case(system))
                })
        }
    }
}

#[cfg(not(windows))]
fn is_drive_place(_path: &Path) -> bool {
    false
}

#[cfg(not(windows))]
fn is_unopenable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
}

#[cfg(windows)]
fn is_unopenable(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    error.kind() == io::ErrorKind::PermissionDenied
        || error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
}

/// An unformatted drive or an empty removable one has no readable file
/// system, so nothing on it can be reached; its reported paths stay
/// protected by name.
#[cfg(windows)]
fn is_unreadable_volume(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_NOT_READY, ERROR_UNRECOGNIZED_VOLUME};
    matches!(
        error.raw_os_error(),
        Some(code) if code == ERROR_NOT_READY as i32 || code == ERROR_UNRECOGNIZED_VOLUME as i32
    )
}

/// A dead FUSE mount or a stale network mount, such as another account's
/// home, cannot be reached either; its path stays protected.
#[cfg(not(windows))]
fn is_unreadable_volume(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotConnected | io::ErrorKind::StaleNetworkFileHandle
    )
}

fn detection_error(error: io::Error) -> ShredError {
    ShredError::refused(
        FailureReason::Io,
        format!("protected locations could not be determined: {error}"),
    )
}

/// Why the text of `path` alone would refuse it.
pub fn classify_target(path: &Path, at: &ProtectedLocations) -> Option<FailureReason> {
    at.rule(path, IGNORES_CASE).map(Rule::reason)
}

/// Decide for a target that is being added: the check deletion applies, on
/// handles opened the way deletion opens them.
pub fn check_target(
    path: &Path,
    at: &ProtectedLocations,
    protect_system_files: bool,
) -> Result<(), FailureReason> {
    TargetCheck::new(at, protect_system_files).check(path)
}

/// [`check_target`] for many targets in a row. Those of one folder share its
/// opened handle and what was found on the way to it, so keep one no longer
/// than the scan or the addition it serves.
pub struct TargetCheck<'a> {
    at: &'a ProtectedLocations,
    protect_system_files: bool,
    io: std::sync::Arc<dyn SecureTreeIo>,
    /// The folder of the last target, under the path it was asked for.
    last: Option<(PathBuf, Folder)>,
}

/// An opened folder that holds a target.
struct Folder {
    dir: DirHandle,
    place: Place,
    mount: Option<u64>,
    fold_case: bool,
}

impl<'a> TargetCheck<'a> {
    pub fn new(at: &'a ProtectedLocations, protect_system_files: bool) -> Self {
        Self {
            at,
            protect_system_files,
            io: crate::shredder::platform_adapter(),
            last: None,
        }
    }

    pub fn check(&mut self, path: &Path) -> Result<(), FailureReason> {
        self.at.check_requested(path, self.protect_system_files)?;
        // A filesystem root has no containing directory: it is opened itself,
        // as deletion does.
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            let folder = self.open(path)?;
            let checked = self.node(&folder, None);
            self.io.close(&folder.dir.as_node());
            return checked;
        };
        let folder = match self.last.take() {
            Some((known, folder)) if known.as_os_str() == parent.as_os_str() => folder,
            other => {
                if let Some((_, folder)) = other {
                    self.io.close(&folder.dir.as_node());
                }
                // Deletion refuses links on the way, while adding follows them
                // to the folder that really holds the target.
                self.open(&resolve(parent).map_err(|_| FailureReason::Io)?)?
            }
        };
        let checked = self.node(&folder, Some(name));
        self.last = Some((parent.to_path_buf(), folder));
        checked
    }

    fn open(&self, folder: &Path) -> Result<Folder, FailureReason> {
        let reason = |error: ShredError| error.failure_reason();
        let dir = self.io.open_dir_for_check(folder).map_err(reason)?;
        let opened = self.describe(dir);
        if opened.is_err() {
            self.io.close(&dir.as_node());
        }
        opened
    }

    fn describe(&self, dir: DirHandle) -> Result<Folder, FailureReason> {
        let reason = |error: ShredError| error.failure_reason();
        let ancestors: Vec<Identity> = self
            .io
            .ancestors(&dir)
            .map_err(reason)?
            .iter()
            .map(|identity| (identity.mount_id(), identity.id()))
            .collect();
        Ok(Folder {
            dir,
            place: self.at.enter(&ancestors)?,
            mount: ancestors.last().map(|&(mount_id, _)| mount_id),
            fold_case: !self.io.has_stable_ids(&dir).map_err(reason)?,
        })
    }

    /// The target `name` in `folder`, or the opened folder itself.
    fn node(&self, folder: &Folder, name: Option<&OsStr>) -> Result<(), FailureReason> {
        let reason = |error: ShredError| error.failure_reason();
        let node = match name {
            Some(name) => self.io.inspect_root(&folder.dir, name).map_err(reason)?,
            None => folder.dir.as_node(),
        };
        let checked = (|| {
            let identity = self.io.identity(&node).map_err(reason)?;
            let mount_crossing = name.is_none() || folder.mount != Some(identity.mount_id());
            self.at
                .check_root(
                    folder.place,
                    (identity.mount_id(), identity.id()),
                    &self.io.reported_path(&node).map_err(reason)?,
                    folder.fold_case,
                    self.protect_system_files,
                    mount_crossing,
                )
                .map(|_| ())
        })();
        if name.is_some() {
            self.io.close(&node);
        }
        checked
    }
}

/// Canonical form of a path; a path that does not exist stays as it is.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(resolved) => Ok(without_verbatim_prefix(resolved)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(error),
    }
}

/// Windows reports resolved paths as `\\?\C:\...`.
pub(crate) fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) {
                if let Some(plain) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
                    return PathBuf::from(plain);
                }
            }
        }
    }
    path
}

/// The running program, its bundle or AppImage, and the data folder.
fn app_locations() -> io::Result<Vec<PathBuf>> {
    let program = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let container = program
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .map(Path::to_path_buf);
    #[cfg(target_os = "linux")]
    let container = std::env::var_os("APPIMAGE")
        .filter(|image| !image.is_empty())
        .map(PathBuf::from);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let container: Option<PathBuf> = None;
    let data = crate::paths::data_dir_path().map_err(io::Error::other)?;
    Ok([Some(program), container, Some(data)]
        .into_iter()
        .flatten()
        .collect())
}

#[cfg(target_os = "linux")]
fn system_paths(home: &Path, _points: &[(PathBuf, bool)]) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = SYSTEM_PATHS.iter().map(PathBuf::from).collect();
    paths.extend(linux_system_paths(
        Path::new("/home"),
        account_database_homes()?,
        home,
    )?);
    Ok(paths)
}

#[cfg(target_os = "macos")]
fn system_paths(home: &Path, _points: &[(PathBuf, bool)]) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = SYSTEM_PATHS.iter().map(PathBuf::from).collect();
    paths.extend(macos_system_paths(Path::new("/Users"), home)?);
    Ok(paths)
}

/// The Linux system folders and the homes of the other accounts: those the
/// account database names, and every folder in `users`, since it does not
/// list domain accounts by default.
#[cfg(any(target_os = "linux", test))]
fn linux_system_paths(
    users: &Path,
    accounts: Vec<PathBuf>,
    home: &Path,
) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = LINUX_SYSTEM_PATHS.iter().map(PathBuf::from).collect();
    paths.extend(other_homes(home, accounts));
    // Image-based systems link `/home` to `/var/home`: unless both sides are
    // resolved, this account's own home is listed as another's.
    let home = resolve(home)?;
    // There is no shared folder to leave out.
    let listed = resolve(users).and_then(|users| account_folders(&users, &home, &home));
    paths.extend(or_users_folder(users, listed));
    Ok(paths)
}

/// The homes of the other accounts: relative paths, `/`, this account's own
/// home and any path that swallows it are left out.
#[cfg(any(target_os = "linux", test))]
fn other_homes(home: &Path, accounts: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    for account in accounts {
        if !account.has_root() || within(home, &account, IGNORES_CASE) {
            continue;
        }
        if !homes
            .iter()
            .any(|known| key(known, IGNORES_CASE) == key(&account, IGNORES_CASE))
        {
            homes.push(account);
        }
    }
    homes
}

/// Every home in the Linux account database, before filtering.
#[cfg(target_os = "linux")]
fn account_database_homes() -> io::Result<Vec<PathBuf>> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::Mutex;

    // The account database stream is process-wide state.
    static ACCOUNTS: Mutex<()> = Mutex::new(());
    let _guard = ACCOUNTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut homes = Vec::new();
    // SAFETY: the account database stream is held under the lock.
    unsafe { libc::setpwent() };
    let result = loop {
        // SAFETY: errno is thread-local; zero lets the call report an error.
        unsafe { *libc::__errno_location() = 0 };
        // SAFETY: setpwent opened the stream and the lock excludes other threads.
        let entry = unsafe { libc::getpwent() };
        if entry.is_null() {
            // SAFETY: errno is thread-local.
            let code = unsafe { *libc::__errno_location() };
            break if code == 0 {
                Ok(homes)
            } else {
                Err(io::Error::from_raw_os_error(code))
            };
        }
        // SAFETY: a non-null entry points to a static record whose strings
        // stay valid until the next call; the path is copied right away.
        let directory = unsafe { CStr::from_ptr((*entry).pw_dir) };
        homes.push(PathBuf::from(OsStr::from_bytes(directory.to_bytes())));
    };
    // SAFETY: closes the stream opened by `setpwent`.
    unsafe { libc::endpwent() };
    result
}

/// The macOS system folders and the folders of the other accounts.
#[cfg(any(target_os = "macos", test))]
fn macos_system_paths(users: &Path, home: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = MACOS_SYSTEM_PATHS.iter().map(PathBuf::from).collect();
    let listed = account_folders(users, home, &users.join("Shared"));
    paths.extend(or_users_folder(users, listed));
    Ok(paths)
}

/// Names of system folders and files at the root of a Windows local drive.
#[cfg(windows)]
const ROOT_SYSTEM_NAMES: &[&str] = &[
    "System Volume Information",
    "Recovery",
    "Boot",
    "EFI",
    "bootmgr",
    "$WinREAgent",
    "$WINDOWS.~BT",
    "$Windows.~WS",
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
];

/// Where Store apps installed on a drive other than the system one live.
#[cfg(windows)]
const OTHER_DRIVE_APP_NAMES: &[&str] = &["WindowsApps", "WpSystem"];

#[cfg(windows)]
fn system_paths(home: &Path, points: &[(PathBuf, bool)]) -> io::Result<Vec<PathBuf>> {
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_Public,
        FOLDERID_UserProfiles, FOLDERID_Windows,
    };
    let mut paths: Vec<PathBuf> = SYSTEM_PATHS.iter().map(PathBuf::from).collect();
    let windows = known_folder(&FOLDERID_Windows)?;
    // Unknown, every drive counts as another one, which protects more.
    let system_drive = windows.parent().map(Path::to_path_buf).unwrap_or_default();
    paths.extend(windows.parent().map(|drive| drive.join("Windows.old")));
    paths.push(windows);
    for folder in [
        &FOLDERID_ProgramFiles,
        &FOLDERID_ProgramFilesX86,
        &FOLDERID_ProgramData,
    ] {
        paths.push(known_folder(folder)?);
    }
    let profiles = known_folder(&FOLDERID_UserProfiles)?;
    let public = known_folder(&FOLDERID_Public)?;
    paths.extend(account_folders(&profiles, home, &public)?);
    paths.extend(drive_system_paths(local_drive_roots(points), &system_drive));
    Ok(paths)
}

/// The system folders and files at the roots of the local drives.
#[cfg(windows)]
fn drive_system_paths(drives: Vec<PathBuf>, system_drive: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for drive in drives {
        let apps = if key(&drive, IGNORES_CASE) == key(system_drive, IGNORES_CASE) {
            &[][..]
        } else {
            OTHER_DRIVE_APP_NAMES
        };
        paths.extend(
            ROOT_SYSTEM_NAMES
                .iter()
                .chain(apps)
                .map(|name| drive.join(name)),
        );
    }
    paths
}

/// Drive-letter roots of the drives attached to this computer.
#[cfg(windows)]
fn local_drive_roots(points: &[(PathBuf, bool)]) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
    };
    let mut roots = Vec::new();
    for (point, _) in points {
        if point.parent().is_some() {
            continue;
        }
        let wide: Vec<u16> = point.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated and the call only reads the string.
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
            roots.push(point.clone());
        }
    }
    roots
}

/// The listed folders of the other accounts. A users folder that cannot be
/// listed is protected whole: what is not known stays refused.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn or_users_folder(users: &Path, listed: io::Result<Vec<PathBuf>>) -> Vec<PathBuf> {
    match listed {
        Ok(folders) => folders,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(_) => vec![users.to_path_buf()],
    }
}

/// Folders directly under `root` that belong to other accounts: this
/// account's home, the shared folder and anything swallowing the home are
/// left out.
fn account_folders(root: &Path, home: &Path, excluded: &Path) -> io::Result<Vec<PathBuf>> {
    let excluded_key = key(excluded, IGNORES_CASE);
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        // An entry of unknown kind is kept: it may be a folder.
        if entry
            .file_type()
            .is_ok_and(|kind| !kind.is_dir() || kind.is_symlink())
        {
            continue;
        }
        let path = entry.path();
        if key(&path, IGNORES_CASE) == excluded_key || within(home, &path, IGNORES_CASE) {
            continue;
        }
        folders.push(path);
    }
    Ok(folders)
}

#[cfg(windows)]
fn known_folder(folder: &windows::core::GUID) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY};

    // SAFETY: `folder` is a known folder id and no token means this user.
    let pointer = unsafe { SHGetKnownFolderPath(folder, KF_FLAG_DONT_VERIFY, None) }
        .map_err(|error| io::Error::other(error.to_string()))?;
    // SAFETY: success returns a NUL-terminated string owned by the caller.
    let path = PathBuf::from(OsString::from_wide(unsafe { pointer.as_wide() }));
    // SAFETY: the string came from the COM allocator and is freed once.
    unsafe { CoTaskMemFree(Some(pointer.0 as *const _)) };
    Ok(path)
}

/// The home of this account, from the account database rather than `HOME`.
#[cfg(windows)]
pub(crate) fn account_home() -> io::Result<PathBuf> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Profile)
}

/// The home of this account, from the account database rather than `HOME`.
#[cfg(unix)]
pub(crate) fn account_home() -> io::Result<PathBuf> {
    // SAFETY: getuid takes no arguments and cannot fail.
    home_of(unsafe { libc::getuid() })
}

#[cfg(unix)]
fn home_of(user: u32) -> io::Result<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    // Grown until the entry fits, so the first size decides nothing.
    let mut buffer = vec![0u8; 1024];
    loop {
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        // SAFETY: the record, the buffer with its length and the result pointer
        // are all writable for the duration of the call.
        let status = unsafe {
            libc::getpwuid_r(
                user,
                record.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        // SAFETY: a non-null result points to the initialized record, whose
        // strings live in `buffer`.
        let home = unsafe { found.as_ref().map(|entry| CStr::from_ptr(entry.pw_dir)) };
        return match home {
            Some(home) if !home.is_empty() => Ok(PathBuf::from(OsStr::from_bytes(home.to_bytes()))),
            _ => Err(io::Error::other("the account database has no home folder")),
        };
    }
}

#[cfg(unix)]
pub(crate) fn identity_of(path: &Path) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path)?;
    // `dev` is what the deletion walk calls the mount id.
    Ok((metadata.dev(), u128::from(metadata.ino())))
}

#[cfg(windows)]
pub(crate) fn identity_of(path: &Path) -> io::Result<Identity> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };
    let file = match std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if is_unopenable(&error) => {
            return match identity_from_parent(path) {
                Ok(identity) => Ok(identity),
                Err(_) => Err(error),
            };
        }
        Err(error) => return Err(error),
    };
    let identity = crate::shredder::root_execution::windows::query_identity(file.as_raw_handle())
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok((identity.mount_id(), identity.id()))
}

/// The identity of a directory entry this account may not open, read from
/// its parent's listing. Another account's profile, a paging file and a
/// volume's system folders are listed there without being opened.
#[cfg(windows)]
fn identity_from_parent(path: &Path) -> io::Result<Identity> {
    use std::mem::{offset_of, MaybeUninit};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };

    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no name"))?
        .to_string_lossy()
        .to_lowercase();
    let directory = std::fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(parent)?;
    let handle = directory.as_raw_handle() as HANDLE;
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: `information` is writable and `handle` is open for this call.
    if unsafe { GetFileInformationByHandle(handle, information.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded and initialized the whole structure.
    let volume = unsafe { information.assume_init() }.dwVolumeSerialNumber as u64;
    let name_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let file_id_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileId);
    let name_length_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength);
    let mut buffer = vec![0u8; 64 * 1024];
    let mut restart = true;
    loop {
        // The first call restarts the listing; later calls continue it.
        let class = if restart {
            FileIdBothDirectoryRestartInfo
        } else {
            FileIdBothDirectoryInfo
        };
        // SAFETY: `buffer` is writable for its length and `handle` names a
        // directory open for listing.
        let listed = unsafe {
            GetFileInformationByHandleEx(
                handle,
                class,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
            )
        };
        if listed == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                break;
            }
            return Err(error);
        }
        restart = false;
        let mut offset = 0usize;
        while offset + name_offset <= buffer.len() {
            // SAFETY: the fields read below lie before `FileName` and are
            // inside `buffer` as checked above.
            let record = unsafe { buffer.as_ptr().add(offset) };
            let next = unsafe { record.cast::<u32>().read_unaligned() } as usize;
            let length = unsafe {
                record
                    .add(name_length_offset)
                    .cast::<u32>()
                    .read_unaligned()
            } as usize;
            let file_id =
                unsafe { record.add(file_id_offset).cast::<i64>().read_unaligned() } as u64;
            let start = offset + name_offset;
            if length % 2 != 0 || start + length > buffer.len() {
                return Err(io::Error::other("directory name out of bounds"));
            }
            let units: Vec<u16> = buffer[start..start + length]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            if String::from_utf16_lossy(&units).to_lowercase() == name {
                return Ok((volume, u128::from(file_id)));
            }
            if next == 0 {
                break;
            }
            if next > buffer.len() - offset {
                return Err(io::Error::other("directory record offset out of bounds"));
            }
            offset += next;
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "entry is not in its parent directory listing",
    ))
}

#[cfg(target_os = "linux")]
pub(crate) fn mounts() -> io::Result<Mounts> {
    let table = parse_mountinfo(&std::fs::read("/proc/self/mountinfo")?)
        .ok_or_else(|| io::Error::other("unreadable mount table"))?;
    Ok((mount_points_of(&table), table))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn mounts() -> io::Result<Mounts> {
    Ok((mount_points()?, Vec::new()))
}

#[cfg(all(unix, any(target_os = "linux", test)))]
fn mount_points_of(table: &[Mount]) -> Vec<(PathBuf, bool)> {
    table
        .iter()
        .map(|mount| {
            (
                mount.point.clone(),
                is_network_filesystem(&mount.filesystem),
            )
        })
        .collect()
}

/// The filesystem type of the mount with this ID in a `/proc/self/mountinfo`
/// table.
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(crate) fn filesystem_of_mount(table: &[u8], mount_id: u64) -> Option<String> {
    parse_mountinfo(table)?
        .into_iter()
        .find(|mount| mount.id == mount_id)
        .map(|mount| mount.filesystem)
}

/// Whether a mounted filesystem type is reached over the network. FUSE on a
/// local block device (`fuseblk`) is local; every other FUSE type is refused.
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(crate) fn is_network_filesystem(kind: &str) -> bool {
    matches!(
        kind,
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb"
            | "smb2"
            | "smb3"
            | "smbfs"
            | "ceph"
            | "9p"
            | "afs"
            | "coda"
            | "ncp"
            | "ncpfs"
            | "virtiofs"
            | "vboxsf"
            | "lustre"
            | "beegfs"
            | "gpfs"
            | "pvfs2"
    ) || (kind.starts_with("fuse") && kind != "fuseblk")
}

/// The format of `proc_pid_mountinfo(5)`: the mount ID is the first field, the
/// device the third, the root the fourth, the mount point the fifth, and the
/// filesystem follows `-`.
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(crate) fn parse_mountinfo(table: &[u8]) -> Option<Vec<Mount>> {
    use std::os::unix::ffi::OsStringExt;

    let text = |field: &[u8]| String::from_utf8(field.to_vec()).ok();
    // Spaces, tabs, newlines and backslashes are written as `\ooo`.
    let path = |field: &[u8]| {
        let mut bytes = Vec::with_capacity(field.len());
        let mut rest = field;
        while let Some((&byte, after)) = rest.split_first() {
            if byte == b'\\' {
                let code = std::str::from_utf8(after.get(..3)?).ok()?;
                bytes.push(u8::from_str_radix(code, 8).ok()?);
                rest = &after[3..];
            } else {
                bytes.push(byte);
                rest = after;
            }
        }
        Some(PathBuf::from(OsString::from_vec(bytes)))
    };

    table
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&[u8]> = line.split(|&byte| byte == b' ').collect();
            let separator = fields.iter().position(|&field| field == b"-")?;
            Some(Mount {
                id: text(fields.first()?)?.parse().ok()?,
                device: text(fields.get(2)?)?,
                root: path(fields.get(3)?)?,
                point: path(fields.get(4)?)?,
                filesystem: text(fields.get(separator + 1)?)?,
            })
        })
        .collect()
}

/// Read a list whose length the system only counts in advance. A list that
/// fills all its room may have been cut off, so the room holds one entry more
/// than counted and a full list is read again.
#[cfg(any(target_os = "macos", test))]
fn whole_list<T>(
    mut count: impl FnMut() -> io::Result<usize>,
    mut read: impl FnMut(usize) -> io::Result<Vec<T>>,
) -> io::Result<Vec<T>> {
    loop {
        let room = count()? + 1;
        let list = read(room)?;
        if list.len() < room {
            return Ok(list);
        }
    }
}

#[cfg(target_os = "macos")]
fn mount_points() -> io::Result<Vec<(PathBuf, bool)>> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    let count = || {
        // SAFETY: a null buffer asks only for the number of filesystems.
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        usize::try_from(count).map_err(|_| io::Error::last_os_error())
    };
    let read = |room: usize| {
        let mut list = Vec::<libc::statfs>::with_capacity(room);
        let size = libc::c_int::try_from(room * std::mem::size_of::<libc::statfs>())
            .map_err(io::Error::other)?;
        // SAFETY: `list` has room for `size` bytes.
        let filled = unsafe { libc::getfsstat(list.as_mut_ptr(), size, libc::MNT_NOWAIT) };
        let filled = usize::try_from(filled).map_err(|_| io::Error::last_os_error())?;
        // SAFETY: the call initialized `filled` records, within the capacity.
        unsafe { list.set_len(filled.min(room)) };
        Ok(list)
    };
    Ok(whole_list(count, read)?
        .iter()
        .map(|entry| {
            // SAFETY: the system NUL-terminates `f_mntonname`.
            let point = unsafe { CStr::from_ptr(entry.f_mntonname.as_ptr()) };
            (
                PathBuf::from(OsStr::from_bytes(point.to_bytes())),
                entry.f_flags & libc::MNT_LOCAL as u32 == 0,
            )
        })
        .collect())
}

/// Drive letters and folder mounts of every volume. A `subst` drive is not a
/// volume, so the folder behind it is not treated as a mount root.
#[cfg(windows)]
fn mount_points() -> io::Result<Vec<(PathBuf, bool)>> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{
        ERROR_MORE_DATA, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetVolumePathNamesForVolumeNameW,
    };

    let last_error_is = |code: u32| io::Error::last_os_error().raw_os_error() == Some(code as i32);
    // A volume GUID path is 49 characters; MAX_PATH leaves room.
    let mut volume = [0u16; 260];
    // SAFETY: `volume` is writable for its stated length.
    let search = unsafe { FindFirstVolumeW(volume.as_mut_ptr(), volume.len() as u32) };
    if search == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut points = Vec::new();
    let result = loop {
        let mut names = vec![0u16; 260];
        let mut needed = 0u32;
        let listed = loop {
            // SAFETY: `volume` is NUL-terminated and `names` is writable for
            // its stated length.
            let ok = unsafe {
                GetVolumePathNamesForVolumeNameW(
                    volume.as_ptr(),
                    names.as_mut_ptr(),
                    names.len() as u32,
                    &mut needed,
                )
            };
            if ok != 0 {
                break Ok(());
            }
            if !last_error_is(ERROR_MORE_DATA) {
                break Err(io::Error::last_os_error());
            }
            names.resize(needed as usize, 0);
        };
        if let Err(error) = listed {
            break Err(error);
        }
        points.extend(
            names
                .split(|&unit| unit == 0)
                .take_while(|name| !name.is_empty())
                .map(|name| (PathBuf::from(OsString::from_wide(name)), false)),
        );
        // SAFETY: `search` is open and `volume` is writable for its length.
        if unsafe { FindNextVolumeW(search, volume.as_mut_ptr(), volume.len() as u32) } == 0 {
            break if last_error_is(ERROR_NO_MORE_FILES) {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
        }
    };
    // SAFETY: `search` came from FindFirstVolumeW and is closed once.
    unsafe { FindVolumeClose(search) };
    result.map(|()| points)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn adding_a_drive_root_opens_it_as_deletion_does() {
        // A letter no drive uses: protection off lets the name pass, and only
        // opening the root can refuse it.
        let root = (b'D'..=b'Z')
            .rev()
            .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
            .find(|root| !root.exists())
            .expect("an unused drive letter");
        let checked = check_target(&root, &ProtectedLocations::default(), false);
        assert!(checked.is_err(), "{checked:?}");
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    fn locations(home: &str) -> ProtectedLocations {
        ProtectedLocations {
            system: paths(&["/usr", "/library", "/var", "/private/var"]),
            mount_roots: paths(&["/", "/mnt/disk"]),
            home: vec![PathBuf::from(home)],
            app: paths(&["/home/u/tools/knockknock", "/home/u/tools/KnockKnock-data"]),
            ..ProtectedLocations::default()
        }
    }

    fn classify(path: &str, at: &ProtectedLocations) -> Option<FailureReason> {
        classify_target(Path::new(path), at)
    }

    const SYSTEM: Option<FailureReason> = Some(FailureReason::ProtectedSystem);
    const MOUNT_ROOT: Option<FailureReason> = Some(FailureReason::ProtectedMountRoot);
    const HOME: Option<FailureReason> = Some(FailureReason::ProtectedHome);
    const APP: Option<FailureReason> = Some(FailureReason::AppFolder);

    /// A protected location, which the setting can lift; not the app folder.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn is_protected(decision: Option<FailureReason>) -> bool {
        [SYSTEM, MOUNT_ROOT, HOME].contains(&decision)
    }

    #[test]
    fn protects_system_mount_roots_and_home_by_component() {
        let at = locations("/home/u");
        for (path, expected) in [
            ("/usr/bin/x", SYSTEM),
            ("/usr", SYSTEM),
            ("/private/var/db", SYSTEM),
            ("/private", SYSTEM),
            ("/", MOUNT_ROOT),
            ("/mnt/disk", MOUNT_ROOT),
            ("/home", HOME),
            ("/home/u", HOME),
            ("/usrlocal", None),
            ("/library-notes", None),
            ("/home/u/x", None),
            ("/mnt/disk/x", None),
        ] {
            assert_eq!(classify(path, &at), expected, "{path}");
        }
    }

    #[test]
    fn a_home_under_a_system_prefix_stays_usable() {
        let at = locations("/var/home/u");
        assert_eq!(classify("/var/home/u/x", &at), None);
        assert_eq!(classify("/var/log", &at), SYSTEM);
        assert_eq!(classify("/var/home/other", &at), SYSTEM);
        assert_eq!(classify("/var/home/u", &at), HOME);
        assert_eq!(classify("/var/home", &at), HOME);
    }

    #[test]
    fn a_system_home_exempts_nothing() {
        let is_system = locations("/var");
        assert_eq!(classify("/var/log", &is_system), SYSTEM);

        // A home that contains a system directory.
        let mut above = locations("/srv");
        above.system = paths(&["/srv/system"]);
        assert_eq!(classify("/srv/system/x", &above), SYSTEM);
    }

    #[test]
    fn inside_home_exempts_only_from_system() {
        let mut at = locations("/var/home/u");
        at.mount_roots.push(PathBuf::from("/var/home/u/disk"));
        at.app = paths(&["/var/home/u/knockknock"]);
        assert_eq!(classify("/var/home/u/disk", &at), MOUNT_ROOT);
        assert_eq!(classify("/var/home/u/knockknock", &at), APP);
    }

    #[test]
    fn the_app_is_refused_but_its_neighbours_and_parents_are_not() {
        let at = locations("/home/u");
        assert_eq!(classify("/home/u/tools/knockknock", &at), APP);
        assert_eq!(classify("/home/u/tools/KnockKnock-data", &at), APP);
        assert_eq!(classify("/home/u/tools/KnockKnock-data/a/b", &at), APP);
        assert_eq!(classify("/home/u/tools/notes.txt", &at), None);
        assert_eq!(classify("/home/u/tools", &at), None);
    }

    #[test]
    fn case_matters_only_where_the_filesystem_ignores_it() {
        let at = locations("/home/u");
        let expected = if cfg!(any(windows, target_os = "macos")) {
            SYSTEM
        } else {
            None
        };
        assert_eq!(classify("/USR/bin", &at), expected);
    }

    #[cfg(windows)]
    #[test]
    fn protects_windows_drive_paths() {
        let at = ProtectedLocations {
            system: paths(&[
                r"C:\Windows",
                r"C:\Program Files",
                r"C:\Windows.old",
                r"C:\Boot",
                r"C:\Users\other",
                r"C:\System Volume Information",
            ]),
            home: vec![PathBuf::from(r"C:\Users\u")],
            ..ProtectedLocations::default()
        };
        assert_eq!(classify(r"c:\windows\x", &at), SYSTEM);
        assert_eq!(classify(r"C:\", &at), MOUNT_ROOT);
        assert_eq!(classify(r"C:\Users", &at), HOME);
        assert_eq!(classify(r"C:\Windows.old", &at), SYSTEM);
        assert_eq!(classify(r"C:\Windows.old\Old", &at), SYSTEM);
        assert_eq!(classify(r"C:\Windows-notes", &at), None);
        assert_eq!(classify(r"D:\Windows", &at), None);
        assert_eq!(classify(r"D:\Windows-notes", &at), None);
        assert_eq!(classify(r"C:\Boot\x", &at), SYSTEM);
        assert_eq!(classify(r"C:\Bootleg", &at), None);
        assert_eq!(classify(r"C:\Users\other", &at), SYSTEM);
        assert_eq!(classify(r"C:\Users\u\Windows", &at), None);
        // Windows.old is fixed on the system drive only.
        assert_eq!(classify(r"D:\Windows.old", &at), None);
        assert_eq!(
            at.check_requested(Path::new(r"C:\Windows.old"), true),
            Err(FailureReason::ProtectedSystem)
        );
        assert_eq!(
            at.check_requested(Path::new(r"C:\Windows.old"), false),
            Ok(())
        );
        assert_eq!(
            at.check_requested(Path::new(r"D:\Windows.old"), true),
            Ok(())
        );
    }

    #[cfg(windows)]
    #[test]
    fn upgrade_folders_are_protected_everywhere_and_app_folders_on_other_drives() {
        let drives = paths(&[r"C:\", r"D:\"]);
        let at = ProtectedLocations {
            system: drive_system_paths(drives, Path::new(r"c:\")),
            ..ProtectedLocations::default()
        };
        for path in [
            r"C:\$WINDOWS.~BT",
            r"C:\$Windows.~WS\Sources",
            r"D:\$WINDOWS.~BT",
            r"D:\$Windows.~WS",
            r"D:\WindowsApps",
            r"D:\WpSystem\S-1-5-21",
        ] {
            assert_eq!(classify(path, &at), SYSTEM, "{path}");
        }
        // Apps installed on the system drive are under Program Files.
        for path in [r"C:\WindowsApps", r"C:\WpSystem", r"D:\WindowsApps-notes"] {
            assert_eq!(classify(path, &at), None, "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_detects_root_system_entries_and_windows_old() {
        let at = ProtectedLocations::detect().expect("detect protected locations");
        let windows =
            known_folder(&windows::Win32::UI::Shell::FOLDERID_Windows).expect("Windows folder");
        let system_drive = windows.parent().expect("system drive").to_path_buf();
        let drives = local_drive_roots(&mount_points().expect("mount points"));
        assert!(!drives.is_empty(), "the system drive is a local drive");
        for drive in &drives {
            for name in [
                "System Volume Information",
                "Recovery",
                "Boot",
                "EFI",
                "bootmgr",
                "$WinREAgent",
                "$WINDOWS.~BT",
                "$Windows.~WS",
                "pagefile.sys",
                "hiberfil.sys",
                "swapfile.sys",
            ] {
                let path = drive.join(name);
                assert_eq!(classify_target(&path, &at), SYSTEM, "{}", path.display());
                assert_eq!(
                    at.check_requested(&path, true),
                    Err(FailureReason::ProtectedSystem),
                    "{} with protection on",
                    path.display()
                );
                assert_eq!(
                    at.check_requested(&path, false),
                    Ok(()),
                    "{} with protection off",
                    path.display()
                );
            }
            let notes = drive.join("Windows-notes");
            assert_eq!(classify_target(&notes, &at), None, "{}", notes.display());
            assert_eq!(at.check_requested(&notes, true), Ok(()));
        }
        for drive in &drives {
            if key(drive, IGNORES_CASE) != key(&system_drive, IGNORES_CASE) {
                for name in ["WindowsApps", "WpSystem"] {
                    assert_eq!(classify_target(&drive.join(name), &at), SYSTEM, "{name}");
                }
            }
        }
        let old = system_drive.join("Windows.old");
        for path in [old.clone(), old.join("Old")] {
            assert_eq!(classify_target(&path, &at), SYSTEM, "{}", path.display());
            assert_eq!(
                at.check_requested(&path, true),
                Err(FailureReason::ProtectedSystem),
                "{} with protection on",
                path.display()
            );
            assert_eq!(at.check_requested(&path, false), Ok(()));
        }
        let notes = system_drive.join("Windows-notes");
        assert_eq!(classify_target(&notes, &at), None);
        assert_eq!(at.check_requested(&notes, true), Ok(()));
        // A folder named Windows on a drive without the running system.
        if key(&system_drive, IGNORES_CASE) == key(Path::new(r"C:\"), IGNORES_CASE) {
            for path in [
                PathBuf::from(r"D:\Windows"),
                PathBuf::from(r"D:\Windows-notes"),
            ] {
                assert_eq!(classify_target(&path, &at), None, "{}", path.display());
                assert_eq!(at.check_requested(&path, true), Ok(()));
            }
        }
        let home = account_home().expect("home");
        let mine = home.join("my-file");
        assert_eq!(classify_target(&mine, &at), None);
        assert_eq!(at.check_requested(&mine, true), Ok(()));
        assert_eq!(at.check_requested(&mine, false), Ok(()));
        let public =
            known_folder(&windows::Win32::UI::Shell::FOLDERID_Public).expect("Public folder");
        assert_eq!(classify_target(&public, &at), None);
        assert_eq!(at.check_requested(&public.join("shared"), true), Ok(()));
        let profiles = known_folder(&windows::Win32::UI::Shell::FOLDERID_UserProfiles)
            .expect("user profiles folder");
        let others = account_folders(&profiles, &home, &public).expect("other profiles");
        assert!(
            !others.is_empty(),
            "every Windows install has at least the default profile"
        );
        for other in others {
            assert_eq!(classify_target(&other, &at), SYSTEM, "{}", other.display());
            assert_eq!(
                at.check_requested(&other, true),
                Err(FailureReason::ProtectedSystem),
                "{} with protection on",
                other.display()
            );
            assert_eq!(at.check_requested(&other, false), Ok(()));
        }
    }

    #[test]
    fn account_folders_leave_out_the_own_home_the_shared_folder_and_those_swallowing_home() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        let home = root.join("swallowing").join("home");
        let public = root.join("Public");
        for path in [&home, &public, &root.join("other"), &root.join("mine")] {
            std::fs::create_dir_all(path).expect("create folder");
        }
        std::fs::write(root.join("desktop.ini"), b"x").expect("write file");
        let mut found: Vec<PathBuf> = account_folders(root, &home, &public)
            .expect("list folders")
            .into_iter()
            .map(|path| path.strip_prefix(root).expect("below root").to_path_buf())
            .collect();
        found.sort();
        assert_eq!(found, [PathBuf::from("mine"), PathBuf::from("other")]);
    }

    /// An AppImage is mounted where root may not enter, and the app names its
    /// program there. A closed folder stands in for that mount.
    #[cfg(unix)]
    #[test]
    fn a_folder_the_app_names_that_cannot_be_opened_stays_protected_by_name() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = crate::test_support::tempdir();
        let closed = directory.path().join("closed");
        std::fs::create_dir(&closed).expect("create folder");
        let mode = |mode| std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode));
        mode(0o000).expect("close folder");
        let named = closed.join("program");
        let kept = ProtectedLocations::default().with_kept(&[], std::slice::from_ref(&named));
        mode(0o700).expect("open folder");

        let at = kept.expect("the request is taken");
        assert_eq!(at.app, [named]);
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_that_cannot_answer_does_not_stop_detection() {
        // A locked or unsupported data drive answers with any error code.
        let fails = |path: &Path| -> io::Result<Identity> {
            if path.starts_with(r"Z:\") {
                Err(io::Error::other("unsupported"))
            } else {
                Err(io::ErrorKind::NotFound.into())
            }
        };
        let at = ProtectedLocations {
            system: paths(&[r"Z:\System Volume Information", r"Z:\pagefile.sys"]),
            ..ProtectedLocations::default()
        }
        .record(Vec::new(), &[], &fails)
        .expect("the drive's places are kept by name");
        assert_eq!(classify(r"Z:\System Volume Information\x", &at), SYSTEM);
        assert_eq!(classify(r"Z:\pagefile.sys", &at), SYSTEM);
        let place = Path::new(r"Z:\System Volume Information");
        assert_eq!(
            resolve_system_with(place, |_| Err(io::Error::other("unsupported")))
                .expect("the reported path is kept"),
            place
        );

        // Any other system location that cannot be read still fails.
        for location in [r"Z:\Windows", r"Z:\Users\Boot"] {
            let locations = ProtectedLocations {
                system: paths(&[location]),
                ..ProtectedLocations::default()
            };
            assert!(locations.record(Vec::new(), &[], &fails).is_err());
            assert!(
                resolve_system_with(Path::new(location), |_| Err(io::Error::other("no"))).is_err()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_volume_that_cannot_be_read_keeps_its_reported_paths_protected() {
        use windows_sys::Win32::Foundation::{ERROR_NOT_READY, ERROR_UNRECOGNIZED_VOLUME};

        for code in [ERROR_UNRECOGNIZED_VOLUME, ERROR_NOT_READY] {
            let path = Path::new(r"Z:\Boot");
            assert_eq!(
                resolve_system_with(path, |_| Err(io::Error::from_raw_os_error(code as i32)))
                    .expect("the reported path is kept"),
                path
            );
            let unreadable = |_: &Path| -> io::Result<Identity> {
                Err(io::Error::from_raw_os_error(code as i32))
            };
            let at = ProtectedLocations {
                system: paths(&[r"Z:\Boot"]),
                ..ProtectedLocations::default()
            }
            .record(Vec::new(), &[], &unreadable)
            .expect("an unreadable volume has no identity to record");
            for (candidate, expected) in [(r"Z:\Boot\x", SYSTEM), (r"Z:\Bootleg", None)] {
                assert_eq!(classify(candidate, &at), expected, "{candidate}");
            }
            assert_eq!(
                at.check_requested(Path::new(r"Z:\Boot"), true),
                Err(FailureReason::ProtectedSystem)
            );
            assert_eq!(at.check_requested(Path::new(r"Z:\Boot"), false), Ok(()));
        }

        // Any other failure still fails the detection.
        // Below the drive's own system names, any other error still fails.
        let path = Path::new(r"Z:\Data\Boot");
        assert!(resolve_system_with(path, |_| Err(io::Error::from_raw_os_error(1))).is_err());
        let broken = |_: &Path| -> io::Result<Identity> { Err(io::Error::from_raw_os_error(1)) };
        assert!(ProtectedLocations {
            system: paths(&[r"Z:\Data\Boot"]),
            ..ProtectedLocations::default()
        }
        .record(Vec::new(), &[], &broken)
        .is_err());
    }

    #[cfg(windows)]
    #[test]
    fn identity_from_a_parent_listing_matches_the_open_handle() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let file = directory.path().join("entry.txt");
        std::fs::write(&file, b"x").expect("write file");
        assert_eq!(
            identity_of(&file).expect("identity by handle"),
            identity_from_parent(&file).expect("identity from listing")
        );
        let folder = directory.path().join("folder");
        std::fs::create_dir(&folder).expect("create folder");
        assert_eq!(
            identity_of(&folder).expect("identity by handle"),
            identity_from_parent(&folder).expect("identity from listing")
        );
    }

    /// Fake identities: every listed path has its own number, and two names
    /// given the same number are the same object.
    fn identities(
        list: &'static [(&'static str, u128)],
    ) -> impl Fn(&Path) -> std::io::Result<Identity> {
        move |path: &Path| {
            list.iter()
                .find(|(name, _)| Path::new(name) == path)
                .map(|&(_, number)| (1, number))
                .ok_or_else(|| std::io::ErrorKind::NotFound.into())
        }
    }

    const FILES: &[(&str, u128)] = &[
        ("/", 1),
        ("/var", 2),
        ("/var/home", 3),
        ("/var/home/u", 4),
        ("/usr", 5),
        ("/srv", 6),
        ("/srv/apps", 7),
        ("/srv/apps/kk", 8),
        ("/srv/apps/KnockKnock-data", 9),
        ("/mnt", 10),
        ("/mnt/disk", 11),
    ];

    fn recorded() -> ProtectedLocations {
        ProtectedLocations {
            system: paths(&["/usr", "/var", "/nowhere"]),
            mount_roots: paths(&["/", "/mnt/disk"]),
            home: vec![PathBuf::from("/var/home/u")],
            app: paths(&["/srv/apps/kk", "/srv/apps/KnockKnock-data"]),
            ..ProtectedLocations::default()
        }
        .record(Vec::new(), &[], &identities(FILES))
        .expect("record fake locations")
    }

    /// A selected root on the volume of its parent.
    fn check_item(
        at: &ProtectedLocations,
        place: Place,
        identity: Identity,
        reported: &Path,
        fold_case: bool,
        protect: bool,
    ) -> Result<Place, FailureReason> {
        at.check_root(place, identity, reported, fold_case, protect, false)
            .map(|(place, _)| place)
    }

    /// Check an item whose reported path is harmless, so that only identities
    /// can refuse it.
    fn item(
        at: &ProtectedLocations,
        ancestors: &[u128],
        number: u128,
        protect: bool,
    ) -> Result<Place, FailureReason> {
        let ancestors: Vec<Identity> = ancestors.iter().map(|&number| (1, number)).collect();
        let place = at.enter(&ancestors)?;
        check_item(
            at,
            place,
            (1, number),
            Path::new("/tmp/another-name"),
            false,
            protect,
        )
    }

    #[test]
    fn another_name_for_a_protected_folder_is_refused_by_identity() {
        let at = recorded();
        let refused = [
            (&[1][..], 5, FailureReason::ProtectedSystem),
            (&[1, 90], 5, FailureReason::ProtectedSystem),
            // `/var` is a system folder and above the home: the home wins.
            (&[1, 90], 2, FailureReason::ProtectedHome),
            (&[1, 5], 90, FailureReason::ProtectedSystem),
            (&[1, 90, 5, 91], 92, FailureReason::ProtectedSystem),
            (&[1], 11, FailureReason::ProtectedMountRoot),
            (&[1, 2, 3], 4, FailureReason::ProtectedHome),
            (&[1, 2], 3, FailureReason::ProtectedHome),
            (&[1], 8, FailureReason::AppFolder),
            (&[1], 9, FailureReason::AppFolder),
            (&[1, 9], 90, FailureReason::AppFolder),
            (&[1, 9, 90], 91, FailureReason::AppFolder),
        ];
        for (ancestors, number, expected) in refused {
            assert_eq!(
                item(&at, ancestors, number, true),
                Err(expected),
                "{ancestors:?} -> {number}"
            );
        }
        assert!(
            item(&at, &[1, 6], 7, true).is_ok(),
            "a parent of the program"
        );
    }

    #[test]
    fn passing_the_home_leaves_the_system_prefix_behind() {
        let at = recorded();
        assert!(item(&at, &[1, 2, 3, 4], 90, true).is_ok());
        assert!(item(&at, &[1, 2, 3, 4, 90], 91, true).is_ok());
        assert_eq!(
            item(&at, &[1, 2, 3], 90, true),
            Err(FailureReason::ProtectedSystem)
        );
        // A system directory reached again from inside the home, as a bind
        // mount or a second mount would show it.
        assert_eq!(
            item(&at, &[1, 2, 3, 4], 5, true),
            Err(FailureReason::ProtectedSystem)
        );
        assert_eq!(
            item(&at, &[1, 2, 3, 4, 5], 90, true),
            Err(FailureReason::ProtectedSystem)
        );
    }

    #[test]
    fn a_child_inherits_where_its_folder_is() {
        let at = recorded();
        let home = at.enter(&[(1, 1), (1, 2), (1, 3), (1, 4)]).unwrap();
        let folder = check_item(&at, home, (1, 90), Path::new("/tmp/f"), false, true).unwrap();
        assert!(check_item(&at, folder, (1, 91), Path::new("/tmp/f/x"), false, true).is_ok());
        assert_eq!(
            check_item(&at, folder, (1, 5), Path::new("/tmp/f/usr"), false, true),
            Err(FailureReason::ProtectedSystem)
        );
    }

    #[test]
    fn the_reported_path_refuses_what_identity_does_not_know() {
        let at = recorded();
        let ancestors = at.enter(&[(1, 1)]).unwrap();
        for (path, expected) in [
            ("/usr/share/x", FailureReason::ProtectedSystem),
            ("/mnt/disk", FailureReason::ProtectedMountRoot),
            ("/srv/apps/KnockKnock-data/x", FailureReason::AppFolder),
        ] {
            assert_eq!(
                check_item(&at, ancestors, (1, 90), Path::new(path), false, true),
                Err(expected),
                "{path}"
            );
        }
    }

    #[test]
    fn a_home_through_a_link_is_protected_with_the_link_and_its_parents() {
        let files: &[(&str, u128)] = &[
            ("/", 1),
            ("/users", 2),
            ("/users/u", 4),
            ("/data", 3),
            ("/data/u", 4),
        ];
        let at = ProtectedLocations {
            home: paths(&["/users/u", "/data/u"]),
            ..ProtectedLocations::default()
        }
        .record(Vec::new(), &[], &identities(files))
        .expect("record fake locations");

        for path in ["/users", "/users/u", "/data", "/data/u"] {
            assert_eq!(classify(path, &at), HOME, "{path}");
        }
        for path in ["/users/u/x", "/data/u/x", "/users/other"] {
            assert_eq!(classify(path, &at), None, "{path}");
        }
        // The parents and both names of the home are refused by identity as
        // well as by text.
        for number in [2, 3, 4] {
            assert_eq!(
                item(&at, &[1], number, true),
                Err(FailureReason::ProtectedHome),
                "{number}"
            );
        }
        // The link's own path matches by text even when its identity differs.
        assert_eq!(
            check_item(
                &at,
                Place::default(),
                (7, 90),
                Path::new("/users/u"),
                false,
                true
            ),
            Err(FailureReason::ProtectedHome)
        );
    }

    #[test]
    fn names_compare_without_case_on_volumes_without_stable_ids() {
        let at = recorded();
        let start = Place::default();
        assert_eq!(
            check_item(&at, start, (7, 90), Path::new("/SRV/APPS/KK"), true, true),
            Err(FailureReason::AppFolder)
        );
    }

    #[test]
    fn switching_protection_off_still_refuses_the_app() {
        let at = recorded();
        for (ancestors, number) in [
            (&[1][..], 5),
            (&[1], 1),
            (&[1], 11),
            (&[1, 2, 3], 4),
            (&[1, 5], 90),
        ] {
            assert!(item(&at, ancestors, number, false).is_ok(), "{number}");
        }
        for path in [
            "/usr/bin/x",
            "/usr",
            "/",
            "/var",
            "/var/home/u",
            "/mnt/disk",
        ] {
            assert_eq!(at.check_requested(Path::new(path), false), Ok(()), "{path}");
        }
        assert_eq!(item(&at, &[1], 8, false), Err(FailureReason::AppFolder));
        assert_eq!(item(&at, &[1, 9], 90, false), Err(FailureReason::AppFolder));
        assert_eq!(
            at.check_requested(Path::new("/srv/apps/kk"), false),
            Err(FailureReason::AppFolder)
        );
    }

    #[test]
    fn a_mount_point_inside_a_selection_is_refused_whatever_the_setting() {
        let at = recorded();
        let start = Place::default();
        for protect_system_files in [true, false] {
            // By identity and by reported path.
            for (number, reported) in [(11, "/tmp/another-name"), (90, "/mnt/disk")] {
                assert_eq!(
                    at.check_child(
                        start,
                        (1, number),
                        Path::new(reported),
                        false,
                        protect_system_files,
                    ),
                    Err(FailureReason::ProtectedMountRoot),
                    "{reported}"
                );
            }
        }
        // A selected root that is a mount point follows the setting.
        assert_eq!(
            at.check_root(
                start,
                (1, 11),
                Path::new("/tmp/another-name"),
                false,
                false,
                false
            ),
            Ok((Place::default(), true))
        );
        // Other rules inside a selection still follow the setting.
        assert!(at
            .check_child(start, (1, 5), Path::new("/tmp/another-name"), false, false)
            .is_ok());
    }

    #[test]
    fn a_selected_root_on_another_volume_is_a_mount_root() {
        let at = recorded();
        let start = Place::default();
        let reported = Path::new("/tmp/another-name");
        assert_eq!(
            at.check_root(start, (1, 90), reported, false, true, true),
            Err(FailureReason::ProtectedMountRoot)
        );
        assert_eq!(
            at.check_root(start, (1, 90), reported, false, false, true),
            Ok((Place::default(), true))
        );
        // Same volume and not listed: an ordinary allowed item.
        assert_eq!(
            at.check_root(start, (1, 90), reported, false, false, false),
            Ok((Place::default(), false))
        );
        // The app folder stays refused wherever it is.
        assert_eq!(
            at.check_root(start, (1, 8), reported, false, false, true),
            Err(FailureReason::AppFolder)
        );
    }

    #[test]
    fn an_unreadable_identity_of_a_location_fails_the_detection() {
        let denied = |_: &Path| -> std::io::Result<Identity> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        };
        let locations = ProtectedLocations {
            system: paths(&["/usr"]),
            ..ProtectedLocations::default()
        };
        // On Unix a folder this user may not search hides the location, so no
        // walk of theirs reaches it; Windows reads its identity another way.
        assert_eq!(
            locations.record(Vec::new(), &[], &denied).is_ok(),
            cfg!(unix)
        );
        let broken =
            |_: &Path| -> std::io::Result<Identity> { Err(std::io::ErrorKind::Other.into()) };
        let locations = ProtectedLocations {
            system: paths(&["/usr"]),
            ..ProtectedLocations::default()
        };
        assert!(locations.record(Vec::new(), &[], &broken).is_err());

        // A volume that cannot be opened cannot be walked into either.
        let locations = ProtectedLocations {
            mount_roots: paths(&["/mnt/locked"]),
            ..ProtectedLocations::default()
        };
        assert!(locations.record(Vec::new(), &[], &denied).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_home_this_user_may_not_reach_keeps_detection_working() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = resolve(directory.path()).expect("resolve");
        let closed = root.join("closed");
        std::fs::create_dir_all(closed.join("account")).expect("create folder");
        std::fs::write(root.join("file"), b"x").expect("write file");
        let detect = |account: PathBuf| {
            ProtectedLocations::from_paths(vec![account], None, Vec::new(), Vec::new())?.record(
                Vec::new(),
                &[],
                &identity_of,
            )
        };
        let mode = |mode| {
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode))
                .expect("set permissions")
        };
        mode(0o000);
        let hidden = detect(closed.join("account"));
        mode(0o700);
        let at = hidden.expect("the path is kept as written");
        assert_eq!(classify_target(&closed.join("account"), &at), SYSTEM);
        // Any other failure still refuses.
        assert!(detect(root.join("file").join("account")).is_err());
    }

    #[test]
    fn a_mount_added_between_the_two_calls_is_not_cut_off() {
        let mounted = std::cell::Cell::new(2);
        let list = whole_list(
            || Ok(mounted.get()),
            |room| {
                // A third filesystem appears after the first count.
                mounted.set(3);
                Ok((0..3).take(room).collect())
            },
        )
        .expect("read the list");
        assert_eq!(list, [0, 1, 2]);
    }

    fn mount(device: &str, root: &str, point: &str) -> Mount {
        Mount {
            id: 0,
            device: device.to_string(),
            root: PathBuf::from(root),
            point: PathBuf::from(point),
            filesystem: "ext4".to_string(),
        }
    }

    fn with_mounts(home: &str, mounts: Vec<Mount>) -> ProtectedLocations {
        let mut mount_roots: Vec<PathBuf> =
            mounts.iter().map(|mount| mount.point.clone()).collect();
        mount_roots.dedup();
        ProtectedLocations {
            system: paths(&["/usr", "/var"]),
            mount_roots,
            home: vec![PathBuf::from(home)],
            app: paths(&["/home/u/apps/KnockKnock-data"]),
            ..ProtectedLocations::default()
        }
        .record(mounts, &[], &|_: &Path| {
            Err(std::io::ErrorKind::NotFound.into())
        })
        .expect("record fake mounts")
    }

    #[test]
    fn a_mount_of_protected_data_is_refused_wherever_it_is() {
        let at = with_mounts(
            "/home/u",
            vec![
                mount("8:1", "/", "/"),
                mount("8:1", "/usr/share", "/home/u/share"),
                mount("8:1", "/", "/home/u/again"),
                mount("8:1", "/home/u/apps/KnockKnock-data", "/home/u/data"),
                mount("8:2", "/", "/usr/local"),
                mount("8:2", "/", "/home/u/local"),
                mount("8:1", "/home/u/music", "/home/u/songs"),
                // The whole disk again, under a system folder.
                mount("8:1", "/", "/var/lib/chroot"),
            ],
        );
        for (path, expected) in [
            ("/home/u/share/doc", FailureReason::ProtectedSystem),
            ("/home/u/again/usr/bin", FailureReason::ProtectedSystem),
            ("/home/u/local/x", FailureReason::ProtectedSystem),
            ("/home/u/data/vault", FailureReason::AppFolder),
            ("/home/u/share", FailureReason::ProtectedMountRoot),
        ] {
            assert_eq!(
                at.check_requested(Path::new(path), true),
                Err(expected),
                "{path}"
            );
        }
        for path in ["/home/u/songs/a", "/home/u/again/home/u/x", "/home/u/x"] {
            assert_eq!(at.check_requested(Path::new(path), true), Ok(()), "{path}");
        }
        // The same on the path the system reports for a handle.
        assert_eq!(
            check_item(
                &at,
                Place::default(),
                (1, 1),
                Path::new("/home/u/share/doc"),
                false,
                true
            ),
            Err(FailureReason::ProtectedSystem)
        );
    }

    #[test]
    fn a_home_on_its_own_mount_under_a_system_prefix_stays_usable() {
        let own_mount = with_mounts(
            "/var/home/u",
            vec![
                mount("8:1", "/", "/"),
                mount("8:2", "/", "/var/home/u"),
                mount("8:3", "/", "/var/home/u/disk"),
            ],
        );
        for path in ["/var/home/u/x", "/var/home/u/disk/x"] {
            assert_eq!(
                own_mount.check_requested(Path::new(path), true),
                Ok(()),
                "{path}"
            );
        }

        // `/var` and `/home` are views into the same filesystem.
        let shared = with_mounts(
            "/var/home/u",
            vec![
                mount("8:1", "/", "/"),
                mount("8:1", "/deploy/var", "/var"),
                mount("8:1", "/deploy/var/home", "/home"),
            ],
        );
        assert_eq!(shared.check_requested(Path::new("/home/u/x"), true), Ok(()));
        assert_eq!(
            shared.check_requested(Path::new("/var/log"), true),
            Err(FailureReason::ProtectedSystem)
        );
    }

    #[test]
    fn a_path_outside_every_mount_is_refused() {
        let at = with_mounts("/home/u", vec![mount("8:2", "/", "/data")]);
        assert_eq!(
            at.check_requested(Path::new("/home/u/x"), true),
            Err(FailureReason::Io)
        );
    }

    #[test]
    fn other_account_homes_leave_out_the_root_this_home_and_homes_swallowing_it() {
        let home = Path::new("/home/u");
        let found: Vec<PathBuf> = other_homes(
            home,
            [
                "/",
                "/home",
                "/home/u",
                "/home/u2",
                "/root",
                "/home/other",
                "/home/other",
                "relative/home",
            ]
            .iter()
            .map(PathBuf::from),
        );
        assert_eq!(found, paths(&["/home/u2", "/root", "/home/other"]));

        let at = ProtectedLocations::from_paths(
            linux_system_paths(
                Path::new("/no-such-users-folder"),
                paths(&["/", "/home", "/home/u", "/home/other", "/root"]),
                home,
            )
            .expect("a missing users folder is fine"),
            Some(home.to_path_buf()),
            Vec::new(),
            Vec::new(),
        )
        .expect("record the locations");
        for path in LINUX_SYSTEM_PATHS
            .iter()
            .chain(["/home/other", "/root"].iter())
        {
            assert_eq!(classify(path, &at), SYSTEM, "{path}");
            assert_eq!(
                at.check_requested(Path::new(path), true),
                Err(FailureReason::ProtectedSystem),
                "{path} with protection on"
            );
            assert_eq!(
                at.check_requested(Path::new(path), false),
                Ok(()),
                "{path} with protection off"
            );
        }
        for path in [
            "/runtime",
            "/root-notes",
            "/run-notes",
            "/swapfile-notes",
            "/swap.img-notes",
            "/home/other-notes",
            "/home/third",
            "/home/user",
        ] {
            assert_eq!(classify(path, &at), None, "{path}");
            assert_eq!(at.check_requested(Path::new(path), true), Ok(()), "{path}");
        }
        let mine = home.join("my-file");
        assert_eq!(classify_target(&mine, &at), None);
        assert_eq!(at.check_requested(&mine, true), Ok(()));
    }

    /// What the users folder adds to the Linux system folders.
    fn users_folders(users: &Path, home: &Path) -> Vec<PathBuf> {
        let mut found = linux_system_paths(users, Vec::new(), home).expect("list the users");
        found.drain(..LINUX_SYSTEM_PATHS.len());
        found.sort();
        found
    }

    #[test]
    fn every_folder_in_the_users_folder_but_this_home_is_protected() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = resolve(directory.path()).expect("resolve");
        let users = root.join("home");
        let [me, other, domain] = ["me", "other", "example.com"].map(|name| users.join(name));
        for path in [&me, &other, &domain.join("someone")] {
            std::fs::create_dir_all(path).expect("create folder");
        }
        assert_eq!(users_folders(&users, &me), [domain.clone(), other.clone()]);
        // Under sudo the home is root's, so the invoking user's folder is
        // another account's.
        assert_eq!(
            users_folders(&users, &root.join("root")),
            [domain.clone(), me.clone(), other.clone()]
        );
    }

    /// Image-based systems link `/home` to `/var/home`; the account database
    /// may name the home either way.
    #[cfg(unix)]
    #[test]
    fn a_linked_users_folder_keeps_this_home_usable() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = resolve(directory.path()).expect("resolve");
        let real = root.join("var-home");
        for name in ["me", "other"] {
            std::fs::create_dir_all(real.join(name)).expect("create folder");
        }
        let link = root.join("home");
        std::os::unix::fs::symlink(&real, &link).expect("link the users folder");
        for home in [link.join("me"), real.join("me")] {
            assert_eq!(users_folders(&link, &home), [real.join("other")]);
        }
    }

    /// Takes away the right to list `folder`, but not to pass through it, as
    /// mode 0711 does for other accounts. None when the runner lists it all
    /// the same, which root does.
    #[cfg(unix)]
    fn unlistable<T>(folder: &Path, run: impl FnOnce() -> T) -> Option<T> {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode))
                .expect("set permissions")
        };
        mode(0o111);
        let result = std::fs::read_dir(folder).is_err().then(run);
        mode(0o755);
        if result.is_none() {
            eprintln!("skipped: this account lists a folder without read permission");
        }
        result
    }

    /// The check deletion applies to `path`, on the identities of the folders
    /// passed to reach it. The handle adapter itself lists those folders.
    #[cfg(unix)]
    fn decide(at: &ProtectedLocations, path: &Path, protect: bool) -> Result<(), FailureReason> {
        at.check_requested(path, protect)?;
        let identity = |path: &Path| identity_of(path).expect("identity");
        let mut ancestors: Vec<Identity> = path.ancestors().skip(1).map(identity).collect();
        ancestors.reverse();
        let place = at.enter(&ancestors)?;
        at.check_root(place, identity(path), path, false, protect, false)
            .map(|_| ())
    }

    /// A users folder with this home and another one, also reached by a link.
    #[cfg(unix)]
    fn users_with_two_homes() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = resolve(directory.path()).expect("resolve");
        let users = root.join("var-home");
        for name in ["me", "other"] {
            std::fs::create_dir_all(users.join(name)).expect("create folder");
            std::fs::write(users.join(name).join("file"), b"x").expect("write file");
        }
        let link = root.join("home");
        std::os::unix::fs::symlink(&users, &link).expect("link the users folder");
        (directory, users, link)
    }

    #[cfg(unix)]
    #[test]
    fn an_unlistable_users_folder_is_protected_but_for_this_home() {
        let (_directory, users, link) = users_with_two_homes();
        for (listed, home) in [(&users, &users), (&link, &users), (&link, &link)] {
            let home = home.join("me");
            unlistable(&users, || {
                assert_eq!(users_folders(listed, &home), std::slice::from_ref(listed));
                let at = ProtectedLocations::from_paths(
                    users_folders(listed, &home),
                    Some(home.clone()),
                    Vec::new(),
                    Vec::new(),
                )
                .and_then(|at| at.record(Vec::new(), &[], &identity_of))
                .expect("record the locations");
                assert_eq!(decide(&at, &home.join("file"), true), Ok(()));
                for refused in [users.join("other"), users.join("other").join("file")] {
                    assert_eq!(
                        decide(&at, &refused, true),
                        Err(FailureReason::ProtectedSystem),
                        "{}",
                        refused.display()
                    );
                    assert_eq!(decide(&at, &refused, false), Ok(()));
                }
            });
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_home_on_a_dead_mount_keeps_its_name_protected() {
        let home = Path::new("/no-such-users/gone");
        for code in [libc::ENOTCONN, libc::ESTALE] {
            let dead = || io::Error::from_raw_os_error(code);
            assert_eq!(
                resolve_system_with(home, |_| Err(dead())).expect("the reported path is kept"),
                home
            );
            let fails = |path: &Path| -> io::Result<Identity> {
                if path.starts_with(home) {
                    Err(dead())
                } else {
                    Err(io::ErrorKind::NotFound.into())
                }
            };
            let at = ProtectedLocations {
                system: vec![home.to_path_buf()],
                ..ProtectedLocations::default()
            }
            .record(Vec::new(), &[], &fails)
            .expect("the home is kept by name");
            assert_eq!(classify_target(&home.join("x"), &at), SYSTEM);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_unlistable_macos_users_folder_leaves_the_shared_folder_usable() {
        let (_directory, users, _link) = users_with_two_homes();
        let shared = users.join("Shared");
        std::fs::create_dir(&shared).expect("create folder");
        std::fs::write(shared.join("file"), b"x").expect("write file");
        let home = users.join("me");
        unlistable(&users, || {
            let system = macos_system_paths(&users, &home).expect("macOS system paths");
            let at = ProtectedLocations {
                shared: vec![shared.clone()],
                ..ProtectedLocations::from_paths(system, Some(home.clone()), Vec::new(), Vec::new())
                    .expect("fake locations")
            }
            .record(Vec::new(), &[], &identity_of)
            .expect("record the locations");
            for allowed in [&shared, &shared.join("file"), &home.join("file")] {
                assert_eq!(decide(&at, allowed, true), Ok(()), "{}", allowed.display());
            }
            assert_eq!(
                decide(&at, &users.join("other").join("file"), true),
                Err(FailureReason::ProtectedSystem)
            );
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_detects_the_system_locations_and_other_accounts_homes() {
        let at = ProtectedLocations::detect().expect("detect protected locations");
        let home = account_home().expect("home");
        for path in LINUX_SYSTEM_PATHS {
            let path = Path::new(path);
            assert!(
                is_protected(classify_target(path, &at)),
                "{}",
                path.display()
            );
            assert!(
                at.check_requested(path, true).is_err(),
                "{} with protection on",
                path.display()
            );
            assert_eq!(
                at.check_requested(path, false),
                Ok(()),
                "{} with protection off",
                path.display()
            );
            let near = PathBuf::from(format!("{}-notes", path.display()));
            assert_eq!(classify_target(&near, &at), None, "{}", near.display());
            assert_eq!(at.check_requested(&near, true), Ok(()));
        }
        let inside_run = Path::new("/run/knockknock-probe");
        assert_eq!(classify_target(inside_run, &at), SYSTEM);
        assert_eq!(
            at.check_requested(inside_run, true),
            Err(FailureReason::ProtectedSystem)
        );
        let mine = home.join("my-file");
        assert_eq!(classify_target(&mine, &at), None);
        assert_eq!(at.check_requested(&mine, true), Ok(()));

        for entry in std::fs::read_dir("/home").expect("list /home") {
            let other = entry.expect("entry of /home").path();
            if other != home && other.is_dir() && !other.is_symlink() {
                assert!(
                    at.check_requested(&other, true).is_err(),
                    "{}",
                    other.display()
                );
            }
        }
        let others = other_homes(&home, account_database_homes().expect("account database"));
        assert!(
            !others.is_empty(),
            "the account database has other accounts"
        );
        for other in others {
            assert!(
                is_protected(classify_target(&other, &at)),
                "{}",
                other.display()
            );
            assert!(
                at.check_requested(&other, true).is_err(),
                "{} with protection on",
                other.display()
            );
            assert_eq!(
                at.check_requested(&other, false),
                Ok(()),
                "{} with protection off",
                other.display()
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_detects_other_account_folders_cores_and_volumes() {
        let at = ProtectedLocations::detect().expect("detect protected locations");
        let home = account_home().expect("home");
        for path in MACOS_SYSTEM_PATHS {
            assert!(is_protected(classify(path, &at)), "{path}");
            assert!(
                at.check_requested(Path::new(path), true).is_err(),
                "{path} with protection on"
            );
            assert_eq!(
                at.check_requested(Path::new(path), false),
                Ok(()),
                "{path} with protection off"
            );
            let near = PathBuf::from(format!("{path}-notes"));
            assert_eq!(classify_target(&near, &at), None, "{}", near.display());
            assert_eq!(at.check_requested(&near, true), Ok(()));
        }
        let mine = home.join("my-file");
        assert_eq!(classify_target(&mine, &at), None);
        assert_eq!(at.check_requested(&mine, true), Ok(()));
        let shared = Path::new("/Users/Shared/shared-file");
        assert_eq!(classify_target(shared, &at), None);
        assert_eq!(at.check_requested(shared, true), Ok(()));
        let others = account_folders(Path::new("/Users"), &home, Path::new("/Users/Shared"))
            .expect("other account folders");
        for other in others {
            assert_eq!(classify_target(&other, &at), SYSTEM, "{}", other.display());
            assert_eq!(
                at.check_requested(&other, true),
                Err(FailureReason::ProtectedSystem),
                "{} with protection on",
                other.display()
            );
            assert_eq!(at.check_requested(&other, false), Ok(()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn fuseblk_is_local_and_other_fuse_filesystems_are_network() {
        let table = b"36 35 98:0 / /mnt/ntfs rw - fuseblk /dev/sdb1 rw\n\
37 35 98:1 / /mnt/ssh rw - fuse.sshfs sshfs rw\n\
38 35 0:45 / /mnt/nfs rw - nfs4 server:/ rw\n\
39 35 98:2 / /mnt/disk rw - ext4 /dev/sdc rw\n";
        let points = mount_points_of(&parse_mountinfo(table).expect("mount table"));
        for (point, network) in [
            ("/mnt/ntfs", false),
            ("/mnt/ssh", true),
            ("/mnt/nfs", true),
            ("/mnt/disk", false),
        ] {
            let found = points
                .iter()
                .find(|(path, _)| path == Path::new(point))
                .unwrap_or_else(|| panic!("{point} is in the table"));
            assert_eq!(found.1, network, "{point}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_the_filesystem_type_of_a_mount_by_id() {
        let table = b"36 35 98:0 / /mnt/ntfs rw - fuseblk /dev/sdb1 rw\n\
37 35 98:1 / /mnt/ssh rw,noatime shared:1 - fuse.sshfs sshfs rw\n\
38 35 0:45 / /mnt/nfs rw - nfs4 server:/ rw\n";
        assert_eq!(filesystem_of_mount(table, 36).as_deref(), Some("fuseblk"));
        assert_eq!(
            filesystem_of_mount(table, 37).as_deref(),
            Some("fuse.sshfs")
        );
        assert_eq!(filesystem_of_mount(table, 38).as_deref(), Some("nfs4"));
        assert_eq!(filesystem_of_mount(table, 99), None);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_every_network_filesystem_type() {
        for kind in [
            "nfs",
            "nfs4",
            "cifs",
            "smb",
            "smb2",
            "smb3",
            "smbfs",
            "ceph",
            "9p",
            "afs",
            "coda",
            "ncp",
            "ncpfs",
            "virtiofs",
            "vboxsf",
            "lustre",
            "beegfs",
            "gpfs",
            "pvfs2",
            "fuse",
            "fuse.sshfs",
        ] {
            assert!(is_network_filesystem(kind), "{kind}");
        }
        for kind in ["ext4", "xfs", "btrfs", "fuseblk", "vfat"] {
            assert!(!is_network_filesystem(kind), "{kind}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_escaped_mount_points_and_refuses_a_broken_table() {
        let table =
            b"36 35 98:0 /sub\\040dir /mnt/a\\011b\\134c rw,noatime master:1 - ext4 /dev/root rw\n";
        assert_eq!(
            parse_mountinfo(table),
            Some(vec![Mount {
                id: 36,
                device: "98:0".to_string(),
                root: PathBuf::from("/sub dir"),
                point: PathBuf::from("/mnt/a\tb\\c"),
                filesystem: "ext4".to_string(),
            }])
        );
        assert_eq!(parse_mountinfo(b"36 35 98:0 / /mnt rw\n"), None);
    }

    #[test]
    fn macos_system_paths_keep_other_user_folders_cores_and_volumes_protected() {
        // macOS temp dirs live under /private/var, which is a protected
        // system path: a home below it would make the home rule win there.
        #[cfg(target_os = "macos")]
        let directory = tempfile::Builder::new()
            .tempdir_in("/private/tmp")
            .expect("temporary directory");
        #[cfg(not(target_os = "macos"))]
        let directory = tempfile::tempdir().expect("temporary directory");
        let users = directory.path();
        let home = users.join("me");
        let shared = users.join("Shared");
        let other = users.join("other");
        for path in [&home, &shared, &other] {
            std::fs::create_dir_all(path).expect("create folder");
        }
        std::fs::write(shared.join("shared-file"), b"x").expect("write file");
        let system = macos_system_paths(users, &home).expect("macOS system paths");
        assert_eq!(
            system,
            [
                PathBuf::from("/private/etc"),
                PathBuf::from("/private/var"),
                PathBuf::from("/cores"),
                PathBuf::from("/Volumes"),
                PathBuf::from("/nix"),
                other.clone(),
            ]
        );
        let at = ProtectedLocations::from_paths(system, Some(home.clone()), Vec::new(), Vec::new())
            .expect("fake locations");

        for path in ["/private/etc", "/private/var", "/cores", "/Volumes", "/nix"] {
            assert_eq!(classify(path, &at), SYSTEM, "{path}");
            assert_eq!(
                at.check_requested(Path::new(path), true),
                Err(FailureReason::ProtectedSystem),
                "{path} with protection on"
            );
            assert_eq!(
                at.check_requested(Path::new(path), false),
                Ok(()),
                "{path} with protection off"
            );
            let near = format!("{path}-notes");
            assert_eq!(classify(&near, &at), None, "{near}");
            assert_eq!(at.check_requested(Path::new(&near), true), Ok(()));
        }
        let other_file = other.join("file");
        assert_eq!(classify_target(&other_file, &at), SYSTEM);
        assert_eq!(
            at.check_requested(&other_file, true),
            Err(FailureReason::ProtectedSystem)
        );
        assert_eq!(at.check_requested(&other_file, false), Ok(()));
        // This account's home and the shared folder stay deletable.
        for allowed in [home.join("file"), shared.join("shared-file")] {
            assert_eq!(classify_target(&allowed, &at), None);
            assert_eq!(at.check_requested(&allowed, true), Ok(()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_volume_mounted_below_a_media_folder_keeps_its_content() {
        let mounts = vec![
            mount("8:1", "/", "/"),
            mount("0:45", "/", "/run"),
            mount("8:17", "/", "/run/media/u/usb"),
            mount("8:18", "/", "/Volumes/USB"),
        ];
        let mount_roots: Vec<PathBuf> = mounts.iter().map(|mount| mount.point.clone()).collect();
        let files: &[(&str, u128)] = &[
            ("/", 1),
            ("/run", 2),
            ("/run/media", 3),
            ("/run/media/u", 4),
            ("/run/media/u/usb", 5),
            ("/run/media/u/usb/movie", 6),
            ("/run/systemd", 7),
            ("/Volumes", 8),
            ("/Volumes/USB", 9),
            ("/Volumes/USB/movie", 10),
        ];
        let at = ProtectedLocations {
            system: paths(&["/run", "/Volumes"]),
            mount_roots,
            home: vec![PathBuf::from("/home/u")],
            ..ProtectedLocations::default()
        }
        .record(mounts, &[], &identities(files))
        .expect("record fake mounts");

        // The mount point of the disk stays protected; its content does not.
        for path in ["/run/media/u/usb", "/Volumes/USB"] {
            assert_eq!(classify(path, &at), MOUNT_ROOT, "{path}");
            assert_eq!(
                at.check_requested(Path::new(path), true),
                Err(FailureReason::ProtectedMountRoot),
                "{path} with protection on"
            );
            assert_eq!(at.check_requested(Path::new(path), false), Ok(()));
        }
        for path in ["/run/media/u/usb/movie", "/Volumes/USB/movie"] {
            assert_eq!(classify(path, &at), None, "{path}");
            assert_eq!(
                at.check_requested(Path::new(path), true),
                Ok(()),
                "{path} with protection on"
            );
        }
        // The media folder itself and what is on its filesystem stay protected.
        for path in ["/run/systemd", "/run/media", "/run/media/u", "/Volumes"] {
            assert_eq!(classify(path, &at), SYSTEM, "{path}");
            assert_eq!(
                at.check_requested(Path::new(path), true),
                Err(FailureReason::ProtectedSystem),
                "{path} with protection on"
            );
            assert_eq!(
                at.check_requested(Path::new(path), false),
                Ok(()),
                "{path} with protection off"
            );
        }
        for near in ["/run-notes", "/Volumes-notes"] {
            assert_eq!(classify(near, &at), None, "{near}");
            assert_eq!(at.check_requested(Path::new(near), true), Ok(()));
        }

        // Entering the disk leaves the system folder by identity too.
        let usb = at
            .enter(&[(1, 1), (1, 2), (1, 3), (1, 4), (1, 5)])
            .expect("enter the disk");
        assert!(!usb.in_system);
        assert!(check_item(
            &at,
            usb,
            (1, 6),
            Path::new("/run/media/u/usb/movie"),
            false,
            true
        )
        .is_ok());
        let volumes = at.enter(&[(1, 1), (1, 8), (1, 9)]).expect("enter the disk");
        assert!(!volumes.in_system);
        assert!(check_item(
            &at,
            volumes,
            (1, 10),
            Path::new("/Volumes/USB/movie"),
            false,
            true
        )
        .is_ok());
        let run = at.enter(&[(1, 1), (1, 2)]).expect("enter /run");
        assert!(run.in_system);
        assert_eq!(
            check_item(&at, run, (1, 7), Path::new("/run/systemd"), false, true),
            Err(FailureReason::ProtectedSystem)
        );
        let parent = at
            .enter(&[(1, 1), (1, 2), (1, 3), (1, 4)])
            .expect("parent of the disk");
        assert_eq!(
            check_item(
                &at,
                parent,
                (1, 5),
                Path::new("/run/media/u/usb"),
                false,
                true
            ),
            Err(FailureReason::ProtectedMountRoot)
        );
        assert!(check_item(
            &at,
            parent,
            (1, 5),
            Path::new("/run/media/u/usb"),
            false,
            false
        )
        .is_ok());
    }
}
