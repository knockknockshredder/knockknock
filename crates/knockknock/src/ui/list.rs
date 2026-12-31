//! The virtualized list of what the selected presets hold.

use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::Icon;
use gpui_kit::{
    div, prelude::*, px, relative, svg, uniform_list, Context, FontWeight, IntoElement, Rgba, Role,
    SharedString,
};

use super::app::Shredder;
use super::button::ghost;
use super::content::Listings;
use super::deleting::{done_label, step_label};
use super::find::FoundByItem;
use super::format;
use super::model::{Browser, Kind, Note, Selection};
use super::progress::ItemState;
use super::theme;
use crate::core::computer::Running;
use crate::core::vault::Item;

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
    /// One entry inside an expanded folder.
    Child(usize, usize),
    /// Something inside a folder that Find has found.
    Found(usize, usize),
    /// Why an expanded folder does not show all it holds.
    Unread(usize),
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
pub fn rows(
    selection: &Selection,
    filter: &Filter,
    listings: &Listings,
    found: &FoundByItem,
) -> Vec<Row> {
    let headed = filter.tab == Tab::All && filter.query.is_empty() && selection.parts.len() > 1;
    let mut rows = Vec::with_capacity(selection.entries.len() + selection.parts.len());
    for part in &selection.parts {
        if headed {
            rows.push(Row::Section(part.preset));
            if filter.folded.contains(&part.preset) {
                continue;
            }
        }
        for i in part.items.clone() {
            let entry = selection.entry(i);
            if filter.tab == Tab::CheckFirst && !entry.to_check() {
                continue;
            }
            if !filter.query.is_empty() {
                let inside = found.get(&i).map_or(0, |found| found.len());
                if inside > 0 {
                    rows.push(Row::Item(i));
                    rows.extend((0..inside).map(|k| Row::Found(i, k)));
                    continue;
                }
                if !entry.matches(&filter.query) {
                    continue;
                }
            }
            rows.push(Row::Item(i));
            if !filter.expanded.contains(&i) {
                continue;
            }
            // Nothing while it is still being read.
            if let Some(content) = listings.get(&i) {
                content.rows(i, &mut rows);
            }
        }
    }
    rows
}

/// Where a run stands for one item.
#[derive(Clone)]
enum Status {
    Idle,
    Waiting,
    /// Text shown while this item is being worked on.
    Working(SharedString),
    Done {
        text: SharedString,
        outcome: DoneOutcome,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DoneOutcome {
    Overwritten,
    NotDeleted,
    MayBeRecoverable,
    NotStarted,
    Unknown,
}

pub fn icon_path(kind: Kind) -> &'static str {
    match kind {
        Kind::Profile(Browser::Chrome) => "browsers/chrome.svg",
        Kind::Profile(Browser::Firefox) => "browsers/firefox.svg",
        Kind::Profile(Browser::Edge) => "browsers/edge.svg",
        Kind::Profile(Browser::Brave) => "browsers/brave.svg",
        Kind::Profile(Browser::Other) => "icons/folder.svg",
        Kind::Bin => "icons/trash.svg",
        Kind::Clipboard => "icons/clipboard.svg",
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

pub fn row_shell(indent: f32) -> gpui_kit::Div {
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
pub fn column(width: f32, text: impl Into<SharedString>) -> gpui_kit::Div {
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
        let Some(deletion) = self.shown_deletion() else {
            return Status::Idle;
        };
        if !deletion.running() {
            return Status::Idle;
        }
        let Some(view) = deletion.progress.item(i) else {
            return Status::Idle;
        };
        match view.state {
            ItemState::Waiting => Status::Waiting,
            ItemState::Working => {
                let label = deletion
                    .progress
                    .current_step_for(i)
                    .map(step_label)
                    .unwrap_or("Deleting");
                Status::Working(label.into())
            }
            ItemState::Done(done) => Status::Done {
                text: done_label(done, view.counts).into(),
                outcome: match done {
                    // Gone, like an overwritten item.
                    super::progress::DoneState::Overwritten
                    | super::progress::DoneState::Cleared => DoneOutcome::Overwritten,
                    super::progress::DoneState::MayBeRecoverable => DoneOutcome::MayBeRecoverable,
                    super::progress::DoneState::NotDeleted => DoneOutcome::NotDeleted,
                    super::progress::DoneState::NotStarted => DoneOutcome::NotStarted,
                    super::progress::DoneState::Unknown => DoneOutcome::Unknown,
                },
            },
        }
    }

    /// The chevron column: a button for items with files inside, else a gap.
    fn chevron(
        &self,
        id: usize,
        open: bool,
        label: String,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let icon = if open {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-right.svg"
        };
        let tooltip = label.clone();
        div().flex_none().w(px(18.)).child(
            ghost(("chevron", id), cx)
                .size(px(44.))
                .mx(px(-13.))
                .accessibility_label(label)
                .tooltip(tooltip)
                .child(Icon::empty().path(icon).size(px(14.)))
                .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx))),
        )
    }

