//! The window's one view. It owns what is on screen; the list, the log and the
//! title bar draw their parts in their own modules.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, px, Context, Entity, ExternalPaths, FontWeight, IntoElement, MouseMoveEvent,
    Pixels, Point, Render, ScrollStrategy, SharedString, Subscription, UniformListScrollHandle,
    Window,
};

use super::list::{rows, Filter, Row, Selection};
use super::log::Log;
use super::map_view::MapCache;
use super::shimmer::Light;
use super::theme;
use crate::fake::{self, Preset};
use crate::system;

pub use super::run::Mode;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Files,
    Settings,
}

pub struct Shredder {
    pub(super) page: Page,
    pub(super) presets: Vec<Preset>,
    /// Indexes of the checked presets, in order. Never empty while presets exist.
    pub(super) selected: Vec<usize>,
    /// Presets whose parts show in the sidebar.
    pub(super) unfolded: Vec<usize>,
    pub(super) selection: Rc<Selection>,
    /// Grows with every new selection, to invalidate the map's layout.
    pub(super) version: u64,
    pub(super) filter: Filter,
    pub(super) rows: Vec<Row>,
    pub(super) hovered: Option<usize>,
    pub(super) hovered_panel: Option<usize>,
    pub(super) mode: Mode,
    /// Drives the running file's animation.
    pub(super) clock: f64,
    pub(super) log: Log,
    pub(super) log_open: bool,
    pub(super) light: Light,
    pub(super) pointer: Option<Point<Pixels>>,
    pub(super) map: Rc<RefCell<Option<MapCache>>>,
    pub(super) list_scroll: UniformListScrollHandle,
    pub(super) log_scroll: UniformListScrollHandle,
    pub(super) find: Entity<InputState>,
    pub(super) frame_requested: bool,
    pub(super) reduce_motion: bool,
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
    pub(super) fn reselect(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn running(&self) -> bool {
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

    pub(super) fn selected_names(&self) -> String {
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
