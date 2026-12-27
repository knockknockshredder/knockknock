//! The short lines above the footer: what was not done, and what could not be
//! saved.

use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontWeight, IntoElement, Role, SharedString};

use super::app::Shredder;
use super::button::{framed, ghost};
use super::theme;

fn line(id: &'static str, text: SharedString, color: gpui_kit::Rgba) -> gpui_kit::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(28.))
        .py(px(4.))
        .border_t_1()
        .border_color(theme::HAIRLINE)
        .child(
            div()
                .id(id)
                .role(Role::Alert)
                .aria_label(text.clone())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(text),
        )
}

impl Shredder {
    pub(super) fn render_notices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .when(self.save_failed, |this| {
                this.child(
                    line(
                        "save-failed",
                        "Couldn't save the presets".into(),
                        theme::ERROR,
                    )
                    .child(
                        framed("save-again", cx)
                            .h(px(36.))
                            .px(px(14.))
                            .accessibility_label("Save again")
                            .child("Save again")
                            .on_click(cx.listener(|this, _, _, cx| this.save_again(cx))),
                    ),
                )
            })
            .when_some(self.notice.clone(), |this, notice| {
                this.child(
                    line("notice", notice, theme::SOFT).child(
                        ghost("dismiss-notice", cx)
                            .size(px(36.))
                            .accessibility_label("Dismiss")
                            .child(Icon::empty().path("icons/x.svg").size(px(15.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            })),
                    ),
                )
            })
    }
}
