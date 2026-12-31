use std::sync::Arc;

use futures::{channel::mpsc, StreamExt as _};
use gpui::ClipboardItem;
use gpui_kit::{App, Context, SharedString, SystemNotification, Window};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use super::super::app::{Page, Shredder};
use super::super::session::Gate;
use super::copy;

/// `icons/icon-256.png` at 64 x 64, as RGBA bytes: no image decoder is needed
/// for one picture.
const ICON: &[u8] = include_bytes!("../../../icons/tray-64.rgba");
const ICON_SIZE: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    DeleteSelected,
    ClearClipboard,
    Show,
    Settings,
    Quit,
}

pub struct Tray {
    _icon: tray_icon::TrayIcon,
    delete: MenuItem,
    settings: MenuItem,
}

pub(crate) fn install(window: &mut Window, cx: &mut Context<Shredder>) -> Option<Tray> {
    let icon = tray_icon::Icon::from_rgba(ICON.to_vec(), ICON_SIZE, ICON_SIZE)
        .map_err(|err| eprintln!("tray icon: {err}"))
        .ok()?;

    let menu = Menu::new();
    let delete = MenuItem::new(copy::DELETE_SELECTED, true, None);
    let clear = MenuItem::new(copy::CLEAR_CLIPBOARD, true, None);
    let show = MenuItem::new(copy::SHOW_WINDOW, true, None);
    let settings = MenuItem::new(copy::SETTINGS, true, None);
    let quit = MenuItem::new(copy::QUIT, true, None);
    for item in [
        &delete as &dyn tray_icon::menu::IsMenuItem,
        &PredefinedMenuItem::separator(),
        &clear as &dyn tray_icon::menu::IsMenuItem,
        &PredefinedMenuItem::separator(),
        &show as &dyn tray_icon::menu::IsMenuItem,
        &settings as &dyn tray_icon::menu::IsMenuItem,
        &PredefinedMenuItem::separator(),
        &quit as &dyn tray_icon::menu::IsMenuItem,
    ] {
        menu.append(item)
            .map_err(|err| eprintln!("tray menu: {err}"))
            .ok()?;
    }

    let tray = TrayIconBuilder::new()
        .with_tooltip(copy::TOOLTIP)
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|err| eprintln!("tray: {err}"))
        .ok()?;

    let actions = [
        (delete.id().clone(), TrayAction::DeleteSelected),
        (clear.id().clone(), TrayAction::ClearClipboard),
        (show.id().clone(), TrayAction::Show),
        (settings.id().clone(), TrayAction::Settings),
        (quit.id().clone(), TrayAction::Quit),
    ];
    // The handlers may run on a thread of the tray's own, so they only pass the
    // choice on. Waiting here takes no thread away from the rest of the app.
    let (choose, mut chosen) = mpsc::unbounded();
    let click = choose.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some((_, action)) = actions.iter().find(|(id, _)| *id == event.id) {
            let _ = choose.unbounded_send(*action);
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let _ = click.unbounded_send(TrayAction::Show);
        }
    }));
    cx.spawn_in(window, async move |this, cx| {
        while let Some(action) = chosen.next().await {
            let keep = this
                .update_in(cx, |this, window, cx| {
                    this.apply_tray_action(action, window, cx)
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        }
    })
    .detach();

    Some(Tray {
        _icon: tray,
        delete,
        settings,
    })
}

impl Tray {
    pub fn sync(&self, view: &Shredder) {
        let running = view.running();
        let open = view.gate == Gate::Open;
        // Runs with every frame, so the system menu is touched only on a change.
        for (item, enabled) in [(&self.delete, !running), (&self.settings, open && !running)] {
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
        }
    }
}

impl Shredder {
    pub(crate) fn sync_tray(&self) {
        if let Some(tray) = &self.tray {
            tray.sync(self);
        }
    }

    pub fn apply_tray_action(
        &mut self,
        action: TrayAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            TrayAction::Show => {
                window.activate_window();
            }
            TrayAction::DeleteSelected => {
                window.activate_window();
                if self.gate == Gate::Open && self.modal.is_none() && self.deletion.is_none() {
                    self.ask_to_delete(window, cx);
                }
            }
            TrayAction::Settings => {
                window.activate_window();
                if self.gate == Gate::Open && !self.running() {
                    self.show(Page::Settings, cx);
                }
            }
            TrayAction::ClearClipboard => {
                self.clear_clipboard(cx);
            }
            TrayAction::Quit => {
                if super::closing::may_close(self, cx) {
                    cx.quit();
                    return false;
                }
                window.activate_window();
            }
        }
        true
    }

    pub(crate) fn clear_clipboard(&mut self, cx: &mut Context<Self>) {
        let text = if empty_clipboard(cx) {
            copy::CLIPBOARD_CLEARED
        } else {
            copy::CLIPBOARD_NOT_CLEARED
        };
        cx.show_system_notification(SystemNotification {
            tag: SharedString::from("clipboard"),
            title: SharedString::from(copy::TOOLTIP),
            body: SharedString::from(text),
            actions: Vec::new(),
        });
        self.say(text, cx);
    }
}

/// Empties the clipboard and looks again. `true` only when nothing is left.
pub(crate) fn empty_clipboard(cx: &mut App) -> bool {
    let nothing = || ClipboardItem {
        entries: Vec::new(),
    };
    cx.write_to_clipboard(nothing());
    if clipboard_is_empty(cx) {
        return true;
    }
    cx.write_to_clipboard(if cfg!(windows) {
        nothing()
    } else {
        // A system that did not empty the clipboard may still accept an
        // explicit empty string.
        ClipboardItem::new_string(String::new())
    });
    clipboard_is_empty(cx)
}

