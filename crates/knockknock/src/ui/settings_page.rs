//! The settings page: stored values, one short line per value, and a dialog
//! before protection is turned off.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui_kit::component::link::Link;
use gpui_kit::component::FocusTrapElement as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Context, FontWeight, IntoElement, KeyDownEvent, Role,
    SharedString, Window,
};

use super::app::Shredder;
use super::button::red;
use super::check::ShimmerCheck;
use super::confirm::view::action;
use super::log_book::paths::display;
use super::modal::Modal;
use super::segmented::Segmented;
use super::theme;
use crate::core::elevation::{may_be_admin, open_page_as_user};
use crate::core::settings::{PathDisplay, ProtectionOffConfirmed, Settings, SettingsStore};
use crate::core::{DataDir, DeletionMethod, WriteCheck};

pub(super) use pin::PinDialog;

mod pin;

const EXAMPLE_PATH: &str = r"C:\Users\User\Documents\notes.txt";
const SOURCE_URL: &str = env!("CARGO_PKG_REPOSITORY");
const DELETING: &str = "Can be changed after the deletion";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingKey {
    Overwrite,
    WriteCheck,
    ProtectSystemFiles,
    PathDisplay,
    AutoClearLog,
}

impl SettingKey {
    fn index(self) -> usize {
        match self {
            Self::Overwrite => 0,
            Self::WriteCheck => 1,
            Self::ProtectSystemFiles => 2,
            Self::PathDisplay => 3,
            Self::AutoClearLog => 4,
        }
    }
}

enum Op {
    Overwrite(DeletionMethod),
    WriteCheck(WriteCheck),
    EnableProtection,
    DisableProtection(ProtectionOffConfirmed),
    PathDisplay(PathDisplay),
    AutoClearLog(bool),
}

impl Op {
    fn key(&self) -> SettingKey {
        match self {
            Self::Overwrite(_) => SettingKey::Overwrite,
            Self::WriteCheck(_) => SettingKey::WriteCheck,
            Self::EnableProtection | Self::DisableProtection(_) => SettingKey::ProtectSystemFiles,
            Self::PathDisplay(_) => SettingKey::PathDisplay,
            Self::AutoClearLog(_) => SettingKey::AutoClearLog,
        }
    }

