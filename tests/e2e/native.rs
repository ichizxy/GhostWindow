use ghost_protocol::{Error, WindowQuery};
use ghost_window::{checked_snapshot, identity, monitors, windows};
use windows_sys::{
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
    core::w,
};

struct TestWindow(HWND);
impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: 测试线程仅销毁自己创建的窗口。
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

#[test]
#[ignore = "需要交互式 Windows 桌面；创建并销毁测试进程自己的隐藏窗口"]
fn hidden_window_lifecycle() {
    // SAFETY: 使用系统 STATIC 类、静态 UTF-16 字符串和空父句柄，不显示也不激活窗口。
    let h = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Ghost 测试窗口"),
            WS_POPUP,
            10,
            10,
            320,
            240,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!h.is_null());
    let guard = TestWindow(h);
    let mut q = WindowQuery {
        pid: Some(std::process::id()),
        title: Some("gHoSt 测试".to_string()),
        ..Default::default()
    };
    assert!(windows(&q).unwrap().is_empty());
    q.hwnd = Some(h as u64);
    let rows = windows(&q).unwrap();
    assert_eq!(rows.len(), 1);
    let s = &rows[0];
    assert!(!s.visible);
    assert_eq!(s.title, "Ghost 测试窗口");
    assert!(s.bounds.right > s.bounds.left && s.bounds.bottom > s.bounds.top);
    assert!(
        monitors()
            .unwrap()
            .iter()
            .any(|m| m.device == s.monitor && m.dpi == s.monitor_dpi)
    );
    let mut key = identity(s).unwrap();
    assert_eq!(key.pid, std::process::id());
    assert!(key.created_at > 0);
    assert_eq!(checked_snapshot(s.hwnd, key).unwrap().class, s.class);
    key.created_at += 1;
    assert!(matches!(checked_snapshot(s.hwnd, key), Err(Error::Missing)));
    q.pid = Some(0);
    assert!(windows(&q).unwrap().is_empty());
    drop(guard);
    q.pid = None;
    assert!(windows(&q).unwrap().is_empty());
}
