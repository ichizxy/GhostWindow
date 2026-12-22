//! 在看护线程接收 Explorer 的 TaskbarCreated 广播。每次调用都重新获取 COM 对象，
//! 避免复用已断开的 Explorer；不设置 TOOLWINDOW，不改变 Alt+Tab 的窗口资格。
use super::{Fault, Result};
use ::windows::Win32::{
    Foundation::HWND as ComHwnd,
    System::Com::*,
    UI::Shell::{ITaskbarList, TaskbarList},
};
use std::{
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*},
    core::w,
};

pub(super) fn tab(show: bool, target: impl FnOnce() -> Result<HWND>) -> Result<()> {
    let error = |e: ::windows::core::Error| Fault::Taskbar(e.code().0 as u32);
    // SAFETY: 只在看护或抢救专用线程调用。COM 指针在 CoUninitialize 之前于本线程释放。
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(error)?;
        let result = (|| {
            let taskbar: ITaskbarList =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).map_err(error)?;
            taskbar.HrInit().map_err(error)?;
            // COM 初始化可能阻塞或重入，取得接口后再核验目标。
            let hwnd = target()?;
            if show {
                taskbar.AddTab(ComHwnd(hwnd))
            } else {
                taskbar.DeleteTab(ComHwnd(hwnd))
            }
            .map_err(error)
        })();
        CoUninitialize();
        result
    }
}

pub(super) struct Shell {
    window: HWND,
    created: u32,
}

unsafe extern "system" fn broadcast(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: 本类唯一的隐藏顶层窗只在用户数据中存放非零消息编号，0 表示需要重放。
    unsafe {
        if msg != 0 && msg == GetWindowLongPtrW(h, GWLP_USERDATA) as u32 {
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            return 0;
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

impl Shell {
    pub(super) fn new() -> Result<Self> {
        // SAFETY: 每个看护实例只创建一次，类名为常量，窗口仅在创建线程访问且从不显示。
        unsafe {
            let created = RegisterWindowMessageW(w!("TaskbarCreated"));
            let class = WNDCLASSW {
                lpfnWndProc: Some(broadcast),
                hInstance: GetModuleHandleW(null()),
                lpszClassName: w!("GhostWindow.Parking.Shell"),
                ..Default::default()
            };
            if created == 0 || RegisterClassW(&class) == 0 {
                return Err(Fault::Taskbar(GetLastError()));
            }
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.lpszClassName,
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                class.hInstance,
                null(),
            );
            if window.is_null() {
                return Err(Fault::Taskbar(GetLastError()));
            }
            SetWindowLongPtrW(window, GWLP_USERDATA, created as isize);
            Ok(Self { window, created })
        }
    }

    pub(super) fn wait(&self, parent: &OwnedHandle) -> Result<bool> {
        // SAFETY: 进程句柄在等待期间借用；仅在此线程泵消息。定时检查一次源的激活与管道 EOF。
        unsafe {
            let raw = parent.as_raw_handle();
            if MsgWaitForMultipleObjectsEx(1, &raw, 125, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                == WAIT_FAILED
            {
                return Err(Fault::Channel(GetLastError()));
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            if IsWindow(self.window) == 0 {
                return Err(Fault::Taskbar(ERROR_INVALID_WINDOW_HANDLE));
            }
            let changed = GetWindowLongPtrW(self.window, GWLP_USERDATA) == 0;
            if changed {
                SetWindowLongPtrW(self.window, GWLP_USERDATA, self.created as isize);
            }
            Ok(changed)
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        // SAFETY: 本线程独占窗口；类随独立进程退出释放。
        unsafe {
            DestroyWindow(self.window);
        }
    }
}
