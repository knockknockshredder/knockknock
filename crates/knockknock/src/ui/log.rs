//! The running log: three lines in the footer, or a virtualized terminal.
//! File lines are computed from their number, so a long run costs no memory.

use std::ops::Range;
use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR};
use std::time::Instant;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::{
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
    uniform_list, Bounds, Context, IntoElement, Rgba, Role, SharedString,
};

use super::app::{Mode, Shredder};
use super::format;
use super::model::{Kind, Outcome};
use super::theme;

/// What a run did, in words. File lines sit between `run_at` and the rest.
pub struct Log {
    started: Instant,
    events: Vec<(SharedString, SharedString)>,
    run_at: usize,
}

/// One line of the terminal.
struct Line {
    number: SharedString,
    text: SharedString,
    color: Rgba,
    background: Option<Rgba>,
    /// Filled steps and their color; `None` for plain events.
    steps: Option<(usize, Rgba)>,
    end: SharedString,
}

const STEPS: [(&str, Rgba); 4] = [
    ("Overwriting", theme::STEP_CYAN),
    ("Checking", theme::BLUE),
    ("Renaming", theme::STEP_PINK),
    ("Removing", theme::PEACH),
];

/// Ends the clock the running file animates by.
const STEP_RATE: f64 = 9.;

/// Random-looking zeros and ones that stay the same for the same seed.
fn bits(seed: u64, count: usize) -> String {
    let mut x = (seed.wrapping_mul(2_654_435_761) as u32).max(1);
    (0..count)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            char::from(b'0' + (x & 1) as u8)
        })
        .collect()
}

impl Log {
    pub fn new(first: impl Into<SharedString>) -> Self {
        let mut log = Self {
            started: Instant::now(),
            events: Vec::new(),
            run_at: 0,
        };
        log.say(first);
        log
    }

    /// Adds an event, stamped with the time since the program started.
    pub fn say(&mut self, text: impl Into<SharedString>) {
        let seconds = self.started.elapsed().as_secs();
        let at = format!("{:02}:{:02}", seconds / 60, seconds % 60);
        self.events.push((at.into(), text.into()));
    }

    /// File lines of the run that starts now go after the events so far.
    #[cfg_attr(not(feature = "driver"), allow(dead_code))]
    pub fn start_run(&mut self) {
        self.run_at = self.events.len();
    }

    pub fn last(&self) -> SharedString {
        self.events
            .last()
            .map_or_else(SharedString::default, |e| e.1.clone())
    }
}

/// Four small bars, `filled` of them lit.
fn steps_bar(filled: usize, color: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for i in 0..4 {
                let origin = point(bounds.left() + px(i as f32 * 12.5), bounds.top());
                let lit = if i < filled { color } else { theme::STEP_OFF };
                window.paint_quad(fill(Bounds::new(origin, size(px(9.5), px(6.))), lit));
            }
        },
    )
    .flex_none()
    .w(px(47.))
    .h(px(6.))
}

impl Shredder {
    /// File lines shown: everything processed, plus the one being processed.
    fn shown_files(&self) -> u64 {
        match self.front() {
            None => 0,
            Some(_) => self.current_file() + u64::from(matches!(self.mode, Mode::Running(_))),
        }
    }

    pub(super) fn log_lines(&self) -> usize {
        self.log.events.len() + self.shown_files() as usize
    }

    fn file_line(&self, n: u64, now: bool, short: bool) -> Line {
        let selection = &self.selection;
        let i = selection.item_of_file(n);
        let item = selection.entry(i);
        let mut name = item.path();
        if item.kind != Kind::File {
            // Which file of the item: a run will name it.
            let k = n - selection.files_before(i) + 1;
            name = format!("{name}{MAIN_SEPARATOR}{k}");
        }
        if short {
            let parts: Vec<&str> = name.rsplit(MAIN_SEPARATOR).take(2).collect();
            name = parts
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(MAIN_SEPARATOR_STR);
        }
        let number = format::count(n + 1).into();
        if now {
            let t = self.clock * STEP_RATE;
            let step = (t as u64 % 4) as usize;
            let cut = ((t % 1.) * name.chars().count() as f64) as usize;
            let rest: String = name.chars().skip(cut).collect();
            let seed = n + (t * 3.) as u64;
            return Line {
                number,
                text: format!("{}{rest}", bits(seed, cut)).into(),
                color: theme::WHITE,
                background: Some(theme::ROW_HOVER),
                steps: Some((step + 1, STEPS[step].1)),
                end: STEPS[step].0.into(),
            };
        }
        if item.outcome == Outcome::NotDeleted {
            return Line {
                number,
                text: name.into(),
                color: theme::ERROR,
                background: None,
                steps: Some((0, theme::ERROR)),
                end: "In use".into(),
            };
        }
        let end = if item.outcome == Outcome::MayBeRecoverable {
            "May be recoverable".into()
        } else {
            item.bytes
                .map(|b| format::size(b / item.files.max(1)))
                .unwrap_or_default()
                .into()
        };
        Line {
            number,
            text: name.into(),
            color: theme::LOG_TEXT,
            background: None,
            steps: Some((4, theme::STEP_DONE)),
            end,
        }
    }

