//! Design tokens for the terminal interface.
//!
//! The palette is fixed by the design sheet. Every component reads colors and
//! spacing from here, so a limited-color or monochrome terminal is handled in
//! one place instead of scattered conditionals.

use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub ink: Color,
    pub slate: Color,
    pub peach: Color,
    pub iris: Color,
    pub mint: Color,
    pub rose: Color,
    /// Primary readable text on the Ink background.
    pub text: Color,
    /// Secondary text; still readable, unlike Slate which is a surface.
    pub muted: Color,
    /// True when colors were reduced for a limited or monochrome terminal.
    pub limited: bool,
}

impl Theme {
    /// Full RGB palette from the design sheet.
    pub fn graphite() -> Self {
        Self {
            ink: Color::Rgb(0x14, 0x15, 0x1D),
            slate: Color::Rgb(0x24, 0x27, 0x35),
            peach: Color::Rgb(0xFF, 0xA1, 0x7E),
            iris: Color::Rgb(0xB6, 0x9A, 0xFF),
            mint: Color::Rgb(0x66, 0xDF, 0xBB),
            rose: Color::Rgb(0xFF, 0x74, 0x8C),
            text: Color::Rgb(0xE9, 0xE4, 0xF2),
            muted: Color::Rgb(0x9A, 0x92, 0xA8),
            limited: false,
        }
    }

    /// 16-color approximation for terminals without truecolor.
    pub fn limited_color() -> Self {
        Self {
            ink: Color::Black,
            slate: Color::DarkGray,
            peach: Color::LightRed,
            iris: Color::LightMagenta,
            mint: Color::LightGreen,
            rose: Color::Red,
            text: Color::White,
            muted: Color::Gray,
            limited: true,
        }
    }

    /// No color at all (`NO_COLOR`): structure is carried by glyphs and
    /// spacing, so nothing depends on color to be readable.
    pub fn mono() -> Self {
        Self {
            ink: Color::Reset,
            slate: Color::Reset,
            peach: Color::Reset,
            iris: Color::Reset,
            mint: Color::Reset,
            rose: Color::Reset,
            text: Color::Reset,
            muted: Color::Reset,
            limited: true,
        }
    }

    /// Pick a theme from the environment: `RECALL_THEME=graphite|limited|mono`,
    /// with `NO_COLOR` forcing mono.
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("RECALL_THEME").ok().as_deref(),
            std::env::var_os("NO_COLOR").is_some(),
        )
    }

    pub fn from_values(requested: Option<&str>, no_color: bool) -> Self {
        if no_color {
            return Self::mono();
        }
        match requested {
            Some("limited") => Self::limited_color(),
            Some("mono") => Self::mono(),
            _ => Self::graphite(),
        }
    }
}

/// Spacing scale in terminal cells. Components use these, not magic numbers.
pub mod space {
    pub const XS: u16 = 1;
    pub const SM: u16 = 2;
    pub const MD: u16 = 3;
    pub const LG: u16 = 5;
}

/// Below this size the interface asks for a resize instead of drawing garbage.
pub const MIN_WIDTH: u16 = 60;
pub const MIN_HEIGHT: u16 = 18;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_the_design_sheet() {
        let theme = Theme::graphite();
        assert_eq!(theme.ink, Color::Rgb(0x14, 0x15, 0x1D));
        assert_eq!(theme.slate, Color::Rgb(0x24, 0x27, 0x35));
        assert_eq!(theme.peach, Color::Rgb(0xFF, 0xA1, 0x7E));
        assert_eq!(theme.iris, Color::Rgb(0xB6, 0x9A, 0xFF));
        assert_eq!(theme.mint, Color::Rgb(0x66, 0xDF, 0xBB));
        assert_eq!(theme.rose, Color::Rgb(0xFF, 0x74, 0x8C));
    }

    #[test]
    fn text_is_brighter_than_surface_for_readability() {
        let theme = Theme::graphite();
        let luminance = |color: Color| match color {
            Color::Rgb(r, g, b) => {
                0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
            }
            _ => 0.0,
        };
        assert!(luminance(theme.text) > luminance(theme.ink) + 100.0);
        assert!(luminance(theme.muted) > luminance(theme.slate) + 50.0);
    }

    #[test]
    fn no_color_forces_monochrome() {
        assert_eq!(Theme::from_values(Some("graphite"), true), Theme::mono());
        assert!(Theme::mono().limited);
    }

    #[test]
    fn theme_selection_is_explicit() {
        assert_eq!(Theme::from_values(None, false), Theme::graphite());
        assert_eq!(
            Theme::from_values(Some("limited"), false),
            Theme::limited_color()
        );
        assert_eq!(Theme::from_values(Some("mono"), false), Theme::mono());
        assert_eq!(
            Theme::from_values(Some("unknown"), false),
            Theme::graphite()
        );
    }
}
