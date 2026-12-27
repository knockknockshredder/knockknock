mod assets;
pub mod core;
mod fake;
mod system;
mod ui;

use gpui_kit::component::TitleBar;
use gpui_kit::{px, size, App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions};

/// The identifier of the 0.7 app, kept so the system treats both as one app.
const APP_ID: &str = "org.knockknockapp.shredder";

pub fn run() {
    #[cfg(feature = "driver")]
    let self_check = ui::self_check::Request::from_args(std::env::args_os().skip(1));

    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            if let Err(error) = assets::load_fonts(cx) {
                eprintln!("fonts: {error:#}");
            }
            ui::theme::apply(cx);

            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1200.), px(800.)),
                    cx,
                ))),
                window_min_size: Some(size(px(900.), px(600.))),
                app_id: Some(APP_ID.into()),
                ..TitleBar::window_options()
            };
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.title = Some("KnockKnock".into());
            }
            let window = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::app::Shredder::new(window, cx))
            });

            #[cfg(feature = "driver")]
            if let Some(request) = self_check.clone() {
                request.start(window, cx);
                return;
            }
            window.detach_and_log_err(cx);
        });
}
