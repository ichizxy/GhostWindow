//! One explicitly authorised process generation. Never derive permission
//! from a visibility rule, a profile, a PID, or a window journal alone.
use super::*;
use crate::runtime;
use std::{
    hash::{BuildHasher, RandomState},
    path::Path,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
mod chrome;
mod job;
mod state;
mod worker;
pub use job::Restart;
pub use worker::{Client, execute};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Job,
    Direct,
    State,
}
impl Method {
    pub fn supported(self) -> bool {
        self != Self::State || state::available()
    }
    pub fn risk(self, path: &str) -> String {
        match self {
            Self::Job if is_chrome(path) => rust_i18n::t!("freeze_chrome_risk"),
            Self::Job => rust_i18n::t!("freeze_job_risk"),
            Self::Direct => rust_i18n::t!("freeze_direct_risk"),
            Self::State => rust_i18n::t!("freeze_state_risk"),
        }
        .into_owned()
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Armed,
    Preparing,
    Paused,
    Resuming,
    Released,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Grant {
    method: Method,
    id: u64,
    anchor: usize,
    #[serde(default)]
    tree: bool,
}
impl Grant {
    pub fn existing(method: Method) -> Res<Self> {
        check(
            method != Method::Job && method.supported(),
            "freeze_unsupported",
        )?;
        Ok(Self {
            method,
            id: nonce(),
            anchor: 0,
            tree: false,
        })
    }
}
fn nonce() -> u64 {
    RandomState::new().hash_one(process::id())
}
pub fn is_chrome(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("chrome.exe"))
}
pub fn path_ok(path: &str) -> Res {
    let p = Path::new(path);
    check(
        p.is_absolute()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && !path.contains(['\0', '"'])
            && matches!(p.components().next(),Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_)))
            && p.is_file()
            && !p
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("GhostA2.exe")),
        "freeze_path",
    )
}

pub struct Launch {
    p: Handle,
    pub pid: u32,
    start: i64,
    grant: Grant,
    original_dir: Option<String>,
}
// A locator survives closing the review, releasing a lease and reopening the
// panel. It is neither a recovery record nor consent to pause a process.
#[derive(Serialize, Deserialize)]
struct Locator {
    pid: u32,
    start: i64,
    id: u64,
    anchor: usize,
    #[serde(default)]
    tree: bool,
}
const LOCATORS: &str = "controlled.json";
fn locators() -> Res<Vec<Locator>> {
    match fs::read(dir().join(LOCATORS)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "freeze_locator".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(_) => Err("freeze_locator".into()),
    }
}
impl Launch {
    pub fn new(path: &str) -> Res<Self> {
        Self::start(path, None)
    }
    fn start(path: &str, original_dir: Option<String>) -> Res<Self> {
        path_ok(path)?;
        let mut known = locators()?;
        let id = nonce();
        let (p, anchor) = job::launch(path, id, original_dir.as_deref())?;
        check(
            image_path(p.0)?.eq_ignore_ascii_case(path),
            "freeze_transfer",
        )?;
        // SAFETY: retained creation handle, never rediscover by name.
        let pid = unsafe { GetProcessId(p.0) };
        let launch = Self {
            pid,
            start: created(p.0)?,
            p,
            original_dir,
            grant: Grant {
                method: Method::Job,
                id,
                anchor,
                tree: is_chrome(path),
            },
        };
        // Only the manager writes this index, under the runtime lock.
        known.retain(|old| {
            old.pid != pid && opened(old.pid, false).and_then(|p| created(p.0)) == Ok(old.start)
        });
        known.push(Locator {
            pid,
            start: launch.start,
            id,
            anchor,
            tree: launch.grant.tree,
        });
        runtime::write_preference(LOCATORS, &serde_json::to_vec(&known).map_err(ioerr)?)
            .map_err(|_| "freeze_locator")?;
        Ok(launch)
    }
    pub fn existing(a: &Lease) -> Res<Option<Self>> {
        let Some(item) = locators()?
            .into_iter()
            .find(|v| v.pid == a.pid && v.start == a.start)
        else {
            return Ok(None);
        };
        a.identity(false)?;
        let p = target(a.pid, a.start, &a.image, Method::Job)?;
        check(item.tree == is_chrome(&a.image), "freeze_locator")?;
        let grant = Grant {
            method: Method::Job,
            id: item.id,
            anchor: item.anchor,
            tree: item.tree,
        };
        let j = job::reopen(grant, p.0)?;
        check(!job::bit(j.0)?, "freeze_busy")?;
        Ok(Some(Self {
            p,
            pid: item.pid,
            start: item.start,
            grant,
            original_dir: None,
        }))
    }
    pub fn grant(&self, a: &Lease) -> Res<Grant> {
        check(
            a.pid == self.pid && a.start == self.start && created(self.p.0)? == self.start,
            "freeze_transfer",
        )?;
        if let Some(dir) = &self.original_dir {
            check(chrome::directory(a.pid)? == *dir, "chrome_profile")?;
        }
        Ok(self.grant)
    }
    pub fn alive(&self) -> bool {
        created(self.p.0) == Ok(self.start)
    }
}

