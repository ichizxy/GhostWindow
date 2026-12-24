//! One pump, one hotkey owner and one pointer sample for all live windows.
use super::*;
use crate::{controller, profiles, runtime, source::Guard};
use source::freeze::{self, Grant};
use std::collections::HashSet;
use std::{
    cell::OnceCell,
    time::{Duration, Instant},
};
use toolbar::events::Watch;

pub(super) struct Window {
    pub c: Controller,
    pub title: String,
    pub fault: Option<String>,
    style: (bool, bool),
    watch: Watch,
    due: Instant,
}

impl Window {
    pub fn freeze_state(&self) -> Option<(bool, bool)> {
        if self.fault.is_some() {
            return None;
        }
        self.c.freeze.as_ref().map(|f| (f.paused, f.changing()))
    }
    pub fn auto(&self) -> bool {
        self.c.a.hover || self.c.holding()
    }
    pub fn ready(&self) -> bool {
        self.c.a.whole || self.c.a.cropped()
    }
    fn interval(&self) -> u32 {
        self.c.interval(self.watch.active())
    }
    pub fn press(&mut self) {
        self.due = Instant::now();
        if let Err(e) = self.c.sample_hold(true) {
            self.fault = Some(e);
        }
    }
    pub fn drive(&mut self, id: u32, value: isize) -> Res {
        check(self.fault.is_none(), "restore_failed")?;
        check(
            self.c.freeze.is_none() || matches!(id, ipc::SHOW | ipc::RESCUE | ipc::HOVER),
            "freeze_mode",
        )?;
        check(
            self.ready() || !matches!((id, value), (ipc::HOVER | ipc::HOLD, 1) | (ipc::SHOW, 0)),
            "select_first",
        )?;
        check(id != ipc::MOVE || !self.c.a.maximized(), "maximized")?;
        check(
            id != ipc::HOLD || value == 0 || self.c.keys.id(keys::HOLD) != 0,
            "hold_not_configured",
        )?;
        self.due = Instant::now();
        if id == ipc::SHOW
            && value == 0
            && self.freeze_state() == Some((true, false))
            && self.c.a.hidden
        {
            // Manual hide cancels hover without a spurious resume/suspend pair.
            return self.c.command(id, value);
        }
        self.c
            .safe()
            .and_then(|_| self.c.command(id, value))
            .and_then(|_| self.c.finish_show())
            .and_then(|_| self.c.sync_freeze())
            .inspect_err(|e| self.fault = Some(e.clone()))
    }
}

