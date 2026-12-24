//! Windows 11 x64. The executor is the only owner of each unnamed object.
//! Opening a process or creating an object alone never requests a pause.
use super::*;
use std::{ffi::c_void, sync::OnceLock};
use windows_sys::{
    Wdk::System::{
        SystemServices::RtlGetVersion,
        Threading::{NtQueryInformationThread, ThreadSuspendCount},
    },
    Win32::System::{
        Diagnostics::ToolHelp::*,
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        SystemInformation::{IMAGE_FILE_MACHINE_AMD64, OSVERSIONINFOEXW},
    },
};

type Proc = unsafe extern "system" fn() -> isize;
type Create = unsafe extern "system" fn(*mut HANDLE, u32, *const c_void, HANDLE, u32) -> NTSTATUS;
type Change = unsafe extern "system" fn(HANDLE, HANDLE, u32, *mut c_void, usize, u32) -> NTSTATUS;
struct Api {
    create: Create,
    change: Change,
}
fn client(major: u32, build: u32, product: u8, process: u16, native: u16) -> bool {
    major == 10
        && build >= 22000
        && product == 1
        && process == 0
        && native == IMAGE_FILE_MACHINE_AMD64
}

fn resolve() -> Option<Api> {
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let mut version = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    let (mut process, mut native) = (0, 0);
    // SAFETY: RtlGetVersion accepts the extended structure via its size field.
    // Only borrow system modules loaded for the process lifetime. Resolve all
    // optional procedures by name, including the architecture probe on old OSes.
    unsafe {
        if RtlGetVersion((&raw mut version).cast()) != 0 || version.dwBuildNumber < 22000 {
            return None;
        }
        let kernel = GetModuleHandleW(w!("kernel32.dll"));
        let nt = GetModuleHandleW(w!("ntdll.dll"));
        if kernel.is_null() || nt.is_null() {
            return None;
        }
        type Machine = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> i32;
        let machine = std::mem::transmute::<Proc, Machine>(GetProcAddress(
            kernel,
            c"IsWow64Process2".as_ptr().cast(),
        )?);
        if machine(GetCurrentProcess(), &mut process, &mut native) == 0
            || !client(
                version.dwMajorVersion,
                version.dwBuildNumber,
                version.wProductType,
                process,
                native,
            )
        {
            return None;
        }
        // Native x64 signatures match ntpsapi.h. No static imports or fallback.
        Some(Api {
            create: std::mem::transmute::<Proc, Create>(GetProcAddress(
                nt,
                c"NtCreateProcessStateChange".as_ptr().cast(),
            )?),
            change: std::mem::transmute::<Proc, Change>(GetProcAddress(
                nt,
                c"NtChangeProcessState".as_ptr().cast(),
            )?),
        })
    }
}
fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(resolve).as_ref()
}
pub(super) fn available() -> bool {
    api().is_some()
}

// This is a point-in-time veto, not a claim of atomic tree or thread coverage.
// Take one snapshot on review/transition only. Do not poll on hover ticks.
fn scope(a: &Lease) -> Res {
    // SAFETY: the snapshot and thread handles are local, structures sized for
    // each call, and the query writes a single ULONG. Never suspend a thread.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS | TH32CS_SNAPTHREAD, 0);
        check(raw != INVALID_HANDLE_VALUE, "freeze_scope")?;
        let snapshot = Handle(raw);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        check(Process32FirstW(snapshot.0, &mut entry) != 0, "freeze_scope")?;
        loop {
            check(entry.th32ParentProcessID != a.pid, "freeze_children")?;
            if Process32NextW(snapshot.0, &mut entry) == 0 {
                check(GetLastError() == ERROR_NO_MORE_FILES, "freeze_scope")?;
                break;
            }
        }
        let mut thread = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        check(Thread32First(snapshot.0, &mut thread) != 0, "freeze_scope")?;
        let mut ui = false;
        loop {
            if thread.th32OwnerProcessID == a.pid {
                let h = Handle(OpenThread(THREAD_QUERY_INFORMATION, 0, thread.th32ThreadID));
                check(
                    !h.0.is_null() && GetProcessIdOfThread(h.0) == a.pid,
                    "freeze_scope",
                )?;
                let mut count = 0u32;
                check(
                    NtQueryInformationThread(
                        h.0,
                        ThreadSuspendCount,
                        (&raw mut count).cast(),
                        4,
                        null_mut(),
                    ) == 0,
                    "freeze_scope",
                )?;
                check(count == 0, "freeze_prior_pause")?;
                ui |= thread.th32ThreadID == a.tid;
            }
            thread.dwSize = size_of::<THREADENTRY32>() as u32;
            if Thread32Next(snapshot.0, &mut thread) == 0 {
                check(GetLastError() == ERROR_NO_MORE_FILES, "freeze_scope")?;
                break;
            }
        }
        check(ui, "freeze_scope")
    }
}

