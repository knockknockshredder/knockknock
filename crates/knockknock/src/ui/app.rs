//! The window's one view. It owns what is on screen; the list, the log and the
//! title bar draw their parts in their own modules.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::{Tab as KitTab, TabBar};
use gpui_kit::component::Icon;
use gpui_kit::{
    canvas, div, prelude::*, px, Bounds, ClickEvent, Context, Entity, ExternalPaths, FontFeatures,
    FontWeight, IntoElement, MouseMoveEvent, PathPromptOptions, Pixels, Point, Render, Role,
    ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, Window,
};

use super::button::{framed, ghost, ShimmerButton};
use super::check::ShimmerCheck;
use super::format;
use super::list::{rows, Filter, Row, Selection, Tab};
use super::log::Log;
use super::map;
use super::shimmer::Light;
use super::theme;
use crate::fake::{self, Kind, Outcome, Preset};
use crate::system;

/// Seconds the fake run takes, as in the design's prototype.
const RUN_SECONDS: f64 = 7.;
/// A longer pause between two frames counts as this much, so a hidden window
/// does not jump ahead.
const LONGEST_FRAME: f64 = 0.05;
/// Speed of the clock the running file animates by.
const CLOCK_RATE: f64 = 1.6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Files,
    Settings,
}

#[derive(Clone, Copy)]
pub struct Run {
    /// From 0 to 1.
    progress: f64,
    last_frame: Instant,
    stopped: bool,
}

#[derive(Clone, Copy)]
pub enum Mode {
    Ready,
    Running(Run),
    Done(Run),
}

/// The map's last layout and where it was painted, for hit testing.
struct MapCache {
    bounds: Bounds<Pixels>,
    layout: Rc<map::Layout>,
    version: u64,
}

pub struct Shredder {
    pub(super) page: Page,
    pub(super) presets: Vec<Preset>,
    /// Indexes of the checked presets, in order. Never empty while presets exist.
    selected: Vec<usize>,
    /// Presets whose parts show in the sidebar.
    unfolded: Vec<usize>,
    pub(super) selection: Rc<Selection>,
    /// Grows with every new selection, to invalidate the map's layout.
    version: u64,
    pub(super) filter: Filter,
    pub(super) rows: Vec<Row>,
    pub(super) hovered: Option<usize>,
    hovered_panel: Option<usize>,
    pub(super) mode: Mode,
    /// Drives the running file's animation.
    pub(super) clock: f64,
    pub(super) log: Log,
    pub(super) log_open: bool,
    light: Light,
    pointer: Option<Point<Pixels>>,
    map: Rc<RefCell<Option<MapCache>>>,
    pub(super) list_scroll: UniformListScrollHandle,
    pub(super) log_scroll: UniformListScrollHandle,
    find: Entity<InputState>,
    frame_requested: bool,
    reduce_motion: bool,
    _subscriptions: Vec<Subscription>,
}

