//! The PIN switch, "Change PIN" and their dialog. The rules are the core's; the
//! switch shows what the core holds, never what was asked for.

use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::{Disableable as _, FocusTrapElement as _};
use gpui_kit::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, Context, Entity,
    FocusHandle, FontWeight, IntoElement, KeyDownEvent, Role, Subscription, Window,
};

use super::super::app::Shredder;
use super::super::button::framed;
use super::super::check::ShimmerCheck;
use super::super::confirm::view::action;
use super::super::gate::submit::{self, Notes, Problem};
use super::super::modal::Modal;
use super::super::pin_entry::{PinEntry, Submitted};
use super::super::theme;
use super::{group, row_shell, DELETING};
use crate::core::pin::Pin;
use crate::core::vault::Mode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum PinAction {
    TurnOn,
    Change,
    TurnOff,
}

pub(in crate::ui) struct PinDialog {
    action: PinAction,
    /// The current PIN where one is asked, then the new one twice.
    pub fields: Vec<Entity<PinEntry>>,
    /// The core is at work: nothing else is started and the dialog stays.
    pub busy: bool,
    cancel_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl PinDialog {
    fn ready(&self, cx: &gpui_kit::App) -> bool {
        !self.busy
            && self.fields.iter().all(|field| {
                let field = field.read(cx);
                field.is_complete(cx) && !field.is_waiting()
            })
    }
}

/// The new PIN if both fields hold it. Both fields are emptied.
fn new_pin(
    first: &Entity<PinEntry>,
    again: &Entity<PinEntry>,
    window: &mut Window,
    cx: &mut Context<Shredder>,
) -> Option<Pin> {
    let pin = first.update(cx, |field, cx| field.take(window, cx));
    let repeated = again.update(cx, |field, cx| field.take(window, cx));
    match (pin, repeated) {
        (Some(pin), Some(repeated)) if pin.digits() == repeated.digits() => Some(pin),
        _ => {
            again.update(cx, |field, cx| field.say("The PINs are different", cx));
            first.update(cx, |field, cx| field.focus(window, cx));
            None
        }
    }
}

impl Shredder {
    fn pin_on(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| matches!(session.presets.mode(), Mode::Saved))
    }

