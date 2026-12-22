//! 虚拟桌面使用物理像素，DIP 以所在显示器左上角为原点。
use crate::PlatformError;
use serde::Serialize;
use windows_sys::Win32::{
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::*,
    UI::HiDpi::*,
};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
impl From<RECT> for Bounds {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Monitor {
    pub device: String,
    pub primary: bool,
    pub bounds: Bounds,
    pub work_area: Bounds,
    pub dpi: u32,
}

impl Monitor {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let r = self.bounds;
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    }
    pub fn physical_to_local_dip(&self, x: i32, y: i32) -> (f64, f64) {
        let k = 96.0 / self.dpi as f64;
        (
            (x as f64 - self.bounds.left as f64) * k,
            (y as f64 - self.bounds.top as f64) * k,
        )
    }
    pub fn local_dip_to_physical(&self, x: f64, y: f64) -> Option<(i32, i32)> {
        let k = self.dpi as f64 / 96.0;
        let convert = |dip: f64, origin: i32| {
            let px = (dip * k + origin as f64).round();
            (i32::MIN as f64..=i32::MAX as f64)
                .contains(&px)
                .then_some(px as i32)
        };
        Some((convert(x, self.bounds.left)?, convert(y, self.bounds.top)?))
    }
}

pub(super) fn with_dpi<T>(
    read: impl FnOnce() -> Result<T, PlatformError>,
) -> Result<T, PlatformError> {
    with_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, read)
}

pub(super) fn with_context<T>(
    context: DPI_AWARENESS_CONTEXT,
    read: impl FnOnce() -> Result<T, PlatformError>,
) -> Result<T, PlatformError> {
    struct Guard(DPI_AWARENESS_CONTEXT);
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: 局部守卫只在调用线程释放，恢复该线程的原上下文。
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
    // SAFETY: 使用系统预定义上下文，不改变进程默认值。
    let old = unsafe { SetThreadDpiAwarenessContext(context) };
    if old.is_null() {
        return Err(PlatformError::last("SetThreadDpiAwarenessContext"));
    }
    let _guard = Guard(old);
    read()
}

pub fn monitors() -> Result<Vec<Monitor>, PlatformError> {
    unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // SAFETY: EnumDisplayMonitors 同步回调，data 指向本次调用独占的 Vec。
        unsafe {
            (*(data as *mut Vec<HMONITOR>)).push(h);
        }
        1
    }
    with_dpi(|| {
        let mut handles = Vec::<HMONITOR>::new();
        // SAFETY: 无筛选矩形和 DC，向同步回调借出局部 Vec。
        if unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(collect),
                std::ptr::addr_of_mut!(handles) as LPARAM,
            )
        } == 0
        {
            return Err(PlatformError::last("EnumDisplayMonitors"));
        }
        handles.into_iter().map(read_monitor).collect()
    })
}
pub(super) fn read_monitor(h: HMONITOR) -> Result<Monitor, PlatformError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let (mut x, mut y) = (0, 0);
    // SAFETY: MONITORINFO 是 EXW 的首字段；传入完整长度及有效可写的 DPI 存储。
    unsafe {
        if GetMonitorInfoW(h, (&raw mut info).cast()) == 0 {
            return Err(PlatformError::last("GetMonitorInfoW"));
        }
        let hr = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        if hr < 0 || x == 0 {
            return Err(PlatformError {
                operation: "GetDpiForMonitor",
                code: hr as u32,
            });
        }
    }
    let m = info.monitorInfo;
    Ok(Monitor {
        device: crate::wide(&info.szDevice),
        primary: m.dwFlags & 1 != 0,
        bounds: m.rcMonitor.into(),
        work_area: m.rcWork.into(),
        dpi: x,
    })
}

#[test]
fn mixed_dpi_negative_origin() {
    let bounds = Bounds {
        left: -1920,
        top: -200,
        right: 0,
        bottom: 880,
    };
    let m = Monitor {
        device: String::new(),
        primary: false,
        bounds,
        work_area: bounds,
        dpi: 144,
    };
    assert!(m.contains(-1920, -200));
    assert!(!m.contains(0, 0));
    assert_eq!(m.physical_to_local_dip(-1770, -50), (100., 100.));
    assert_eq!(m.local_dip_to_physical(100., 100.), Some((-1770, -50)));
    assert_eq!(m.local_dip_to_physical(f64::NAN, 0.), None);
    for dpi in [96, 120, 144, 192] {
        let screen = Monitor { dpi, ..m.clone() };
        let (x, y) = screen.physical_to_local_dip(-753, 701);
        assert_eq!(screen.local_dip_to_physical(x, y), Some((-753, 701)));
    }
}
