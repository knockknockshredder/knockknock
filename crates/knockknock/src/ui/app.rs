//! The window's one view. It owns what is on screen; the list, the log and the
//! title bar draw their parts in their own modules.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, px, Context, Entity, ExternalPaths, FocusHandle, FontWeight, IntoElement,
    MouseMoveEvent, Pixels, Point, Render, ScrollStrategy, SharedString, Subscription, Task,
    UniformListScrollHandle, Window,
};

use super::content::{Listings, Names};
use super::deleting::Deletion;
use super::gate::StartScreen;
use super::list::{rows, Filter, Row};
use super::log_book::LogBook;
use super::map_view::MapCache;
use super::modal::Modal;
use super::model::{Key, Scans, Selection, Shown};
use super::session::{Failure, Gate, Session};
use super::shimmer::Light;
use super::theme;
use crate::core::computer::Browser;
use crate::core::settings::PathDisplay;
use crate::system;

pub use super::run::Mode;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Files,
    Settings,
}

pub struct Shredder {
    pub(super) gate: Gate,
    pub(super) session: Option<Session>,
    /// The fields of the screen shown before the presets are open.
    pub(super) start: StartScreen,
    pub(super) page: Page,
    pub(super) presets: Vec<Shown>,
    /// What has been counted, by item.
    pub(super) scans: Scans,
    /// The count under way; dropping it stops listening.
    pub(super) counting: Option<Task<()>>,
    /// Keys that items of any preset stand for; see [`Shown::holders`].
    pub(super) holders: HashSet<Key>,
    /// Indexes of the checked presets, in order. Never empty while presets exist.
    pub(super) selected: Vec<usize>,
    /// Presets whose parts show in the sidebar.
    pub(super) unfolded: Vec<usize>,
    pub(super) selection: Arc<Selection>,
    /// Grows with every change of the selection, to invalidate the map's layout.
    pub(super) version: u64,
    /// Grows when the rows stand for other items, so that a listing that
    /// arrives late is dropped.
    pub(super) generation: u64,
    pub(super) listings: Listings,
    /// Names of the Trash rows that have been on screen.
    pub(super) names: Names,
    /// What the last look found; `None` before the first.
    pub(super) browsers: Option<Vec<Browser>>,
    pub(super) modal: Option<Modal>,
    pub(super) modal_focus: FocusHandle,
    /// Where the keyboard was before the dialog opened.
    pub(super) return_focus: Option<FocusHandle>,
    /// Counts the panels, to tell a late answer for a closed one.
    pub(super) panels: u64,
    /// One short line about what was not done.
    pub(super) notice: Option<SharedString>,
    /// The last change is only in memory because writing it failed.
    pub(super) save_failed: bool,
    pub(super) filter: Filter,
    pub(super) rows: Vec<Row>,
    pub(super) hovered: Option<usize>,
    pub(super) hovered_panel: Option<usize>,
    /// The simulated run of the frame measurements.
    pub(super) mode: Mode,
    /// A real run, and its result until it is closed.
    pub(super) deletion: Option<Deletion>,
    /// The list follows the item being worked on until the user moves it.
    pub(super) follow_deletion: bool,
    /// The item the list last scrolled to during a real run.
    pub(super) followed_item: Option<usize>,
    /// Drives the running file's animation.
    #[cfg_attr(not(feature = "driver"), allow(dead_code))]
    pub(super) clock: f64,
    pub(super) log: LogBook,
    pub(super) log_open: bool,
    pub(super) path_display: PathDisplay,
    #[allow(dead_code)] // settings page will set it; clear reads stored value
    pub(super) auto_clear_log: bool,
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
    /// `start` is the core of this copy of the app, or why there is none.
    pub fn new(
        start: Result<Session, Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        let subscriptions = vec![
            cx.subscribe(&find, |this, find, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter.query = find.read(cx).value().trim().to_lowercase();
                    this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                    this.follow_deletion = false;
                    this.rebuild_rows(cx);
                }
            }),
            // The system's motion setting can change while the app is open.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.follow_motion_setting(cx);
                    // A browser may have been opened or closed meanwhile.
                    if this.gate == Gate::Open {
                        this.detect_browsers(cx);
                    }
                }
            }),
        ];
        let (gate, session) = match start {
            Ok(session) => (Gate::Opening, Some(session)),
            Err(failure) => (Gate::Failed(failure), None),
        };
        let (path_display, auto_clear_log) = session
            .as_ref()
            .map(|s| {
                let store = crate::core::settings::SettingsStore::load(s.dir.clone());
                let st = store.settings();
                (st.path_display, st.auto_clear_log)
            })
            .unwrap_or_default();
        let mut this = Self {
            gate,
            session,
            start: StartScreen::default(),
            page: Page::Files,
            presets: Vec::new(),
            scans: Scans::default(),
            counting: None,
            holders: HashSet::new(),
            selected: Vec::new(),
            unfolded: Vec::new(),
            selection: Arc::default(),
            version: 0,
            generation: 0,
            listings: Listings::new(),
            names: Names::new(),
            browsers: None,
            modal: None,
            modal_focus: cx.focus_handle(),
            return_focus: None,
            panels: 0,
            notice: None,
            save_failed: false,
            filter: Filter::default(),
            rows: Vec::new(),
            hovered: None,
            hovered_panel: None,
            mode: Mode::Ready,
            deletion: None,
            follow_deletion: false,
            followed_item: None,
            clock: 0.,
            log: LogBook::new(),
            log_open: false,
            path_display,
            auto_clear_log,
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
        this.log.say("Counting files");
        this.follow_motion_setting(cx);
        this.begin(window, cx);
        this
    }

    fn follow_motion_setting(&mut self, cx: &mut Context<Self>) {
        self.reduce_motion = system::reduce_motion();
        cx.set_reduce_motion(self.reduce_motion);
    }

    pub(super) fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        self.rows = rows(&self.selection, &self.filter, &self.listings);
        cx.notify();
    }

    pub(super) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        // The title bar stays usable over a dialog. A review nobody sees is
        // dropped. A start the core has not answered keeps its dialog, which
        // is where the answer is shown.
        match self.confirm() {
            Some(confirm) if confirm.starting => {}
            confirm => {
                if let (Some(_), Some(session)) = (confirm, &self.session) {
                    session.reviews.discard();
                }
                self.modal = None;
            }
        }
        cx.notify();
    }

    pub(super) fn running(&self) -> bool {
        matches!(self.mode, Mode::Running(_)) || self.deleting()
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

    fn render_files(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.selection.entries.is_empty();
        let stop_line = self
            .shown_deletion()
            .filter(|d| d.running())
            .map(|deletion| self.render_stop_line(deletion));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_head(short, cx))
            .children(stop_line)
            .map(|this| {
                if empty {
                    this.child(self.render_empty(cx))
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
        let root = div()
            .id("root")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::BLACK)
            .relative()
            .text_color(theme::TEXT)
            .line_height(gpui_kit::relative(1.3));
        if self.gate != Gate::Open {
            // The main button shimmers here too.
            return root
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                    this.pointer_moved(event.position, window, cx);
                }))
                .child(self.render_title_bar(cx))
                .child(self.render_gate(window, cx));
        }
        let short = window.viewport_size().height < theme::SHORT_WINDOW;
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .map(|this| match self.page {
                // A finished run keeps its result list until closed.
                _ if self.shown_deletion().is_some_and(|d| d.running()) => this
                    .child(self.render_files(short, cx))
                    .when(self.log_open, |this| {
                        this.child(self.render_terminal(if short { 170. } else { 250. }, cx))
                    })
                    .child(self.render_notices(cx))
                    .child(self.render_footer(cx)),
                _ if self.shown_deletion().is_some() => this
                    .children(
                        self.shown_deletion()
                            .map(|deletion| self.render_deletion(deletion, cx)),
                    )
                    .when(self.log_open, |this| {
                        this.child(self.render_terminal(if short { 170. } else { 250. }, cx))
                    })
                    .child(self.render_footer(cx)),
                Page::Files => this
                    .child(self.render_files(short, cx))
                    .when(self.log_open, |this| {
                        this.child(self.render_terminal(if short { 170. } else { 250. }, cx))
                    })
                    .child(self.render_notices(cx))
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

        root.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            this.pointer_moved(event.position, window, cx);
        }))
        .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
            this.dropped(paths.paths(), cx);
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
        .children(self.render_modal(window, cx))
    }
}
