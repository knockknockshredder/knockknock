//! `--demo <folder>`: the app uses that folder as its data folder and fills it
//! with files and presets of its own, so that checks and screenshots never read
//! the user's browsers, Trash or files. Only built with the `driver` feature.
//!
//! The folder also stands in for the computer: the browsers and the Trash are
//! folders inside it, and nothing outside it is deleted.
//!
//! With `--start <screen>` it opens one of the screens before the presets
//! instead, from a folder of that screen's own inside the demo folder.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::core::computer::{Browser, Computer, Profile, Running};
use crate::core::pin::{NoPinConfirmed, Pin, Protection};
use crate::core::scan::{ListedBin, ListedEntry};
use crate::core::vault::{Item, Mode, PathKind, PresetStore};
use crate::core::DataDir;
use crate::ui::session::{self, Failure, Gate, Session};

/// Rows of the preset the frame times are measured with, as before.
const LARGE: u64 = 100_000;
/// Made when the files are complete.
const DONE: &str = "files.done";

pub fn folder(mut args: impl Iterator<Item = OsString>) -> Option<PathBuf> {
    args.find(|arg| arg == "--demo")?;
    args.next().map(PathBuf::from)
}

pub fn screen(mut args: impl Iterator<Item = OsString>) -> Option<String> {
    args.find(|arg| arg == "--start")?;
    args.next()?.into_string().ok()
}

/// The PIN of the demo folders that have one.
const PIN: &str = "123456";
const SCREENS: &str = "first, locked, wait, list, damaged, unreadable or running";

/// The core as `screen` finds it, set up afresh at every start.
pub fn start_on(folder: &Path, screen: &str) -> Result<Result<Session, Failure>, String> {
    let io = |error: io::Error| error.to_string();
    if screen == "running" {
        return Ok(Err(Failure::AlreadyRunning));
    }
    let folder = folder.join(format!("start-{screen}"));
    let folder = std::path::absolute(folder).map_err(io)?;
    fs::create_dir_all(&folder).map_err(io)?;
    // Only what an earlier start of this screen may have left.
    for name in ["pin.json", "pin_enabled", "lockout.json", "vault.json"] {
        let path = folder.join(name);
        if path.is_dir() {
            fs::remove_dir(path).map_err(io)?;
        } else if path.exists() {
            fs::remove_file(path).map_err(io)?;
        }
    }
    let computer = Computer::standing_in(&folder, Vec::new(), Vec::new()).map_err(io)?;
    let dir = DataDir::new(&folder);
    let pin = |digits: &str| Pin::new(digits.to_owned()).map_err(|error| error.to_string());
    match screen {
        "first" => {}
        "locked" | "wait" | "list" | "damaged" => {
            let session = Session::on(dir.clone(), computer.clone());
            session
                .presets
                .turn_on(pin(PIN)?)
                .map_err(|error| error.to_string())?;
            let (_, unsaved) = session
                .presets
                .create("Sources")
                .map_err(|error| error.to_string())?;
            unsaved.save().map_err(|error| error.to_string())?;
            match screen {
                // As many wrong tries as start the first wait.
                "wait" => {
                    for _ in 0..5 {
                        let _ = session.pins.authorize(Some(&pin("000000")?));
                    }
                }
                "list" => {
                    fs::remove_file(folder.join("pin.json")).map_err(io)?;
                    fs::remove_file(folder.join("pin_enabled")).map_err(io)?;
                }
                "damaged" => fs::write(folder.join("pin.json"), "damaged").map_err(io)?,
                _ => {}
            }
        }
        // A folder where the file should be cannot be read.
        "unreadable" => fs::create_dir(folder.join("pin.json")).map_err(io)?,
        _ => return Err(format!("--start takes {SCREENS}")),
    }
    Ok(Ok(Session::on(dir, computer)))
}

pub struct Demo {
    pub session: Session,
    /// The items of the large preset. No files stand behind them: the
    /// self-check gives their counts itself.
    pub large: Vec<Item>,
}

