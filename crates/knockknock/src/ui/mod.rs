//! The GPUI interface. It shows state and reports what the user asked for; it
//! holds no safety rule and never names the deletion engine.

mod add_panel;
pub mod app;
mod button;
mod check;
mod commands;
mod confirm;
mod content;
mod deleting;
mod edit;
mod elevate;
mod empty;
mod filter_bar;
mod find;
mod footer;
mod format;
mod gate;
mod head;
mod list;
mod log;
#[allow(dead_code)] // the next change uses it
mod log_book;
mod map;
mod map_view;
mod modal;
mod model;
mod notice;
mod pin_entry;
#[cfg_attr(not(test), allow(dead_code))] // wired by later map/list/log tasks
mod progress;
mod rename;
mod report;
mod run;
mod segmented;
pub mod session;
mod settings_page;
pub(super) mod shell;
mod shimmer;
mod sidebar;
mod stop_dialog;
pub mod theme;
mod title_bar;
mod work;

#[cfg(feature = "driver")]
pub mod self_check;
#[cfg(feature = "driver")]
mod sim_run;
