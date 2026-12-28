//! What the window shows before the presets are open: the first start, the PIN
//! prompts, the reset behind "Forgot PIN?" and why nothing else can be shown.

pub(super) mod submit;
#[cfg(test)]
mod tests;

use gpui_kit::base::{A11yDisabledExt as _, TestSupportExt as _};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::Disableable as _;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, AsyncWindowContext,
    Context, Entity, FontWeight, IntoElement, KeyDownEvent, SharedString, Subscription, WeakEntity,
    Window,
};

use self::submit::{Notes, Problem};
use super::app::Shredder;
use super::button::{focus_of, framed, ghost, ShimmerButton};
use super::pin_entry::{PinEntry, Submitted};
use super::session::{self, Failure, Gate};
use super::theme;

/// The word that has to be typed, as in 0.7.1.
const RESET_WORD: &str = "RESET";

/// The fields of the current screen. Dropped, with what was typed, when the
/// screen is left.
#[derive(Default)]
pub(super) struct StartScreen {
    pub(super) pin: Option<Entity<PinEntry>>,
    /// The second field of the first start.
    pub(super) repeat: Option<Entity<PinEntry>>,
    pub(super) reset: Option<Reset>,
    /// The core is at work; nothing else is started.
    pub(super) busy: bool,
    /// Only a reset can help.
    only_reset: bool,
    /// Said on the first start after a reset.
    note: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

/// The box that asks for the typed word.
pub(super) struct Reset {
    pub(super) word: Entity<InputState>,
    failed: Option<&'static str>,
    _subscription: Subscription,
}

impl Shredder {
    /// Finds out which screen the stored state asks for, off the interface
    /// thread.
    pub(super) fn find_gate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let (pins, presets) = (session.pins.clone(), session.presets.clone());
        self.start.busy = true;
        let finding = cx.background_spawn(async move { session::gate(&pins, &presets) });
        cx.spawn_in(window, async move |this, cx| {
            let gate = finding.await;
            update_in(&this, cx, |this, window, cx| {
                this.show_gate(gate, window, cx)
            });
        })
        .detach();
    }

    fn show_gate(&mut self, gate: Gate, window: &mut Window, cx: &mut Context<Self>) {
        self.wipe_fields(window, cx);
        self.gate = gate;
        self.start = StartScreen::default();
        match gate {
            Gate::Open => self.reload(cx),
            Gate::FirstStart => self.build_fields(true, window, cx),
            Gate::Locked | Gate::ListWithoutPin => self.build_fields(false, window, cx),
            Gate::Opening | Gate::Failed(_) => {}
        }
        cx.notify();
    }

    fn build_fields(&mut self, twice: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let pins = session.pins.clone();
        let pin = cx.new(|cx| {
            let entry = PinEntry::new("PIN", pins.clone(), window, cx);
            if twice {
                entry.without_line()
            } else {
                entry
            }
        });
        let repeat = twice.then(|| cx.new(|cx| PinEntry::new("Repeat PIN", pins, window, cx)));
        let mut subscriptions =
            vec![
                cx.subscribe_in(&pin, window, |this, _, _: &Submitted, window, cx| {
                    this.enter(false, window, cx)
                }),
            ];
        if let Some(repeat) = &repeat {
            subscriptions.push(cx.subscribe_in(
                repeat,
                window,
                |this, _, _: &Submitted, window, cx| this.enter(true, window, cx),
            ));
        }
        // What is typed decides whether the button can be pressed.
        for entry in [Some(&pin), repeat.as_ref()].into_iter().flatten() {
            subscriptions.push(cx.observe(entry, |_, _, cx| cx.notify()));
        }
        pin.update(cx, |entry, cx| {
            entry.focus(window, cx);
            // A wait survives a restart.
            if !twice {
                entry.watch_wait(cx);
            }
        });
        self.start.pin = Some(pin);
        self.start.repeat = repeat;
        self.start._subscriptions = subscriptions;
    }

    fn entries(&self) -> impl Iterator<Item = &Entity<PinEntry>> {
        self.start.pin.iter().chain(&self.start.repeat)
    }

