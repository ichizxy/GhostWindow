use super::*;
use crate::ipc;
use std::cell::Cell;
pub(super) mod events;
pub(super) mod selector;
const SELECT: i32 = 10;
const DRAG: i32 = 12;
const AUTO: i32 = 15;
const RELEASE: i32 = 18;
const EDIT: i32 = 19;

pub(super) struct Bridge<'a> {
    controller: RefCell<&'a mut Controller>,
    failure: RefCell<Option<String>>,
    drag: Cell<Option<(POINT, Rect)>>,
    token: usize,
    replies: Cell<[isize; keys::NAMES.len() + 1]>,
}
impl Bridge<'_> {
    pub(super) fn message(&self, h: HWND, m: u32, w: usize, l: isize) -> Option<isize> {
        // A native popup menu runs a nested pump. Keep the guard alive and
        // honor key releases while the user is deciding, without re-entry.
        if m == WM_TIMER
            && w == 1
            && let Ok(mut c) = self.controller.try_borrow_mut()
        {
            if let Err(e) = c.tick(true, false) {
                self.failure.replace(Some(e));
                // SAFETY: unwind on the owning pump, after the menu closes.
                unsafe {
                    EndMenu();
                    PostMessageW(h, CLOSE, 0, 0);
                }
            }
            return Some(0);
        }
        let id = m.checked_sub(ipc::BASE)?;
        if !(ipc::HOVER..=ipc::HOLD).contains(&id) || w != self.token {
            return None;
        }
        if id == ipc::KEY {
            return Some(*self.replies.get().get(l as usize).unwrap_or(&0));
        }
        let Ok(mut c) = self.controller.try_borrow_mut() else {
            return Some(0);
        };
        if id == ipc::HOLDING {
            return Some(1 + c.holding() as isize);
        }
        if self.drag.get().is_some() || self.failure.borrow().is_some() {
            return Some(0);
        }
        if id == ipc::TOOLBAR && l != 1 && !c.can_fold {
            return Some(2);
        }
        if id == ipc::HOLD && l == 1 && c.keys.id(keys::HOLD) == 0 {
            return Some(3);
        }
        if id == ipc::TASKBAR && c.a.no_switcher {
            return Some(8);
        }
        if id == ipc::MOVE && c.a.maximized() {
            return Some(4);
        }
        if ((matches!(id, ipc::HOVER | ipc::HOLD) && l == 1) || (id == ipc::SHOW && l != 1))
            && !ready(&c.a)
        {
            return Some(0);
        }
        let was_auto = c.holding() || c.a.hover;
        let action = c.safe().and_then(|_| {
            if id == ipc::TOOLBAR {
                toolbar(h, l == 1);
                Ok(())
            } else {
                c.command(id, l)?;
                c.finish_show()
            }
        });
        if let Err(e) = action {
            self.failure.replace(Some(e));
            // SAFETY: let the pump unwind and recover on this thread.
            unsafe {
                PostMessageW(h, CLOSE, 0, 0);
            }
            return Some(0);
        }
        // SAFETY: re-evaluate the polling cadence and toolbar after IPC,
        // without waiting for an idle (250 ms) timer to expire.
        if matches!(
            id,
            ipc::HOVER | ipc::HOLD | ipc::TOOLBAR | ipc::TASKBAR | ipc::PIN
        ) || was_auto != (c.holding() || c.a.hover)
        {
            unsafe {
                PostMessageW(h, events::REFRESH, 0, 0);
            }
        }
        Some(1)
    }
    fn title(&self, f: &Form, c: &Controller) {
        let map = c.keys.current();
        let mode = if c.a.whole {
            t!("whole_mode")
        } else {
            t!("crop")
        };
        let mut caption = [0; 25];
        // SAFETY: fixed writable buffer, read-only query of the selected source.
        let len =
            unsafe { GetWindowTextW(c.a.hwnd as HWND, caption.as_mut_ptr(), caption.len() as i32) };
        let target = if len > 0 {
            String::from_utf16_lossy(&caption[..len as usize])
        } else {
            c.a.pid.to_string()
        };
        let fold = if c.can_fold {
            t!("toolbar_key", key = &map["toolbar"]).into_owned()
        } else {
            String::new()
        };
        let hold = if c.settings.mode == Mode::Hold {
            t!("hold_prefix", key = &c.settings.hold).into_owned()
        } else {
            String::new()
        };
        let area = if c.a.cropped() {
            c.a.screen_box()
                .ok()
                .map(|r| format!("{} × {} · ", r.w, r.h))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let subject = c.warning.as_deref().unwrap_or(&target);
        set(
            f.h,
            &t!(
                "bar_title",
                release = &map["release"],
                mode = mode,
                area = area,
                hold = hold,
                subject = subject,
                fold = fold
            ),
        );
        self.replies
            .set(std::array::from_fn(|i| c.reply_key(i as isize)));
        // SAFETY: live button.
        unsafe {
            EnableWindow(f.child(17), c.can_fold as i32);
        }
    }
}
fn ready(a: &Lease) -> bool {
    a.whole || a.cropped()
}
fn toolbar(h: HWND, show: bool) {
    // SAFETY: h is our own top-level window.
    unsafe {
        ShowWindow(h, if show { SW_SHOW } else { SW_HIDE });
        if show {
            BringWindowToTop(h);
        }
    }
}
type BarState = [bool; 9];
fn update(f: &Form, c: &Controller, previous: &mut Option<BarState>) {
    // SAFETY: local toolbar. Keep the initial pre-show layout and refresh
    // after reopening; folded sessions don't need source style queries.
    if previous.is_some() && unsafe { IsWindowVisible(f.h) } == 0 {
        return;
    }
    let a = &c.a;
    let state = [
        source::top(a.hwnd),
        a.hidden,
        a.hover,
        a.no_tab,
        ready(a),
        c.holding(),
        c.settings.mode == Mode::Hold,
        a.maximized(),
        a.no_switcher,
    ];
    let old = previous.replace(state);
    if old == Some(state) {
        return;
    }
    let changed = |i: usize| old.is_none_or(|v| v[i] != state[i]);
    if changed(0) {
        set(f.child(13), &if state[0] { t!("unpin") } else { t!("pin") });
    }
    if changed(1) {
        set(
            f.child(14),
            &if a.hidden {
                t!("show_now")
            } else {
                t!("hide_now")
            },
        );
    }
    if changed(2) || changed(5) || changed(6) {
        set(
            f.child(AUTO),
            &if c.holding() {
                t!("stop_hold")
            } else if a.hover {
                t!("stop_auto")
            } else if c.settings.mode == Mode::Hold {
                t!("start_hold")
            } else {
                t!("start_auto")
            },
        );
    }
    if changed(3) || changed(8) {
        set(
            f.child(16),
            &if a.no_tab || a.no_switcher {
                t!("taskbar")
            } else {
                t!("taskbar_on")
            },
        );
    }
    // SAFETY: live buttons.
    unsafe {
        if changed(8) {
            EnableWindow(f.child(16), (!a.no_switcher) as i32);
        }
        if changed(7) {
            EnableWindow(f.child(DRAG), (!state[7]) as i32);
        }
        if changed(4) {
            EnableWindow(f.child(14), state[4] as i32);
            EnableWindow(f.child(AUTO), state[4] as i32);
        }
    }
}
fn form(a: &Lease) -> Res<Form> {
    let columns = [
        (72, (SELECT, t!("select")), (11, t!("whole"))),
        (132, (AUTO, t!("start_auto")), (DRAG, t!("drag_window"))),
        (100, (14, t!("hide_now")), (13, t!("pin"))),
        (100, (16, t!("taskbar")), (EDIT, t!("settings"))),
        (108, (RELEASE, t!("release")), (17, t!("fold_bar"))),
    ];
    let columns = &columns[usize::from(a.whole)..];
    let width = 16 + columns.iter().map(|(w, ..)| w + 8).sum::<i32>();
    let f = Form::new("Ghost A2", null_mut(), width, 108, Some(a.bounds))?;
    for row in 0..2 {
        let mut x = 12;
        for (w, first, second) in columns {
            let &(id, ref label) = if row == 0 { first } else { second };
            let rect = [x, 12 + row * 46, *w, 38];
            if matches!(id, AUTO | SELECT) {
                f.accent(id, label, rect)?;
            } else {
                f.button(id, label, rect)?;
            }
            x += w + 8;
        }
    }
    Ok(f)
}
struct Endpoint(HWND);
impl Drop for Endpoint {
    fn drop(&mut self) {
        // SAFETY: declared after Bridge, so detaches before its storage is released.
        unsafe {
            SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
            KillTimer(self.0, 1);
            RemovePropW(self.0, ipc::TOOLBAR_PROPERTY);
        }
    }
}
pub fn run(c: &mut Controller, crop: Option<Rect>, auto_hide: bool) -> Res {
    let f = form(&c.a)?;
    c.start(f.h, crop, auto_hide)?;
    let watch = events::Watch::new(&c.a);
    let bridge = Bridge {
        token: c.a.token as usize,
        drag: Cell::new(None),
        failure: RefCell::new(None),
        replies: Cell::new([0; keys::NAMES.len() + 1]),
        controller: RefCell::new(c),
    };
    bridge.title(&f, &bridge.controller.borrow());
    let mut last = None;
    update(&f, &bridge.controller.borrow(), &mut last);
    // SAFETY: bridge is stable until Endpoint detaches on all pump exits.
    unsafe {
        SetWindowLongPtrW(f.h, GWLP_USERDATA, &bridge as *const _ as isize);
    }
    let _endpoint = Endpoint(f.h);
    let _tray = tray::Tray::install(f.h, bridge.controller.borrow().can_fold);
    f.show();
    let result = loop {
        let result = pump(&f, &bridge, &mut last, &watch);
        let result = bridge.failure.take().map_or(result, Err);
        if !matches!(&result, Err(e) if e == "chrome_reset") {
            break result;
        }
        let mut c = bridge.controller.borrow_mut();
        crate::runtime::trace(c.a.token, "crop_reset", "chrome_reset");
        c.stop_reset_crop()?;
        bridge.drag.set(None);
        update(&f, &c, &mut last);
        set(f.h, &t!("bar_reset"));
        f.show();
    };
    bridge.controller.borrow_mut().keys = Keys::new(null_mut());
    result
}
fn pump(f: &Form, bridge: &Bridge, last: &mut Option<BarState>, watch: &events::Watch) -> Res {
    let drag = f.child(DRAG);
    let mut picked = false;
    // Single keys need both edges sampled. Registered chords wake the pump
    // on press and need fast sampling only until the release completes.
    let interval = Cell::new(0);
    let schedule = |desired| -> Res {
        if interval.get() != desired {
            interval.set(desired);
            // SAFETY: replace our own timer, destroyed with Endpoint.
            check(unsafe { SetTimer(f.h, 1, desired, None) } != 0, "timer")?;
        }
        Ok(())
    };
    let mut refresh = |c: &Controller| -> Res {
        schedule(c.interval(watch.active()))?;
        update(f, c, last);
        Ok(())
    };
    refresh(&bridge.controller.borrow())?;
    loop {
        let mut m = next()?;
        if m.hwnd.is_null() && watch.matches(&m, &bridge.controller.borrow().a) {
            let mut c = bridge.controller.borrow_mut();
            let hidden = c.a.hidden;
            c.tick(bridge.drag.get().is_some(), false)?;
            if hidden != c.a.hidden {
                refresh(&c)?;
            } else {
                // Many native hints can describe a single IPC operation.
                // Reconcile the controls once, not on every intermediate state.
                schedule(c.interval(watch.active()).min(60))?;
            }
            continue;
        }
        // Coalesce only consecutive moves. Never skip button-up, capture
        // changes, IPC, hotkeys or a close. Peek outside the RefCell borrow.
        if m.hwnd == drag && m.message == WM_MOUSEMOVE && bridge.drag.get().is_some() {
            for _ in 0..32 {
                let mut queued = MSG::default();
                // SAFETY: inspect this thread's queue without filtering out
                // earlier messages. Only remove a move for our drag control.
                unsafe {
                    if PeekMessageW(&mut queued, null_mut(), 0, 0, PM_NOREMOVE) == 0
                        || queued.hwnd != drag
                        || queued.message != WM_MOUSEMOVE
                        || PeekMessageW(&mut queued, drag, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE)
                            == 0
                    {
                        break;
                    }
                }
                m = queued;
            }
        }
        if m.hwnd == f.h && m.message == tray::EVENT {
            let session = tray::Session::from(&**bridge.controller.borrow());
            match tray::action(&m, Some(session)) {
                Some(tray::Action::Open) => {
                    f.show();
                    refresh(&bridge.controller.borrow())?;
                }
                Some(tray::Action::Fold) => toolbar(f.h, false),
                Some(tray::Action::Exit) => {
                    crate::runtime::trace(bridge.token as i64, "release", "tray");
                    return Ok(());
                }
                Some(tray::Action::ShowSource) => {
                    let mut c = bridge.controller.borrow_mut();
                    c.safe()?;
                    c.command(ipc::SHOW, 1)?;
                    refresh(&c)?;
                }
                Some(tray::Action::Settings { hide }) => {
                    f.show();
                    let id = if hide { editor::HIDE_TRAY } else { EDIT };
                    // SAFETY: route to the same handler as the Settings button.
                    unsafe {
                        PostMessageW(f.h, ACT, id as usize, 0);
                    }
                }
                None => {}
            }
            continue;
        }
        // SAFETY: on our UI thread; compare capture against our own drag control.
        unsafe {
            let mut c = bridge.controller.borrow_mut();
            if bridge.drag.get().is_some() && GetCapture() != drag {
                bridge.drag.set(None);
                if c.a.whole {
                    c.grace(800)
                }
            }
            if m.hwnd == drag {
                match m.message {
                    WM_LBUTTONDOWN => {
                        c.safe()?;
                        if c.a.hidden && !c.holding() {
                            c.a.reveal()?
                        }
                        bridge.drag.set(Some((m.pt, c.a.screen_box()?)));
                    }
                    WM_MOUSEMOVE => {
                        SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                        if let Some((p, r)) = bridge.drag.get() {
                            c.safe()?;
                            c.a.move_to(r.x + m.pt.x - p.x, r.y + m.pt.y - p.y)?;
                        }
                    }
                    _ => {}
                }
            }
            if m.hwnd == f.h {
                let busy = bridge.drag.get().is_some();
                match m.message {
                    CLOSE => {
                        crate::runtime::trace(c.a.token, "close", "toolbar");
                        return Ok(());
                    }
                    events::REFRESH => {
                        refresh(&c)?;
                        continue;
                    }
                    WM_TIMER => {
                        if !busy && c.idle_sample(watch.active()) {
                            continue;
                        }
                        c.tick(busy, false)?;
                        refresh(&c)?;
                        continue;
                    }
                    WM_HOTKEY | ACT => {
                        let id = if m.message == ACT {
                            (m.wParam & 65535) as i32
                        } else {
                            match c.keys.lookup(m.wParam as i32) {
                                Some("release") => RELEASE,
                                Some("toolbar") => 17,
                                Some("taskbar") => 16,
                                Some("hover") => AUTO,
                                Some("show") => 14,
                                Some("pin") => 13,
                                Some(keys::HOLD) => {
                                    c.sample_hold(true)?;
                                    refresh(&c)?;
                                    continue;
                                }
                                _ => continue,
                            }
                        };
                        if id == RELEASE {
                            crate::runtime::trace(
                                c.a.token,
                                "release",
                                if m.message == ACT { "button" } else { "hotkey" },
                            );
                            return Ok(());
                        }
                        if busy && id != 21 {
                            continue;
                        }
                        c.safe()?;
                        match id {
                            SELECT if !c.a.whole => {
                                if selector::select(f, &mut c, &mut picked)? {
                                    return Ok(());
                                }
                                if c.a.cropped() {
                                    bridge.title(f, &c);
                                }
                            }
                            11 if !c.a.whole => {
                                c.full()?;
                                bridge.title(f, &c);
                            }
                            13 => {
                                let pin = !source::top(c.a.hwnd);
                                c.command(ipc::PIN, pin as isize)?;
                                if m.message == ACT {
                                    SetActiveWindow(f.h);
                                }
                            }
                            14 if ready(&c.a) => {
                                let on = c.a.hidden;
                                c.command(ipc::SHOW, on as isize)?;
                            }
                            AUTO if ready(&c.a) => c.toggle_auto()?,
                            16 if !c.a.no_switcher => {
                                let on = c.a.no_tab;
                                c.command(ipc::TASKBAR, on as isize)?;
                            }
                            17 if c.can_fold => toolbar(f.h, IsWindowVisible(f.h) == 0),
                            EDIT | editor::HIDE_TRAY => {
                                if editor::open(f, Some(&mut c), id == editor::HIDE_TRAY)? {
                                    return Ok(());
                                }
                                bridge.title(f, &c);
                            }
                            21 if c.a.no_tab => c.command(ipc::TASKBAR, 0)?,
                            _ => {}
                        }
                        refresh(&c)?;
                        continue;
                    }
                    _ => {}
                }
            }
            drop(c);
            dispatch(f.h, &m);
        }
    }
}
