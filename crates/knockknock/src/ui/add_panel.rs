//! The panel that adds to a preset, or makes a new one: files and folders,
//! browser profiles, the Trash and the clipboard.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::mpsc::channel;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::Icon;
use gpui_kit::{
    div, prelude::*, px, svg, uniform_list, AnyElement, Context, Entity, FontWeight, IntoElement,
    Role, SharedString, Subscription, Task, UniformListScrollHandle, Window,
};

use super::app::Shredder;
use super::button::{framed, rim, solid};
use super::check::ShimmerCheck;
use super::edit::{Dest, UNNAMED};
use super::format;
use super::list::icon_path;
use super::modal::{name_field, name_input, Modal};
use super::model::{key, reason_text, trash_name, Entry, Kind, Scans};
use super::theme;
use super::work::POLL;
use crate::core::computer::Running;
use crate::core::scan::{Event, Scanner, State};
use crate::core::vault::{Item, PresetId};

const CHOICE_HEIGHT: f32 = 46.;

/// What the panel adds to.
pub enum Target {
    /// A preset that is made only when "Create" is pressed; until then nothing
    /// is stored.
    New {
        name: Entity<InputState>,
        error: Option<&'static str>,
        chosen: Vec<Item>,
    },
    /// `None` until something is added where there is no preset.
    Preset(Option<PresetId>),
}

pub struct AddPanel {
    serial: u64,
    pub target: Target,
    /// Files and folders picked while the panel is open.
    added: Vec<Item>,
    /// Why something was not added, in one line.
    pub notice: Option<SharedString>,
    scroll: UniformListScrollHandle,
    /// Its own, so that counting what can be chosen does not stop the count of
    /// the list.
    scanner: Scanner,
    counting: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl AddPanel {
    fn new(serial: u64, target: Target, subscriptions: Vec<Subscription>) -> Self {
        Self {
            serial,
            target,
            added: Vec::new(),
            notice: None,
            scroll: UniformListScrollHandle::new(),
            scanner: Scanner::default(),
            counting: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn dest(&self) -> Dest {
        match &self.target {
            Target::New { .. } => Dest::Draft(self.serial),
            Target::Preset(Some(id)) => Dest::Preset(id.clone()),
            Target::Preset(None) => Dest::Untitled,
        }
    }

    /// Whether paths looked at for `dest` are this panel's.
    pub fn takes(&self, dest: &Dest) -> bool {
        self.dest() == *dest
    }

    pub fn name_field(&self) -> Option<Entity<InputState>> {
        match &self.target {
            Target::New { name, .. } => Some(name.clone()),
            Target::Preset(_) => None,
        }
    }

    /// Shows what was picked and, for a new preset, chooses it.
    pub fn picked(&mut self, items: &[Item]) {
        let mut listed: HashSet<_> = self.added.iter().map(key).collect();
        for item in items {
            if listed.insert(key(item)) {
                self.added.push(item.clone());
            }
        }
        if let Target::New { chosen, .. } = &mut self.target {
            let mut have: HashSet<_> = chosen.iter().map(key).collect();
            chosen.extend(items.iter().filter(|item| have.insert(key(item))).cloned());
        }
    }

    /// The first addition made the preset that further ones go into.
    pub fn created(&mut self, id: &PresetId) {
        if matches!(self.target, Target::Preset(None)) {
            self.target = Target::Preset(Some(id.clone()));
        }
    }
}

/// Something that can be ticked.
struct Choice {
    item: Item,
    running: Running,
}

/// One line of the panel's list.
enum Line {
    Heading(&'static str),
    /// With its number among the choices.
    Choice(usize, Choice),
}

/// The choices under a heading for each group. What was picked comes first and
/// needs none.
fn lines(choices: Vec<Choice>) -> Vec<Line> {
    let mut lines = Vec::with_capacity(choices.len() + 2);
    let mut group = None;
    for (n, choice) in choices.into_iter().enumerate() {
        let own = match choice.item {
            Item::Path { .. } => None,
            Item::BrowserProfile { .. } => Some("Browsers"),
            Item::RecycleBin | Item::Clipboard => Some("System"),
        };
        if own != group {
            lines.extend(own.map(Line::Heading));
            group = own;
        }
        lines.push(Line::Choice(n, choice));
    }
    lines
}

impl Shredder {
    /// The panel for a new preset.
    pub(super) fn open_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let name = name_input("", window, cx);
        let subscription =
            cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.create(window, cx),
                InputEvent::Change => {
                    if let Some(Modal::Add(AddPanel {
                        target: Target::New { error, .. },
                        ..
                    })) = &mut this.modal
                    {
                        *error = None;
                        cx.notify();
                    }
                }
                _ => {}
            });
        let target = Target::New {
            name,
            error: None,
            chosen: Vec::new(),
        };
        self.open_panel(target, vec![subscription], window, cx);
    }

    /// The panel that adds to the preset shown, if one is.
    pub(super) fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() || self.selected.len() > 1 {
            return;
        }
        let id = self.selected.first().map(|&p| self.presets[p].id.clone());
        self.open_panel(Target::Preset(id), Vec::new(), window, cx);
    }

