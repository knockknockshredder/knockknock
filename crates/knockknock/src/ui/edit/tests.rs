//! Presets through the production view, on temporary folders only. Browsers and
//! the Trash are stand-ins; no system dialog is opened.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Entity, ExternalPaths,
    FileDropEvent, PlatformInput, TestAppContext, Window, WindowBounds, WindowOptions,
};

use super::super::app::Shredder;
use super::super::content::Content;
use super::super::deleting::Deletion;
use super::super::list::Row;
use super::super::modal::Modal;
use super::super::progress::{ProgressItem, RunProgress};
use super::super::session::Session;
use super::super::theme;
use super::{Dest, Refused, UNNAMED};
use crate::core::computer::{Browser, Computer, Profile, Running};
use crate::core::pin::{NoPinConfirmed, Pin};
use crate::core::run::RunEvent;
use crate::core::scan::{ListedBin, ListedEntry};
use crate::core::settings::PathDisplay;
use crate::core::test_dir::temp_dir;
use crate::core::vault::{Item, PathKind};
use crate::core::DataDir;

pub(in crate::ui) struct App_ {
    pub(in crate::ui) window: AnyWindowHandle,
    pub(in crate::ui) view: Entity<Shredder>,
}

/// A session without a PIN and with no real browser or Trash behind it.
pub(in crate::ui) fn session(dir: &Path, computer: Computer) -> Session {
    let session = Session::on(DataDir::new(dir.join("data")), computer);
    session.presets.start_without_pin(NoPinConfirmed).unwrap();
    session
}

/// `dir` in place of this computer.
pub(in crate::ui) fn empty_computer(dir: &Path) -> Computer {
    Computer::standing_in(dir, Vec::new(), Vec::new()).unwrap()
}

pub(in crate::ui) fn file(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, "x").unwrap();
    path
}

pub(in crate::ui) fn path_item(path: &Path, kind: PathKind) -> Item {
    Item::Path {
        path: path.to_string_lossy().into_owned(),
        kind,
    }
}

pub(in crate::ui) fn preset(session: &Session, name: &str, items: Vec<Item>) {
    let (id, _) = session.presets.create(name).unwrap();
    let _ = session.presets.add(&id, items).unwrap();
}

/// A real deletion in the running state, for tests that must refuse changes.
pub(in crate::ui) fn running_deletion(view: &Shredder) -> Deletion {
    let mut progress = RunProgress::new(view.selection.entries.iter().map(|entry| {
        let item = &view.presets[entry.preset].items[entry.item];
        ProgressItem {
            path: match item {
                Item::Path { path, .. } => Some(PathBuf::from(path)),
                Item::BrowserProfile { profile_path, .. } => Some(PathBuf::from(profile_path)),
                Item::RecycleBin | Item::Clipboard => None,
            },
            kind: entry.kind,
            files: entry.files,
            covered: matches!(entry.note, Some(super::super::model::Note::Inside(_))),
        }
    }));
    progress.apply(&RunEvent::Started {
        files: view.selection.files as usize,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    let runner = view.session.as_ref().unwrap().runner.clone();
    let mut deletion = Deletion::new(runner, progress);
    deletion.started = true;
    deletion
}

pub(in crate::ui) async fn open(session: Session, cx: &mut TestAppContext) -> App_ {
    open_sized(session, (1200., 800.), cx).await
}

pub(in crate::ui) async fn open_sized(
    session: Session,
    (width, height): (f32, f32),
    cx: &mut TestAppContext,
) -> App_ {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            size(px(width), px(height)),
        ))),
        ..Default::default()
    };
    let (window, view) = cx
        .update(|cx| {
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Shredder::new(Ok(session), window, cx))
            })
        })
        .await
        .expect("open test window");
    cx.run_until_parked();
    App_ { window, view }
}

