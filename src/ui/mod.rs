//! emo's window (docs/window.md), drawn with Direct2D and DirectWrite.

mod access;
mod app;
mod colors;
mod covered;
mod dialogs;
mod drop;
mod gpu;
pub mod guy;
mod log;
pub mod paint;
mod stage;
mod ticker;
mod view;
mod window;

pub use colors::Colors;
pub use log::{on as under_test, second_monitor, spot};
pub use window::{run, title_bar};