    /// Whether the browser of a profile item runs, as far as the last look
    /// tells.
    fn running_state(&self, preset: usize, item: usize) -> Running {
        let Item::BrowserProfile {
            browser_id,
            profile_path,
        } = &self.presets[preset].items[item]
        else {
            return Running::Closed;
        };
        self.browsers
            .iter()
            .flatten()
            .filter(|browser| browser.id == *browser_id)
            .flat_map(|browser| &browser.profiles)
            .find(|profile| profile.path.to_str() == Some(profile_path))
            .map_or(Running::Closed, |profile| profile.running)
    }

    pub(super) fn render_row(&self, n: usize, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        match self.rows[n] {
            Row::Section(preset) => self.render_section(preset, cx).into_any_element(),
            Row::Item(i) => self.render_item(i, cx).into_any_element(),
            Row::Child(i, k) => self.render_child(i, k).into_any_element(),
            Row::Found(i, k) => self.render_found(i, k).into_any_element(),
            Row::Unread(i) => self.render_unread(i).into_any_element(),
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
        let hovered = self.hovered_part().is_some_and(|p| p.preset == preset);
        row_shell(0.)
            .bg(if hovered {
                theme::SECTION_HOVER
            } else {
                theme::SECTION
            })
            .child(
                self.chevron(usize::MAX - preset, open, label, cx, move |this, cx| {
                    if !this.filter.folded.remove(&preset) {
                        this.filter.folded.insert(preset);
                    }
                    this.follow_deletion = false;
                    this.rebuild_rows(cx);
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
        let item = self.selection.entry(i);
        let status = self.status(i);
        let gone = matches!(
            &status,
            Status::Done {
                outcome: DoneOutcome::Overwritten,
                ..
            }
        );
        let failed = matches!(
            &status,
            Status::Done {
                outcome: DoneOutcome::NotDeleted,
                ..
            }
        );
        let open = self.filter.expanded.contains(&i);

        let mut note: SharedString = item
            .note
            .as_ref()
            .map(|note| note.text().into())
            .unwrap_or_default();
        let mut note_color = if matches!(item.note, Some(Note::Inside(_))) {
            theme::MUTED
        } else {
            theme::SOFT
        };
        // What the last look at the browsers found about this profile.
        if matches!(status, Status::Idle) && item.note.is_none() {
            match self.running_state(item.preset, item.item) {
                Running::Closed => {}
                Running::Open => (note, note_color) = ("Will close".into(), theme::SOFT),
                Running::Unknown => (note, note_color) = ("May be open".into(), theme::SOFT),
            }
        }
        match &status {
            Status::Done { text, outcome } => {
                note = text.clone();
                note_color = match outcome {
                    DoneOutcome::Overwritten => theme::MUTED,
                    DoneOutcome::NotDeleted => theme::ERROR,
                    DoneOutcome::MayBeRecoverable => theme::MAY_REMAIN_TEXT,
                    DoneOutcome::NotStarted | DoneOutcome::Unknown => theme::SOFT,
                };
            }
            Status::Working(text) => {
                note = text.clone();
                note_color = theme::TEXT;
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

        let calm = self.deletion.is_none();
        // Between the squares of a preset's zone all of its rows are meant.
        let hovered = match self.hovered {
            Some(at) => at == i,
            None => self
                .hovered_part()
                .is_some_and(|part| part.items.contains(&i)),
        };
        let bytes = item.size_text();
        let count = item.count_text();
        // What Find found is listed below instead of the whole content.
        let expands = item.expands() && !self.found.by_item.contains_key(&i);

        row_shell(0.)
            .id(("row", i))
            .when(hovered, |this| this.bg(theme::ROW_HOVER))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.hovered != Some(i) && !this.running() {
                    this.hovered = Some(i);
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                // The next row may have taken over already.
                if !inside && this.hovered == Some(i) {
                    this.hovered = None;
                    cx.notify();
                }
            }))
            .test_support()
            .child(if expands {
                let label = format!(
                    "{} what is in {}",
                    if open { "Hide" } else { "Show" },
                    item.name
                );
                self.chevron(i, open, label, cx, move |this, cx| {
                    this.toggle_content(i, cx)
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
                    .whitespace_nowrap()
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
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_item(i, cx)))
                        .child(Icon::empty().path("icons/x.svg").size(px(15.))),
                )
            }))
    }

    #[cfg(test)]
    pub(super) fn row_status_text(&self, i: usize) -> String {
        match self.status(i) {
            Status::Idle | Status::Waiting => String::new(),
            Status::Working(text) => text.to_string(),
            Status::Done { text, .. } => text.to_string(),
        }
    }

    #[cfg(test)]
    pub(super) fn row_status_failed(&self, i: usize) -> bool {
        matches!(
            self.status(i),
            Status::Done {
                outcome: DoneOutcome::NotDeleted,
                ..
            }
        )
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
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.follow_deletion = false;
                // A row that scrolls out of view cannot say that the pointer
                // left it.
                if this.hovered.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                uniform_list(
                    "files",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        this.read_names(range.clone(), cx);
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
                        .child(if self.found.searching() {
                            "Searching"
                        } else {
                            "Nothing here"
                        }),
                )
            })
    }
}
