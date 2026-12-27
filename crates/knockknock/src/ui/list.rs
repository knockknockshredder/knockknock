//! What the selected presets hold, and the virtualized list that shows it.

use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::Icon;
use gpui_kit::{
    div, prelude::*, px, relative, svg, uniform_list, Context, FontWeight, IntoElement, Rgba, Role,
    SharedString,
};

use super::app::{Mode, Shredder};
use super::button::ghost;
use super::format;
use super::map::Square;
use super::theme;
use crate::fake::{Browser, Item, Kind, Note, Outcome, Preset};

#[derive(Clone, Copy)]
pub struct ItemRef {
    pub preset: usize,
    pub index: usize,
}

/// The items one selected preset contributes.
pub struct Part {
    pub preset: usize,
    pub items: Range<usize>,
    pub files: u64,
    pub bytes: u64,
}

/// The selected presets as one list, with everything counted once.
#[derive(Default)]
pub struct Selection {
    pub items: Vec<ItemRef>,
    pub squares: Vec<Square>,
    /// Files before each item.
    before: Vec<u64>,
    pub parts: Vec<Part>,
    pub files: u64,
    pub bytes: u64,
    pub noted: u64,
}

impl Selection {
    pub fn new(presets: &[Preset], selected: &[usize]) -> Self {
        let mut all = Self::default();
        let mut seen = HashSet::new();
        for &preset in selected {
            let start = all.items.len();
            let (mut files, mut bytes) = (0, 0);
            for (index, item) in presets[preset].items.iter().enumerate() {
                if !seen.insert(item.key()) {
                    continue;
                }
                all.items.push(ItemRef { preset, index });
                all.before.push(all.files + files);
                all.squares.push(Square {
                    files: item.files,
                    outcome: item.outcome,
                    single_file: item.kind == Kind::File,
                });
                files += item.files;
                bytes += item.bytes.unwrap_or(0);
                all.noted += u64::from(item.note.is_some());
            }
            all.files += files;
            all.bytes += bytes;
            all.parts.push(Part {
                preset,
                items: start..all.items.len(),
                files,
                bytes,
            });
        }
        all
    }

    pub fn item<'a>(&self, presets: &'a [Preset], i: usize) -> &'a Item {
        let at = self.items[i];
        &presets[at.preset].items[at.index]
    }

    pub fn files_before(&self, i: usize) -> u64 {
        self.before[i]
    }

    /// The item that file number `n` of the whole selection belongs to.
    pub fn item_of_file(&self, n: u64) -> usize {
        self.before.partition_point(|&b| b <= n).saturating_sub(1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    All,
    CheckFirst,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    /// The heading of one preset's items, when several are selected.
    Section(usize),
    Item(usize),
    /// One made-up file inside an expanded item.
    Child(usize, u64),
}

#[derive(Default)]
pub struct Filter {
    pub tab: Tab,
    /// Lower case.
    pub query: String,
    pub expanded: HashSet<usize>,
    pub folded: HashSet<usize>,
}

/// The rows the list shows, in order.
pub fn rows(selection: &Selection, presets: &[Preset], filter: &Filter) -> Vec<Row> {
    let headed = filter.tab == Tab::All && filter.query.is_empty() && selection.parts.len() > 1;
    let mut rows = Vec::with_capacity(selection.items.len() + selection.parts.len());
    for part in &selection.parts {
        if headed {
            rows.push(Row::Section(part.preset));
            if filter.folded.contains(&part.preset) {
                continue;
            }
        }
        for i in part.items.clone() {
            let item = selection.item(presets, i);
            if filter.tab == Tab::CheckFirst && item.note.is_none() {
                continue;
            }
            if !filter.query.is_empty() && !item.matches(&filter.query) {
                continue;
            }
            rows.push(Row::Item(i));
            if item.has_children() && filter.expanded.contains(&i) {
                rows.extend((0..item.files).map(|k| Row::Child(i, k)));
            }
        }
    }
    rows
}

/// Where a run stands for one item.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Idle,
    Waiting,
    Now,
    Done(Outcome),
}

fn icon_path(kind: Kind) -> &'static str {
    match kind {
        Kind::Profile(Browser::Chrome) => "browsers/chrome.svg",
        Kind::Profile(Browser::Firefox) => "browsers/firefox.svg",
        Kind::Profile(Browser::Edge) => "browsers/edge.svg",
        Kind::Profile(Browser::Brave) => "browsers/brave.svg",
        Kind::Bin => "icons/trash.svg",
        Kind::Folder => "icons/folder.svg",
        Kind::File => "icons/file.svg",
    }
}

