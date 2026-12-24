//! Explicit, single-session consent. A launch is not an authorization to
//! pause: the newly created window must be reviewed separately.
use super::*;
use source::freeze::{self, Grant, Launch, Method, Restart};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Controls::Dialogs::*;

fn browse(owner: HWND) -> Option<String> {
    let mut buf = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: windows_sys::w!("*.exe\0*.exe\0"),
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: modal call; writable buffer lives until the dialog closes.
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return None;
    }
    String::from_utf16(&buf[..buf.iter().position(|&n| n == 0)?]).ok()
}
struct Review {
    method: Method,
    path: String,
    existing_id: Option<String>,
    running: Option<Lease>,
    restart: Option<Restart>,
    launch: Option<Launch>,
    deadline: Option<Instant>,
    selected: Option<String>,
}
impl Review {
    // Prefer the selected generation. For an EXE-only review, never guess
    // which of several windows the user wants to close.
    fn candidate(&self) -> Option<Lease> {
        if self.method != Method::Job || self.path.is_empty() {
            return None;
        }
        if let Some(id) = &self.existing_id {
            let a = ipc::panel::Add {
                id: id.clone(),
                crop: None,
            }
            .target()
            .ok()?;
            if a.image.eq_ignore_ascii_case(&self.path) {
                return Some(a);
            }
        }
        let mut matches = picker::rows()
            .into_iter()
            .filter(|r| r.a.image.eq_ignore_ascii_case(&self.path));
        let row = matches.next()?;
        matches.next().is_none().then_some(row.a)
    }
    fn review(&mut self, f: &Form) -> Res {
        self.running = None;
        if self.method != Method::Job {
            // Reset the old consent even if the next candidate is rejected.
            let id = self.existing_id.clone().ok_or("identity")?;
            let target = ipc::panel::Add { id, crop: None }.target();
            self.path = target.as_ref().map(|a| a.image.clone()).unwrap_or_default();
            self.display(f);
            let mut a = target?;
            freeze::validate_existing(&mut a, self.method)?;
            self.select(f, &a);
            return Ok(());
        }
        if let Some(a) = self.candidate() {
            match Launch::existing(&a) {
                Ok(Some(launch)) => {
                    self.launch = Some(launch);
                    self.select(f, &a);
                    return Ok(());
                }
                Ok(None) => self.running = Some(a),
                Err(err) => {
                    self.display(f);
                    view::enable(f.child(223), false);
                    return Err(err);
                }
            }
        }
        self.display(f);
        Ok(())
    }
    fn can_change(&self) -> bool {
        self.deadline.is_none()
            && (self.selected.is_none()
                || self.method != Method::Job
                || self.selected == self.existing_id)
    }
    fn display(&self, f: &Form) {
        let job = self.method == Method::Job;
        let ready = self.selected.is_some();
        let waiting = self.deadline.is_some();
        let retry = self.launch.is_some() && !waiting && !ready;
        let change = self.can_change();
        let chrome = job && freeze::is_chrome(&self.path);
        let prompt = self.running.is_some();
        let closing = self.restart.is_some();
        view::show(f.child(229), prompt);
        view::show(f.child(230), prompt);
        view::show(f.child(223), !prompt);
        set(
            f.child(227),
            &if prompt {
                t!("restart_banner")
            } else if closing && !waiting {
                t!("restart_stopped")
            } else if closing {
                t!("restart_pending")
            } else if chrome {
                t!("freeze_chrome_banner")
            } else {
                t!("freeze_banner")
            },
        );
        set(
            f.child(228),
            &if prompt {
                t!("restart_save")
            } else if chrome && ready {
                t!("freeze_chrome_save")
            } else if closing {
                t!("restart_cancel")
            } else {
                t!("freeze_save")
            },
        );
        view::picked(f.child(220), job);
        view::picked(f.child(221), self.method == Method::Direct);
        view::enable(f.child(221), self.existing_id.is_some() && change);
        if Method::State.supported() {
            view::picked(f.child(232), self.method == Method::State);
            view::enable(f.child(232), self.existing_id.is_some() && change);
        }
        view::enable(f.child(222), job && !ready && change);
        view::show(f.child(98), ready);
        options::mark(f, 98, false);
        view::enable(
            f.child(223),
            job && !ready && !waiting && !self.path.is_empty(),
        );
        set(
            f.child(223),
            &if retry {
                t!("freeze_retry")
            } else if closing {
                t!("restart_recheck")
            } else if ready || !job {
                t!("freeze_enable")
            } else {
                t!("freeze_launch")
            },
        );
        set(
            f.child(224),
            &if closing && !waiting {
                t!("restart_retry").into_owned()
            } else if closing {
                t!("restart_wait").into_owned()
            } else if prompt && chrome {
                t!("chrome_restart_risk").into_owned()
            } else if prompt {
                t!("restart_risk").into_owned()
            } else {
                self.method.risk(&self.path)
            },
        );
        set(f.child(70), "");
        set(
            f.child(225),
            &if let Some(a) = &self.running {
                format!("PID {}   ·   {}", a.pid, caption(a.hwnd as HWND)).into()
            } else if closing && !waiting {
                t!("restart_recheck")
            } else if closing {
                t!("restart_exit")
            } else if waiting {
                t!("freeze_wait")
            } else if retry {
                t!("freeze_missing")
            } else if chrome {
                t!("freeze_chrome")
            } else if job {
                t!("freeze_new")
            } else {
                t!("freeze_current")
            },
        );
        let field = f.child(226);
        set(field, &self.path);
        // SAFETY: local read-only edit. Keep the executable name visible
        // even on deep paths; the full path remains selectable.
        unsafe {
            use windows_sys::Win32::UI::Controls::{EM_SCROLLCARET, EM_SETSEL};
            SendMessageW(field, EM_SETSEL, 0xffff, 0xffff);
            SendMessageW(field, EM_SCROLLCARET, 0, 0);
        }
    }
    fn select(&mut self, f: &Form, a: &Lease) {
        self.path = a.image.clone();
        self.selected = Some(ipc::panel::id(a));
        self.display(f);
        set(
            f.child(225),
            &format!("PID {}   ·   {}", a.pid, caption(a.hwnd as HWND)),
        );
    }
    fn poll(&mut self, f: &Form) -> Res {
        if let (Some(plan), Some(deadline)) = (&self.restart, self.deadline) {
            match plan.try_launch() {
                Ok(None) if Instant::now() < deadline => return Ok(()),
                Ok(Some(launch)) => {
                    self.restart = None;
                    self.existing_id = None;
                    self.launch = Some(launch);
                    self.deadline = Some(Instant::now() + Duration::from_secs(15));
                    self.display(f);
                    return Ok(());
                }
                result => {
                    self.stop_timer(f);
                    self.display(f);
                    return Err(result.err().unwrap_or_else(|| "restart_timeout".into()));
                }
            }
        }
        let (Some(launch), Some(deadline)) = (&self.launch, self.deadline) else {
            return Ok(());
        };
        let row = picker::for_pid(Some(launch.pid)).into_iter().next();
        let alive = launch.alive();
        let result = if !alive {
            Err("freeze_transfer".into())
        } else if let Some(row) = row {
            launch.grant(&row.a).and_then(|grant| {
                freeze::eligible(&row.a, grant)?;
                Ok(row.a)
            })
        } else {
            Err("freeze_timeout".into())
        };
        if alive && result.is_err() && Instant::now() < deadline {
            return Ok(());
        }
        self.stop_timer(f);
        if !alive {
            self.launch = None;
            self.review(f)?;
            return Err("freeze_transfer".into());
        }
        match result {
            Ok(a) => {
                self.select(f, &a);
                Ok(())
            }
            Err(e) => {
                self.display(f);
                Err(e)
            }
        }
    }
    fn stop_timer(&mut self, f: &Form) {
        // SAFETY: this timer belongs to the review form.
        unsafe {
            KillTimer(f.h, 2);
        }
        self.deadline = None;
    }
    fn search(&mut self, f: &Form, close: bool) -> Res {
        // SAFETY: the modal form owns its discovery timer until destruction.
        if unsafe { SetTimer(f.h, 2, 180, None) } == 0 {
            self.display(f);
            return Err("timer".into());
        }
        let start = if close {
            self.running
                .as_ref()
                .ok_or_else(|| "identity".to_string())
                .and_then(Restart::request)
                .map(|plan| self.restart = Some(plan))
        } else if self.launch.is_none() && self.restart.is_none() {
            Launch::new(&self.path).map(|launch| self.launch = Some(launch))
        } else {
            Ok(())
        };
        if let Err(e) = start {
            self.stop_timer(f);
            return Err(e);
        }
        self.running = None;
        self.selected = None;
        self.deadline = Some(
            Instant::now() + Duration::from_secs(if self.restart.is_some() { 30 } else { 15 }),
        );
        self.display(f);
        Ok(())
    }
    fn grant(&self, a: &Lease) -> Res<Grant> {
        match self.method {
            Method::Job => self.launch.as_ref().ok_or("freeze_transfer")?.grant(a),
            Method::Direct | Method::State => Grant::existing(self.method),
        }
    }
}

