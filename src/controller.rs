use crate::{
    Rect, Res, check, ipc,
    keys::{self, Keys, Mode, Preferences},
    source::{self, Guard, Lease},
};
use std::{ptr::null_mut, time::Instant};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

// Single keys and registered chords share release timing and cancellation.
#[derive(Default, Debug, PartialEq)]
enum Hold {
    #[default]
    Idle,
    Pressed,
    Released(u64),
}
impl Hold {
    fn sample(&mut self, now: u64, down: bool, delay: u32, hidden: bool) -> Action {
        if down {
            *self = Self::Pressed;
            return if hidden { Action::Reveal } else { Action::None };
        }
        if *self == Self::Pressed {
            *self = Self::Released(now);
        }
        if let Self::Released(start) = *self {
            if now - start < u64::from(delay) {
                return Action::None;
            }
            *self = Self::Idle;
        }
        if hidden {
            Action::None
        } else {
            Action::CheckHide
        }
    }
}

#[derive(Default)]
struct Cycle {
    waiting: bool,
    entered: bool,
    activation_point: Option<(i32, i32)>,
    away: Option<u64>,
    arrived: Option<u64>,
}
#[derive(Debug, PartialEq)]
enum Action {
    None,
    Reveal,
    CheckHide,
}
impl Cycle {
    fn at_activation_point(&mut self, pt: POINT) -> bool {
        if self.activation_point == Some((pt.x, pt.y)) {
            return true;
        }
        self.activation_point = None;
        false
    }
    // Only hidden windows need a dwell timer. A visible window must cancel
    // a pending hide immediately on re-entry, even with a long reveal delay.
    fn waiting_to_reveal(
        &mut self,
        now: u64,
        hidden: bool,
        inside: bool,
        rule: &Preferences,
    ) -> bool {
        if !hidden || !inside || rule.latch {
            self.arrived = None;
            return hidden && inside && rule.latch;
        }
        let start = *self.arrived.get_or_insert(now);
        now - start < u64::from(rule.reveal_ms)
    }
    fn sample(
        &mut self,
        ms: u64,
        grace: bool,
        inside: bool,
        hit: bool,
        hidden: bool,
        delay: u32,
    ) -> Action {
        if self.waiting {
            if !inside || !hit {
                return Action::None;
            }
            self.waiting = false;
            self.entered = true;
        }
        if grace {
            return Action::None;
        }
        if inside {
            self.away = None;
            let reveal = !self.entered || hidden;
            self.entered = true;
            if reveal {
                return Action::Reveal;
            }
        } else {
            self.entered = false;
            if !hidden && ms - *self.away.get_or_insert(ms) >= u64::from(delay) {
                self.away = Some(ms);
                return Action::CheckHide;
            }
        }
        Action::None
    }
}

