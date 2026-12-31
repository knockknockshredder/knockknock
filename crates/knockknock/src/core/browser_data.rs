//! Which browsers a chosen file or folder concerns: those whose data it holds
//! or lies in. Such a thing is deleted only while they are closed, like a
//! profile.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use knockknock_engine::browser::paths::{
    browser_by_id, find_browser_profiles, get_browser_base_paths, BROWSER_PATHS,
};

/// The data folders of a browser.
pub(in crate::core) type DataFolders = Box<dyn Fn(&str) -> Vec<PathBuf> + Send + Sync>;

pub(in crate::core) fn system_folders(browser_id: &str) -> Vec<PathBuf> {
    browser_by_id(browser_id).map_or_else(Vec::new, get_browser_base_paths)
}

/// A browser with data on this computer.
#[derive(Debug, Clone)]
pub(in crate::core) struct BrowserData {
    pub id: &'static str,
    pub name: &'static str,
    /// Its data folders and the profiles detected in them, spelled as the engine
    /// knows them: what its closed check and its closing look at.
    pub paths: Vec<PathBuf>,
    /// The data folders as they really are.
    real: Vec<Vec<OsString>>,
}

/// The browsers that have data here.
pub(in crate::core) struct Browsers(Vec<BrowserData>);

impl Browsers {
    pub fn find(folders: &dyn Fn(&str) -> Vec<PathBuf>) -> Self {
        let found = BROWSER_PATHS.iter().filter_map(|browser| {
            // A folder that cannot be looked at counts as there.
            let there: Vec<PathBuf> = folders(browser.id)
                .into_iter()
                .filter(|folder| {
                    !std::fs::symlink_metadata(folder)
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                })
                .collect();
            if there.is_empty() {
                return None;
            }
            let real = there.iter().map(|folder| key(&real_path(folder))).collect();
            let mut paths = Vec::new();
            for folder in there {
                let profiles = find_browser_profiles(&folder, browser);
                paths.push(folder);
                for profile in profiles {
                    if !paths.contains(&profile) {
                        paths.push(profile);
                    }
                }
            }
            Some(BrowserData {
                id: browser.id,
                name: browser.name,
                paths,
                real,
            })
        });
        Self(found.collect())
    }

    /// Those whose data deleting `path` would take, all of it or a part. A link
    /// at `path` is not followed: deleting it leaves what it points to.
    pub fn concerned_by(&self, path: &Path) -> Vec<&BrowserData> {
        if self.0.is_empty() {
            return Vec::new();
        }
        let chosen = key(&real_item(path));
        self.0
            .iter()
            .filter(|browser| {
                browser
                    .real
                    .iter()
                    .any(|data| chosen.starts_with(data) || data.starts_with(&chosen))
            })
            .collect()
    }
}

/// Whether `inner` lies below `outer`.
pub(in crate::core) fn lies_below(inner: &str, outer: &str) -> bool {
    let inner = key(&real_item(Path::new(inner)));
    let outer = key(&real_item(Path::new(outer)));
    inner.len() > outer.len() && inner.starts_with(&outer)
}

/// Where `path` really is, itself not followed if it is a link.
fn real_item(path: &Path) -> PathBuf {
    let link = std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| knockknock_engine::browser::paths::is_link_metadata(&metadata));
    match (link, path.parent(), path.file_name()) {
        (true, Some(parent), Some(name)) => real_path(parent).join(name),
        _ => real_path(path),
    }
}

/// `path` with the links in it resolved, as far as it can be.
fn real_path(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let (Ok(real), Ok(rest)) = (ancestor.canonicalize(), path.strip_prefix(ancestor)) {
            return real.join(rest);
        }
    }
    path.to_path_buf()
}

/// The parts of a path as the engine compares them: Windows and macOS file
/// systems usually ignore case.
fn key(path: &Path) -> Vec<OsString> {
    path.components()
        .map(|component| {
            let part = component.as_os_str();
            if cfg!(any(windows, target_os = "macos")) {
                part.to_string_lossy().to_lowercase().into()
            } else {
                part.to_os_string()
            }
        })
        .collect()
}
