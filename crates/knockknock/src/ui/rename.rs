//! Renaming a preset, and removing it. Neither touches a file.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, Entity, FontWeight, IntoElement, Subscription, Window,
};

use super::app::Shredder;
use super::button::{framed, ghost, solid};
use super::modal::{name_field, name_input, Modal};
use super::theme;
use crate::core::vault::PresetId;

pub struct Rename {
    id: PresetId,
    pub input: Entity<InputState>,
    pub error: Option<&'static str>,
    _subscription: Subscription,
}

impl Shredder {
    pub(super) fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let &[p] = self.selected.as_slice() else {
            return;
        };
        if self.running() {
            return;
        }
        let preset = &self.presets[p];
        let (id, name) = (preset.id.clone(), preset.name.clone());
        let input = name_input(&name, window, cx);
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.save_name(window, cx),
                InputEvent::Change => {
                    if let Some(Modal::Rename(rename)) = &mut this.modal {
                        rename.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            });
        let rename = Rename {
            id,
            input,
            error: None,
            _subscription: subscription,
        };
        self.open_modal(Modal::Rename(rename), window, cx);
    }

    fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Rename(rename)) = &self.modal else {
            return;
        };
        let (id, name) = (rename.id.clone(), rename.input.read(cx).value());
        let renamed = self.update_presets(cx, |store| store.rename(&id, &name));
        match renamed {
            Ok(()) => self.close_modal(window, cx),
            Err(refused) => {
                if let Some(Modal::Rename(rename)) = &mut self.modal {
                    rename.error = Some(refused.text());
                }
                cx.notify();
            }
        }
    }

    fn remove_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Rename(rename)) = &self.modal else {
            return;
        };
        let id = rename.id.clone();
        let name = self
            .presets
            .iter()
            .find(|preset| preset.id == id)
            .map(|preset| preset.name.clone())
            .unwrap_or_default();
        let removed = self.update_presets(cx, |store| store.remove(&id));
        self.close_modal(window, cx);
        match removed {
            Ok(()) => self.say(format!("Removed preset {name}. No file was touched"), cx),
            Err(refused) => self.tell(refused.text(), cx),
        }
    }

    pub(super) fn render_rename(
        &self,
        rename: &Rename,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(29.))
                    .line_height(gpui_kit::relative(1.05))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Rename preset"),
            )
            .child(name_field(&rename.input, rename.error, window, cx))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        solid("save-name", "Save", cx)
                            .flex_grow(1.6)
                            .h(px(50.))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_name(window, cx)),
                            ),
                    )
                    .child(
                        framed("cancel-rename", cx)
                            .flex_1()
                            .h(px(50.))
                            .accessibility_label("Cancel")
                            .child("Cancel")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_modal(window, cx)),
                            ),
                    ),
            )
            .child(
                ghost("remove-preset", cx)
                    .h(px(44.))
                    .accessibility_label("Remove preset, keep the files")
                    .child(
                        div()
                            .text_color(theme::MUTED)
                            .child("Remove preset, keep the files"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.remove_preset(window, cx))),
            )
            .into_any_element()
    }
}
