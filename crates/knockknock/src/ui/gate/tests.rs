use std::path::Path;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, App, AppContext as _, Bounds, ClipboardItem, Entity, Focusable as _,
    Role, TestAppContext, Window, WindowBounds, WindowOptions,
};

use super::super::app::Shredder;
use super::super::session::{Failure, Gate, Session};
use super::super::theme;
use crate::core::pin::{Pin, PinStore, Protection};
use crate::core::DataDir;

const PIN: &str = "123456";
const WRONG: &str = "000000";

fn pin(digits: &str) -> Pin {
    Pin::new(digits.to_string()).unwrap()
}

/// A folder where the PIN is on and the presets are saved.
fn with_pin(dir: &Path) {
    let session = Session::new(DataDir::new(dir));
    session.presets.turn_on(pin(PIN)).unwrap();
    let (_, unsaved) = session.presets.create("Sources").unwrap();
    unsaved.save().unwrap();
}

struct Window_ {
    window: AnyWindowHandle,
    view: Entity<Shredder>,
}

/// Opens the app on the folder, as a new start does.
async fn start(dir: &Path, cx: &mut TestAppContext) -> Window_ {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let session = Ok(Session::new(DataDir::new(dir)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            size(px(1200.), px(800.)),
        ))),
        ..Default::default()
    };
    let (window, view) = cx
        .update(|cx| {
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Shredder::new(session, window, cx))
            })
        })
        .await
        .expect("open test window");
    cx.run_until_parked();
    Window_ { window, view }
}

impl Window_ {
    fn act(&self, cx: &mut TestAppContext, act: impl FnOnce(&mut Window, &mut App)) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    /// Types into the focused field and presses Enter.
    fn enter(&self, cx: &mut TestAppContext, text: &str) {
        self.act(cx, |window, cx| {
            window.input(text, cx);
            window.press("enter", cx);
        });
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn gate(&self, cx: &mut TestAppContext) -> Gate {
        cx.update(|cx| self.view.read(cx).gate)
    }

    /// What the line under the last field says.
    fn line(&self, cx: &mut TestAppContext) -> String {
        cx.update(|cx| {
            let view = self.view.read(cx);
            let entry = view.start.repeat.as_ref().or(view.start.pin.as_ref());
            entry.unwrap().read(cx).shown().unwrap_or_default().into()
        })
    }

    fn typed(&self, cx: &mut TestAppContext) -> String {
        cx.update(|cx| {
            let entry = self.view.read(cx).start.pin.clone().unwrap();
            entry.read(cx).input().read(cx).value().into()
        })
    }

    fn ready(&self, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| self.view.read(cx).ready(cx))
    }

    /// Which of the screen's controls has the keyboard.
    fn focused(&self, cx: &mut TestAppContext) -> String {
        let mut found = String::new();
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            let view = self.view.read(cx);
            let holds = |entry: &Option<Entity<super::PinEntry>>| {
                entry
                    .as_ref()
                    .is_some_and(|entry| entry.read(cx).input().focus_handle(cx).is_focused(window))
            };
            let word = view
                .start
                .reset
                .as_ref()
                .is_some_and(|reset| reset.word.focus_handle(cx).is_focused(window));
            if holds(&view.start.pin) {
                found = "pin".into();
            } else if holds(&view.start.repeat) {
                found = "repeat".into();
            } else if word {
                found = "word".into();
            }
            for id in [
                "main-button",
                "without-pin",
                "forgot",
                "reset",
                "cancel-reset",
            ] {
                if window.try_find(id).and_then(|e| e.focused()) == Some(true) {
                    found = id.into();
                }
            }
        })
        .unwrap();
        found
    }

    fn tab_from_here(&self, cx: &mut TestAppContext, count: usize) -> Vec<String> {
        (0..count)
            .map(|_| {
                self.act(cx, |window, cx| window.press("tab", cx));
                self.focused(cx)
            })
            .collect()
    }
}

