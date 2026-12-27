//! What a preset with nothing in it shows: where to drop and what to add.

use gpui_kit::component::Icon;
use gpui_kit::{
    canvas, div, fill, point, prelude::*, px, size, Bounds, Context, FontWeight, IntoElement,
    Pixels, Rgba, Window,
};

use super::app::Shredder;
use super::button::framed;
use super::edit::Dest;
use super::theme;

/// The squares behind the text, as in the map: they fade out towards it.
fn paint_squares(window: &mut Window, bounds: Bounds<Pixels>) {
    const STEP: f32 = 8.;
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (columns, rows) = ((width / STEP) as usize, (height / STEP) as usize);
    for row in 0..rows {
        for column in 0..columns {
            let (x, y) = (column as f32 * STEP + 4., row as f32 * STEP + 4.);
            // 0 in the middle, 1 at the edges.
            let across = (x / width - 0.5).abs() * 2.;
            let down = (y / height - 0.5).abs() * 2.;
            let far = (across * across + down * down).sqrt().min(1.);
            let strength = ((far - 0.25) / 0.6).clamp(0., 1.);
            if strength == 0. {
                continue;
            }
            window.paint_quad(fill(
                Bounds::new(
                    bounds.origin + point(px(x - 3.), px(y - 3.)),
                    size(px(6.), px(6.)),
                ),
                Rgba {
                    a: strength,
                    ..theme::DIM
                },
            ));
        }
    }
}

impl Shredder {
    pub(super) fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // With several presets selected there is no one to add to.
        let adds = self.selected.len() <= 1;
        let button = |id: &'static str, label: &'static str, icon: &'static str| {
            framed(id, cx)
                .pl(px(15.))
                .pr(px(18.))
                .accessibility_label(label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .text_size(px(15.))
                        .child(Icon::empty().path(icon).size(px(16.)))
                        .child(label),
                )
        };
        let pick = |folders: bool| {
            cx.listener(move |this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
                let dest = match this.selected.first() {
                    Some(&p) => Dest::Preset(this.presets[p].id.clone()),
                    None => Dest::Untitled,
                };
                this.pick(folders, dest, cx);
            })
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .mx(px(28.))
            .mt(px(4.))
            .mb(px(28.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::FIELD_LINE)
            .child(
                canvas(
                    |_, _, _| (),
                    |bounds, _, window, _| paint_squares(window, bounds),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                div()
                    .relative()
                    .text_size(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Drop files or folders here"),
            )
            .when(adds, |this| {
                this.child(
                    div()
                        .relative()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button("empty-files", "Files", "icons/file.svg").on_click(pick(false)),
                        )
                        .child(
                            button("empty-folder", "Folder", "icons/folder.svg")
                                .on_click(pick(true)),
                        )
                        .child(
                            button("empty-browsers", "Browsers", "icons/globe.svg").on_click(
                                cx.listener(|this, _, window, cx| this.open_add(window, cx)),
                            ),
                        ),
                )
            })
    }
}
