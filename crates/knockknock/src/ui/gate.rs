//! What the window shows before the presets are open: one heading. The PIN
//! screens of stage 3b replace the headings that ask for one.

use gpui_kit::{div, prelude::*, px, FontWeight, IntoElement};

use super::app::Shredder;
use super::session::Gate;

impl Shredder {
    pub(super) fn render_gate(&self) -> impl IntoElement {
        let heading = match self.gate {
            Gate::Failed(failure) => failure.text(),
            Gate::FirstStart => "Choose a PIN",
            Gate::Locked => "Enter your PIN",
            Gate::ListWithoutPin => "Your saved list needs its PIN",
            Gate::Opening | Gate::Open => "",
        };
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .px(px(28.))
            .text_size(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(heading)
    }
}
