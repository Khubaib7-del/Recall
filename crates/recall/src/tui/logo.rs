//! The Recall rope mark drawn with terminal glyphs.
//!
//! The brand logo is an infinity-shaped rope. In a terminal we approximate it
//! with box-drawing characters and a left-to-right Peach -> Iris gradient.
//! The art must stay recognizable in monochrome, so the shape never depends
//! on color alone.

use crate::tui::theme::Theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

const ROPE: [&str; 5] = [
    r"  ╭────╮   ╭────╮  ",
    r" ╭╯     ╰─┬─╯     ╰╮ ",
    r" │        ╳        │ ",
    r" ╰╮     ╭─┴─╮     ╭╯ ",
    r"  ╰────╯   ╰────╯  ",
];

/// Blend the left loop color toward the right loop color across `width`
/// columns; discrete steps keep it cheap and deterministic.
fn gradient(theme: &Theme, column: usize, width: usize) -> ratatui::style::Color {
    if theme.limited {
        return if column < width / 2 {
            theme.peach
        } else {
            theme.iris
        };
    }
    let (left, right) = match (theme.peach, theme.iris) {
        (ratatui::style::Color::Rgb(lr, lg, lb), ratatui::style::Color::Rgb(rr, rg, rb)) => {
            ((lr, lg, lb), (rr, rg, rb))
        }
        _ => return theme.peach,
    };
    let steps = 8u32;
    let step = ((column as u32 * steps) / width.max(1) as u32).min(steps);
    let mix = |a: u8, b: u8| ((u32::from(a) * (steps - step) + u32::from(b) * step) / steps) as u8;
    ratatui::style::Color::Rgb(
        mix(left.0, right.0),
        mix(left.1, right.1),
        mix(left.2, right.2),
    )
}

/// The rope mark as styled lines. Each line is `ROPE` colored column by
/// column so the gradient reads as one continuous rope.
pub fn rope_lines(theme: &Theme) -> Vec<Line<'static>> {
    ROPE.iter()
        .map(|row| {
            let width = row.chars().count();
            let spans: Vec<Span<'static>> = row
                .chars()
                .enumerate()
                .map(|(column, glyph)| {
                    Span::styled(
                        glyph.to_string(),
                        Style::default()
                            .fg(gradient(theme, column, width))
                            .add_modifier(Modifier::BOLD),
                    )
                })
                .collect();
            Line::from(spans)
        })
        .collect()
}

/// The wordmark shown next to the mark once the reveal completes.
pub fn wordmark(theme: &Theme) -> Span<'static> {
    Span::styled(
        "Recall",
        Style::default()
            .fg(theme.peach)
            .add_modifier(Modifier::BOLD),
    )
}

/// Compact single-line mark for headers.
pub fn inline_mark(theme: &Theme) -> Span<'static> {
    Span::styled("∞", Style::default().fg(theme.iris))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rope_art_is_rectangular_and_nonempty() {
        let lines = rope_lines(&Theme::graphite());
        assert_eq!(lines.len(), ROPE.len());
        for line in &lines {
            assert!(!line.spans.is_empty());
        }
    }

    #[test]
    fn monochrome_art_uses_no_rgb() {
        let theme = Theme::mono();
        for line in rope_lines(&theme) {
            for span in &line.spans {
                assert_ne!(
                    span.style.fg,
                    Some(ratatui::style::Color::Rgb(0xFF, 0xA1, 0x7E))
                );
                assert_eq!(span.style.fg, Some(ratatui::style::Color::Reset));
            }
        }
    }

    #[test]
    fn limited_color_art_uses_only_palette_entries() {
        let theme = Theme::limited_color();
        for line in rope_lines(&theme) {
            for span in &line.spans {
                let color = span.style.fg.expect("colored");
                assert!(color == theme.peach || color == theme.iris);
            }
        }
    }

    #[test]
    fn shape_survives_without_color() {
        let joined: String = rope_lines(&Theme::mono())
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains('╳'));
        assert!(joined.contains('╭'));
    }
}
