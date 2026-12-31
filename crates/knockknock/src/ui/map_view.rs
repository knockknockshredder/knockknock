//! The heatmap and the line that explains it.

use std::rc::Rc;

use gpui_kit::{
    canvas, div, prelude::*, px, Bounds, ClickEvent, Context, DispatchPhase, IntoElement,
    MouseMoveEvent, Pixels, Point, Role, SharedString, Window,
};

use super::app::Shredder;
use super::format;
use super::map;
use super::model::{Kind, Part};
use super::report::Group;
use super::theme;

/// The map's last layout and where it was painted, for hit testing.
pub(super) struct MapCache {
    bounds: Bounds<Pixels>,
    layout: Rc<map::Layout>,
    version: u64,
}

impl Shredder {
    pub(super) fn pointer_moved(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer = Some(at);
        self.request_frame(window, cx);
    }
    /// Lets the light follow the pointer wherever it is. A dialog keeps the
    /// pointer from the elements behind it, so none of them can do this.
    pub(super) fn render_light_guide(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let width = f32::from(window.viewport_size().width).max(1.);
                    let aim = (f32::from(event.position.x) / width).clamp(0., 1.);
                    // The view may be gone while its last frame still listens.
                    let _ = view.update(cx, |this, cx| {
                        this.light.aim = aim;
                        this.request_frame(window, cx);
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
    /// The preset whose zone of the map is under the pointer.
    pub(super) fn hovered_part(&self) -> Option<&Part> {
        let mut shown = self.selection.parts.iter().filter(|part| part.mapped > 0);
        shown.nth(self.hovered_panel?)
    }
    fn map_panel_at(&self, at: Point<Pixels>) -> Option<usize> {
        let cache = self.map.borrow();
        let cache = cache.as_ref()?;
        cache.layout.panel_at((at.x - cache.bounds.origin.x).into())
    }
    fn map_item_at(&self, at: Point<Pixels>) -> Option<usize> {
        let cache = self.map.borrow();
        let cache = cache.as_ref()?;
        let inside = at - cache.bounds.origin;
        cache.layout.item_at(inside.x.into(), inside.y.into())
    }
    pub(super) fn hint(&self) -> String {
        if let Some(i) = self.hovered {
            let entry = self.selection.entry(i);
            if entry.kind == Kind::Clipboard {
                return entry.name.clone();
            }
            let size = entry.bytes.map(|b| format!(", {}", format::size(b)));
            return format!(
                "{}, {}{}",
                entry.name,
                format::files(entry.files),
                size.unwrap_or_default()
            );
        }
        if let Some(report) = self.shown_deletion().and_then(|d| d.report.as_ref()) {
            let parts: Vec<&str> = [
                (Group::NotDeleted, "Bright red: still here"),
                (Group::MayBeRecoverable, "Dark red: may be recoverable"),
                (Group::NotStarted, "Grey: not started"),
            ]
            .into_iter()
            .filter(|(group, _)| report.files(*group) > 0)
            .map(|(_, text)| text)
            .collect();
            // A deletion that broke off has no lines, and may have left all.
            // One of only empty folders or the clipboard overwrote no file.
            let overwritten = report.files(Group::Overwritten) > 0;
            return if parts.is_empty() && overwritten && !report.alarm {
                "All files overwritten".into()
            } else {
                parts.join(". ")
            };
        }
        self.hovered_part().map_or_else(String::new, |part| {
            if part.files == 0 {
                return self.presets[part.preset].name.clone();
            }
            format!(
                "{}, {}, {}",
                self.presets[part.preset].name,
                format::files(part.files),
                format::size(part.bytes)
            )
        })
    }
    pub(super) fn render_map(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let multi = self.selected.len() > 1;
        let labels: Vec<(SharedString, u64)> = if multi {
            self.selection
                .parts
                .iter()
                .filter(|part| part.mapped > 0)
                .map(|part| (self.preset_name(part.preset), part.mapped))
                .collect()
        } else {
            Vec::new()
        };
        let selection = self.selection.clone();
        let cache = self.map.clone();
        let version = self.version;
        let (light, pointer) = (self.light, self.pointer);
        let (hovered, hovered_panel) = (self.hovered, self.hovered_panel);
        let running = self.running();
        let run_fates: Option<Vec<map::Fate>> = self.shown_deletion().map(|deletion| {
            (0..selection.entries.len())
                .map(|i| {
                    deletion
                        .progress
                        .item(i)
                        .map(|v| map::Fate::from(&v))
                        .unwrap_or(map::Fate {
                            overwritten: 0,
                            may_be_recoverable: 0,
                            not_deleted: 0,
                            awaiting: 0,
                            working: false,
                        })
                })
                .collect()
        });
        let squares = canvas(
            move |bounds, _, _| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                let mut cache = cache.borrow_mut();
                let fresh = cache.as_ref().is_some_and(|c| {
                    c.version == version && c.layout.width == width && c.layout.height == height
                });
                if !fresh {
                    let parts: Vec<_> = selection.parts.iter().map(|p| p.items.clone()).collect();
                    let layout = map::layout(&selection.squares, &parts, width, height, multi);
                    *cache = Some(MapCache {
                        bounds,
                        layout: Rc::new(layout),
                        version,
                    });
                }
                let cached = cache.as_mut().expect("filled above");
                cached.bounds = bounds;
                (cached.layout.clone(), selection.clone(), run_fates.clone())
            },
            move |bounds, (layout, selection, run_fates), window, cx| {
                let look = map::Look {
                    light,
                    pointer: pointer.map(|p| {
                        let p = p - bounds.origin;
                        (p.x.into(), p.y.into())
                    }),
                    hovered,
                    run: run_fates.as_deref(),
                    running,
                    squares: &selection.squares,
                    offsets: selection.offsets(),
                    labels: &labels,
                    hovered_panel,
                };
                map::paint(&layout, bounds.origin, &look, window, cx);
            },
        )
        .size_full();

        div()
            .flex_none()
            .px(px(28.))
            .child(
                div()
                    .id("map")
                    .role(Role::Image)
                    .aria_label(format!("Map of {}", format::files(self.selection.files)))
                    .h(px(if short { 90. } else { 150. }))
                    .w_full()
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        if this.running() {
                            return;
                        }
                        let item = this.map_item_at(event.position);
                        let panel = this.map_panel_at(event.position);
                        if (item, panel) != (this.hovered, this.hovered_panel) {
                            (this.hovered, this.hovered_panel) = (item, panel);
                            cx.notify();
                        }
                    }))
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        if !inside {
                            (this.hovered, this.hovered_panel) = (None, None);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        if let Some(i) = this.map_item_at(event.position()) {
                            let report_shown =
                                this.shown_deletion().is_some_and(|d| d.report.is_some());
                            if !this.running() && !report_shown {
                                this.jump(i, window, cx);
                            }
                        }
                    }))
                    .child(squares),
            )
            .child(
                div()
                    .h(px(22.))
                    .pt(px(7.))
                    .truncate()
                    .text_size(px(13.))
                    .line_height(px(15.))
                    .text_color(theme::MUTED)
                    .child(self.hint()),
            )
    }
}
