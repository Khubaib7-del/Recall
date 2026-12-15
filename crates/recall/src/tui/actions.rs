//! One reusable approval control for every owner decision.
//!
//! Sharing, candidate review, unconfined execution, verification and the final
//! write approval all use the same pinned action bar: clickable buttons with a
//! keyboard focus, a hover highlight, disabled states with a readable reason
//! and a textual focus marker that survives monochrome terminals.
//!
//! This module owns the pure state and geometry; [`crate::tui::render::actions`]
//! draws it and each dialog keeps its own decision semantics. Nothing here can
//! approve anything by itself.

use ratatui::layout::Rect;

/// The actions an approval dialog can offer. Labels are the plain-language
/// text on the button; the dialog decides which subset it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalAction {
    AllowOnce,
    AllowSession,
    Deny,
    Skip,
    VerifyChange,
    Reject,
    ApplyVerified,
    Discard,
    IncludeAll,
    ExcludeAll,
    RejectAll,
    Continue,
    Inspect,
    Resume,
    Dismiss,
}

impl ApprovalAction {
    pub fn label(self) -> &'static str {
        match self {
            ApprovalAction::AllowOnce => "Allow once",
            ApprovalAction::AllowSession => "Allow for session",
            ApprovalAction::Deny => "Deny",
            ApprovalAction::Skip => "Skip checks",
            ApprovalAction::VerifyChange => "Verify this change",
            ApprovalAction::Reject => "Reject",
            ApprovalAction::ApplyVerified => "Apply verified change",
            ApprovalAction::Discard => "Discard",
            ApprovalAction::IncludeAll => "Include all eligible",
            ApprovalAction::ExcludeAll => "Exclude all",
            ApprovalAction::RejectAll => "Reject all",
            ApprovalAction::Continue => "Continue",
            ApprovalAction::Inspect => "Inspect",
            ApprovalAction::Resume => "Resume safely",
            ApprovalAction::Dismiss => "Dismiss",
        }
    }

    /// The safe decline of the same grant, when the dialog offers one.
    pub fn is_decline(self) -> bool {
        matches!(
            self,
            ApprovalAction::Deny
                | ApprovalAction::Reject
                | ApprovalAction::Discard
                | ApprovalAction::RejectAll
                | ApprovalAction::Dismiss
        )
    }
}

/// One button: its action and, when it cannot be used, the reason in plain
/// language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionButton {
    pub action: ApprovalAction,
    pub disabled: Option<String>,
}

impl ActionButton {
    pub fn enabled(action: ApprovalAction) -> Self {
        Self {
            action,
            disabled: None,
        }
    }

    pub fn disabled(action: ApprovalAction, reason: impl Into<String>) -> Self {
        Self {
            action,
            disabled: Some(reason.into()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.disabled.is_none()
    }
}

/// The interaction state of one action bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionBar {
    pub buttons: Vec<ActionButton>,
    /// The keyboard-focused button. Always a valid index when non-empty.
    pub focus: usize,
    /// The button under the pointer, if any.
    pub hover: Option<usize>,
}

impl ActionBar {
    pub fn new(buttons: Vec<ActionButton>) -> Self {
        Self {
            buttons,
            focus: 0,
            hover: None,
        }
    }

    /// Keep the bar in a valid state after the button list changed.
    pub fn refresh(&mut self, buttons: Vec<ActionButton>) {
        self.buttons = buttons;
        self.focus = self.focus.min(self.buttons.len().saturating_sub(1));
        self.hover = self.hover.filter(|index| *index < self.buttons.len());
    }

    pub fn is_empty(&self) -> bool {
        self.buttons.is_empty()
    }

    pub fn len(&self) -> usize {
        self.buttons.len()
    }

    pub fn enabled(&self, index: usize) -> bool {
        self.buttons
            .get(index)
            .is_some_and(ActionButton::is_enabled)
    }

    pub fn focused(&self) -> Option<&ActionButton> {
        self.buttons.get(self.focus)
    }

    pub fn hovered(&self) -> Option<&ActionButton> {
        self.hover.and_then(|index| self.buttons.get(index))
    }

    /// The action Enter would activate.
    pub fn focused_action(&self) -> Option<ApprovalAction> {
        self.focused().map(|button| button.action)
    }

    /// Move the keyboard focus, clamped to the bar (no wrap: the ends are
    /// visible boundaries).
    pub fn move_by(&mut self, delta: isize) {
        if self.buttons.is_empty() {
            return;
        }
        let last = self.buttons.len() - 1;
        let next = self.focus as isize + delta;
        self.focus = next.clamp(0, last as isize) as usize;
    }

    pub fn set_hover(&mut self, hover: Option<usize>) {
        self.hover = hover.filter(|index| *index < self.buttons.len());
    }

