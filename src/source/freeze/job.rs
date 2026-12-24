use super::*;
use windows_sys::Win32::System::JobObjects::*;
const POLICY: u32 = JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
const SYNC: u32 = 0x100000;
const JOB_OBJECT_QUERY: u32 = 4;
const FREEZE: i32 = 18;

/// A confirmed close request. Hold the exact process until it exits; a
/// missing window (including minimize-to-tray) never authorizes a relaunch.
pub struct Restart {
    process: Handle,
    image: String,
    chrome_dir: Option<String>,
}
impl Restart {
    pub fn request(a: &Lease) -> Res<Self> {
        path_ok(&a.image)?;
        check(
            a.elevation_known
                && a.elevated == admin()
                && session(a.pid)? == session(process::id())?
                && !same_exe(a.pid),
            "freeze_scope",
        )?;
        let process = opened(a.pid, true)?;
        let mut critical = 1;
        // SAFETY: query only, with the live generation's handle.
        check(
            created(process.0)? == a.start
                && image_path(process.0)? == a.image
                && unsafe { IsProcessCritical(process.0, &mut critical) } != 0
                && critical == 0,
            "identity",
        )?;
        let chrome_dir = if is_chrome(&a.image) {
            check(a.cls == "Chrome_WidgetWin_1", "chrome_profile")?;
            Some(chrome::directory(a.pid)?)
        } else {
            None
        };
        a.validate()?;
        single(a).map_err(|_| "restart_single")?;
        a.identity(false)?;
        // SAFETY: only the reviewed window. Leave save prompts and refusal
        // to the application; never repeat the close or terminate a process.
        check(
            unsafe { PostMessageW(a.h(), WM_CLOSE, 0, 0) } != 0,
            "restart_close",
        )?;
        Ok(Self {
            process,
            image: a.image.clone(),
            chrome_dir,
        })
    }
    pub fn try_launch(&self) -> Res<Option<Launch>> {
        // SAFETY: zero-time wait on the pinned process, not a PID lookup.
        match unsafe { WaitForSingleObject(self.process.0, 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                if let Some(dir) = &self.chrome_dir {
                    chrome::available(dir)?;
                }
                Launch::start(&self.image, self.chrome_dir.clone()).map(Some)
            }
            _ => Err("restart_close".into()),
        }
    }
}
fn name(id: u64) -> Vec<u16> {
    wide(&format!("Local\\GhostA2_Freeze_{id:016x}"))
}
pub(super) fn bit(job: HANDLE) -> Res<bool> {
    let mut raw = [0u32; 4];
    let mut n = 0;
    // SAFETY: fixed-size aligned output. Reject any unknown layout.
    check(
        unsafe { QueryInformationJobObject(job, FREEZE, raw.as_mut_ptr().cast(), 16, &mut n) } != 0
            && n == 16
            && raw[0] == 7
            && raw[1] <= 1,
        "freeze_api",
    )?;
    Ok(raw[1] == 1)
}
pub(super) fn count(job: HANDLE) -> Res<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: live job and correctly sized writable output.
    check(
        unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                null_mut(),
            )
        } != 0,
        "freeze_scope",
    )?;
    Ok(info.ActiveProcesses)
}
pub(super) fn verify(job: HANDLE, p: HANDLE, anchor: usize, tree: bool) -> Res {
    let mut lim = JOBOBJECT_BASIC_LIMIT_INFORMATION::default();
    let mut member = 0;
    let mut manager_member = 1;
    let mut copy = null_mut();
    // SAFETY: pinned process handle and local outputs; the foreign slot is
    // never used locally, inherited, or closed in the target.
    unsafe {
        check(
            QueryInformationJobObject(
                job,
                JobObjectBasicLimitInformation,
                (&raw mut lim).cast(),
                size_of_val(&lim) as u32,
                null_mut(),
            ) != 0
                && if tree {
                    lim.LimitFlags & (POLICY | JOB_OBJECT_LIMIT_BREAKAWAY_OK) == 0
                } else {
                    lim.LimitFlags & POLICY == POLICY && lim.ActiveProcessLimit == 1
                },
            "freeze_scope",
        )?;
        check(
            IsProcessInJob(p, job, &mut member) != 0
                && member != 0
                && IsProcessInJob(GetCurrentProcess(), job, &mut manager_member) != 0
                && manager_member == 0,
            "freeze_scope",
        )?;
        check(
            DuplicateHandle(
                p,
                anchor as HANDLE,
                GetCurrentProcess(),
                &mut copy,
                SYNC,
                0,
                0,
            ) != 0,
            "freeze_anchor",
        )?;
        let local = Handle(copy);
        check(CompareObjectHandles(local.0, job) != 0, "freeze_anchor")
    }
}
pub(super) fn reopen(grant: Grant, p: HANDLE) -> Res<Handle> {
    // SAFETY: query and set attributes only, never create on recovery.
    let job = Handle(unsafe { OpenJobObjectW(6, 0, name(grant.id).as_ptr()) });
    check(!job.0.is_null(), "freeze_anchor")?;
    verify(job.0, p, grant.anchor, grant.tree)?;
    Ok(job)
}
// Losing the root of a Chrome tree does not prove all its children exited.
// Without the root anchor only inspect the named job; never thaw by name.
pub(super) fn check_retired(id: u64) -> Res {
    // SAFETY: query-only handle, temporary name lives throughout the call.
    let job = Handle(unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name(id).as_ptr()) });
    if job.0.is_null() {
        // SAFETY: capture the error from OpenJobObjectW before any other calls.
        return check(
            unsafe { GetLastError() } == ERROR_FILE_NOT_FOUND,
            "freeze_anchor",
        );
    }
    check(count(job.0)? == 0 || !bit(job.0)?, "freeze_anchor")
}
fn command(path: &str, original_dir: Option<&str>) -> Res<Vec<u16>> {
    let mut line = format!("\"{path}\"");
    if let Some(dir) = original_dir {
        // Only Restart supplies this, after the reviewed process has exited.
        check(
            is_chrome(path) && chrome::valid_directory(dir),
            "chrome_profile",
        )?;
        line.push_str(&format!(
            " \"--user-data-dir={dir}\" --no-first-run --no-default-browser-check --disable-background-mode --restore-last-session"
        ));
    } else if is_chrome(path) {
        let profile = std::env::temp_dir().join(format!("GhostA2-Chrome-{:016x}", nonce()));
        let dir = profile.to_str().ok_or("freeze_profile")?;
        check(
            profile.is_absolute() && !dir.contains('"'),
            "freeze_profile",
        )?;
        fs::create_dir(&profile).map_err(|_| "freeze_profile")?;
        line.push_str(&format!(" \"--user-data-dir={dir}\" --no-first-run --no-default-browser-check --disable-background-mode --new-window about:blank"));
    }
    Ok(wide(&line))
}
pub(super) fn launch(path: &str, id: u64, original_dir: Option<&str>) -> Res<(Handle, usize)> {
    let exe = wide(path);
    let cwd = wide(
        std::path::Path::new(path)
            .parent()
            .and_then(|p| p.to_str())
            .ok_or("freeze_path")?,
    );
    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = size_of_val(&si) as u32;
    let mut pi = PROCESS_INFORMATION::default();
    let mut bytes = 0;
    let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // Chrome needs an outer Job without breakaway: renderer, GPU, audio and
    // future descendants remain in scope even inside nested sandbox jobs.
    let tree = is_chrome(path);
    if !tree {
        limit.BasicLimitInformation.LimitFlags = POLICY;
        limit.BasicLimitInformation.ActiveProcessLimit = 1;
    }
    // SAFETY: no inherited handles. The job and attribute backing storage
    // outlive CreateProcess; membership is established before user code runs.
    unsafe {
        let j = Handle(CreateJobObjectW(null(), name(id).as_ptr()));
        check(
            !j.0.is_null() && GetLastError() != ERROR_ALREADY_EXISTS,
            "freeze_job",
        )?;
        check(
            SetInformationJobObject(
                j.0,
                JobObjectExtendedLimitInformation,
                (&raw const limit).cast(),
                size_of_val(&limit) as u32,
            ) != 0,
            "freeze_limit",
        )?;
        check(!bit(j.0)?, "freeze_busy")?;
        let mut cmd = command(path, original_dir)?;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        check(bytes > 0, "freeze_api")?;
        let mut buf = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        si.lpAttributeList = buf.as_mut_ptr().cast();
        check(
            InitializeProcThreadAttributeList(si.lpAttributeList, 1, 0, &mut bytes) != 0,
            "freeze_api",
        )?;
        let ok = UpdateProcThreadAttribute(
            si.lpAttributeList,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            (&raw const j.0).cast(),
            size_of::<HANDLE>(),
            null_mut(),
            null(),
        ) != 0
            && CreateProcessW(
                exe.as_ptr(),
                cmd.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                null(),
                cwd.as_ptr(),
                &si.StartupInfo,
                &mut pi,
            ) != 0;
        DeleteProcThreadAttributeList(si.lpAttributeList);
        check(ok, "freeze_launch")?;
        let p = Handle(pi.hProcess);
        let _thread = Handle(pi.hThread);
        let mut anchor = null_mut();
        check(
            DuplicateHandle(GetCurrentProcess(), j.0, p.0, &mut anchor, SYNC, 0, 0) != 0,
            "freeze_anchor",
        )?;
        verify(j.0, p.0, anchor as usize, tree)?;
        Ok((p, anchor as usize))
    }
}

pub(super) fn set(job: HANDLE, on: bool) -> Res {
    check(bit(job)? != on, "freeze_state")?;
    let data = [1u32, u32::from(on), 0, 0];
    // SAFETY: only the dedicated, verified job. Change the freeze flag alone.
    check(
        unsafe { SetInformationJobObject(job, FREEZE, data.as_ptr().cast(), 16) } != 0
            && bit(job)? == on,
        "freeze_api",
    )
}
