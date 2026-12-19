use std::collections::HashSet;

use crate::prompt::{preview_text, PromptItem};

#[derive(Debug, Clone, Copy)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

#[derive(Debug, Clone)]
pub struct CardLayout {
    pub message_id: u64,
    pub bounds: RectF,
    pub reject_btn: RectF,
    pub copy_btn: RectF,
    pub expand_btn: Option<RectF>,
    pub display_text: String,
    pub is_expanded: bool,
    pub is_truncatable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Copy(u64),
    Dismiss(u64),
    ToggleExpand(u64),
    ToggleHistory,
    Undo,
    OpenSettings,
    None,
}

pub const HEADER_HEIGHT: f32 = 46.0;
pub const WINDOW_PAD: f32 = 32.0;
pub const CARD_GAP: f32 = 10.0;
pub const CARD_PAD_X: f32 = 14.0;
pub const CARD_PAD_TOP: f32 = 14.0;
pub const CARD_PAD_BOTTOM: f32 = 14.0;
pub const CARD_HEADER_H: f32 = 16.0;
pub const CARD_FOOTER_H: f32 = 24.0; // measured spec: h24, r6 concentric (20 - 14)
pub const CORNER_RADIUS: f32 = 20.0;

/// Compute a rough deterministic layout for each card (in DIPs), with height
/// estimated from line count and character wrapping so hit-testing and scrolling
/// match the DirectWrite rendering closely.
pub fn compute_layouts(
    prompts: &[PromptItem],
    expanded: &HashSet<u64>,
    width_dip: f32,
    scroll_y: f32,
) -> (Vec<CardLayout>, f32) {
    let card_w = (width_dip - WINDOW_PAD * 2.0).max(160.0);
    let inner_w = (card_w - CARD_PAD_X * 2.0).max(100.0);
    // Approximate chars per line for 13px Segoe UI inside `inner_w`.
    let chars_per_line = (inner_w / 6.7).floor().max(16.0) as usize;

    let mut y = HEADER_HEIGHT + 6.0;
    let mut layouts = Vec::with_capacity(prompts.len());

    for item in prompts {
        let is_expanded = expanded.contains(&item.message_id);
        let (preview, is_truncatable) = preview_text(&item.content, 4, 210);
        let display_text = if is_expanded || !is_truncatable {
            item.content.clone()
        } else {
            preview
        };

        let est_lines = estimate_wrapped_lines(&display_text, chars_per_line).max(1);
        let body_h = (est_lines as f32 * 16.0).clamp(16.0, 2200.0);
        // Measured toast layout: pad 14 + title 16 + gap 2 + body + gap 10 + buttons 24 + pad 14
        let card_h = CARD_PAD_TOP + CARD_HEADER_H + 2.0 + body_h + 10.0 + CARD_FOOTER_H + CARD_PAD_BOTTOM;

        let bounds = RectF {
            left: WINDOW_PAD,
            top: y - scroll_y,
            right: WINDOW_PAD + card_w,
            bottom: y - scroll_y + card_h,
        };

        // Measured button row: h24, r6 concentric, 8pt gap, Reject w84, Accept/Copy w89
        let btn_top = bounds.bottom - CARD_PAD_BOTTOM - 24.0;
        let btn_bot = bounds.bottom - CARD_PAD_BOTTOM;
        let copy_w = if item.copied { 94.0 } else { 89.0 };
        let reject_w = if item.dismissed && !item.copied { 96.0 } else { 84.0 };
        let copy_btn = RectF {
            left: bounds.right - CARD_PAD_X - copy_w,
            top: btn_top,
            right: bounds.right - CARD_PAD_X,
            bottom: btn_bot,
        };
        let reject_btn = RectF {
            left: copy_btn.left - 8.0 - reject_w,
            top: btn_top,
            right: copy_btn.left - 8.0,
            bottom: btn_bot,
        };

        let expand_btn = if is_truncatable {
            Some(RectF {
                left: bounds.left + CARD_PAD_X - 4.0,
                top: btn_top,
                right: bounds.left + CARD_PAD_X + 86.0,
                bottom: btn_bot,
            })
        } else {
            None
        };

        layouts.push(CardLayout {
            message_id: item.message_id,
            bounds,
            reject_btn,
            copy_btn,
            expand_btn,
            display_text,
            is_expanded,
            is_truncatable,
        });

        y += card_h + CARD_GAP;
    }

    let total_content_h = y + WINDOW_PAD;
    (layouts, total_content_h)
}