#[gpui_kit::test]
async fn first_start_saves_a_pin_entered_twice(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = start(temp.path(), cx).await;
    assert_eq!(app.gate(cx), Gate::FirstStart);
    assert_eq!(app.focused(cx), "pin");

    app.enter(cx, PIN);
    assert_eq!(app.focused(cx), "repeat", "Enter leads to the second field");
    app.enter(cx, "654321");
    assert_eq!(app.line(cx), "The PINs are different");
    assert_eq!(app.focused(cx), "pin");
    assert_eq!(app.typed(cx), "", "both fields are emptied");

    app.enter(cx, PIN);
    app.enter(cx, PIN);
    assert_eq!(app.gate(cx), Gate::Open);
    let pins = PinStore::new(DataDir::new(temp.path()));
    assert_eq!(pins.protection().unwrap(), Protection::On);
}

#[gpui_kit::test]
async fn going_on_without_a_pin_is_not_asked_again(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = start(temp.path(), cx).await;
    app.click(cx, "without-pin");
    assert_eq!(app.gate(cx), Gate::Open);

    let again = start(temp.path(), cx).await;
    assert_eq!(again.gate(cx), Gate::Open);
}

#[gpui_kit::test]
async fn the_field_is_a_named_password_field(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    let app = start(temp.path(), cx).await;
    app.act(cx, |window, cx| {
        window.input("123", cx);
        let field = window.find("pin-input");
        assert_eq!(field.role(), Some(Role::PasswordInput));
        assert_eq!(field.label(), Some("PIN"));
        assert_eq!(field.value(), None);
    });
}

#[gpui_kit::test]
async fn the_field_takes_digits_only(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = start(temp.path(), cx).await;
    cx.write_to_clipboard(ClipboardItem::new_string("12ab56".into()));
    app.act(cx, |window, cx| window.press("secondary-v", cx));
    assert_eq!(app.typed(cx), "", "a paste with letters is refused whole");
    cx.write_to_clipboard(ClipboardItem::new_string("1".repeat(33)));
    app.act(cx, |window, cx| window.press("secondary-v", cx));
    assert_eq!(app.typed(cx), "", "more than 32 digits are refused");
    cx.write_to_clipboard(ClipboardItem::new_string("12345".into()));
    app.act(cx, |window, cx| window.press("secondary-v", cx));
    assert_eq!(app.typed(cx), "12345", "digits can be pasted");
    assert!(!app.ready(cx));

    // Nothing comes out of the field again.
    cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    app.act(cx, |window, cx| {
        window.press("secondary-a", cx);
        window.press("secondary-c", cx);
        window.press("secondary-x", cx);
    });
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.unwrap_or_default(), "");
    assert_eq!(app.typed(cx), "12345");
}

#[gpui_kit::test]
async fn a_wrong_pin_clears_the_field_and_counts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    let app = start(temp.path(), cx).await;
    assert_eq!(app.gate(cx), Gate::Locked);
    assert_eq!(app.focused(cx), "pin");

    app.enter(cx, WRONG);
    assert_eq!(app.line(cx), "Wrong PIN. 4 tries left");
    assert_eq!(app.typed(cx), "");
    assert_eq!(app.focused(cx), "pin");

    app.enter(cx, PIN);
    assert_eq!(app.gate(cx), Gate::Open);
}

#[gpui_kit::test]
async fn a_second_enter_during_a_check_does_nothing(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    let app = start(temp.path(), cx).await;
    // Both presses before the check has run.
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        window.input(WRONG, cx);
        window.press("enter", cx);
        window.input(WRONG, cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        app.line(cx),
        "Wrong PIN. 4 tries left",
        "one try was counted"
    );
}

#[gpui_kit::test]
async fn closing_the_window_during_a_check_is_harmless(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    let app = start(temp.path(), cx).await;
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        window.input(PIN, cx);
        window.press("enter", cx);
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    let again = start(temp.path(), cx).await;
    assert_eq!(again.gate(cx), Gate::Locked);
}

#[gpui_kit::test]
async fn a_wait_counts_down_from_the_core_and_survives_a_restart(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    let pins = PinStore::new(DataDir::new(temp.path()));
    for _ in 0..4 {
        assert!(pins.authorize(Some(&pin(WRONG))).is_err());
    }
    let app = start(temp.path(), cx).await;
    app.enter(cx, WRONG);
    // The core's own clock runs; a second may have passed.
    let shown = app.line(cx);
    assert!(
        ["0:30", "0:29"].iter().any(|left| shown.ends_with(left)),
        "{shown}"
    );
    app.act(cx, |window, cx| window.input(PIN, cx));
    assert!(!app.ready(cx), "no button while waiting");
    app.act(cx, |window, cx| window.press("enter", cx));
    assert_eq!(app.gate(cx), Gate::Locked);

    let again = start(temp.path(), cx).await;
    assert!(again.line(cx).starts_with("Too many wrong tries. Wait 0:"));

    // The core's clock cannot be moved here, so the wait is ended by removing
    // its record; the screen only repeats what the core says.
    std::fs::remove_file(temp.path().join("lockout.json")).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(again.line(cx), "");
}

