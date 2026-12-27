//! The virtualized list of what the selected presets hold.

use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::Icon;
use gpui_kit::{
    div, prelude::*, px, relative, svg, uniform_list, Context, FontWeight, IntoElement, Rgba, Role,
    SharedString,
};

use super::app::{Listings, Mode, Shredder};
use super::button::ghost;
use super::format;
use super::model::{reason_text, Browser, Kind, Note, Outcome, Selection};
use super::theme;
use crate::core::scan::EntryKind;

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
pub fn rows(selection: &Selection, filter: &Filter, listings: &Listings) -> Vec<Row> {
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
            if !filter.query.is_empty() && !entry.matches(&filter.query) {
                continue;
            }
            rows.push(Row::Item(i));
            if !filter.expanded.contains(&i) {
                continue;
            }
            match listings.get(&i) {
                Some(Ok(listing)) => {
                    rows.extend((0..listing.children.len()).map(|k| Row::Child(i, k)));
                    if listing.unreadable > 0 {
                        rows.push(Row::Unread(i));
                    }
                }
                Some(Err(_)) => rows.push(Row::Unread(i)),
                // Still being read.
                None => {}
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
        Kind::Profile(Browser::Other) => "icons/folder.svg",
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
        let item = self.selection.entry(i);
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
        toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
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
                .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx))),
        )
    }

    pub(super) fn render_row(&self, n: usize, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        match self.rows[n] {
            Row::Section(preset) => self.render_section(preset, cx).into_any_element(),
            Row::Item(i) => self.render_item(i, cx).into_any_element(),
            Row::Child(i, k) => self.render_child(i, k).into_any_element(),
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
        row_shell(0.)
            .bg(theme::SECTION)
            .child(
                self.chevron(usize::MAX - preset, open, label, cx, move |this, cx| {
                    if !this.filter.folded.remove(&preset) {
                        this.filter.folded.insert(preset);
                    }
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
        let gone = status == Status::Done(Outcome::Overwritten);
        let failed = status == Status::Done(Outcome::NotDeleted);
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
        let mut say = |text: &'static str, color| (note, note_color) = (text.into(), color);
        match status {
            Status::Done(Outcome::Overwritten) => say("Overwritten", theme::MUTED),
            Status::Done(Outcome::NotDeleted) => say("In use by another program", theme::ERROR),
            Status::Done(Outcome::MayBeRecoverable) => {
                say("May be recoverable", theme::MAY_REMAIN_TEXT)
            }
            Status::Now => say("Overwriting", theme::TEXT),
            Status::Waiting if matches!(self.mode, Mode::Done(_)) => {
                say("Not started", theme::SOFT)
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
        let bytes = item.size_text();
        let count = item.count_text();
        // Only a counted folder has what showing its content needs.
        let expands = item.folders.is_some() && !matches!(item.note, Some(Note::Inside(_)));

        row_shell(0.)
            .id(("row", i))
            .when(self.hovered == Some(i), |this| this.bg(theme::ROW_HOVER))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if *inside && this.hovered != Some(i) && !matches!(this.mode, Mode::Running(_)) {
                    this.hovered = Some(i);
                    cx.notify();
                }
            }))
            .child(if expands {
                let label = format!(
                    "{} files in {}",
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

    fn render_child(&self, i: usize, k: usize) -> impl IntoElement {
        let child = self
            .listings
            .get(&i)
            .and_then(|listing| listing.as_ref().ok())
            .and_then(|listing| listing.children.get(k));
        let Some(child) = child else {
            return row_shell(26.);
        };
        let folder = child.kind == EntryKind::Folder;
        let count = child
            .tally
            .filter(|_| folder)
            .map(|tally| format::files(tally.files))
            .unwrap_or_default();
        let bytes = child
            .tally
            .map(|tally| format::size(tally.bytes))
            .unwrap_or_default();
        // A link is deleted itself; what it points to is not.
        let note = match child.kind {
            EntryKind::Link => "A link",
            EntryKind::Other => "Special file",
            EntryKind::File | EntryKind::Folder => "",
        };
        row_shell(26.)
            .child(div().flex_none().w(px(18.)))
            .child(
                svg()
                    .flex_none()
                    .size(px(19.))
                    .path(icon_path(if folder { Kind::Folder } else { Kind::File }))
                    .text_color(theme::SOFT),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(child.name.to_string_lossy().into_owned()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::SOFT)
                    .child(note),
            )
            .child(column(88., count))
            .child(column(70., bytes))
            .child(div().flex_none().w(px(21.)))
    }

    fn render_unread(&self, i: usize) -> impl IntoElement {
        let text = match self.listings.get(&i) {
            Some(Ok(listing)) => format!("{} unreadable", listing.unreadable),
            Some(Err(reason)) => format!("Can't show the content: {}", reason_text(*reason)),
            None => String::new(),
        };
        row_shell(26.)
            .text_size(px(14.))
            .text_color(theme::MUTED)
            .child(div().flex_none().w(px(18.)))
            .child(text)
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
