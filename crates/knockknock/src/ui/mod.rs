//! The GPUI interface. It shows state and reports what the user asked for; it
//! holds no safety rule and never names the deletion engine.

pub mod app;
mod button;
mod check;
mod format;
mod list;
mod log;
mod map;
mod shimmer;
pub mod theme;
mod title_bar;

#[cfg(feature = "driver")]
pub mod self_check;