fn estimate_wrapped_lines(text: &str, chars_per_line: usize) -> usize {
    let mut lines = 0usize;
    for raw_line in text.split('\n') {
        let len = raw_line.chars().count();
        if len == 0 {
            lines += 1;
        } else {
            lines += (len + chars_per_line - 1) / chars_per_line;
        }
    }
    lines
}

/// Header button rectangles in DIPs for a given popup window width.
pub fn header_buttons(width_dip: f32) -> (RectF, RectF) {
    let pill_right = width_dip - WINDOW_PAD;
    let btn_top = 11.0;
    let btn_bot = HEADER_HEIGHT - 7.0;
    let hist_right = pill_right - 46.0;
    let hist_left = hist_right - 64.0;
    let undo_right = hist_left - 6.0;
    let undo_left = undo_right - 50.0;
    (
        RectF {
            left: undo_left,
            top: btn_top,
            right: undo_right,
            bottom: btn_bot,
        },
        RectF {
            left: hist_left,
            top: btn_top,
            right: hist_right,
            bottom: btn_bot,
        },
    )
}

/// Clickable status / Setup button rectangle on the right side of the header pill.
pub fn settings_button(width_dip: f32) -> RectF {
    let pill_right = width_dip - WINDOW_PAD;
    RectF {
        left: pill_right - 44.0,
        top: 11.0,
        right: pill_right - 6.0,
        bottom: HEADER_HEIGHT - 7.0,
    }
}

pub fn hit_test(layouts: &[CardLayout], x: f32, y: f32, width_dip: f32, header_h: f32) -> HitTarget {
    if y < header_h {
        let (undo_rect, hist_rect) = header_buttons(width_dip);
        if undo_rect.contains(x, y) {
            return HitTarget::Undo;
        }
        if hist_rect.contains(x, y) {
            return HitTarget::ToggleHistory;
        }
        if settings_button(width_dip).contains(x, y) {
            return HitTarget::OpenSettings;
        }
        return HitTarget::None;
    }
    for card in layouts {
        if card.bounds.contains(x, y) {
            if card.reject_btn.contains(x, y) {
                return HitTarget::Dismiss(card.message_id);
            }
            if card.copy_btn.contains(x, y) {
                return HitTarget::Copy(card.message_id);
            }
            if let Some(btn) = card.expand_btn {
                if btn.contains(x, y) {
                    return HitTarget::ToggleExpand(card.message_id);
                }
            }
            return HitTarget::Copy(card.message_id);
        }
    }
    HitTarget::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_buttons_hit_test_correctly() {
        let width = 408.0;
        let (undo_r, hist_r) = header_buttons(width);
        let ux = (undo_r.left + undo_r.right) * 0.5;
        let uy = (undo_r.top + undo_r.bottom) * 0.5;
        let hx = (hist_r.left + hist_r.right) * 0.5;
        let hy = (hist_r.top + hist_r.bottom) * 0.5;
        let set_r = settings_button(width);
        let sx = (set_r.left + set_r.right) * 0.5;
        let sy = (set_r.top + set_r.bottom) * 0.5;
        assert_eq!(hit_test(&[], ux, uy, width, HEADER_HEIGHT), HitTarget::Undo);
        assert_eq!(hit_test(&[], hx, hy, width, HEADER_HEIGHT), HitTarget::ToggleHistory);
        assert_eq!(hit_test(&[], sx, sy, width, HEADER_HEIGHT), HitTarget::OpenSettings);
        assert_eq!(hit_test(&[], 40.0, 20.0, width, HEADER_HEIGHT), HitTarget::None);
    }
}
