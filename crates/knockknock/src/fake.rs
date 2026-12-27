//! Made-up data from the approved design. It stands in for the application core,
//! which replaces this module; nothing here reads or changes a file except to
//! learn whether a dropped path is a folder.

use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Browser {
    Chrome,
    Firefox,
    Edge,
    Brave,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Profile(Browser),
    Bin,
    Folder,
    File,
}

/// How the fake run ends for an item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Overwritten,
    NotDeleted,
    MayBeRecoverable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Note {
    WillClose,
    ReadOnly,
    MayStayRecoverable,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: Kind,
    pub name: String,
    pub place: String,
    pub files: u64,
    /// Total size; `None` when nothing measured it.
    pub bytes: Option<u64>,
    pub note: Option<Note>,
    pub outcome: Outcome,
    /// Extension of the made-up files inside a folder.
    ext: &'static str,
    /// Lower-case name and place, so typing in Find does not allocate per item.
    haystack: String,
}

impl Item {
    fn new(kind: Kind, name: &str, place: &str, files: u64, megabytes: f64) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            place: place.to_owned(),
            files,
            bytes: Some((megabytes * 1e6) as u64),
            note: None,
            outcome: Outcome::Overwritten,
            ext: "docx",
            haystack: format!("{name} {place}").to_lowercase(),
        }
    }

    fn ext(mut self, ext: &'static str) -> Self {
        self.ext = ext;
        self
    }

    fn note(mut self, note: Note) -> Self {
        self.note = Some(note);
        self
    }

    fn outcome(mut self, outcome: Outcome) -> Self {
        self.outcome = outcome;
        self
    }

    /// The same thing in two presets has the same key and is counted once.
    pub fn key(&self) -> (&str, &str) {
        (&self.place, &self.name)
    }

    pub fn matches(&self, query: &str) -> bool {
        self.haystack.contains(query)
    }

    pub fn has_children(&self) -> bool {
        self.kind != Kind::File
    }

    /// Name of the made-up file number `k` inside this item.
    pub fn child_name(&self, k: u64) -> String {
        if matches!(self.kind, Kind::Profile(_)) {
            return format!("Cache\\f_{:06x}", k + 4096);
        }
        let stem = self.name.split(',').next().unwrap_or_default();
        format!(
            "{}-{:04}.{}",
            stem.to_lowercase().replace(' ', "-"),
            k + 1,
            self.ext
        )
    }

    /// Full made-up path of file number `k`, as the log shows it.
    pub fn path_of(&self, k: u64) -> String {
        match self.kind {
            Kind::File => join(&self.place, &self.name),
            Kind::Profile(_) | Kind::Bin => format!("{}\\{}", self.name, self.child_name(k)),
            Kind::Folder => format!("{}\\{}", join(&self.place, &self.name), self.child_name(k)),
        }
    }
}

fn join(place: &str, name: &str) -> String {
    if place.ends_with('\\') {
        format!("{place}{name}")
    } else {
        format!("{place}\\{name}")
    }
}

#[derive(Clone, Debug)]
pub struct Preset {
    pub name: String,
    pub items: Vec<Item>,
}

const HOME: &str = "C:\\Users\\anna\\";

fn home(dir: &str) -> String {
    format!("{HOME}{dir}")
}

fn profiles() -> [Item; 5] {
    let profile = |browser, name, files, mb| {
        Item::new(Kind::Profile(browser), name, "Browser profile", files, mb)
    };
    [
        profile(Browser::Chrome, "Google Chrome, Default", 1840, 1900.).note(Note::WillClose),
        profile(Browser::Chrome, "Google Chrome, Work", 1212, 1229.).note(Note::WillClose),
        profile(Browser::Firefox, "Mozilla Firefox", 640, 986.),
        profile(Browser::Edge, "Microsoft Edge", 905, 612.),
        profile(Browser::Brave, "Brave", 388, 274.),
    ]
}

