mod assets;
pub mod core;
#[cfg(feature = "driver")]
mod demo;
mod start_error;
mod system;
mod ui;

use crate::core::DataDir;
use crate::ui::session::{Failure, Session};
use gpui_kit::component::TitleBar;
use gpui_kit::{px, size, App, AppContext as _, Bounds, WindowBounds, WindowOptions};

/// The identifier of the 0.7 app, kept so the system treats both as one app.
#[cfg(not(windows))]
const APP_ID: &str = "org.knockknockapp.shredder";
/// Not that of the 0.7 app: where that one ran, Windows remembers its identifier
/// without a name and shows the bare identifier above every notification.
#[cfg(windows)]
const APP_ID: &str = "KnockKnock.Shredder";

fn portable_start() -> Result<Session, Failure> {
    DataDir::portable().map(Session::new).map_err(Failure::from)
}

/// With `--demo <folder>` the app uses that folder instead of its own, and a
/// self-check only runs that way, so that it never reads the user's data.
#[cfg(feature = "driver")]
fn driver_start() -> (Result<Session, Failure>, Option<ui::self_check::Request>) {
    let demo = demo::folder(std::env::args_os().skip(1));
    let checking = std::env::args_os().any(|arg| arg == "--self-check");
    let Some(folder) = demo else {
        if checking {
            eprintln!("--self-check needs --demo <folder>");
            std::process::exit(2);
        }
        return (portable_start(), None);
    };
    fn failed<T>(error: String) -> T {
        eprintln!("demo: {error}");
        std::process::exit(1)
    }
    if let Some(screen) = demo::screen(std::env::args_os().skip(1)) {
        let start = demo::start_on(&folder, &screen).unwrap_or_else(failed);
        return (start, None);
    }
    let demo = demo::Demo::prepare(&folder).unwrap_or_else(failed);
    // Parsed after the demo files are made, so that they are not timed.
    let check = ui::self_check::Request::from_args(std::env::args_os().skip(1), demo.large);
    (Ok(demo.session), check)
}

pub fn run() {
    // First of all: as the administrator helper this program opens no window
    // and touches no setting, data folder or lock.
    #[cfg(windows)]
    if let Some(code) = core::admin_helper::run_if_helper(std::env::args_os().skip(1)) {
        std::process::exit(code);
    }
    start_error::watch();
    #[cfg(windows)]
    core::elevation::hold_program();
    // The data folder comes before the window: a second copy gets none, and with
    // it nothing it could save or delete with.
    #[cfg(feature = "driver")]
    let (start, self_check) = driver_start();
    #[cfg(not(feature = "driver"))]
    let start = portable_start();
    #[cfg(feature = "driver")]
    let make_tray = self_check.is_none();
    #[cfg(not(feature = "driver"))]
    let make_tray = true;

    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            // Without a display server GPUI on Linux goes on without any window,
            // so the app would run unseen.
            if cx.compositor_name() == "headless" {
                start_error::exit(
                    "No display was found: WAYLAND_DISPLAY and DISPLAY name none. \
                     Start the app in a desktop session.",
                );
            }
            gpui_kit::init(cx);
            cx.set_quit_mode(gpui::QuitMode::LastWindowClosed);
            // The notification system needs the app identity before any window or
            // notification.
            #[cfg(windows)]
            system::register_name(APP_ID, "KnockKnock");
            cx.set_app_identity(APP_ID, "KnockKnock");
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
            let window = gpui_kit::open_window(options, cx, move |window, cx| {
                let view = cx.new(|cx| ui::app::Shredder::new(start, window, cx));
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |_window, cx| {
                    weak.update(cx, ui::shell::closing::may_close)
                        .unwrap_or(true)
                });
                if make_tray {
                    view.update(cx, |this, cx| {
                        this.tray = ui::shell::tray::install(window, cx);
                    });
                }
                start_error::window_opened();
                view
            });

            #[cfg(feature = "driver")]
            if let Some(request) = self_check.clone() {
                request.start(window, cx);
                return;
            }
            cx.spawn(async move |_| {
                if let Err(error) = window.await {
                    start_error::exit(&format!("{error:#}"));
                }
            })
            .detach();
        });
}
