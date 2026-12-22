use crate::{Bounds, PlatformError, desktop, wide};
use serde::Serialize;
use std::{
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::Command,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{RemoteDesktop::ProcessIdToSessionId, Threading::*},
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

pub fn background_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

pub fn login_session() -> Result<u32, PlatformError> {
    let mut session = 0;
    // SAFETY: 只查询本进程所在登录会话。
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(PlatformError::last("ProcessIdToSessionId"));
    }
    Ok(session)
}

pub fn process_created_at(pid: u32) -> Result<u64, PlatformError> {
    // SAFETY: 仅请求查询权限，非空返回值由临时 OwnedHandle 唯一管理。
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return Err(PlatformError::last("OpenProcess"));
        }
        birth_time(&OwnedHandle::from_raw_handle(handle))
    }
}

#[derive(Debug, Serialize)]
pub struct ProcessInfo {
    pub pid: u32,
    /// FILETIME 用十进制字符串传输，避免 JavaScript 丢失精度。
    #[serde(serialize_with = "filetime")]
    pub created_at: Option<u64>,
    pub image: Option<String>,
    pub error: Option<PlatformError>,
}

fn filetime<S: serde::Serializer>(v: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
    v.map(|n| n.to_string()).serialize(s)
}

pub(super) fn birth_time(handle: &OwnedHandle) -> Result<u64, PlatformError> {
    let (mut birth, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: 句柄仍由调用方持有，四个 FILETIME 只在同步查询中借出。
    if unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &mut birth,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(PlatformError::last("GetProcessTimes"));
    }
    Ok(((birth.dwHighDateTime as u64) << 32) | birth.dwLowDateTime as u64)
}

fn process(pid: u32) -> ProcessInfo {
    let mut p = ProcessInfo {
        pid,
        created_at: None,
        image: None,
        error: None,
    };
    // SAFETY: 仅请求查询权限，非空返回值立即交给 OwnedHandle 唯一管理。
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            p.error = Some(PlatformError::last("OpenProcess"));
            return p;
        }
        let handle = OwnedHandle::from_raw_handle(h);
        match birth_time(&handle) {
            Ok(created) => p.created_at = Some(created),
            Err(e) => p.error = Some(e),
        }
        let mut path = [0u16; 32768];
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(handle.as_raw_handle(), 0, path.as_mut_ptr(), &mut len) != 0 {
            p.image = Some(String::from_utf16_lossy(&path[..len as usize]));
        } else if p.error.is_none() {
            p.error = Some(PlatformError::last("QueryFullProcessImageNameW"));
        }
    }
    p
}

#[derive(Debug, Serialize)]
pub struct Placement {
    pub flags: u32,
    pub show_cmd: u32,
    pub normal: Bounds,
    pub min_position: [i32; 2],
    pub max_position: [i32; 2],
}

#[derive(Debug, Serialize)]
pub struct WindowSnapshot {
    pub hwnd: u64,
    pub owner_hwnd: Option<u64>,
    pub thread_id: u32,
    pub title: String,
    pub class: String,
    pub process: ProcessInfo,
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub cloaked: Option<bool>,
    pub topmost: bool,
    pub style: u32,
    pub ex_style: u32,
    pub bounds: Bounds,
    pub frame: Option<Bounds>,
    pub client: Option<Bounds>,
    pub placement: Placement,
    pub monitor: String,
    pub monitor_dpi: u32,
    pub window_dpi: u32,
}

pub(super) fn owner(h: HWND) -> Result<(u32, u32), PlatformError> {
    let mut pid = 0;
    // SAFETY: h 是不解引用的窗口标识；无效时 API 返回 0。
    let tid = unsafe { GetWindowThreadProcessId(h, &mut pid) };
    if tid == 0 {
        Err(PlatformError::last("GetWindowThreadProcessId"))
    } else {
        Ok((tid, pid))
    }
}

pub fn snapshot(hwnd: u64) -> Result<WindowSnapshot, PlatformError> {
    let value = usize::try_from(hwnd).map_err(|_| PlatformError {
        operation: "HWND",
        code: ERROR_INVALID_WINDOW_HANDLE,
    })?;
    desktop::with_dpi(|| {
        read(value as HWND, false, &|_, _, _| true)?.ok_or(PlatformError {
            operation: "HWND",
            code: ERROR_INVALID_WINDOW_HANDLE,
        })
    })
}

