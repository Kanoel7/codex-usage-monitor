//! Read-only native layout probe: cargo run --example taskbar_layout -- --verify-right
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe fn class(hwnd: HWND) -> String {
    let mut name = [0u16; 128];
    let len = GetClassNameW(hwnd, &mut name);
    String::from_utf16_lossy(&name[..len as usize])
}

unsafe fn rect(hwnd: HWND) -> RECT {
    let mut result = RECT::default();
    GetWindowRect(hwnd, &mut result).unwrap();
    result
}

unsafe extern "system" fn children(hwnd: HWND, _: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd).as_bool() {
        let r = rect(hwnd);
        println!(
            "  {}: ({}, {})-({}, {})",
            class(hwnd),
            r.left,
            r.top,
            r.right,
            r.bottom
        );
    }
    BOOL(1)
}

unsafe extern "system" fn taskbars(hwnd: HWND, param: LPARAM) -> BOOL {
    let name = class(hwnd);
    if name != "Shell_TrayWnd" && name != "Shell_SecondaryTrayWnd" {
        return BOOL(1);
    }
    let r = rect(hwnd);
    println!(
        "{name}: ({}, {})-({}, {})",
        r.left, r.top, r.right, r.bottom
    );
    let _ = EnumChildWindows(hwnd, Some(children), LPARAM(0));
    let widget_name: Vec<u16> = "CodexUsage".encode_utf16().chain(Some(0)).collect();
    let tray_name: Vec<u16> = "TrayNotifyWnd".encode_utf16().chain(Some(0)).collect();
    if let Ok(widget) = FindWindowExW(
        hwnd,
        HWND::default(),
        PCWSTR(widget_name.as_ptr()),
        PCWSTR::null(),
    ) {
        let w = rect(widget);
        for (label, x, y) in [
            ("empty_top", w.right - w.left - 2, 1),
            ("empty_right", w.right - w.left - 2, (w.bottom - w.top) / 2),
            ("bar", 80, (w.bottom - w.top) / 2),
            ("handle", 1, (w.bottom - w.top) / 2),
        ] {
            let hit = WindowFromPoint(POINT {
                x: w.left + x,
                y: w.top + y,
            });
            println!("hit {label}: {} (widget={})", class(hit), hit == widget);
        }
        if param.0 != 0 {
            let verified = &mut *(param.0 as *mut bool);
            let tray = FindWindowExW(
                hwnd,
                HWND::default(),
                PCWSTR(tray_name.as_ptr()),
                PCWSTR::null(),
            )
            .unwrap();
            let t = rect(tray);
            *verified =
                w.left > t.left - (w.right - w.left) && w.left >= r.left && w.right <= r.right;
            println!("right_of_previous_stop={verified}");
        }
    }
    BOOL(1)
}

fn main() {
    let verify = std::env::args().any(|arg| arg == "--verify-right");
    let mut verified = false;
    unsafe {
        let _ = EnumWindows(
            Some(taskbars),
            if verify {
                LPARAM(&mut verified as *mut bool as isize)
            } else {
                LPARAM(0)
            },
        );
    }
    if verify && !verified {
        std::process::exit(1);
    }
}