    pub(super) fn render_pin_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.pin_on();
        let deleting = self.running();
        let note = deleting.then_some(DELETING);
        let description = if on {
            "To open the app, delete and stop"
        } else {
            "Without a PIN, presets are gone when you close the app"
        };
        let mut rows = vec![row_shell(
            "Ask for PIN",
            description.into(),
            None,
            self.settings_page.pin_note,
            note,
            div()
                .flex_none()
                .mr(px(-10.))
                .when(deleting, |this| this.opacity(0.45))
                .child(
                    ShimmerCheck::new(
                        "setting-pin",
                        "Ask for PIN",
                        on,
                        self.light,
                        cx.listener(move |this, _, window, cx| {
                            let action = if this.pin_on() {
                                PinAction::TurnOff
                            } else {
                                PinAction::TurnOn
                            };
                            this.open_pin_dialog(action, window, cx);
                        }),
                    )
                    .height(px(44.)),
                )
                .into_any_element(),
        )];
        if on {
            rows.push(row_shell(
                "Change PIN",
                Default::default(),
                None,
                None,
                note,
                framed("setting-change-pin", cx)
                    .px(px(16.))
                    .child("Change")
                    .disabled(deleting)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_pin_dialog(PinAction::Change, window, cx);
                    }))
                    .into_any_element(),
            ));
        }
        group("PIN", rows)
    }

    pub(in crate::ui) fn open_pin_dialog(
        &mut self,
        action: PinAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.running() || self.modal.is_some() {
            return;
        }
        let Some(pins) = self.session.as_ref().map(|session| session.pins.clone()) else {
            return;
        };
        // The label, and whether the line for messages is under the field.
        let labels: &[(&str, bool)] = match action {
            PinAction::TurnOn => &[("PIN", false), ("Repeat PIN", true)],
            PinAction::Change => &[
                ("Current PIN", true),
                ("New PIN", false),
                ("Repeat new PIN", true),
            ],
            PinAction::TurnOff => &[("PIN", true)],
        };
        let mut fields = Vec::new();
        let mut subscriptions = Vec::new();
        for (index, &(label, line)) in labels.iter().enumerate() {
            let pins = pins.clone();
            let field = cx.new(|cx| {
                let field = PinEntry::new(label, pins, window, cx);
                if line {
                    field
                } else {
                    field.without_line()
                }
            });
            subscriptions.push(cx.subscribe_in(
                &field,
                window,
                move |this, _, _: &Submitted, window, cx| this.pin_enter(index, window, cx),
            ));
            subscriptions.push(cx.observe(&field, |_, _, cx| cx.notify()));
            fields.push(field);
        }
        // A wait survives a restart.
        if action != PinAction::TurnOn {
            fields[0].update(cx, |field, cx| field.watch_wait(cx));
        }
        self.settings_page.pin_note = None;
        let dialog = PinDialog {
            action,
            fields,
            busy: false,
            cancel_focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        };
        self.open_modal(Modal::Pin(dialog), window, cx);
    }

    /// Enter in a field leads to the next one while that is not filled.
    fn pin_enter(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Pin(dialog)) = &self.modal else {
            return;
        };
        if let Some(next) = dialog.fields.get(index + 1).cloned() {
            if !next.read(cx).is_complete(cx) {
                next.update(cx, |field, cx| field.focus(window, cx));
                return;
            }
        }
        self.submit_pin_dialog(window, cx);
    }

    pub(super) fn submit_pin_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Pin(dialog)) = &self.modal else {
            return;
        };
        if self.running() || !dialog.ready(cx) {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let (pins, presets) = (session.pins.clone(), session.presets.clone());
        let (action, fields) = (dialog.action, dialog.fields.clone());
        let work = match action {
            PinAction::TurnOn => {
                let Some(new) = new_pin(&fields[0], &fields[1], window, cx) else {
                    return;
                };
                cx.background_spawn(async move { submit::turn_on(&presets, new) })
            }
            PinAction::Change => {
                let Some(new) = new_pin(&fields[1], &fields[2], window, cx) else {
                    return;
                };
                let Some(current) = fields[0].update(cx, |field, cx| field.take(window, cx)) else {
                    return;
                };
                cx.background_spawn(async move { submit::change(&pins, &presets, current, new) })
            }
            PinAction::TurnOff => {
                let Some(current) = fields[0].update(cx, |field, cx| field.take(window, cx)) else {
                    return;
                };
                cx.background_spawn(async move { submit::turn_off(&pins, &presets, current) })
            }
        };
        self.set_pin_busy(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = work.await;
            this.update_in(cx, |this, window, cx| {
                this.pin_answered(answer, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_pin_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if let Some(Modal::Pin(dialog)) = &mut self.modal {
            dialog.busy = busy;
            for field in &dialog.fields {
                field.update(cx, |field, cx| field.set_checking(busy, cx));
            }
        }
        cx.notify();
    }

    fn pin_answered(
        &mut self,
        answer: Result<Notes, Problem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_pin_busy(false, cx);
        let fields = match &self.modal {
            Some(Modal::Pin(dialog)) => dialog.fields.clone(),
            _ => Vec::new(),
        };
        let (Some(first), Some(last)) = (fields.first(), fields.last()) else {
            return;
        };
        match answer {
            Ok(notes) => {
                for note in &notes {
                    self.log.say(*note);
                }
                // Done, but something about it has to be seen on the page too.
                self.settings_page.pin_note = notes.first().copied();
                self.close_modal(window, cx);
                return;
            }
            Err(Problem::Changed) => {
                self.settings_page.pin_note = Some("The PIN settings changed. Try again");
                self.close_modal(window, cx);
                return;
            }
            Err(Problem::Wrong(after)) => first.update(cx, |field, cx| {
                field.wrong(after, cx);
                field.watch_wait(cx);
            }),
            Err(Problem::Waiting(wait)) => {
                first.update(cx, |field, cx| field.wait_for(wait, cx));
            }
            Err(Problem::Say { text, .. }) => last.update(cx, |field, cx| field.say(text, cx)),
        }
        first.update(cx, |field, cx| field.focus(window, cx));
    }

    pub(in crate::ui) fn render_pin_dialog(
        &self,
        dialog: &PinDialog,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, body, ok) = match dialog.action {
            PinAction::TurnOn => (
                "Set a PIN",
                "6 to 32 digits. If you forget it, your presets are lost. Your files stay.",
                "Save PIN",
            ),
            PinAction::Change => ("Change PIN", "6 to 32 digits", "Save PIN"),
            PinAction::TurnOff => (
                "Turn off the PIN?",
                "The saved copy is erased: presets are kept only until you close the app.",
                "Turn off",
            ),
        };
        let ready = dialog.ready(cx);
        let busy = dialog.busy;
        let confirm = action("pin-confirm", ok.into(), &self.modal_focus)
            .flex_grow(2.2)
            .map(|this| {
                if dialog.action == PinAction::TurnOff {
                    this.border_2()
                        .border_color(theme::RED_LINE)
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(theme::RED_TOP, 0.),
                            linear_color_stop(theme::RED_BOTTOM, 1.),
                        ))
                } else {
                    this.border_1()
                        .border_color(theme::BUTTON_LINE)
                        .bg(theme::WHITE)
                        .text_color(theme::BLACK)
                }
            })
            .map(|this| {
                if ready {
                    this.on_click(cx.listener(|this, _, window, cx| {
                        this.submit_pin_dialog(window, cx);
                    }))
                } else {
                    this.opacity(0.45)
                }
            })
            .a11y_disabled(!ready);
        let cancel = action("pin-cancel", "Cancel".into(), &dialog.cancel_focus)
            .flex_grow(1.)
            .border_1()
            .border_color(theme::BUTTON_LINE)
            .bg(theme::BLACK)
            .map(|this| {
                if busy {
                    this.opacity(0.45)
                } else {
                    this.on_click(cx.listener(|this, _, window, cx| {
                        this.close_modal(window, cx);
                    }))
                }
            })
            .a11y_disabled(busy);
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
            .pt(px(30.))
            .px(px(16.))
            .pb(px(16.))
            .bg(theme::SHADE)
            .child(
                div()
                    .id("dialog-card")
                    .role(Role::Dialog)
                    .aria_label(title)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let busy = matches!(&this.modal, Some(Modal::Pin(dialog)) if dialog.busy);
                        // A change that is running cannot be taken back.
                        if event.keystroke.key == "escape" && !busy {
                            this.close_modal(window, cx);
                        }
                    }))
                    .w_full()
                    .max_w(px(420.))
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
                            .flex_col()
                            .gap(px(12.))
                            .children(dialog.fields.clone()),
                    )
                    .child(
                        div()
                            .mt(px(20.))
                            .flex()
                            .gap(px(10.))
                            .child(confirm)
                            .child(cancel),
                    )
                    .focus_trap("dialog", &self.modal_focus),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
