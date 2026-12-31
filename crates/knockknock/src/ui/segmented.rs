//! A row of choices where one is on. Arrow keys move between them.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    div, prelude::*, px, App, ClickEvent, ElementId, IntoElement, KeyDownEvent, Role, SharedString,
    Window,
};

use super::theme;

type PickHandler = Box<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Segmented {
    id: &'static str,
    label: SharedString,
    options: Vec<SharedString>,
    selected: usize,
    disabled: bool,
    on_pick: PickHandler,
}

impl Segmented {
    pub fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        options: Vec<impl Into<SharedString>>,
        selected: usize,
        on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            options: options.into_iter().map(Into::into).collect(),
            selected,
            disabled: false,
            on_pick: Box::new(on_pick),
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let count = self.options.len();
        let selected = self.selected.min(count.saturating_sub(1));
        let disabled = self.disabled;
        let on_pick = Rc::new(self.on_pick);

        div()
            .id(self.id)
            .role(Role::RadioGroup)
            .aria_label(self.label.clone())
            .test_support()
            .flex_none()
            .flex()
            .items_center()
            .h(px(40.))
            .p(px(3.))
            .gap(px(2.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::FIELD_LINE)
            .bg(theme::CHROME)
            .when(disabled, |this| this.opacity(0.45))
            .children(self.options.into_iter().enumerate().map(|(i, label)| {
                let on = i == selected;
                let on_pick_click = on_pick.clone();
                let on_pick_key = on_pick.clone();
                let fg = if on { theme::WHITE } else { theme::MUTED };
                div()
                    .id(ElementId::Name(format!("{}-{i}", self.id).into()))
                    .role(Role::RadioButton)
                    .aria_label(label.clone())
                    .aria_selected(on)
                    .test_support()
                    .tab_stop(!disabled)
                    .focusable()
                    .flex_none()
                    .h(px(32.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .when(on, |this| this.bg(theme::FIELD_LINE))
                    .when(!on, |this| this.bg(gpui_kit::transparent_black()))
                    .text_color(fg)
                    .text_size(px(14.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .border_2()
                    .border_color(gpui_kit::transparent_black())
                    .focus_visible(|style| style.border_color(theme::WHITE))
                    .when(!disabled, |this| {
                        this.on_click(move |event: &ClickEvent, window, cx| {
                            if event.click_count() > 0 && !on {
                                (on_pick_click)(i, window, cx);
                            }
                        })
                        .on_key_down(
                            move |event: &KeyDownEvent, window, cx| {
                                if count == 0 {
                                    return;
                                }
                                let next = match event.keystroke.key.as_str() {
                                    "left" | "up" => Some(selected.saturating_sub(1)),
                                    "right" | "down" => Some((selected + 1).min(count - 1)),
                                    "home" => Some(0),
                                    "end" => Some(count - 1),
                                    _ => None,
                                };
                                if let Some(next) = next {
                                    if next != selected {
                                        (on_pick_key)(next, window, cx);
                                    }
                                }
                            },
                        )
                    })
                    .child(label)
                    .into_any_element()
            }))
    }
}