fn session(pid: u32) -> Res<u32> {
    let mut n = 0;
    // SAFETY: local DWORD output.
    check(
        unsafe { ProcessIdToSessionId(pid, &mut n) } != 0,
        "freeze_scope",
    )?;
    Ok(n)
}
fn single(a: &Lease) -> Res {
    // Include owned dialogs and untitled top-level windows that the picker omits.
    unsafe extern "system" fn sibling(h: HWND, param: isize) -> i32 {
        // SAFETY: synchronous enumeration, pointer valid for this call.
        unsafe {
            let a = &*(param as *const Lease);
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(h, &mut pid);
            if pid != a.pid || h == a.h() || IsWindowVisible(h) == 0 {
                return 1;
            }
            // Win11 can create a pair of non-activating input indicators
            // on a separate thread in the app. Never exempt a normal dialog
            // or a generic tool window just because it lacks a title.
            let style = GetWindowLongW(h, GWL_STYLE) as u32;
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            i32::from(
                tid != 0
                    && tid != a.tid
                    && style & (WS_POPUP | WS_CAPTION | WS_CHILD) == WS_POPUP
                    && GetWindow(h, GW_OWNER).is_null()
                    && input_indicator(class(h).as_deref().unwrap_or_default(), ex),
            )
        }
    }
    // SAFETY: read-only borrow until EnumWindows returns.
    check(
        unsafe { EnumWindows(Some(sibling), a as *const Lease as isize) } != 0,
        "freeze_siblings",
    )
}
fn input_indicator(name: &str, ex: u32) -> bool {
    let expected = WS_EX_TOPMOST
        | WS_EX_NOACTIVATE
        | match name {
            "UAC_InputIndicatorOverlayWnd" => WS_EX_NOREDIRECTIONBITMAP,
            "UAC Input Indicator" => WS_EX_LAYERED | WS_EX_TRANSPARENT,
            _ => return false,
        };
    ex == expected
}
fn target(pid: u32, start: i64, path: &str, method: Method) -> Res<Handle> {
    check(method.supported(), "freeze_unsupported")?;
    let rights = match method {
        Method::Direct | Method::State => PROCESS_SUSPEND_RESUME,
        Method::Job => PROCESS_DUP_HANDLE,
    };
    // SAFETY: query identity and critical state before any process operation.
    let p = Handle(unsafe {
        OpenProcess(
            0x100000 | PROCESS_QUERY_LIMITED_INFORMATION | rights,
            0,
            pid,
        )
    });
    let mut critical = 1;
    check(
        !p.0.is_null()
            && created(p.0)? == start
            && image_path(p.0)? == path
            && session(pid)? == session(process::id())?
            && !same_exe(pid)
            && unsafe { IsProcessCritical(p.0, &mut critical) } != 0
            && critical == 0,
        "freeze_scope",
    )?;
    Ok(p)
}
pub fn eligible(a: &Lease, grant: Grant) -> Res {
    a.identity(a.token > 0)?;
    check(
        !a.was_minimized && a.elevation_known && a.elevated == admin(),
        "freeze_scope",
    )?;
    single(a)?;
    let p = target(a.pid, a.start, &a.image, grant.method)?;
    if grant.method == Method::State {
        state::preflight(a, &p)?;
    }
    if grant.method == Method::Job {
        check(grant.tree == is_chrome(&a.image), "freeze_scope")?;
        let job = job::reopen(grant, p.0)?;
        check(!job::bit(job.0)?, "freeze_busy")?;
    }
    Ok(())
}
pub fn validate_existing(a: &mut Lease, method: Method) -> Res {
    a.whole = true;
    a.validate()?;
    eligible(a, Grant::existing(method)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    executor: u32,
    executor_start: i64,
    token: i64,
    pid: u32,
    start: i64,
    image: String,
    session: u32,
    admin: bool,
    grant: Grant,
    phase: Phase,
}
fn file(token: i64) -> String {
    format!("freeze.{token}.json")
}
fn claim(token: i64) -> Res<runtime::Lock> {
    runtime::named_lock(&format!("Local\\GhostA2_FreezeOwner_{token}"), 1500)
}
impl Record {
    fn executor_alive(&self) -> bool {
        opened(self.executor, false).and_then(|p| created(p.0)) == Ok(self.executor_start)
    }
    fn load(token: i64) -> Res<Self> {
        let r: Self = serde_json::from_slice(&fs::read(dir().join(file(token))).map_err(ioerr)?)
            .map_err(|_| "freeze_record")?;
        check(
            token > 0
                && r.token == token
                && r.executor != 0
                && r.executor_start > 0
                && r.start > 0
                && r.pid != 0
                && r.grant.id != 0
                && (!r.grant.tree || (r.grant.method == Method::Job && is_chrome(&r.image)))
                && (r.grant.method == Method::Job) == (r.grant.anchor != 0),
            "freeze_record",
        )?;
        check(
            r.admin == admin() && r.session == session(process::id())?,
            "freeze_scope",
        )?;
        Ok(r)
    }
    fn update(&mut self, phase: Phase) -> Res {
        let previous = self.phase;
        self.phase = phase;
        let data = serde_json::to_vec(self).map_err(ioerr)?;
        // MoveFileEx can race short-lived Windows readers of --status.
        // Retry only the journal publication, never the native transition.
        let mut delay = 2;
        loop {
            match runtime::write_preference(&file(self.token), &data) {
                Ok(()) => return Ok(()),
                Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) && delay <= 32 => {
                    pause(delay);
                    delay *= 2;
                }
                Err(e) => {
                    self.phase = previous;
                    return Err(format!("freeze_record {phase:?}: {e}"));
                }
            }
        }
    }
    fn open(&self) -> Res<Handle> {
        target(self.pid, self.start, &self.image, self.grant.method)
    }
    fn finish(&mut self) -> Res {
        self.update(Phase::Released)?;
        fs::remove_file(dir().join(file(self.token))).map_err(ioerr)
    }
    fn finish_gone(&mut self) -> Res {
        if self.grant.tree && needs_reconcile(self.grant.method, self.phase)? {
            job::check_retired(self.grant.id)?;
        }
        self.finish()
    }
}
pub fn records() -> Res<Vec<i64>> {
    let mut ids = vec![];
    for e in fs::read_dir(dir()).map_err(ioerr)? {
        let name = e.map_err(ioerr)?.file_name();
        let s = name.to_string_lossy();
        if let Some(raw) = s
            .strip_prefix("freeze.")
            .and_then(|s| s.strip_suffix(".json"))
        {
            let token = raw.parse().map_err(|_| "freeze_record")?;
            check(token > 0 && file(token) == s, "freeze_record")?;
            ids.push(token);
        }
    }
    Ok(ids)
}
pub fn recorded(token: i64) -> Res<bool> {
    dir().join(file(token)).try_exists().map_err(ioerr)
}
pub fn status(token: i64) -> Res<serde_json::Value> {
    let r = Record::load(token)?;
    let job = if r.grant.method == Method::Job {
        r.open().and_then(|p| job::reopen(r.grant, p.0)).ok()
    } else {
        None
    };
    let bit = job.as_ref().and_then(|j| job::bit(j.0).ok());
    let count = job.as_ref().and_then(|j| job::count(j.0).ok());
    let alive = r.executor_alive();
    Ok(serde_json::json!({
        "token":token,"pid":r.pid,"start":r.start,
        "method":r.grant.method,"phase":r.phase,"jobFrozen":bit,
        "includesChildren":r.grant.tree,"activeMembers":count,
        "executor":r.executor,"executorAlive":alive,
        "ownershipUnknown": !alive && match needs_reconcile(r.grant.method,r.phase) {
            Ok(false) => false,
            Ok(true) => bit.is_none(),
            Err(_) => true,
        }
    }))
}

