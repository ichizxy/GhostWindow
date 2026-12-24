//! Process-wide mutex, executable-relative data directory and bounded diagnostics.
use crate::{Res, check, wide};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::OnceLock,
};
use windows_sys::Win32::{Foundation::*, System::Threading::*};

pub fn dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::current_exe()
            .expect("exe path")
            .parent()
            .unwrap()
            .join("../runtime/A2")
    })
}
// One bounded local trace. Never log window titles, URLs, input or screenshots.
// Diagnostics must not block recovery on a read-only or full disk.
pub fn trace(token: i64, event: &str, detail: &str) {
    use std::{fs::OpenOptions, io::Write, time::SystemTime};
    let path = dir().join("session.jsonl");
    let rotate = path.metadata().is_ok_and(|m| m.len() >= 128 * 1024);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .write(true)
        .append(!rotate)
        .truncate(rotate)
        .open(path)
    {
        let ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let _ = writeln!(
            file,
            "{}",
            json!({"timeMs":ms,"token":token,"event":event,"detail":detail})
        );
    }
}

pub fn write_preference(name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::{fs, io::Write, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::Storage::FileSystem::*;
    let dest = dir().join(name);
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp)?;
    let replace = move |tmp: &std::path::Path| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let utf16 =
            |p: &std::path::Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        // SAFETY: both file names are terminated and remain live during MoveFileExW.
        if unsafe {
            MoveFileExW(
                utf16(tmp).as_ptr(),
                utf16(&dest).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    };
    let r = replace(&tmp);
    if r.is_err() {
        let _ = fs::remove_file(tmp);
    }
    r
}
pub struct Lock(HANDLE);
impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: lock() transferred an owned mutex acquired on this thread.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}
pub fn lock(ms: u32) -> Res<Lock> {
    named_lock("Local\\GhostA2_151005", ms)
}
pub fn named_lock(key: &str, ms: u32) -> Res<Lock> {
    // SAFETY: the terminated name outlives CreateMutex; only wait on a valid handle.
    unsafe {
        let h = CreateMutexW(null_mut(), 0, wide(key).as_ptr());
        check(!h.is_null(), "permission")?;
        if matches!(WaitForSingleObject(h, ms), WAIT_OBJECT_0 | WAIT_ABANDONED) {
            Ok(Lock(h))
        } else {
            CloseHandle(h);
            Err("busy".into())
        }
    }
}
