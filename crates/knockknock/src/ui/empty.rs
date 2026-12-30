//! What shows when there is nothing to delete yet: where to drop and what to add.

use gpui_kit::component::Icon;
use gpui_kit::{
    canvas, div, fill, point, prelude::*, px, size, Bounds, Context, FontWeight, IntoElement,
    Pixels, Rgba, Window,
};

use super::app::Shredder;
use super::button::framed;
use super::edit::Dest;
use super::shimmer::{self, Light};
use super::theme;

/// How bright the squares get, so that they stay behind the text.
const DIMMED: f32 = 0.3;

/// The squares behind the text, with the light of the map: they fade out
/// towards the middle.
fn paint_squares(window: &mut Window, bounds: Bounds<Pixels>, light: Light) {
    const STEP: f32 = 12.;
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (columns, rows) = ((width / STEP) as usize, (height / STEP) as usize);
    // What is left over is shared by both sides.
    let (left, top) = (width % STEP / 2., height % STEP / 2.);
    for row in 0..rows {
        for column in 0..columns {
            let (x, y) = (
                left + (column as f32 + 0.5) * STEP,
                top + (row as f32 + 0.5) * STEP,
            );
            // 0 in the middle, 1 at the edges.
            let across = (x / width - 0.5).abs() * 2.;
            let down = (y / height - 0.5).abs() * 2.;
            let far = (across * across + down * down).sqrt().min(1.);
            let strength = ((far - 0.25) / 0.6).clamp(0., 1.);
            if strength == 0. {
                continue;
            }
            // As `map::paint` reads the bands.
            let u = x / width * 1.15 + y / height * 0.34 - light.position * 0.7
                + 0.045 * (x * 0.021 + y * 0.045).sin();
            window.paint_quad(fill(
                Bounds::new(
                    bounds.origin + point(px(x - 5.), px(y - 5.)),
                    size(px(10.), px(10.)),
                ),
                Rgba {
                    a: strength * DIMMED,
                    ..shimmer::split_color(u, shimmer::SPLIT, 1., 0.)
                },
            ));
        }
    }
}

impl Shredder {
    pub(super) fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // With several presets selected there is no one to add to.
        let adds = self.selected.len() <= 1;
        let light = self.light;
        let button = |id: &'static str, label: &'static str, icon: &'static str| {
            framed(id, cx)
                .bg(theme::BLACK)
                .border_color(theme::SOFT)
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
                    move |bounds, _, window, _| paint_squares(window, bounds, light),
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
                    .child(if adds {
                        "Drop files or folders here"
                    } else {
                        "Select one preset to add files"
                    }),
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
