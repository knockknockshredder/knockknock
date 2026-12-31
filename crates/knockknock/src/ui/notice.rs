//! The short lines above the footer: what was not done, and what could not be
//! saved.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Icon;
use gpui_kit::{div, prelude::*, px, Context, FontWeight, IntoElement, Role, SharedString};

use super::app::Shredder;
use super::button::{framed, ghost};
use super::theme;
use crate::core::run::{Unfinished, UnfinishedReason, UnfinishedRecord};

fn line(
    id: &'static str,
    text: SharedString,
    color: gpui_kit::Rgba,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(text.clone())
        .flex_none()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(28.))
        .py(px(4.))
        .border_t_1()
        .border_color(theme::HAIRLINE)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(text),
        )
}

fn reason_text(reason: &UnfinishedReason) -> String {
    match reason {
        UnfinishedReason::Unavailable => "The recorded location could not be confirmed".into(),
        UnfinishedReason::DifferentItem => "A different item is there now".into(),
        UnfinishedReason::OldRecord => "Record from an older version cannot be checked".into(),
        UnfinishedReason::DamagedJournal => "Recovery journal is damaged".into(),
        UnfinishedReason::Failure(reason) => super::model::reason_text(*reason).to_owned(),
    }
}

fn record_line(record: &UnfinishedRecord) -> String {
    let path = record
        .path
        .clone()
        .unwrap_or_else(|| "Recovery journal".to_owned());
    format!("{path}: {}", reason_text(&record.reason))
}

/// Names the record that "Discard record" is about: the first one.
fn records_text(records: &[UnfinishedRecord]) -> String {
    let first = records.first().and_then(|record| record.path.as_deref());
    let Some(path) = first else {
        return "The record of earlier deletions is damaged".into();
    };
    match records.len() - 1 {
        0 => format!("An earlier deletion did not finish {path}"),
        more => format!("An earlier deletion did not finish {path} and {more} more"),
    }
}

fn records_tooltip(unfinished: &Unfinished) -> String {
    let mut lines: Vec<String> = Vec::new();
    if unfinished.removed > 0 {
        lines.push(format!(
            "An interrupted deletion was finished: {} removed. They may be recoverable.",
            super::format::files(unfinished.removed)
        ));
    }
    let records = &unfinished.records;
    lines.extend(records.iter().take(10).map(record_line));
    let rest = records.len().saturating_sub(10);
    if rest > 0 {
        lines.push(format!("and {rest} more"));
    }
    lines.join("\n")
}

struct UnfinishedNotice {
    text: SharedString,
    tooltip: Option<SharedString>,
    has_records: bool,
}

fn unfinished_notice(
    result: &Result<Unfinished, crate::core::run::UnfinishedError>,
) -> Option<UnfinishedNotice> {
    match result {
        Err(_) => Some(UnfinishedNotice {
            text: "Couldn't check for unfinished deletions".into(),
            tooltip: None,
            has_records: false,
        }),
        Ok(unfinished) if !unfinished.records.is_empty() => Some(UnfinishedNotice {
            text: records_text(&unfinished.records).into(),
            tooltip: Some(records_tooltip(unfinished).into()),
            has_records: true,
        }),
        Ok(unfinished) if unfinished.removed > 0 => Some(UnfinishedNotice {
            text: format!(
                "An interrupted deletion was finished: {} removed. They may be recoverable.",
                super::format::files(unfinished.removed)
            )
            .into(),
            tooltip: None,
            has_records: false,
        }),
        Ok(_) => None,
    }
}

