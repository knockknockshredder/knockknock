//! The tabs and the Find field.

use gpui_kit::component::input::Input;
use gpui_kit::component::tab::{Tab as KitTab, TabBar};
use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontWeight, IntoElement, ScrollStrategy};

use super::app::Shredder;
use super::format;
use super::list::Tab;
use super::theme;

impl Shredder {
    pub(super) fn render_filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let report = self.shown_deletion().and_then(|d| d.report.as_ref());
        let (labels, current, report_groups): (
            Vec<String>,
            usize,
            Option<Vec<super::report::Group>>,
        ) = if let Some(report) = report {
            let tabs = report.tabs();
            let selected = self
                .shown_deletion()
                .and_then(|d| d.tab)
                .or_else(|| report.first_tab());
            let current = tabs
                .iter()
                .position(|(group, _)| Some(*group) == selected)
                .unwrap_or(0);
            let groups = tabs.iter().map(|(g, _)| *g).collect();
            let labels = tabs.into_iter().map(|(_, label)| label).collect();
            (labels, current, Some(groups))
        } else {
            let mut tabs = vec![(
                Tab::All,
                format!("All {}", format::count(self.selection.entries.len() as u64)),
            )];
            if self.selection.noted > 0 && self.shown_deletion().is_none() {
                tabs.push((
                    Tab::CheckFirst,
                    format!("Check first {}", format::count(self.selection.noted)),
                ));
            }
            let current = tabs
                .iter()
                .position(|(tab, _)| *tab == self.filter.tab)
                .unwrap_or(0);
            let choices: Vec<Tab> = tabs.iter().map(|(tab, _)| *tab).collect();
            // Store choices in labels path by encoding as names; handled below.
            let labels = tabs.iter().map(|(_, label)| label.clone()).collect();
            // stash choices via report_groups=None; we'll use choices captured separately
            // by rebuilding below.
            let _ = choices;
            (labels, current, None)
        };

        // Recompute choices for normal mode.
        let normal_choices: Vec<Tab> = if report_groups.is_none() {
            let mut tabs = vec![Tab::All];
            if self.selection.noted > 0 && self.shown_deletion().is_none() {
                tabs.push(Tab::CheckFirst);
            }
            tabs
        } else {
            Vec::new()
        };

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
                div().flex_1().min_w_0().child(
                    TabBar::new("tabs")
                        .underline()
                        .selected_index(current)
                        .children(labels.into_iter().map(|label| {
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
                                    if let Some(groups) = &report_groups {
                                        if let Some(group) = groups.get(ix).copied() {
                                            if let Some(deletion) = &mut this.deletion {
                                                deletion.tab = Some(group);
                                                deletion.report_query = this.filter.query.clone();
                                                super::report::view::refresh_rows(deletion);
                                            }
                                            this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                                            cx.notify();
                                        }
                                    } else if let Some(tab) = normal_choices.get(ix).copied() {
                                        this.filter.tab = tab;
                                        this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                                        this.follow_deletion = false;
                                        this.rebuild_rows(cx);
                                    }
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