/// Browser marks are tinted like this in the design.
const BROWSER_TINT: Rgba = Rgba {
    r: 220. / 255.,
    g: 229. / 255.,
    b: 240. / 255.,
    a: 1.,
};

fn note_text(note: Note) -> &'static str {
    match note {
        Note::WillClose => "Will close",
        Note::ReadOnly => "Read-only",
        Note::MayStayRecoverable => "May stay recoverable",
    }
}

fn row_shell(indent: f32) -> gpui_kit::Div {
    div()
        .w_full()
        .h(theme::ROW_HEIGHT)
        .flex()
        .items_center()
        .gap(px(12.))
        .pl(px(22. + indent))
        .pr(px(28.))
        .border_b_1()
        .border_color(theme::ROW_LINE)
}

/// Right-aligned gray column.
fn column(width: f32, text: impl Into<SharedString>) -> gpui_kit::Div {
    div()
        .flex_none()
        .w(px(width))
        .flex()
        .justify_end()
        .text_size(px(14.))
        .text_color(theme::MUTED)
        .child(text.into())
}

impl Shredder {
    fn status(&self, i: usize) -> Status {
        let Some(front) = self.front() else {
            return Status::Idle;
        };
        let before = self.selection.files_before(i) as f64;
        let item = self.selection.item(&self.presets, i);
        if front < before + item.files as f64 - 0.001 {
            if front > before && matches!(self.mode, Mode::Running(_)) {
                Status::Now
            } else {
                Status::Waiting
            }
        } else {
            Status::Done(item.outcome)
        }
    }

