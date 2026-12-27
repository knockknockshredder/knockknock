//! The heading, the summary line and the Add menu.

use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::{div, prelude::*, px, Context, FontFeatures, FontWeight, IntoElement};

use super::app::Shredder;
use super::button::framed;
use super::format;
use super::run::Mode;
use super::theme;

impl Shredder {
    pub(super) fn render_head(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (heading, sub, red): (String, String, bool) = match self.mode {
            Mode::Ready => {
                let selection = &self.selection;
                let sub = if selection.entries.is_empty() {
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
                (self.selected_names(), sub, false)
            }
            Mode::Running(run) => (
                format!("Overwriting {}%", (run.progress * 100.) as u64),
                format!(
                    "{} of {}",
                    format::count(self.front().unwrap_or(0.) as u64),
                    format::files(self.selection.files)
                ),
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
                (heading, sub, failed > 0 || run.stopped)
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
                    .child(
                        div()
                            .truncate()
                            .text_size(px(if short { 36. } else { 46. }))
                            .line_height(gpui_kit::relative(1.08))
                            .pb(px(2.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(red, |this| this.text_color(theme::ERROR))
                            .child(heading),
                    )
                    .child(div().mt(px(6.)).text_color(theme::MUTED).child(sub)),
            )
            .map(|this| match self.mode {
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
                    let view = cx.entity().downgrade();
                    this.when(single, |this| {
                        // Renaming a preset comes with the dialogs of stage 3c.
                        this.child(
                            framed("rename", cx)
                                .w(px(44.))
                                .accessibility_label("Rename preset")
                                .disabled(true)
                                .child(Icon::empty().path("icons/pencil.svg").size(px(18.))),
                        )
                    })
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
                            .dropdown_menu(move |menu, _, _| {
                                let item = |label: &'static str, folders: bool| {
                                    let view = view.clone();
                                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| this.pick_paths(folders, cx))
                                            .ok();
                                    })
                                };
                                menu.item(item("Files", false)).item(item("Folders", true))
                            }),
                    )
                }
            })
    }
}
