//! The tabs and the Find field.

use gpui_kit::component::input::Input;
use gpui_kit::component::tab::{Tab as KitTab, TabBar};
use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontWeight, IntoElement, ScrollStrategy};

use super::app::Shredder;
use super::format;
use super::list::Tab;
use super::report::{view::refresh_rows, Group};
use super::theme;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Choice {
    /// What the presets hold.
    Items(Tab),
    /// The results of a deletion.
    Report(Group),
}

impl Shredder {
    pub(super) fn choose_tab(&mut self, choice: Choice, cx: &mut Context<Self>) {
        match choice {
            Choice::Items(tab) => {
                self.filter.tab = tab;
                self.follow_deletion = false;
                self.rebuild_rows(cx);
            }
            Choice::Report(group) => {
                if let Some(deletion) = &mut self.deletion {
                    deletion.tab = Some(group);
                    refresh_rows(deletion, &self.filter.query);
                }
                cx.notify();
            }
        }
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    pub(super) fn render_filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown_deletion();
        let (tabs, selected) = match shown.and_then(|d| Some((d.report.as_ref()?, d.tab))) {
            Some((report, tab)) => {
                let tabs = report.tabs().into_iter();
                let tabs = tabs.map(|(group, label)| (Choice::Report(group), label));
                (tabs.collect(), tab.map(Choice::Report))
            }
            None => {
                let items = self.selection.entries.len() as u64;
                let mut tabs = vec![(
                    Choice::Items(Tab::All),
                    format!("All {}", format::count(items)),
                )];
                if self.selection.noted > 0 && shown.is_none() {
                    tabs.push((
                        Choice::Items(Tab::CheckFirst),
                        format!("Check first {}", format::count(self.selection.noted)),
                    ));
                }
                (tabs, Some(Choice::Items(self.filter.tab)))
            }
        };
        let current = tabs
            .iter()
            .position(|(choice, _)| Some(*choice) == selected);
        let choices: Vec<Choice> = tabs.iter().map(|(choice, _)| *choice).collect();

        div()
            .flex_none()
            .flex()
            .items_end()
            .gap(px(12.))
            .px(px(28.))
            .pt(px(13.))
            .border_b_1()
            .border_color(theme::HAIRLINE)
            .child(
                // The bar's own line lies on the full-width one.
                div().flex_1().min_w_0().mb(px(-1.)).child(
                    TabBar::new("tabs")
                        .underline()
                        .selected_index(current.unwrap_or(0))
                        .children(tabs.into_iter().map(|(_, label)| {
                            // The kit's tabs are smaller than the design's.
                            KitTab::new().h(px(44.)).aria_label(label.clone()).child(
                                div()
                                    .px(px(12.))
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(label),
                            )
                        }))
                        .on_click({
                            let view = cx.entity();
                            move |&ix: &usize, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.choose_tab(choices[ix], cx);
                                });
                            }
                        }),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .h(px(40.))
                    .mb(px(2.))
                    .flex()
                    .items_center()
                    .pl(px(11.))
                    .rounded(px(6.))
                    .bg(theme::CHROME)
                    .border_1()
                    .border_color(theme::FIELD_LINE)
                    .child(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(18.))
                            .text_color(theme::MUTED),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.find).id("find").appearance(false)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests;
