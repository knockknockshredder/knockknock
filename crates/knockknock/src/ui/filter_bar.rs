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
            format!("All {}", format::count(self.selection.items.len() as u64)),
        )];
        if matches!(self.mode, Mode::Ready) && self.selection.noted > 0 {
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
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        px, size, AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions,
    };

    use super::super::app::Shredder;
    use super::super::list::Row;
    use super::super::theme;
    #[gpui_kit::test]
    async fn typing_in_find_narrows_the_list(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::apply(cx);
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Default::default(),
                size(px(1200.), px(800.)),
            ))),
            ..Default::default()
        };
        let (window, view) = cx
            .update(|cx| {
                gpui_kit::open_window(options, cx, |window, cx| {
                    cx.new(|cx| Shredder::new(window, cx))
                })
            })
            .await
            .expect("open test window");

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("find", cx);
            window.input("court", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.rows.len(), 1);
            let Row::Item(i) = view.rows[0] else {
                panic!("expected an item");
            };
            assert_eq!(
                view.selection.item(&view.presets, i).name,
                "Court documents"
            );
        });
    }
}
