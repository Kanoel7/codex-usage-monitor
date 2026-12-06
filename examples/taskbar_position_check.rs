//! Native integration check. --exercise briefly adds a test app and tray icon.
#[allow(dead_code)]
#[path = "../src/native_interop.rs"]
mod native_interop;
use native_interop::*;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Accessibility::NotifyWinEvent;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe fn widget() -> (HWND, HWND, RECT) {
    for bar in find_taskbars() {
        if let Ok(hwnd) = FindWindowExW(bar.hwnd, None, w!("CodexUsage"), None) {
            return (hwnd, bar.hwnd, get_window_rect_safe(hwnd).unwrap());
        }
    }
    panic!("No taskbar widget found");
}

fn pump_for(ms: u64) {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < until {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

struct TestApp {
    hwnd: HWND,
    icon: NOTIFYICONDATAW,
}
impl Drop for TestApp {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.icon);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe fn assert_stable(label: &str, expected: (HWND, HWND, RECT)) {
    let (hwnd, parent, r) = widget();
    assert_eq!(hwnd, expected.0, "{label}: widget changed");
    assert_eq!(parent, expected.1, "{label}: taskbar/monitor changed");
    assert_eq!(
        (r.left, r.top, r.right, r.bottom),
        (
            expected.2.left,
            expected.2.top,
            expected.2.right,
            expected.2.bottom
        ),
        "{label}: widget moved"
    );
    println!(
        "{label}: unchanged ({}, {})-({}, {})",
        r.left, r.top, r.right, r.bottom
    );
}

fn main() {
    unsafe {
        let primary = find_taskbars().into_iter().find(|b| b.is_primary).unwrap();
        let device = taskbar_monitor_device(&primary).unwrap();
        if !std::env::args().any(|arg| arg == "--exercise") {
            let (hwnd, parent, r) = widget();
            println!(
                "{}",
                serde_json::json!({
                    "primary_device":device,
                    "widget_on_primary":parent == primary.hwnd,
                    "widget":[r.left,r.top,r.right,r.bottom],
                    "widget_handle":hwnd.0 as usize,
                    "primary_rect":[primary.rect.left,primary.rect.top,primary.rect.right,primary.rect.bottom]
                })
            );
            return;
        }
        let expected = widget();
        assert_eq!(
            expected.1, primary.hwnd,
            "Widget should be on the requested primary monitor"
        );
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Codex Usage position verification"),
            WS_OVERLAPPEDWINDOW,
            20,
            20,
            320,
            120,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let mut app = TestApp {
            hwnd,
            icon: NOTIFYICONDATAW::default(),
        };
        app.icon.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        app.icon.hWnd = hwnd;
        app.icon.uID = 9001;
        app.icon.uFlags = NIF_ICON | NIF_TIP;
        app.icon.hIcon = LoadIconW(None, IDI_INFORMATION).unwrap();
        for (slot, ch) in app
            .icon
            .szTip
            .iter_mut()
            .zip("Temporary position check".encode_utf16())
        {
            *slot = ch;
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        pump_for(1600);
        assert_stable("new unpinned app", expected);
        assert!(Shell_NotifyIconW(NIM_ADD, &app.icon).as_bool());
        pump_for(1600);
        assert_stable("added tray icon", expected);
        if let Some(tray) = find_child_window(primary.hwnd, "TrayNotifyWnd") {
            NotifyWinEvent(
                native_interop::EVENT_OBJECT_LOCATIONCHANGE,
                tray,
                OBJID_WINDOW.0,
                0,
            );
        }
        pump_for(1000);
        assert_stable("tray location event", expected);
        let _ = PostMessageW(expected.0, WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
        let _ = PostMessageW(expected.0, WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));
        pump_for(1000);
        assert_stable("settings/display revalidation", expected);
        drop(app);
        pump_for(1600);
        assert_stable("closed app and removed tray icon", expected);
    }
}