    fn apply(self, store: &mut SettingsStore) -> Result<(), crate::core::settings::SaveError> {
        match self {
            Self::Overwrite(value) => store.set_overwrite_method(value),
            Self::WriteCheck(value) => store.set_write_check(value),
            Self::EnableProtection => store.enable_protection(),
            Self::DisableProtection(confirmed) => store.disable_protection(confirmed),
            Self::PathDisplay(value) => store.set_path_display(value),
            Self::AutoClearLog(value) => store.set_auto_clear_log(value),
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    store: Option<Arc<Mutex<SettingsStore>>>,
    current: Option<Settings>,
    saving: bool,
    queued: VecDeque<Op>,
    error: [bool; 5],
    /// What the last PIN change left to say.
    pin_note: Option<&'static str>,
}

/// Opens the project's page in the browser, only on a click. The browser never
/// gets this app's administrator rights.
fn source_link(cx: &Context<Shredder>) -> impl IntoElement {
    Link::new("source")
        .text_color(theme::TEXT)
        .child("open source")
        .on_click(cx.listener(|this, _, _, cx| {
            if !may_be_admin() {
                cx.open_url(SOURCE_URL);
            } else if let Err(error) = open_page_as_user(SOURCE_URL) {
                eprintln!("open page: {error}");
                this.tell("Can't open the browser without administrator rights", cx);
            }
        }))
}

impl State {
    pub fn is_loaded(&self) -> bool {
        self.current.is_some()
    }

    fn load(&mut self, dir: DataDir) {
        if self.current.is_some() {
            return;
        }
        let store = SettingsStore::load(dir);
        self.current = Some(store.settings());
        self.store = Some(Arc::new(Mutex::new(store)));
    }

    fn current(&self) -> Settings {
        self.current.unwrap_or_default()
    }

    fn error_for(&self, key: SettingKey) -> bool {
        self.error[key.index()]
    }

    fn set_error(&mut self, key: SettingKey, value: bool) {
        self.error[key.index()] = value;
    }

    fn clear_error(&mut self, key: SettingKey) {
        self.set_error(key, false);
    }
}

pub(super) struct ProtectionOffDialog {
    pub cancel_focus: gpui_kit::FocusHandle,
    pub confirm_focus: gpui_kit::FocusHandle,
}

impl ProtectionOffDialog {
    pub fn new(cx: &mut Context<Shredder>) -> Self {
        Self {
            cancel_focus: cx.focus_handle().tab_stop(true),
            confirm_focus: cx.focus_handle().tab_stop(true),
        }
    }
}

impl Shredder {
    pub(super) fn ensure_settings_loaded(&mut self) {
        if self.settings_page.is_loaded() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        self.settings_page.load(session.dir.clone());
    }

    pub(super) fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_settings_loaded();
        let settings = self.settings_page.current();
        let deleting = self.running();
        let save_error = |key: SettingKey| {
            self.settings_page
                .error_for(key)
                .then_some("Couldn't save this setting")
        };

        let overwrite_desc = overwrite_desc(settings.overwrite_method);
        let check_desc = write_check_desc(settings.write_check);
        let path_desc = path_example(settings.path_display);
        let view = cx.entity().clone();

        let overwrite_pick = {
            let view = view.clone();
            move |idx: usize, _window: &mut Window, cx: &mut App| {
                let method = if idx == 0 {
                    DeletionMethod::Automatic
                } else {
                    DeletionMethod::LegacyThreePass
                };
                view.update(cx, |this, cx| {
                    this.apply_setting(Op::Overwrite(method), cx);
                });
            }
        };
        let check_pick = {
            let view = view.clone();
            move |idx: usize, _window: &mut Window, cx: &mut App| {
                let value = match idx {
                    0 => WriteCheck::Off,
                    1 => WriteCheck::Spot,
                    _ => WriteCheck::Full,
                };
                view.update(cx, |this, cx| {
                    this.apply_setting(Op::WriteCheck(value), cx);
                });
            }
        };
        let path_pick = {
            let view = view.clone();
            move |idx: usize, _window: &mut Window, cx: &mut App| {
                let value = match idx {
                    0 => PathDisplay::Full,
                    1 => PathDisplay::Numbered,
                    _ => PathDisplay::PartlyHidden,
                };
                view.update(cx, |this, cx| {
                    this.apply_setting(Op::PathDisplay(value), cx);
                });
            }
        };

        let content = div()
            .id("settings-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(28.))
            .pt(px(24.))
            .pb(px(16.))
            .child(
                div()
                    .max_w(px(760.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .mb(px(12.))
                            .text_size(px(46.))
                            .line_height(gpui_kit::relative(1.08))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(group(
                        "Deletion",
                        vec![
                            row_shell(
                                "Overwrite",
                                overwrite_desc.into(),
                                None,
                                save_error(SettingKey::Overwrite),
                                deleting.then_some(DELETING),
                                Segmented::new(
                                    "setting-overwrite",
                                    "Overwrite",
                                    vec!["Automatic", "3 passes"],
                                    overwrite_index(settings.overwrite_method),
                                    overwrite_pick,
                                )
                                .disabled(deleting)
                                .into_any_element(),
                            ),
                            row_shell(
                                "Check after writing",
                                check_desc.into(),
                                None,
                                save_error(SettingKey::WriteCheck),
                                deleting.then_some(DELETING),
                                Segmented::new(
                                    "setting-write-check",
                                    "Check after writing",
                                    vec!["Off", "Spot", "Full"],
                                    write_check_index(settings.write_check),
                                    check_pick,
                                )
                                .disabled(deleting)
                                .into_any_element(),
                            ),
                            row_shell(
                                "Protect system files",
                                "Refuses system files, whole drives and other people\u{2019}s files".into(),
                                None,
                                save_error(SettingKey::ProtectSystemFiles),
                                deleting.then_some(DELETING),
                                div()
                                    .flex_none()
                                    .mr(px(-10.))
                                    .when(deleting, |this| this.opacity(0.45))
                                    .child(
                                        ShimmerCheck::new(
                                            "setting-protect-system-files",
                                            "Protect system files",
                                            settings.protect_system_files,
                                            self.light,
                                            cx.listener(|this, _, window, cx| {
                                                this.toggle_protection(window, cx);
                                            }),
                                        )
                                        .height(px(44.)),
                                    )
                                    .into_any_element(),
                            ),
                        ],
                    ))
                    .child(self.render_pin_group(cx))
                    .child(group(
                        "Log",
                        vec![
                            row_shell(
                                "File names in the log",
                                path_desc,
                                Some(theme::MONO),
                                save_error(SettingKey::PathDisplay),
                                None,
                                Segmented::new(
                                    "setting-path-display",
                                    "File names in the log",
                                    vec!["Full path", "Numbers", "Part hidden"],
                                    path_display_index(settings.path_display),
                                    path_pick,
                                )
                                .into_any_element(),
                            ),
                            row_shell(
                                "Clear the log after each deletion",
                                SharedString::default(),
                                None,
                                save_error(SettingKey::AutoClearLog),
                                None,
                                div()
                                    .flex_none()
                                    .mr(px(-10.))
                                    .child(
                                        ShimmerCheck::new(
                                            "setting-auto-clear-log",
                                            "Clear the log after each deletion",
                                            settings.auto_clear_log,
                                            self.light,
                                            {
                                                let view = view.clone();
                                                move |_: &gpui_kit::ClickEvent,
                                                      _window: &mut Window,
                                                      cx: &mut App| {
                                                    view.update(cx, |this, cx| {
                                                        let next = !this
                                                            .settings_page
                                                            .current()
                                                            .auto_clear_log;
                                                        this.apply_setting(Op::AutoClearLog(next), cx);
                                                    });
                                                }
                                            },
                                        )
                                        .height(px(44.)),
                                    )
                                    .into_any_element(),
                            ),
                        ],
                    ))
                    .child(
                        div()
                            .mt(px(22.))
                            .mb(px(8.))
                            .text_size(px(14.))
                            .text_color(theme::MUTED)
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .child(concat!("KnockKnock ", env!("CARGO_PKG_VERSION"), ", "))
                            .child(source_link(cx))
                            .child(". You are responsible for what you delete."),
                    ),
            );
        content
    }

    fn apply_setting(&mut self, op: Op, cx: &mut Context<Self>) {
        // The run keeps the choices it began with, so the page must not claim others.
        if self.running() && !matches!(op, Op::PathDisplay(_) | Op::AutoClearLog(_)) {
            return;
        }
        let Some(store) = self.settings_page.store.clone() else {
            return;
        };
        let key = op.key();
        if self.settings_page.saving {
            self.settings_page.queued.push_back(op);
            self.settings_page.clear_error(key);
            cx.notify();
            return;
        }
        self.start_op(store, op, cx);
    }

    fn start_op(&mut self, store: Arc<Mutex<SettingsStore>>, op: Op, cx: &mut Context<Self>) {
        let key = op.key();
        self.settings_page.saving = true;
        self.settings_page.clear_error(key);
        let task = cx.background_spawn(async move {
            let mut store = store.lock().unwrap_or_else(|error| error.into_inner());
            let result = op.apply(&mut store);
            let settings = store.settings();
            (result.is_ok(), settings)
        });
        cx.spawn(async move |this, cx| {
            let (ok, settings) = task.await;
            this.update(cx, |this, cx| {
                this.finish_op(key, settings, ok, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_op(&mut self, key: SettingKey, settings: Settings, ok: bool, cx: &mut Context<Self>) {
        self.settings_page.saving = false;
        self.settings_page.current = Some(settings);
        self.path_display = settings.path_display;
        self.settings_page.set_error(key, !ok);
        if let Some(next) = self.settings_page.queued.pop_front() {
            if let Some(store) = self.settings_page.store.clone() {
                self.start_op(store, next, cx);
                return;
            }
        }
        cx.notify();
    }

    fn toggle_protection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let current = self.settings_page.current();
        if !current.protect_system_files {
            self.apply_setting(Op::EnableProtection, cx);
            return;
        }
        let dialog = ProtectionOffDialog::new(cx);
        let focus = dialog.cancel_focus.clone();
        self.open_modal(Modal::ProtectionOff(dialog), window, cx);
        focus.focus(window, cx);
    }

    pub(super) fn confirm_protection_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() || !matches!(self.modal, Some(Modal::ProtectionOff(_))) {
            return;
        }
        let confirmed = ProtectionOffConfirmed;
        self.close_modal(window, cx);
        self.apply_setting(Op::DisableProtection(confirmed), cx);
    }

    pub(super) fn render_protection_off(
        &self,
        dialog: &ProtectionOffDialog,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = "Turn off system file protection?";
        let body = "System files, other users' files, drive roots, and your home folder will no longer be protected.";
        div()
            .id("overlay")
            .absolute()
            .top(theme::TITLE_HEIGHT)
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(70.))
            .px(px(16.))
            .pb(px(16.))
            .bg(theme::SHADE)
            .child(
                div()
                    .id("dialog-card")
                    .role(Role::Dialog)
                    .aria_label(title)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.close_modal(window, cx);
                        }
                    }))
                    .w_full()
                    .max_w(px(520.))
                    .flex()
                    .flex_col()
                    .pt(px(24.))
                    .px(px(28.))
                    .pb(px(20.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::FRAME_LINE)
                    .bg(theme::RESET_PANEL)
                    .child(
                        div()
                            .text_size(px(29.))
                            .line_height(gpui_kit::relative(1.1))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .mt(px(10.))
                            .text_size(px(16.))
                            .text_color(theme::SOFT)
                            .child(body),
                    )
                    .child(
                        div()
                            .mt(px(20.))
                            .flex()
                            .gap(px(10.))
                            .child(
                                action(
                                    "protection-off-confirm",
                                    "Turn off".into(),
                                    &dialog.confirm_focus,
                                )
                                .flex_grow(1.)
                                .map(|this| red(this, self.light, true))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.confirm_protection_off(window, cx);
                                    },
                                )),
                            )
                            .child(
                                action(
                                    "protection-off-cancel",
                                    "Cancel".into(),
                                    &dialog.cancel_focus,
                                )
                                .flex_grow(1.)
                                .border_1()
                                .border_color(theme::BUTTON_LINE)
                                .bg(theme::BLACK)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.close_modal(window, cx);
                                    },
                                )),
                            ),
                    )
                    .focus_trap("dialog", &dialog.cancel_focus),
            )
            .into_any_element()
    }
}

