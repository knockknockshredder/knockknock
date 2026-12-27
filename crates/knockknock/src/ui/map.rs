//! The map: every square stands for the same number of files, one framed panel
//! per preset. Layout and colors follow the design's `cells()` and `draw()`.

use std::ops::Range;

use gpui_kit::{
    fill, point, px, quad, size, App, BorderStyle, Bounds, FontWeight, Pixels, Point, Rgba,
    SharedString, TextAlign, TextRun, Window,
};

use super::format;
use super::model::Outcome;
use super::shimmer::{self, Light};
use super::theme;

/// What the map needs to know about one item.
#[derive(Clone, Copy, Debug)]
pub struct Square {
    pub files: u64,
    pub outcome: Outcome,
    pub single_file: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    /// First item with files in this square.
    pub item: usize,
    /// Last item with files in this square.
    pub last: usize,
    /// Files of the whole selection up to and including this square.
    pub end: u64,
    pub not_deleted: bool,
    pub may_remain: bool,
}

#[derive(Clone, Debug)]
pub struct Panel {
    pub x: f32,
    pub width: f32,
    pub cells: Range<usize>,
}

#[derive(Debug)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// Room above the panels for their names.
    pub label_height: f32,
    pub rows: usize,
    pub cell_width: f32,
    pub cell_height: f32,
    pub files_per_cell: u64,
    pub cells: Vec<Cell>,
    pub panels: Vec<Panel>,
}

const PADDING: f32 = 6.;
const GAP: f32 = 12.;
const LABEL_HEIGHT: f32 = 22.;
const MAX_CELL: f32 = 18.;
const MIN_CELL: f32 = 8.;

/// Picks the smallest number of files per square that keeps squares at least 8
/// pixels wide, and among those the shape closest to square.
///
/// `parts` are the items of each panel as ranges into `squares`.
pub fn layout(
    squares: &[Square],
    parts: &[Range<usize>],
    width: f32,
    height: f32,
    labels: bool,
) -> Layout {
    let label_height = if labels { LABEL_HEIGHT } else { 0. };
    // A part with no files yet, or none at all, gets no panel.
    let (parts, totals): (Vec<&Range<usize>>, Vec<u64>) = parts
        .iter()
        .map(|part| {
            let files: u64 = squares[part.clone()].iter().map(|s| s.files).sum();
            (part, files)
        })
        .filter(|(_, files)| *files > 0)
        .unzip();
    let panel_count = parts.len().max(1) as f32;
    let cells_width = (width - (panel_count - 1.) * GAP - panel_count * PADDING * 2.).max(1.);
    let cells_height = (height - label_height - PADDING * 2.).max(MIN_CELL);
    let max_rows = ((cells_height / MIN_CELL) as usize).max(1);

    let mut per_cell = 0;
    let (rows, columns, cell_width, cell_height) = loop {
        per_cell += 1;
        let counts: Vec<u64> = totals.iter().map(|t| t.div_ceil(per_cell)).collect();
        let mut best: Option<(f32, usize, Vec<u64>, f32, f32)> = None;
        for rows in 1..=max_rows {
            let columns: Vec<u64> = counts.iter().map(|c| c.div_ceil(rows as u64)).collect();
            let all = columns.iter().sum::<u64>().max(1) as f32;
            let x = (cells_width / all).min(MAX_CELL);
            let y = (cells_height / rows as f32).min(MAX_CELL);
            let skew = (x / y).ln().abs();
            if x >= MIN_CELL && best.as_ref().is_none_or(|b| skew < b.0) {
                best = Some((skew, rows, columns, x, y));
            }
        }
        // A window too narrow for any choice still has to draw something.
        if let Some((_, rows, columns, x, y)) = best {
            break (rows, columns, x, y);
        }
        if counts.iter().all(|c| *c <= 1) {
            break (1, counts, MIN_CELL, cells_height.min(MAX_CELL));
        }
    };

    let all_columns = columns.iter().sum::<u64>().max(1) as f32;
    let mut cells = Vec::new();
    let mut panels = Vec::new();
    let mut x = 0.;
    // Index of the item being walked, and the files before it.
    let (mut item, mut before) = (0, 0);
    for ((part, total), columns) in parts.iter().zip(&totals).zip(&columns) {
        while item < part.start {
            before += squares[item].files;
            item += 1;
        }
        let panel_start = cells.len();
        let first_file = before;
        let panel_end = first_file + total;
        let mut from = first_file;
        while from < panel_end {
            let end = panel_end.min(from + per_cell);
            while before + squares[item].files <= from {
                before += squares[item].files;
                item += 1;
            }
            let (first, mut last, mut last_before) = (item, item, before);
            let (mut not_deleted, mut may_remain) = (false, false);
            loop {
                not_deleted |= squares[last].outcome == Outcome::NotDeleted;
                may_remain |= squares[last].outcome == Outcome::MayBeRecoverable;
                if last_before + squares[last].files >= end {
                    break;
                }
                last_before += squares[last].files;
                last += 1;
            }
            cells.push(Cell {
                item: first,
                last,
                end,
                not_deleted,
                may_remain,
            });
            from = end;
        }
        let panel_width = PADDING * 2. + cells_width * *columns as f32 / all_columns;
        panels.push(Panel {
            x,
            width: panel_width,
            cells: panel_start..cells.len(),
        });
        x += panel_width + GAP;
    }

    Layout {
        width,
        height,
        label_height,
        rows,
        cell_width,
        cell_height,
        files_per_cell: per_cell,
        cells,
        panels,
    }
}

