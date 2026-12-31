//! The running log: three lines in the footer, or a virtualized terminal.

use std::ops::Range;
use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR};

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::{
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
    uniform_list, Bounds, Context, IntoElement, Rgba, Role, SharedString,
};

use super::app::Shredder;
use super::format;
use super::log_book::{self, FileLine, StepKind};
use super::model::{reason_text, recoverable_text};
use super::theme;
use crate::core::run::FileOutcome;
use crate::core::settings::PathDisplay;

struct Line {
    number: SharedString,
    text: SharedString,
    color: Rgba,
    background: Option<Rgba>,
    steps: Option<[Rgba; 4]>,
    end: SharedString,
}

const STEP_ORDER: [StepKind; 4] = [
    StepKind::Overwriting,
    StepKind::Checking,
    StepKind::Renaming,
    StepKind::Removing,
];

const STEP_COLORS: [(StepKind, Rgba); 4] = [
    (StepKind::Overwriting, theme::STEP_CYAN),
    (StepKind::Checking, theme::BLUE),
    (StepKind::Renaming, theme::STEP_PINK),
    (StepKind::Removing, theme::PEACH),
];

fn step_color(kind: StepKind) -> Rgba {
    STEP_COLORS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, c)| *c)
        .unwrap_or(theme::STEP_DONE)
}

fn step_label(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Overwriting => "Overwriting",
        StepKind::Checking => "Checking",
        StepKind::Renaming => "Renaming",
        StepKind::Removing => "Removing",
    }
}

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

fn path_short(path: &str) -> String {
    let parts: Vec<&str> = path.rsplit(MAIN_SEPARATOR).take(2).collect();
    parts
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(MAIN_SEPARATOR_STR)
}

fn file_end(file: &FileLine, is_working: bool, run_going: bool) -> SharedString {
    match (file.outcome, file.failure, file.recoverable) {
        (Some(FileOutcome::Failed), Some(reason), _) => reason_text(reason).into(),
        (Some(FileOutcome::MayBeRecoverable), _, Some(reason)) => recoverable_text(reason).into(),
        (Some(FileOutcome::MayBeRecoverable), _, None) => "May be recoverable".into(),
        (Some(FileOutcome::Overwritten), _, _) => {
            file.size.map(format::size).unwrap_or_default().into()
        }
        (None, _, _) => {
            if is_working {
                file.current.map(step_label).unwrap_or_default().into()
            } else if run_going && !file.steps.is_empty() {
                "Not removed yet".into()
            } else {
                String::new().into()
            }
        }
        _ => String::new().into(),
    }
}

fn file_color(file: &FileLine, is_working: bool) -> Rgba {
    match file.outcome {
        Some(FileOutcome::Failed) => theme::ERROR,
        Some(_) => theme::LOG_TEXT,
        None if is_working => theme::WHITE,
        None => theme::LOG_TEXT,
    }
}

fn bar_colors(file: &FileLine, is_working: bool) -> [Rgba; 4] {
    let mut out = [theme::STEP_OFF; 4];
    for (i, kind) in STEP_ORDER.iter().copied().enumerate() {
        if file.steps.has(kind) {
            out[i] = if file.outcome.is_some() {
                match file.outcome {
                    Some(FileOutcome::Failed) => theme::ERROR,
                    _ => theme::STEP_DONE,
                }
            } else if is_working && file.current == Some(kind) {
                step_color(kind)
            } else {
                theme::STEP_DONE
            };
        }
    }
    out
}

fn scramble(text: &str, fraction: f64, seed: u64) -> String {
    if fraction <= 0.0 {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = ((fraction.clamp(0.0, 1.0)) * chars.len() as f64) as usize;
    let rest: String = chars.iter().skip(cut).collect();
    format!("{}{rest}", bits(seed, cut))
}

fn displayed_file_path(file: &FileLine, mode: PathDisplay) -> String {
    log_book::paths::display(&file.path, mode, file.number)
}

fn steps_bar(colors: [Rgba; 4]) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (i, color) in colors.iter().copied().enumerate() {
                let origin = point(bounds.left() + px(i as f32 * 12.5), bounds.top());
                window.paint_quad(fill(Bounds::new(origin, size(px(9.5), px(6.))), color));
            }
        },
    )
    .flex_none()
    .w(px(47.))
    .h(px(6.))
}

impl Shredder {
    pub(super) fn log_lines(&self) -> usize {
        self.log.len()
    }

