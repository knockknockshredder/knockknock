//! The 40 pixel title bar: name, settings toggle and the window buttons.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::{
    div, prelude::*, px, ClickEvent, Context, FontWeight, IntoElement, MouseButton, Role,
    SharedString, Window, WindowControlArea,
};

use super::app::{Page, Shredder};
use super::session::Gate;
use super::theme;

/// What a window button does. Windows handles the pointer itself through the
/// control area; Linux needs a click handler. macOS draws its own buttons.
#[derive(Clone, Copy)]
enum WindowAction {
    Minimize,
    Maximize,
}

impl WindowAction {
    fn run(self, window: &mut Window) {
        match self {
            Self::Minimize => window.minimize_window(),
            Self::Maximize => window.zoom_window(),
        }
    }
}

/// A 40 by 36 button that does not start a window drag.
fn bar_button(
    id: &'static str,
    label: impl Into<SharedString>,
    icon: &'static str,
    icon_size: f32,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx)
        })
        .test_support()
        .tab_stop(true)
        .focusable()
        .occlude()
        .w(px(40.))
        .h(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_2()
        .border_color(gpui_kit::transparent_black())
        .text_color(theme::MUTED)
        .hover(|style| style.text_color(theme::TEXT))
        .focus_visible(|style| style.border_color(theme::WHITE))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            // Windows minimises, maximises and closes only for a press that is
            // not stopped here, and it moves the window by hit testing.
            if !cfg!(target_os = "windows") {
                cx.stop_propagation();
            }
        })
        .child(Icon::empty().path(icon).size(px(icon_size)))
}

fn window_button(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    icon_size: f32,
    action: WindowAction,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    let area = match action {
        WindowAction::Minimize => WindowControlArea::Min,
        WindowAction::Maximize => WindowControlArea::Max,
    };
    bar_button(id, label, icon, icon_size)
        .when(cfg!(target_os = "windows"), |this| {
            this.window_control_area(area)
        })
        .on_click(move |event, window, cx| {
            // On Windows the pointer is already handled by the control area,
            // which acts only if the release is not stopped here.
            if !cfg!(target_os = "windows") || matches!(event, ClickEvent::Keyboard(_)) {
                cx.stop_propagation();
                action.run(window);
            }
        })
        .on_key_down(move |event: &gpui_kit::KeyDownEvent, window, cx| {
            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                cx.stop_propagation();
                action.run(window);
            }
        })
}

fn close_button(
    cx: &mut Context<Shredder>,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    bar_button("close", "Close window", "icons/x.svg", 17.)
        .when(cfg!(target_os = "windows"), |this| {
            this.window_control_area(WindowControlArea::Close)
        })
        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
            // On Windows the pointer is already handled by the control area,
            // which acts only if the release is not stopped here. The keyboard
            // path and non-Windows clicks go through may_close so a running
            // deletion cannot be ended without the Stop PIN.
            if !cfg!(target_os = "windows") || matches!(event, ClickEvent::Keyboard(_)) {
                cx.stop_propagation();
                if super::shell::closing::may_close(this, cx) {
                    window.remove_window();
                }
            }
        }))
        .on_key_down(
            cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                    cx.stop_propagation();
                    if super::shell::closing::may_close(this, cx) {
                        window.remove_window();
                    }
                }
            }),
        )
}

impl Shredder {
    pub(super) fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.page == Page::Settings;
        // Before the presets are open there is nothing to switch to.
        let open = self.gate == Gate::Open;
        let (flip_label, flip_icon) = if settings {
            ("Back to files", "icons/house.svg")
        } else {
            ("Settings", "icons/settings.svg")
        };

        TitleBar::new()
            .window_controls(false)
            .h(theme::TITLE_HEIGHT)
            .pl(if cfg!(target_os = "macos") {
                px(80.)
            } else {
                px(18.)
            })
            .pr(px(6.))
            .bg(theme::CHROME)
            .child(
                div()
                    .id("home")
                    .role(Role::Button)
                    // Before the presets are open it leads nowhere.
                    .tab_stop(open)
                    .focusable()
                    .occlude()
                    .flex()
                    .items_center()
                    .h(px(36.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .focus_visible(|style| style.border_b_2().border_color(theme::WHITE))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .when(open, |this| {
                        this.on_click(cx.listener(|this, _, _, cx| this.show(Page::Files, cx)))
                    })
                    .child("KnockKnock"),
            )
            .child(
                div()
                    .flex()
                    .when(open, |this| {
                        this.child(
                            bar_button("flip-page", flip_label, flip_icon, 18.)
                                .mr(px(8.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let page = if settings {
                                        Page::Files
                                    } else {
                                        Page::Settings
                                    };
                                    this.show(page, cx);
                                }))
                                .on_key_down(cx.listener(
                                    move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                                        if event.keystroke.key == "enter"
                                            || event.keystroke.key == "space"
                                        {
                                            let page = if settings {
                                                Page::Files
                                            } else {
                                                Page::Settings
                                            };
                                            this.show(page, cx);
                                        }
                                    },
                                )),
                        )
                    })
                    .when(!cfg!(target_os = "macos"), |this| {
                        this.child(window_button(
                            "minimize",
                            "Minimize window",
                            "icons/minus.svg",
                            16.,
                            WindowAction::Minimize,
                        ))
                        .child(window_button(
                            "maximize",
                            "Maximize window",
                            "icons/square.svg",
                            13.,
                            WindowAction::Maximize,
                        ))
                        .child(close_button(cx))
                    }),
            )
    }
}
