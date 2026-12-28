//! The report view: notes, tabs, and the virtualized list of result lines.

use std::ops::Range;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::{
    div, prelude::*, px, svg, uniform_list, Context, FontWeight, IntoElement, Role, SharedString,
};

use super::Group;
use crate::ui::app::Shredder;
use crate::ui::list::row_shell;
use crate::ui::theme;

pub(in crate::ui) fn refresh_rows(deletion: &mut crate::ui::deleting::Deletion) {
    let Some(report) = deletion.report.as_ref() else {
        deletion.report_rows.clear();
        return;
    };
    let tab = deletion.tab.or_else(|| report.first_tab());
    deletion.tab = tab;
    let Some(tab) = tab else {
        deletion.report_rows.clear();
        return;
    };
    let query = deletion.report_query.trim().to_lowercase();
    deletion.report_rows = report
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.group == tab)
        .filter(|(_, line)| query.is_empty() || line.search.contains(&query))
        .map(|(i, _)| i)
        .collect();
}

impl Shredder {
    pub(in crate::ui) fn render_report_notes(&self) -> Option<impl IntoElement> {
        let report = self.shown_deletion()?.report.as_ref()?;
        if report.notes.is_empty() {
            return None;
        }
        let shown: Vec<SharedString> = report.notes.iter().take(3).cloned().collect();
        let rest = report.notes.len().saturating_sub(3);
        let tooltip: SharedString = report
            .notes
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        Some(
            div()
                .id("report-notes")
                .flex_none()
                .px(px(28.))
                .pt(px(8.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(
                    shown
                        .into_iter()
                        .map(|note| div().text_size(px(14.)).text_color(theme::SOFT).child(note)),
                )
                .when(rest > 0, |this| {
                    this.child(
                        div()
                            .id("report-notes-more")
                            .text_size(px(14.))
                            .text_color(theme::SOFT)
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                                    .build(window, cx)
                            })
                            .child(format!("and {rest} more")),
                    )
                }),
        )
    }

    pub(in crate::ui) fn render_report_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self
            .shown_deletion()
            .map(|d| d.report_rows.len())
            .unwrap_or(0);
        let scroll = self.list_scroll.clone();
        div()
            .id("report-list")
            .relative()
            .flex_1()
            .min_h_0()
            .role(Role::List)
            .aria_label("Results")
            .child(
                uniform_list(
                    "report-lines",
                    count,
                    cx.processor(|this, range: Range<usize>, _, _| {
                        range.filter_map(|n| this.render_report_row(n)).collect()
                    }),
                )
                .track_scroll(&scroll)
                .size_full(),
            )
            .child(Scrollbar::vertical(&scroll))
    }

    fn render_report_row(&self, n: usize) -> Option<gpui_kit::AnyElement> {
        let deletion = self.shown_deletion()?;
        let report = deletion.report.as_ref()?;
        let line_index = *deletion.report_rows.get(n)?;
        let line = report.lines.get(line_index)?;
        let name = line.name.clone();
        let folder = line.folder.clone();
        let note = line.note.clone();
        let (icon_color, note_color) = match line.group {
            Group::NotDeleted => (theme::ERROR, theme::ERROR),
            Group::MayBeRecoverable => (theme::SOFT, theme::MAY_REMAIN_TEXT),
            Group::NotStarted => (theme::SOFT, theme::SOFT),
            Group::Overwritten => (theme::SOFT, theme::MUTED),
        };
        let label: SharedString = format!("{name}, {note}").into();
        let full: SharedString = if folder.is_empty() {
            format!("{name}\n{note}").into()
        } else {
            format!("{name}\n{folder}\n{note}").into()
        };
        Some(
            row_shell(0.)
                .id(("report-row", n))
                .role(Role::ListItem)
                .aria_label(label)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
                .child(
                    svg()
                        .flex_none()
                        .size(px(19.))
                        .path("icons/file.svg")
                        .text_color(icon_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .min_w_0()
                                .max_w(gpui_kit::relative(0.45))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(16.))
                                .line_height(gpui_kit::relative(1.3))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT)
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_start()
                                .text_size(px(13.))
                                .text_color(theme::MUTED)
                                .child(folder),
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
                .into_any_element(),
        )
    }
}
