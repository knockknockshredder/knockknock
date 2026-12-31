//! The heading, the summary line and the Add menu.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontFeatures, FontWeight, IntoElement, Role};

use super::app::Shredder;
use super::button::{framed, solid};
use super::format;
use super::progress::Phase;
use super::sidebar::counting_spinner;
use super::theme;

fn run_heading(phase: Phase, stopping: bool, waiting: bool, percent: u8) -> String {
    match phase {
        Phase::CleaningUp => "Cleaning free space".into(),
        Phase::Over => "Deleting".into(),
        _ if stopping => "Stopping".into(),
        _ if waiting => "Waiting for your permission".into(),
        Phase::Starting => "Starting".into(),
        Phase::Deleting => format!("Deleting {percent}%"),
        Phase::Stopping => "Stopping".into(),
    }
}

impl Shredder {
    pub(super) fn render_head(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let deletion = self.shown_deletion();
        let (heading, sub, red, run_heading, show_report_close) =
            if let Some(deletion) = deletion.filter(|d| d.running()) {
                let heading = run_heading(
                    deletion.progress.phase(),
                    deletion.stopping,
                    deletion.progress.waiting_for_permission(),
                    deletion.progress.percent(),
                );
                // The clipboard alone has no files to go over.
                let sub = if deletion.progress.no_files_but_clipboard() {
                    String::new()
                } else {
                    format!(
                        "{} of {}",
                        format::count(deletion.progress.gone_over()),
                        format::files(deletion.progress.total())
                    )
                };
                (heading, sub, false, true, false)
            } else if let Some(report) = deletion.and_then(|d| d.report.as_ref()) {
                (
                    report.heading.clone(),
                    report.sub.clone(),
                    report.alarm,
                    true,
                    true,
                )
            } else {
                let selection = &self.selection;
                let sub = if selection.entries.is_empty() {
                    String::new()
                } else if selection.clipboard && selection.files == 0 {
                    format::plural(selection.entries.len() as u64, "item")
                } else {
                    format!(
                        "{}, {}, {}{}",
                        format::plural(selection.entries.len() as u64, "item"),
                        format::files(selection.files),
                        format::size(selection.bytes),
                        // Numbers that still grow say so.
                        if self.counting.is_some() {
                            ", counting"
                        } else {
                            ""
                        }
                    )
                };
                (self.selection_heading(), sub, false, false, false)
            };
        let counting =
            deletion.is_none() && self.counting.is_some() && !self.selection.entries.is_empty();
        let tabular = FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));

        div()
            .flex_none()
            .flex()
            .when(show_report_close, |this| this.flex_wrap())
            .items_end()
            .gap(px(8.))
            .px(px(28.))
            .pt(px(if short { 16. } else { 24. }))
            .pb(px(if short { 12. } else { 16. }))
            .child(
                div()
                    .flex_1()
                    // In a narrow window the buttons of a report go below its
                    // heading: how many files are left must stay readable.
                    .min_w(px(if show_report_close { 360. } else { 0. }))
                    .font_features(tabular)
                    .child({
                        let base = div()
                            .truncate()
                            .text_size(px(if short { 36. } else { 46. }))
                            .line_height(gpui_kit::relative(1.08))
                            .pb(px(2.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(red, |this| this.text_color(theme::ERROR))
                            .child(heading.clone());
                        if run_heading {
                            base.id("run-heading")
                                .role(Role::Status)
                                .aria_label(heading)
                                .test_support()
                                .into_any_element()
                        } else {
                            base.into_any_element()
                        }
                    })
                    .when(!sub.is_empty(), |this| {
                        this.child(
                            div()
                                .mt(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_color(theme::MUTED)
                                .child(
                                    // A report says all of it, on more lines
                                    // if needed, never under the buttons.
                                    div().id("summary").min_w_0().child(sub).test_support(),
                                )
                                .when(counting, |this| this.child(counting_spinner())),
                        )
                    }),
            )
            .map(|this| {
                if show_report_close {
                    let retry = deletion.is_some_and(|d| d.to_try_again().is_some());
                    let buttons = div()
                        .flex_none()
                        .flex()
                        .gap(px(8.))
                        .when(retry, |this| {
                            this.child(solid("try-again", "Try again", cx).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.ask_to_try_again(window, cx)
                                }),
                            ))
                        })
                        .when(deletion.is_some_and(|d| d.admin.end.is_some()), |this| {
                            this.child(
                                framed("retry-admin", cx)
                                    .px(px(18.))
                                    .accessibility_label("Retry as administrator")
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Retry as administrator"),
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_elevate_dialog(window, cx)
                                    })),
                            )
                        })
                        .child(
                            framed("close-report", cx)
                                .px(px(18.))
                                .accessibility_label("Close report")
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Close report"),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.close_report(cx))),
                        );
                    return this.child(buttons);
                }
                if run_heading {
                    return this;
                }
                let single = self.selected.len() == 1;
                this.when(single, |this| {
                    this.child(
                        framed("rename", cx)
                            .w(px(44.))
                            .accessibility_label("Rename preset")
                            .tooltip("Rename or remove preset")
                            .child(Icon::empty().path("icons/pencil.svg").size(px(18.)))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_rename(window, cx)),
                            ),
                    )
                    .child(
                        framed("add", cx)
                            .pl(px(13.))
                            .pr(px(18.))
                            .accessibility_label("Add")
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(15.))
                                    .child(Icon::empty().path("icons/plus.svg").size(px(18.)))
                                    .child("Add"),
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
                    )
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::run_heading;
    use crate::ui::progress::Phase;

    #[test]
    fn run_heading_covers_every_phase_and_stop_state() {
        let cases = [
            (Phase::Starting, false, false, 0, "Starting"),
            (Phase::Starting, true, false, 0, "Stopping"),
            (Phase::Deleting, false, false, 42, "Deleting 42%"),
            (
                Phase::Deleting,
                false,
                true,
                42,
                "Waiting for your permission",
            ),
            (Phase::Deleting, true, true, 42, "Stopping"),
            (Phase::Deleting, true, false, 42, "Stopping"),
            (Phase::Stopping, false, false, 7, "Stopping"),
            (Phase::Stopping, true, false, 7, "Stopping"),
            (Phase::CleaningUp, false, false, 99, "Cleaning free space"),
            (Phase::CleaningUp, true, false, 99, "Cleaning free space"),
            (Phase::Over, false, false, 100, "Deleting"),
            (Phase::Over, true, false, 100, "Deleting"),
        ];
        for (phase, stopping, waiting, percent, expected) in cases {
            assert_eq!(
                run_heading(phase, stopping, waiting, percent),
                expected,
                "phase={phase:?} stopping={stopping} waiting={waiting} percent={percent}"
            );
        }
    }
}