    fn file_line_view(&self, file: &FileLine, index: usize, show_full: bool) -> Line {
        let path = displayed_file_path(file, self.path_display);
        let text = if show_full {
            path
        } else {
            match self.path_display {
                PathDisplay::Full => path_short(&path),
                _ => path,
            }
        };
        let is_working = self.log.is_working(index);
        let run_going = self.running();
        let text = if is_working && !self.reduce_motion {
            let total = file.bytes_total.max(file.size.unwrap_or(0)).max(1);
            let pass = file.pass.max(1);
            let passes = file.passes.max(1);
            let fraction =
                ((pass - 1) as f64 + (file.bytes_done as f64 / total as f64)) / passes as f64;
            scramble(&text, fraction, file.number.wrapping_add(file.bytes_done))
        } else {
            text
        };
        Line {
            number: format::count(file.number).into(),
            text: text.into(),
            color: file_color(file, is_working),
            background: if is_working {
                Some(theme::ROW_HOVER)
            } else {
                None
            },
            steps: Some(bar_colors(file, is_working)),
            end: file_end(file, is_working, run_going),
        }
    }

    fn line(&self, n: usize) -> Option<Line> {
        match self.log.line(n)? {
            log_book::Line::Plain(plain) => Some(Line {
                number: plain.at.clone().into(),
                text: plain.render(self.path_display).into(),
                color: theme::TEXT,
                background: None,
                steps: None,
                end: SharedString::default(),
            }),
            log_book::Line::File(file) => Some(self.file_line_view(file, n, true)),
        }
    }

    /// The last three files of a run, fading toward the older ones.
    pub(super) fn render_mini_log(&self) -> impl IntoElement {
        let indexes = self.log.last_file_indexes().to_vec();
        let last = indexes.len().saturating_sub(1);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .font_family(theme::MONO)
            .text_size(px(13.))
            .line_height(px(21.))
            .children(indexes.iter().enumerate().filter_map(|(pos, &idx)| {
                let line = match self.log.line(idx)? {
                    log_book::Line::File(file) => self.file_line_view(file, idx, false),
                    log_book::Line::Plain(_) => return None,
                };
                let opacity = match last - pos {
                    0 => 1.,
                    1 => 0.75,
                    _ => 0.4,
                };
                let text = div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(line.steps.is_some(), |this| this.text_ellipsis_start())
                    .when(line.steps.is_none(), |this| this.text_ellipsis())
                    .child(line.text);
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .opacity(opacity)
                        .text_color(line.color)
                        .children(line.steps.map(steps_bar))
                        .child(text),
                )
            }))
    }

    fn render_log_row(&self, n: usize) -> impl IntoElement {
        let Some(line) = self.line(n) else {
            return div().h(theme::LOG_ROW_HEIGHT).into_any_element();
        };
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
            .children(line.steps.map(steps_bar))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(line.steps.is_some(), |this| this.text_ellipsis_start())
                    .when(line.steps.is_none(), |this| this.text_ellipsis())
                    .child(line.text),
            )
            .child(div().flex_none().child(line.end))
            .into_any_element()
    }

    /// The expanded log.
    pub(super) fn render_terminal(&self, height: f32, cx: &mut Context<Self>) -> impl IntoElement {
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
    use std::path::Path;
    use std::sync::Arc;

    fn line_with_steps() -> FileLine {
        let mut line = FileLine {
            number: 1,
            path: Arc::from(Path::new("C:/a.txt")),
            steps: log_book::Steps::default(),
            current: Some(StepKind::Checking),
            pass: 0,
            passes: 0,
            bytes_done: 0,
            bytes_total: 0,
            size: Some(10),
            outcome: None,
            recoverable: None,
            failure: None,
        };
        line.steps.set(StepKind::Overwriting);
        line.steps.set(StepKind::Checking);
        line
    }

    #[test]
    fn calm_waiting_line_says_not_removed_yet_only_while_running() {
        let line = line_with_steps();
        assert_eq!(file_end(&line, false, true).as_ref(), "Not removed yet");
        assert_eq!(file_end(&line, false, false).as_ref(), "");
    }

    #[test]
    fn working_line_shows_current_step() {
        let line = line_with_steps();
        assert_eq!(file_end(&line, true, true).as_ref(), "Checking");
    }

    #[test]
    fn calm_waiting_line_uses_calm_colors_and_done_steps() {
        let line = line_with_steps();
        assert_eq!(file_color(&line, false), theme::LOG_TEXT);
        assert_eq!(
            bar_colors(&line, false),
            [
                theme::STEP_DONE,
                theme::STEP_DONE,
                theme::STEP_OFF,
                theme::STEP_OFF
            ]
        );
        assert_eq!(bar_colors(&line, false)[1], theme::STEP_DONE);
    }

    #[test]
    fn working_line_uses_active_colors() {
        let line = line_with_steps();
        assert_eq!(file_color(&line, true), theme::WHITE);
        assert_eq!(
            bar_colors(&line, true),
            [
                theme::STEP_DONE,
                theme::BLUE,
                theme::STEP_OFF,
                theme::STEP_OFF
            ]
        );
    }
}
