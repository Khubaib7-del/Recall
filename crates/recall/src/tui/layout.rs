//! Pure geometry shared by the renderer and the reducer.
//!
//! Mouse hit-testing and drawing must agree on where things are, so the
//! layout math lives here, independent of both.

use ratatui::layout::Rect;

pub const WELCOME_OPTION_WIDTH: u16 = 40;
pub const WELCOME_OPTION_GAP: u16 = 1;

/// Vertical space the welcome block needs: title, subtitle, one blank row,
/// then the three options.
pub fn welcome_block_height() -> u16 {
    3 + 3 + (2 * WELCOME_OPTION_GAP)
}

/// One row per option, stacked with a one-row gap, centered horizontally.
pub fn welcome_option_rects(width: u16, height: u16) -> Vec<Rect> {
    let option_width = WELCOME_OPTION_WIDTH.min(width.saturating_sub(4));
    let x = width.saturating_sub(option_width) / 2;
    let block = welcome_block_height();
    let top = height.saturating_sub(block) / 2;
    (0..3)
        .map(|index| Rect {
            x,
            y: top + 3 + index * (1 + WELCOME_OPTION_GAP),
            width: option_width,
            height: 1,
        })
        .collect()
}

/// Row of the welcome title.
pub fn welcome_title_row(height: u16) -> u16 {
    height.saturating_sub(welcome_block_height()) / 2
}

/// Which option, if any, is under the pointer.
pub fn welcome_option_at(width: u16, height: u16, column: u16, row: u16) -> Option<usize> {
    welcome_option_rects(width, height).iter().position(|rect| {
        column >= rect.x
            && column < rect.x + rect.width
            && row >= rect.y
            && row < rect.y + rect.height
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
