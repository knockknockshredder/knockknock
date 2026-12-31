use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{px, size, AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions};

use super::super::app::Shredder;
use super::super::list::Row;
use super::super::session::{Gate, Session};
use super::super::theme;
use crate::core::pin::NoPinConfirmed;
use crate::core::vault::{Item, PathKind};
use crate::core::DataDir;

/// A data folder without a PIN, whose one preset names two files.
fn session(dir: &std::path::Path) -> Session {
    let session = Session::new(DataDir::new(dir.join("data")));
    session.presets.start_without_pin(NoPinConfirmed).unwrap();
    let (id, _) = session.presets.create("Sources").unwrap();
    let items = ["court.txt", "other.txt"]
        .map(|name| {
            let path = dir.join(name);
            std::fs::write(&path, "x").unwrap();
            Item::Path {
                path: path.to_string_lossy().into_owned(),
                kind: PathKind::File,
            }
        })
        .to_vec();
    let _ = session.presets.add(&id, items).unwrap();
    session
}

#[gpui_kit::test]
async fn typing_in_find_narrows_the_list(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let start = Ok(session(dir.path()));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            size(px(1200.), px(800.)),
        ))),
        ..Default::default()
    };
    let (window, view) = cx
        .update(|cx| {
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Shredder::new(start, window, cx))
            })
        })
        .await
        .expect("open test window");
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).gate, Gate::Open));

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("find", cx);
        window.input("court", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.rows.len(), 1);
        let Row::Item(i) = view.rows[0] else {
            panic!("expected an item");
        };
        assert_eq!(view.selection.entry(i).name, "court.txt");
    });
}