impl App_ {
    pub(in crate::ui) fn act(
        &self,
        cx: &mut TestAppContext,
        act: impl FnOnce(&mut Window, &mut App),
    ) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    pub(in crate::ui) fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    pub(in crate::ui) fn update<R>(
        &self,
        cx: &mut TestAppContext,
        update: impl FnOnce(&mut Shredder, &mut Window, &mut gpui_kit::Context<Shredder>) -> R,
    ) -> R {
        let value = cx
            .update_window(self.window, |_, window, cx| {
                self.view.update(cx, |view, cx| update(view, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        value
    }

    pub(in crate::ui) fn read<R>(
        &self,
        cx: &mut TestAppContext,
        read: impl FnOnce(&Shredder) -> R,
    ) -> R {
        cx.update(|cx| read(self.view.read(cx)))
    }

    fn names(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.read(cx, |view| {
            view.presets.iter().map(|p| p.name.clone()).collect()
        })
    }

    fn name_error(&self, cx: &mut TestAppContext) -> Option<&'static str> {
        self.read(cx, |view| match &view.modal {
            Some(Modal::Rename(rename)) => rename.error,
            Some(Modal::Add(panel)) => match &panel.target {
                super::super::add_panel::Target::New { error, .. } => *error,
                super::super::add_panel::Target::Preset(_) => None,
            },
            Some(Modal::Confirm(_))
            | Some(Modal::ProtectionOff(_))
            | Some(Modal::Stop(_))
            | Some(Modal::Elevate(_))
            | Some(Modal::Pin(_))
            | None => None,
        })
    }

    /// The counting runs on threads of its own, which the test clock does not
    /// drive.
    #[track_caller]
    pub(in crate::ui) fn wait(&self, cx: &mut TestAppContext, done: impl Fn(&Shredder) -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        while !self.read(cx, &done) {
            assert!(Instant::now() < until, "timed out");
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(super::super::work::POLL);
            cx.run_until_parked();
        }
    }

    fn center_x(&self, cx: &mut TestAppContext, id: &'static str) -> f32 {
        let mut x = 0.;
        self.act(cx, |window, _| {
            x = window.find(id).bounds().center().x.into()
        });
        x
    }

    fn type_name(&self, cx: &mut TestAppContext, name: &str) {
        let name = name.to_owned();
        self.act(cx, |window, cx| window.input(&name, cx));
    }
}

#[gpui_kit::test]
async fn a_preset_is_created_only_by_create_and_is_selected(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;

    app.click(cx, "new-preset");
    app.click(cx, "cancel-new");
    assert_eq!(app.names(cx), ["Sources"]);

    app.click(cx, "new-preset");
    app.click(cx, "create");
    assert_eq!(app.name_error(cx), Some("Enter a name"));
    app.type_name(cx, "SOURCES");
    app.click(cx, "create");
    assert_eq!(app.name_error(cx), Some("Another preset has this name"));
    app.type_name(cx, " 2");
    assert_eq!(app.name_error(cx), None);
    app.click(cx, "create");

    assert_eq!(app.names(cx), ["Sources", "SOURCES 2"]);
    app.read(cx, |view| {
        assert!(view.modal.is_none());
        assert_eq!(view.selected, [1]);
    });
}

#[gpui_kit::test]
async fn rename_and_remove_touch_no_file(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let kept = file(dir.path(), "court.txt");
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Archive", Vec::new());
    preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| view.select_only(1, cx));

    app.click(cx, "rename");
    app.update(cx, |view, window, cx| {
        let Some(Modal::Rename(rename)) = &view.modal else {
            panic!("no rename dialog");
        };
        let input = rename.input.clone();
        input.update(cx, |input, cx| input.set_value("Archive", window, cx));
    });
    app.click(cx, "save-name");
    assert_eq!(app.name_error(cx), Some("Another preset has this name"));
    app.update(cx, |view, window, cx| {
        let Some(Modal::Rename(rename)) = &view.modal else {
            panic!("no rename dialog");
        };
        let input = rename.input.clone();
        input.update(cx, |input, cx| input.set_value("Court", window, cx));
    });
    app.click(cx, "save-name");
    assert_eq!(app.names(cx), ["Archive", "Court"]);

    app.click(cx, "rename");
    app.act(cx, |window, cx| window.press("escape", cx));
    app.read(cx, |view| assert!(view.modal.is_none()));

    app.click(cx, "rename");
    app.click(cx, "remove-preset");
    assert_eq!(app.names(cx), ["Archive"]);
    assert_eq!(fs::read_to_string(&kept).unwrap(), "x");
}

#[gpui_kit::test]
async fn a_drop_goes_into_the_shown_preset_and_a_refusal_is_said(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let dropped = file(dir.path(), "court.txt");
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    preset(&session, "Archive", Vec::new());
    let app = open(session, cx).await;
    let missing = dir.path().join("gone.txt");

    let paths = [dropped.clone(), missing];
    app.update(cx, |view, _, cx| view.dropped(&paths, cx));

    app.read(cx, |view| {
        assert_eq!(view.presets[0].items.len(), 1);
        assert!(view.presets[1].items.is_empty());
        let notice = view.notice.as_deref().unwrap();
        assert!(notice.starts_with("Not added: gone.txt, "), "{notice}");
    });

    // With two presets shown there is no telling which is meant.
    app.update(cx, |view, _, cx| view.toggle_preset(1, cx));
    let again = [file(dir.path(), "other.txt")];
    app.update(cx, |view, _, cx| view.dropped(&again, cx));
    app.read(cx, |view| {
        assert_eq!(view.presets[0].items.len(), 1);
        assert_eq!(
            view.notice.as_deref(),
            Some("Not added: select one preset first")
        );
    });

    // Nothing is taken while a dialog is open.
    app.update(cx, |view, _, cx| view.select_only(0, cx));
    app.click(cx, "rename");
    app.update(cx, |view, _, cx| view.dropped(&again, cx));
    app.read(cx, |view| assert_eq!(view.presets[0].items.len(), 1));
}

/// Drops `path` at `at` the way the system reports it.
fn drop_at(app: &App_, cx: &mut TestAppContext, path: &Path, at: (f32, f32)) {
    let position = point(px(at.0), px(at.1));
    let paths = ExternalPaths([path.to_owned()].into_iter().collect());
    app.act(cx, |window, cx| {
        let entered = FileDropEvent::Entered { position, paths };
        window.dispatch_event(PlatformInput::FileDrop(entered), cx);
        window.render_frame(cx);
        let submit = FileDropEvent::Submit { position };
        window.dispatch_event(PlatformInput::FileDrop(submit), cx);
    });
}

#[gpui_kit::test]
async fn a_drop_on_the_panel_goes_where_the_panel_adds(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let on_card = file(dir.path(), "on card.txt");
    let beside = file(dir.path(), "beside.txt");
    let chosen = |view: &Shredder| match &view.modal {
        Some(Modal::Add(panel)) => match &panel.target {
            super::super::add_panel::Target::New { chosen, .. } => chosen.len(),
            super::super::add_panel::Target::Preset(_) => 0,
        },
        _ => 0,
    };

    app.update(cx, |view, window, cx| view.open_new(window, cx));
    drop_at(&app, cx, &on_card, (600., 150.));
    app.wait(cx, |view| chosen(view) == 1);
    drop_at(&app, cx, &beside, (60., 600.));
    app.wait(cx, |view| chosen(view) == 2);
    app.read(cx, |view| {
        assert!(view.presets[0].items.is_empty(), "the preset behind it");
    });
    app.type_name(cx, "Dropped");
    app.click(cx, "create");
    assert_eq!(app.names(cx), ["Sources", "Dropped"]);
    app.read(cx, |view| assert_eq!(view.presets[1].items.len(), 2));

    app.update(cx, |view, window, cx| view.open_add(window, cx));
    let later = file(dir.path(), "later.txt");
    drop_at(&app, cx, &later, (600., 150.));
    app.wait(cx, |view| view.presets[1].items.len() == 3);
}

#[gpui_kit::test]
async fn other_dialogs_take_no_drop(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dropped = file(dir.path(), "court.txt");

    app.update(cx, |view, window, cx| view.open_rename(window, cx));
    drop_at(&app, cx, &dropped, (600., 150.));
    drop_at(&app, cx, &dropped, (60., 600.));

    app.read(cx, |view| {
        assert!(matches!(view.modal, Some(Modal::Rename(_))));
        assert!(view.presets[0].items.is_empty());
    });
}

#[gpui_kit::test]
async fn the_light_follows_the_pointer_over_a_dialog(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = session(dir.path(), empty_computer(dir.path()));
    let app = open(session, cx).await;
    app.update(cx, |view, window, cx| view.open_new(window, cx));

    app.act(cx, |window, cx| window.hover("create", cx));

    let create = app.center_x(cx, "create");
    app.read(cx, |view| {
        assert!((view.light.aim - create / 1200.).abs() < 0.001);
        // The map behind the dialog does not react.
        assert!(view.pointer.is_none());
    });
}

#[gpui_kit::test]
async fn a_drop_without_presets_makes_one(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let paths = [file(dir.path(), "court.txt")];
    let app = open(session(dir.path(), empty_computer(dir.path())), cx).await;

    app.update(cx, |view, _, cx| view.dropped(&paths, cx));

    assert_eq!(app.names(cx), ["Untitled"]);
    app.read(cx, |view| assert_eq!(view.presets[0].items.len(), 1));
}

#[gpui_kit::test]
async fn the_answer_of_the_file_dialog_is_added(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let paths = vec![file(dir.path(), "one.txt"), file(dir.path(), "two.txt")];
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dest = app.read(cx, |view| Dest::Preset(view.presets[0].id.clone()));

    app.update(cx, |view, _, cx| view.picked(Ok(None), dest.clone(), cx));
    app.read(cx, |view| {
        assert!(view.presets[0].items.is_empty());
        assert!(view.notice.is_none());
    });
    app.update(cx, |view, _, cx| {
        view.picked(Err("no portal".to_owned()), dest.clone(), cx)
    });
    app.read(cx, |view| {
        assert_eq!(
            view.notice.as_deref(),
            Some("Couldn't open the file dialog: no portal")
        )
    });
    app.update(cx, |view, _, cx| view.picked(Ok(Some(paths)), dest, cx));
    app.read(cx, |view| assert_eq!(view.presets[0].items.len(), 2));
}

#[gpui_kit::test]
async fn an_item_in_two_shown_presets_counts_once(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let shared = path_item(&file(dir.path(), "court.txt"), PathKind::File);
    let other = path_item(&file(dir.path(), "other.txt"), PathKind::File);
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![shared.clone()]);
    preset(&session, "Archive", vec![shared, other]);
    let app = open(session, cx).await;

    app.update(cx, |view, _, cx| view.toggle_preset(1, cx));

    app.read(cx, |view| {
        assert_eq!(view.selected, [0, 1]);
        assert_eq!(view.selection.entries.len(), 2);
    });
}

#[gpui_kit::test]
async fn a_failed_save_keeps_the_change_and_can_be_repeated(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let paths = [file(dir.path(), "court.txt")];
    let data = dir.path().join("data");
    let session = Session::on(DataDir::new(&data), empty_computer(dir.path()));
    session
        .presets
        .turn_on(Pin::new("123456".to_owned()).unwrap())
        .unwrap();
    let (_, unsaved) = session.presets.create("Sources").unwrap();
    unsaved.save().unwrap();
    let app = open(session, cx).await;
    // A folder where the file should be cannot be written.
    let vault = data.join("vault.json");
    fs::remove_file(&vault).unwrap();
    fs::create_dir(&vault).unwrap();

    app.update(cx, |view, _, cx| view.dropped(&paths, cx));

    app.read(cx, |view| {
        assert_eq!(view.presets[0].items.len(), 1);
        assert!(view.save_failed);
    });
    app.click(cx, "save-again");
    app.read(cx, |view| assert!(view.save_failed));
    fs::remove_dir(&vault).unwrap();
    app.click(cx, "save-again");
    app.read(cx, |view| assert!(!view.save_failed));
    assert!(vault.is_file());
}

#[gpui_kit::test]
async fn remove_item_changes_nothing_while_a_deletion_exists(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let kept = file(dir.path(), "court.txt");
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
    let app = open(session, cx).await;
    app.wait(cx, |view| !view.selection.entries.is_empty());

    app.update(cx, |view, _, _| {
        let deletion = running_deletion(view);
        view.deletion = Some(deletion);
    });
    app.update(cx, |view, _, cx| view.remove_item(0, cx));

    app.read(cx, |view| {
        assert!(view.deletion.is_some());
        assert_eq!(view.presets[0].items.len(), 1);
        assert_eq!(view.selection.entries.len(), 1);
    });
    assert_eq!(fs::read_to_string(&kept).unwrap(), "x");
}

#[gpui_kit::test]
async fn presets_are_locked_during_a_run(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let paths = [file(dir.path(), "court.txt")];
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    app.update(cx, |view, _, _| {
        let deletion = running_deletion(view);
        view.deletion = Some(deletion);
    });

    let refused = app.update(cx, |view, _, cx| {
        view.change_presets(cx, |store| {
            store.create("Other").map(|(_, unsaved)| ((), unsaved))
        })
    });
    assert_eq!(refused, Err(Refused::Running));
    app.update(cx, |view, window, cx| {
        view.dropped(&paths, cx);
        view.open_new(window, cx);
        view.open_add(window, cx);
        view.open_rename(window, cx);
    });

    assert_eq!(app.names(cx), ["Sources"]);
    app.read(cx, |view| {
        assert!(view.modal.is_none());
        assert!(view.presets[0].items.is_empty());
    });
}

/// Holds a folder so that it cannot be read while the guard lives.
#[cfg(windows)]
fn lock(folder: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    /// Asked of Windows to open a folder.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    fs::File::options()
        .read(true)
        .share_mode(0)
        .custom_flags(BACKUP_SEMANTICS)
        .open(folder)
        .unwrap()
}

/// Makes the folder readable again, so that the temporary folder can go.
#[cfg(unix)]
struct Unlock(PathBuf);

#[cfg(unix)]
impl Drop for Unlock {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
fn lock(folder: &Path) -> Unlock {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
    Unlock(folder.to_owned())
}

#[gpui_kit::test]
async fn a_folder_that_cannot_be_read_never_looks_empty(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let folder = dir.path().join("court");
    file(&folder, "one.txt");
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(
        &session,
        "Sources",
        vec![path_item(&folder, PathKind::Directory)],
    );
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.entry(0).expands());
    let _held = lock(&folder);