fn needs_reconcile(method: Method, phase: Phase) -> Res<bool> {
    match (method, phase) {
        (_, Phase::Released | Phase::Armed) => Ok(false),
        (Method::Job, _) => Ok(true),
        // The worker alone held the unnamed state object. Never balance a
        // dead worker's operation with NtResumeProcess or a fresh object.
        (Method::State, _) => Ok(false),
        (Method::Direct, _) => Err("freeze_unknown".into()),
    }
}
pub fn recover(token: i64) -> Res {
    if !recorded(token)? {
        return Ok(());
    }
    let _claim = claim(token)?;
    if !recorded(token)? {
        return Ok(());
    }
    let mut r = Record::load(token)?;
    // Only a positively gone generation permits retiring ambiguous intent.
    // Access denied or a missing window is not evidence of process exit.
    // SAFETY: read-only liveness check, never operate by PID alone.
    let p = Handle(unsafe { OpenProcess(0x101000, 0, r.pid) });
    if p.0.is_null() {
        // SAFETY: immediately after OpenProcess.
        check(
            unsafe { GetLastError() } == ERROR_INVALID_PARAMETER,
            "freeze_scope",
        )?;
        return r.finish_gone();
    }
    // SAFETY: owned synchronizable process handle.
    if unsafe { WaitForSingleObject(p.0, 0) } == WAIT_OBJECT_0 || created(p.0)? != r.start {
        return r.finish_gone();
    }
    if needs_reconcile(r.grant.method, r.phase)? {
        let p = r.open()?;
        let j = job::reopen(r.grant, p.0)?;
        if job::bit(j.0)? {
            r.update(Phase::Resuming)?;
            job::set(j.0, false)?;
        }
    }
    if let Ok(a) = Lease::by_token(token)
        && a.matches()
    {
        check(a.pid == r.pid && a.start == r.start, "freeze_scope")?;
        a.ready()?;
    }
    r.finish()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_nonactivating_input_indicators_are_exempt() {
        assert!(input_indicator("UAC_InputIndicatorOverlayWnd", 0x08200008));
        assert!(input_indicator("UAC Input Indicator", 0x08080028));
        assert!(!input_indicator("UAC Input Indicator", 0x00080028));
        assert!(!input_indicator("#32770", 0x08080028));
    }
    #[test]
    fn never_balance_an_unowned_process_suspend() {
        for phase in [Phase::Preparing, Phase::Paused, Phase::Resuming] {
            assert_eq!(
                needs_reconcile(Method::Direct, phase).unwrap_err(),
                "freeze_unknown"
            );
            assert_eq!(needs_reconcile(Method::Job, phase), Ok(true));
            assert_eq!(needs_reconcile(Method::State, phase), Ok(false));
        }
        for phase in [Phase::Armed, Phase::Released] {
            for method in [Method::Direct, Method::Job, Method::State] {
                assert_eq!(needs_reconcile(method, phase), Ok(false));
            }
        }
    }
}
