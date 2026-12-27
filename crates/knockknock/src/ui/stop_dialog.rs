//! The dialog that asks for the PIN before a real run stops.

use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::FocusTrapElement as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, Entity, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, Role, SharedString, Subscription,
};

use super::app::Shredder;
use super::confirm::view::action;
use super::pin_entry::PinEntry;
use super::theme;

pub(super) struct StopDialog {
    pub field: Entity<PinEntry>,
    pub note: Option<SharedString>,
    pub cancel_focus: FocusHandle,
    pub _subscription: Subscription,
}

impl Shredder {
    pub(super) fn render_stop_dialog(
        &self,
        dialog: &StopDialog,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = "Stop deleting?";
        let body =
            "Deletion goes on until you enter the PIN. Overwritten files can\u{2019}t be restored.";
        let field = dialog.field.clone();
        let ready = {
            let f = field.read(cx);
            f.is_complete(cx) && !f.is_waiting() && !f.is_checking()
        };
        let note = dialog.note.clone();
        div()
            .id("overlay")
            .absolute()
            .top(theme::TITLE_HEIGHT)
            .left_0()
            .right_0()
            .bottom(theme::FOOTER_HEIGHT)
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
                    .child(div().mt(px(20.)).child(field))
                    .when_some(note, |this, note| {
                        this.child(
                            div()
                                .mt(px(6.))
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::ERROR)
                                .child(note),
                        )
                    })
                    .child(
                        div()
                            .mt(px(20.))
                            .flex()
                            .gap(px(10.))
                            .child({
                                let button =
                                    action("stop-confirm", "Stop".into(), &self.modal_focus)
                                        .flex_grow(2.2)
                                        .border_1()
                                        .border_color(theme::BUTTON_LINE)
                                        .bg(theme::WHITE)
                                        .text_color(theme::BLACK);
                                button
                                    .map(|this| {
                                        if ready {
                                            this.on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_stop_pin(window, cx);
                                            }))
                                        } else {
                                            this.opacity(0.45)
                                        }
                                    })
                                    .a11y_disabled(!ready)
                            })
                            .child(
                                action("stop-cancel", "Cancel".into(), &dialog.cancel_focus)
                                    .flex_grow(1.)
                                    .border_1()
                                    .border_color(theme::BUTTON_LINE)
                                    .bg(theme::BLACK)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_modal(window, cx);
                                    })),
                            ),
                    )
                    .focus_trap("dialog", &self.modal_focus),
            )
            .into_any_element()
    }
}
