use gpui::ClipboardItem;
use gpui_kit::{AppContext as _, Context, SharedString, SystemNotification, Window};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use super::super::app::{Page, Shredder};
use super::super::session::Gate;
use super::copy;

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
    let icon = tray_icon::Icon::from_rgba(
        super::icon::RGBA.to_vec(),
        super::icon::WIDTH,
        super::icon::HEIGHT,
    )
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
        .build()
        .map_err(|err| eprintln!("tray: {err}"))
        .ok()?;

    let delete_id = delete.id().clone();
    let clear_id = clear.id().clone();
    let show_id = show.id().clone();
    let settings_id = settings.id().clone();
    let quit_id = quit.id().clone();

    cx.spawn_in(window, async move |this, cx| loop {
        let got = cx
            .background_spawn(async move { MenuEvent::receiver().recv() })
            .await;
        let Ok(event) = got else {
            break;
        };
        let action = if event.id == delete_id {
            Some(TrayAction::DeleteSelected)
        } else if event.id == clear_id {
            Some(TrayAction::ClearClipboard)
        } else if event.id == show_id {
            Some(TrayAction::Show)
        } else if event.id == settings_id {
            Some(TrayAction::Settings)
        } else if event.id == quit_id {
            Some(TrayAction::Quit)
        } else {
            None
        };
        let Some(action) = action else {
            continue;
        };
        let keep = this
            .update_in(cx, |this, window, cx| {
                this.apply_tray_action(action, window, cx)
            })
            .unwrap_or(false);
        if !keep {
            break;
        }
    })
    .detach();

    cx.spawn_in(window, async move |this, cx| loop {
        let got = cx
            .background_spawn(async move { TrayIconEvent::receiver().recv() })
            .await;
        let Ok(event) = got else {
            break;
        };
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let keep = this
                .update_in(cx, |this, window, cx| {
                    this.apply_tray_action(TrayAction::Show, window, cx)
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
        self.delete.set_enabled(!running);
        self.settings.set_enabled(open && !running);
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
        cx.write_to_clipboard(ClipboardItem {
            entries: Vec::new(),
        });
        let cleared = match cx.read_from_clipboard() {
            None => true,
            Some(item) => item.entries().is_empty(),
        };
        let text = if cleared {
            copy::CLIPBOARD_CLEARED
        } else {
            // A system that did not empty the clipboard may still accept an
            // explicit empty string.
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            let now_empty = match cx.read_from_clipboard() {
                None => true,
                Some(item) => {
                    item.entries().is_empty() || item.text().is_some_and(|t| t.is_empty())
                }
            };
            if now_empty {
                copy::CLIPBOARD_CLEARED
            } else {
                copy::CLIPBOARD_NOT_CLEARED
            }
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
