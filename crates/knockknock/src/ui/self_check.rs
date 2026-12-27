//! `--self-check <out.json>`: opens the window, measures it on made-up data,
//! writes the numbers and quits. Only built with the `driver` feature.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::profiler::FrameDurationSnapshot;
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Context, Entity, ScrollStrategy, Task, Window};
use serde_json::{json, Value};

use super::app::Shredder;
use super::model::{key, Shown};
use crate::core::scan::{Detail, ItemScan, Kind, State, Tally};
use crate::core::vault::{Item, Preset};

/// Steps that take the list from its top to its end.
const SCROLL_STEPS: u64 = 250;
/// About one frame at 60 Hz.
const STEP: Duration = Duration::from_millis(16);
/// Time before counting idle frames. The kit redraws once when a scrollbar's
/// two second idle time ends.
const SETTLE: Duration = Duration::from_secs(3);
const IDLE: Duration = Duration::from_secs(3);
/// The whole check has to end even if the window never draws.
const LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Request {
    out: PathBuf,
    started: Instant,
    /// The items of the large preset, one row each.
    large: Vec<Item>,
}

type Opened = Task<gpui_kit::Result<(AnyWindowHandle, Entity<Shredder>)>>;

impl Request {
    pub fn from_args(mut args: impl Iterator<Item = OsString>, large: Vec<Item>) -> Option<Self> {
        args.find(|arg| arg == "--self-check")?;
        Some(Self {
            out: args.next()?.into(),
            started: Instant::now(),
            large,
        })
    }

    pub fn start(self, window: Opened, cx: &mut App) {
        let timer = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            timer.timer(LIMIT).await;
            eprintln!("self-check: not finished after {LIMIT:?}");
            cx.update(|cx| cx.quit());
        })
        .detach();

        cx.spawn(async move |cx| {
            let report = match window.await {
                Ok((window, view)) => self.measure(window, view, cx).await,
                Err(error) => Err(error),
            };
            let written = report.and_then(|report| {
                std::fs::write(&self.out, format!("{report:#}\n")).map_err(Into::into)
            });
            if let Err(error) = written {
                eprintln!("self-check: {error:#}");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    async fn measure(
        &self,
        window: AnyWindowHandle,
        view: Entity<Shredder>,
        cx: &mut AsyncApp,
    ) -> gpui_kit::Result<Value> {
        let timer = cx.background_executor().clone();

        let (sender, receiver) = std::sync::mpsc::channel();
        let started = self.started;
        window.update(cx, |_, window, _| {
            window.on_next_frame(move |_, _| {
                // The receiver lives until the check ends.
                let _ = sender.send(started.elapsed());
            });
        })?;
        let first_frame = loop {
            if let Ok(elapsed) = receiver.try_recv() {
                break elapsed;
            }
            timer.timer(STEP).await;
        };

        let count = self.large.len() as u64;
        wait_for(window, &view, cx, |this| {
            this.counting.is_none() && !this.presets.is_empty()
        })
        .await?;
        let large = self.large.clone();
        update(window, &view, cx, |this, _, cx| this.show_large(large, cx))?;
        timer.timer(SETTLE).await;
        let rows = update(window, &view, cx, |this, _, _| this.rows.len())?;

        let before = draws(window, cx)?;
        for step in 0..=SCROLL_STEPS {
            let row = (step * (count - 1) / SCROLL_STEPS) as usize;
            update(window, &view, cx, |this, _, cx| {
                this.list_scroll
                    .scroll_to_item_strict(row, ScrollStrategy::Top);
                cx.notify();
            })?;
            timer.timer(STEP).await;
        }
        let scrolling = frames(draws(window, cx)?, &before)?;

        let before = draws(window, cx)?;
        update(window, &view, cx, |this, window, cx| {
            this.log_open = true;
            this.start_run(window, cx);
        })?;
        while update(window, &view, cx, |this, _, _| this.deleting())? {
            timer.timer(STEP).await;
        }
        let running = frames(draws(window, cx)?, &before)?;

        // The idle measurement needs the normal page, not the report.
        update(window, &view, cx, |this, _, cx| this.close_report(cx))?;

        timer.timer(SETTLE).await;
        let before = draws(window, cx)?;
        timer.timer(IDLE).await;
        let idle =
            draws(window, cx)?.draw_duration_histogram.len() - before.draw_duration_histogram.len();

        // Which renderer drew the numbers. macOS reports none.
        let gpu = window
            .update(cx, |_, window, _| window.gpu_specs())?
            .map(|gpu| {
                json!({
                    "device": gpu.device_name,
                    "driver": gpu.driver_name,
                    "software": gpu.is_software_emulated,
                })
            });

        Ok(json!({
            "gpu": gpu,
            "first_frame_ms": first_frame.as_secs_f64() * 1000.,
            "rows": rows,
            "scroll": scrolling,
            "made_up_run": running,
            "idle_seconds": IDLE.as_secs(),
            "idle_frames": idle,
        }))
    }
}

impl Shredder {
    /// Shows one preset of very many files, each counted as one file of its
    /// own. Neither the store nor the scan is asked: with this many items they
    /// take minutes, and it is drawing that is measured here.
    fn show_large(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        let Some(session) = self.session_mut() else {
            return;
        };
        let Ok((id, _)) = session.presets.create("Large") else {
            return;
        };
        for item in &items {
            self.scans.put(key(item), counted_file(), true);
        }
        let preset = Preset {
            id,
            name: "Large".into(),
            items,
        };
        self.counting = None;
        self.presets.push(Shown::new(preset, &self.scans));
        self.selected = vec![self.presets.len() - 1];
        self.reselect(cx);
    }
}

fn counted_file() -> ItemScan {
    ItemScan {
        kind: Kind::File,
        state: State::Found,
        tally: Tally {
            files: 1,
            bytes: 200_000,
            ..Tally::default()
        },
        detail: Detail::None,
    }
}

async fn wait_for(
    window: AnyWindowHandle,
    view: &Entity<Shredder>,
    cx: &mut AsyncApp,
    ready: impl Fn(&Shredder) -> bool,
) -> gpui_kit::Result<()> {
    let timer = cx.background_executor().clone();
    while !update(window, view, cx, |this, _, _| ready(this))? {
        timer.timer(STEP).await;
    }
    Ok(())
}

fn update<R>(
    window: AnyWindowHandle,
    view: &Entity<Shredder>,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut Shredder, &mut Window, &mut Context<Shredder>) -> R,
) -> gpui_kit::Result<R> {
    window.update(cx, |_, window, cx| {
        view.update(cx, |this, cx| f(this, window, cx))
    })
}

/// How long every frame drawn so far took.
fn draws(window: AnyWindowHandle, cx: &mut AsyncApp) -> gpui_kit::Result<FrameDurationSnapshot> {
    window.update(cx, |_, window, _| window.frame_duration_snapshot())
}

/// Count, average and worst of the frames drawn since `before`.
fn frames(now: FrameDurationSnapshot, before: &FrameDurationSnapshot) -> gpui_kit::Result<Value> {
    let mut drawn = now.draw_duration_histogram;
    drawn.subtract(&before.draw_duration_histogram)?;
    let ms = 1e-6;
    Ok(json!({
        "frames": drawn.len(),
        "average_ms": drawn.mean() * ms,
        "worst_ms": drawn.max() as f64 * ms,
    }))
}