/// GPUI reads nothing both from an empty clipboard and from one that another
/// program holds open or that has a format it does not know, so Windows itself
/// is asked.
#[cfg(all(windows, not(test)))]
fn clipboard_is_empty(_: &App) -> bool {
    // SAFETY: takes no arguments and needs no open clipboard.
    unsafe { windows_sys::Win32::System::DataExchange::CountClipboardFormats() == 0 }
}

#[cfg(not(all(windows, not(test))))]
fn clipboard_is_empty(cx: &App) -> bool {
    match cx.read_from_clipboard() {
        Some(item) => item.entries().is_empty() || item.text().is_some_and(|t| t.is_empty()),
        // GPUI always clears it on macOS. Elsewhere it gives back what it has
        // written, so nothing at all means that the write did not arrive.
        None => cfg!(target_os = "macos"),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use tempfile::tempdir;

    use super::super::super::app::Page;
    use super::super::super::edit::tests::{
        empty_computer, file, open, path_item, preset, running_deletion, session,
    };
    use super::super::super::session::Gate;
    use super::TrayAction;
    use crate::core::vault::PathKind;

    #[gpui_kit::test]
    async fn locked_state_only_shows_window(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let session = session(dir.path(), empty_computer(dir.path()));
        let app = open(session, cx).await;
        app.update(cx, |view, _, _| view.gate = Gate::Locked);
        app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::DeleteSelected, window, cx);
        });
        app.read(cx, |view| {
            assert!(view.modal.is_none());
            assert_eq!(view.gate, Gate::Locked);
        });
        app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::Settings, window, cx);
        });
        app.read(cx, |view| assert_eq!(view.page, Page::Files));
    }

    #[gpui_kit::test]
    async fn ready_delete_opens_confirmation(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let kept = file(dir.path(), "court.txt");
        let session = session(dir.path(), empty_computer(dir.path()));
        preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
        let app = open(session, cx).await;
        app.wait(cx, |view| !view.selection.entries.is_empty());
        app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::DeleteSelected, window, cx);
        });
        app.read(cx, |view| assert!(view.modal.is_some()));
    }

    #[gpui_kit::test]
    async fn dialog_open_delete_only_shows_window(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let kept = file(dir.path(), "court.txt");
        let session = session(dir.path(), empty_computer(dir.path()));
        preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
        let app = open(session, cx).await;
        app.wait(cx, |view| !view.selection.entries.is_empty());
        app.update(cx, |view, window, cx| view.open_new(window, cx));
        assert!(app.read(cx, |view| view.modal.is_some()));
        app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::DeleteSelected, window, cx);
        });
        // Dialog stays; no deletion confirmation replaces it.
        app.read(cx, |view| {
            assert!(matches!(
                view.modal,
                Some(super::super::super::modal::Modal::Add(_))
            ));
        });
    }

    #[gpui_kit::test]
    async fn running_delete_does_not_start_another(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let kept = file(dir.path(), "court.txt");
        let session = session(dir.path(), empty_computer(dir.path()));
        preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
        let app = open(session, cx).await;
        app.wait(cx, |view| !view.selection.entries.is_empty());
        app.update(cx, |view, _, _| {
            view.deletion = Some(running_deletion(view));
        });
        app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::DeleteSelected, window, cx);
        });
        app.read(cx, |view| {
            assert!(view.deletion.as_ref().is_some_and(|d| d.running()));
            assert!(view.modal.is_none());
        });
    }

    #[gpui_kit::test]
    async fn settings_only_when_open_and_not_running(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let session = session(dir.path(), empty_computer(dir.path()));
        let app = open(session, cx).await;
        app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::Settings, window, cx);
        });
        app.read(cx, |view| assert_eq!(view.page, Page::Settings));

        app.update(cx, |view, _, _| {
            view.deletion = Some(running_deletion(view))
        });
        app.update(cx, |view, window, cx| {
            view.show(Page::Files, cx);
            view.apply_tray_action(TrayAction::Settings, window, cx);
        });
        app.read(cx, |view| assert_eq!(view.page, Page::Files));
    }

    #[gpui_kit::test]
    async fn clear_clipboard_reports_result(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let session = session(dir.path(), empty_computer(dir.path()));
        let app = open(session, cx).await;
        app.update(cx, |view, _window, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("secret".into()));
            view.clear_clipboard(cx);
        });
        app.read(cx, |view| {
            assert!(view
                .log
                .last_text(crate::core::settings::PathDisplay::Full)
                .contains("Clipboard"));
        });
        app.update(cx, |_view, _window, cx| {
            let item = cx.read_from_clipboard();
            let empty = match item {
                None => true,
                Some(item) => {
                    item.entries().is_empty() || item.text().is_some_and(|t| t.is_empty())
                }
            };
            assert!(empty);
        });
    }

    #[gpui_kit::test]
    async fn quit_refuses_while_running(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let kept = file(dir.path(), "court.txt");
        let session = session(dir.path(), empty_computer(dir.path()));
        preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
        let app = open(session, cx).await;
        app.wait(cx, |view| !view.selection.entries.is_empty());
        app.update(cx, |view, _, _| {
            view.deletion = Some(running_deletion(view));
        });
        let kept_going = app.update(cx, |view, window, cx| {
            view.apply_tray_action(TrayAction::Quit, window, cx)
        });
        assert!(kept_going);
        app.read(cx, |view| {
            assert!(view.deletion.as_ref().is_some_and(|d| d.running()));
        });
    }
}