    app.update(cx, |view, _, cx| view.toggle_content(0, cx));

    app.read(cx, |view| {
        assert!(matches!(view.listings.get(&0), Some(Content::Failed(_))));
        let note = view.listings[&0].note().unwrap();
        assert!(note.starts_with("Can't show the content: "), "{note}");
        assert!(view.rows.iter().any(|row| matches!(row, Row::Unread(0))));
    });
}

/// A browser with one profile and a bin with one entry, all made up.
fn made_up(dir: &Path) -> (Computer, PathBuf) {
    let profile = dir.join("profile");
    file(&profile, "History");
    file(&profile, "Preferences");
    let stored = file(dir, "bin/letter.txt");
    let browser = Browser {
        id: "chrome".to_owned(),
        profiles: vec![Profile {
            path: profile.clone(),
            running: Running::Open,
        }],
    };
    let bin = ListedBin {
        drive: "Demo".to_owned(),
        error: None,
        entries: vec![ListedEntry {
            id: "1".to_owned(),
            stored,
            record: None,
            folder: false,
            bytes: 1,
            unreadable: 0,
        }],
    };
    let computer = Computer::standing_in(dir, vec![browser], vec![bin]);
    (computer.unwrap(), profile)
}

#[gpui_kit::test]
async fn a_profile_and_the_trash_are_ticked_and_expanded(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let (computer, profile) = made_up(dir.path());
    let session = session(dir.path(), computer);
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;

    app.click(cx, "add");
    let items = [
        Item::BrowserProfile {
            browser_id: "chrome".to_owned(),
            profile_path: profile.to_string_lossy().into_owned(),
        },
        Item::RecycleBin,
    ];
    for item in items {
        app.update(cx, |view, _, cx| view.choose(item, "it", cx));
    }
    app.click(cx, "done");
    app.wait(cx, |view| {
        view.selection.entries.len() == 2 && (0..2).all(|i| view.selection.entry(i).expands())
    });

    app.update(cx, |view, _, cx| {
        view.toggle_content(0, cx);
        view.toggle_content(1, cx);
    });
    app.act(cx, |_, _| {});
    app.act(cx, |_, _| {});

    app.read(cx, |view| {
        let files = |i| match &view.listings[&i] {
            Content::Profile(files) => files
                .iter()
                .map(|file| file.name.clone())
                .collect::<Vec<_>>(),
            Content::Bins(_) => view
                .names
                .values()
                .flatten()
                .map(|name| name.to_string())
                .collect(),
            Content::Folder(_) | Content::Failed(_) => Vec::new(),
        };
        let mut shown = [files(0), files(1)];
        shown.sort();
        // Only what deletion takes of the profile is listed.
        assert_eq!(
            shown,
            [vec!["History".to_owned()], vec!["letter.txt".to_owned()]]
        );
    });
}

#[gpui_kit::test]
async fn hidden_names_apply_to_the_log_and_not_to_the_window(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let missing = [dir.path().join("gone.txt")];

    app.update(cx, |view, _, cx| {
        view.path_display = PathDisplay::Numbered;
        view.dropped(&missing, cx);
    });

    app.read(cx, |view| {
        assert!(view.notice.as_deref().unwrap().contains("gone.txt"));
        assert!(!view.log.last_text(PathDisplay::Numbered).contains("gone"));
        assert!(view.log.last_text(PathDisplay::Full).contains("gone.txt"));
    });
}

#[gpui_kit::test]
async fn every_preset_can_be_unchecked_and_stays_so(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let kept = path_item(&file(dir.path(), "court.txt"), PathKind::File);
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![kept]);
    let app = open(session, cx).await;
    app.read(cx, |view| {
        assert_eq!(view.selected, [0]);
        assert_eq!(view.selection_heading(), "1 Preset");
    });