    fn open_panel(
        &mut self,
        target: Target,
        subscriptions: Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panels += 1;
        let panel = AddPanel::new(self.panels, target, subscriptions);
        self.open_modal(Modal::Add(panel), window, cx);
        self.count_choices(cx);
        // What runs now may not be what ran at the last look.
        self.detect_browsers(cx);
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Add(AddPanel {
            target: Target::New { name, chosen, .. },
            ..
        })) = &self.modal
        else {
            return;
        };
        let (name, chosen) = (name.read(cx).value(), chosen.clone());
        // Counted again: a path may lead to something else by now.
        let keys: Vec<_> = chosen.iter().map(key).collect();
        let created = self.change_presets(cx, |store| {
            let (id, unsaved) = store.create(&name)?;
            let unsaved = if chosen.is_empty() {
                unsaved
            } else {
                store.add(&id, chosen)?
            };
            Ok((id, unsaved))
        });
        match created {
            Ok(id) => {
                for key in &keys {
                    self.scans.forget(key);
                }
                self.close_modal(window, cx);
                self.select_new(&id, cx);
                self.say(format!("Created preset {}", name.trim()), cx);
            }
            Err(refused) => {
                if let Some(Modal::Add(AddPanel {
                    target: Target::New { error, .. },
                    ..
                })) = &mut self.modal
                {
                    *error = Some(refused.text());
                }
                cx.notify();
            }
        }
    }

    /// The items that can be ticked: what was picked, every browser profile, the
    /// Trash and the clipboard.
    fn choices(&self, panel: &AddPanel) -> Vec<Choice> {
        let plain = |item: Item| Choice {
            item,
            running: Running::Closed,
        };
        let mut choices: Vec<Choice> = panel.added.iter().cloned().map(plain).collect();
        for browser in self.browsers.iter().flatten() {
            choices.extend(browser.profiles.iter().map(|profile| Choice {
                item: Item::BrowserProfile {
                    browser_id: browser.id.clone(),
                    profile_path: profile.path.to_string_lossy().into_owned(),
                },
                running: profile.running,
            }));
        }
        choices.push(plain(Item::RecycleBin));
        choices.push(plain(Item::Clipboard));
        choices
    }

    /// Counts what can be ticked and has not been counted, off the interface
    /// thread.
    pub(super) fn count_choices(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Add(panel)) = &self.modal else {
            return;
        };
        let items: Vec<Item> = self
            .choices(panel)
            .into_iter()
            .map(|choice| choice.item)
            .filter(|item| !self.scans.done(&key(item)))
            .collect();
        let Some(session) = &self.session else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let (computer, dir) = (session.computer.clone(), session.dir.clone());
        let places = cx.background_spawn(async move { computer.places(&dir) });
        let counting = cx.spawn(async move |this, cx| {
            let Ok(places) = places.await else {
                return;
            };
            let keys: Vec<_> = items.iter().map(key).collect();
            let (sender, updates) = channel();
            let started = this.update(cx, |this, _| match &mut this.modal {
                Some(Modal::Add(panel)) => {
                    panel.scanner.start(items, places, move |update| {
                        // The receiver goes with the panel.
                        let _ = sender.send(update);
                    });
                    true
                }
                _ => false,
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            loop {
                cx.background_executor().timer(POLL).await;
                let mut finished = false;
                let alive = this.update(cx, |this, cx| {
                    for update in updates.try_iter() {
                        match update.event {
                            Event::Item {
                                index,
                                result,
                                done,
                            } => {
                                if this.scans.put(keys[index].clone(), result, done) {
                                    cx.notify();
                                }
                            }
                            Event::Finished { .. } => finished = true,
                        }
                    }
                });
                if alive.is_err() || finished {
                    return;
                }
            }
        });
        if let Some(Modal::Add(panel)) = &mut self.modal {
            panel.counting = Some(counting);
        }
    }

    fn chosen(&self, panel: &AddPanel, item: &Item) -> bool {
        let wanted = key(item);
        match &panel.target {
            Target::New { chosen, .. } => chosen.iter().any(|item| key(item) == wanted),
            Target::Preset(id) => self
                .presets
                .iter()
                .find(|preset| Some(&preset.id) == id.as_ref())
                .is_some_and(|preset| preset.keys.contains(&wanted)),
        }
    }

    /// Ticks or unticks an item.
    pub(super) fn choose(&mut self, item: Item, name: &str, cx: &mut Context<Self>) {
        let Some(Modal::Add(panel)) = &self.modal else {
            return;
        };
        let (ticked, dest) = (self.chosen(panel, &item), panel.dest());
        let wanted = key(&item);
        if !ticked {
            // A path is looked at again: it may be another thing by now.
            if let Item::Path { path, .. } = &item {
                self.add_paths(&[path.into()], dest, cx);
                return;
            }
        }
        match dest {
            Dest::Draft(_) => {
                if let Some(Modal::Add(AddPanel {
                    target: Target::New { chosen, .. },
                    ..
                })) = &mut self.modal
                {
                    if ticked {
                        chosen.retain(|item| key(item) != wanted);
                    } else {
                        chosen.push(item);
                    }
                }
                cx.notify();
            }
            Dest::Preset(id) if ticked => {
                let stored =
                    self.presets
                        .iter()
                        .find(|preset| preset.id == id)
                        .and_then(|preset| {
                            let at = preset.keys.iter().position(|key| *key == wanted)?;
                            Some(preset.items[at].clone())
                        });
                if let Some(stored) = stored {
                    self.take_out(&id, stored, name, cx);
                }
            }
            Dest::Preset(id) => {
                if let Err(refused) = self.change_presets(cx, |store| {
                    store.add(&id, vec![item]).map(|unsaved| ((), unsaved))
                }) {
                    self.tell(refused.text(), cx);
                }
            }
            Dest::Untitled => {
                if let Err(refused) = self.add_to_unnamed(vec![item], cx) {
                    self.tell(refused.text(), cx);
                }
            }
        }
    }

    pub(super) fn panel_title(&self, panel: &AddPanel) -> SharedString {
        match &panel.target {
            Target::New { .. } => "New preset".into(),
            Target::Preset(id) => {
                let name = self
                    .presets
                    .iter()
                    .find(|preset| Some(&preset.id) == id.as_ref())
                    .map_or(UNNAMED, |preset| &preset.name);
                format!("Add to {name}").into()
            }
        }
    }

    pub(super) fn render_add_panel(
        &self,
        panel: &AddPanel,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let new = matches!(panel.target, Target::New { .. });
        let count = lines(self.choices(panel)).len();
        let pick = |id: &'static str, label: &'static str, icon: &'static str, folders: bool| {
            let button = framed(id, cx)
                .w_full()
                .h(px(52.))
                .accessibility_label(label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .text_size(px(16.))
                        .child(Icon::empty().path(icon).size(px(18.)))
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(Modal::Add(panel)) = &this.modal else {
                        return;
                    };
                    let dest = panel.dest();
                    this.pick(folders, dest, cx);
                }));
            div()
                .relative()
                .flex_1()
                .child(button)
                .child(rim(8., 1.5, self.light, 1.))
        };
        let buttons = div()
            .flex_none()
            .flex()
            .gap(px(10.))
            .child(pick("add-files", "Files", "icons/file.svg", false))
            .child(pick("add-folder", "Folder", "icons/folder.svg", true));

        div()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mb(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(29.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.panel_title(panel)),
                    )
                    .when(new, |this| {
                        this.child(
                            framed("cancel-new", cx)
                                .px(px(16.))
                                .accessibility_label("Cancel")
                                .child("Cancel")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.close_modal(window, cx)),
                                ),
                        )
                        .child(
                            solid("create", "Create", cx).on_click(
                                cx.listener(|this, _, window, cx| this.create(window, cx)),
                            ),
                        )
                    })
                    .when(!new, |this| {
                        this.child(solid("done", "Done", cx).on_click(
                            cx.listener(|this, _, window, cx| this.close_modal(window, cx)),
                        ))
                    }),
            )
            .map(|this| match &panel.target {
                Target::New { name, error, .. } => this.child(name_field(name, *error, window, cx)),
                Target::Preset(_) => this,
            })
            .child(buttons)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(14.))
                    .text_color(theme::MUTED)
                    .child(div().flex_1().h(px(1.)).bg(theme::HAIRLINE))
                    .child("or drop them anywhere")
                    .child(div().flex_1().h(px(1.)).bg(theme::HAIRLINE)),
            )
            .when_some(panel.notice.clone(), |this, notice| {
                this.child(
                    div()
                        .id("panel-notice")
                        .role(Role::Alert)
                        .aria_label(notice.clone())
                        .flex_none()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::SOFT)
                        .child(notice),
                )
            })
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .h(px(count as f32 * CHOICE_HEIGHT))
                    .child(
                        uniform_list(
                            "choices",
                            count,
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                this.render_choices(range, cx)
                            }),
                        )
                        .track_scroll(&panel.scroll)
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&panel.scroll)),
            )
            .when(self.memory_only(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(theme::HAIRLINE)
                        .text_size(px(14.))
                        .text_color(theme::MUTED)
                        .child("Without a PIN, presets are gone when you close the app"),
                )
            })
            .into_any_element()
    }

    fn render_choices(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(Modal::Add(panel)) = &self.modal else {
            return Vec::new();
        };
        let lines = lines(self.choices(panel));
        let several: HashSet<String> = self
            .browsers
            .iter()
            .flatten()
            .filter(|browser| browser.profiles.len() > 1)
            .map(|browser| browser.id.clone())
            .collect();
        range
            .filter_map(|at| lines.get(at))
            .map(|line| {
                let (n, choice) = match line {
                    Line::Heading(text) => return render_heading(text),
                    Line::Choice(n, choice) => (*n, choice),
                };
                let entry = Entry::new(0, 0, &choice.item, &several, None);
                let name = if entry.kind == Kind::Bin {
                    trash_name().to_owned()
                } else {
                    entry.name.clone()
                };
                let state = match choice.running {
                    Running::Closed => "",
                    Running::Open => "Open now",
                    Running::Unknown => "May be open",
                };
                let size = size_text(&self.scans, &choice.item);
                let ticked = self.chosen(panel, &choice.item);
                let label = [&name, state, &size]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                let view = cx.entity();
                let (item, called) = (choice.item.clone(), name.clone());
                div()
                    .w_full()
                    .h(px(CHOICE_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .border_t_1()
                    .border_color(theme::HAIRLINE)
                    // The box is 10 px inside its clickable area.
                    .child(
                        div().flex_none().mx(px(-10.)).child(
                            ShimmerCheck::new(
                                ("choice", n),
                                label,
                                ticked,
                                self.light,
                                move |_, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.choose(item.clone(), &called, cx)
                                    })
                                },
                            )
                            .height(px(CHOICE_HEIGHT - 1.)),
                        ),
                    )
                    .child(
                        svg()
                            .flex_none()
                            .size(px(20.))
                            .path(icon_path(entry.kind))
                            .text_color(theme::SOFT),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(14.))
                            .text_color(theme::SOFT)
                            .child(state),
                    )
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(62.))
                            .flex()
                            .justify_end()
                            .text_size(px(14.))
                            .text_color(theme::MUTED)
                            .child(size),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

fn render_heading(text: &'static str) -> AnyElement {
    div()
        .w_full()
        .h(px(CHOICE_HEIGHT))
        .flex()
        .items_end()
        .pb(px(8.))
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::MUTED)
        .child(text)
        .into_any_element()
}

/// The size once counted, or why there is none.
fn size_text(scans: &Scans, item: &Item) -> String {
    // What it holds is never measured.
    if *item == Item::Clipboard {
        return String::new();
    }
    let key = key(item);
    let Some(result) = scans.get(&key).filter(|_| scans.done(&key)) else {
        return String::new();
    };
    match result.state {
        State::Found | State::Partial => format::size(result.tally.bytes),
        State::Missing => "Not found".to_owned(),
        State::Refused(reason) => reason_text(reason).to_owned(),
    }
}
