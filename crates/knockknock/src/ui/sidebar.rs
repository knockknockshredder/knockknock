//! The presets column.

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{div, prelude::*, px, Context, FontWeight, IntoElement, Role, SharedString};

use super::app::{Page, Shredder};
use super::button::ghost;
use super::check::ShimmerCheck;
use super::format;
use super::model::{several_profiles, Entry};
use super::theme;
use crate::core::vault::{Item, PathKind};

/// Said wherever the user can still do something about it.
pub(super) const LOST_WITHOUT_PIN: &str = "Without a PIN, presets are gone when you close the app";

/// Stands beside a number that still grows.
pub(super) fn counting_spinner() -> Spinner {
    Spinner::new().with_size(px(12.)).color(theme::MUTED.into())
}

impl Shredder {
    // Drawing.

    /// Whether files of this preset are still being counted.
    pub(super) fn counting_preset(&self, p: usize) -> bool {
        self.counting.is_some() && self.presets[p].keys.iter().any(|key| !self.scans.done(key))
    }

    pub(super) fn render_sidebar(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let presets = (0..self.presets.len()).map(|p| self.render_preset(p, short, cx));
        let list = div()
            .id("presets")
            .role(Role::Navigation)
            .aria_label("Presets")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .py(px(12.))
            .children(presets)
            .child(
                ghost("new-preset", cx)
                    .accessibility_label("New preset")
                    .flex_none()
                    .h(px(44.))
                    .w_full()
                    .justify_start()
                    .px(px(11.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(11.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(Icon::empty().path("icons/plus.svg").size(px(18.)))
                            .child("New preset"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_new(window, cx))),
            );
        div()
            .flex_none()
            .w(theme::SIDEBAR_WIDTH)
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::CHROME)
            .border_r_1()
            .border_color(theme::HAIRLINE)
            .child(list)
            .when(!self.pin_on(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .px(px(19.))
                        .py(px(12.))
                        .text_size(px(13.))
                        .text_color(theme::MUTED)
                        .child(LOST_WITHOUT_PIN),
                )
            })
    }

    fn render_preset(&self, p: usize, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let checked = self.selected.contains(&p);
        let open = !short && self.unfolded.contains(&p);
        let name = self.preset_name(p);
        let preset = &self.presets[p];
        // The clipboard holds no files to count.
        let amount = if preset.files == 0 && preset.items.contains(&Item::Clipboard) {
            format::plural(preset.items.len() as u64, "item")
        } else {
            format::files(preset.files)
        };
        let view = cx.entity();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(54.))
                    .rounded(px(6.))
                    .when(checked && self.page == Page::Files, |this| {
                        this.bg(theme::SELECTED)
                    })
                    .child(ShimmerCheck::new(
                        ("include", p),
                        format!("Include {name}"),
                        checked,
                        self.light,
                        move |_, _, cx| view.update(cx, |this, cx| this.toggle_preset(p, cx)),
                    ))
                    .child(
                        ghost(("preset", p), cx)
                            .flex_1()
                            .min_w_0()
                            .h(px(54.))
                            .justify_start()
                            .px_0()
                            .accessibility_label(name.clone())
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .child(
                                        div()
                                            .max_w_full()
                                            .truncate()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if checked {
                                                theme::TEXT
                                            } else {
                                                theme::SOFT
                                            })
                                            .child(name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .text_size(px(13.))
                                            .text_color(theme::MUTED)
                                            .child(amount)
                                            .when(self.counting_preset(p), |this| {
                                                this.child(counting_spinner())
                                            }),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.select_only(p, cx))),
                    )
                    .when(!short, |this| {
                        let icon = if open {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        };
                        this.child(
                            ghost(("unfold", p), cx)
                                .flex_none()
                                .w(px(40.))
                                .h(px(54.))
                                .accessibility_label(format!(
                                    "{} {name}",
                                    if open { "Collapse" } else { "Expand" }
                                ))
                                .tooltip(if open { "Collapse" } else { "Expand" })
                                .aria_expanded(open)
                                .child(Icon::empty().path(icon).size(px(14.)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    match this.unfolded.iter().position(|&u| u == p) {
                                        Some(at) => {
                                            this.unfolded.remove(at);
                                        }
                                        None => this.unfolded.push(p),
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(open, |this| this.children(self.render_parts(p, cx)))
    }

    /// Folders and profiles by name, then the loose files as one line.
    fn render_parts(&self, p: usize, cx: &mut Context<Self>) -> Vec<gpui_kit::AnyElement> {
        let preset = &self.presets[p];
        let several = several_profiles(&self.presets);
        let counted = |i: usize| self.scans.get(&preset.keys[i]).map(|r| r.tally);
        let mut parts = Vec::new();
        let (mut first_file, mut loose, mut loose_bytes) = (None, 0, 0);
        for (i, item) in preset.items.iter().enumerate() {
            if matches!(item, Item::Path { kind, .. } if *kind != PathKind::Directory) {
                first_file.get_or_insert(i);
                loose += 1;
                loose_bytes += counted(i).map_or(0, |tally| tally.bytes);
            } else {
                let name = Entry::new(p, i, item, &several, None).name;
                let size = counted(i).map(|tally| format::size(tally.bytes));
                parts.push((i, name.replace("Google ", ""), size.unwrap_or_default()));
            }
        }
        if let Some(first) = first_file {
            parts.push((first, format::files(loose), format::size(loose_bytes)));
        }
        parts
            .into_iter()
            .map(|(index, name, size)| {
                ghost(SharedString::from(format!("part-{p}-{index}")), cx)
                    .flex_none()
                    .h(px(32.))
                    .w_full()
                    .pl(px(40.))
                    .pr(px(11.))
                    .accessibility_label(name.clone())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .gap(px(8.))
                            .text_size(px(14.))
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            .child(div().flex_none().text_size(px(13.)).child(size)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_part(p, index, window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }
}