impl Shredder {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        let subscriptions = vec![
            cx.subscribe(&find, |this, find, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter.query = find.read(cx).value().trim().to_lowercase();
                    this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                    this.rebuild_rows(cx);
                }
            }),
            // The system's motion setting can change while the app is open.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.follow_motion_setting(cx);
                }
            }),
        ];
        let mut this = Self {
            page: Page::Files,
            presets: fake::presets(),
            selected: vec![0],
            unfolded: Vec::new(),
            selection: Rc::default(),
            version: 0,
            filter: Filter::default(),
            rows: Vec::new(),
            hovered: None,
            hovered_panel: None,
            mode: Mode::Ready,
            clock: 0.,
            log: Log::new("Found 4 browsers with 5 profiles. Google Chrome is open"),
            log_open: false,
            light: Light::default(),
            pointer: None,
            map: Rc::default(),
            list_scroll: UniformListScrollHandle::new(),
            log_scroll: UniformListScrollHandle::new(),
            find,
            frame_requested: false,
            reduce_motion: false,
            _subscriptions: subscriptions,
        };
        this.follow_motion_setting(cx);
        this.reselect(cx);
        this
    }

    fn follow_motion_setting(&mut self, cx: &mut Context<Self>) {
        self.reduce_motion = system::reduce_motion();
        cx.set_reduce_motion(self.reduce_motion);
    }

    /// Recomputes everything that follows from the checked presets.
    fn reselect(&mut self, cx: &mut Context<Self>) {
        self.selection = Rc::new(Selection::new(&self.presets, &self.selected));
        self.version += 1;
        self.hovered = None;
        // Item numbers change with the selection.
        self.filter.expanded.clear();
        self.rebuild_rows(cx);
    }

    pub(super) fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        self.rows = rows(&self.selection, &self.presets, &self.filter);
        cx.notify();
    }

    pub(super) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }

    fn running(&self) -> bool {
        matches!(self.mode, Mode::Running(_))
    }

    /// Files processed so far, while a run goes on or after it.
    pub(super) fn front(&self) -> Option<f64> {
        match self.mode {
            Mode::Ready => None,
            Mode::Running(run) | Mode::Done(run) => {
                Some(run.progress * self.selection.files as f64)
            }
        }
    }

    /// The file being processed, or the last one processed.
    pub(super) fn current_file(&self) -> u64 {
        let front = self.front().unwrap_or(0.) as u64;
        front.min(self.selection.files.saturating_sub(1))
    }

    pub(super) fn preset_name(&self, preset: usize) -> SharedString {
        SharedString::from(&self.presets[preset].name)
    }

    fn selected_names(&self) -> String {
        match self.selected.as_slice() {
            [] => "Nothing to delete yet".into(),
            [one] => self.presets[*one].name.clone(),
            [most @ .., last] => {
                let most: Vec<&str> = most.iter().map(|&i| &*self.presets[i].name).collect();
                format!("{} + {}", most.join(", "), self.presets[*last].name)
            }
        }
    }

    // Commands.

    pub(super) fn select_only(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.page = Page::Files;
        self.mode = Mode::Ready;
        self.selected = vec![preset];
        self.reselect(cx);
    }

    fn toggle_preset(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        match self.selected.binary_search(&preset) {
            Ok(at) if self.selected.len() > 1 => {
                self.selected.remove(at);
            }
            Ok(_) => return,
            Err(at) => self.selected.insert(at, preset),
        }
        self.mode = Mode::Ready;
        self.reselect(cx);
    }

    /// Scrolls the list to item `i` and highlights it.
    fn jump(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Files;
        if !matches!(self.mode, Mode::Done(_)) {
            self.filter.tab = Tab::All;
        }
        if let Some(part) = self.selection.parts.iter().find(|p| p.items.contains(&i)) {
            self.filter.folded.remove(&part.preset);
        }
        self.filter.query.clear();
        self.find
            .update(cx, |find, cx| find.set_value("", window, cx));
        self.hovered = Some(i);
        self.rebuild_rows(cx);
        if let Some(n) = self.rows.iter().position(|row| *row == Row::Item(i)) {
            self.list_scroll.scroll_to_item(n, ScrollStrategy::Center);
        }
    }

    pub(super) fn remove_item(&mut self, i: usize, cx: &mut Context<Self>) {
        if !matches!(self.mode, Mode::Ready) {
            return;
        }
        let at = self.selection.items[i];
        self.presets[at.preset].items.remove(at.index);
        self.reselect(cx);
    }

    fn new_preset(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.presets.push(Preset {
            name: "New preset".into(),
            items: Vec::new(),
        });
        self.select_only(self.presets.len() - 1, cx);
    }

    /// Lists the given paths in the first checked preset. The files are not
    /// opened or changed.
    fn add_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.running() || paths.is_empty() {
            return;
        }
        let preset = match self.selected.first() {
            Some(&preset) => preset,
            None => {
                self.presets.push(Preset {
                    name: "Untitled".into(),
                    items: Vec::new(),
                });
                self.selected = vec![self.presets.len() - 1];
                self.selected[0]
            }
        };
        let items = &mut self.presets[preset].items;
        let before = items.len();
        for path in paths {
            let item = fake::picked(path);
            if !items.iter().any(|old| old.key() == item.key()) {
                items.push(item);
            }
        }
        let added = (items.len() - before) as u64;
        self.log
            .say(format!("Added {}", format::plural(added, "item")));
        self.mode = Mode::Ready;
        self.page = Page::Files;
        self.reselect(cx);
    }

    fn pick_paths(&mut self, folders: bool, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let failure = match picked.await {
                Ok(Ok(Some(paths))) => {
                    return this.update(cx, |this, cx| this.add_paths(&paths, cx));
                }
                Ok(Err(error)) => error.to_string(),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return Ok(()),
            };
            this.update(cx, |this, cx| {
                this.log
                    .say(format!("Couldn't open the file dialog: {failure}"));
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    pub(super) fn start_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.files == 0 || !matches!(self.mode, Mode::Ready) {
            return;
        }
        self.mode = Mode::Running(Run {
            progress: 0.,
            last_frame: Instant::now(),
            stopped: false,
        });
        self.clock = 0.;
        self.hovered = None;
        self.filter.tab = Tab::All;
        let closes = self.selection.items.iter().enumerate().any(|(i, _)| {
            self.selection.item(&self.presets, i).note == Some(fake::Note::WillClose)
        });
        if closes {
            self.log.say("Closed Google Chrome");
        }
        self.log.say(format!(
            "Overwriting {}",
            format::files(self.selection.files)
        ));
        self.log.start_run();
        self.rebuild_rows(cx);
        self.request_frame(window, cx);
    }

    fn finish_run(&mut self, mut run: Run, stopped: bool, cx: &mut Context<Self>) {
        run.stopped = stopped;
        self.mode = Mode::Done(run);
        let (done, failed, waiting) = self.tally();
        let mut text = format!(
            "{}: {} overwritten",
            if stopped { "Stopped" } else { "Finished" },
            format::files(done)
        );
        if failed > 0 {
            text += &format!(", {} not deleted", format::count(failed));
        }
        if waiting > 0 {
            text += &format!(", {} not started", format::count(waiting));
        }
        self.log.say(text);
        cx.notify();
    }

    fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Mode::Running(run) = self.mode {
            self.finish_run(run, true, cx);
        }
    }

    /// Files overwritten, not deleted and not reached by the run.
    fn tally(&self) -> (u64, u64, u64) {
        let front = self.front().unwrap_or(0.) + 0.001;
        let (mut done, mut failed, mut waiting) = (0, 0, 0);
        for i in 0..self.selection.items.len() {
            let item = self.selection.item(&self.presets, i);
            if front < (self.selection.files_before(i) + item.files) as f64 {
                waiting += item.files;
            } else if item.outcome == Outcome::NotDeleted {
                failed += item.files;
            } else {
                done += item.files;
            }
        }
        (done, failed, waiting)
    }

    // Frames. Nothing asks for one while the pointer rests and no run goes on.

    fn request_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.frame_requested {
            self.frame_requested = true;
            cx.on_next_frame(window, Self::step_frame);
        }
    }

    fn step_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame_requested = false;
        let mut more = self.light.step(self.reduce_motion);
        if let Mode::Running(mut run) = self.mode {
            let now = Instant::now();
            let passed = now
                .duration_since(run.last_frame)
                .as_secs_f64()
                .min(LONGEST_FRAME);
            run.last_frame = now;
            run.progress = (run.progress + passed / RUN_SECONDS).min(1.);
            if !self.reduce_motion {
                self.clock += passed * CLOCK_RATE;
            }
            self.mode = Mode::Running(run);
            self.follow_run();
            if run.progress >= 1. {
                self.finish_run(run, false, cx);
            } else {
                more = true;
            }
        }
        cx.notify();
        if more {
            self.request_frame(window, cx);
        }
    }

    /// Keeps the current item and the newest log line in view.
    fn follow_run(&mut self) {
        let item = self.selection.item_of_file(self.current_file());
        if let Some(n) = self.rows.iter().position(|row| *row == Row::Item(item)) {
            self.list_scroll.scroll_to_item(n, ScrollStrategy::Center);
        }
        // Leave the log alone once the user has scrolled up in it.
        if self.log_open && self.log_scroll.is_scrolled_to_end() != Some(false) {
            self.log_scroll.scroll_to_bottom();
        }
    }

    fn pointer_moved(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let width = f32::from(window.viewport_size().width).max(1.);
        self.light.aim = (f32::from(at.x) / width).clamp(0., 1.);
        self.pointer = Some(at);
        self.request_frame(window, cx);
    }

    fn map_item_at(&self, at: Point<Pixels>) -> Option<usize> {
        let cache = self.map.borrow();
        let cache = cache.as_ref()?;
        let inside = at - cache.bounds.origin;
        cache.layout.item_at(inside.x.into(), inside.y.into())
    }

    // Drawing.

    fn render_sidebar(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let presets = (0..self.presets.len()).map(|p| self.render_preset(p, short, cx));
        div()
            .id("presets")
            .role(Role::Navigation)
            .aria_label("Presets")
            .flex_none()
            .w(theme::SIDEBAR_WIDTH)
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .py(px(12.))
            .bg(theme::CHROME)
            .border_r_1()
            .border_color(theme::HAIRLINE)
            .children(presets)
            .child(
                ghost("new-preset", cx)
                    .flex_none()
                    .h(px(44.))
                    .w_full()
                    .justify_start()
                    .px(px(11.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(11.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(Icon::empty().path("icons/plus.svg").size(px(18.)))
                            .child("New preset"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.new_preset(cx))),
            )
    }

    fn render_preset(&self, p: usize, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let checked = self.selected.contains(&p);
        let open = !short && self.unfolded.contains(&p);
        let name = self.preset_name(p);
        let files = self.presets[p].items.iter().map(|item| item.files).sum();
        let view = cx.entity();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(54.))
                    .rounded(px(6.))
                    .when(checked && self.page == Page::Files, |this| {
                        this.bg(theme::SELECTED)
                    })
                    .child(ShimmerCheck::new(
                        ("include", p),
                        format!("Include {name}"),
                        checked,
                        self.light,
                        move |_, _, cx| view.update(cx, |this, cx| this.toggle_preset(p, cx)),
                    ))
                    .child(
                        ghost(("preset", p), cx)
                            .flex_1()
                            .min_w_0()
                            .h(px(54.))
                            .justify_start()
                            .px_0()
                            .accessibility_label(name.clone())
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .child(
                                        div()
                                            .max_w_full()
                                            .truncate()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if checked {
                                                theme::TEXT
                                            } else {
                                                theme::SOFT
                                            })
                                            .child(name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(theme::MUTED)
                                            .child(format::files(files)),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.select_only(p, cx))),
                    )
                    .when(!short, |this| {
                        let icon = if open {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        };
                        this.child(
                            ghost(("unfold", p), cx)
                                .flex_none()
                                .w(px(40.))
                                .h(px(54.))
                                .accessibility_label(format!(
                                    "{} {name}",
                                    if open { "Collapse" } else { "Expand" }
                                ))
                                .aria_expanded(open)
                                .child(Icon::empty().path(icon).size(px(14.)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    match this.unfolded.iter().position(|&u| u == p) {
                                        Some(at) => {
                                            this.unfolded.remove(at);
                                        }
                                        None => this.unfolded.push(p),
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(open, |this| this.children(self.render_parts(p, cx)))
    }

    /// Folders and profiles by name, then the loose files as one line.
    fn render_parts(&self, p: usize, cx: &mut Context<Self>) -> Vec<gpui_kit::AnyElement> {
        let items = &self.presets[p].items;
        let size = |bytes: Option<u64>| bytes.map(format::size).unwrap_or_default();
        let mut parts: Vec<(usize, String, String)> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.kind != Kind::File)
            .map(|(i, item)| (i, item.name.replace("Google ", ""), size(item.bytes)))
            .collect();
        let loose: Vec<usize> = (0..items.len())
            .filter(|&i| items[i].kind == Kind::File)
            .collect();
        if let Some(&first) = loose.first() {
            let bytes = loose.iter().filter_map(|&i| items[i].bytes).sum();
            let name = format::files(loose.len() as u64);
            parts.push((first, name, format::size(bytes)));
        }
        parts
            .into_iter()
            .map(|(index, name, size)| {
                ghost(SharedString::from(format!("part-{p}-{index}")), cx)
                    .flex_none()
                    .h(px(32.))
                    .w_full()
                    .pl(px(40.))
                    .pr(px(11.))
                    .accessibility_label(name.clone())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .gap(px(8.))
                            .text_size(px(14.))
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            .child(div().flex_none().text_size(px(13.)).child(size)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_part(p, index, window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// Shows the sidebar's part in the list, selecting its preset if needed.
    fn open_part(
        &mut self,
        preset: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selected.contains(&preset) {
            self.select_only(preset, cx);
        }
        let key = self.presets[preset].items[index].key();
        let found = (0..self.selection.items.len())
            .find(|&i| self.selection.item(&self.presets, i).key() == key);
        if let Some(i) = found {
            self.jump(i, window, cx);
        }
    }

    fn render_head(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (heading, sub, red): (String, String, bool) = match self.mode {
            Mode::Ready => {
                let selection = &self.selection;
                let sub = if selection.items.is_empty() {
                    "This preset is empty".into()
                } else {
                    format!(
                        "{}, {}, {}",
                        format::plural(selection.items.len() as u64, "item"),
                        format::files(selection.files),
                        format::size(selection.bytes)
                    )
                };
                (self.selected_names(), sub, false)
            }
            Mode::Running(run) => (
                format!("Overwriting {}%", (run.progress * 100.) as u64),
                format!(
                    "{} of {}",
                    format::count(self.front().unwrap_or(0.) as u64),
                    format::files(self.selection.files)
                ),
                false,
            ),
            Mode::Done(run) => {
                let (done, failed, waiting) = self.tally();
                let heading = if run.stopped {
                    "Stopped".into()
                } else if failed > 0 {
                    format!("{} are still here", format::files(failed))
                } else {
                    "Deleted".into()
                };
                let mut sub = format!("{} overwritten", format::files(done));
                if waiting > 0 {
                    sub += &format!(", {} not started", format::count(waiting));
                }
                sub += ". Old file names can stay in disk records.";
                (heading, sub, failed > 0 || run.stopped)
            }
        };
        let tabular = FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));

        div()
            .flex_none()
            .flex()
            .items_end()
            .gap(px(8.))
            .px(px(28.))
            .pt(px(if short { 16. } else { 24. }))
            .pb(px(if short { 12. } else { 16. }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_features(tabular)
                    .child(
                        div()
                            .truncate()
                            .text_size(px(if short { 36. } else { 46. }))
                            .line_height(gpui_kit::relative(1.08))
                            .pb(px(2.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(red, |this| this.text_color(theme::ERROR))
                            .child(heading),
                    )
                    .child(div().mt(px(6.)).text_color(theme::MUTED).child(sub)),
            )
            .map(|this| match self.mode {
                Mode::Done(_) => this.child(
                    framed("close-report", cx)
                        .px(px(18.))
                        .accessibility_label("Close report")
                        .child(div().text_size(px(15.)).child("Close report"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode = Mode::Ready;
                            this.rebuild_rows(cx);
                        })),
                ),
                mode => {
                    let single = self.selected.len() == 1 && !matches!(mode, Mode::Running(_));
                    let view = cx.entity().downgrade();
                    this.when(single, |this| {
                        // Renaming a preset comes with the dialogs.
                        this.child(
                            framed("rename", cx)
                                .w(px(44.))
                                .accessibility_label("Rename preset")
                                .tooltip("Rename preset")
                                .child(Icon::empty().path("icons/pencil.svg").size(px(18.))),
                        )
                    })
                    .child(
                        framed("add", cx)
                            .pl(px(13.))
                            .pr(px(18.))
                            .accessibility_label("Add")
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(15.))
                                    .child(Icon::empty().path("icons/plus.svg").size(px(18.)))
                                    .child("Add"),
                            )
                            .dropdown_menu(move |menu, _, _| {
                                let item = |label: &'static str, folders: bool| {
                                    let view = view.clone();
                                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| this.pick_paths(folders, cx))
                                            .ok();
                                    })
                                };
                                menu.item(item("Files", false)).item(item("Folders", true))
                            }),
                    )
                }
            })
    }

    fn hint(&self) -> String {
        if let Mode::Done(_) = self.mode {
            let (_, failed, waiting) = self.tally();
            return if failed + waiting > 0 {
                "Bright red: still here. Dark red: may be recoverable. Grey: not started".into()
            } else {
                "Nothing left".into()
            };
        }
        if let Some(i) = self.hovered {
            let item = self.selection.item(&self.presets, i);
            let size = item.bytes.map(|b| format!(", {}", format::size(b)));
            return format!(
                "{}, {}{}",
                item.name,
                format::files(item.files),
                size.unwrap_or_default()
            );
        }
        match self.map.borrow().as_ref().map(|c| c.layout.files_per_cell) {
            Some(n) if n > 1 => format!("Each square is {}", format::files(n)),
            _ => "Each square is a file".into(),
        }
    }

    fn render_map(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let multi = self.selected.len() > 1;
        let labels: Vec<(SharedString, u64)> = if multi {
            self.selection
                .parts
                .iter()
                .filter(|part| !part.items.is_empty())
                .map(|part| (self.preset_name(part.preset), part.files))
                .collect()
        } else {
            Vec::new()
        };
        let selection = self.selection.clone();
        let cache = self.map.clone();
        let version = self.version;
        let (light, pointer) = (self.light, self.pointer);
        let (hovered, hovered_panel) = (self.hovered, self.hovered_panel);
        let (front, running) = (self.front(), self.running());
        let view = cx.entity().entity_id();

        let squares = canvas(
            move |bounds, _, cx| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                let mut cache = cache.borrow_mut();
                let fresh = cache.as_ref().is_some_and(|c| {
                    c.version == version && c.layout.width == width && c.layout.height == height
                });
                if !fresh {
                    let parts: Vec<_> = selection.parts.iter().map(|p| p.items.clone()).collect();
                    let layout = map::layout(&selection.squares, &parts, width, height, multi);
                    // The hint above was built from the old layout.
                    if cache
                        .as_ref()
                        .is_none_or(|c| c.layout.files_per_cell != layout.files_per_cell)
                    {
                        cx.defer(move |cx| cx.notify(view));
                    }
                    *cache = Some(MapCache {
                        bounds,
                        layout: Rc::new(layout),
                        version,
                    });
                }
                let cached = cache.as_mut().expect("filled above");
                cached.bounds = bounds;
                (cached.layout.clone(), selection.clone())
            },
            move |bounds, (layout, selection), window, cx| {
                let look = map::Look {
                    light,
                    pointer: pointer.map(|p| {
                        let p = p - bounds.origin;
                        (p.x.into(), p.y.into())
                    }),
                    hovered,
                    front,
                    running,
                    squares: &selection.squares,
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
                        let panel = item.and_then(|i| {
                            this.selection
                                .parts
                                .iter()
                                .filter(|p| !p.items.is_empty())
                                .position(|p| p.items.contains(&i))
                        });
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
                            if !this.running() {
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

    fn render_filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tabs = vec![(
            Tab::All,
            format!("All {}", format::count(self.selection.items.len() as u64)),
        )];
        if matches!(self.mode, Mode::Ready) && self.selection.noted > 0 {
            tabs.push((
                Tab::CheckFirst,
                format!("Check first {}", format::count(self.selection.noted)),
            ));
        }
        let current = tabs.iter().position(|(tab, _)| *tab == self.filter.tab);
        let choices: Vec<Tab> = tabs.iter().map(|(tab, _)| *tab).collect();

        div()
            .flex_none()
            .flex()
            .items_end()
            .gap(px(12.))
            .px(px(28.))
            .pt(px(13.))
            .border_b_1()
            .border_color(theme::HAIRLINE)
            .child(
                div().flex_1().min_w_0().child(
                    TabBar::new("tabs")
                        .underline()
                        .selected_index(current.unwrap_or(0))
                        .children(tabs.into_iter().map(|(_, label)| {
                            // The kit's tabs are smaller than the design's.
                            KitTab::new().h(px(44.)).aria_label(label.clone()).child(
                                div()
                                    .px(px(12.))
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(label),
                            )
                        }))
                        .on_click({
                            let view = cx.entity();
                            move |&ix: &usize, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.filter.tab = choices[ix];
                                    this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                                    this.rebuild_rows(cx);
                                });
                            }
                        }),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .h(px(40.))
                    .mb(px(2.))
                    .flex()
                    .items_center()
                    .pl(px(11.))
                    .rounded(px(6.))
                    .bg(theme::CHROME)
                    .border_1()
                    .border_color(theme::FIELD_LINE)
                    .child(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(18.))
                            .text_color(theme::MUTED),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.find).id("find").appearance(false)),
                    ),
            )
    }

    fn render_empty(&self) -> impl IntoElement {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .child("Drop files or folders here")
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle_text: SharedString = if self.log_open {
            "Hide log".into()
        } else {
            self.log.last()
        };
        let mini = self.running() && !self.log_open;
        let chevron = if self.log_open {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-up.svg"
        };
        let button = match self.mode {
            Mode::Ready if self.selection.files > 0 => {
                let label = match self.selected.len() {
                    1 => format!("Delete {}", self.selected_names()),
                    n => format!("Delete {}", format::plural(n as u64, "preset")),
                };
                let view = cx.entity();
                Some(ShimmerButton::new(
                    label,
                    self.light,
                    move |_, window, cx| {
                        view.update(cx, |this, cx| this.start_run(window, cx));
                    },
                ))
            }
            Mode::Running(_) => {
                let view = cx.entity();
                Some(ShimmerButton::new("Stop", self.light, move |_, _, cx| {
                    view.update(cx, |this, cx| this.stop_run(cx));
                }))
            }
            _ => None,
        };

        div()
            .flex_none()
            .min_h(theme::FOOTER_HEIGHT)
            .flex()
            .items_center()
            .gap(px(24.))
            .px(px(28.))
            .py(px(14.))
            .bg(theme::CHROME)
            .border_t_1()
            .border_color(theme::HAIRLINE)
            .child(
                ghost("log-toggle", cx)
                    .flex_1()
                    .min_w_0()
                    .h_auto()
                    .min_h(px(44.))
                    .justify_start()
                    .px_0()
                    .accessibility_label(if self.log_open {
                        "Hide log"
                    } else {
                        "Show log"
                    })
                    .aria_expanded(self.log_open)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .text_size(px(14.))
                            .child(Icon::empty().path(chevron).size(px(14.)))
                            .map(|this| {
                                if mini {
                                    this.child(self.render_mini_log())
                                } else {
                                    this.child(div().min_w_0().truncate().child(toggle_text))
                                }
                            }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = !this.log_open;
                        this.log_scroll.scroll_to_bottom();
                        cx.notify();
                    })),
            )
            .children(button)
    }

    fn render_files(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.selection.items.is_empty();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_head(short, cx))
            .map(|this| {
                if empty {
                    this.child(self.render_empty())
                } else {
                    this.child(self.render_map(short, cx))
                        .child(self.render_filter_bar(cx))
                        .child(self.render_list(cx))
                }
            })
    }
}

