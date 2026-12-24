//! A child is the sole writer. The parent's private stdin pipe closes even
//! on a crash. The existing window guard can reconcile only after this
//! writer has relinquished the generation lock.
use super::*;
use std::{
    io::{self, Read},
    os::windows::io::AsRawHandle,
    process::{Child, Command, Stdio},
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(p: HANDLE) -> i32;
    fn NtResumeProcess(p: HANDLE) -> i32;
}
// Bind every successful pause to its own release path. A missing Job or
// unsupported native interface can never turn into a direct suspension.
enum Held {
    Job,
    Direct,
    State(state::Suspension),
}
struct Owner {
    record: Record,
    process: Handle,
    job: Option<Handle>,
    held: Option<Held>,
}
impl Owner {
    fn pause(&mut self, a: &Lease) -> Res {
        let r = &mut self.record;
        check(
            self.held.is_none()
                && r.phase == Phase::Armed
                && a.masked()
                && !a.visible()
                && owner_ok(a),
            "freeze_state",
        )?;
        a.ready()?;
        single(a)?;
        if let Some(j) = &self.job {
            job::verify(j.0, self.process.0, r.grant.anchor, r.grant.tree)?;
            check(!job::bit(j.0)?, "freeze_busy")?;
        }
        r.update(Phase::Preparing)?;
        if let Err(e) = a
            .identity(true)
            .and_then(|_| single(a))
            .and_then(|_| check(!a.visible() && owner_ok(a), "freeze_state"))
        {
            // No native call was made; this is a known cancellation.
            r.update(Phase::Armed)?;
            return Err(e);
        }
        self.held = Some(match r.grant.method {
            Method::Job => {
                job::set(self.job.as_ref().ok_or("freeze_job")?.0, true)?;
                Held::Job
            }
            Method::Direct => {
                // SAFETY: live pinned generation, one grant and one writer.
                check(
                    unsafe { NtSuspendProcess(self.process.0) } == 0,
                    "freeze_suspend",
                )?;
                Held::Direct
            }
            Method::State => Held::State(state::Suspension::start(a, &self.process)?),
        });
        r.update(Phase::Paused)
    }
    fn wake(&mut self, a: &Lease) -> Res {
        let Some(held) = self.held.take() else {
            return Ok(());
        };
        let r = &mut self.record;
        // Even a failed disk write cannot prevent a live owner from
        // undoing its own operation. A cold direct retry never resumes.
        let _ = r.update(Phase::Resuming);
        match held {
            Held::Job => {
                let j = self.job.as_ref().ok_or("freeze_job")?;
                if job::bit(j.0)? {
                    job::set(j.0, false)?;
                }
            }
            Held::Direct => {
                // SAFETY: paired once on the very handle successfully suspended.
                check(
                    unsafe { NtResumeProcess(self.process.0) } == 0,
                    "freeze_unknown",
                )?;
            }
            Held::State(s) => s.release(&self.process)?,
        }
        r.update(Phase::Released)?;
        if a.matches() {
            a.ready()?;
        }
        r.update(Phase::Armed)
    }
}
pub fn execute(token: i64) -> Res {
    // The parent publishes this exact child's identity before sending G.
    // Starting another copy with the same token cannot acquire the grant.
    let mut input = io::stdin().lock();
    let mut go = [0];
    input.read_exact(&mut go).map_err(ioerr)?;
    check(go == *b"G", "freeze_worker")?;
    let _lock = claim(token)?;
    let a = Lease::by_token(token)?;
    let record = Record::load(token)?;
    check(
        record.executor == process::id()
            && record.executor_alive()
            && a.whole
            && a.managed
            && a.pid == record.pid
            && a.start == record.start
            && record.phase == Phase::Armed
            && owner_ok(&a)
            && same_exe(a.owner),
        "freeze_scope",
    )?;
    a.identity(true)?;
    let process = record.open()?;
    let g = record.grant;
    let job = if g.method == Method::Job {
        Some(job::reopen(g, process.0)?)
    } else {
        None
    };
    let mut owner = Owner {
        record,
        process,
        job,
        held: None,
    };
    let mut output = io::stdout().lock();
    let result = (|| -> Res {
        let mut cmd = [0];
        loop {
            output
                .write_all(b"+")
                .and_then(|_| output.flush())
                .map_err(ioerr)?;
            if input.read(&mut cmd).map_err(ioerr)? == 0 {
                return Ok(());
            }
            match cmd[0] {
                b'P' => owner.pause(&a)?,
                b'R' => owner.wake(&a)?,
                _ => return Err("freeze_state".into()),
            }
        }
    })();
    owner.wake(&a)?;
    if let Err(e) = &result {
        runtime::trace(token, "freeze_error", e);
    }
    if owner.record.phase == Phase::Armed {
        owner.record.finish()?;
    }
    result
}

