//! emo's window (docs/window.md), drawn with Direct2D and DirectWrite.

mod access;
mod app;
mod dialogs;
mod drop;
mod log;
pub mod paint;
mod view;
mod window;

pub use view::Colors;
pub use window::{colors, dark_title_bar, run};