    app.update(cx, |view, _, cx| view.toggle_preset(0, cx));
    app.update(cx, |view, _, cx| view.reload(cx));
    app.read(cx, |view| {
        assert!(view.selected.is_empty());
        assert_eq!(view.selection_heading(), "Add files to delete");
    });

    // What is dropped now goes into a preset of its own, never a hidden one.
    let dropped = [file(dir.path(), "other.txt")];
    app.update(cx, |view, _, cx| view.dropped(&dropped, cx));
    app.read(cx, |view| {
        assert_eq!(view.presets[0].items.len(), 1);
        assert_eq!(view.presets[1].name, UNNAMED);
        assert_eq!(view.selected, [1]);
    });
}

#[gpui_kit::test]
async fn the_whole_zone_of_a_preset_on_the_map_means_that_preset(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let one = path_item(&file(dir.path(), "court.txt"), PathKind::File);
    let other = path_item(&file(dir.path(), "other.txt"), PathKind::File);
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![one]);
    preset(&session, "Empty", Vec::new());
    preset(&session, "Archive", vec![other]);
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| {
        view.toggle_preset(1, cx);
        view.toggle_preset(2, cx);
    });
    app.wait(cx, |view| {
        view.counting.is_none() && view.selection.files == 2
    });
    app.update(cx, |view, _, _| view.hovered_panel = Some(1));
    app.read(cx, |view| {
        // The empty preset has no zone.
        assert_eq!(view.hovered_part().map(|part| part.preset), Some(2));
        assert!(
            view.hint().starts_with("Archive, 1 file"),
            "{}",
            view.hint()
        );
    });
}