fn read(
    h: HWND,
    regular: bool,
    filter: &impl Fn(u64, u32, &str) -> bool,
) -> Result<Option<WindowSnapshot>, PlatformError> {
    let (thread_id, pid) = owner(h)?;
    let hwnd = h as u64;
    // SAFETY: 仅使用查询 API，所有结构已初始化，缓冲区以各自 API 要求的字节或字符计数。
    unsafe {
        let visible = IsWindowVisible(h) != 0;
        let ex_style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let owned = GetWindow(h, GW_OWNER);
        if regular
            && (!visible
                || h == GetShellWindow()
                || ex_style & WS_EX_TOOLWINDOW != 0
                || (!owned.is_null() && ex_style & WS_EX_APPWINDOW == 0))
        {
            return Ok(None);
        }
        let mut cloak = 0u32;
        let cloaked = (DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED as u32,
            (&raw mut cloak).cast(),
            size_of_val(&cloak) as u32,
        ) >= 0)
            .then_some(cloak != 0);
        if regular && cloaked == Some(true) {
            return Ok(None);
        }
        let mut text = vec![0u16; GetWindowTextLengthW(h).clamp(0, 32767) as usize + 1];
        GetWindowTextW(h, text.as_mut_ptr(), text.len() as i32);
        let title = wide(&text);
        if (regular && title.trim().is_empty()) || !filter(hwnd, pid, &title) {
            return Ok(None);
        }
        let mut class = [0u16; 256];
        GetClassNameW(h, class.as_mut_ptr(), class.len() as i32);
        let mut bounds = RECT::default();
        if GetWindowRect(h, &mut bounds) == 0 {
            return Err(PlatformError::last("GetWindowRect"));
        }
        let mut frame = RECT::default();
        let frame = (DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut frame).cast(),
            size_of_val(&frame) as u32,
        ) >= 0)
            .then(|| frame.into());
        let mut client = RECT::default();
        let mut origin = POINT::default();
        let client = (GetClientRect(h, &mut client) != 0 && ClientToScreen(h, &mut origin) != 0)
            .then(|| Bounds {
                left: origin.x,
                top: origin.y,
                right: origin.x.saturating_add(client.right),
                bottom: origin.y.saturating_add(client.bottom),
            });
        let mut p = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(h, &mut p) == 0 {
            return Err(PlatformError::last("GetWindowPlacement"));
        }
        let monitor = desktop::read_monitor(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))?;
        let window_dpi = GetDpiForWindow(h);
        let result = WindowSnapshot {
            hwnd,
            thread_id,
            title,
            class: wide(&class),
            process: process(pid),
            owner_hwnd: (!owned.is_null()).then_some(owned as u64),
            visible,
            cloaked,
            ex_style,
            style: GetWindowLongW(h, GWL_STYLE) as u32,
            topmost: ex_style & WS_EX_TOPMOST != 0,
            minimized: IsIconic(h) != 0,
            maximized: IsZoomed(h) != 0,
            bounds: bounds.into(),
            frame,
            client,
            monitor: monitor.device,
            monitor_dpi: monitor.dpi,
            window_dpi,
            placement: Placement {
                flags: p.flags,
                show_cmd: p.showCmd,
                normal: p.rcNormalPosition.into(),
                min_position: [p.ptMinPosition.x, p.ptMinPosition.y],
                max_position: [p.ptMaxPosition.x, p.ptMaxPosition.y],
            },
        };
        if owner(h)? != (thread_id, pid) || window_dpi == 0 {
            return Err(PlatformError {
                operation: "snapshot",
                code: ERROR_INVALID_WINDOW_HANDLE,
            });
        }
        Ok(Some(result))
    }
}

/// 只在回调中收集 HWND；标题与进程查询在枚举完成后执行。
pub fn enumerate(
    target: Option<u64>,
    regular: bool,
    filter: impl Fn(u64, u32, &str) -> bool,
) -> Result<Vec<WindowSnapshot>, PlatformError> {
    unsafe extern "system" fn collect(h: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumWindows 不保留指针，当前同步回调独占列表。
        unsafe {
            (*(data as *mut Vec<HWND>)).push(h);
        }
        1
    }
    desktop::with_dpi(|| {
        let mut handles = Vec::<HWND>::new();
        // SAFETY: handles 在同步枚举完成前始终有效。
        if unsafe { EnumWindows(Some(collect), (&raw mut handles) as LPARAM) } == 0 {
            return Err(PlatformError::last("EnumWindows"));
        }
        let mut results = Vec::new();
        for h in handles {
            if target.is_some_and(|id| id != h as u64) {
                continue;
            }
            match read(h, regular, &filter) {
                Ok(Some(s)) => results.push(s),
                Ok(None) => (),
                Err(e) if e.code == ERROR_INVALID_WINDOW_HANDLE || owner(h).is_err() => (),
                Err(e) => return Err(e),
            }
        }
        Ok(results)
    })
}
