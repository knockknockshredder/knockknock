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
            self.log.last_text(self.path_display).into()
        };
        // The small log belongs to the simulated run and to a real deletion run.
        let run_mini = (matches!(self.mode, Mode::Running(_))
            || self.shown_deletion().is_some_and(|d| d.running()))
            && !self.log_open;
        let mini = run_mini && !self.log.last_file_indexes().is_empty();
        let chevron = if self.log_open {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-up.svg"
        };
        let view = cx.entity();
        // How much the button would delete, said beside it.
        let mut counts = None;
        let button = match (self.shown_deletion(), self.mode) {
            (Some(deletion), _) if deletion.running() => {
                let label = if deletion.stopping {
                    "Stopping"
                } else {
                    "Stop"
                };
                let button = ShimmerButton::new(label, self.light, move |_, window, cx| {
                    view.update(cx, |this, cx| this.press_stop(window, cx));
                });
                Some(button.disabled(deletion.stopping))
            }
            (Some(_), _) => Some(ShimmerButton::new("Done", self.light, move |_, _, cx| {
                view.update(cx, |this, cx| this.close_report(cx));
            })),
            (None, Mode::Ready) if self.selection.files > 0 => {
                let label = match self.selected.len() {
                    1 => format!("Delete {}", self.selected_names()),
                    n => format!("Delete {}", format::plural(n as u64, "preset")),
                };
                let count = format::files(self.selection.files);
                counts = Some(SharedString::from(count.clone()));
                let button = ShimmerButton::new(label, self.light, move |_, window, cx| {
                    view.update(cx, |this, cx| this.ask_to_delete(window, cx));
                });
                Some(button.described(count))
            }
            (None, Mode::Running(_)) => {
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
            .children(counts.map(|counts| {
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(px(14.))
                    .text_color(theme::MUTED)
                    .child(counts)
            }))
            .children(button)
    }
}
