//! Reproduce taskbar crowding with distinct, temporary application groups.
#[allow(dead_code)]
#[path = "../src/native_interop.rs"]
mod native_interop;
use native_interop::*;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Children(Vec<std::process::Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
unsafe fn snapshot() -> Option<(usize, usize, (i32, i32, i32, i32))> {
    for bar in find_taskbars() {
        if let Ok(hwnd) = FindWindowExW(bar.hwnd, None, w!("CodexUsage"), None) {
            let r = get_window_rect_safe(hwnd)?;
            return Some((
                hwnd.0 as usize,
                bar.hwnd.0 as usize,
                (r.left, r.top, r.right, r.bottom),
            ));
        }
    }
    None
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--child") {
        unsafe {
            let id = wide_str(&format!("CodexUsage.PositionTest.{}", args[2]));
            SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())).unwrap();
            let title = wide_str(&format!("Temporary taskbar test {}", args[2]));
            let hwnd = CreateWindowExW(
                WS_EX_APPWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                20,
                20,
                260,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let until = Instant::now() + Duration::from_secs(45);
            while Instant::now() < until {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = DestroyWindow(hwnd);
        }
        return;
    }
    let before = unsafe { snapshot() }.expect("widget not found");
    println!("before: {before:?}");
    let mut children = Children(Vec::new());
    let exe = std::env::current_exe().unwrap();
    let mut changes = Vec::new();
    for n in 0..16 {
        children.0.push(
            std::process::Command::new(&exe)
                .args(["--child", &n.to_string()])
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_millis(400));
        let state = unsafe { snapshot() };
        println!("apps={}: {state:?}", n + 1);
        if state != Some(before) {
            changes.push((n + 1, state));
        }
    }
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        let state = unsafe { snapshot() };
        if state != Some(before) {
            changes.push((16, state));
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(children);
    std::thread::sleep(Duration::from_secs(2));
    let after = unsafe { snapshot() };
    println!("after cleanup: {after:?}; changes={changes:?}");
    assert!(
        changes.is_empty() && after == Some(before),
        "taskbar crowding changed widget placement"
    );
}
