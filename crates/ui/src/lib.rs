//! Shared terminal output helpers.
//!
//! Two entry points cover every output line a subcommand needs: [`Printer`],
//! which is quiet-aware, and [`table`] for bordered columns.

pub mod format;
#[cfg(feature = "live")]
pub mod live;
pub mod printer;
pub mod progress;
pub mod report;
pub mod style;
pub mod table;
pub mod text;

pub use colored::{self, Colorize};
pub use format::{human_bytes, strip_ansi};
pub use printer::Printer;
pub use style::{color_enabled, glyph, ColorStream, Palette};
pub use table::{table, table_styled, Align};
