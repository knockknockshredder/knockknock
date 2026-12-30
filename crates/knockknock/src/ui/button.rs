//! The main button with its shimmering rim and label, and the looks shared by
//! the kit buttons used elsewhere.

use gpui_kit::base::{A11yDisabledExt as _, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, App, Bounds, BoxShadow,
    ClickEvent, ElementId, FocusHandle, FontWeight, HighlightStyle, Pixels, Role, SharedString,
    StyledText, Window,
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

/// The design's plain primary button: white with black text.
pub fn solid(id: impl Into<ElementId>, label: &'static str, cx: &App) -> Button {
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(theme::TEXT.into())
                .foreground(theme::BLACK.into())
                .hover(theme::SOFT.into())
                .active(theme::STEP_DONE.into()),
        )
        // The component fills a custom button at rest with a fifth of its colour.
        .bg(theme::TEXT)
        .h(px(44.))
        .px(px(20.))
        .rounded(px(8.))
        .font_weight(FontWeight::BOLD)
        .accessibility_label(label)
        .child(label)
}

/// Paints over the whole of its parent.
fn over(paint: impl Fn(&mut Window, Bounds<Pixels>) + 'static) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint(window, bounds),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The shimmering rim of its parent.
pub fn rim(radius: f32, width: f32, light: Light, strength: f32) -> impl IntoElement {
    over(move |window, bounds| {
        shimmer::paint_rim(window, bounds, radius, width, light, strength);
    })
}

/// The look of a button that destroys something. While it cannot be pressed
/// its rim is plain: dimming the shimmer would show its joints.
pub fn red<E: Styled + ParentElement>(button: E, light: Light, ready: bool) -> E {
    let button = button.relative().bg(linear_gradient(
        180.,
        linear_color_stop(theme::RED_TOP, 0.),
        linear_color_stop(theme::RED_BOTTOM, 1.),
    ));
    if !ready {
        return button.border_2().border_color(theme::RED_LINE);
    }
    button.child(over(move |window, bounds| {
        shimmer::paint_red_rim(window, bounds, 8., 2., light);
    }))
}

/// The focus of a hand-made button, kept between frames.
pub fn focus_of(id: &'static str, window: &mut Window, cx: &mut App) -> FocusHandle {
    window
        .use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(true))
        .read(cx)
        .clone()
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct ShimmerButton {
    label: SharedString,
    /// What a screen reader says after the label.
    description: Option<String>,
    light: Light,
    disabled: bool,
    wide: bool,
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
            description: None,
            light,
            disabled: false,
            wide: false,
            on_click: Box::new(on_click),
        }
    }

    pub fn described(mut self, description: String) -> Self {
        self.description = Some(description);
        self
    }

    /// Dimmed, not clickable and skipped by the keyboard.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// As wide as its parent, as on the screens before the presets are open.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }
}

impl RenderOnce for ShimmerButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = focus_of("main-button-focus", window, cx);
        let light = self.light;
        let strength = if self.disabled { 0.45 } else { 1. };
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
            color: gpui_kit::Rgba {
                a: color.a * strength,
                ..color
            }
            .into(),
            offset: point(px(x), px(10.)),
            blur_radius: px(34.),
            spread_radius: px(-14.),
            inset: false,
        };

        div()
            .id("main-button")
            .role(Role::Button)
            .aria_label(match &self.description {
                Some(description) => format!("{}, {description}", self.label).into(),
                None => self.label.clone(),
            })
            .test_support()
            .relative()
            .flex_none()
            .map(|this| {
                if self.wide {
                    this.w_full()
                } else {
                    this.w(px(300.))
                }
            })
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
            .child(rim(10., 2., light, strength))
            // One line, however long the preset's name is.
            .child(
                div()
                    .min_w_0()
                    .px(px(16.))
                    .truncate()
                    .opacity(strength)
                    .child(StyledText::new(self.label).with_highlights(colors)),
            )
            .when(!self.disabled, |this| {
                this.track_focus(&focus).on_click(self.on_click)
            })
            .a11y_disabled(self.disabled)
    }
}
