//! The main button with its shimmering rim and label, and the looks shared by
//! the kit buttons used elsewhere.

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, App, BoxShadow,
    ClickEvent, ElementId, FontWeight, HighlightStyle, Role, SharedString, StyledText, Window,
};

use super::shimmer::{self, Light};
use super::theme;

/// A borderless icon button: gray, white under the pointer.
pub fn ghost(id: impl Into<ElementId>, cx: &App) -> Button {
    Button::new(id).custom(
        ButtonCustomVariant::new(cx)
            .foreground(theme::MUTED.into())
            .hover_foreground(theme::TEXT.into()),
    )
}

/// The design's secondary button: black with a gray frame.
pub fn framed(id: impl Into<ElementId>, cx: &App) -> Button {
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme::TEXT.into())
                .hover(theme::CHROME.into())
                .active(theme::HAIRLINE.into()),
        )
        .h(px(44.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::BUTTON_LINE)
        .font_weight(FontWeight::SEMIBOLD)
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct ShimmerButton {
    label: SharedString,
    light: Light,
    on_click: ClickHandler,
}

impl ShimmerButton {
    pub fn new(
        label: impl Into<SharedString>,
        light: Light,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            light,
            on_click: Box::new(on_click),
        }
    }
}

impl RenderOnce for ShimmerButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let light = self.light;
        // One color per character: GPUI text has no gradient fill.
        let count = self.label.chars().count().max(1) as f32;
        let colors: Vec<_> = self
            .label
            .char_indices()
            .enumerate()
            .map(|(i, (start, c))| {
                let at = (i as f32 + 0.5) / count * 100.;
                let style = HighlightStyle {
                    color: Some(shimmer::label_color(at, light.percent()).into()),
                    ..Default::default()
                };
                (start..start + c.len_utf8(), style)
            })
            .collect();
        let glow = |color: gpui_kit::Rgba, x: f32| BoxShadow {
            color: color.into(),
            offset: point(px(x), px(10.)),
            blur_radius: px(34.),
            spread_radius: px(-14.),
            inset: false,
        };

        div()
            .id("main-button")
            .role(Role::Button)
            .aria_label(self.label.clone())
            .tab_stop(true)
            .focusable()
            .relative()
            .flex_none()
            .w(px(300.))
            .h(px(60.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .bg(linear_gradient(
                180.,
                linear_color_stop(theme::BUTTON_TOP, 0.),
                linear_color_stop(theme::BUTTON_BOTTOM, 1.),
            ))
            .shadow(vec![
                glow(theme::GLOW_CYAN, -14.),
                glow(theme::GLOW_PINK, 14.),
            ])
            .text_size(px(19.))
            .font_weight(FontWeight::SEMIBOLD)
            .focus_visible(|style| style.border_2().border_color(theme::WHITE))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        shimmer::paint_rim(window, bounds, 10., 2., light);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(StyledText::new(self.label).with_highlights(colors))
            .on_click(self.on_click)
    }
}
