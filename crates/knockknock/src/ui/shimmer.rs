//! The colored light that follows the pointer over the map, the main button and
//! checked checkboxes. Values are those of the design's `cells()` and `draw()`.

use std::f32::consts::TAU;

use gpui_kit::{point, px, Bounds, PathBuilder, Pixels, Point, Rgba, Window};

use super::theme;

/// Where the light is, as a share of the window width, and where it is going.
#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub position: f32,
    pub aim: f32,
}

/// The light eases toward the pointer by this share of the distance per frame.
const EASE: f32 = 0.12;
/// Closer than this it counts as arrived, and no more frames are asked for.
const ARRIVED: f32 = 0.002;

impl Default for Light {
    fn default() -> Self {
        Self {
            position: 0.3,
            aim: 0.3,
        }
    }
}

impl Light {
    /// Moves one frame toward the aim. Returns whether another frame is needed.
    pub fn step(&mut self, reduce_motion: bool) -> bool {
        let distance = self.aim - self.position;
        if reduce_motion || distance.abs() <= ARRIVED {
            self.position = self.aim;
            return false;
        }
        self.position += distance * EASE;
        true
    }

    /// The light's position in percent, `--l` in the design.
    pub fn percent(self) -> f32 {
        self.position * 130. - 15.
    }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// The color at `at` on a line of `(position, color)` stops.
fn gradient(stops: &[(f32, Rgba)], at: f32) -> Rgba {
    let (first_at, first) = stops[0];
    if at <= first_at {
        return first;
    }
    stops
        .windows(2)
        .find(|pair| at <= pair[1].0)
        .map_or(stops[stops.len() - 1].1, |pair| {
            let span = (pair[1].0 - pair[0].0).max(f32::EPSILON);
            mix(pair[0].1, pair[1].1, (at - pair[0].0) / span)
        })
}

/// The rim's conic gradient; `turn` runs from 0 to 1 clockwise from the top.
pub fn rim_color(turn: f32) -> Rgba {
    use theme::{BLUE, CYAN, PEACH, PINK, RIM_GRAY, WHITE};
    const STOPS: [(f32, Rgba); 16] = [
        (0., RIM_GRAY),
        (0.08, WHITE),
        (0.148, CYAN),
        (0.216, BLUE),
        (0.284, PINK),
        (0.352, PEACH),
        (0.42, WHITE),
        (0.52, RIM_GRAY),
        (0.62, WHITE),
        (0.68, PEACH),
        (0.74, PINK),
        (0.80, BLUE),
        (0.86, CYAN),
        (0.92, WHITE),
        (1.0, RIM_GRAY),
        (1.0, RIM_GRAY),
    ];
    gradient(&STOPS, turn.rem_euclid(1.))
}

/// The color of the main button's label at `at` (0 to 100 across the text).
pub fn label_color(at: f32, light_percent: f32) -> Rgba {
    use theme::{BLUE, CYAN, PEACH, PINK, WHITE};
    let from = light_percent - 34.;
    let step = 68. / 5.;
    let stops = [WHITE, CYAN, BLUE, PINK, PEACH, WHITE];
    let stops: [(f32, Rgba); 6] = std::array::from_fn(|i| (from + step * i as f32, stops[i]));
    gradient(&stops, at)
}

/// Brightness of the map along its moving bands.
pub fn map_light(u: f32) -> f32 {
    const STOPS: [(f32, f32); 10] = [
        (0., 0.24),
        (0.14, 0.5),
        (0.27, 0.9),
        (0.36, 1.),
        (0.42, 0.42),
        (0.5, 0.22),
        (0.66, 0.46),
        (0.82, 0.8),
        (0.9, 0.5),
        (1., 0.24),
    ];
    let t = u.rem_euclid(1.);
    let k = STOPS
        .windows(2)
        .position(|pair| t <= pair[1].0)
        .unwrap_or(STOPS.len() - 2);
    let (a, b) = (STOPS[k], STOPS[k + 1]);
    let f = (t - a.0) / (b.0 - a.0);
    a.1 + (b.1 - a.1) * f * f * (3. - 2. * f)
}

/// Longest straight piece of a rim; shorter pieces give a smoother gradient.
const SEGMENT: f32 = 6.;
const CORNER_STEPS: usize = 6;

/// Points around a rounded rectangle, starting and ending at the same place.
fn outline(bounds: Bounds<Pixels>, radius: f32) -> Vec<(f32, f32)> {
    let (left, top) = (f32::from(bounds.left()), f32::from(bounds.top()));
    let (right, bottom) = (f32::from(bounds.right()), f32::from(bounds.bottom()));
    // Each corner as center and start angle, clockwise from the top right.
    let corners = [
        (right - radius, top + radius, -TAU / 4.),
        (right - radius, bottom - radius, 0.),
        (left + radius, bottom - radius, TAU / 4.),
        (left + radius, top + radius, TAU / 2.),
    ];
    let mut points = vec![(left + radius, top)];
    for (cx, cy, start) in corners {
        let entry = (cx + radius * start.cos(), cy + radius * start.sin());
        let (px0, py0) = points[points.len() - 1];
        let pieces = ((entry.0 - px0).hypot(entry.1 - py0) / SEGMENT).ceil() as usize;
        for i in 1..=pieces {
            let t = i as f32 / pieces as f32;
            points.push((px0 + (entry.0 - px0) * t, py0 + (entry.1 - py0) * t));
        }
        for i in 1..=CORNER_STEPS {
            let angle = start + TAU / 4. * i as f32 / CORNER_STEPS as f32;
            points.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
        }
    }
    points
}

/// Paints the shimmering border of `bounds`, built from short colored pieces
/// because GPUI gradients have only two stops and no conic form.
pub fn paint_rim(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    width: f32,
    light: Light,
) {
    let center: Point<Pixels> = bounds.center();
    // The stroke is centered on its path, so pull the path in by half a width.
    let inner = bounds.dilate(px(-width / 2.));
    let points = outline(inner, radius - width / 2.);
    let offset = light.percent() / 100.;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let mid = ((a.0 + b.0) / 2., (a.1 + b.1) / 2.);
        let angle = (mid.0 - f32::from(center.x)).atan2(f32::from(center.y) - mid.1);
        // Lengthen each piece a little so the joints do not show gaps.
        let length = (b.0 - a.0).hypot(b.1 - a.1).max(f32::EPSILON);
        let (ux, uy) = ((b.0 - a.0) / length * 0.4, (b.1 - a.1) / length * 0.4);
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(point(px(a.0 - ux), px(a.1 - uy)));
        path.line_to(point(px(b.0 + ux), px(b.1 + uy)));
        if let Ok(path) = path.build() {
            window.paint_path(path, rim_color(angle / TAU - offset));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_arrives_and_then_asks_for_no_more_frames() {
        let mut light = Light {
            aim: 0.9,
            ..Light::default()
        };
        let mut frames = 0;
        while light.step(false) {
            frames += 1;
            assert!(frames < 100);
        }
        assert_eq!(light.position, 0.9);
        light.aim = 0.1;
        assert!(!light.step(true), "reduced motion jumps");
    }
}