    /// The chevron column: a button for items with files inside, else a gap.
    fn chevron(
        &self,
        id: usize,
        open: bool,
        label: String,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Self) + 'static,
    ) -> impl IntoElement {
        let icon = if open {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-right.svg"
        };
        div().flex_none().w(px(18.)).child(
            ghost(("chevron", id), cx)
                .size(px(44.))
                .mx(px(-13.))
                .accessibility_label(label)
                .child(Icon::empty().path(icon).size(px(14.)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    toggle(this);
                    this.rebuild_rows(cx);
                })),
        )
    }

    pub(super) fn render_row(&self, n: usize, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        match self.rows[n] {
            Row::Section(preset) => self.render_section(preset, cx).into_any_element(),
            Row::Item(i) => self.render_item(i, cx).into_any_element(),
            Row::Child(i, k) => self.render_child(i, k).into_any_element(),
        }
    }

    fn render_section(&self, preset: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let open = !self.filter.folded.contains(&preset);
        let name = self.preset_name(preset);
        let (files, bytes) = self
            .selection
            .parts
            .iter()
            .find(|part| part.preset == preset)
            .map_or((0, 0), |part| (part.files, part.bytes));
        let label = format!("{} {name}", if open { "Collapse" } else { "Expand" });
        row_shell(0.)
            .bg(theme::SECTION)
            .child(
                self.chevron(usize::MAX - preset, open, label, cx, move |this| {
                    if !this.filter.folded.remove(&preset) {
                        this.filter.folded.insert(preset);
                    }
                }),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(column(88., format::files(files)))
            .child(column(70., format::size(bytes)))
            // Keeps the columns in line with the item rows.
            .child(div().flex_none().w(px(21.)))
    }

    fn render_item(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let item = self.selection.item(&self.presets, i);
        let status = self.status(i);
        let gone = status == Status::Done(Outcome::Overwritten);
        let failed = status == Status::Done(Outcome::NotDeleted);
        let open = self.filter.expanded.contains(&i);

        let (mut note, mut note_color) = match item.note {
            Some(n) => (note_text(n), theme::SOFT),
            None => ("", theme::SOFT),
        };
        if item.note == Some(Note::MayStayRecoverable) {
            note_color = theme::MAY_REMAIN_TEXT;
        }
        match status {
            Status::Done(Outcome::Overwritten) => {
                (note, note_color) = ("Overwritten", theme::MUTED)
            }
            Status::Done(Outcome::NotDeleted) => {
                (note, note_color) = ("In use by another program", theme::ERROR);
            }
            Status::Done(Outcome::MayBeRecoverable) => {
                (note, note_color) = ("May be recoverable", theme::MAY_REMAIN_TEXT);
            }
            Status::Now => (note, note_color) = ("Overwriting", theme::TEXT),
            Status::Waiting if matches!(self.mode, Mode::Done(_)) => {
                (note, note_color) = ("Not started", theme::SOFT);
            }
            Status::Idle | Status::Waiting => {}
        }

        let icon_color = match (item.kind, failed, gone) {
            (Kind::Profile(_), ..) => BROWSER_TINT,
            (_, true, _) => theme::ERROR,
            (_, _, true) => theme::FRAME_LINE,
            _ => theme::SOFT,
        };
        let mut icon = svg()
            .flex_none()
            .size(px(19.))
            .path(icon_path(item.kind))
            .text_color(icon_color);
        if gone {
            icon = icon.opacity(0.35);
        }

        let calm = matches!(self.mode, Mode::Ready);
        let bytes = item.bytes.map(format::size).unwrap_or_default();
        let count = if item.has_children() {
            format::files(item.files)
        } else {
            String::new()
        };

        row_shell(0.)
            .id(("row", i))
            .when(self.hovered == Some(i), |this| this.bg(theme::ROW_HOVER))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if *inside && this.hovered != Some(i) && !matches!(this.mode, Mode::Running(_)) {
                    this.hovered = Some(i);
                    cx.notify();
                }
            }))
            .child(if item.has_children() {
                let label = format!(
                    "{} files in {}",
                    if open { "Hide" } else { "Show" },
                    item.name
                );
                self.chevron(i, open, label, cx, move |this| {
                    if !this.filter.expanded.remove(&i) {
                        this.filter.expanded.insert(i);
                    }
                })
                .into_any_element()
            } else {
                div().flex_none().w(px(18.)).into_any_element()
            })
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    // GPUI lays text out by its box, so centers sit closest to
                    // the design's shared baseline.
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.))
                            .line_height(relative(1.3))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if gone { theme::GONE_TEXT } else { theme::TEXT })
                            .child(SharedString::from(&item.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme::MUTED)
                            .child(SharedString::from(&item.place)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(note_color)
                    .child(note),
            )
            .child(column(88., count))
            .child(column(70., bytes))
            .child(div().flex_none().w(px(21.)).when(calm, |slot| {
                slot.child(
                    ghost(("remove", i), cx)
                        .w(px(40.))
                        .h(px(44.))
                        .ml(px(-6.))
                        .accessibility_label(format!("Remove {} from preset", item.name))
                        .tooltip("Remove from preset")
                        .child(Icon::empty().path("icons/x.svg").size(px(15.)))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_item(i, cx))),
                )
            }))
    }

    fn render_child(&self, i: usize, k: u64) -> impl IntoElement {
        let item = self.selection.item(&self.presets, i);
        let bytes = item
            .bytes
            .map(|b| format::size(b / item.files.max(1)))
            .unwrap_or_default();
        row_shell(26.)
            .child(div().flex_none().w(px(18.)))
            .child(
                svg()
                    .flex_none()
                    .size(px(19.))
                    .path("icons/file.svg")
                    .text_color(theme::SOFT),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(item.child_name(k)),
            )
            .child(column(88., ""))
            .child(column(70., bytes))
            .child(div().flex_none().w(px(21.)))
    }

    /// The scrolling list, or a word when a filter leaves nothing.
    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("list")
            .relative()
            .flex_1()
            .min_h_0()
            .role(Role::List)
            .aria_label("Files")
            .child(
                uniform_list(
                    "files",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|n| this.render_row(n, cx)).collect()
                    }),
                )
                .track_scroll(&self.list_scroll)
                .size_full(),
            )
            .child(Scrollbar::vertical(&self.list_scroll))
            .when(self.rows.is_empty(), |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(28.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .text_color(theme::MUTED)
                        .child("Nothing here"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;

    #[test]
    fn the_design_presets_count_shared_items_once() {
        let presets = fake::presets();
        let one = Selection::new(&presets, &[0]);
        assert_eq!((one.items.len(), one.files, one.noted), (214, 12_700, 9));
        let two = Selection::new(&presets, &[0, 2]);
        assert_eq!((two.items.len(), two.files), (217, 15_385));
    }

    #[test]
    fn search_and_expansion_change_the_rows() {
        let presets = fake::presets();
        let selection = Selection::new(&presets, &[0]);
        let mut filter = Filter {
            query: "court".into(),
            ..Filter::default()
        };
        let found = rows(&selection, &presets, &filter);
        assert_eq!(found.len(), 1);
        let Row::Item(i) = found[0] else {
            panic!("expected an item");
        };
        filter.expanded.insert(i);
        assert_eq!(rows(&selection, &presets, &filter).len(), 1 + 1_404);
    }

    #[test]
    fn file_numbers_map_back_to_their_item() {
        let presets = fake::presets();
        let selection = Selection::new(&presets, &[0]);
        assert_eq!(selection.item_of_file(0), 0);
        assert_eq!(selection.item_of_file(1839), 0);
        assert_eq!(selection.item_of_file(1840), 1);
        assert_eq!(selection.item_of_file(12_699), 213);
    }
}
