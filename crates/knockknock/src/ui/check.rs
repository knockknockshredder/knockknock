//! A checkbox whose frame and checkmark shimmer when checked.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, quad, size, App,
    BorderStyle, Bounds, ClickEvent, ElementId, PathBuilder, Pixels, Role, SharedString, Toggled,
    Window,
};

use super::shimmer::{self, Light};
use super::theme;

type ToggleHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The clickable area is 40 by `height`; the box inside is 20 by 20.
#[derive(IntoElement)]
pub struct ShimmerCheck {
    id: ElementId,
    label: SharedString,
    checked: bool,
    light: Light,
    height: Pixels,
    on_toggle: ToggleHandler,
}

impl ShimmerCheck {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
        light: Light,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            light,
            height: px(54.),
            on_toggle: Box::new(on_toggle),
        }
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }
}

impl RenderOnce for ShimmerCheck {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (checked, light) = (self.checked, self.light);
        div()
            .id(self.id)
            .role(Role::CheckBox)
            .aria_label(self.label)
            .aria_toggled(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .tab_stop(true)
            .test_support()
            .focusable()
            .flex_none()
            .w(px(40.))
            .h(self.height)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_2()
            .border_color(gpui_kit::transparent_black())
            .focus_visible(|style| style.border_color(theme::WHITE))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| paint(window, bounds, checked, light),
                )
                .size(px(20.)),
            )
            .on_click(self.on_toggle)
    }
}

fn paint(window: &mut Window, bounds: Bounds<Pixels>, checked: bool, light: Light) {
    if !checked {
        window.paint_quad(quad(
            bounds,
            px(4.),
            theme::CHROME,
            px(1.5),
            theme::CHECK_LINE,
            BorderStyle::Solid,
        ));
        return;
    }
    window.paint_quad(
        fill(
            bounds,
            linear_gradient(
                180.,
                linear_color_stop(theme::CHECK_TOP, 0.),
                linear_color_stop(theme::CHECK_BOTTOM, 1.),
            ),
        )
        .corner_radii(px(4.)),
    );
    shimmer::paint_rim(window, bounds, 4., 1.5, light, 1.);
    paint_mark(window, Bounds::new(bounds.origin, size(px(20.), px(20.))));
}

/// The mark, built from short pieces to carry a three-color gradient.
fn paint_mark(window: &mut Window, bounds: Bounds<Pixels>) {
    // The design draws it in a 20 unit box scaled to 18 and centered.
    let at = |x: f32, y: f32| {
        point(
            bounds.left() + px(1. + x * 0.9),
            bounds.top() + px(1. + y * 0.9),
        )
    };
    let color = |x: f32| {
        let t = ((x - 5.) / 10.5).clamp(0., 1.);
        let (from, to, f) = if t < 0.45 {
            (theme::WHITE, theme::CHECK_COOL, t / 0.45)
        } else if t < 0.75 {
            (theme::CHECK_COOL, theme::CHECK_WARM, (t - 0.45) / 0.3)
        } else {
            (theme::CHECK_WARM, theme::WHITE, (t - 0.75) / 0.25)
        };
        gpui_kit::Rgba {
            r: from.r + (to.r - from.r) * f,
            g: from.g + (to.g - from.g) * f,
            b: from.b + (to.b - from.b) * f,
            a: 1.,
        }
    };
    const PIECES: usize = 4;
    for (from, to) in [((5., 10.5), (8.5, 14.)), ((8.5, 14.), (15.5, 6.5))] {
        for i in 0..PIECES {
            let lerp = |t: f32| (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            let (a, b) = (
                lerp(i as f32 / PIECES as f32),
                lerp((i + 1) as f32 / PIECES as f32),
            );
            let mut path = PathBuilder::stroke(px(2.3));
            path.move_to(at(a.0, a.1));
            path.line_to(at(b.0, b.1));
            if let Ok(path) = path.build() {
                window.paint_path(path, color((a.0 + b.0) / 2.));
            }
        }
    }
}
