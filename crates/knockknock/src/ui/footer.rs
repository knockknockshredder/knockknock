//! The bottom bar with the log toggle and the action button.

use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, IntoElement, SharedString};

use super::app::Shredder;
use super::button::{ghost, ShimmerButton};
use super::format;
use super::run::Mode;
use super::theme;

impl Shredder {
    pub(super) fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle_text: SharedString = if self.log_open {
            "Hide log".into()
        } else {
            self.log.last()
        };
        let mini = self.running() && !self.log_open;
        let chevron = if self.log_open {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-up.svg"
        };
        let button = match self.mode {
            Mode::Ready if self.selection.files > 0 => {
                let label = match self.selected.len() {
                    1 => format!("Delete {}", self.selected_names()),
                    n => format!("Delete {}", format::plural(n as u64, "preset")),
                };
                let view = cx.entity();
                Some(ShimmerButton::new(label, self.light, move |_, _, cx| {
                    // Stage 3d connects the confirmation; until then it says so.
                    view.update(cx, |this, cx| {
                        this.log.say("Deleting is not connected yet");
                        cx.notify();
                    });
                }))
            }
            Mode::Running(_) => {
                let view = cx.entity();
                Some(ShimmerButton::new("Stop", self.light, move |_, _, cx| {
                    view.update(cx, |this, cx| this.stop_run(cx));
                }))
            }
            _ => None,
        };

        div()
            .flex_none()
            .min_h(theme::FOOTER_HEIGHT)
            .flex()
            .items_center()
            .gap(px(24.))
            .px(px(28.))
            .py(px(14.))
            .bg(theme::CHROME)
            .border_t_1()
            .border_color(theme::HAIRLINE)
            .child(
                ghost("log-toggle", cx)
                    .flex_1()
                    .min_w_0()
                    .h_auto()
                    .min_h(px(44.))
                    .justify_start()
                    .px_0()
                    .accessibility_label(if self.log_open {
                        "Hide log"
                    } else {
                        "Show log"
                    })
                    .aria_expanded(self.log_open)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .text_size(px(14.))
                            .child(Icon::empty().path(chevron).size(px(14.)))
                            .map(|this| {
                                if mini {
                                    this.child(self.render_mini_log())
                                } else {
                                    this.child(div().min_w_0().truncate().child(toggle_text))
                                }
                            }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = !this.log_open;
                        this.log_scroll.scroll_to_bottom();
                        cx.notify();
                    })),
            )
            .children(button)
    }
}