impl Render for Shredder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let short = window.viewport_size().height < theme::SHORT_WINDOW;
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .map(|this| match self.page {
                Page::Files => this
                    .child(self.render_files(short, cx))
                    .when(self.log_open, |this| {
                        this.child(self.render_terminal(if short { 170. } else { 250. }, cx))
                    })
                    .child(self.render_footer(cx)),
                // The settings themselves come in a later stage.
                Page::Settings => this.child(
                    div()
                        .px(px(28.))
                        .pt(px(24.))
                        .text_size(px(46.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Settings"),
                ),
            });

        div()
            .id("root")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::BLACK)
            .text_color(theme::TEXT)
            .line_height(gpui_kit::relative(1.3))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.pointer_moved(event.position, window, cx);
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.add_paths(paths.paths(), cx);
            }))
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(short, cx))
                    .child(main),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{px, size, Bounds, TestAppContext, WindowBounds, WindowOptions};

    use super::*;

    #[gpui_kit::test]
    async fn typing_in_find_narrows_the_list(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::apply(cx);
        });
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
                    cx.new(|cx| Shredder::new(window, cx))
                })
            })
            .await
            .expect("open test window");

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
            assert_eq!(
                view.selection.item(&view.presets, i).name,
                "Court documents"
            );
        });
    }
}
