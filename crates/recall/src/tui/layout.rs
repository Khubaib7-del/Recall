//! Pure geometry shared by the renderer and the reducer.
//!
//! Mouse hit-testing and drawing must agree on where things are, so the
//! layout math lives here, independent of both.

use crate::tui::app::AuthFocus;
use ratatui::layout::Rect;

pub const WELCOME_OPTION_WIDTH: u16 = 40;
pub const WELCOME_OPTION_GAP: u16 = 1;
pub const LOGO_ROWS: u16 = 5;
pub const AUTH_PANEL_WIDTH: u16 = 50;

/// Vertical space the welcome block needs: logo, blank, title, subtitle,
/// blank, then the three options.
pub fn welcome_block_height() -> u16 {
    LOGO_ROWS + 1 + 3 + 3 + (2 * WELCOME_OPTION_GAP)
}

fn welcome_top(height: u16) -> u16 {
    height.saturating_sub(welcome_block_height()) / 2
}

/// First row of the rope mark.
pub fn welcome_logo_row(height: u16) -> u16 {
    welcome_top(height)
}

/// Row of the "Welcome to Recall" heading.
pub fn welcome_title_row(height: u16) -> u16 {
    welcome_top(height) + LOGO_ROWS + 1
}

/// One row per option, stacked with a one-row gap, centered horizontally.
pub fn welcome_option_rects(width: u16, height: u16) -> Vec<Rect> {
    let option_width = WELCOME_OPTION_WIDTH.min(width.saturating_sub(4));
    let x = width.saturating_sub(option_width) / 2;
    let options_top = welcome_title_row(height) + 3;
    (0..3)
        .map(|index| Rect {
            x,
            y: options_top + index * (1 + WELCOME_OPTION_GAP),
            width: option_width,
            height: 1,
        })
        .collect()
}

/// Which welcome option, if any, is under the pointer.
pub fn welcome_option_at(width: u16, height: u16, column: u16, row: u16) -> Option<usize> {
    welcome_option_rects(width, height).iter().position(|rect| {
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    })
}

/// Control rectangles on the authentication screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthLayout {
    pub field: Rect,
    pub save: Rect,
    pub connect: Rect,
    pub use_once: Rect,
    pub back: Rect,
}

impl AuthLayout {
    pub fn rect(&self, focus: AuthFocus) -> Rect {
        match focus {
            AuthFocus::Field => self.field,
            AuthFocus::SaveToggle => self.save,
            AuthFocus::Connect => self.connect,
            AuthFocus::UseOnce => self.use_once,
            AuthFocus::Back => self.back,
        }
    }
}

pub fn auth_control_rects(width: u16, height: u16) -> AuthLayout {
    let panel = AUTH_PANEL_WIDTH.min(width.saturating_sub(4));
    let x = width.saturating_sub(panel) / 2;
    let field_row = height / 2;
    // Wide panels place the buttons on one row; narrow ones stack them.
    let (connect, use_once, back) = if panel >= 45 {
        (
            Rect {
                x,
                y: field_row + 4,
                width: 12,
                height: 1,
            },
            Rect {
                x: x + 14,
                y: field_row + 4,
                width: 13,
                height: 1,
            },
            Rect {
                x: x + 29,
                y: field_row + 4,
                width: 9,
                height: 1,
            },
        )
    } else {
        (
            Rect {
                x,
                y: field_row + 4,
                width: panel.min(12),
                height: 1,
            },
            Rect {
                x,
                y: field_row + 5,
                width: panel.min(13),
                height: 1,
            },
            Rect {
                x,
                y: field_row + 6,
                width: panel.min(9),
                height: 1,
            },
        )
    };
    AuthLayout {
        field: Rect {
            x,
            y: field_row,
            width: panel,
            height: 1,
        },
        save: Rect {
            x,
            y: field_row + 2,
            width: panel,
            height: 1,
        },
        connect,
        use_once,
        back,
    }
}

pub fn auth_control_at(width: u16, height: u16, column: u16, row: u16) -> Option<AuthFocus> {
    let controls = auth_control_rects(width, height);
    AuthFocus::ORDER.into_iter().find(|focus| {
        let rect = controls.rect(*focus);
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    })
}

/// Clickable controls on the offline screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineControl {
    Details,
    Back,
}

pub fn offline_control_rects(width: u16, height: u16) -> (Rect, Rect) {
    let row = height.saturating_sub(3);
    let left = Rect {
        x: width.saturating_sub(30) / 2,
        y: row,
        width: 16,
        height: 1,
    };
    let right = Rect {
        x: left.x + 18,
        y: row,
        width: 10,
        height: 1,
    };
    (left, right)
}

pub fn offline_control_at(
    width: u16,
    height: u16,
    column: u16,
    row: u16,
) -> Option<OfflineControl> {
    let (details, back) = offline_control_rects(width, height);
    for (rect, control) in [
        (details, OfflineControl::Details),
        (back, OfflineControl::Back),
    ] {
        if column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
        {
            return Some(control);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_rows_are_ordered_logo_then_title_then_options() {
        let height = 40;
        assert!(welcome_logo_row(height) < welcome_title_row(height));
        for rect in welcome_option_rects(100, height) {
            assert!(rect.y > welcome_title_row(height) + 1);
        }
    }

    #[test]
    fn option_rects_are_centered_and_stacked() {
        let rects = welcome_option_rects(100, 30);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].x, 30);
        assert!(rects.windows(2).all(|pair| pair[1].y == pair[0].y + 2));
        for rect in &rects {
            assert!(rect.y + rect.height <= 30);
        }
    }

    #[test]
    fn narrow_terminal_clamps_the_option_width() {
        let rects = welcome_option_rects(20, 10);
        assert!(rects
            .iter()
            .all(|rect| rect.width <= 16 && rect.x + rect.width <= 20));
    }

    #[test]
    fn hit_testing_agrees_with_rects() {
        let rects = welcome_option_rects(100, 30);
        for (index, rect) in rects.iter().enumerate() {
            assert_eq!(
                welcome_option_at(100, 30, rect.x, rect.y),
                Some(index),
                "row {index}"
            );
        }
        assert_eq!(welcome_option_at(100, 30, 0, 0), None);
    }

    #[test]
    fn auth_controls_fit_and_are_hit_testable() {
        let controls = auth_control_rects(100, 30);
        for focus in AuthFocus::ORDER {
            let rect = controls.rect(focus);
            assert!(rect.x + rect.width <= 100);
            assert!(rect.y + rect.height <= 30);
            assert_eq!(auth_control_at(100, 30, rect.x, rect.y), Some(focus));
        }
        assert_eq!(auth_control_at(100, 30, 0, 0), None);
    }

    #[test]
    fn auth_controls_stay_inside_a_narrow_terminal() {
        let controls = auth_control_rects(30, 20);
        for focus in AuthFocus::ORDER {
            let rect = controls.rect(focus);
            assert!(rect.x + rect.width <= 30, "{focus:?} overflows");
        }
    }

    #[test]
    fn offline_controls_are_hit_testable() {
        let (details, back) = offline_control_rects(100, 30);
        assert_eq!(
            offline_control_at(100, 30, details.x, details.y),
            Some(OfflineControl::Details)
        );
        assert_eq!(
            offline_control_at(100, 30, back.x, back.y),
            Some(OfflineControl::Back)
        );
        assert_eq!(offline_control_at(100, 30, 0, 0), None);
    }
}
