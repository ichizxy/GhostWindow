use crate::{Rect, Res, check, runtime::dir, wide};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    process,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Security::*,
        System::Threading::*,
        UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};
mod effects;
pub mod freeze;
mod journal;
mod opacity;
mod region;
mod status;
mod switcher;
pub use journal::{Guard, pending, persist, records, recover, watch};
use region::{Shape, read};

fn ioerr(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms))
}
fn rect(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        w: r.right.saturating_sub(r.left),
        h: r.bottom.saturating_sub(r.top),
    }
}
fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    Rect {
        x,
        y,
        w: ((a.x + a.w).min(b.x + b.w) - x).max(0),
        h: ((a.y + a.h).min(b.y + b.h) - y).max(0),
    }
}
pub fn bounds(hwnd: isize) -> Res<Rect> {
    let mut r = RECT::default();
    // SAFETY: writable RECT; HWND validated by USER.
    check(
        unsafe { GetWindowRect(hwnd as HWND, &mut r) } != 0,
        "bounds",
    )?;
    Ok(rect(r))
}
pub fn top(hwnd: isize) -> bool {
    // SAFETY: read-only window query.
    unsafe { GetWindowLongW(hwnd as HWND, GWL_EXSTYLE) & 8 != 0 }
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: unique non-pseudo handle.
        unsafe {
            if !self.0.is_null() {
                CloseHandle(self.0);
            }
        }
    }
}
fn opened(pid: u32, wait: bool) -> Res<Handle> {
    // SAFETY: query-only process handle with optional synchronization.
    let h = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | if wait { 0x100000 } else { 0 },
            0,
            pid,
        )
    };
    check(!h.is_null(), "process_query")?;
    Ok(Handle(h))
}
fn created(p: HANDLE) -> Res<i64> {
    let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
    // SAFETY: caller holds process handle and all outputs are initialized.
    check(
        unsafe { GetProcessTimes(p, &mut a, &mut b, &mut c, &mut d) } != 0
            && b.dwLowDateTime == 0
            && b.dwHighDateTime == 0,
        "process_query",
    )?;
    Ok((a.dwHighDateTime as i64) << 32 | a.dwLowDateTime as i64)
}
fn elevation(p: HANDLE) -> Option<bool> {
    let (mut t, mut v, mut n) = (null_mut(), 0u32, 0u32);
    // SAFETY: query only; TOKEN_ELEVATION holds one DWORD.
    unsafe {
        if OpenProcessToken(p, TOKEN_QUERY, &mut t) == 0 {
            return None;
        }
        let token = Handle(t);
        (GetTokenInformation(token.0, TokenElevation, (&raw mut v).cast(), 4, &mut n) != 0)
            .then_some(v != 0)
    }
}
pub fn admin() -> bool {
    // SAFETY: pseudo handle valid for this process.
    unsafe { elevation(GetCurrentProcess()).unwrap_or(false) }
}
pub fn owner_ok(a: &Lease) -> bool {
    opened(a.owner, false).and_then(|p| created(p.0)) == Ok(a.owner_start)
}
fn image_path(p: HANDLE) -> Res<String> {
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: size matches writable UTF-16 capacity.
    check(
        unsafe { QueryFullProcessImageNameW(p, 0, path.as_mut_ptr(), &mut len) } != 0,
        "process_query",
    )?;
    String::from_utf16(&path[..len as usize]).map_err(|_| "process_query".into())
}
pub fn same_exe(pid: u32) -> bool {
    let Ok(p) = opened(pid, false) else {
        return false;
    };
    let Ok(path) = image_path(p.0) else {
        return false;
    };
    // SAFETY: pseudo handle for this process.
    image_path(unsafe { GetCurrentProcess() }).is_ok_and(|ours| ours.eq_ignore_ascii_case(&path))
}
fn name(p: HANDLE) -> Res<String> {
    stem(&image_path(p)?)
}
fn stem(path: &str) -> Res<String> {
    Ok(std::path::Path::new(&path)
        .file_stem()
        .ok_or("process_query")?
        .to_string_lossy()
        .to_ascii_lowercase())
}
fn class(h: HWND) -> Res<String> {
    let mut s = [0; 256];
    // SAFETY: size includes terminator.
    let n = unsafe { GetClassNameW(h, s.as_mut_ptr(), 256) };
    check(n > 0, "class")?;
    Ok(String::from_utf16_lossy(&s[..n as usize]))
}
// Keep the generation marker stable across upgrades.
pub(super) const KEY: *const u16 = w!("GhostA2_151005_Lease");
#[derive(Default, Serialize, Deserialize)]
pub struct Lease {
    #[serde(skip)]
    pub app: String,
    #[serde(skip)]
    pub image: String,
    #[serde(default)]
    pub managed: bool,
    pub hwnd: isize,
    pub pid: u32,
    pub tid: u32,
    pub owner: u32,
    pub start: i64,
    pub token: i64,
    pub cls: String,
    pub bounds: Rect,
    pub was_minimized: bool,
    #[serde(default)]
    pub was_maximized: bool,
    pub elevated: bool,
    pub elevation_known: bool,
    pub whole: bool,
    pub assume: bool,
    pub default_frame: bool,
    #[serde(skip)]
    pub hidden: bool,
    #[serde(skip)]
    pub alpha_hide: bool,
    #[serde(skip)]
    opacity: u8,
    #[serde(skip)]
    pub hover: bool,
    #[serde(skip)]
    pub no_tab: bool,
    #[serde(skip)]
    pub no_switcher: bool,
    owner_start: i64,
    controller_elevated: bool,
    dpi: u32,
    ex: i32,
    client: Rect,
    original: Shape,
    nc: Option<i32>,
    corner: Option<i32>,
    border: Option<i32>,
    #[serde(skip)]
    crop: Shape,
    #[serde(skip)]
    part: Rect,
    #[serde(skip)]
    chrome_watch: Option<region::ChromeWatch>,
    // Only the live controller keeps a process open. Recovery and CLI queries
    // must resolve their own handles from the journal.
    #[serde(skip)]
    process: Option<Handle>,
    #[serde(skip)]
    hit_region: Option<region::Region>,
}
impl Lease {
    fn h(&self) -> HWND {
        self.hwnd as HWND
    }
    pub fn iconic(&self) -> bool {
        // SAFETY: read-only query.
        unsafe { IsIconic(self.h()) != 0 }
    }
    pub fn maximized(&self) -> bool {
        // SAFETY: read-only state query; no change to window placement.
        unsafe { IsZoomed(self.h()) != 0 }
    }
    fn visible(&self) -> bool {
        // SAFETY: read-only query.
        unsafe { IsWindowVisible(self.h()) != 0 }
    }
    fn matches(&self) -> bool {
        let mut p = 0;
        // SAFETY: writable PID output.
        unsafe { GetWindowThreadProcessId(self.h(), &mut p) == self.tid && p == self.pid }
    }
    pub fn candidate(hwnd: isize, pid: u32) -> Res<Self> {
        let h = hwnd as HWND;
        let mut id = 0;
        // SAFETY: writable PID output.
        let tid = unsafe { GetWindowThreadProcessId(h, &mut id) };
        check(tid != 0 && id == pid && pid != process::id(), "pid")?;
        let p = opened(pid, false)?;
        let image = image_path(p.0)?;
        let exe = stem(&image)?;
        check(!"ghosta2 dwm csrss winlogon explorer applicationframehost startmenuexperiencehost shellexperiencehost searchhost textinputhost systemsettings taskmgr".split_whitespace().any(|s|s==exe),"system")?;
        let cls = class(h)?;
        check(
            !cls.starts_with('#') && cls != "Progman" && cls != "WorkerW",
            "special",
        )?;
        let high = elevation(p.0);
        let mut a = Self {
            app: exe,
            image,
            hwnd,
            pid,
            tid,
            cls,
            start: created(p.0)?,
            elevated: high.unwrap_or(false),
            elevation_known: high.is_some(),
            controller_elevated: admin(),
            ..Self::default()
        };
        a.was_minimized = a.iconic();
        a.was_maximized = a.maximized();
        a.normal(true)?;
        Ok(a)
    }
    fn normal(&self, icon: bool) -> Res {
        let h = self.h();
        // SAFETY: window state/style queries only.
        unsafe {
            check(
                GetParent(h).is_null()
                    && IsWindowEnabled(h) != 0
                    && (icon || !self.iconic())
                    && self.attr(14) == Some(0),
                "not_normal",
            )?;
            check(
                GetWindowLongW(h, GWL_STYLE) & 0x40c00000 == 0xc00000
                    && GetWindowLongW(h, GWL_EXSTYLE) & 0x08400020 == 0
                    && (GetWindowLongW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW as i32 == 0
                        || self.token > 0 && self.has("switcher"))
                    && (GetWindowLongW(h, GWL_EXSTYLE) & WS_EX_LAYERED as i32 == 0
                        || self.token > 0 && self.has("layer")),
                "special",
            )
        }
    }
    pub fn identity(&self, leased: bool) -> Res {
        // SAFETY: property values are opaque generation IDs, never dereferenced.
        let prop = unsafe { GetPropW(self.h(), KEY) } as i64;
        check(
            self.matches()
                && class(self.h())? == self.cls
                && prop == if leased { self.token } else { 0 }
                && (!leased || self.token > 0),
            "identity",
        )?;
        let birth = match &self.process {
            Some(p) => created(p.0)?,
            None => created(opened(self.pid, false)?.0)?,
        };
        check(birth == self.start, "reused")
    }
    fn ping(&self) -> Res {
        // SAFETY: WM_NULL has no pointer arguments; abort on hang or destruction.
        check(
            unsafe { SendMessageTimeoutW(self.h(), WM_NULL, 0, 0, 34, 400, null_mut()) } != 0,
            "unresponsive",
        )
    }
    pub fn validate(&self) -> Res {
        check(admin() || !self.elevated, "elevation_required")?;
        self.identity(false)?;
        self.ping()?;
        self.normal(self.was_minimized)?;
        check(
            self.visible()
                && self.iconic() == self.was_minimized
                && self.maximized() == self.was_maximized,
            "changed",
        )?;
        if self.was_minimized {
            let mut s = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            // SAFETY: structure length initialized.
            check(
                unsafe { GetWindowPlacement(self.h(), &mut s) } != 0,
                "placement",
            )?;
            check(s.flags & 2 == 0, "restore_maximized")?;
        }
        Ok(())
    }
    fn layout(&self) -> Res<(u32, Rect)> {
        let mut c = RECT::default();
        // SAFETY: local writable RECT.
        unsafe {
            let dpi = GetDpiForWindow(self.h());
            check(dpi > 0 && GetClientRect(self.h(), &mut c) != 0, "client")?;
            Ok((dpi, rect(c)))
        }
    }
    // The journal owns the original placement. Runtime actions use the live
    // rectangle; ordinary resizes do not invalidate a physical-pixel lease.
    pub fn geometry(&self) -> Res<Rect> {
        self.sample_geometry()?.ok_or_else(|| "not_normal".into())
    }
    pub fn sample_geometry(&self) -> Res<Option<Rect>> {
        if !self.placement_supported() {
            return Ok(None);
        }
        // Whole windows use live physical bounds, not a saved crop or frame.
        // SAFETY: read-only query of the leased HWND.
        check(
            self.whole || unsafe { GetDpiForWindow(self.h()) } == self.dpi,
            "layout",
        )?;
        bounds(self.hwnd).map(Some)
    }
    pub fn placement_supported(&self) -> bool {
        // Whole-window visibility never rewrites the frame. A cropped window
        // must keep the frame for which we captured its original region.
        !self.iconic() && (self.whole || self.maximized() == self.was_maximized)
    }
    fn monitor(b: Rect, flags: u32) -> Res<HMONITOR> {
        let r = RECT {
            left: b.x,
            top: b.y,
            right: b.x + b.w,
            bottom: b.y + b.h,
        };
        // SAFETY: local physical screen rectangle.
        let m = unsafe { MonitorFromRect(&r, flags) };
        check(!m.is_null(), "single_screen")?;
        Ok(m)
    }
    fn work_area(b: Rect) -> Res<Rect> {
        let m = Self::monitor(b, MONITOR_DEFAULTTONEAREST)?;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: selected monitor and initialized writable MONITORINFO.
        check(unsafe { GetMonitorInfoW(m, &mut info) } != 0, "monitor")?;
        Ok(rect(info.rcWork))
    }
    fn sensor_bounds(&self, b: Rect) -> Res<Rect> {
        if !self.maximized() {
            return Ok(b);
        }
        // GetWindowRect includes invisible borders beyond the monitor seam.
        // Derive from live bounds even while the source is hidden.
        Ok(intersect(b, Self::work_area(b)?))
    }
    pub fn probe(&mut self) -> Res {
        self.identity(self.was_minimized)?;
        self.ping()?;
        self.normal(false)?;
        (self.dpi, self.client) = self.layout()?;
        // SAFETY: read-only style.
        self.ex = unsafe { GetWindowLongW(self.h(), GWL_EXSTYLE) };
        self.bounds = bounds(self.hwnd)?;
        let (b, c) = (self.bounds, self.client);
        check(
            c.w > 0 && c.h > 0 && b.w >= c.w && b.h >= c.h,
            "single_screen",
        )?;
        Self::monitor(self.bounds, MONITOR_DEFAULTTONULL)?;
        if self.whole {
            return self.verify_start(self.was_minimized);
        }
        let mut frame = RECT::default();
        // SAFETY: extended frame bounds is a RECT.
        check(
            unsafe { DwmGetWindowAttribute(self.h(), 9, (&raw mut frame).cast(), 16) } == 0,
            "frame",
        )?;
        let f = rect(frame);
        check(
            f.w > 0
                && f.h > 0
                && f.x >= b.x - 2
                && f.y >= b.y - 2
                && frame.right <= b.x + b.w + 2
                && frame.bottom <= b.y + b.h + 2,
            "frame",
        )?;
        self.original = read(self.h())?;
        self.assume = self.original.is_none();
        check(
            self.original.as_ref().is_none_or(|v| !v.is_empty()),
            "empty_source",
        )?;
        self.border = self.attr(34);
        self.corner = self.attr(33);
        self.nc = self.attr(1);
        if self.assume {
            check(
                f.w.abs_diff(b.w) <= self.dpi / 2 && f.h.abs_diff(b.h) <= self.dpi / 2,
                "rectangle",
            )?;
            region::control()?
        }
        for _ in 0..3 {
            pause(40);
            self.verify_start(self.was_minimized)?
        }
        Ok(())
    }
    pub fn verify_start(&self, leased: bool) -> Res {
        self.identity(leased)?;
        self.ping()?;
        self.normal(false)?;
        let b = self.geometry()?;
        check(
            self.visible()
                && self.maximized() == self.was_maximized
                && b == self.bounds
                && self.layout()? == (self.dpi, self.client)
                && top(self.hwnd) == (self.ex & 8 != 0)
                && (self.whole || self.original == read(self.h())?),
            "changed",
        )
    }
}