fn recycle_bin() -> Item {
    Item::new(Kind::Bin, "Recycle Bin", "C: and E:", 37, 480.)
}

/// `count` separate files with repeating but varied names, sizes and folders.
fn loose_files(count: u64) -> impl Iterator<Item = Item> {
    const NAMES: [&str; 10] = [
        "meeting",
        "contact",
        "transcript",
        "invoice",
        "scan",
        "route",
        "statement",
        "notes",
        "letter",
        "ledger",
    ];
    const EXTENSIONS: [&str; 5] = ["docx", "xlsx", "txt", "pdf", "jpg"];
    const DIRS: [&str; 3] = ["Desktop", "Downloads", "Documents"];
    (0..count).map(|i| {
        let q = (i * 7919) % 1009;
        let name = format!(
            "{}-{}.{}",
            NAMES[(q % 10) as usize],
            100 + (i * 37) % 900,
            EXTENSIONS[((q >> 3) % 5) as usize]
        );
        let mut item = Item::new(
            Kind::File,
            &name,
            &home(DIRS[(i % 3) as usize]),
            1,
            0.08 + (q % 97) as f64 / 9.,
        );
        if i % 34 == 5 {
            item = item.note(Note::ReadOnly);
        }
        if [23, 88, 151].contains(&i) {
            item = item.outcome(Outcome::NotDeleted);
        }
        item
    })
}

/// The three presets on the design's main screen.
pub fn presets() -> Vec<Preset> {
    let folder =
        |name: &str, place: &str, files, mb| Item::new(Kind::Folder, name, place, files, mb);
    let documents = home("Documents");
    let [chrome, work, firefox, edge, brave] = profiles();

    let mut sources = vec![
        chrome.clone(),
        work.clone(),
        firefox.clone(),
        recycle_bin(),
        folder("Interviews", &documents, 3120, 18200.).ext("m4a"),
        folder("Photos", &home("Pictures"), 2870, 9100.).ext("jpg"),
        folder("Court documents", &documents, 1404, 3300.).ext("pdf"),
        folder("Mail archive", &documents, 1120, 2600.).ext("eml"),
        folder("backup", "E:\\", 41, 5200.)
            .ext("zip")
            .note(Note::MayStayRecoverable)
            .outcome(Outcome::MayBeRecoverable),
        folder("Drafts", &documents, 212, 340.),
    ];
    sources.extend(loose_files(204));

    let user = HOME.trim_end_matches('\\');
    vec![
        Preset {
            name: "Sources".into(),
            items: sources,
        },
        Preset {
            name: "Browsers".into(),
            items: vec![chrome, work, firefox, edge, brave],
        },
        Preset {
            name: "Travel laptop".into(),
            items: vec![
                recycle_bin(),
                folder("Desktop", user, 84, 1200.),
                folder("Downloads", user, 391, 3600.).ext("pdf"),
                folder("Chat export", &documents, 2210, 1100.).ext("html"),
            ],
        },
    ]
}

/// A preset large enough to show whether the lists stay responsive.
#[cfg_attr(not(feature = "driver"), allow(dead_code))]
pub fn large_preset(rows: u64) -> Preset {
    Preset {
        name: "Large".into(),
        // Every name differs, or the rows would be counted once as shared items.
        items: (0..rows)
            .map(|i| {
                let name = format!("file-{i:06}.txt");
                Item::new(Kind::File, &name, &home("Documents"), 1, 0.2)
            })
            .collect(),
    }
}

/// A row for a path the user picked or dropped. The path is only looked at to
/// tell a folder from a file.
pub fn picked(path: &Path) -> Item {
    let name = path
        .file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy());
    let place = path
        .parent()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kind = if path.is_dir() {
        Kind::Folder
    } else {
        Kind::File
    };
    let mut item = Item::new(kind, &name, &place, 1, 0.);
    item.bytes = None;
    item
}
