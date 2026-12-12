//! Silk identity renderer.
//!
//! The mark is derived from the approved SVG artwork (see
//! `scripts/generate-silk-data.ps1`): the template in [`crate::tui::silk_data`]
//! is a precomputed half-block raster, so the runtime needs no image or SVG
//! dependency. Three rendering levels are supported:
//!
//! 1. truecolor half blocks (broadly compatible);
//! 2. reduced color (nearest ANSI-16 approximation);
//! 3. monochrome, using block glyph density so the shape survives without color.
//!
//! Native graphics protocols (Sixel/Kitty) are deliberately not implemented:
//! they would need a much heavier dependency for a launch mark, and no
//! terminal query is performed unless such a mode exists.

use crate::tui::silk_data;
use crate::tui::theme::Theme;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsLevel {
    Truecolor,
    Reduced,
    Mono,
}

impl GraphicsLevel {
    /// `RECALL_GRAPHICS=auto|truecolor|limited|mono|none`, with `NO_COLOR`
    /// forcing monochrome. `none` renders nothing.
    pub fn from_values(
        requested: Option<&str>,
        no_color: bool,
        theme_limited: bool,
    ) -> Option<Self> {
        if no_color {
            return Some(GraphicsLevel::Mono);
        }
        match requested {
            Some("truecolor") => Some(GraphicsLevel::Truecolor),
            Some("limited") => Some(GraphicsLevel::Reduced),
            Some("mono") => Some(GraphicsLevel::Mono),
            Some("none") => None,
            _ if theme_limited => Some(GraphicsLevel::Reduced),
            _ => Some(GraphicsLevel::Truecolor),
        }
    }

    pub fn from_env(theme: &Theme) -> Option<Self> {
        Self::from_values(
            std::env::var("RECALL_GRAPHICS").ok().as_deref(),
            std::env::var_os("NO_COLOR").is_some(),
            theme.limited,
        )
    }
}

/// The 16 basic ANSI colors as RGB, for the reduced-color approximation.
const ANSI16: [((u8, u8, u8), Color); 16] = [
    ((0, 0, 0), Color::Black),
    ((128, 0, 0), Color::Red),
    ((0, 128, 0), Color::Green),
    ((128, 128, 0), Color::Yellow),
    ((0, 0, 128), Color::Blue),
    ((128, 0, 128), Color::Magenta),
    ((0, 128, 128), Color::Cyan),
    ((192, 192, 192), Color::Gray),
    ((128, 128, 128), Color::DarkGray),
    ((255, 0, 0), Color::LightRed),
    ((0, 255, 0), Color::LightGreen),
    ((255, 255, 0), Color::LightYellow),
    ((0, 0, 255), Color::LightBlue),
    ((255, 0, 255), Color::LightMagenta),
    ((0, 255, 255), Color::LightCyan),
    ((255, 255, 255), Color::White),
];

fn nearest_ansi(rgb: [u8; 3]) -> Color {
    ANSI16
        .iter()
        .min_by_key(|((r, g, b), _)| {
            let dr = i32::from(*r) - i32::from(rgb[0]);
            let dg = i32::from(*g) - i32::from(rgb[1]);
            let db = i32::from(*b) - i32::from(rgb[2]);
            dr * dr + dg * dg + db * db
        })
        .map(|(_, color)| *color)
        .unwrap_or(Color::Reset)
}

fn palette_rgb(index: u8) -> Option<[u8; 3]> {
    if index == silk_data::TRANSPARENT {
        return None;
    }
    silk_data::PALETTE.get(index as usize).copied()
}

/// Brightness multiplier for the travelling silk highlight.
///
/// `phase` is 0..1 along the diagonal of the mark; the bump is smooth and
/// never changes the shape or the over-under crossing.
fn highlight(x: usize, y: usize, width: usize, height: usize, phase: f32) -> f32 {
    if width == 0 || height == 0 {
        return 1.0;
    }
    let along = (x as f32 / width as f32) * 0.75 + (y as f32 / height as f32) * 0.25;
    let mut distance = (along - phase).rem_euclid(1.0);
    if distance > 0.5 {
        distance = 1.0 - distance;
    }
    let sigma = 0.14_f32;
    1.0 + 0.45 * (-(distance * distance) / (2.0 * sigma * sigma)).exp()
}

fn modulate(rgb: [u8; 3], factor: f32) -> [u8; 3] {
    let apply = |channel: u8| ((f32::from(channel) * factor).min(255.0)) as u8;
    [apply(rgb[0]), apply(rgb[1]), apply(rgb[2])]
}