#[gpui_kit::test]
async fn a_reset_needs_the_word_and_the_button(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    let app = start(temp.path(), cx).await;

    app.click(cx, "forgot");
    assert_eq!(app.focused(cx), "word");
    app.act(cx, |window, cx| window.press("escape", cx));
    assert_eq!(app.focused(cx), "pin", "Escape goes back");

    app.click(cx, "forgot");
    app.act(cx, |window, cx| window.input("RESE", cx));
    app.click(cx, "reset");
    app.act(cx, |window, cx| window.input("T", cx));
    app.act(cx, |window, cx| window.press("enter", cx));
    assert_eq!(
        app.gate(cx),
        Gate::Locked,
        "Enter in the field does not reset"
    );
    assert!(temp.path().join("pin.json").exists());

    app.click(cx, "reset");
    assert_eq!(app.gate(cx), Gate::FirstStart);
    assert!(!temp.path().join("pin.json").exists());
    assert!(!temp.path().join("vault.json").exists());
}

#[gpui_kit::test]
async fn a_list_without_its_pin_asks_for_it(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    std::fs::remove_file(temp.path().join("pin.json")).unwrap();
    std::fs::remove_file(temp.path().join("pin_enabled")).unwrap();
    let app = start(temp.path(), cx).await;
    assert_eq!(app.gate(cx), Gate::ListWithoutPin);
    app.act(cx, |window, _| {
        assert!(window.try_find("without-pin").is_none())
    });

    app.enter(cx, WRONG);
    assert_eq!(app.line(cx), "Wrong PIN. 4 tries left");
    assert!(!temp.path().join("pin.json").exists());
    app.enter(cx, PIN);
    assert_eq!(app.gate(cx), Gate::Open);
    let pins = PinStore::new(DataDir::new(temp.path()));
    assert_eq!(pins.protection().unwrap(), Protection::On);
}

#[gpui_kit::test]
async fn a_damaged_list_offers_only_the_reset(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    std::fs::write(temp.path().join("vault.json"), "not a list").unwrap();
    let app = start(temp.path(), cx).await;
    app.enter(cx, PIN);
    assert_eq!(app.line(cx), "The saved list is damaged");
    app.act(cx, |window, _| {
        assert_eq!(window.find("forgot").label(), Some("Reset the app"));
    });
}

#[gpui_kit::test]
async fn a_damaged_pin_file_offers_a_reset_and_no_way_without_it(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    with_pin(temp.path());
    std::fs::write(temp.path().join("pin.json"), "not json").unwrap();
    let app = start(temp.path(), cx).await;
    assert_eq!(app.gate(cx), Gate::Failed(Failure::PinDamaged));
    app.act(cx, |window, _| {
        assert!(window.try_find("without-pin").is_none())
    });

    app.click(cx, "reset-app");
    app.act(cx, |window, cx| window.input("RESET", cx));
    app.click(cx, "reset");
    assert_eq!(app.gate(cx), Gate::FirstStart);
}

#[gpui_kit::test]
async fn tab_follows_the_screen(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = start(temp.path(), cx).await;
    app.enter(cx, PIN);
    app.act(cx, |window, cx| {
        window.input(PIN, cx);
        window.press("shift-tab", cx);
    });
    assert_eq!(app.focused(cx), "pin");
    assert_eq!(
        app.tab_from_here(cx, 3),
        ["repeat", "main-button", "without-pin"]
    );

    let locked = tempfile::tempdir().unwrap();
    with_pin(locked.path());
    let app = start(locked.path(), cx).await;
    app.act(cx, |window, cx| window.input(PIN, cx));
    assert_eq!(app.tab_from_here(cx, 2), ["main-button", "forgot"]);

    app.click(cx, "forgot");
    app.act(cx, |window, cx| window.input("RESET", cx));
    assert_eq!(app.tab_from_here(cx, 2), ["reset", "cancel-reset"]);
}
