//! The tabs and the Find field.

use gpui_kit::component::input::Input;
use gpui_kit::component::tab::{Tab as KitTab, TabBar};
use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontWeight, IntoElement, ScrollStrategy};

use super::app::Shredder;
use super::format;
use super::list::Tab;
use super::run::Mode;
use super::theme;

impl Shredder {
    pub(super) fn render_filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tabs = vec![(
            Tab::All,
            format!("All {}", format::count(self.selection.entries.len() as u64)),
        )];
        if matches!(self.mode, Mode::Ready)
            && self.selection.noted > 0
            && self.shown_deletion().is_none()
        {
            tabs.push((
                Tab::CheckFirst,
                format!("Check first {}", format::count(self.selection.noted)),
            ));
        }
        let current = tabs.iter().position(|(tab, _)| *tab == self.filter.tab);
        let choices: Vec<Tab> = tabs.iter().map(|(tab, _)| *tab).collect();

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
                                    this.filter.tab = choices[ix];
                                    this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                                    this.rebuild_rows(cx);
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
