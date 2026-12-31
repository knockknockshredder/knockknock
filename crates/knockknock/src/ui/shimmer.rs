//! The split light that follows the pointer over the map, the main button, the
//! red buttons, the buttons of the add panel and checked checkboxes. Values are
//! those of the design's `cells()` and `draw()`.

use std::f32::consts::TAU;

use gpui_kit::{point, px, Bounds, PathBuilder, Pixels, Rgba, Window};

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

/// How far red trails and blue leads green, in periods of the bands.
pub const SPLIT: f32 = 0.012;

/// The one color rule of the shimmer: the same bands read three times, a
/// `split` apart, so they are gray or white and only their edges turn steel
/// blue or warm gray. `gain` and `extra` brighten or dim the map's squares.
pub fn split_color(u: f32, split: f32, gain: f32, extra: f32) -> Rgba {
    let r = map_light(u - split) * gain + extra;
    let g = map_light(u) * gain + extra * 0.8;
    let b = map_light(u + split) * gain + extra;
    let channel = |v: f32| v.min(255.) / 255.;
    Rgba {
        r: channel(10. + 226. * r.powf(1.12)),
        g: channel(12. + 228. * g),
        b: channel(16. + 230. * b.powf(0.9)),
        a: 1.,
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

/// The share of the split light in the main button's label; the rest is white,
/// so the label stays near white wherever the light is.
const LABEL_TRACE: f32 = 0.2;

/// The color of the main button's label at `at` (0 to 100 across the text).
pub fn label_color(at: f32, light_percent: f32) -> Rgba {
    let band = split_color((at - light_percent) / 100., SPLIT, 1., 0.);
    mix(theme::WHITE, band, LABEL_TRACE)
}

/// Brightness of the shimmer along its moving bands.
fn map_light(u: f32) -> f32 {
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

/// Dims the rim's peaks to the map's light squares (their 95th percentile in a
/// screenshot); a solid line at full light reads much brighter than squares.
const RIM_GAIN: f32 = 0.85;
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
/// because GPUI gradients have only two stops and no conic form. A `strength`
/// below 1 darkens it: with opacity the overlaps of the pieces show as dots.
pub fn paint_rim(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    width: f32,
    light: Light,
    strength: f32,
) {
    paint_rim_on(window, bounds, radius, width, light, |band| {
        mix(theme::BLACK, band, strength)
    });
}

/// The rim of a red button. Its dark bands are the button's own red, because
/// black ones would look like gaps in the edge.
pub fn paint_red_rim(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    width: f32,
    light: Light,
) {
    paint_rim_on(window, bounds, radius, width, light, |band| {
        mix(theme::RED_TOP, band, band.g)
    });
}

fn paint_rim_on(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    width: f32,
    light: Light,
    color: impl Fn(Rgba) -> Rgba,
) {
    // The stroke is centered on its path, so pull the path in by half a width.
    let inner = bounds.dilate(px(-width / 2.));
    let points = outline(inner, radius - width / 2.);
    let offset = light.percent() / 100.;
    let distance = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let perimeter: f32 = points.windows(2).map(|p| distance(p[0], p[1])).sum();
    let mut walked = 0.;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let piece = distance(a, b);
        // By distance, not by angle: an angle crowds the bands into the middle
        // of a wide button, where their edges look like jumps.
        let along = (walked + piece / 2.) / perimeter;
        walked += piece;
        // Lengthen each piece a little so the joints do not show gaps.
        let length = piece.max(f32::EPSILON);
        let (ux, uy) = ((b.0 - a.0) / length * 0.4, (b.1 - a.1) / length * 0.4);
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(point(px(a.0 - ux), px(a.1 - uy)));
        path.line_to(point(px(b.0 + ux), px(b.1 + uy)));
        if let Ok(path) = path.build() {
            // Whole periods around the outline, so there is no seam.
            let band = split_color(along - offset, SPLIT, RIM_GAIN, 0.);
            window.paint_path(path, color(band));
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

    /// WCAG relative luminance.
    fn luminance(color: Rgba) -> f32 {
        let linear = |v: f32| {
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    #[test]
    fn the_label_is_readable_wherever_the_light_is() {
        // The top of the button's gradient is its lightest part.
        let button = luminance(theme::BUTTON_TOP);
        for position in 0..=1000 {
            let light = Light {
                position: position as f32 / 1000.,
                ..Light::default()
            };
            for at in 0..=100 {
                let label = luminance(label_color(at as f32, light.percent()));
                let contrast = (label + 0.05) / (button + 0.05);
                assert!(contrast >= 4.5, "{contrast} at {at}, light {position}");
            }
        }
    }
}
