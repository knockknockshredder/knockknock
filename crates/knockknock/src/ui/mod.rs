//! The GPUI interface. It shows state and reports what the user asked for; it
//! holds no safety rule and never names the deletion engine.

pub mod app;
mod button;
mod check;
mod commands;
mod filter_bar;
mod footer;
mod format;
mod head;
mod list;
mod log;
mod map;
mod map_view;
mod run;
mod shimmer;
mod sidebar;
pub mod theme;
mod title_bar;

#[cfg(feature = "driver")]
pub mod self_check;