    /// Why the focused button is disabled, if it is.
    pub fn focused_disabled_reason(&self) -> Option<&str> {
        self.focused().and_then(|button| button.disabled.as_deref())
    }
}

/// One drawn button, relative to the bar's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonArea {
    pub index: usize,
    pub x: u16,
    pub y: u16,
    pub width: u16,
}

/// The rendered width of one button: `[ label ]` plus the focus marker cell.
pub fn button_width(button: &ActionButton) -> u16 {
    button.action.label().chars().count() as u16 + 4
}

/// Wrap the buttons into rows of at most `width` columns. The same function
/// drives rendering and pointer hit-testing, so a click always lands on the
/// button that was drawn.
pub fn layout(buttons: &[ActionButton], width: u16) -> Vec<ButtonArea> {
    let width = width.max(1);
    let mut areas = Vec::new();
    let mut x = 0u16;
    let mut y = 0u16;
    for (index, button) in buttons.iter().enumerate() {
        let button_width = button_width(button);
        if x > 0 && x + button_width > width {
            x = 0;
            y += 1;
        }
        areas.push(ButtonArea {
            index,
            x,
            y,
            width: button_width.min(width),
        });
        x += button_width + 1;
    }
    areas
}

/// How many terminal rows the bar needs at this width.
pub fn row_count(buttons: &[ActionButton], width: u16) -> u16 {
    layout(buttons, width)
        .iter()
        .map(|area| area.y + 1)
        .max()
        .unwrap_or(0)
}

/// The button under a pointer position inside the bar.
pub fn action_at(buttons: &[ActionButton], bar: Rect, column: u16, row: u16) -> Option<usize> {
    if column < bar.x || column >= bar.x + bar.width || row < bar.y || row >= bar.y + bar.height {
        return None;
    }
    let local_column = column - bar.x;
    let local_row = row - bar.y;
    layout(buttons, bar.width)
        .into_iter()
        .find(|area| {
            area.y == local_row && local_column >= area.x && local_column < area.x + area.width
        })
        .map(|area| area.index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buttons() -> Vec<ActionButton> {
        vec![
            ActionButton::enabled(ApprovalAction::Reject),
            ActionButton::enabled(ApprovalAction::VerifyChange),
            ActionButton::disabled(ApprovalAction::Continue, "2 file(s) still pending"),
        ]
    }

    #[test]
    fn focus_moves_within_the_bar_and_never_leaves_it() {
        let mut bar = ActionBar::new(buttons());
        assert_eq!(bar.focus, 0);
        assert_eq!(bar.focused_action(), Some(ApprovalAction::Reject));
        bar.move_by(1);
        assert_eq!(bar.focused_action(), Some(ApprovalAction::VerifyChange));
        bar.move_by(10);
        assert_eq!(bar.focused_action(), Some(ApprovalAction::Continue));
        bar.move_by(-10);
        assert_eq!(bar.focused_action(), Some(ApprovalAction::Reject));
        assert!(!bar.enabled(2));
        assert_eq!(
            bar.focused_disabled_reason(),
            None,
            "the focused button is enabled"
        );
        bar.move_by(2);
        assert_eq!(
            bar.focused_disabled_reason(),
            Some("2 file(s) still pending")
        );
    }

    #[test]
    fn hover_never_changes_the_focus_or_a_decision() {
        let mut bar = ActionBar::new(buttons());
        bar.set_hover(Some(1));
        assert_eq!(bar.focus, 0, "hover is not focus");
        assert_eq!(bar.hovered().unwrap().action, ApprovalAction::VerifyChange);
        bar.set_hover(Some(99));
        assert_eq!(bar.hover, None, "an out-of-range hover is dropped");
    }

    #[test]
    fn hit_testing_matches_the_drawn_buttons() {
        let buttons = buttons();
        let width = 60u16;
        let areas = layout(&buttons, width);
        for area in &areas {
            let bar = Rect::new(10, 5, width, 3);
            let hit = action_at(&buttons, bar, 10 + area.x + area.width / 2, 5 + area.y);
            assert_eq!(hit, Some(area.index), "{area:?}");
        }
        let bar = Rect::new(10, 5, width, 1);
        assert_eq!(action_at(&buttons, bar, 10, 5 + 1), None, "outside the bar");
    }

    #[test]
    fn a_narrow_bar_wraps_instead_of_clipping() {
        let buttons = buttons();
        let wide = row_count(&buttons, 80);
        let narrow = row_count(&buttons, 20);
        assert_eq!(wide, 1);
        assert!(narrow > 1, "the buttons wrap at a narrow width");
        let areas = layout(&buttons, 20);
        assert_eq!(areas.len(), buttons.len(), "every button is still drawn");
    }

    #[test]
    fn refresh_clamps_stale_focus_and_hover() {
        let mut bar = ActionBar::new(buttons());
        bar.move_by(2);
        bar.set_hover(Some(2));
        bar.refresh(vec![ActionButton::enabled(ApprovalAction::Reject)]);
        assert_eq!(bar.focus, 0);
        assert_eq!(bar.hover, None);
    }
}