pub(super) fn preflight(a: &Lease, pinned: &Handle) -> Res<Handle> {
    check(available(), "freeze_unsupported")?;
    scope(a)?;
    // SAFETY: open a non-inheritable creation handle and compare its kernel
    // object against the already verified, pinned generation before use.
    unsafe {
        let make = Handle(OpenProcess(PROCESS_SET_INFORMATION, 0, a.pid));
        check(
            !make.0.is_null() && CompareObjectHandles(make.0, pinned.0) != 0,
            "freeze_scope",
        )?;
        Ok(make)
    }
}

pub(super) struct Suspension {
    object: Handle,
    change: Change,
}
impl Suspension {
    pub(super) fn start(a: &Lease, pinned: &Handle) -> Res<Self> {
        let api = api().ok_or("freeze_unsupported")?;
        let make = preflight(a, pinned)?;
        let mut raw = null_mut();
        const STATECHANGE_SET_ATTRIBUTES: u32 = 1;
        // SAFETY: same verified target, no name, no inheritance, no copies.
        let rc = unsafe { (api.create)(&mut raw, STATECHANGE_SET_ATTRIBUTES, null(), make.0, 0) };
        if rc != 0 || raw.is_null() {
            return Err(format!("freeze_create {rc:#010x}"));
        }
        let s = Self {
            object: Handle(raw),
            change: api.change,
        };
        let mut flags = 0;
        // SAFETY: just acquired this object and have not shared it.
        check(
            unsafe { GetHandleInformation(raw, &mut flags) } != 0
                && flags & HANDLE_FLAG_INHERIT == 0,
            "freeze_scope",
        )?;
        a.identity(true)?;
        single(a)?;
        check(owner_ok(a) && !a.visible() && a.masked(), "freeze_state")?;
        s.apply(pinned, false)?;
        Ok(s)
    }
    fn apply(&self, pinned: &Handle, resume: bool) -> Res {
        // SAFETY: same process handle for both operations. 0 = suspend, 1 = resume.
        let rc =
            unsafe { (self.change)(self.object.0, pinned.0, u32::from(resume), null_mut(), 0, 0) };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("freeze_change resume={resume} {rc:#010x}"))
        }
    }
    pub(super) fn release(self, pinned: &Handle) -> Res {
        // Consuming self closes the sole object even on failure. No retries.
        self.apply(pinned, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_client_only() {
        for (build, expected) in [(19045, false), (21999, false), (22000, true), (28000, true)] {
            assert_eq!(client(10, build, 1, 0, IMAGE_FILE_MACHINE_AMD64), expected);
        }
        assert!(!client(10, 26100, 3, 0, IMAGE_FILE_MACHINE_AMD64));
        assert!(!client(10, 26100, 1, IMAGE_FILE_MACHINE_AMD64, 0xaa64));
        assert!(!client(10, 26100, 1, 0, 0xaa64));
    }
}
