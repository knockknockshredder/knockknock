//! How the confirmation looks, and its keyboard. Its lines are one virtualized
//! list with one tab stop: arrows move, Enter shows what a line holds.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::{A11yDisabledExt as _, TestSupportExt as _};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::FocusTrapElement as _;
use gpui_kit::{
    div, prelude::*, px, uniform_list, AnyElement, ClickEvent, Context, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, Role, ScrollStrategy, SharedString, Window,
};

use super::super::app::Shredder;
use super::super::button::red;
use super::super::check::ShimmerCheck;
use super::super::format;
use super::super::theme;
use super::summary::{Details, Line, Summary};
use super::{Confirm, Stage};
use crate::core::scan::EntryName;

const ROW: f32 = 43.;
const WIDTH: f32 = 520.;

/// A row of the list: a line, or one of the details under an open line.
#[derive(Clone, Copy)]
enum At {
    Line(usize),
    Detail(usize, usize),
}

fn rows(confirm: &Confirm, lines: &[Line]) -> Vec<At> {
    let mut rows = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        rows.push(At::Line(i));
        if confirm.open.contains(&i) {
            rows.extend((0..line.details.len()).map(|j| At::Detail(i, j)));
        }
    }
    rows
}

impl Shredder {
    fn toggle_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm_mut() else {
            return;
        };
        let Stage::Ready(shown) = &confirm.stage else {
            return;
        };
        if shown.lines[line].details.len() > 0 && !confirm.open.remove(&line) {
            confirm.open.insert(line);
        }
        cx.notify();
    }

    fn list_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm_mut() else {
            return;
        };
        let Stage::Ready(shown) = &confirm.stage else {
            return;
        };
        let rows = rows(confirm, &shown.lines);
        let last = rows.len().saturating_sub(1);
        let at = confirm.cursor.min(last);
        confirm.cursor = match key {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(last),
            "home" => 0,
            "end" => last,
            "enter" | "space" => {
                if let Some(At::Line(line)) = rows.get(at) {
                    self.toggle_line(*line, cx);
                }
                return;
            }
            _ => return,
        };
        confirm
            .scroll
            .scroll_to_item(confirm.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Reads the names of the visible Trash entries off the interface thread.
    fn read_trash_names(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm_mut() else {
            return;
        };
        let Stage::Ready(shown) = &confirm.stage else {
            return;
        };
        let rows = rows(confirm, &shown.lines);
        let mut wanted = Vec::new();
        for at in rows.get(range).unwrap_or_default() {
            let At::Detail(line, j) = *at else {
                continue;
            };
            let Details::Trash(entries) = &shown.lines[line].details else {
                continue;
            };
            if !confirm.names.contains_key(&j) {
                wanted.push((j, entries.clone()));
            }
        }
        if wanted.is_empty() {
            return;
        }
        for (j, _) in &wanted {
            confirm.names.insert(*j, SharedString::default());
        }
        let read = cx.background_spawn(async move {
            let name = |(j, entries): (usize, Arc<Vec<(String, _)>>)| {
                let (drive, entry): &(String, crate::core::scan::ListedEntry) = &entries[j];
                let name = match entry.name() {
                    EntryName::Original(name) | EntryName::InBin(name) => name,
                };
                let size = format::size(entry.bytes);
                (j, format!("{}: {}, {size}", drive, name.to_string_lossy()))
            };
            wanted.into_iter().map(name).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let names = read.await;
            this.update(cx, |this, cx| {
                if let Some(confirm) = this.confirm_mut() {
                    for (j, name) in names {
                        confirm.names.insert(j, name.into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn line_row(&self, n: usize, at: At, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(confirm) = self.confirm() else {
            return div().into_any_element();
        };
        let Stage::Ready(shown) = &confirm.stage else {
            return div().into_any_element();
        };
        let row = div()
            .id(("confirm-row", n))
            .w_full()
            .h(px(ROW))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::HAIRLINE)
            .when(focused && confirm.cursor == n, |this| {
                this.bg(theme::ROW_HOVER)
            });
        match at {
            At::Line(i) => {
                let line = &shown.lines[i];
                let number = line.number.map(format::count);
                let label = match &number {
                    Some(number) => format!("{number} {}", line.text),
                    None => line.text.clone(),
                };
                let expands = line.details.len() > 0;
                row.role(Role::ListItem)
                    .aria_label(label.clone())
                    .test_support()
                    .when(expands, |this| {
                        this.aria_expanded(confirm.open.contains(&i))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_line(i, cx)))
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(54.))
                            .font_weight(FontWeight::BOLD)
                            .children(number),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(line.text.clone()))
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .into_any_element()
            }
            At::Detail(i, j) => {
                let text: SharedString = match &shown.lines[i].details {
                    Details::Text(lines) => lines[j].clone().into(),
                    Details::Trash(_) => confirm.names.get(&j).cloned().unwrap_or_default(),
                    Details::None => SharedString::default(),
                };
                let full = text.clone();
                row.role(Role::ListItem)
                    .aria_label(text.clone())
                    .pl(px(54.))
                    .text_size(px(13.))
                    .text_color(theme::MUTED)
                    .child(div().flex_1().min_w_0().truncate().child(text))
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                    .into_any_element()
            }
        }
    }

    fn render_lines(
        &self,
        confirm: &Confirm,
        shown: &Summary,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = rows(confirm, &shown.lines).len();
        let focused = confirm.list_focus.is_focused(window);
        div()
            .id("confirm-lines")
            .role(Role::List)
            .aria_label("What this will do")
            .track_focus(&confirm.list_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.list_key(&event.keystroke.key, cx);
            }))
            .relative()
            .mt(px(16.))
            .h(px(count as f32 * ROW + 1.))
            .min_h(px(ROW + 1.))
            .flex_shrink(1.)
            .border_t_1()
            .border_color(if focused {
                theme::WHITE
            } else {
                theme::HAIRLINE
            })
            .child(
                uniform_list(
                    "confirm-list",
                    count,
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        this.read_trash_names(range.clone(), cx);
                        let rows = match this.confirm() {
                            Some(confirm) => match &confirm.stage {
                                Stage::Ready(shown) => rows(confirm, &shown.lines),
                                _ => Vec::new(),
                            },
                            None => Vec::new(),
                        };
                        range
                            .filter_map(|n| Some((n, *rows.get(n)?)))
                            .map(|(n, at)| this.line_row(n, at, focused, cx))
                            .collect()
                    }),
                )
                .track_scroll(&confirm.scroll)
                .size_full(),
            )
            // Always there while lines are cut off: what can't be seen must be
            // known to exist.
            .child(Scrollbar::vertical(&confirm.scroll).mode(ScrollbarMode::Always))
    }

    pub(in crate::ui) fn render_confirm(
        &self,
        confirm: &Confirm,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, subtitle): (SharedString, Option<SharedString>) = match &confirm.stage {
            Stage::Checking => ("Checking what will be deleted".into(), None),
            Stage::Over(line) => ("Nothing was deleted".into(), Some(line.clone())),
            Stage::Ready(shown) => (
                shown.title.clone().into(),
                Some(shown.subtitle.clone().into()),
            ),
        };
        let card = div()
            .id("dialog-card")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .test_support()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel_confirm(window, cx);
                }
            }))
            .w_full()
            .max_w(px(WIDTH))
            .max_h_full()
            .flex()
            .flex_col()
            .py(px(20.))
            .px(px(28.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme::FRAME_LINE)
            .bg(theme::RESET_PANEL)
            .child(
                div()
                    .flex_none()
                    .text_size(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when_some(subtitle, |this, subtitle| {
                this.child(
                    div()
                        .id("confirm-subtitle")
                        .role(Role::Status)
                        .aria_label(subtitle.clone())
                        .test_support()
                        .flex_none()
                        .text_size(px(15.))
                        .text_color(theme::SOFT)
                        .child(subtitle),
                )
            });
        let card = match &confirm.stage {
            Stage::Ready(shown) => card
                .when(!shown.lines.is_empty(), |this| {
                    this.child(self.render_lines(confirm, shown, window, cx))
                })
                .when(shown.button.is_some() && shown.admin_covered > 0, |this| {
                    this.child(self.render_admin_rights(
                        confirm,
                        shown.admin_covered,
                        shown.admin_total,
                        cx,
                    ))
                })
                .when(
                    shown.button.is_some() && shown.review.free_space_cleanup_offered(),
                    |this| this.child(self.render_cleanup(confirm, cx)),
                )
                .when_some(confirm.pin.clone(), |this, pin| {
                    this.child(div().flex_none().mt(px(16.)).child(pin))
                }),
            _ => card,
        };
        let buttons = self.render_buttons(confirm, cx);
        let card = card.child(buttons).focus_trap("dialog", &self.modal_focus);
        div()
            .id("overlay")
            .absolute()
            .top(theme::TITLE_HEIGHT)
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .flex()
            .justify_center()
            .items_center()
            .pt(px(8.))
            // The dialog never reaches the bar with the main button.
            .pb(theme::FOOTER_HEIGHT)
            .px(px(16.))
            .bg(theme::SHADE)
            .child(card)
            .into_any_element()
    }

    fn render_consent_row(
        &self,
        id: &'static str,
        label: String,
        checked: bool,
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Confirm) + 'static,
    ) -> impl IntoElement {
        let aria = label.clone();
        div()
            .flex_none()
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(24.))
            .border_b_1()
            .border_color(theme::HAIRLINE)
            // The box is 10 px inside its clickable area; it lines up with the
            // numbers above.
            .child(
                div().ml(px(-10.)).child(
                    ShimmerCheck::new(
                        id,
                        aria,
                        checked,
                        self.light,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(confirm) = this.confirm_mut() {
                                if !confirm.starting {
                                    on_toggle(confirm);
                                }
                            }
                            cx.notify();
                        }),
                    )
                    .height(px(ROW - 4.)),
                ),
            )
            .child(label)
    }

    fn render_cleanup(&self, confirm: &Confirm, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_consent_row(
            "confirm-cleanup",
            "Clean free space after".to_owned(),
            confirm.cleanup,
            cx,
            |confirm| confirm.cleanup = !confirm.cleanup,
        )
    }

    fn render_admin_rights(
        &self,
        confirm: &Confirm,
        covered: usize,
        total: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.render_consent_row(
            "confirm-admin-rights",
            admin_rights_label(covered, total),
            confirm.admin_rights,
            cx,
            |confirm| confirm.admin_rights = !confirm.admin_rights,
        )
    }

    fn render_buttons(&self, confirm: &Confirm, cx: &mut Context<Self>) -> impl IntoElement {
        let starting = confirm.starting;
        let delete = match &confirm.stage {
            Stage::Ready(shown) => shown.button.clone().map(|label| {
                let typed = confirm.pin.as_ref().is_none_or(|field| {
                    let field = field.read(cx);
                    field.is_complete(cx) && !field.is_waiting()
                });
                (label, typed && !starting)
            }),
            _ => None,
        };
        let again = matches!(confirm.stage, Stage::Over(_));
        div()
            .flex_none()
            .mt(px(16.))
            .flex()
            .gap(px(10.))
            .when_some(delete, |this, (label, ready)| {
                let label: SharedString = if starting {
                    "Starting".into()
                } else {
                    label.into()
                };
                let button = action("confirm-delete", label, &confirm.delete_focus).flex_grow(2.2);
                this.child(
                    red(button, self.light, ready)
                        .map(|this| {
                            if ready {
                                this.on_click(cx.listener(
                                    |this, event: &ClickEvent, window, cx| {
                                        // The second click of a double click.
                                        if event.click_count() < 2 {
                                            this.confirm_delete(window, cx);
                                        }
                                    },
                                ))
                            } else {
                                this.opacity(0.45)
                            }
                        })
                        .a11y_disabled(!ready),
                )
            })
            .when(again, |this| {
                this.child(
                    action("review-again", "Review again".into(), &confirm.delete_focus)
                        .flex_grow(1.)
                        .border_1()
                        .border_color(theme::BUTTON_LINE)
                        .on_click(cx.listener(|this, _, window, cx| this.review_again(window, cx))),
                )
            })
            .child(
                action("confirm-cancel", "Cancel".into(), &confirm.cancel_focus)
                    .flex_grow(1.)
                    .border_1()
                    .border_color(theme::BUTTON_LINE)
                    .bg(theme::BLACK)
                    .map(|this| {
                        if starting {
                            this.opacity(0.45)
                        } else {
                            this.on_click(
                                cx.listener(|this, _, window, cx| this.cancel_confirm(window, cx)),
                            )
                        }
                    })
                    .a11y_disabled(starting),
            )
    }
}

pub(super) fn admin_rights_label(covered: usize, total: usize) -> String {
    if covered < total {
        format!(
            "Delete {} of them with administrator rights",
            format::count(covered as u64)
        )
    } else {
        "Delete them with administrator rights".to_owned()
    }
}

/// A button of the dialog, with a focus kept by the dialog.
pub(in crate::ui) fn action(
    id: &'static str,
    label: SharedString,
    focus: &FocusHandle,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .test_support()
        .track_focus(focus)
        .flex_basis(px(0.))
        .h(px(56.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .text_size(px(17.))
        .font_weight(FontWeight::BOLD)
        .focus_visible(|style| style.border_2().border_color(theme::WHITE))
        .child(label)
}
