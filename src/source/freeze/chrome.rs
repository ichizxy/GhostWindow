//! Reuse only the reviewed Chrome instance's own singleton directory.
//! No command-line replay, profile copying or process-wide exit commands.
use super::*;

pub(super) fn valid_directory(dir: &str) -> bool {
    let path = Path::new(dir);
    !dir.contains(['"', '\0'])
        && !dir.ends_with(['\\', '/'])
        && path.is_absolute()
        && matches!(path.components().next(), Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_)))
        && path.join("Local State").is_file()
}

// Chromium on Windows names its message-only singleton window after its
// user data directory. Fail closed on unknown layouts, never guess Default.
pub(super) fn directory(pid: u32) -> Res<String> {
    let mut h = null_mut();
    let mut result = None;
    // SAFETY: read-only USER queries. Read titles only for the pinned PID.
    unsafe {
        loop {
            h = FindWindowExW(HWND_MESSAGE, h, w!("Chrome_MessageWindow"), null());
            if h.is_null() {
                break;
            }
            let mut owner = 0;
            GetWindowThreadProcessId(h, &mut owner);
            if owner != pid {
                continue;
            }
            let len = GetWindowTextLengthW(h);
            if !(1..32768).contains(&len) {
                continue;
            }
            let mut buf = vec![0; len as usize + 1];
            check(
                GetWindowTextW(h, buf.as_mut_ptr(), len + 1) == len,
                "chrome_profile",
            )?;
            let dir = String::from_utf16(&buf[..len as usize]).map_err(|_| "chrome_profile")?;
            if valid_directory(&dir) {
                check(result.is_none(), "chrome_profile")?;
                result = Some(dir);
            }
        }
    }
    result.ok_or_else(|| "chrome_profile".into())
}

pub(super) fn available(dir: &str) -> Res {
    // Another launch may have acquired the profile during shutdown.
    // SAFETY: read-only search with live, terminated UTF-16 strings.
    let owner = unsafe {
        FindWindowExW(
            HWND_MESSAGE,
            null_mut(),
            w!("Chrome_MessageWindow"),
            wide(dir).as_ptr(),
        )
    };
    check(owner.is_null(), "chrome_taken")
}
