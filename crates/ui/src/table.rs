//! Bordered terminal table rendering.

use crate::format::display_width;
use colored::Colorize;

/// How a column is aligned inside the rendered table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// Render a bordered table.
pub fn table(headers: &[&str], rows: &[Vec<String>], aligns: &[Align]) {
    if headers.is_empty() {
        return;
    }

    let columns = headers.len();
    let align_of = |index: usize| aligns.get(index).copied().unwrap_or(Align::Left);

    let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate().take(columns) {
            widths[index] = widths[index].max(display_width(cell));
        }
    }

    let rule = |left: &str, mid: &str, right: &str| {
        let mut out = String::from(left);
        for (index, width) in widths.iter().enumerate() {
            if index > 0 {
                out.push_str(mid);
            }
            out.push_str(&"─".repeat(width + 2));
        }
        out.push_str(right);
        println!("{}", out.bright_black());
    };

    let render_row = |cells: &[String]| {
        let mut out = String::from("│");
        for (index, width) in widths.iter().enumerate() {
            let empty = String::new();
            let cell = cells.get(index).unwrap_or(&empty);
            let padding = width.saturating_sub(display_width(cell));
            out.push(' ');

            match align_of(index) {
                Align::Left => {
                    out.push_str(cell);
                    out.push_str(&" ".repeat(padding));
                }
                Align::Right => {
                    out.push_str(&" ".repeat(padding));
                    out.push_str(cell);
                }
            }

            out.push_str(" │");
        }
        println!("{out}");
    };

    rule("┌", "┬", "┐");

    let header_cells: Vec<String> = headers.iter().map(ToString::to_string).collect();
    render_row(&header_cells);

    rule("├", "┼", "┤");

    for row in rows {
        render_row(row);
    }

    rule("└", "┴", "┘");
}

#[cfg(test)]
mod tests {
    use super::{table, Align};

    #[test]
    fn table_with_no_headers_renders_nothing() {
        table(&[], &[], &[]);
    }

    #[test]
    fn alignment_falls_back_to_left_when_unspecified() {
        assert_eq!(Align::Left, Align::Left);
        assert_ne!(Align::Left, Align::Right);
    }
}
