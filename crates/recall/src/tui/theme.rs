//! Design tokens for the terminal interface.
//!
//! The palette follows the approved design guidance. Every component reads
//! colors and spacing from here, so a limited-color or monochrome terminal is
//! handled in one place. Role distinctions never depend on color alone.

use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Application background.
    pub ink: Color,
    /// Raised surface: composer, buttons.
    pub slate: Color,
    /// Brand primary and user accent.
    pub peach: Color,
    /// Selection and secondary accent.
    pub iris: Color,
    /// Success.
    pub mint: Color,
    /// Error.
    pub rose: Color,
    /// Primary readable text.
    pub text: Color,
    /// Secondary text.
    pub muted: Color,
    /// Assistant accent.
    pub assistant: Color,
    /// User message background.
    pub user_bg: Color,
    /// Code block background.
    pub code_bg: Color,
    /// True when colors were reduced for a limited or monochrome terminal.
    pub limited: bool,
}

impl Theme {
    /// Full RGB palette from the design guidance.
    pub fn graphite() -> Self {
        Self {
            ink: Color::Rgb(0x10, 0x10, 0x13),
            slate: Color::Rgb(0x1B, 0x1B, 0x21),
            peach: Color::Rgb(0xFF, 0xA1, 0x7E),
            iris: Color::Rgb(0xB6, 0x9A, 0xFF),
            mint: Color::Rgb(0x66, 0xDF, 0xBB),
            rose: Color::Rgb(0xFF, 0x74, 0x8C),
            text: Color::Rgb(0xED, 0xEC, 0xF2),
            muted: Color::Rgb(0xA5, 0xA3, 0xB3),
            assistant: Color::Rgb(0xF6, 0xA4, 0xB8),
            user_bg: Color::Rgb(0x29, 0x21, 0x24),
            code_bg: Color::Rgb(0x17, 0x18, 0x1E),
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
            assistant: Color::LightMagenta,
            user_bg: Color::DarkGray,
            code_bg: Color::Black,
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
            assistant: Color::Reset,
            user_bg: Color::Reset,
            code_bg: Color::Reset,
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

/// Widest comfortable reading measure for prose.
pub const MAX_READING_WIDTH: u16 = 90;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_the_design_guidance() {
        let theme = Theme::graphite();
        assert_eq!(theme.ink, Color::Rgb(0x10, 0x10, 0x13));
        assert_eq!(theme.slate, Color::Rgb(0x1B, 0x1B, 0x21));
        assert_eq!(theme.peach, Color::Rgb(0xFF, 0xA1, 0x7E));
        assert_eq!(theme.iris, Color::Rgb(0xB6, 0x9A, 0xFF));
        assert_eq!(theme.mint, Color::Rgb(0x66, 0xDF, 0xBB));
        assert_eq!(theme.rose, Color::Rgb(0xFF, 0x74, 0x8C));
        assert_eq!(theme.text, Color::Rgb(0xED, 0xEC, 0xF2));
        assert_eq!(theme.muted, Color::Rgb(0xA5, 0xA3, 0xB3));
        assert_eq!(theme.assistant, Color::Rgb(0xF6, 0xA4, 0xB8));
        assert_eq!(theme.user_bg, Color::Rgb(0x29, 0x21, 0x24));
        assert_eq!(theme.code_bg, Color::Rgb(0x17, 0x18, 0x1E));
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
        assert!(luminance(theme.muted) > luminance(theme.ink) + 50.0);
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
