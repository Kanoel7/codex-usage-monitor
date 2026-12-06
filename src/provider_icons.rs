use std::sync::Mutex;

use windows::Win32::Graphics::Gdi::{HBRUSH, HDC};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DrawIconEx, DI_NORMAL, HICON, LR_DEFAULTCOLOR,
};

use crate::native_interop::Color;

pub const SIZE: i32 = 16;
pub const RIGHT_MARGIN: i32 = 6;

#[derive(Clone, Copy)]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
}

/// Pastel blue for Codex, the hue-shifted twin of Claude's pastel orange
/// (same saturation and lightness as #F09A7A / #A94F32).
pub fn codex_color(is_dark: bool) -> Color {
    Color::from_hex(if is_dark { "#7AB5F0" } else { "#326EA9" })
}

/// Pastel mint green for Antigravity, completing the triad with Claude and Codex.
pub fn antigravity_color(is_dark: bool) -> Color {
    Color::from_hex(if is_dark { "#7AF0B5" } else { "#2A8F5E" })
}

const MIN_SIZE: i32 = 12;
const MAX_SIZE: i32 = 40;
const SIZE_COUNT: usize = (MAX_SIZE - MIN_SIZE + 1) as usize;

macro_rules! sized_marks {
    ($name:literal) => {
        sized_marks!($name: 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40)
    };
    ($name:literal: $($size:literal)*) => {
        [$(include_bytes!(concat!("icons/providers/sized/", $name, "-", stringify!($size), ".png")) as &[u8]),*]
    };
}

// Pre-rendered by scripts/generate-provider-icons.ps1 at every size the widget
// draws, so the marks are never resampled (resampling clipped thin strokes).
// Each mark uses its provider's bar color for dark and for light taskbars.
static MARKS: [[&[u8]; SIZE_COUNT]; 6] = [
    sized_marks!("claude-dark"),
    sized_marks!("claude-light"),
    sized_marks!("openai-dark"),
    sized_marks!("openai-light"),
    sized_marks!("antigravity-dark"),
    sized_marks!("antigravity-light"),
];

fn variant(provider: Provider, is_dark: bool) -> usize {
    let base = match provider {
        Provider::Claude => 0,
        Provider::Codex => 2,
        Provider::Antigravity => 4,
    };
    base + usize::from(!is_dark)
}

/// Exact-size icon when available; outside 12-40 px the nearest size is scaled.
fn mark_png(provider: Provider, is_dark: bool, size: i32) -> (usize, &'static [u8], i32) {
    let clamped = size.clamp(MIN_SIZE, MAX_SIZE);
    let index = (clamped - MIN_SIZE) as usize;
    (index, MARKS[variant(provider, is_dark)][index], clamped)
}

/// A new provider mark HICON the caller owns and must destroy (tray icons).
pub fn new_icon(provider: Provider, is_dark: bool, size: i32) -> HICON {
    let (_, png, pixels) = mark_png(provider, is_dark, size);
    unsafe {
        CreateIconFromResourceEx(png, true, 0x00030000, pixels, pixels, LR_DEFAULTCOLOR)
            .unwrap_or_default()
    }
}

/// A provider mark as an HICON of `size` px, cached for the process lifetime.
pub fn icon(provider: Provider, is_dark: bool, size: i32) -> HICON {
    // At most 6 x 29 small icons; DPI and theme changes reuse earlier entries.
    static CACHE: Mutex<[[isize; SIZE_COUNT]; 6]> = Mutex::new([[0; SIZE_COUNT]; 6]);
    let (index, png, pixels) = mark_png(provider, is_dark, size);
    let slot = variant(provider, is_dark);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache[slot][index] == 0 {
        cache[slot][index] = unsafe {
            CreateIconFromResourceEx(png, true, 0x00030000, pixels, pixels, LR_DEFAULTCOLOR)
                .map(|icon| icon.0 as isize)
                .unwrap_or(0)
        };
    }
    HICON(cache[slot][index] as *mut _)
}

pub fn draw(hdc: HDC, x: i32, y: i32, size: i32, provider: Provider, is_dark: bool) {
    let handle = icon(provider, is_dark, size);
    if !handle.is_invalid() {
        unsafe {
            let _ = DrawIconEx(hdc, x, y, handle, size, size, 0, HBRUSH::default(), DI_NORMAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawn_size_has_its_own_rendering() {
        for size in MIN_SIZE..=MAX_SIZE {
            for (provider, is_dark) in [
                (Provider::Claude, true),
                (Provider::Claude, false),
                (Provider::Codex, true),
                (Provider::Codex, false),
                (Provider::Antigravity, true),
                (Provider::Antigravity, false),
            ] {
                let (_, png, pixels) = mark_png(provider, is_dark, size);
                assert_eq!(pixels, size);
                assert_eq!(&png[1..4], b"PNG");
                // IHDR width and height are big-endian u32 at bytes 16..24.
                let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
                let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
                assert_eq!((width, height), (size as u32, size as u32));
            }
        }
    }
}
