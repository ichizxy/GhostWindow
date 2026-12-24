use super::*;
use std::{collections::hash_map::RandomState, hash::BuildHasher};
const RECORD: &str = "lease.json";

fn record(slot: i64) -> String {
    if slot == 0 {
        RECORD.into()
    } else {
        format!("lease.{slot}.json")
    }
}
pub fn records() -> Res<Vec<i64>> {
    let mut slots = vec![];
    for entry in fs::read_dir(dir()).map_err(ioerr)? {
        let name = entry.map_err(ioerr)?.file_name();
        let name = name.to_string_lossy();
        if name == RECORD {
            slots.push(0);
        } else if let Some(raw) = name
            .strip_prefix("lease.")
            .and_then(|s| s.strip_suffix(".json"))
        {
            let slot = raw.parse::<i64>().map_err(|_| "record")?;
            check(slot > 0 && name == record(slot), "record")?;
            slots.push(slot);
        }
    }
    slots.sort_unstable();
    Ok(slots)
}
pub fn pending() -> bool {
    !records().is_ok_and(|v| v.is_empty()) || !freeze::records().is_ok_and(|v| v.is_empty())
}
fn publish(name: &str, data: &[u8], replace: bool) -> Res {
    let path = dir().join(name);
    let tmp = dir().join(format!("{name}.tmp"));
    let mut file = fs::File::create(&tmp).map_err(ioerr)?;
    file.write_all(data)
        .and_then(|_| file.sync_all())
        .map_err(ioerr)?;
    drop(file);
    if replace {
        fs::rename(tmp, path).map_err(ioerr)
    } else {
        // MoveFileW fails if a generation already owns this path.
        use std::os::windows::ffi::OsStrExt;
        let src: Vec<u16> = tmp.as_os_str().encode_wide().chain([0]).collect();
        let dst: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: both paths are NUL-terminated and live for the call.
        if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(src.as_ptr(), dst.as_ptr()) }
            == 0
        {
            return Err(ioerr(std::io::Error::last_os_error()));
        }
        Ok(())
    }
}
pub fn persist(name: &str, data: &[u8]) -> Res {
    publish(name, data, false)
}
pub fn recover(token: i64) -> Res {
    let mut result = Ok(());
    let mut blocked = vec![];
    let ids = if token == 0 {
        freeze::records()?
    } else {
        vec![token]
    };
    for id in ids {
        if let Err(e) = freeze::recover(id) {
            blocked.push(id);
            result = Err(e);
        }
    }
    for slot in records()? {
        if blocked.contains(&slot) {
            continue;
        }
        if token != 0 && slot != 0 && token != slot {
            continue;
        }
        // Continue restoring independent windows even if one is unresponsive.
        if let Err(e) = Lease::load_at(slot).and_then(|mut a| {
            if token == 0 || token == a.token {
                a.restore()?
            }
            Ok(())
        }) {
            result = Err(e);
        }
    }
    result
}
impl Lease {
    pub(super) fn side(&self, key: &str) -> String {
        format!("{}.{key}", self.token)
    }
    pub(super) fn has(&self, key: &str) -> bool {
        dir().join(self.side(key)).exists()
    }
    pub(super) fn mark(&self, key: &str) -> Res {
        if !self.has(key) {
            persist(&self.side(key), &[1])?
        }
        Ok(())
    }
    pub(super) fn remove(&self, key: &str) -> Res {
        match fs::remove_file(dir().join(self.side(key))) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r.map_err(ioerr),
        }
    }
    pub(super) fn masked(&self) -> bool {
        self.has(if self.whole { "visibility" } else { "mask" })
    }
    fn valid(&self) -> bool {
        let staging = self.was_minimized
            && self.dpi == 0
            && !self.assume
            && !self.default_frame
            && self.original.is_none();
        self.token > 0
            && self.tid != 0
            && self.start > 0
            && self.hwnd != 0
            && self.pid != 0
            && self.owner != 0
            && self.owner_start > 0
            && (staging
                || self.dpi > 0
                    && if self.whole {
                        !self.assume && !self.default_frame && self.original.is_none()
                    } else {
                        self.assume == self.original.is_none()
                            && (!self.default_frame || self.assume)
                    })
    }
    pub fn load() -> Res<Self> {
        match records()?.as_slice() {
            [slot] => Self::load_at(*slot),
            [] => Self::load_at(0),
            _ => Err("multiple_sessions".into()),
        }
    }
    pub fn by_token(token: i64) -> Res<Self> {
        check(token > 0, "token")?;
        let a = if dir().join(RECORD).exists() {
            Self::load_at(0)?
        } else {
            check(dir().join(record(token)).exists(), "token")?;
            Self::load_at(token)?
        };
        check(a.token == token, "token")?;
        Ok(a)
    }
    fn slot(&self) -> i64 {
        if self.managed { self.token } else { 0 }
    }
    pub fn load_at(slot: i64) -> Res<Self> {
        let a: Self = serde_json::from_slice(&fs::read(dir().join(record(slot))).map_err(ioerr)?)
            .map_err(|_| "record")?;
        check(a.valid() && a.slot() == slot, "record")?;
        check(
            a.controller_elevated == admin(),
            if a.controller_elevated {
                "elevation_required"
            } else {
                "normal_required"
            },
        )?;
        Ok(a)
    }
    pub fn save(&mut self) -> Res {
        self.process = Some(opened(self.pid, false)?);
        if self.was_minimized {
            self.validate()?
        } else {
            self.verify_start(false)?
        }
        check(
            if self.managed {
                !dir().join(RECORD).exists()
            } else {
                !pending()
            },
            "pending",
        )?;
        self.owner = process::id();
        self.owner_start = created(opened(self.owner, false)?.0)?;
        self.token = (RandomState::new().hash_one((self.owner, self.owner_start, self.start))
            & 0x7fff_ffff) as i64;
        check(self.valid(), "record")?;
        if dir().join(record(self.slot())).exists() || self.has("ready") {
            self.token = 0;
            return Err("pending".into());
        }
        persist(
            &record(self.slot()),
            &serde_json::to_vec(self).map_err(ioerr)?,
        )?;
        self.identity(false)?;
        // SAFETY: verified source, opaque nonzero generation; no pointer dereference.
        check(
            unsafe { SetPropW(self.h(), KEY, self.token as HANDLE) } != 0,
            "permission",
        )?;
        if !self.was_minimized {
            self.verify_start(true)?
        }
        self.mark("ready")
    }
    pub fn commit_expanded(&self) -> Res {
        self.identity(true)?;
        check(
            self.valid() && Self::load_at(self.slot())?.token == self.token,
            "record",
        )?;
        publish(
            &record(self.slot()),
            &serde_json::to_vec(self).map_err(ioerr)?,
            true,
        )
    }
    pub(super) fn ready(&self) -> Res {
        self.identity(true)?;
        self.ping()?;
        self.identity(true)
    }
    fn await_icon(&self, want: bool) -> Res {
        for _ in 0..60 {
            if self.iconic() == want {
                break;
            }
            pause(25)
        }
        self.ready()?;
        check(self.iconic() == want, "placement_timeout")
    }
    pub fn expand(&mut self) -> Res {
        self.ready()?;
        check(self.iconic(), "changed")?;
        self.mark("expand")?;
        self.identity(true)?;
        // SAFETY: restore without activation, with durable undo intent.
        check(
            unsafe { ShowWindowAsync(self.h(), SW_SHOWNOACTIVATE) } != 0,
            "queue_restore",
        )?;
        self.await_icon(false)?;
        pause(150);
        self.probe()
    }
    fn normalize(&self) -> Res {
        // SAFETY: asynchronous non-activating restore on checked generation only.
        unsafe {
            if self.has("move") && (self.iconic() || IsZoomed(self.h()) != 0) {
                self.ready()?;
                check(
                    ShowWindowAsync(self.h(), SW_SHOWNOACTIVATE) != 0,
                    "queue_restore",
                )?;
                for _ in 0..24 {
                    if !self.iconic() && IsZoomed(self.h()) == 0 {
                        break;
                    }
                    pause(25)
                }
            }
        }
        Ok(())
    }
    fn restore(&mut self) -> Res {
        let record = dir().join(record(self.slot()));
        if !self.matches() {
            return fs::rename(record, dir().join(self.side("gone"))).map_err(ioerr);
        }
        // SAFETY: only test for an absent generation marker.
        if unsafe { GetPropW(self.h(), KEY) }.is_null() && (!self.has("ready") || self.has("done"))
        {
            return fs::remove_file(record).map_err(ioerr);
        }
        self.identity(true)?;
        let mut errors = vec![];
        let mut attempt = |res: Res| {
            if let Err(e) = res {
                errors.push(e)
            }
        };
        let pinned = self.ex & 8 != 0;
        if self.has("switcher") || self.has("switchshow") {
            attempt(self.switcher(false));
        }
        attempt(self.restore_mask());
        attempt(self.restore_layer());
        if self.has("pin") && top(self.hwnd) != pinned {
            attempt(self.write(
                "pin",
                if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST },
                0,
                0,
                3,
                true,
            ))
        }
        attempt(self.normalize());
        attempt(self.return_home());
        if !self.whole {
            attempt(self.full());
            if !self.has("crop") {
                attempt(self.undo_default())
            }
            attempt(self.frame(false));
        }
        if self.has("tab") {
            attempt(self.taskbar(true))
        }
        if !errors.is_empty() {
            return Err(format!("restore: {}", errors.join(",")));
        }
        self.identity(true)?;
        check(
            !self.has("pin") || top(self.hwnd) == pinned,
            "restore_verify",
        )?;
        if self.was_minimized && self.has("expand") {
            self.ready()?;
            // SAFETY: only re-minimize a source expanded under this generation.
            if !self.iconic() {
                check(
                    unsafe { ShowWindowAsync(self.h(), SW_SHOWMINNOACTIVE) } != 0,
                    "queue_minimize",
                )?
            }
            self.await_icon(true)?;
        }
        self.mark("done")?;
        self.identity(true)?;
        // SAFETY: generation rechecked before removal.
        check(
            unsafe { RemovePropW(self.h(), KEY) } as i64 == self.token,
            "release",
        )?;
        fs::remove_file(record).map_err(ioerr)?;
        for key in [
            "expand", "pin", "move", "bar", "hover", "lift", "rounded", "done", "ready", "cleared",
            "guard",
        ] {
            self.remove(key)?
        }
        Ok(())
    }
}
fn event(token: i64, ready: bool, create: bool) -> Res<Handle> {
    let key = wide(&format!(
        "GhostA2Rust{}{}",
        if ready { "Ready" } else { "Pulse" },
        token
    ));
    // SAFETY: terminated key; both processes close their own event handles.
    let h = unsafe {
        if create {
            CreateEventW(null(), ready.into(), 0, key.as_ptr())
        } else {
            OpenEventW(0x100002, 0, key.as_ptr())
        }
    };
    check(!h.is_null(), "guard")?;
    Ok(Handle(h))
}
pub struct Guard {
    child: process::Child,
    beat: Handle,
}
impl Guard {
    pub fn start(a: &Lease) -> Res<Self> {
        let signal = event(a.token, true, true)?;
        let beat = event(a.token, false, true)?;
        let mut child = process::Command::new(std::env::current_exe().map_err(ioerr)?)
            .arg("--guard")
            .arg(a.token.to_string())
            .stdin(process::Stdio::null())
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .spawn()
            .map_err(ioerr)?;
        // SAFETY: owned event remains live through wait.
        check(
            unsafe { WaitForSingleObject(signal.0, 5000) } == WAIT_OBJECT_0
                && child.try_wait().map_err(ioerr)?.is_none(),
            "guard",
        )?;
        Ok(Self { child, beat })
    }
    pub fn exited(&mut self) -> Res<bool> {
        Ok(self.child.try_wait().map_err(ioerr)?.is_some())
    }
    pub fn pulse(&self) -> Res {
        // SAFETY: event owned by this guard.
        check(unsafe { SetEvent(self.beat.0) } != 0, "guard")
    }
}
pub fn watch(token: i64) -> Res {
    let a = Lease::by_token(token)?;
    check(a.token == token, "record")?;
    let signal = event(token, true, false)?;
    let beat = event(token, false, false)?;
    let p = opened(a.owner, true)?;
    check(created(p.0)? == a.owner_start, "owner")?;
    a.identity(true)?;
    let pid = process::id();
    fs::write(
        dir().join(if a.managed {
            a.side("guard")
        } else {
            "guard.txt".into()
        }),
        format!("{} {}", pid, created(opened(pid, false)?.0)?),
    )
    .map_err(ioerr)?;
    // SAFETY: handles remain owned throughout; wait for this exact process, never a reused PID.
    check(unsafe { SetEvent(signal.0) } != 0, "guard")?;
    let mut last = Instant::now();
    loop {
        // SAFETY: process and event handles live for loop duration.
        unsafe {
            match WaitForSingleObject(p.0, 500) {
                WAIT_OBJECT_0 => break,
                WAIT_TIMEOUT => (),
                _ => return Err("guard".into()),
            }
            if WaitForSingleObject(beat.0, 0) == WAIT_OBJECT_0 {
                last = Instant::now()
            }
        }
        if last.elapsed() >= Duration::from_millis(2500) {
            // An interrupted session can return to the picker in the same process.
            // Retire only after the journal has been released or superseded.
            if !dir().join(record(a.slot())).exists()
                || Lease::load_at(a.slot()).is_ok_and(|current| current.token != token)
            {
                return Ok(());
            }
            if (a.masked() || a.has("switchshow") || a.has("layer") && a.current_alpha() == Some(0))
                && let Err(e) = a
                    .identity(true)
                    .and_then(|_| crate::ipc::request(&a, crate::ipc::RESCUE, 0))
            {
                let _ = fs::write(dir().join(format!("error-guard-{token}.txt")), e);
            }
            last = Instant::now();
        }
    }
    let _lock = crate::runtime::lock(5000)?;
    if Lease::by_token(token).is_ok() {
        crate::runtime::trace(token, "guard_recovery", "owner_ended");
    }
    recover(token)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staging_upgrade_and_runtime_cache() {
        let mut a = Lease {
            token: 31,
            tid: 1,
            pid: 2,
            start: 3,
            owner: 4,
            owner_start: 5,
            hwnd: 6,
            was_minimized: true,
            hidden: true,
            hover: true,
            no_tab: true,
            ..Lease::default()
        };
        assert!(a.valid());
        a.dpi = 96;
        assert!(!a.valid());
        a.assume = true;
        assert!(a.valid());
        a.whole = true;
        assert!(!a.valid());
        a.assume = false;
        assert!(a.valid());
        a.default_frame = true;
        assert!(!a.valid());
        let b: Lease = serde_json::from_slice(&serde_json::to_vec(&a).unwrap()).unwrap();
        assert!(!b.hidden && !b.hover && !b.no_tab);
    }
}