impl Layout {
    /// The item under a point given relative to the map's top left corner.
    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        let row = ((y - self.label_height - PADDING) / self.cell_height).floor();
        if row < 0. || row >= self.rows as f32 {
            return None;
        }
        let panel = self.panels.iter().find(|p| x >= p.x && x < p.x + p.width)?;
        let column = ((x - panel.x - PADDING) / self.cell_width).floor();
        if column < 0. {
            return None;
        }
        let index = panel.cells.start + column as usize * self.rows + row as usize;
        panel.cells.contains(&index).then(|| self.cells[index].item)
    }

    fn cell_origin(&self, panel: &Panel, index: usize) -> (f32, f32) {
        let n = index - panel.cells.start;
        (
            panel.x + PADDING + (n / self.rows) as f32 * self.cell_width,
            self.label_height + PADDING + (n % self.rows) as f32 * self.cell_height,
        )
    }
}

/// The parts of the state that change how the squares look, but not where.
pub struct Look<'a> {
    pub light: Light,
    /// Pointer position relative to the map.
    pub pointer: Option<(f32, f32)>,
    pub hovered: Option<usize>,
    /// Files already processed, while a run goes on or after it.
    pub front: Option<f64>,
    pub running: bool,
    pub squares: &'a [Square],
    /// Preset name and file count per panel, when there are several.
    pub labels: &'a [(SharedString, u64)],
    pub hovered_panel: Option<usize>,
}

pub fn paint(
    layout: &Layout,
    origin: Point<Pixels>,
    look: &Look<'_>,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = window.scale_factor();
    let device = |v: f32| (v * scale).round();
    let gap = device(if layout.cell_width < 9. { 1. } else { 2. }).max(1.);
    let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let light = look.light.position;
    let edge = layout.rows as f32 * 5.;

    for (panel_index, panel) in layout.panels.iter().enumerate() {
        let frame = Bounds::new(
            at(panel.x, layout.label_height),
            size(px(panel.width), px(layout.height - layout.label_height)),
        );
        let line = if look.hovered_panel == Some(panel_index) && layout.label_height > 0. {
            theme::MUTED
        } else {
            theme::FRAME_LINE
        };
        window.paint_quad(quad(
            frame,
            px(5.),
            theme::PANEL,
            px(1.),
            line,
            BorderStyle::Solid,
        ));
        if layout.label_height > 0. {
            if let Some((name, files)) = look.labels.get(panel_index) {
                paint_label(window, cx, at(panel.x + 1., 0.), panel.width, name, *files);
            }
        }

        for index in panel.cells.clone() {
            let cell = layout.cells[index];
            let square = look.squares[cell.item];
            let (x, y) = layout.cell_origin(panel, index);
            let (left, top) = (device(x), device(y));
            let bounds = Bounds::new(
                at(left / scale, top / scale),
                size(
                    px((device(x + layout.cell_width) - left - gap) / scale),
                    px((device(y + layout.cell_height) - top - gap) / scale),
                ),
            );
            let hovered = look
                .hovered
                .is_some_and(|h| h >= cell.item && h <= cell.last);

            if look.front.is_some_and(|front| cell.end as f64 <= front) {
                let color = if cell.not_deleted {
                    theme::MAP_NOT_DELETED
                } else if cell.may_remain {
                    theme::MAP_MAY_REMAIN
                } else if hovered {
                    theme::DIM_HOVER
                } else {
                    theme::DIM
                };
                window.paint_quad(fill(bounds, color));
                continue;
            }

            let spread = if square.single_file { 0.16 } else { 0.6 };
            let own = ((cell.item as f64 * 0.381_966) % 1.) as f32 * spread;
            let near = look.pointer.map_or(0., |(px, py)| {
                let squared = (x - px).powi(2) + (y - py).powi(2);
                if squared < 8100. {
                    1. - squared.sqrt() / 90.
                } else {
                    0.
                }
            });
            // Squares just ahead of the deletion front glow.
            let ahead = ((cell.end as f64 - look.front.unwrap_or(0.))
                / layout.files_per_cell as f64) as f32;
            let hot = if look.running && ahead < edge {
                1. - ahead.max(0.) / edge
            } else {
                0.
            };
            let u = own + x / layout.width * 1.15 + y / layout.height * 0.34 - light * 0.7
                + 0.045 * (x * 0.021 + y * 0.045 + cell.item as f32).sin()
                + near * near * 0.2
                + hot * 0.5;
            let split = 0.012 + near * 0.035 + hot * 0.09;
            let mut r = shimmer::map_light(u - split);
            let mut g = shimmer::map_light(u);
            let mut b = shimmer::map_light(u + split);
            if look.hovered.is_some() && look.front.is_none() {
                let factor = if hovered { 1.25 } else { 0.55 };
                r *= factor;
                g *= factor;
                b *= factor;
            }
            if hot > 0. {
                let extra = hot * hot * 0.7;
                r += extra;
                g += extra * 0.8;
                b += extra;
            }
            let channel = |v: f32| v.min(255.) / 255.;
            window.paint_quad(fill(
                bounds,
                Rgba {
                    r: channel(10. + 226. * r.powf(1.12)),
                    g: channel(12. + 228. * g),
                    b: channel(16. + 230. * b.powf(0.9)),
                    a: 1.,
                },
            ));
        }
    }
}