    fn line(&self, n: usize) -> Line {
        let event = |(at, text): &(SharedString, SharedString)| Line {
            number: at.clone(),
            text: text.clone(),
            color: theme::TEXT,
            background: None,
            steps: None,
            end: SharedString::default(),
        };
        let shown = self.shown_files() as usize;
        let head = if shown > 0 {
            self.log.run_at
        } else {
            self.log.events.len()
        };
        if n < head {
            event(&self.log.events[n])
        } else if n < head + shown {
            let now = matches!(self.mode, Mode::Running(_)) && n == head + shown - 1;
            self.file_line((n - head) as u64, now, false)
        } else {
            event(&self.log.events[n - shown])
        }
    }

    /// The last three files of a run, fading toward the older ones.
    pub(super) fn render_mini_log(&self) -> impl IntoElement {
        let current = self.current_file();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .font_family(theme::MONO)
            .text_size(px(13.))
            .line_height(px(21.))
            .children((current.saturating_sub(2)..=current).map(|n| {
                let line = self.file_line(n, n == current, true);
                let opacity = match current - n {
                    0 => 1.,
                    1 => 0.75,
                    _ => 0.4,
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .opacity(opacity)
                    .text_color(line.color)
                    .children(line.steps.map(|(filled, color)| steps_bar(filled, color)))
                    .child(div().min_w_0().truncate().child(line.text))
            }))
    }

    fn render_log_row(&self, n: usize) -> impl IntoElement {
        let line = self.line(n);
        div()
            .w_full()
            .h(theme::LOG_ROW_HEIGHT)
            .px(px(16.))
            .flex()
            .items_center()
            .gap(px(14.))
            .text_color(line.color)
            .when_some(line.background, |this, bg| this.bg(bg))
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .flex()
                    .justify_end()
                    .text_color(theme::LOG_NUMBER)
                    .child(line.number),
            )
            .children(line.steps.map(|(filled, color)| steps_bar(filled, color)))
            .child(div().flex_1().min_w_0().truncate().child(line.text))
            .child(div().flex_none().child(line.end))
    }

    /// The expanded log.
    pub(super) fn render_terminal(&self, height: f32, cx: &mut Context<Self>) -> impl IntoElement {
        // A gradient frame around a dark panel.
        div()
            .id("log-frame")
            .flex_none()
            .mx(px(28.))
            .mb(px(12.))
            .p(px(1.))
            .rounded(px(8.))
            .bg(linear_gradient(
                100.,
                linear_color_stop(theme::BUTTON_LINE, 0.),
                linear_color_stop(theme::STEP_DONE, 1.),
            ))
            .role(Role::Log)
            .aria_label("Log")
            .child(
                div()
                    .relative()
                    .h(px(height))
                    .py(px(8.))
                    .rounded(px(7.))
                    .bg(theme::TERMINAL)
                    .font_family(theme::MONO)
                    .text_size(px(13.))
                    .child(
                        uniform_list(
                            "log",
                            self.log_lines(),
                            cx.processor(|this, range: Range<usize>, _, _| {
                                range.map(|n| this.render_log_row(n)).collect()
                            }),
                        )
                        .track_scroll(&self.log_scroll)
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&self.log_scroll)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrambled_text_is_stable_for_a_seed() {
        assert_eq!(bits(5, 12), bits(5, 12));
        assert!(bits(0, 20).chars().all(|c| c == '0' || c == '1'));
    }
}
