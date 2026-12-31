//! A masked PIN field with one line under it for what is wrong and for the
//! countdown of a wait. The confirmation, Stop and the settings use it too.
//!
//! The typed digits live only in the kit's input until [`PinEntry::take`], which
//! moves them into a [`Pin`] and empties the field and its undo history. The kit
//! does not overwrite the memory it frees.

use std::time::Duration;

use gpui_kit::component::input::{Input, InputContentType, InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, px, Context, Entity, EventEmitter, Focusable as _, FontWeight, IntoElement,
    Render, SharedString, Subscription, Task, Window,
};

use super::theme;
use crate::core::pin::{AfterWrong, Pin, PinStore};

const MIN_DIGITS: usize = 6;
const MAX_DIGITS: usize = 32;
/// The countdown shows whole seconds.
const TICK: Duration = Duration::from_secs(1);

/// Enter was pressed in the field.
pub struct Submitted;

pub struct PinEntry {
    input: Entity<InputState>,
    label: SharedString,
    pins: PinStore,
    message: Option<SharedString>,
    /// How long the core still refuses tries.
    wait: Option<Duration>,
    /// A check is running: the field takes no input and the core is not asked.
    checking: bool,
    /// Whether the line under the field is shown.
    line: bool,
    countdown: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<Submitted> for PinEntry {}

impl PinEntry {
    /// `label` is the placeholder and the name for screen readers.
    pub fn new(
        label: impl Into<SharedString>,
        pins: PinStore,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let label = label.into();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(label.clone())
                // Digits only, also for what is pasted.
                .validate(|text, _| {
                    text.len() <= MAX_DIGITS && text.bytes().all(|byte| byte.is_ascii_digit())
                })
        });
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.message = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => cx.emit(Submitted),
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        });
        Self {
            input,
            label,
            pins,
            message: None,
            wait: None,
            checking: false,
            line: true,
            countdown: None,
            _subscription: subscription,
        }
    }

    /// For the first of two fields that share one line.
    pub fn without_line(mut self) -> Self {
        self.line = false;
        self
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Whether the field holds enough digits to be a PIN.
    pub fn is_complete(&self, cx: &gpui_kit::App) -> bool {
        self.input.read(cx).text().len() >= MIN_DIGITS
    }

    #[cfg(test)]
    pub(super) fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub fn is_waiting(&self) -> bool {
        self.wait.is_some()
    }

    pub fn is_checking(&self) -> bool {
        self.checking
    }

    /// Takes the PIN and empties the field. `None` if it is no PIN.
    pub fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Pin> {
        let typed = {
            let text = self.input.read(cx).text();
            // Sized in one go, so that no half of the PIN is left behind.
            let mut typed = String::with_capacity(text.len());
            typed.extend(text.chunks());
            typed
        };
        self.wipe(window, cx);
        Pin::new(typed).ok()
    }

    pub fn wipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    pub fn set_checking(&mut self, checking: bool, cx: &mut Context<Self>) {
        self.checking = checking;
        cx.notify();
    }

    /// Shows `message` until the next key.
    pub fn say(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.message = Some(message.into());
        cx.notify();
    }

    pub fn wrong(&mut self, after: AfterWrong, cx: &mut Context<Self>) {
        match after {
            AfterWrong::TriesLeft(1) => self.say("Wrong PIN. 1 try left", cx),
            AfterWrong::TriesLeft(left) => self.say(format!("Wrong PIN. {left} tries left"), cx),
            AfterWrong::Wait(wait) => self.wait_for(wait, cx),
        }
    }

    pub fn wait_for(&mut self, wait: Duration, cx: &mut Context<Self>) {
        self.message = None;
        self.wait = Some(wait);
        self.watch_wait(cx);
        cx.notify();
    }

    /// Asks the core every second how long tries are still refused, until they
    /// are not. The core keeps the time, also across a restart.
    pub fn watch_wait(&mut self, cx: &mut Context<Self>) {
        let pins = self.pins.clone();
        self.countdown = Some(cx.spawn(async move |this, cx| loop {
            let Ok(checking) = this.update(cx, |this, _| this.checking) else {
                return;
            };
            if !checking {
                let pins = pins.clone();
                let left = cx
                    .background_spawn(async move { pins.remaining_wait() })
                    .await;
                let waiting = this.update(cx, |this, cx| {
                    // A check that started meanwhile answers for itself.
                    if this.checking {
                        return true;
                    }
                    // A file that cannot be read refuses the next try itself.
                    this.wait = left.ok().flatten();
                    cx.notify();
                    this.wait.is_some()
                });
                if !matches!(waiting, Ok(true)) {
                    return;
                }
            }
            cx.background_executor().timer(TICK).await;
        }));
    }

    /// What the line under the field says.
    pub fn shown(&self) -> Option<SharedString> {
        match self.wait {
            Some(wait) => Some(format!("Too many wrong tries. Wait {}", clock(wait)).into()),
            None => self.message.clone(),
        }
    }
}

/// `m:ss`, or `h:mm:ss` from an hour on.
fn clock(wait: Duration) -> String {
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

impl Render for PinEntry {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.input.focus_handle(cx).is_focused(window);
        let shown = self.shown();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .h(px(56.))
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
                        Input::new(&self.input)
                            .id("pin-input")
                            .appearance(false)
                            .content_type(InputContentType::Password)
                            .aria_label(self.label.clone())
                            .readonly(self.checking)
                            .text_size(px(19.)),
                    ),
            )
            .when(self.line, |this| {
                this.child(
                    div()
                        .id("pin-line")
                        .role(gpui_kit::Role::Status)
                        .when_some(shown.clone(), |this, shown| this.aria_label(shown))
                        .min_h(px(20.))
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ERROR)
                        .when_some(shown, |this, shown| this.child(shown)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_countdown_reads_as_a_clock() {
        for (seconds, shown) in [
            (30, "0:30"),
            (61, "1:01"),
            (300, "5:00"),
            (86_400, "24:00:00"),
        ] {
            assert_eq!(clock(Duration::from_secs(seconds)), shown);
        }
        assert_eq!(clock(Duration::from_millis(100)), "0:01");
    }
}
