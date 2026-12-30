//! The one dialog at a time over the window: it keeps the keyboard, Escape
//! closes it, and the keyboard returns to where it was.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::FocusTrapElement as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, Entity, ExternalPaths, Focusable as _, FontWeight,
    IntoElement, KeyDownEvent, Role, SharedString, Window,
};

use super::add_panel::AddPanel;
use super::app::Shredder;
use super::confirm::Confirm;
use super::elevate::ElevateDialog;
use super::rename::Rename;
use super::settings_page::{PinDialog, ProtectionOffDialog};
use super::stop_dialog::StopDialog;
use super::theme;

pub enum Modal {
    Add(AddPanel),
    Rename(Rename),
    /// Boxed: far larger than the others.
    Confirm(Box<Confirm>),
    ProtectionOff(ProtectionOffDialog),
    Stop(StopDialog),
    Pin(PinDialog),
    Elevate(ElevateDialog),
}

/// As long a preset name as the design lets one be typed.
const NAME_LIMIT: usize = 40;

/// The field of a preset's name.
pub fn name_input(
    name: &str,
    window: &mut Window,
    cx: &mut Context<Shredder>,
) -> Entity<InputState> {
    let name = name.to_owned();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Name")
            .default_value(name)
            .validate(|text, _| text.chars().count() <= NAME_LIMIT)
    })
}

/// The name field with the line that says what is wrong with the name.
pub fn name_field(
    input: &Entity<InputState>,
    error: Option<&'static str>,
    window: &Window,
    cx: &Context<Shredder>,
) -> impl IntoElement {
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    div()
        .flex_none()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(48.))
                .flex()
                .items_center()
                .px(px(2.))
                .rounded(px(8.))
                .bg(theme::BLACK)
                .border_1()
                .border_color(if focused {
                    theme::WHITE
                } else {
                    theme::BUTTON_LINE
                })
                .text_size(px(17.))
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(input).id("preset-name").appearance(false)),
                ),
        )
        .when_some(error, |this, error| {
            this.child(
                div()
                    .id("name-error")
                    .role(Role::Alert)
                    .aria_label(error)
                    .pt(px(6.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::ERROR)
                    .child(error),
            )
        })
}

impl Shredder {
    pub(super) fn open_modal(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) {
        self.return_focus = window.focused(cx);
        self.notice = None;
        let field = match &modal {
            Modal::Add(panel) => panel.name_field(),
            Modal::Rename(rename) => Some(rename.input.clone()),
            Modal::Confirm(_)
            | Modal::ProtectionOff(_)
            | Modal::Stop(_)
            | Modal::Pin(_)
            | Modal::Elevate(_) => None,
        };
        let pin_field = match &modal {
            Modal::Stop(dialog) => Some(dialog.field.clone()),
            Modal::Pin(dialog) => dialog.fields.first().cloned(),
            _ => None,
        };
        let protection_cancel = match &modal {
            Modal::ProtectionOff(dialog) => Some(dialog.cancel_focus.clone()),
            _ => None,
        };
        self.modal = Some(modal);
        if let Some(field) = pin_field {
            field.update(cx, |field, cx| field.focus(window, cx));
        } else if let Some(field) = field {
            field.update(cx, |field, cx| field.focus(window, cx));
        } else if let Some(focus) = protection_cancel {
            focus.focus(window, cx);
        } else {
            self.modal_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The open prompt is answered in its dialog.
        if matches!(&self.modal, Some(Modal::Elevate(dialog)) if dialog.busy) {
            return;
        }
        let Some(modal) = self.modal.take() else {
            return;
        };
        if let Modal::Pin(dialog) = modal {
            for field in dialog.fields {
                field.update(cx, |field, cx| field.wipe(window, cx));
            }
        }
        if let Some(focus) = self.return_focus.take() {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn render_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let height = window.viewport_size().height;
        let top = if height < px(620.) {
            8.
        } else if height < theme::SHORT_WINDOW {
            30.
        } else {
            70.
        };
        let (title, width, content) = match self.modal.as_ref()? {
            Modal::Confirm(confirm) => return Some(self.render_confirm(confirm, window, cx)),
            Modal::ProtectionOff(dialog) => {
                return Some(self.render_protection_off(dialog, window, cx))
            }
            Modal::Stop(dialog) => return Some(self.render_stop_dialog(dialog, cx)),
            Modal::Pin(dialog) => return Some(self.render_pin_dialog(dialog, cx)),
            Modal::Elevate(dialog) => return Some(self.render_elevate_dialog(dialog, cx)),
            Modal::Add(panel) => (
                self.panel_title(panel),
                560.,
                self.render_add_panel(panel, window, cx),
            ),
            Modal::Rename(rename) => (
                SharedString::from("Rename preset"),
                420.,
                self.render_rename(rename, window, cx),
            ),
        };
        let takes_files = matches!(self.modal, Some(Modal::Add(_)));
        let card = div()
            .id("dialog-card")
            .role(Role::Dialog)
            .aria_label(title)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_modal(window, cx);
                }
            }))
            .w_full()
            .max_w(px(width))
            .max_h_full()
            .flex()
            .flex_col()
            .pt(px(24.))
            .px(px(28.))
            .pb(px(16.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme::FRAME_LINE)
            .bg(theme::RESET_PANEL)
            .when(takes_files, |this| {
                this.group_drag_over::<ExternalPaths>("overlay", |style| {
                    style.border_color(theme::WHITE)
                })
            })
            .child(content)
            .focus_trap("dialog", &self.modal_focus);
        Some(
            div()
                .id("overlay")
                .absolute()
                .top(theme::TITLE_HEIGHT)
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .when(takes_files, |this| {
                    this.group("overlay").on_drop(cx.listener(
                        |this, paths: &ExternalPaths, _, cx| this.dropped(paths.paths(), cx),
                    ))
                })
                .flex()
                .justify_center()
                .items_start()
                .pt(px(top))
                .px(px(16.))
                .pb(px(16.))
                .bg(theme::SHADE)
                .child(card)
                .into_any_element(),
        )
    }
}
