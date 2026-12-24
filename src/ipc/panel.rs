//! Bootstrap the panel and add an explicitly identified window. All later
//! requests use the existing lease token protocol, not HWNDs or titles.
use super::*;
use crate::{Rect, session::CropPolicy};
use std::{
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Threading::*;

pub const MARK: *const u16 = w!("GhostA2_Add_v1");
pub const REOPEN: u32 = WM_APP + 38;
const ADD: usize = 0x41324131;
const ERRORS: &[&str] = &[
    "command",
    "usage",
    "identity",
    "pid",
    "already_managed",
    "unresponsive",
    "region_conflict",
    "confirm_rectangle",
    "unsupported_frame",
    "crop_range",
    "empty_intersection",
    "elevation_required",
    "restore_maximized",
    "changed",
    "guard",
    "restore_failed",
    "permission",
    "hotkey_unavailable",
    "hotkey_duplicate",
    "not_normal",
    "layout",
    "disable_frame",
    "source_lost",
    "busy",
    "set_region",
    "verify_region",
    "pending",
];
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub id: String,
    pub crop: Option<(Rect, CropPolicy)>,
}
pub fn id(a: &Lease) -> String {
    format!("{}.{}.{}.{}", a.pid, a.hwnd, a.tid, a.start)
}
impl Add {
    pub fn target(&self) -> Res<Lease> {
        let mut parts = self.id.split('.');
        let pid = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or("usage")?;
        let h = parts
            .next()
            .and_then(|s| s.parse::<isize>().ok())
            .ok_or("usage")?;
        check(pid != 0 && h != 0 && parts.count() == 2, "usage")?;
        let a = Lease::candidate(h, pid)?;
        check(id(&a) == self.id, "identity")?;
        Ok(a)
    }
}

// WM_COPYDATA is synchronously marshalled by USER32. Responses are a
// positive generation on success, or a stable negative error index.
pub fn accept(l: isize, add: impl FnOnce(Add) -> Res<i64>) -> isize {
    fn parse(l: isize) -> Res<Add> {
        // SAFETY: called only on receipt of synchronous WM_COPYDATA. Reject
        // local posts and unrelated protocols before accessing the payload.
        unsafe {
            check(l != 0 && InSendMessage() != 0, "usage")?;
            let data = &*(l as *const COPYDATASTRUCT);
            check(
                data.dwData == ADD && (1..=1024).contains(&data.cbData) && !data.lpData.is_null(),
                "usage",
            )?;
            let bytes = std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize);
            serde_json::from_slice(bytes).map_err(|_| "usage".into())
        }
    }
    match parse(l).and_then(add) {
        Ok(token) => token as isize,
        Err(e) => {
            let issue = keys::issue(&e);
            let code = issue["error"].as_str().unwrap_or("command");
            -1 - ERRORS.iter().position(|&s| s == code).unwrap_or(0) as isize
        }
    }
}
fn find(include_toolbar: bool) -> Option<(HWND, u32)> {
    // SAFETY: enumerate only matching top-level forms on the current
    // desktop. Other installations must not receive requests for this one.
    unsafe {
        let mut h = null_mut();
        loop {
            h = FindWindowExW(null_mut(), h, w!("GhostA2RustForm"), std::ptr::null());
            if h.is_null() {
                return None;
            }
            if !GetPropW(h, MARK).is_null()
                || (include_toolbar && !GetPropW(h, TOOLBAR_PROPERTY).is_null())
            {
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                if source::same_exe(pid) {
                    return Some((h, pid));
                }
            }
        }
    }
}
// A second interactive launch may reveal our UI, never a managed window.
pub fn reopen() -> bool {
    let Some((h, pid)) = find(true) else {
        return false;
    };
    let mut result = 0;
    // SAFETY: the endpoint belongs to this installation on our desktop.
    // The request carries no pointers and times out if the owner is hung.
    unsafe {
        AllowSetForegroundWindow(pid);
        SendMessageTimeoutW(
            h,
            REOPEN,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            1200,
            &mut result,
        ) != 0
            && result == 1
    }
}
fn open() -> Res<HWND> {
    if let Some((h, _)) = find(false) {
        return Ok(h);
    }
    check(!source::pending(), "pending")?;
    keys::load()?;
    let exe = std::env::current_exe().map_err(|_| "exe")?;
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut command = crate::wide("GhostA2.exe --panel");
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: explicit current executable, fixed mutable command line, no
    // inheritable handles. Inheriting an AI caller's stdout delays EOF until
    // the panel and all guards exit, even when child stdio is redirected.
    unsafe {
        check(
            CreateProcessW(
                path.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                0,
                null(),
                null(),
                &si,
                &mut child,
            ) != 0,
            "panel_start",
        )?;
        CloseHandle(child.hThread);
        let ready = wait_ready(child.hProcess);
        CloseHandle(child.hProcess);
        ready
    }
}
fn wait_ready(child: HANDLE) -> Res<HWND> {
    let start = Instant::now();
    loop {
        if let Some((h, _)) = find(false) {
            return Ok(h);
        }
        // SAFETY: creator holds the process handle until this function returns.
        check(
            unsafe { WaitForSingleObject(child, 20) } == WAIT_TIMEOUT,
            "busy",
        )?;
        check(start.elapsed() < Duration::from_secs(5), "panel_timeout")?;
    }
}
pub fn add(request: Add) -> Res<Lease> {
    let target = request.target()?;
    target.validate()?;
    let h = open()?;
    let mut bytes = serde_json::to_vec(&request).map_err(|_| "usage")?;
    let data = COPYDATASTRUCT {
        dwData: ADD,
        cbData: bytes.len() as u32,
        lpData: bytes.as_mut_ptr().cast(),
    };
    let mut result = 0;
    // SAFETY: both buffers remain live throughout this bounded synchronous call.
    let sent = unsafe {
        SendMessageTimeoutW(
            h,
            WM_COPYDATA,
            0,
            (&raw const data) as isize,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            10000,
            &mut result,
        )
    };
    check(sent != 0, "panel_unavailable")?;
    let token = result as i32;
    if token < 0 {
        return Err(ERRORS
            .get((!token) as usize)
            .copied()
            .unwrap_or("command")
            .into());
    }
    check(token > 0, "busy")?;
    let a = Lease::by_token(token as i64)?;
    check(a.managed && id(&a) == request.id, "identity")?;
    Ok(a)
}