#[gpui_kit::test]
async fn the_zone_of_the_only_preset_means_that_preset(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let one = path_item(&file(dir.path(), "court.txt"), PathKind::File);
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![one]);
    let app = open(session, cx).await;
    app.wait(cx, |view| {
        view.counting.is_none() && view.selection.files == 1
    });
    app.update(cx, |view, _, _| view.hovered_panel = Some(0));
    app.read(cx, |view| {
        assert_eq!(view.hovered_part().map(|part| part.preset), Some(0));
        assert!(
            view.hint().starts_with("Sources, 1 file"),
            "{}",
            view.hint()
        );
    });
}

#[gpui_kit::test]
async fn a_row_is_lit_only_while_the_pointer_is_on_it(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let one = path_item(&file(dir.path(), "a.txt"), PathKind::File);
    let other = path_item(&file(dir.path(), "b.txt"), PathKind::File);
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![one, other]);
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.files == 2);

    app.act(cx, |window, cx| window.hover(("row", 0usize), cx));
    assert_eq!(app.read(cx, |view| view.hovered), Some(0));
    app.act(cx, |window, cx| window.hover(("row", 1usize), cx));
    assert_eq!(app.read(cx, |view| view.hovered), Some(1));
    app.act(cx, |window, cx| window.hover("find", cx));
    assert_eq!(app.read(cx, |view| view.hovered), None);
}

#[gpui_kit::test]
async fn find_shows_what_is_deep_inside_a_folder(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let folder = dir.path().join("papers");
    file(&folder, "one.txt");
    file(&folder, "old/deeper/court.txt");
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(
        &session,
        "Sources",
        vec![path_item(&folder, PathKind::Directory)],
    );
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.entry(0).expands());

    app.click(cx, "find");
    app.act(cx, |window, cx| window.input("court", cx));
    app.wait(cx, |view| !view.found.searching());

    app.read(cx, |view| {
        assert_eq!(view.rows, [Row::Item(0), Row::Found(0, 0)]);
        let found = &view.found.by_item[&0][0];
        assert_eq!(found.name, "court.txt");
        assert_eq!(found.place, Path::new("old").join("deeper"));
    });

    app.act(cx, |window, cx| window.input("x", cx));
    app.wait(cx, |view| !view.found.searching());
    app.read(cx, |view| assert!(view.rows.is_empty()));
}