pub struct Client {
    child: Child,
    pub method: Method,
    pub paused: bool,
    pending: Option<(bool, Instant)>,
}
impl Client {
    pub fn start(a: &Lease, grant: Grant) -> Res<Self> {
        eligible(a, grant)?;
        let mut child = Command::new(std::env::current_exe().map_err(ioerr)?)
            .arg("--freeze-worker")
            .arg(a.token.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(ioerr)?;
        let record = Record {
            token: a.token,
            executor: child.id(),
            executor_start: created(child.as_raw_handle())?,
            pid: a.pid,
            start: a.start,
            image: a.image.clone(),
            admin: admin(),
            session: session(a.pid)?,
            grant,
            phase: Phase::Armed,
        };
        persist(&file(a.token), &serde_json::to_vec(&record).map_err(ioerr)?)?;
        child
            .stdin
            .as_mut()
            .ok_or("freeze_worker")?
            .write_all(b"G")
            .map_err(ioerr)?;
        let mut c = Self {
            child,
            method: grant.method,
            paused: false,
            pending: Some((false, Instant::now())),
        };
        c.wait()?;
        Ok(c)
    }
    pub fn changing(&self) -> bool {
        self.pending.is_some()
    }
    pub fn poll(&mut self) -> Res<bool> {
        check(
            self.child.try_wait().map_err(ioerr)?.is_none(),
            "freeze_worker",
        )?;
        let Some((on, since)) = self.pending else {
            return Ok(true);
        };
        let out = self.child.stdout.as_mut().ok_or("freeze_worker")?;
        let mut n = 0;
        // SAFETY: child stdout pipe is owned, with this as its only reader.
        check(
            unsafe {
                PeekNamedPipe(
                    out.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut n,
                    null_mut(),
                )
            } != 0
                && since.elapsed() < Duration::from_secs(2),
            "freeze_worker",
        )?;
        if n == 0 {
            return Ok(false);
        }
        let mut ack = [0];
        out.read_exact(&mut ack).map_err(ioerr)?;
        check(ack == *b"+", "freeze_worker")?;
        self.paused = on;
        self.pending = None;
        Ok(true)
    }
    // Hover transitions never wait in the message pump. Explicit synchronous
    // commands must serialize with the previously submitted transition.
    pub fn request(&mut self, on: bool) -> Res<bool> {
        if !self.poll()? {
            return Ok(false);
        }
        if self.paused == on {
            return Ok(true);
        }
        self.child
            .stdin
            .as_mut()
            .ok_or("freeze_worker")?
            .write_all(if on { b"P" } else { b"R" })
            .map_err(ioerr)?;
        self.pending = Some((on, Instant::now()));
        Ok(false)
    }
    fn wait(&mut self) -> Res {
        while !self.poll()? {
            pause(5)
        }
        Ok(())
    }
    pub fn resume(&mut self) -> Res {
        self.wait()?;
        self.request(false)?;
        self.wait()
    }
    pub fn disconnect(&mut self) {
        self.child.stdin.take();
    }
    pub fn stop(&mut self) -> Res {
        self.disconnect();
        // SAFETY: Child retains a synchronized process handle.
        check(
            unsafe { WaitForSingleObject(self.child.as_raw_handle(), 2200) } == WAIT_OBJECT_0,
            "freeze_worker",
        )
    }
}