impl Shredder {
    pub(super) fn dismiss_unfinished(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            session.unfinished = None;
        }
        cx.notify();
    }

    pub(super) fn discard_unfinished(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let Some(Ok(unfinished)) = session.unfinished.as_ref() else {
            return;
        };
        let Some(record) = unfinished.records.first() else {
            return;
        };
        let id = record.id.clone();
        let runner = session.runner.clone();
        let task = cx.background_spawn(async move { runner.discard_unfinished(&id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let Some(session) = &mut this.session else {
                    return;
                };
                match result {
                    Ok(records) => {
                        // None when the line was dismissed meanwhile.
                        if let Some(Ok(unfinished)) = &mut session.unfinished {
                            unfinished.records = records;
                        }
                        cx.notify();
                    }
                    Err(_) => this.tell("Couldn't discard the record", cx),
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_notices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let unfinished = self
            .session
            .as_ref()
            .and_then(|session| session.unfinished.as_ref())
            .and_then(unfinished_notice);
        div()
            .flex_none()
            .when_some(unfinished, |this, notice| {
                let tooltip = notice.tooltip.clone();
                this.child(
                    line("unfinished-notice", notice.text.clone(), theme::SOFT)
                        .when_some(tooltip, |this, tooltip| {
                            this.tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                        })
                        .when(notice.has_records, |this| {
                            this.child(
                                framed("discard-unfinished", cx)
                                    .h(px(36.))
                                    .px(px(14.))
                                    .accessibility_label("Discard record")
                                    .tooltip("Discarding does not delete any file")
                                    .child("Discard record")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.discard_unfinished(cx)),
                                    ),
                            )
                        })
                        .child(
                            ghost("dismiss-unfinished", cx)
                                .size(px(36.))
                                .accessibility_label("Dismiss")
                                .tooltip("Dismiss")
                                .child(Icon::empty().path("icons/x.svg").size(px(15.)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_unfinished(cx);
                                })),
                        ),
                )
            })
            .when(self.save_failed, |this| {
                this.child(
                    line(
                        "save-failed",
                        "Couldn't save the presets".into(),
                        theme::ERROR,
                    )
                    .child(
                        framed("save-again", cx)
                            .h(px(36.))
                            .px(px(14.))
                            .accessibility_label("Save again")
                            .child("Save again")
                            .on_click(cx.listener(|this, _, _, cx| this.save_again(cx))),
                    ),
                )
            })
            .when_some(self.notice.clone(), |this, notice| {
                this.child(
                    line("notice", notice, theme::SOFT).child(
                        ghost("dismiss-notice", cx)
                            .size(px(36.))
                            .accessibility_label("Dismiss")
                            .tooltip("Dismiss")
                            .child(Icon::empty().path("icons/x.svg").size(px(15.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            })),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::run::{Unfinished, UnfinishedError, UnfinishedReason, UnfinishedRecord};

    #[test]
    fn no_notice_when_nothing_unfinished() {
        let notice = unfinished_notice(&Ok(Unfinished {
            removed: 0,
            records: vec![],
        }));
        assert!(notice.is_none());
    }

    #[test]
    fn removed_only_notice() {
        let notice = unfinished_notice(&Ok(Unfinished {
            removed: 3,
            records: vec![],
        }))
        .unwrap();
        assert_eq!(
            notice.text.as_ref(),
            "An interrupted deletion was finished: 3 files removed. They may be recoverable."
        );
        assert!(!notice.has_records);
        assert!(notice.tooltip.is_none());
    }

    #[test]
    fn records_notice_with_tooltip() {
        let records = vec![
            UnfinishedRecord {
                id: "1".into(),
                path: Some("C:/a.txt".into()),
                reason: UnfinishedReason::Unavailable,
            },
            UnfinishedRecord {
                id: "2".into(),
                path: Some("C:/b.txt".into()),
                reason: UnfinishedReason::DifferentItem,
            },
        ];
        let notice = unfinished_notice(&Ok(Unfinished {
            removed: 0,
            records,
        }))
        .unwrap();
        assert_eq!(
            notice.text.as_ref(),
            "An earlier deletion did not finish C:/a.txt and 1 more"
        );
        assert!(notice.has_records);
        let tip = notice.tooltip.unwrap().to_string();
        assert!(tip.contains("C:/a.txt: The recorded location could not be confirmed"));
        assert!(tip.contains("C:/b.txt: A different item is there now"));
        assert!(!tip.contains("and 0 more"));
        let damaged = [UnfinishedRecord {
            id: "3".into(),
            path: None,
            reason: UnfinishedReason::DamagedJournal,
        }];
        assert_eq!(
            records_text(&damaged),
            "The record of earlier deletions is damaged"
        );
    }

    #[test]
    fn error_notice() {
        let notice = unfinished_notice(&Err(UnfinishedError::RunActive)).unwrap();
        assert_eq!(
            notice.text.as_ref(),
            "Couldn't check for unfinished deletions"
        );
        assert!(!notice.has_records);
        assert!(notice.tooltip.is_none());
    }
}