enum Decision {
    Restart,
    Cancel,
    ReleaseAll,
}

fn confirm_restart(owner: &Form, g: &mut Group, a: &Lease) -> Res<Decision> {
    let f = Form::new(&t!("restart_title"), owner.h, 460, 226, None)?;
    options::surface(&f)?;
    options::section(&f, 227, &t!("restart_final"), [0, 0, 460, 62])?;
    let target = format!(
        "{}   ·   PID {}   ·   {}",
        a.app,
        a.pid,
        caption(a.hwnd as HWND)
    );
    options::section(&f, 225, &target, [22, 77, 416, 30])?;
    f.label(224, &t!("restart_loss"), [22, 113, 416, 46])?;
    f.button(2, &t!("cancel"), [158, 166, 116, 40])?;
    f.accent(231, &t!("restart_title"), [286, 166, 152, 40])?;
    let mut decision = Decision::Cancel;
    if settings::modal(owner, &f, g, |_, id, code| {
        if id == 231 && code == 0 {
            decision = Decision::Restart;
            return Ok(true);
        }
        Ok(false)
    })? {
        return Ok(Decision::ReleaseAll);
    }
    Ok(decision)
}

pub(super) fn open(
    owner: &Form,
    g: &mut Group,
    v: &mut View,
    request: Option<(Method, &str)>,
) -> Res<bool> {
    check(g.config.freeze_enabled, "freeze_disabled")?;
    let row = v
        .rows
        .iter()
        .find(|r| r.a.hwnd == v.selected && g.index(v.selected).is_none());
    let mut r = Review {
        method: request.map(|s| s.0).unwrap_or_else(|| {
            if row.is_some() && Method::State.supported() {
                Method::State
            } else {
                Method::Job
            }
        }),
        path: row.map(|r| r.a.image.clone()).unwrap_or_default(),
        existing_id: row.map(|r| ipc::panel::id(&r.a)),
        running: None,
        restart: None,
        launch: None,
        deadline: None,
        selected: None,
    };
    if let Some((method, target)) = request {
        check(method.supported(), "freeze_unsupported")?;
        match method {
            Method::Job => {
                r.path = target.into();
                r.existing_id = None;
            }
            Method::Direct | Method::State => r.existing_id = Some(target.into()),
        }
    }
    let f = Form::new(&t!("freeze"), owner.h, 574, 466, None)?;
    options::surface(&f)?;
    options::section(&f, 227, &t!("freeze_banner"), [0, 0, 574, 70])?;
    if Method::State.supported() {
        f.button(232, &t!("freeze_state"), [24, 90, 164, 40])?;
        f.button(220, &t!("freeze_job"), [198, 90, 186, 40])?;
        f.button(221, &t!("freeze_direct"), [394, 90, 156, 40])?;
    } else {
        f.button(220, &t!("freeze_job"), [24, 90, 258, 40])?;
        f.button(221, &t!("freeze_direct"), [292, 90, 258, 40])?;
    }
    options::section(&f, 225, "", [24, 145, 526, 30])?;
    f.add(
        226,
        "",
        [24, 182, 422, 26],
        "EDIT",
        ES_AUTOHSCROLL as u32 | ES_READONLY as u32 | WS_TABSTOP,
    )?;
    f.button(222, &t!("freeze_browse"), [456, 177, 94, 34])?;
    options::section(&f, 210, "", [24, 227, 526, 1])?;
    f.label(224, "", [24, 242, 526, 78])?;
    options::section(&f, 228, &t!("freeze_save"), [24, 315, 526, 28])?;
    options::check_box(&f, 98, &t!("freeze_ack"), [24, 340, 526, 28])?;
    f.label(70, "", [24, 370, 526, 28])?;
    f.button(2, &t!("cancel"), [24, 402, 100, 42])?;
    f.button(229, &t!("restart_keep"), [214, 402, 166, 42])?;
    f.accent(230, &t!("restart_confirm"), [392, 402, 158, 42])?;
    f.accent(223, "", [392, 402, 158, 42])?;
    if let Err(e) = r.review(&f) {
        set(f.child(70), &error(&e));
    }
    let mut attached = None;
    let mut release_all = false;
    let exit = settings::modal(owner, &f, g, |g, id, code| {
        if code != 0 {
            return Ok(false);
        }
        match id {
            -1 => r.poll(&f)?,
            220 | 221 | 232 if r.can_change() && (id == 220 || r.existing_id.is_some()) => {
                let method = match id {
                    220 => Method::Job,
                    221 => Method::Direct,
                    _ => Method::State,
                };
                check(method.supported(), "freeze_unsupported")?;
                if id == 220 && r.method == Method::Job {
                    return Ok(false);
                }
                r.launch = None;
                r.restart = None;
                r.method = method;
                r.selected = None;
                r.review(&f)?;
            }
            222 if r.method == Method::Job && r.selected.is_none() && r.can_change() => {
                if let Some(path) = browse(f.h) {
                    r.launch = None;
                    r.restart = None;
                    r.path = path;
                    r.review(&f)?;
                }
            }
            229 if r.running.is_some() && r.can_change() => r.search(&f, false)?,
            230 if r.running.is_some() && r.can_change() => {
                let a = r.running.as_ref().ok_or("identity")?;
                check(
                    !g.items.iter().any(|w| w.c.a.pid == a.pid),
                    "restart_single",
                )?;
                if g.config.confirm_restart {
                    match confirm_restart(&f, g, a)? {
                        Decision::Cancel => return Ok(false),
                        Decision::ReleaseAll => {
                            release_all = true;
                            return Ok(true);
                        }
                        Decision::Restart => {}
                    }
                }
                // Restart::request revalidates the original generation after the prompt.
                r.search(&f, true)?;
            }
            98 => view::enable(
                f.child(223),
                r.selected.is_some() && options::checked(&f, 98),
            ),
            223 if r.method == Method::Job
                && r.selected.is_none()
                && r.can_change()
                && r.running.is_none() =>
            {
                r.search(&f, false)?
            }
            223 if options::checked(&f, 98) => {
                let id = r.selected.clone().ok_or("freeze_scope")?;
                let target = ipc::panel::Add { id, crop: None }.target();
                if target.is_err() && r.method == Method::Job {
                    // The startup window may have been replaced while the
                    // user reviewed it. Require fresh consent for any replacement.
                    r.search(&f, false)?;
                    return Ok(false);
                }
                let a = target?;
                let grant = r.grant(&a)?;
                let h = a.hwnd;
                g.freeze(a, grant)?;
                attached = Some(h);
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    })?;
    if let Some(h) = attached {
        set(owner.child(9), "");
        v.active_only = false;
        v.selected = h;
        v.reset(owner, g);
    } else if !exit && (r.launch.is_some() || r.restart.is_some()) {
        // Canceling freeze after a relaunch must not leave the old HWND in the list.
        v.reset(owner, g);
    }
    Ok(exit || release_all)
}
