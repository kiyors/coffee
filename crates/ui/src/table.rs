//! Bordered terminal table rendering.

use crate::format::display_width;
use crate::style::Palette;

/// How a column is aligned inside the rendered table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// Render a bordered table, auto-detecting stdout color support.
pub fn table(headers: &[&str], rows: &[Vec<String>], aligns: &[Align]) {
    table_styled(headers, rows, aligns, Palette::stdout(false));
}

/// Render a bordered table using an explicit [`Palette`].
pub fn table_styled(headers: &[&str], rows: &[Vec<String>], aligns: &[Align], pal: Palette) {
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
        println!("{}", pal.dim(&out));
    };

    let render_row = |cells: &[String], is_header: bool| {
        let sep = pal.dim("│");
        let mut out = sep.clone();
        for (index, width) in widths.iter().enumerate() {
            let empty = String::new();
            let cell = cells.get(index).unwrap_or(&empty);
            let padding = width.saturating_sub(display_width(cell));
            let rendered = if is_header {
                pal.bold(cell)
            } else {
                cell.clone()
            };
            out.push(' ');

            match align_of(index) {
                Align::Left => {
                    out.push_str(&rendered);
                    out.push_str(&" ".repeat(padding));
                }
                Align::Right => {
                    out.push_str(&" ".repeat(padding));
                    out.push_str(&rendered);
                }
            }

            out.push(' ');
            out.push_str(&sep);
        }
        println!("{out}");
    };

    rule("┌", "┬", "┐");

    let header_cells: Vec<String> = headers.iter().map(ToString::to_string).collect();
    render_row(&header_cells, true);

    rule("├", "┼", "┤");

    for row in rows {
        render_row(row, false);
    }

    rule("└", "┴", "┘");
}

#[cfg(test)]
mod tests;