impl Demo {
    pub fn prepare(folder: &Path) -> Result<Self, String> {
        let io = |error: io::Error| error.to_string();
        fs::create_dir_all(folder).map_err(io)?;
        // Deletion refuses links above an item, and macOS has some.
        let folder = if cfg!(unix) {
            fs::canonicalize(folder).map_err(io)?
        } else {
            std::path::absolute(folder).map_err(io)?
        };
        let files = folder.join("files");
        if !folder.join(DONE).exists() {
            generate(&files).map_err(io)?;
            fs::write(folder.join(DONE), "").map_err(io)?;
        }
        lock_folder(&files.join("Documents").join("Drafts").join("sealed")).map_err(io)?;

        let computer = computer(&folder).map_err(io)?;
        let session = Session::on(DataDir::new(&folder), computer);
        // `--with-pin` protects a new folder, to try deleting and Stop with it.
        let protect = std::env::args_os().any(|arg| arg == "--with-pin")
            && matches!(session.pins.protection(), Ok(Protection::NeverChosen));
        if protect {
            let pin = Pin::new(PIN.to_owned()).map_err(|error| error.to_string())?;
            session
                .presets
                .turn_on(pin)
                .map_err(|error| error.to_string())?;
        } else {
            open(&session)?;
        }
        if protect || session.presets.mode() == Mode::MemoryOnly {
            fill(&session.presets, &files)?;
        }
        let large = (0..LARGE)
            .map(|i| {
                let path = files.join("Large").join(format!("file-{i:06}.txt"));
                item(&path, PathKind::File)
            })
            .collect();
        Ok(Self { session, large })
    }
}

/// Opens the folder without a PIN, choosing that the first time. A folder with
/// a PIN is left alone and shows the PIN screen.
fn open(session: &Session) -> Result<(), String> {
    match session.pins.protection() {
        Ok(Protection::NeverChosen) => session
            .presets
            .start_without_pin(NoPinConfirmed)
            .map_err(|error| error.to_string()),
        Ok(_) => match session::gate(&session.pins, &session.presets) {
            Gate::Failed(failure) => Err(failure.text().to_owned()),
            _ => Ok(()),
        },
        Err(error) => Err(error.to_string()),
    }
}

fn item(path: &Path, kind: PathKind) -> Item {
    Item::Path {
        path: path.to_string_lossy().into_owned(),
        kind,
    }
}

fn write(path: &Path, bytes: u64) -> io::Result<()> {
    let mut file = File::create(path)?;
    io::copy(&mut io::Read::take(io::repeat(b'0'), bytes), &mut file)?;
    file.flush()
}

/// Folders of the design's presets: name, extension, number of files.
const FOLDERS: [(&str, &str, u64); 7] = [
    ("Documents/Interviews", "m4a", 120),
    ("Documents/Court documents", "pdf", 70),
    ("Documents/Mail archive", "eml", 60),
    ("Documents/Drafts", "docx", 24),
    ("Documents/Chat export", "html", 80),
    ("Pictures/Photos", "jpg", 90),
    ("Downloads/Forms", "pdf", 30),
];

const NAMES: [&str; 8] = [
    "meeting",
    "contact",
    "transcript",
    "invoice",
    "route",
    "statement",
    "notes",
    "letter",
];
const EXTENSIONS: [&str; 5] = ["docx", "xlsx", "txt", "pdf", "jpg"];
const LOOSE_DIRS: [&str; 3] = ["Desktop", "Downloads", "Documents"];
const LOOSE: u64 = 200;

fn loose(files: &Path, i: u64) -> PathBuf {
    let name = NAMES[(i % 8) as usize];
    let extension = EXTENSIONS[((i / 3) % 5) as usize];
    files
        .join(LOOSE_DIRS[(i % 3) as usize])
        .join(format!("{name}-{}.{extension}", 100 + i))
}

/// Some hundred files of a few KB each.
fn generate(files: &Path) -> io::Result<()> {
    for (folder, extension, count) in FOLDERS {
        let folder = files.join(folder);
        fs::create_dir_all(&folder)?;
        for i in 0..count {
            write(
                &folder.join(format!("{i:04}.{extension}")),
                2_000 + (i * 977) % 30_000,
            )?;
        }
    }
    let sealed = files.join("Documents/Drafts/sealed");
    fs::create_dir_all(&sealed)?;
    write(&sealed.join("sealed.txt"), 100)?;
    for dir in LOOSE_DIRS {
        fs::create_dir_all(files.join(dir))?;
    }
    for i in 0..LOOSE {
        write(&loose(files, i), 1_000 + (i * 7_919) % 90_000)?;
    }
    Ok(())
}

