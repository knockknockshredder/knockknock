//! The heading, the summary line and the Add menu.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontFeatures, FontWeight, IntoElement, Role};

use super::app::Shredder;
use super::button::framed;
use super::format;
use super::progress::Phase;
use super::run::Mode;
use super::theme;

fn run_heading(phase: Phase, stopping: bool, percent: u8) -> String {
    match phase {
        Phase::CleaningUp => "Cleaning free space".into(),
        Phase::Over => "Deleting".into(),
        _ if stopping => "Stopping".into(),
        Phase::Starting => "Starting".into(),
        Phase::Deleting => format!("Deleting {percent}%"),
        Phase::Stopping => "Stopping".into(),
    }
}

impl Shredder {
    pub(super) fn render_head(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let deletion = self.shown_deletion().filter(|d| d.running());
        let (heading, sub, red, run_heading) = if let Some(deletion) = deletion {
            let heading = run_heading(
                deletion.progress.phase(),
                deletion.stopping,
                deletion.progress.percent(),
            );
            let sub = format!(
                "{} of {}",
                format::count(deletion.progress.gone_over()),
                format::files(deletion.progress.total())
            );
            (heading, sub, false, true)
        } else {
            match self.mode {
                Mode::Ready => {
                    let selection = &self.selection;
                    let sub = if self.presets.is_empty() {
                        "Choose what to delete".into()
                    } else if selection.entries.is_empty() {
                        "This preset is empty".into()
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
                    (self.selected_names(), sub, false, false)
                }
                Mode::Running(run) => (
                    format!("Overwriting {}%", (run.progress * 100.) as u64),
                    format!(
                        "{} of {}",
                        format::count(self.front().unwrap_or(0.) as u64),
                        format::files(self.selection.files)
                    ),
                    false,
                    false,
                ),
                Mode::Done(run) => {
                    let (done, failed, waiting) = self.tally();
                    let heading = if run.stopped {
                        "Stopped".into()
                    } else if failed > 0 {
                        format!("{} are still here", format::files(failed))
                    } else {
                        "Deleted".into()
                    };
                    let mut sub = format!("{} overwritten", format::files(done));
                    if waiting > 0 {
                        sub += &format!(", {} not started", format::count(waiting));
                    }
                    sub += ". Old file names can stay in disk records.";
                    (heading, sub, failed > 0 || run.stopped, false)
                }
            }
        };
        let tabular = FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));

        div()
            .flex_none()
            .flex()
            .items_end()
            .gap(px(8.))
            .px(px(28.))
            .pt(px(if short { 16. } else { 24. }))
            .pb(px(if short { 12. } else { 16. }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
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
                    .child(div().mt(px(6.)).text_color(theme::MUTED).child(sub)),
            )
            .map(|this| {
                if run_heading {
                    return this;
                }
                match self.mode {
                    Mode::Done(_) => this.child(
                        framed("close-report", cx)
                            .px(px(18.))
                            .accessibility_label("Close report")
                            .child(div().text_size(px(15.)).child("Close report"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mode = Mode::Ready;
                                this.rebuild_rows(cx);
                            })),
                    ),
                    mode => {
                        let single = self.selected.len() == 1 && !matches!(mode, Mode::Running(_));
                        this.when(single, |this| {
                            this.child(
                                framed("rename", cx)
                                    .w(px(44.))
                                    .accessibility_label("Rename preset")
                                    .tooltip("Rename or remove preset")
                                    .child(Icon::empty().path("icons/pencil.svg").size(px(18.)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_rename(window, cx)
                                    })),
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
                                            .child(
                                                Icon::empty().path("icons/plus.svg").size(px(18.)),
                                            )
                                            .child("Add"),
                                    )
                                    .on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.open_add(window, cx)
                                        }),
                                    ),
                            )
                        })
                    }
                }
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
            (Phase::Starting, false, 0, "Starting"),
            (Phase::Starting, true, 0, "Stopping"),
            (Phase::Deleting, false, 42, "Deleting 42%"),
            (Phase::Deleting, true, 42, "Stopping"),
            (Phase::Stopping, false, 7, "Stopping"),
            (Phase::Stopping, true, 7, "Stopping"),
            (Phase::CleaningUp, false, 99, "Cleaning free space"),
            (Phase::CleaningUp, true, 99, "Cleaning free space"),
            (Phase::Over, false, 100, "Deleting"),
            (Phase::Over, true, 100, "Deleting"),
        ];
        for (phase, stopping, percent, expected) in cases {
            assert_eq!(
                run_heading(phase, stopping, percent),
                expected,
                "phase={phase:?} stopping={stopping} percent={percent}"
            );
        }
    }
}