fn group(title: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    div()
        .pt(px(18.))
        .flex()
        .flex_col()
        .child(
            div()
                .mb(px(4.))
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .children(rows)
        .into_any_element()
}

fn row_shell(
    name: &'static str,
    description: SharedString,
    desc_font: Option<&'static str>,
    error: Option<&'static str>,
    note: Option<&'static str>,
    control: AnyElement,
) -> AnyElement {
    let desc: SharedString = if let Some(error) = error {
        error.into()
    } else if let Some(note) = note {
        note.into()
    } else {
        description.clone()
    };
    let show_desc = error.is_some() || note.is_some() || !description.is_empty();
    let desc_color = if error.is_some() {
        theme::ERROR
    } else {
        theme::MUTED
    };

    div()
        .min_h(px(64.))
        .py(px(10.))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .border_b_1()
        .border_color(theme::HAIRLINE)
        .child(
            div()
                .flex_1()
                .min_w(px(220.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .when(show_desc, |this| {
                    this.child(
                        div()
                            .mt(px(2.))
                            .text_size(px(14.))
                            .text_color(desc_color)
                            .when_some(desc_font, |this, font| this.font_family(font))
                            .child(desc),
                    )
                }),
        )
        .child(control)
        .into_any_element()
}

fn overwrite_index(method: DeletionMethod) -> usize {
    match method {
        DeletionMethod::Automatic => 0,
        DeletionMethod::LegacyThreePass => 1,
    }
}

fn overwrite_desc(method: DeletionMethod) -> &'static str {
    match method {
        DeletionMethod::Automatic => "One pass, then delete",
        DeletionMethod::LegacyThreePass => {
            "Only if everything chosen is on hard disks, otherwise one pass"
        }
    }
}

fn write_check_index(value: WriteCheck) -> usize {
    match value {
        WriteCheck::Off => 0,
        WriteCheck::Spot => 1,
        WriteCheck::Full => 2,
    }
}

fn write_check_desc(value: WriteCheck) -> &'static str {
    match value {
        WriteCheck::Off => "No check",
        WriteCheck::Spot => "Reads back parts of big files and all of small ones",
        WriteCheck::Full => "Reads back every file. Slower",
    }
}

fn path_display_index(value: PathDisplay) -> usize {
    match value {
        PathDisplay::Full => 0,
        PathDisplay::Numbered => 1,
        PathDisplay::PartlyHidden => 2,
    }
}

fn path_example(value: PathDisplay) -> SharedString {
    display(Path::new(EXAMPLE_PATH), value, 1).into()
}

#[cfg(test)]
mod tests;