#[derive(Eq, Hash, PartialEq)]
struct Generation {
    hwnd: isize,
    pid: u32,
    tid: u32,
    start: i64,
}
impl From<&Lease> for Generation {
    fn from(a: &Lease) -> Self {
        Self {
            hwnd: a.hwnd,
            pid: a.pid,
            tid: a.tid,
            start: a.start,
        }
    }
}
pub(super) struct Group {
    pub items: Vec<Window>,
    pub keys: Keys,
    pub config: keys::Config,
    pub profiles: profiles::Profiles,
    pub profile_error: bool,
    skipped: HashSet<Generation>,
    next_scan: Instant,
    pub warning: Option<String>,
    pub h: HWND,
}
impl Group {
    pub fn new(h: HWND) -> Res<Self> {
        let config = keys::load()?;
        let mut keys = Keys::new(h);
        let warning = keys.idle_panel(&config)?;
        let profiles = profiles::load();
        let profile_error = profiles.is_err();
        Ok(Self {
            profiles: profiles.unwrap_or_default(),
            profile_error,
            skipped: HashSet::new(),
            next_scan: Instant::now() + Duration::from_secs(2),
            items: vec![],
            keys,
            config,
            warning: warning.or_else(|| profile_error.then(|| "profile_config".to_string())),
            h,
        })
    }
    pub fn preset(&self, a: &Lease) -> Preferences {
        profiles::find(&self.profiles, &a.image)
            .map(|p| &p.rule)
            .unwrap_or(&self.config.settings)
            .clone()
    }
    pub fn save_profiles(&mut self, next: profiles::Profiles) -> Res {
        check(!self.profile_error, "profile_config")?;
        profiles::save(&next)?;
        // A newly granted rule starts with future windows, never siblings
        // that were already open while the user was editing the profile.
        let newly_enabled = |path: &str| {
            profiles::find(&next, path).is_some_and(|p| p.auto)
                && !profiles::find(&self.profiles, path).is_some_and(|p| p.auto)
        };
        if next.iter().any(|p| newly_enabled(&p.path)) {
            for row in picker::rows() {
                if newly_enabled(&row.a.image) {
                    self.skipped.insert(Generation::from(&row.a));
                }
            }
        }
        self.profiles = next;
        Ok(())
    }
    pub fn scan(&mut self) -> bool {
        if Instant::now() < self.next_scan {
            return false;
        }
        self.next_scan = Instant::now() + Duration::from_secs(2);
        if !self.profiles.iter().any(|p| p.auto) {
            return false;
        }
        // One takeover per pass. Never wake a minimized app or steal an
        // existing lease. Explicit releases stay excluded for this generation.
        let rows = picker::rows();
        self.skipped.retain(|id| {
            // SAFETY: only test liveness, a later match verifies the full generation.
            unsafe { IsWindow(id.hwnd as HWND) != 0 }
        });
        for row in rows {
            let a = &row.a;
            if a.was_minimized
                || self.index(a.hwnd).is_some()
                || self
                    .items
                    .iter()
                    .any(|w| w.c.freeze.is_some() && w.c.a.pid == a.pid)
                || !profiles::find(&self.profiles, &a.image).is_some_and(|p| p.auto)
            {
                continue;
            }
            let id = Generation::from(a);
            if !self.skipped.insert(id) {
                continue;
            }
            let result = (|| -> Res {
                let fresh = picker::begin(&row, true)?;
                check(fresh.image == row.a.image, "identity")?;
                let rule = self.preset(&fresh);
                self.add(fresh, row.title, rule)?;
                let i = self.items.len() - 1;
                if let Err(e) = self.items[i].c.toggle_auto() {
                    self.release(i)?;
                    return Err(e);
                }
                Ok(())
            })();
            if let Err(e) = result {
                self.warning = Some(e);
            }
            return true;
        }
        false
    }
    pub fn index(&self, source: isize) -> Option<usize> {
        self.items.iter().position(|w| w.c.a.hwnd == source)
    }
    pub fn foldable(&self) -> bool {
        self.keys.id("toolbar") != 0
    }
    // Stage the complete chord set before mutating any live rule.
    fn register(&mut self, replace: Option<usize>, new: Option<&Preferences>) -> Res {
        if self.items.is_empty() && new.is_none() {
            self.warning = self.keys.idle_panel(&self.config)?;
            return Ok(());
        }
        let rules = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != replace)
            .map(|(_, w)| &w.c.settings)
            .chain(new)
            .filter(|s| s.mode == Mode::Hold)
            .map(|s| keys::parse(keys::HOLD, &s.hold))
            .collect::<Res<Vec<_>>>()?;
        self.warning = self.keys.group(&self.config, rules)?;
        Ok(())
    }
    pub fn rebind(&mut self) -> Res {
        self.register(None, None)?;
        for w in &mut self.items {
            w.c.keys = self.keys.view(&w.c.settings)?;
        }
        Ok(())
    }
    pub fn rule(&mut self, i: usize, s: Preferences) -> Res {
        check(self.items[i].fault.is_none(), "restore_failed")?;
        s.packed()?;
        if self.items[i].c.freeze.is_some() {
            // Editing delays must not briefly resume a paused process.
            let w = &mut self.items[i];
            let next = Preferences {
                hover_ms: s.hover_ms,
                reveal_ms: s.reveal_ms,
                ..w.c.settings.clone()
            };
            check(s == next, "freeze_mode")?;
            w.c.settings = next;
            w.due = Instant::now();
            return Ok(());
        }
        self.register(Some(i), Some(&s))?;
        let w = &mut self.items[i];
        let running = w.auto();
        if let Err(e) = w.c.safe().and_then(|_| w.c.update_settings(s)) {
            w.fault = Some(e.clone());
            self.rebind()?;
            return Err(e);
        }
        w.c.keys = self.keys.view(&w.c.settings)?;
        if running && !w.auto() {
            w.c.toggle_auto()
                .inspect_err(|e| w.fault = Some(e.clone()))?;
        }
        w.due = Instant::now();
        Ok(())
    }
    pub fn add(&mut self, a: Lease, title: String, rule: Preferences) -> Res {
        self.attach(a, title, rule, None, None)
    }
    pub fn freeze(&mut self, mut a: Lease, grant: Grant) -> Res {
        check(self.config.freeze_enabled, "freeze_disabled")?;
        check(
            !self.items.iter().any(|w| w.c.a.pid == a.pid),
            "freeze_siblings",
        )?;
        freeze::eligible(&a, grant)?;
        a.whole = true;
        a.validate()?;
        a.probe()?;
        let title = caption(a.hwnd as HWND);
        let rule = Preferences {
            hover_ms: 500,
            ..Preferences::default()
        };
        self.attach(a, title, rule, None, Some(grant))
    }
    fn attach(
        &mut self,
        mut a: Lease,
        title: String,
        rule: Preferences,
        crop: Option<(Rect, crate::session::CropPolicy)>,
        grant: Option<Grant>,
    ) -> Res {
        check(self.index(a.hwnd).is_none(), "already_managed")?;
        check(
            !self
                .items
                .iter()
                .any(|w| w.c.a.pid == a.pid && w.c.freeze.is_some()),
            "freeze_siblings",
        )?;
        self.register(None, Some(&rule))?;
        a.managed = true;
        let save = a.save();
        let token = a.token;
        let result = (|| {
            save?;
            let guard = Guard::start(&a)?;
            if a.was_minimized {
                a.expand()?;
            }
            if let Some((_, policy)) = &crop {
                policy.prepare(&mut a)?;
            }
            if a.was_minimized || a.default_frame {
                a.commit_expanded()?;
            }
            a.verify_start(true)?;
            if let Some((area, _)) = crop {
                a.crop(area)?;
            }
            let mut c = Controller::new(a, guard);
            c.keys = self.keys.view(&rule)?;
            c.a.configure_visuals(&rule)?;
            c.settings = rule;
            c.grace(1200);
            if let Some(grant) = grant {
                c.freeze = Some(freeze::Client::start(&c.a, grant)?);
                c.toggle_auto()?;
            }
            let watch = Watch::new(&c.a);
            source::persist(&format!("{token}.bar"), &(self.h as i64).to_le_bytes())?;
            // SAFETY: panel owns one integer property per generation.
            check(
                unsafe { SetPropW(self.h, ipc::property(token).as_ptr(), token as HANDLE) } != 0,
                "toolbar_identity",
            )?;
            runtime::trace(token, "start", if c.a.whole { "whole" } else { "crop" });
            let style = (c.a.maximized(), source::top(c.a.hwnd));
            self.items.push(Window {
                style,
                c,
                title,
                watch,
                fault: None,
                due: Instant::now(),
            });
            Ok(())
        })();
        if result.is_err() {
            if token != 0 {
                source::recover(token)?;
            }
            self.rebind()?;
        }
        result
    }
    pub fn add_from_cli(&mut self, request: ipc::panel::Add) -> Res<i64> {
        let mut a = request.target()?;
        let hwnd = a.hwnd;
        check(self.index(hwnd).is_none(), "already_managed")?;
        a.whole = request.crop.is_none();
        a.validate()?;
        if !a.was_minimized {
            a.probe()?;
        }
        let rule = self.preset(&a);
        self.attach(a, caption(hwnd as HWND), rule, request.crop, None)?;
        Ok(self.items[self.index(hwnd).ok_or("source_lost")?].c.a.token)
    }
    pub fn release(&mut self, i: usize) -> Res {
        let w = &mut self.items[i];
        let token = w.c.a.token;
        if let Some(client) = &mut w.c.freeze {
            client.stop().inspect_err(|e| w.fault = Some(e.clone()))?;
        }
        if let Err(e) = Lease::by_token(token).and_then(|a| {
            check(
                a.hwnd == w.c.a.hwnd
                    && a.pid == w.c.a.pid
                    && a.start == w.c.a.start
                    && a.owner == w.c.a.owner,
                "identity",
            )?;
            source::recover(token)
        }) {
            w.fault = Some(e.clone());
            return Err(e);
        }
        // SAFETY: detach the IPC address before dropping the controller.
        unsafe {
            RemovePropW(self.h, ipc::property(token).as_ptr());
        }
        runtime::trace(
            token,
            "session_end",
            w.fault.as_deref().unwrap_or("released"),
        );
        if self.profiles.iter().any(|p| p.auto) {
            self.skipped.insert(Generation::from(&w.c.a));
        }
        self.items.remove(i);
        self.rebind()
    }
    pub fn release_all(&mut self) -> Res {
        let mut result = Ok(());
        for i in (0..self.items.len()).rev() {
            if let Err(e) = self.release(i) {
                result = Err(e);
            }
        }
        result
    }
    pub fn interval(&self) -> u32 {
        self.items
            .iter()
            .filter(|w| w.fault.is_none())
            .map(Window::interval)
            .min()
            .unwrap_or(250)
    }
    pub fn tick(&mut self, event: Option<&MSG>, paused: Option<isize>) -> bool {
        let now = Instant::now();
        let pt = OnceCell::new();
        let cursor = || *pt.get_or_init(controller::cursor);
        let mut dirty = false;
        for w in &mut self.items {
            let changed = event.is_some_and(|m| w.watch.matches(m, &w.c.a));
            if w.fault.is_some() || (!changed && (event.is_some() || now < w.due)) {
                continue;
            }
            let busy = paused == Some(w.c.a.hwnd) || paused == Some(0);
            if changed || busy || !w.c.idle_with(w.watch.active(), cursor) {
                let before = (w.auto(), w.c.a.hidden, w.ready(), w.style, w.freeze_state());
                if let Err(mut e) = w.c.tick_with(busy, false, cursor) {
                    if let Some(client) = &mut w.c.freeze {
                        // The window may have vanished while its Job still
                        // contains live children. EOF lets the owner wake them.
                        client.disconnect();
                    }
                    if e == "chrome_reset" {
                        runtime::trace(w.c.a.token, "crop_reset", &e);
                        match w.c.stop_reset_crop() {
                            Ok(()) => {
                                self.warning = Some(e);
                                dirty = true;
                                continue;
                            }
                            Err(err) => e = err,
                        }
                    }
                    w.fault = Some(e);
                    dirty = true;
                }
                w.style = (w.c.a.maximized(), source::top(w.c.a.hwnd));
                dirty |= before != (w.auto(), w.c.a.hidden, w.ready(), w.style, w.freeze_state());
            }
            w.due = now + Duration::from_millis(w.interval().saturating_sub(4) as u64);
        }
        dirty
    }
}