fn mono_glyph(upper: Option<[u8; 3]>, lower: Option<[u8; 3]>) -> &'static str {
    let luminance = |pixel: Option<[u8; 3]>| match pixel {
        Some([r, g, b]) => 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b),
        None => 0.0,
    };
    match (luminance(upper) > 60.0, luminance(lower) > 60.0) {
        (true, true) => "█",
        (true, false) => "▀",
        (false, true) => "▄",
        (false, false) => " ",
    }
}

/// Render a template at `target_width` cells (nearest-neighbor downscale).
///
/// `phase`: `Some(p)` animates the travelling highlight, `None` is static.
pub fn render(
    level: GraphicsLevel,
    upper: &[u8],
    lower: &[u8],
    source_width: usize,
    source_rows: usize,
    target_width: usize,
    phase: Option<f32>,
) -> Vec<Line<'static>> {
    let target_width = target_width.min(source_width).max(1);
    let target_rows = (source_rows * target_width / source_width).max(1);
    let mut lines = Vec::with_capacity(target_rows);
    for row in 0..target_rows {
        let source_row = row * source_rows / target_rows;
        let mut spans = Vec::with_capacity(target_width);
        for column in 0..target_width {
            let source_column = column * source_width / target_width;
            let index = source_row * source_width + source_column;
            let top = palette_rgb(upper[index]);
            let bottom = palette_rgb(lower[index]);
            if top.is_none() && bottom.is_none() {
                spans.push(Span::raw(" "));
                continue;
            }
            let factor = phase
                .map(|phase| highlight(source_column, source_row, source_width, source_rows, phase))
                .unwrap_or(1.0);
            match level {
                GraphicsLevel::Mono => spans.push(Span::raw(mono_glyph(top, bottom))),
                GraphicsLevel::Reduced => {
                    let fg =
                        nearest_ansi(top.map(|rgb| modulate(rgb, factor)).unwrap_or([0, 0, 0]));
                    let bg =
                        nearest_ansi(bottom.map(|rgb| modulate(rgb, factor)).unwrap_or([0, 0, 0]));
                    spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
                }
                GraphicsLevel::Truecolor => {
                    let fg = top
                        .map(|rgb| modulate(rgb, factor))
                        .map(|rgb| Color::Rgb(rgb[0], rgb[1], rgb[2]))
                        .unwrap_or(Color::Reset);
                    let bg = bottom
                        .map(|rgb| modulate(rgb, factor))
                        .map(|rgb| Color::Rgb(rgb[0], rgb[1], rgb[2]))
                        .unwrap_or(Color::Reset);
                    spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
                }
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// Large workspace mark at the requested width.
pub fn large(level: GraphicsLevel, width: usize, phase: Option<f32>) -> Vec<Line<'static>> {
    render(
        level,
        &silk_data::LARGE_UPPER,
        &silk_data::LARGE_LOWER,
        silk_data::LARGE_WIDTH,
        silk_data::LARGE_ROWS,
        width,
        phase,
    )
}

/// Rows the large mark occupies at `width`, independent of the graphics level.
/// Layout uses it to reserve space without rendering.
pub fn large_height(width: usize) -> usize {
    let target_width = width.clamp(1, silk_data::LARGE_WIDTH);
    (silk_data::LARGE_ROWS * target_width / silk_data::LARGE_WIDTH).max(1)
}

/// Small activity mark beside status text.
pub fn small(level: GraphicsLevel, phase: Option<f32>) -> Vec<Line<'static>> {
    render(
        level,
        &silk_data::SMALL_UPPER,
        &silk_data::SMALL_LOWER,
        silk_data::SMALL_WIDTH,
        silk_data::SMALL_ROWS,
        silk_data::SMALL_WIDTH,
        phase,
    )
}

/// One-line compact mark for headers: the infinity glyph in brand color.
pub fn inline_mark(theme: &Theme) -> Span<'static> {
    Span::styled("∞", Style::default().fg(theme.peach))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn template_dimensions_and_palette_are_consistent() {
        assert_eq!(
            silk_data::LARGE_UPPER.len(),
            silk_data::LARGE_WIDTH * silk_data::LARGE_ROWS
        );
        assert_eq!(silk_data::LARGE_LOWER.len(), silk_data::LARGE_UPPER.len());
        let visible = silk_data::LARGE_UPPER
            .iter()
            .chain(silk_data::LARGE_LOWER.iter())
            .filter(|index| **index != silk_data::TRANSPARENT)
            .count();
        assert!(visible > 200, "the mark has real content: {visible}");
        for index in silk_data::LARGE_UPPER
            .iter()
            .chain(silk_data::LARGE_LOWER.iter())
        {
            assert!(
                *index == silk_data::TRANSPARENT || (*index as usize) < silk_data::PALETTE.len()
            );
        }
    }

    #[test]
    fn palette_is_warm_peach_coral_pink() {
        // No blue or purple inside the logo: red dominates each palette entry.
        for [r, g, b] in silk_data::PALETTE {
            assert!(r >= g, "red should dominate: {r},{g},{b}");
            assert!(r >= b, "red should dominate blue: {r},{g},{b}");
        }
    }

    #[test]
    fn truecolor_uses_rgb_and_mono_uses_no_color() {
        let colored = large(GraphicsLevel::Truecolor, 56, None);
        assert!(colored.iter().any(|line| line
            .spans
            .iter()
            .any(|span| matches!(span.style.fg, Some(Color::Rgb(..))))));
        let mono = large(GraphicsLevel::Mono, 56, None);
        assert!(mono
            .iter()
            .all(|line| line.spans.iter().all(|span| span.style.fg.is_none())));
        assert!(text(&mono).contains('█') || text(&mono).contains('▀'));
    }

    #[test]
    fn reduced_uses_indexed_colors_only() {
        let reduced = large(GraphicsLevel::Reduced, 56, None);
        for line in &reduced {
            for span in &line.spans {
                if let Some(color) = span.style.fg {
                    assert!(!matches!(color, Color::Rgb(..)));
                }
            }
        }
    }

    #[test]
    fn downscaling_keeps_the_requested_width() {
        for width in [10usize, 24, 32, 56] {
            let lines = large(GraphicsLevel::Truecolor, width, None);
            for line in &lines {
                assert_eq!(line.spans.len(), width);
            }
        }
    }

    #[test]
    fn animation_changes_frames_without_changing_shape() {
        let a = large(GraphicsLevel::Truecolor, 56, Some(0.0));
        let b = large(GraphicsLevel::Truecolor, 56, Some(0.5));
        assert_ne!(format!("{a:?}"), format!("{b:?}"), "the highlight travels");
        let static_a = large(GraphicsLevel::Truecolor, 56, None);
        let static_b = large(GraphicsLevel::Truecolor, 56, None);
        assert_eq!(
            format!("{static_a:?}"),
            format!("{static_b:?}"),
            "static is deterministic"
        );
        // Shape (non-space cells) is identical across phases.
        let shape = |lines: &[Line<'static>]| text(lines).chars().filter(|c| *c != ' ').count();
        assert_eq!(shape(&a), shape(&b));
    }

    #[test]
    fn animation_frame_cost_is_bounded() {
        // Debug build, deliberately generous bound; the number is printed so
        // the measurement is reportable, never a benchmark claim.
        let frames = 60u32;
        let start = std::time::Instant::now();
        for frame in 0..frames {
            let _ = large(
                GraphicsLevel::Truecolor,
                56,
                Some(frame as f32 / frames as f32),
            );
        }
        let average_us = start.elapsed().as_micros() / u128::from(frames);
        println!("silk large frame average: {average_us} us (debug build)");
        assert!(
            average_us < 25_000,
            "a frame must stay cheap: {average_us} us"
        );
    }

    #[test]
    fn small_mark_is_compact() {
        let lines = small(GraphicsLevel::Truecolor, None);
        assert_eq!(lines.len(), silk_data::SMALL_ROWS);
        assert_eq!(lines[0].spans.len(), silk_data::SMALL_WIDTH);
    }

    #[test]
    fn graphics_level_selection() {
        assert_eq!(
            GraphicsLevel::from_values(Some("mono"), false, false),
            Some(GraphicsLevel::Mono)
        );
        assert_eq!(GraphicsLevel::from_values(Some("none"), false, false), None);
        assert_eq!(
            GraphicsLevel::from_values(Some("truecolor"), true, false),
            Some(GraphicsLevel::Mono),
            "NO_COLOR wins"
        );
        assert_eq!(
            GraphicsLevel::from_values(None, false, true),
            Some(GraphicsLevel::Reduced)
        );
        assert_eq!(
            GraphicsLevel::from_values(Some("limited"), false, false),
            Some(GraphicsLevel::Reduced)
        );
    }
}