pub struct Controller {
    pub a: Lease,
    pub keys: Keys,
    pub can_fold: bool,
    pub warning: Option<String>,
    pub settings: Preferences,
    hold: Option<Hold>,
    next_idle_check: u64,
    last_cursor: Option<(i32, i32)>,
    next_pulse: u64,
    pending_show: Option<Instant>,
    placement_since: Option<Instant>,
    guard: Guard,
    pub freeze: Option<source::freeze::Client>,
    waking: bool,
    cycle: Cycle,
    last: Rect,
    clock: Instant,
    grace_until: u64,
}
impl Controller {
    pub fn new(a: Lease, guard: Guard) -> Self {
        Self {
            cycle: Cycle {
                waiting: a.whole && a.was_minimized,
                ..Default::default()
            },
            last: a.bounds,
            a,
            guard,
            freeze: None,
            waking: false,
            keys: Keys::new(null_mut()),
            can_fold: false,
            warning: None,
            settings: Preferences::default(),
            hold: None,
            next_idle_check: 0,
            last_cursor: None,
            next_pulse: 0,
            pending_show: None,
            placement_since: None,
            clock: Instant::now(),
            grace_until: 0,
        }
    }
    pub fn start(&mut self, hwnd: HWND, crop: Option<Rect>, auto_hide: bool) -> Res {
        self.keys = Keys::new(hwnd);
        let config = keys::load()?;
        self.warning = self
            .keys
            .apply(&config, true, true, false)?
            .map(|e| crate::keys::detail(&e));
        self.settings = config.settings;
        self.can_fold = !self.keys.current()["toolbar"].is_empty();
        // Keep the live registrations through takeover. Never crop or lift
        // before we own the release chord, even if the picker probe succeeded.
        self.a.verify_start(true)?;
        if let Some(rect) = crop {
            self.a.crop(rect)?
        }
        if self.a.whole && self.a.was_minimized {
            self.a.reveal()?
        }
        self.a.configure_visuals(&self.settings)?;
        if auto_hide {
            self.mode(Some(self.settings.mode))?;
        }
        ipc::publish(hwnd, self.a.token)?;
        self.grace(1200);
        Ok(())
    }
    pub fn reply_key(&self, i: isize) -> isize {
        if i as usize == keys::NAMES.len() {
            return self.keys.id(keys::HOLD) as isize + 1;
        }
        let Some(name) = keys::NAMES.get(i as usize) else {
            return 0;
        };
        self.keys.id(name) as isize + 1
    }
    pub fn grace(&mut self, ms: u64) {
        self.grace_until = self.ms() + ms;
        self.cycle.away = None;
        self.cycle.arrived = None;
    }
    fn ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }
    pub fn safe(&mut self) -> Res {
        if let Some(f) = &mut self.freeze {
            f.resume()?;
            self.waking = false;
        }
        self.a.identity(true)?;
        self.finish_show()?;
        self.a.sync_visibility()?;
        Ok(())
    }
    fn reveal(&mut self) -> Res {
        if let Some(f) = &mut self.freeze
            && !f.request(false)?
        {
            self.waking = true;
            return Ok(());
        }
        if self.pending_show.is_some() {
            return Ok(());
        }
        if self.a.whole && self.a.hidden && !self.a.alpha_hide {
            self.a.queue_show()?;
            self.pending_show = Some(Instant::now());
            Ok(())
        } else {
            self.a.reveal()
        }
    }
    // A new command is a serialization boundary. Never report success to
    // IPC, or let an older queued reveal overtake a subsequent hide.
    pub fn finish_show(&mut self) -> Res {
        if let Some(start) = self.pending_show.take() {
            self.a.confirm_show(start)?;
            self.a.lift()?;
        }
        Ok(())
    }
    pub fn holding(&self) -> bool {
        self.hold.is_some()
    }
    pub fn interval(&self, events: bool) -> u32 {
        if self.freeze.as_ref().is_some_and(|f| f.changing())
            || self.pending_show.is_some()
            || self
                .hold
                .as_ref()
                .is_some_and(|h| *h != Hold::Idle || self.keys.single_hold())
        {
            15
        } else if self.a.hover && self.a.hidden {
            30
        } else if !events || self.a.hover || !self.a.whole || self.placement_since.is_some() {
            60
        } else {
            250
        }
    }
    pub fn toggle_auto(&mut self) -> Res {
        let enable = !self.a.hover && !self.holding();
        self.mode(enable.then_some(self.settings.mode))?;
        if enable && self.controlled() {
            // The user's explicit Job activation is not a mouse-leave event.
            // Hide first, then request the pause through the existing owner.
            self.grace(0);
            self.cycle.activation_point = cursor().map(|p| (p.x, p.y));
            self.a.show(false)?;
            self.sync_freeze()?;
        }
        Ok(())
    }
    fn controlled(&self) -> bool {
        self.freeze
            .as_ref()
            .is_some_and(|f| f.method == source::freeze::Method::Job)
    }
    pub fn update_settings(&mut self, next: Preferences) -> Res {
        if (self.a.hover || self.holding())
            && (next.mode != self.settings.mode
                || (self.holding() && next.hold != self.settings.hold))
        {
            self.mode(None)?;
        }
        self.cycle.arrived = None;
        self.last_cursor = None;
        self.a.configure_visuals(&next)?;
        self.settings = next;
        Ok(())
    }
    fn mode(&mut self, next: Option<Mode>) -> Res {
        self.next_idle_check = 0;
        self.last_cursor = None;
        let hold = next == Some(Mode::Hold);
        if hold {
            check(self.keys.id(keys::HOLD) != 0, "hold_not_configured")?;
            check(self.a.whole || self.a.cropped(), "select_first")?;
        }
        self.cycle = Cycle {
            // Wait only for the first genuine entry after restoring a minimized
            // window. Re-arming while manually hidden must still allow reveal.
            waiting: next == Some(Mode::Hover) && self.cycle.waiting,
            ..Default::default()
        };
        self.a.set_hover(next == Some(Mode::Hover))?;
        self.hold = hold.then_some(Hold::Idle);
        if hold && !self.a.hidden {
            self.a.show(false)?
        } else if next.is_none() && self.a.hidden {
            self.a.reveal()?
        }
        Ok(())
    }
    pub fn full(&mut self) -> Res {
        self.mode(None)?;
        self.a.return_home()?;
        self.a.full()
    }
    pub fn stop_reset_crop(&mut self) -> Res {
        // The source is already visible. Do not reveal/reapply the lost mask.
        self.a.full()?;
        self.mode(None)?;
        self.a.return_home()
    }
    pub fn command(&mut self, id: u32, value: isize) -> Res {
        let on = value == 1;
        match id {
            ipc::HOVER if !on && self.holding() => Ok(()),
            ipc::HOVER => self.mode(on.then_some(Mode::Hover)),
            ipc::HOLD if !on && !self.holding() => Ok(()),
            ipc::HOLD if on && self.holding() => Ok(()),
            ipc::HOLD => self.mode(on.then_some(Mode::Hold)),
            ipc::TASKBAR => self.a.taskbar(on),
            ipc::SHOW | ipc::RESCUE => {
                self.hold = None;
                self.cycle = Cycle::default();
                self.a.set_hover(false)?;
                if on || id == ipc::RESCUE {
                    self.reveal()
                } else {
                    self.a.show(false)
                }
            }
            ipc::PIN => self.a.pin(on),
            ipc::MOVE => self
                .a
                .move_to(value as i16 as i32, (value >> 16) as i16 as i32),
            _ => Err("command".into()),
        }
    }
    // Only skip the expensive checks for an unchanged input. WinEvents
    // bypass this gate. A delayed hide, placement change or pending reveal
    // must continue to make progress even with a stationary cursor.
    pub fn idle_sample(&mut self, events: bool) -> bool {
        self.idle_with(events, cursor)
    }
    pub fn idle_with(&mut self, events: bool, position: impl FnOnce() -> Option<POINT>) -> bool {
        let now = self.ms();
        if self.freeze.as_ref().is_some_and(|f| f.changing())
            || self.waking
            || self.pending_show.is_some()
            || self.placement_since.is_some()
            || self.cycle.arrived.is_some()
        {
            return false;
        }
        if now >= self.next_idle_check {
            self.next_idle_check = now + if events && self.a.whole { 240 } else { 60 };
            return false;
        }
        if self.hold == Some(Hold::Idle) && self.keys.single_hold() {
            return !self.keys.hold_down();
        }
        self.a.hover
            && !self.cycle.waiting
            && (self.a.hidden
                || (self.cycle.entered && self.cycle.away.is_none() && now >= self.grace_until))
            && self.last_cursor == position().map(|p| (p.x, p.y))
    }
    pub fn tick(&mut self, paused: bool, overlay: bool) -> Res {
        self.tick_with(paused, overlay, cursor)
    }
    pub fn tick_with(
        &mut self,
        paused: bool,
        overlay: bool,
        position: impl FnOnce() -> Option<POINT>,
    ) -> Res {
        if let Some(f) = &mut self.freeze {
            if !f.poll()? {
                return self.heartbeat();
            }
            if self.waking {
                self.waking = false;
                self.reveal()?;
            }
        }
        if paused || overlay {
            self.cycle.arrived = None;
            self.next_idle_check = 0;
        }
        check(!self.guard.exited()?, "guard_exited")?;
        let h = self.a.hwnd as HWND;
        // SAFETY: these queries treat invalid or expired HWNDs as absent.
        check(
            unsafe { GetPropW(h, source::KEY) } as i64 == self.a.token,
            "source_lost",
        )?;
        if !overlay {
            let Some(b) = self.a.sample_geometry()? else {
                // A frame transition can briefly change IsZoomed. Suspend actions
                // rather than ending the lease on a single timer sample.
                self.cycle.arrived = None;
                let since = self.placement_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_millis() < 300 {
                    return self.heartbeat();
                }
                return Err(if self.a.iconic() {
                    "source_minimized"
                } else {
                    "placement_changed"
                }
                .into());
            };
            self.placement_since = None;
            if self.last != b {
                let resized = (self.last.w, self.last.h) != (b.w, b.h);
                self.last = b;
                if resized && self.a.cropped() && self.a.visible_part(b).is_none() {
                    // Never leave an unreachable mask when the entire selection is outside.
                    self.mode(None)?;
                    self.a.full()?;
                }
                if resized || self.a.whole {
                    self.grace(800);
                }
            }
            if let Some(start) = self.pending_show {
                if !self.a.try_finish_reveal()? {
                    check(start.elapsed().as_millis() < 800, "show_pending")?;
                    return self.heartbeat();
                }
                self.pending_show = None;
            } else if self.a.sync_visibility()? {
                if let Some(f) = &mut self.freeze {
                    f.request(false)?;
                }
                self.grace(800)
            }
            self.a.sync_crop()?;
            if self.holding() {
                // No WM_HOTKEY for a passive key. Do not reveal while editing
                // bindings or dragging the toolbar; still detect releases.
                self.sample_hold(!paused && self.keys.single_hold())?;
            } else if !paused && self.a.hover {
                self.hover(b, position())?
            }
        }
        self.sync_freeze()?;
        self.heartbeat()
    }
    pub fn sync_freeze(&mut self) -> Res {
        if let Some(f) = &mut self.freeze
            && !f.paused
            && !f.changing()
            && self.a.hidden
            && self.pending_show.is_none()
            && !self.waking
        {
            f.request(true)?;
        }
        Ok(())
    }
    fn heartbeat(&mut self) -> Res {
        let now = self.ms();
        if now >= self.next_pulse {
            self.guard.pulse()?;
            self.next_pulse = now + 250;
        }
        Ok(())
    }
    pub fn sample_hold(&mut self, press: bool) -> Res {
        let now = self.ms();
        let Some(hold) = &mut self.hold else {
            return Ok(());
        };
        let down = (press || *hold == Hold::Pressed) && self.keys.hold_down();
        match hold.sample(now, down, self.settings.hold_ms, self.a.hidden) {
            Action::Reveal => self.reveal(),
            Action::CheckHide => self.a.show(false),
            Action::None => Ok(()),
        }
    }
    fn hover(&mut self, b: Rect, position: Option<POINT>) -> Res {
        let Some(pt) = position else {
            self.last_cursor = None;
            self.cycle.arrived = None;
            return Ok(());
        };
        let mut inside = self.a.inside(b, pt.x, pt.y)?
            || (!self.a.hidden
                && self.cycle.entered
                && self.settings.margin_px > 0
                && self.a.near(b, pt.x, pt.y, self.settings.margin_px)?);
        if self.cycle.at_activation_point(pt) {
            inside = false;
        } else if inside && self.controlled() {
            // A maximized target often covers the review and manager. Clicking
            // their controls is not an entry into the hidden source.
            let mut pid = 0;
            // SAFETY: hit test only; the output lives for this synchronous call.
            unsafe {
                GetWindowThreadProcessId(WindowFromPoint(pt), &mut pid);
            }
            inside = pid != std::process::id();
        }
        // SAFETY: hit testing only. GA_ROOT deliberately excludes owned popups.
        let hit = self.cycle.waiting
            && inside
            && unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) as isize == self.a.hwnd };
        let now = self.ms();
        let grace = !self.a.hidden && now < self.grace_until;
        // A cursor observed during grace has not yet driven the cycle.
        self.last_cursor = (!grace).then_some((pt.x, pt.y));
        if self
            .cycle
            .waiting_to_reveal(now, self.a.hidden, inside, &self.settings)
        {
            return Ok(());
        }
        match self.cycle.sample(
            now,
            grace,
            inside,
            hit,
            self.a.hidden,
            self.settings.hover_ms,
        ) {
            Action::Reveal => {
                self.cycle.arrived = None;
                self.reveal()
            }
            Action::CheckHide if !self.a.busy() => self.a.show(false),
            _ => Ok(()),
        }
    }
}
pub fn cursor() -> Option<POINT> {
    let mut pt = POINT::default();
    // SAFETY: one writable point; inaccessible input desktops skip this sample.
    (unsafe { GetCursorPos(&mut pt) } != 0).then_some(pt)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hold_is_momentary_and_repress_cancels_release() {
        let mut h = Hold::Idle;
        assert_eq!(h.sample(0, false, 0, true), Action::None);
        assert_eq!(h.sample(1, true, 0, true), Action::Reveal);
        assert_eq!(h.sample(6000, true, 0, false), Action::None);
        assert_eq!(h.sample(6010, false, 0, false), Action::CheckHide);
        assert_eq!(h.sample(6020, false, 0, true), Action::None);
        assert_eq!(h.sample(6030, true, 500, true), Action::Reveal);
        assert_eq!(h.sample(6040, false, 500, false), Action::None);
        assert_eq!(h.sample(6539, true, 500, false), Action::None);
        assert_eq!(h.sample(7000, false, 500, false), Action::None);
        assert_eq!(h.sample(7499, false, 500, false), Action::None);
        assert_eq!(h.sample(7500, false, 500, false), Action::CheckHide);
        assert_eq!(h, Hold::Idle);
    }
    #[test]
    fn hover_dwell_cancels_on_exit_and_latch_blocks_return() {
        let mut c = Cycle::default();
        let mut rule = Preferences {
            reveal_ms: 150,
            ..Preferences::default()
        };
        assert!(c.waiting_to_reveal(0, true, true, &rule));
        assert!(c.waiting_to_reveal(149, true, true, &rule));
        assert!(!c.waiting_to_reveal(150, true, false, &rule));
        assert!(c.waiting_to_reveal(200, true, true, &rule));
        assert!(!c.waiting_to_reveal(350, true, true, &rule));
        assert!(!c.waiting_to_reveal(351, false, true, &rule));
        rule.latch = true;
        assert!(c.waiting_to_reveal(5000, true, true, &rule));
        assert!(c.waiting_to_reveal(9999, true, true, &rule));
        rule.latch = false;
        rule.reveal_ms = 0;
        assert!(!c.waiting_to_reveal(10000, true, true, &rule));
    }
    #[test]
    fn activation_click_cannot_immediately_wake_a_maximized_job() {
        let mut cycle = Cycle {
            activation_point: Some((50, 60)),
            ..Default::default()
        };
        let start = POINT { x: 50, y: 60 };
        assert!(cycle.at_activation_point(start));
        assert!(cycle.at_activation_point(start));
        assert!(!cycle.at_activation_point(POINT { x: 51, y: 60 }));
        assert!(!cycle.at_activation_point(start));
    }
    #[test]
    fn hover_accepts_zero_and_custom_delay() {
        let mut c = Cycle::default();
        assert_eq!(
            c.sample(100, false, false, false, false, 0),
            Action::CheckHide
        );
        assert_eq!(c.sample(200, false, true, false, true, 0), Action::Reveal);
        assert_eq!(c.sample(400, false, false, false, false, 800), Action::None);
        assert_eq!(
            c.sample(1199, false, false, false, false, 800),
            Action::None
        );
        assert_eq!(
            c.sample(1200, false, false, false, false, 800),
            Action::CheckHide
        );
    }
    #[test]
    fn minimized_needs_real_hit_even_during_grace() {
        let mut c = Cycle {
            waiting: true,
            ..Default::default()
        };
        assert_eq!(c.sample(5000, false, true, false, false, 300), Action::None);
        assert_eq!(
            c.sample(6000, false, false, false, false, 300),
            Action::None
        );
        assert!(c.waiting);
        assert_eq!(c.sample(7000, true, true, true, false, 300), Action::None);
        assert!(!c.waiting);
        assert_eq!(
            c.sample(8200, false, false, false, false, 300),
            Action::None
        );
        assert_eq!(
            c.sample(8499, false, false, false, false, 300),
            Action::None
        );
        assert_eq!(
            c.sample(8500, false, false, false, false, 300),
            Action::CheckHide
        );
        assert_eq!(
            c.sample(8700, false, false, false, false, 300),
            Action::None
        );
        assert_eq!(
            c.sample(8800, false, false, false, false, 300),
            Action::CheckHide
        );
        assert_eq!(
            c.sample(8830, false, true, false, true, 300),
            Action::Reveal
        );
        assert_eq!(c.sample(8890, false, true, false, false, 300), Action::None);
    }
}
