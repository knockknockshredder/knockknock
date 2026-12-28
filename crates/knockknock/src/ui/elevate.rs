//! "Retry as administrator": whether a finished run offers it, and the dialog
//! that asks before the app restarts. The rules are in `core::elevation`.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::FocusTrapElement as _;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, ClickEvent, Context,
    FocusHandle, FontWeight, KeyDownEvent, Role, SharedString, Task, Window,
};

use super::app::Shredder;
use super::confirm::view::action;
use super::modal::Modal;
use super::theme;
use crate::core::elevation::{Elevation, PresetsLostConfirmed, RestartError, Started};
use crate::core::run::{End, Runner};

const TITLE: &str = "Retry as administrator?";
const RESTARTS: &str = "KnockKnock restarts as administrator.";
const LOSES: &str = "Restarting loses your presets: there is no PIN to save them.";
const CONFIRMS_AGAIN: &str = "Nothing is deleted until you confirm again.";
const DECLINED: &str = "Administrator prompt declined.";

/// What a finished run keeps for the button. It goes with its deletion, and
/// with it the question still being asked, so a late answer reaches no other.
#[derive(Default)]
pub(super) struct Offer {
    /// The end of the run; only kept if the restart is offered for it.
    pub end: Option<Arc<End>>,
    _asking: Option<Task<()>>,
}

pub(super) struct ElevateDialog {
    runner: Runner,
    end: Arc<End>,
    loses: bool,
    /// The prompt is open, or the app is about to quit.
    pub busy: bool,
    /// A line about what did not happen; `true` if it is a failure.
    note: Option<(SharedString, bool)>,
    cancel_focus: FocusHandle,
    confirm_focus: FocusHandle,
}

/// The line under the dialog and whether it is a failure.
fn note(error: &RestartError) -> (SharedString, bool) {
    let text = match error {
        RestartError::Declined => return (DECLINED.into(), false),
        RestartError::Unavailable(_) => "Restarting as administrator is not available now.",
        RestartError::RunActive => "A deletion is running.",
        RestartError::Underway => "A restart is already under way.",
        RestartError::Save(_) => "Couldn't save the presets, so the app did not restart.",
        // The dialog now says so itself and asks again.
        RestartError::PresetsNotConfirmed => "Confirm again to restart.",
        RestartError::Program(_) | RestartError::Failed(_) => "Couldn't restart as administrator.",
    };
    (text.into(), true)
}

impl Shredder {
    fn elevation(&self, runner: Runner) -> Option<Elevation> {
        Some(self.session.as_ref()?.computer.elevation(runner))
    }

    /// Asks once, when the run has ended, whether to offer the restart.
    pub(super) fn ask_about_admin(&mut self, end: End, cx: &mut Context<Self>) {
        let Some(runner) = self.deletion.as_ref().map(|d| d.runner.clone()) else {
            return;
        };
        let Some(elevation) = self.elevation(runner) else {
            return;
        };
        // It may read the account.
        let asked = cx.background_spawn(async move {
            let offered = elevation.offer(&end).is_ok();
            offered.then(|| Arc::new(end))
        });
        let asking = cx.spawn(async move |this, cx| {
            let end = asked.await;
            this.update(cx, |this, cx| {
                if let Some(deletion) = &mut this.deletion {
                    deletion.admin.end = end;
                    cx.notify();
                }
            })
            .ok();
        });
        if let Some(deletion) = &mut self.deletion {
            deletion.admin._asking = Some(asking);
        }
    }

