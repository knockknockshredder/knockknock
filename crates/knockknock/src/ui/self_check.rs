//! `--self-check <out.json>`: opens the window, measures it on made-up data,
//! writes the numbers and quits. Only built with the `driver` feature.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::profiler::FrameDurationSnapshot;
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Context, Entity, ScrollStrategy, Task, Window};
use serde_json::{json, Value};

use super::app::{Mode, Shredder};
use crate::fake;

const ROWS: u64 = 100_000;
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
}

type Opened = Task<gpui_kit::Result<(AnyWindowHandle, Entity<Shredder>)>>;

impl Request {
    pub fn from_args(mut args: impl Iterator<Item = OsString>) -> Option<Self> {
        args.find(|arg| arg == "--self-check")?;
        Some(Self {
            out: args.next()?.into(),
            started: Instant::now(),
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

        update(window, &view, cx, |this, _, cx| {
            this.presets.push(fake::large_preset(ROWS));
            this.select_only(this.presets.len() - 1, cx);
        })?;
        timer.timer(SETTLE).await;
        let rows = update(window, &view, cx, |this, _, _| this.rows.len())?;

        let before = draws(window, cx)?;
        for step in 0..=SCROLL_STEPS {
            let row = (step * (ROWS - 1) / SCROLL_STEPS) as usize;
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
        while update(window, &view, cx, |this, _, _| {
            matches!(this.mode, Mode::Running(_))
        })? {
            timer.timer(STEP).await;
        }
        let running = frames(draws(window, cx)?, &before)?;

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
            "fake_run": running,
            "idle_seconds": IDLE.as_secs(),
            "idle_frames": idle,
        }))
    }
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
