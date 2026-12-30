//! The map: every square stands for the same number of files, one framed panel
//! per preset. Layout and colors follow the design's `cells()` and `draw()`.

use std::ops::Range;

use gpui_kit::{
    fill, point, px, quad, size, App, BorderStyle, Bounds, FontWeight, Pixels, Point, Rgba,
    SharedString, TextAlign, TextRun, Window,
};

use super::format;
use super::shimmer::{self, Light};
use super::theme;

/// What the map needs to know about one item.
#[derive(Clone, Copy, Debug)]
pub struct Square {
    pub files: u64,
    pub single_file: bool,
}

/// One item's known run outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Fate {
    pub overwritten: u64,
    pub may_be_recoverable: u64,
    pub not_deleted: u64,
    pub awaiting: u64,
    pub working: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellState {
    Untouched,
    Awaiting,
    Done,
    MayRemain,
    NotDeleted,
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    /// First item with files in this square.
    pub item: usize,
    /// Last item with files in this square.
    pub last: usize,
    /// Files of the whole selection up to and including this square.
    pub end: u64,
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
            loop {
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

/// State of one cell from known per-item outcomes.
///
/// Assigns files from the item's first file on: not deleted first, then may be
/// recoverable, then overwritten, then awaiting (gone over, no result yet),
/// then untouched. When in doubt it shows less done, never more.
pub fn state(
    cell: &Cell,
    cell_start: u64,
    squares: &[Square],
    offsets: &[u64],
    fates: &[Fate],
) -> CellState {
    let mut any_not_deleted = false;
    let mut any_untouched = false;
    let mut any_awaiting = false;
    let mut any_may_remain = false;

    let mut item = cell.item;
    while item <= cell.last && item < squares.len() {
        let item_start = offsets[item];
        let item_files = squares[item].files;
        let item_end = item_start + item_files;
        let from = cell_start.max(item_start);
        let to = cell.end.min(item_end);
        if to > from {
            let fate = fates.get(item).copied().unwrap_or_default();
            let nd = fate.not_deleted.min(item_files);
            let mr = fate.may_be_recoverable.min(item_files.saturating_sub(nd));
            let ow = fate.overwritten.min(item_files.saturating_sub(nd + mr));
            let known = nd + mr + ow;
            let aw = fate.awaiting.min(item_files.saturating_sub(known));
            let gone_over = known + aw;
            // local ranges within item: [0,nd)=not_deleted, [nd,nd+mr)=may_remain,
            // [nd+mr,known)=overwritten, [known,gone_over)=awaiting, [gone_over,item_files)=untouched
            let local_from = from - item_start;
            let local_to = to - item_start;
            if overlaps(local_from, local_to, 0, nd) {
                any_not_deleted = true;
            }
            if overlaps(local_from, local_to, nd, nd + mr) {
                any_may_remain = true;
            }
            if overlaps(local_from, local_to, known, gone_over) {
                any_awaiting = true;
            }
            if overlaps(local_from, local_to, gone_over, item_files) {
                any_untouched = true;
            }
            // overwritten only does not force any flag; it becomes Done if alone
        }
        if item_end >= cell.end {
            break;
        }
        item += 1;
    }

    if any_not_deleted {
        CellState::NotDeleted
    } else if any_untouched {
        CellState::Untouched
    } else if any_awaiting {
        CellState::Awaiting
    } else if any_may_remain {
        CellState::MayRemain
    } else {
        CellState::Done
    }
}

fn overlaps(from: u64, to: u64, start: u64, end: u64) -> bool {
    from < end && to > start
}

fn working_front_offset(offset: u64, fate: &Fate) -> u64 {
    offset + fate.overwritten + fate.may_be_recoverable + fate.not_deleted + fate.awaiting
}

/// Files before each square, for lookups.
pub fn cell_starts(layout: &Layout) -> Vec<u64> {
    let mut starts = Vec::with_capacity(layout.cells.len());
    let mut before = 0;
    for cell in &layout.cells {
        starts.push(before);
        before = cell.end;
    }
    starts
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

    /// The panel under a point, wherever in its zone: its name, its frame or
    /// the room that its squares leave.
    pub fn panel_at(&self, x: f32) -> Option<usize> {
        self.panels
            .iter()
            .position(|p| x >= p.x && x < p.x + p.width)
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
    /// Per-item run outcomes, in the same order as `squares`.
    pub run: Option<&'a [Fate]>,
    pub running: bool,
    pub squares: &'a [Square],
    pub offsets: &'a [u64],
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
    let starts = cell_starts(layout);
    let cell_states: Option<Vec<CellState>> = look.run.map(|fates| {
        layout
            .cells
            .iter()
            .zip(&starts)
            .map(|(cell, &start)| state(cell, start, look.squares, look.offsets, fates))
            .collect()
    });
    // Last gone-over square per working item, for glow.
    let working_front: Option<Vec<Option<u64>>> = look.run.map(|fates| {
        let mut fronts = vec![None; look.squares.len()];
        for (index, fate) in fates.iter().enumerate() {
            if !fate.working {
                continue;
            }
            let offset = look.offsets.get(index).copied().unwrap_or(0);
            fronts[index] = Some(working_front_offset(offset, fate));
        }
        fronts
    });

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

            if let Some(states) = &cell_states {
                match states[index] {
                    CellState::NotDeleted => {
                        window.paint_quad(fill(bounds, theme::MAP_NOT_DELETED));
                        continue;
                    }
                    CellState::MayRemain => {
                        window.paint_quad(fill(bounds, theme::MAP_MAY_REMAIN));
                        continue;
                    }
                    CellState::Awaiting => {
                        window.paint_quad(fill(bounds, theme::MAP_AWAITING));
                        continue;
                    }
                    CellState::Done => {
                        let color = if hovered {
                            theme::DIM_HOVER
                        } else {
                            theme::DIM
                        };
                        window.paint_quad(fill(bounds, color));
                        continue;
                    }
                    CellState::Untouched => {}
                }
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
            let hot = working_front
                .as_ref()
                .and_then(|fronts| {
                    if !look.running {
                        return None;
                    }
                    // use the working front for any working item overlapped by this cell
                    let mut best = None;
                    for item_index in cell.item..=cell.last {
                        if let Some(front) = fronts.get(item_index).copied().flatten() {
                            let ahead = ((cell.end as f64 - front as f64)
                                / layout.files_per_cell as f64)
                                as f32;
                            if ahead < edge {
                                let v = 1. - ahead.max(0.) / edge;
                                best = Some(best.map_or(v, |b: f32| b.max(v)));
                            }
                        }
                    }
                    best
                })
                .unwrap_or(0.);
            let u = own + x / layout.width * 1.15 + y / layout.height * 0.34 - light * 0.7
                + 0.045 * (x * 0.021 + y * 0.045 + cell.item as f32).sin()
                + near * near * 0.2
                + hot * 0.5;
            let split = shimmer::SPLIT + near * 0.035 + hot * 0.09;
            let gain = match (look.hovered, look.run.is_some()) {
                (Some(_), false) if hovered => 1.25,
                (Some(_), false) => 0.55,
                _ => 1.,
            };
            let color = shimmer::split_color(u, split, gain, hot * hot * 0.7);
            window.paint_quad(fill(bounds, color));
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

    fn square(files: u64) -> Square {
        Square {
            files,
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

    fn fate(overwritten: u64, may_be_recoverable: u64, not_deleted: u64, working: bool) -> Fate {
        Fate {
            overwritten,
            may_be_recoverable,
            not_deleted,
            awaiting: 0,
            working,
        }
    }

    fn fate_awaiting(
        overwritten: u64,
        may_be_recoverable: u64,
        not_deleted: u64,
        awaiting: u64,
        working: bool,
    ) -> Fate {
        Fate {
            overwritten,
            may_be_recoverable,
            not_deleted,
            awaiting,
            working,
        }
    }

    #[test]
    fn every_square_holds_the_same_files_except_a_panel_remainder() {
        let squares = [square(12_000), square(700), square(2_685)];
        let layout = layout(&squares, &[0..2, 2..3], 1100., 150., true);
        assert!(layout.files_per_cell > 1);
        let shares = shares(&layout);
        for panel in &layout.panels {
            let (last, full) = shares[panel.cells.clone()].split_last().unwrap();
            assert!(full.iter().all(|s| *s == layout.files_per_cell));
            assert!(*last >= 1 && *last <= layout.files_per_cell);
        }
        assert_eq!(shares.iter().sum::<u64>(), 15_385);
        let right = layout.panels.last().unwrap();
        assert!((right.x + right.width - 1100.).abs() < 0.5);
    }

    #[test]
    fn a_square_is_red_if_any_file_in_it_was_not_deleted() {
        let squares = vec![square(1); 5_000];
        let parts = 0..squares.len();
        let layout = layout(&squares, std::slice::from_ref(&parts), 600., 150., false);
        assert!(layout.files_per_cell > 1);
        let mut fates = vec![fate(1, 0, 0, false); 5_000];
        fates[2_500] = fate(0, 0, 1, false);
        let offsets: Vec<u64> = (0..5000u64).collect();
        let starts = cell_starts(&layout);
        let red: Vec<_> = layout
            .cells
            .iter()
            .zip(&starts)
            .filter(|(cell, start)| {
                state(cell, **start, &squares, &offsets, &fates) == CellState::NotDeleted
            })
            .collect();
        assert_eq!(red.len(), 1);
        let (cell, _) = red[0];
        assert!(cell.item <= 2_500 && 2_500 <= cell.last);
    }

    #[test]
    fn a_point_finds_the_item_of_its_square() {
        let squares = [square(3), square(3)];
        let layout = layout(&squares, std::slice::from_ref(&(0..2)), 800., 90., false);
        assert_eq!(layout.files_per_cell, 1);
        let (x, y) = layout.cell_origin(&layout.panels[0], 4);
        assert_eq!(layout.item_at(x + 1., y + 1.), Some(1));
        assert_eq!(layout.item_at(x + 1., -5.), None);
    }

    #[test]
    fn items_finish_in_different_order_than_shown() {
        let squares = [square(2), square(2), square(2)];
        let offsets = [0, 2, 4];
        let layout = layout(&squares, std::slice::from_ref(&(0..3)), 300., 20., false);
        // item 1 finished (all not deleted), item 0 untouched, item 2 overwritten
        let fates = [
            fate(0, 0, 0, false),
            fate(0, 0, 2, false),
            fate(2, 0, 0, false),
        ];
        let starts = cell_starts(&layout);
        let states: Vec<CellState> = layout
            .cells
            .iter()
            .zip(&starts)
            .map(|(c, s)| state(c, *s, &squares, &offsets, &fates))
            .collect();
        assert!(states.contains(&CellState::Untouched));
        assert!(states.contains(&CellState::NotDeleted));
        assert!(states.contains(&CellState::Done));
    }

    #[test]
    fn half_processed_folder_100_files_7_per_square() {
        let squares = [square(100)];
        let offsets = [0];
        let layout = layout(&squares, std::slice::from_ref(&(0..1)), 146., 26., false);
        assert_eq!(layout.files_per_cell, 7);
        // 50 overwritten out of 100, rest untouched
        let fates = [fate(50, 0, 0, true)];
        let starts = cell_starts(&layout);
        let states: Vec<CellState> = layout
            .cells
            .iter()
            .zip(&starts)
            .map(|(c, s)| state(c, *s, &squares, &offsets, &fates))
            .collect();
        // 15 cells of 7 (last 2): first 7 full cells cover 0..48 (done), 8th covers 49..55 (mixed), rest untouched.
        assert!(states.contains(&CellState::Done));
        assert!(states.contains(&CellState::Untouched));
        assert!(!states.contains(&CellState::NotDeleted));
    }

    #[test]
    fn one_failed_file_among_10000_gives_one_red_square() {
        let squares = [square(10_000)];
        let offsets = [0];
        let layout = layout(&squares, std::slice::from_ref(&(0..1)), 600., 150., false);
        assert!(layout.files_per_cell > 1);
        // 1 not_deleted, 9999 overwritten
        let fates = [fate(9_999, 0, 1, false)];
        let starts = cell_starts(&layout);
        let red: Vec<_> = layout
            .cells
            .iter()
            .zip(&starts)
            .filter(|(c, s)| state(c, **s, &squares, &offsets, &fates) == CellState::NotDeleted)
            .collect();
        assert_eq!(red.len(), 1);
    }

    #[test]
    fn square_over_three_items_with_one_untouched() {
        // three items in one cell: 1+1+1
        let squares = [square(1), square(1), square(1)];
        let offsets = [0, 1, 2];
        let layout = layout(&squares, std::slice::from_ref(&(0..3)), 10., 10., false);
        assert_eq!(layout.cells.len(), 1);
        let fates = [
            fate(1, 0, 0, false),
            fate(0, 0, 0, false),
            fate(1, 0, 0, false),
        ];
        let st = state(&layout.cells[0], 0, &squares, &offsets, &fates);
        assert_eq!(st, CellState::Untouched);
    }

    #[test]
    fn stopped_item_shows_not_started_as_untouched() {
        let squares = [square(10)];
        let offsets = [0];
        let layout = layout(&squares, std::slice::from_ref(&(0..1)), 200., 60., false);
        let fates = [fate(3, 0, 0, false)]; // stopped after 3, 7 untouched
        let starts = cell_starts(&layout);
        let states: Vec<CellState> = layout
            .cells
            .iter()
            .zip(&starts)
            .map(|(c, s)| state(c, *s, &squares, &offsets, &fates))
            .collect();
        assert!(states.contains(&CellState::Untouched));
        assert!(states.contains(&CellState::Done));
        assert!(!states.contains(&CellState::NotDeleted));
    }

    #[test]
    fn several_panels_layout_stable() {
        let squares = [square(10), square(20)];
        let layout = layout(&squares, &[0..1, 1..2], 400., 100., true);
        assert_eq!(layout.panels.len(), 2);
        assert!(layout.panels[1].x > layout.panels[0].x);
    }

    #[test]
    fn no_run_gives_no_states() {
        // layout still works; paint path uses run=None
        let squares = [square(10), square(20)];
        let layout = layout(&squares, &[0..1, 1..2], 400., 100., true);
        assert!(!layout.cells.is_empty());
        assert_eq!(layout.panels.len(), 2);
    }

    #[test]
    fn awaiting_state_sits_between_done_and_untouched() {
        let squares = [square(10)];
        let offsets = [0];
        let layout = layout(&squares, std::slice::from_ref(&(0..1)), 200., 60., false);
        // 3 overwritten, 2 awaiting, 5 untouched
        let fates = [fate_awaiting(3, 0, 0, 2, true)];
        let starts = cell_starts(&layout);
        let states: Vec<CellState> = layout
            .cells
            .iter()
            .zip(&starts)
            .map(|(c, s)| state(c, *s, &squares, &offsets, &fates))
            .collect();
        assert!(states.contains(&CellState::Done));
        assert!(states.contains(&CellState::Awaiting));
        assert!(states.contains(&CellState::Untouched));
        let last_done = states.iter().rposition(|s| *s == CellState::Done).unwrap();
        let first_await = states
            .iter()
            .position(|s| *s == CellState::Awaiting)
            .unwrap();
        let first_untouched = states
            .iter()
            .position(|s| *s == CellState::Untouched)
            .unwrap();
        assert!(last_done < first_await);
        assert!(first_await < first_untouched);
    }

    #[test]
    fn working_front_includes_awaiting() {
        let fate = fate_awaiting(3, 0, 0, 2, true);
        assert_eq!(working_front_offset(10, &fate), 15);
    }

    #[test]
    fn a_zone_reaches_beyond_its_squares_but_not_into_the_gap() {
        let squares = [Square {
            files: 3,
            single_file: false,
        }; 2];
        let layout = layout(&squares, &[0..1, 1..2], 600., 150., true);
        let first = &layout.panels[0];
        let last = first.x + first.width - 1.;
        assert_eq!(layout.item_at(last, 1.), None);
        assert_eq!(layout.panel_at(last), Some(0));
        assert_eq!(layout.panel_at(last + GAP / 2.), None);
        assert_eq!(layout.panel_at(layout.panels[1].x), Some(1));
    }
}
