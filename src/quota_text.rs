//! Fixed-column typography for the compact quota display.
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;

use crate::native_interop::{self, Color};

const DIGIT_CELL: i32 = 8;
const PERCENT_CELL: i32 = 12;
const COLUMN_GAP: i32 = 8;
/// Cell widths are tuned for 12 px text and grow with larger text.
const BASE_FONT_PX: i32 = 12;

fn cell(width: i32, font_px: i32) -> i32 {
    (width * font_px + BASE_FONT_PX - 1) / BASE_FONT_PX
}

fn digit_width(font_px: i32, compact: bool) -> i32 {
    if compact {
        (DIGIT_CELL * font_px + BASE_FONT_PX / 2) / BASE_FONT_PX
    } else {
        cell(DIGIT_CELL, font_px)
    }
}

fn percent_width(font_px: i32, compact: bool) -> i32 {
    digit_width(font_px, compact) * 3 + cell(PERCENT_CELL, font_px)
}

/// Maximum logical reset offset, used when measuring the text column.
pub fn reset_offset(font_px: i32, compact: bool) -> i32 {
    percent_width(font_px, compact) + if compact { 3 } else { COLUMN_GAP }
}

/// Compact values start immediately after the bar, without reserved leading
/// digit slots. Keep a three-pixel gap after the actual percentage string.
fn value_reset_offset(percentage: &str, font_px: i32, compact: bool) -> i32 {
    let reserved = reset_offset(font_px, compact);
    if compact {
        if let Some(digits) = percentage.strip_suffix('%') {
            if !digits.is_empty() && digits.len() <= 3 && digits.bytes().all(|c| c.is_ascii_digit())
            {
                return reserved - (3 - digits.len() as i32) * digit_width(font_px, true);
            }
        }
    }
    reserved
}

/// One font for labels, percentages and reset times. `height` is in physical pixels.
pub unsafe fn create_font(height: i32) -> HFONT {
    let face = native_interop::wide_str("Segoe UI");
    CreateFontW(
        -height,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_TT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        PCWSTR(face.as_ptr()),
    )
}

fn parts(text: &str) -> (&str, &str) {
    if let Some(end) = text.find('%') {
        if text[..end].chars().all(|c| c.is_ascii_digit()) && end > 0 {
            return (
                &text[..=end],
                text[end + 1..].trim_start_matches([' ', '·']),
            );
        }
    }
    (text, "")
}

fn percentage_cells(text: &str) -> Option<String> {
    let digits = text.strip_suffix('%')?;
    if digits.is_empty() || digits.len() > 3 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("{digits:>3}%"))
}

fn text(hdc: HDC, value: &str, mut rect: RECT, flags: DRAW_TEXT_FORMAT) {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    unsafe {
        let _ = DrawTextW(
            hdc,
            &mut wide,
            &mut rect,
            flags | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
}

/// Standard mode reserves digit slots; compact mode omits leading empty slots.
/// Values use natural font spacing; standard reset text starts at the same x for
/// 0%, 9%, 99% and 100%. Status labels remain in the percentage column.
/// `x`, `y`, `height` and `width` are physical pixels; `font_px` is logical.
pub fn draw(
    hdc: HDC,
    x: i32,
    y: i32,
    height: i32,
    width: i32,
    value: &str,
    primary: &Color,
    secondary: &Color,
    font_px: i32,
    compact: bool,
    scale: impl Fn(i32) -> i32,
) {
    let (percentage, reset) = parts(value);
    let rect = RECT {
        left: x,
        top: y,
        right: x + scale(percent_width(font_px, compact)),
        bottom: y + height,
    };
    unsafe {
        let _ = SetTextColor(hdc, COLORREF(primary.to_colorref()));
    }
    if compact {
        // Draw the percentage as a word, using the same natural glyph spacing
        // and selected font as labels and reset times.
        text(hdc, percentage, rect, DT_LEFT);
    } else if let Some(cells) = percentage_cells(percentage) {
        // Preserve the standard fixed column, but use natural word spacing.
        text(hdc, cells.trim_start(), rect, DT_RIGHT);
    } else {
        text(
            hdc,
            percentage,
            rect,
            if compact { DT_LEFT } else { DT_RIGHT },
        );
    }
    if reset.is_empty() {
        return;
    }

    let reset_x = if compact {
        let wide: Vec<u16> = percentage.encode_utf16().collect();
        let mut size = windows::Win32::Foundation::SIZE::default();
        if unsafe { GetTextExtentPoint32W(hdc, &wide, &mut size) }.as_bool() {
            x + size.cx + scale(3)
        } else {
            x + scale(value_reset_offset(percentage, font_px, true))
        }
    } else {
        x + scale(reset_offset(font_px, false))
    };
    unsafe {
        let _ = SetTextColor(hdc, COLORREF(secondary.to_colorref()));
        text(
            hdc,
            reset,
            RECT {
                left: reset_x,
                right: x + width,
                ..rect
            },
            DT_LEFT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn larger_text_widens_cells_without_moving_standard_columns() {
        assert_eq!(reset_offset(12, false), 8 * 3 + 12 + 8);
        assert_eq!(cell(DIGIT_CELL, 13), 9);
        assert_eq!(reset_offset(13, false), 9 * 3 + 13 + 8);
    }

    #[test]
    fn percentages_keep_the_same_digit_and_percent_slots() {
        assert_eq!(percentage_cells("2%"), Some("  2%".into()));
        assert_eq!(percentage_cells("87%"), Some(" 87%".into()));
        assert_eq!(percentage_cells("100%"), Some("100%".into()));
        assert_eq!(percentage_cells("--"), None);
    }

    #[test]
    fn separates_percentage_from_reset_without_changing_status_labels() {
        assert_eq!(parts("2%  01:59重置"), ("2%", "01:59重置"));
        assert_eq!(parts("87%  10/08重置"), ("87%", "10/08重置"));
        assert_eq!(parts("18% · 2h 34m"), ("18%", "2h 34m"));
        assert_eq!(parts("--"), ("--", ""));
        assert_eq!(parts("网络"), ("网络", ""));
    }

    #[test]
    fn compact_reset_tracks_visible_digits_without_unused_leading_slots() {
        for font_px in [11, 12] {
            let digit = digit_width(font_px, true);
            let percent = cell(PERCENT_CELL, font_px);
            for value in ["0%", "9%", "10%", "99%", "100%"] {
                let visible_width = (value.len() as i32 - 1) * digit + percent;
                assert_eq!(value_reset_offset(value, font_px, true) - visible_width, 3);
                assert_eq!(
                    value_reset_offset(value, font_px, false),
                    reset_offset(font_px, false)
                );
            }
            assert!(reset_offset(font_px, true) < reset_offset(font_px, false));
        }
    }
}