    fn wipe_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for entry in self.entries().cloned().collect::<Vec<_>>() {
            entry.update(cx, |entry, cx| entry.wipe(window, cx));
        }
    }

    /// The field whose line says what went wrong.
    fn line_field(&self) -> Option<&Entity<PinEntry>> {
        self.start.repeat.as_ref().or(self.start.pin.as_ref())
    }

    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.start.busy = busy;
        for entry in self.entries().cloned().collect::<Vec<_>>() {
            entry.update(cx, |entry, cx| entry.set_checking(busy, cx));
        }
        cx.notify();
    }

    /// Whether the main button can be pressed.
    fn ready(&self, cx: &gpui_kit::App) -> bool {
        !self.start.busy
            && self.start.pin.is_some()
            && self.entries().all(|entry| {
                let entry = entry.read(cx);
                entry.is_complete(cx) && !entry.is_waiting()
            })
    }

    /// Enter in a field. In the first of two it leads to the second.
    fn enter(&mut self, second: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let (false, Some(repeat)) = (second, &self.start.repeat) {
            if !repeat.read(cx).is_complete(cx) {
                repeat
                    .clone()
                    .update(cx, |entry, cx| entry.focus(window, cx));
                return;
            }
        }
        self.submit(window, cx);
    }

    /// Unlock, or save the first PIN.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let (Some(session), Some(field)) = (&self.session, self.start.pin.clone()) else {
            return;
        };
        let (pins, presets) = (session.pins.clone(), session.presets.clone());
        let Some(pin) = field.update(cx, |entry, cx| entry.take(window, cx)) else {
            return;
        };
        if let Some(repeat) = self.start.repeat.clone() {
            let again = repeat.update(cx, |entry, cx| entry.take(window, cx));
            if !again.is_some_and(|again| again.digits() == pin.digits()) {
                repeat.update(cx, |entry, cx| entry.say("The PINs are different", cx));
                field.update(cx, |entry, cx| entry.focus(window, cx));
                return;
            }
        }
        let first_pin = self.gate != Gate::Locked;
        self.set_busy(true, cx);
        let checking = cx.background_spawn(async move {
            if first_pin {
                submit::turn_on(&presets, pin)
            } else {
                submit::unlock(&pins, &presets, pin)
            }
        });
        self.await_answer(checking, window, cx);
    }

    fn go_on_without_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start.busy || self.gate != Gate::FirstStart {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let presets = session.presets.clone();
        self.wipe_fields(window, cx);
        self.set_busy(true, cx);
        let choosing = cx.background_spawn(async move { submit::start_without_pin(&presets) });
        self.await_answer(choosing, window, cx);
    }

    fn await_answer(
        &mut self,
        answer: gpui_kit::Task<Result<Notes, Problem>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            update_in(&this, cx, |this, window, cx| {
                this.answered(answer, window, cx)
            });
        })
        .detach();
    }

    fn answered(
        &mut self,
        answer: Result<Notes, Problem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_busy(false, cx);
        let problem = match answer {
            Ok(notes) => {
                for note in notes {
                    self.log.say(note);
                }
                self.show_gate(Gate::Open, window, cx);
                return;
            }
            Err(problem) => problem,
        };
        let line = self.line_field().cloned();
        match (problem, line) {
            (Problem::Changed, _) => self.find_gate(window, cx),
            (_, None) => {}
            (Problem::Wrong(after), Some(line)) => {
                line.update(cx, |entry, cx| entry.wrong(after, cx))
            }
            (Problem::Waiting(wait), Some(line)) => {
                line.update(cx, |entry, cx| entry.wait_for(wait, cx))
            }
            (Problem::Say { text, only_reset }, Some(line)) => {
                self.start.only_reset = only_reset;
                line.update(cx, |entry, cx| entry.say(text, cx));
            }
        }
        if let Some(first) = self.start.pin.clone() {
            first.update(cx, |entry, cx| entry.focus(window, cx));
        }
    }

    fn open_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start.busy {
            return;
        }
        self.wipe_fields(window, cx);
        let word = cx.new(|cx| InputState::new(window, cx).placeholder(RESET_WORD));
        let subscription = cx.subscribe(&word, |this, _, event: &InputEvent, cx| {
            if let (InputEvent::Change, Some(reset)) = (event, &mut this.start.reset) {
                reset.failed = None;
                cx.notify();
            }
        });
        word.update(cx, |input, cx| input.focus(window, cx));
        self.start.reset = Some(Reset {
            word,
            failed: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn cancel_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start.busy {
            return;
        }
        self.start.reset = None;
        if let Some(pin) = self.start.pin.clone() {
            pin.update(cx, |entry, cx| entry.focus(window, cx));
        }
        cx.notify();
    }

    fn word_typed(&self, cx: &gpui_kit::App) -> bool {
        self.start
            .reset
            .as_ref()
            .is_some_and(|reset| reset.word.read(cx).value() == RESET_WORD)
    }

    /// Only the press of the button gets here; Enter in the field does nothing.
    fn confirm_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start.busy || !self.word_typed(cx) {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let presets = session.presets.clone();
        self.set_busy(true, cx);
        let resetting = cx.background_spawn(async move { submit::forgot_pin(&presets) });
        cx.spawn_in(window, async move |this, cx| {
            let result = resetting.await;
            update_in(&this, cx, |this, window, cx| {
                this.set_busy(false, cx);
                match result {
                    Ok(erased) => {
                        this.show_gate(Gate::FirstStart, window, cx);
                        this.start.note =
                            (!erased).then_some("Parts of the old list may remain on this drive");
                    }
                    Err(text) => {
                        if let Some(reset) = &mut this.start.reset {
                            reset.failed = Some(text);
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn render_gate(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let screen = if self.start.reset.is_some() {
            self.render_reset(window, cx)
        } else {
            match self.gate {
                Gate::Opening | Gate::Open => div().into_any_element(),
                Gate::Failed(failure) => self.render_failure(failure, cx),
                Gate::FirstStart => self.render_first_start(cx),
                Gate::Locked => self.render_unlock("Enter your PIN", cx),
                Gate::ListWithoutPin => self.render_unlock("Enter the PIN of your saved list", cx),
            }
        };
        div()
            .id("gate")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .px(px(16.))
            .py(px(16.))
            .child(screen)
            .into_any_element()
    }

    /// The centered column of the design, under the app's name.
    fn column(&self, text: &'static str) -> gpui_kit::Div {
        div()
            .my_auto()
            .flex_none()
            .w_full()
            .max_w(px(340.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(46.))
                    .line_height(gpui_kit::relative(1.08))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("KnockKnock"),
            )
            .child(
                div()
                    .mb(px(10.))
                    .text_size(px(16.))
                    .text_color(theme::MUTED)
                    .child(text),
            )
    }

    fn main_button(&self, label: &'static str, cx: &mut Context<Self>) -> ShimmerButton {
        let this = cx.weak_entity();
        ShimmerButton::new(label, self.light, move |_, window, cx| {
            this.update(cx, |this, cx| this.submit(window, cx)).ok();
        })
        .wide()
        .disabled(!self.ready(cx))
    }

    fn quiet_button(&self, id: &'static str, label: &'static str, cx: &Context<Self>) -> Button {
        ghost(id, cx)
            .child(div().text_size(px(15.)).child(label))
            .accessibility_label(label)
            .h(px(44.))
            .font_weight(FontWeight::MEDIUM)
            .disabled(self.start.busy)
    }

    fn render_first_start(&self, cx: &mut Context<Self>) -> AnyElement {
        self.column(
            "Set a PIN to open the app. 6 to 32 digits. \
             If you forget it, your presets are lost. Your files stay.",
        )
        .children(self.start.pin.clone())
        .children(self.start.repeat.clone())
        .child(self.main_button("Save PIN", cx))
        .child(
            self.quiet_button("without-pin", "Continue without a PIN", cx)
                .on_click(cx.listener(|this, _, window, cx| this.go_on_without_pin(window, cx))),
        )
        .child(
            div()
                .flex()
                .justify_center()
                .text_size(px(14.))
                .text_color(theme::MUTED)
                .child("No PIN: presets are gone when you close the app"),
        )
        .when_some(self.start.note, |this, note| {
            this.child(
                div()
                    .text_size(px(14.))
                    .text_color(theme::MUTED)
                    .child(note),
            )
        })
        .into_any_element()
    }

    fn render_unlock(&self, text: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let forgot = if self.start.only_reset {
            "Reset the app"
        } else {
            "Forgot PIN?"
        };
        self.column(text)
            .children(self.start.pin.clone())
            .child(self.main_button("Unlock", cx))
            .child(
                self.quiet_button("forgot", forgot, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.open_reset(window, cx))),
            )
            .into_any_element()
    }

    fn render_failure(&self, failure: Failure, cx: &mut Context<Self>) -> AnyElement {
        // Only what can change by trying again, or by erasing the PIN.
        let retry = matches!(
            failure,
            Failure::PinUnreadable | Failure::ListUnreadable | Failure::PresetsUnavailable
        );
        self.column(failure.text())
            .when(retry, |this| {
                this.child(
                    framed("retry", cx)
                        .child(framed_label("Try again"))
                        .accessibility_label("Try again")
                        .disabled(self.start.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.start.busy {
                                this.find_gate(window, cx);
                            }
                        })),
                )
            })
            .when(failure == Failure::PinDamaged, |this| {
                this.child(
                    framed("reset-app", cx)
                        .child(framed_label("Reset the app"))
                        .accessibility_label("Reset the app")
                        .on_click(cx.listener(|this, _, window, cx| this.open_reset(window, cx))),
                )
            })
            .child(
                self.quiet_button("close-app", "Close", cx)
                    .on_click(|_, window, _| window.remove_window()),
            )
            .into_any_element()
    }

    fn render_reset(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(reset) = &self.start.reset else {
            return div().into_any_element();
        };
        let height = window.viewport_size().height;
        let top = if height < px(620.) {
            8.
        } else if height < theme::SHORT_WINDOW {
            30.
        } else {
            70.
        };
        let focused = gpui_kit::Focusable::focus_handle(reset.word.read(cx), cx).is_focused(window);
        let ready = self.word_typed(cx) && !self.start.busy;
        div()
            .id("reset-box")
            .role(gpui_kit::Role::Dialog)
            .aria_label("Reset the PIN?")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel_reset(window, cx);
                }
            }))
            .mt(px(top - 16.))
            .flex_none()
            .w_full()
            .max_w(px(420.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .pt(px(24.))
            .px(px(26.))
            .pb(px(22.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme::FRAME_LINE)
            .bg(theme::RESET_PANEL)
            .child(
                div()
                    .text_size(px(29.))
                    .line_height(gpui_kit::relative(1.05))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Reset the PIN?"),
            )
            .child(
                div()
                    .mb(px(4.))
                    .text_size(px(16.))
                    .text_color(theme::SOFT)
                    .child(
                        "Your PIN and saved presets will be erased. \
                         Your files stay. Type RESET to go on.",
                    ),
            )
            .child(
                div()
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .px(px(2.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if focused {
                        theme::WHITE
                    } else {
                        theme::BUTTON_LINE
                    })
                    .child(
                        Input::new(&reset.word)
                            .appearance(false)
                            .aria_label("Type RESET")
                            .readonly(self.start.busy)
                            .text_size(px(17.)),
                    ),
            )
            .when_some(reset.failed, |this, failed| {
                this.child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ERROR)
                        .child(SharedString::from(failed)),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .mt(px(4.))
                    .child(self.render_red_button(ready, window, cx))
                    .child(
                        framed("cancel-reset", cx)
                            .child(framed_label("Cancel"))
                            .accessibility_label("Cancel")
                            .flex_1()
                            .h(px(50.))
                            .disabled(self.start.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_reset(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_red_button(
        &self,
        ready: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focus = focus_of("reset-focus", window, cx);
        div()
            .id("reset")
            .role(gpui_kit::Role::Button)
            .aria_label("Reset")
            .test_support()
            .flex_grow(1.6)
            .flex_basis(px(0.))
            .h(px(50.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .border_2()
            .border_color(theme::RED_LINE)
            .bg(linear_gradient(
                180.,
                linear_color_stop(theme::RED_TOP, 0.),
                linear_color_stop(theme::RED_BOTTOM, 1.),
            ))
            .text_size(px(17.))
            .font_weight(FontWeight::BOLD)
            .focus_visible(|style| style.border_color(theme::WHITE))
            .child("Reset")
            .map(|this| {
                if ready {
                    this.track_focus(&focus)
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_reset(window, cx)))
                } else {
                    this.opacity(0.45)
                }
            })
            .a11y_disabled(!ready)
    }
}

/// The design's size, above the kit's own for a button label.
fn framed_label(label: &'static str) -> gpui_kit::Div {
    div().text_size(px(17.)).child(label)
}

/// Nothing to do when the window or the view is gone already.
fn update_in(
    this: &WeakEntity<Shredder>,
    cx: &mut AsyncWindowContext,
    update: impl FnOnce(&mut Shredder, &mut Window, &mut Context<Shredder>),
) {
    this.update_in(cx, update).ok();
}