/// Preset name, then its file count if there is room.
fn paint_label(
    window: &mut Window,
    cx: &mut App,
    origin: Point<Pixels>,
    width: f32,
    name: &SharedString,
    files: u64,
) {
    if width <= 40. {
        return;
    }
    let mut font = window.text_style().font();
    let shape = |window: &mut Window, text: SharedString, font_size: f32, font, color: Rgba| {
        let run = TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(text, px(font_size), &[run], None)
    };
    font.weight = FontWeight::SEMIBOLD;
    let title = shape(window, name.clone(), 14., font.clone(), theme::TEXT);
    font.weight = FontWeight::NORMAL;
    let total = shape(window, format::count(files).into(), 13., font, theme::MUTED);
    let title_width = f32::from(title.width());
    let clip = Bounds::new(origin, size(px(width), px(LABEL_HEIGHT)));
    window.with_content_mask(Some(gpui_kit::ContentMask { bounds: clip }), |window| {
        let line_height = px(18.);
        let _ = title.paint(origin, line_height, TextAlign::Left, None, window, cx);
        if title_width + 70. < width {
            let next = point(origin.x + px(title_width + 9.), origin.y);
            let _ = total.paint(next, line_height, TextAlign::Left, None, window, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(files: u64, outcome: Outcome) -> Square {
        Square {
            files,
            outcome,
            single_file: files == 1,
        }
    }

    /// Files each square stands for, in order.
    fn shares(layout: &Layout) -> Vec<u64> {
        let mut before = 0;
        layout
            .cells
            .iter()
            .map(|cell| {
                let share = cell.end - before;
                before = cell.end;
                share
            })
            .collect()
    }

    #[test]
    fn every_square_holds_the_same_files_except_a_panel_remainder() {
        let squares = [
            square(12_000, Outcome::Overwritten),
            square(700, Outcome::Overwritten),
            square(2_685, Outcome::Overwritten),
        ];
        let layout = layout(&squares, &[0..2, 2..3], 1100., 150., true);
        assert!(layout.files_per_cell > 1);
        let shares = shares(&layout);
        for panel in &layout.panels {
            let (last, full) = shares[panel.cells.clone()].split_last().unwrap();
            assert!(full.iter().all(|s| *s == layout.files_per_cell));
            assert!(*last >= 1 && *last <= layout.files_per_cell);
        }
        assert_eq!(shares.iter().sum::<u64>(), 15_385);
        // The panels fill the width exactly.
        let right = layout.panels.last().unwrap();
        assert!((right.x + right.width - 1100.).abs() < 0.5);
    }

    #[test]
    fn a_square_is_red_if_any_file_in_it_was_not_deleted() {
        let mut squares = vec![square(1, Outcome::Overwritten); 5_000];
        squares[2_500].outcome = Outcome::NotDeleted;
        let parts = 0..squares.len();
        let layout = layout(&squares, std::slice::from_ref(&parts), 600., 150., false);
        assert!(layout.files_per_cell > 1);
        let red: Vec<&Cell> = layout.cells.iter().filter(|c| c.not_deleted).collect();
        assert_eq!(red.len(), 1);
        assert!(red[0].item <= 2_500 && 2_500 <= red[0].last);
    }

    #[test]
    fn a_point_finds_the_item_of_its_square() {
        let squares = [
            square(3, Outcome::Overwritten),
            square(3, Outcome::Overwritten),
        ];
        let layout = layout(&squares, std::slice::from_ref(&(0..2)), 800., 90., false);
        assert_eq!(layout.files_per_cell, 1);
        let (x, y) = layout.cell_origin(&layout.panels[0], 4);
        assert_eq!(layout.item_at(x + 1., y + 1.), Some(1));
        assert_eq!(layout.item_at(x + 1., -5.), None);
    }
}