/// Makes a folder unreadable for this run of the app, so that its parent is
/// shown as partly unreadable.
#[cfg(windows)]
fn lock_folder(folder: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    /// Asked of Windows to open a folder.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let held = File::options()
        .read(true)
        .share_mode(0)
        .custom_flags(BACKUP_SEMANTICS)
        .open(folder)?;
    // Open without sharing until the process ends.
    std::mem::forget(held);
    Ok(())
}

#[cfg(unix)]
fn lock_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o000))
}

/// Browsers and profiles of the design: browser, profile folder, running,
/// cached files.
const PROFILES: [(&str, &str, Running, u64); 4] = [
    ("chrome", "Chrome/Default", Running::Open, 400),
    ("chrome", "Chrome/Profile 1", Running::Closed, 60),
    ("firefox", "Firefox/default-release", Running::Closed, 140),
    ("edge", "Edge/Default", Running::Unknown, 30),
];
const BINNED: u64 = 60;

/// The browsers and the Trash of the demo, as folders inside it.
fn computer(folder: &Path) -> io::Result<Computer> {
    let mut browsers: Vec<Browser> = Vec::new();
    for (id, name, running, cached) in PROFILES {
        let path = folder.join("browsers").join(name);
        let cache = path.join("Cache");
        fs::create_dir_all(&cache)?;
        for i in 0..cached {
            write(
                &cache.join(format!("f_{i:06x}")),
                1_000 + (i * 977) % 30_000,
            )?;
        }
        for (file, bytes) in [
            ("Cookies", 180_000),
            ("History", 900_000),
            ("Login Data", 40_000),
            ("Preferences", 2_000),
        ] {
            write(&path.join(file), bytes)?;
        }
        let profile = Profile { path, running };
        match browsers.iter_mut().find(|browser| browser.id == id) {
            Some(browser) => browser.profiles.push(profile),
            None => browsers.push(Browser {
                id: id.to_owned(),
                profiles: vec![profile],
            }),
        }
    }
    let bin = folder.join("bin");
    fs::create_dir_all(&bin)?;
    let entries = (0..BINNED)
        .map(|i| {
            let name = NAMES[(i % 8) as usize];
            let extension = EXTENSIONS[((i / 3) % 5) as usize];
            let stored = bin.join(format!("{name}-{}.{extension}", 500 + i));
            let bytes = 3_000 + (i * 7_919) % 200_000;
            write(&stored, bytes)?;
            Ok(ListedEntry {
                id: i.to_string(),
                stored,
                record: None,
                folder: false,
                bytes,
                unreadable: 0,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let bins = vec![ListedBin {
        drive: "Demo".to_owned(),
        error: None,
        entries,
    }];
    Computer::standing_in(folder, browsers, bins)
}

/// The presets of the design, without what the demo cannot make.
fn fill(store: &PresetStore, files: &Path) -> Result<(), String> {
    let folder = |path: &str| item(&files.join(path), PathKind::Directory);
    let mut sources = vec![
        folder("Documents/Interviews"),
        folder("Pictures/Photos"),
        folder("Documents/Court documents"),
        folder("Documents/Mail archive"),
        folder("Documents/Drafts"),
        folder("Documents/Old backup"),
    ];
    sources.extend((0..LOOSE).map(|i| item(&loose(files, i), PathKind::File)));
    let presets = [
        ("Sources", sources),
        (
            "Archive",
            vec![
                folder("Documents/Mail archive"),
                folder("Documents/Court documents"),
            ],
        ),
        (
            "Travel laptop",
            vec![
                folder("Downloads/Forms"),
                folder("Documents/Chat export"),
                item(&files.join("Desktop/passport.pdf"), PathKind::File),
            ],
        ),
    ];
    for (name, items) in presets {
        if store.presets().iter().any(|preset| preset.name == name) {
            continue;
        }
        let (id, unsaved) = store.create(name).map_err(|error| error.to_string())?;
        let _ = store.add(&id, items).map_err(|error| error.to_string())?;
        // Writes the list as it is now. Without a PIN there is nothing to write.
        unsaved.save().map_err(|error| error.to_string())?;
    }
    Ok(())
}