    pub(super) fn open_elevate_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting() || self.modal.is_some() {
            return;
        }
        let Some(deletion) = &self.deletion else {
            return;
        };
        let Some(end) = deletion.admin.end.clone() else {
            return;
        };
        let runner = deletion.runner.clone();
        let Some(elevation) = self.elevation(runner.clone()) else {
            return;
        };
        let dialog = ElevateDialog {
            runner,
            end,
            loses: elevation.would_lose_presets(),
            busy: false,
            note: None,
            cancel_focus: cx.focus_handle().tab_stop(true),
            confirm_focus: cx.focus_handle().tab_stop(true),
        };
        let cancel = dialog.cancel_focus.clone();
        self.open_modal(Modal::Elevate(dialog), window, cx);
        cancel.focus(window, cx);
    }

    fn confirm_elevate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting() {
            return;
        }
        let Some(Modal::Elevate(dialog)) = &self.modal else {
            return;
        };
        if dialog.busy {
            return;
        }
        let Some(elevation) = self.elevation(dialog.runner.clone()) else {
            return;
        };
        let end = dialog.end.clone();
        let lost = dialog.loses.then_some(PresetsLostConfirmed);
        if let Some(Modal::Elevate(dialog)) = &mut self.modal {
            dialog.busy = true;
            dialog.note = None;
        }
        self.modal_focus.focus(window, cx);
        // It blocks while the prompt is open.
        let asked = cx.background_spawn(async move { elevation.restart(&end, lost) });
        cx.spawn_in(window, async move |this, cx| {
            let answer = asked.await;
            this.update_in(cx, |this, window, cx| {
                this.elevate_answered(answer, window, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn elevate_answered(
        &mut self,
        answer: Result<Started, RestartError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = match answer {
            // The presets are saved or confirmed lost, and this copy can write
            // nothing more. The dialog stays busy until the app is gone.
            Ok(Started { .. }) => return cx.quit(),
            Err(error) => error,
        };
        let Some(Modal::Elevate(dialog)) = &mut self.modal else {
            return;
        };
        dialog.busy = false;
        dialog.loses |= matches!(error, RestartError::PresetsNotConfirmed);
        dialog.note = Some(note(&error));
        dialog.cancel_focus.clone().focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_elevate_dialog(
        &self,
        dialog: &ElevateDialog,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = if dialog.loses { LOSES } else { RESTARTS };
        let busy = dialog.busy;
        let confirm = match (busy, dialog.loses) {
            (true, _) => "Waiting for Windows",
            (false, true) => "Restart, lose presets",
            (false, false) => "Restart",
        };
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
                    .aria_label(TITLE)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.close_modal(window, cx);
                        }
                    }))
                    .w_full()
                    .max_w(px(460.))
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
                            .child(TITLE),
                    )
                    .child(
                        div()
                            .mt(px(10.))
                            .text_size(px(16.))
                            .text_color(theme::SOFT)
                            .child(body)
                            .child(CONFIRMS_AGAIN),
                    )
                    .when_some(dialog.note.clone(), |this, (text, failed)| {
                        this.child(
                            div()
                                .id("elevate-note")
                                .role(Role::Alert)
                                .aria_label(text.clone())
                                .mt(px(10.))
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(failed, |this| this.text_color(theme::ERROR))
                                .child(text),
                        )
                    })
                    .child(
                        div()
                            .mt(px(20.))
                            .flex()
                            .gap(px(10.))
                            .child(
                                action("elevate-confirm", confirm.into(), &dialog.confirm_focus)
                                    .flex_grow(1.6)
                                    .border_1()
                                    .map(|this| {
                                        if dialog.loses {
                                            this.border_color(theme::RED_LINE).bg(linear_gradient(
                                                180.,
                                                linear_color_stop(theme::RED_TOP, 0.),
                                                linear_color_stop(theme::RED_BOTTOM, 1.),
                                            ))
                                        } else {
                                            this.border_color(theme::BUTTON_LINE)
                                                .bg(theme::WHITE)
                                                .text_color(theme::BLACK)
                                        }
                                    })
                                    .map(|this| {
                                        if busy {
                                            this.opacity(0.45)
                                        } else {
                                            this.on_click(cx.listener(
                                                |this, event: &ClickEvent, window, cx| {
                                                    // The end of a double click that
                                                    // opened the dialog.
                                                    if event.click_count() < 2 {
                                                        this.confirm_elevate(window, cx);
                                                    }
                                                },
                                            ))
                                        }
                                    })
                                    .a11y_disabled(busy),
                            )
                            .child(
                                action("elevate-cancel", "Cancel".into(), &dialog.cancel_focus)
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
                                    .a11y_disabled(busy),
                            ),
                    )
                    .focus_trap("dialog", &self.modal_focus),
            )
            .into_any_element()
    }
}
