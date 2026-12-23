use super::*;
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
pub(crate) struct Row {
    pub a: Lease,
    pub label: String,
    pub title: String,
}
unsafe extern "system" fn enumerate(h: HWND, data: isize) -> i32 {
    // SAFETY: EnumWindows invokes synchronously with a pointer to our local list.
    unsafe {
        if IsWindowVisible(h) != 0 {
            (*(data as *mut Vec<HWND>)).push(h);
        }
    }
    1
}
pub(super) fn label(a: &Lease) -> String {
    let name = &a.app;
    let pid = a.pid;
    let rights = if a.elevated {
        t!("admin_badge")
    } else if a.elevation_known {
        "".into()
    } else {
        t!("unknown_badge")
    };
    let state = if a.was_minimized {
        t!("min_badge")
    } else if a.was_maximized {
        t!("max_badge")
    } else {
        "".into()
    };
    format!("{name}   ·   {pid}{state}{rights}")
}
pub(crate) fn rows() -> Vec<Row> {
    for_pid(None)
}
pub(crate) fn for_pid(filter: Option<u32>) -> Vec<Row> {
    let mut windows: Vec<HWND> = vec![];
    // SAFETY: handles are read-only probes; each is revalidated before use.
    unsafe {
        EnumWindows(Some(enumerate), (&mut windows as *mut Vec<HWND>) as isize);
        let only = std::env::var("GHOST_A2_TEST_PID").unwrap_or_default();
        let mut rows: Vec<_> = windows
            .into_iter()
            .filter_map(|h| {
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                if pid == std::process::id()
                    || filter.is_some_and(|id| id != pid)
                    || (!only.is_empty() && pid.to_string() != only)
                {
                    return None;
                }
                let mut text = [0; 512];
                let n = GetWindowTextW(h, text.as_mut_ptr(), 512);
                if n == 0 {
                    return None;
                }
                let title = String::from_utf16_lossy(&text[..n as usize]);
                let a = Lease::candidate(h as isize, pid).ok()?;
                let label = label(&a);
                Some(Row { a, label, title })
            })
            .collect();
        rows.sort_by_key(|r| !r.label.starts_with("chrome   ·"));
        rows
    }
}
// None cancels; Some(true) also removes the non-client frame.
pub fn confirm(owner: HWND, frame: bool, label: &str) -> Option<bool> {
    let (prompt, buttons) = if frame {
        (
            t!("confirm_frame").into_owned(),
            MB_YESNOCANCEL | MB_DEFBUTTON3,
        )
    } else {
        (
            t!("confirm_rect", title = label).into_owned(),
            MB_YESNO | MB_DEFBUTTON2,
        )
    };
    // SAFETY: both string buffers live until the modal prompt returns.
    let answer = unsafe {
        MessageBoxW(
            owner,
            wide(&prompt).as_ptr(),
            wide(&t!("confirm_title")).as_ptr(),
            buttons | MB_ICONWARNING,
        )
    };
    (answer == IDYES || (frame && answer == IDNO)).then_some(frame && answer == IDYES)
}
pub(super) fn begin(row: &Row, whole: bool) -> Res<Lease> {
    let old = &row.a;
    let mut a = Lease::candidate(old.hwnd, old.pid)?;
    check(
        a.start == old.start && a.cls == old.cls && a.tid == old.tid,
        "identity",
    )?;
    a.whole = whole;
    a.validate()?;
    check(a.was_minimized == old.was_minimized, &t!("window_changed"))?;
    if !a.was_minimized {
        a.probe()?;
    }
    Ok(a)
}
pub(super) fn restart(h: HWND) -> Res {
    let exe = std::env::current_exe().map_err(|_| t!("restart_failed").into_owned())?;
    let path = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    // SAFETY: run only this executable and only after explicit button activation.
    unsafe {
        let result = ShellExecuteW(
            h,
            windows_sys::w!("runas"),
            path(&exe).as_ptr(),
            windows_sys::w!("--restarted"),
            path(
                exe.parent()
                    .ok_or_else(|| t!("restart_failed").into_owned())?,
            )
            .as_ptr(),
            SW_SHOW,
        );
        if result as isize <= 32 {
            return Err(if GetLastError() == ERROR_CANCELLED {
                t!("restart_cancelled")
            } else {
                t!("restart_error")
            }
            .into());
        }
        Ok(())
    }
}
pub(super) fn problem(e: &str) -> String {
    match e {
        "source_minimized" => t!("source_min").into_owned(),
        "source_lost" | "identity" | "reused" => t!("source_lost").into_owned(),
        "guard_exited" => t!("guard_exited").into_owned(),
        "not_normal" | "placement_changed" => t!("placement_changed").into_owned(),
        "selection_cancelled" => t!("cancel_min").into_owned(),
        "unsupported_frame" | "disable_frame" => t!("frame_error").into_owned(),
        "set_region" | "verify_region" | "region_conflict" => t!("crop_error").into_owned(),
        "elevation_required" => t!("elevate").into_owned(),
        "restore_maximized" => t!("restore_max").into_owned(),
        "changed" | "layout" => t!("source_changed").into_owned(),
        "process_query" | "permission" => t!("access_denied").into_owned(),
        _ if e.starts_with('{') => keys::detail(e),
        _ => t!("cannot_manage", error = e).into_owned(),
    }
}
