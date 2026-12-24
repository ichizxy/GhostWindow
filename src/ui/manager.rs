//! Interactive entry point. One dashboard routes operations by HWND and
//! generation. The original CLI toolbar remains a standalone single lease.
use super::*;
use crate::{ipc, keys::Preferences};
use group::Group;
use std::cell::Cell;
use view::View;

mod catalog;
mod frost;
mod group;
mod learn;
pub(super) mod paint;
mod settings;
mod view;
const RELOAD: u32 = WM_APP + 36;
const REPAINT: u32 = WM_APP + 37;
pub(crate) fn caption(h: HWND) -> String {
    let mut buf = [0u16; 1024];
    // SAFETY: local writable buffer.
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n as usize])
}
fn error(e: &str) -> String {
    match e {
        "freeze_disabled" => t!("freeze_disabled").into_owned(),
        "freeze_unsupported" => t!("freeze_unsupported").into_owned(),
        "freeze_children" => t!("freeze_children").into_owned(),
        "freeze_prior_pause" => t!("freeze_prior_pause").into_owned(),
        "freeze_scope" => t!("freeze_scope").into_owned(),
        "freeze_siblings" => t!("freeze_siblings").into_owned(),
        "freeze_timeout" => t!("freeze_timeout").into_owned(),
        "freeze_profile" => t!("freeze_profile").into_owned(),
        "freeze_locator" => t!("freeze_locator").into_owned(),
        "freeze_transfer" => t!("freeze_transfer").into_owned(),
        "freeze_unknown" | "freeze_record" => t!("freeze_unknown").into_owned(),
        "freeze_path" => t!("freeze_path").into_owned(),
        "freeze_mode" => t!("freeze_mode_error").into_owned(),
        "restart_single" => t!("restart_single").into_owned(),
        "chrome_profile" => t!("chrome_profile").into_owned(),
        "chrome_taken" => t!("chrome_taken").into_owned(),
        "restart_close" => t!("restart_close").into_owned(),
        "restart_timeout" => t!("restart_timeout").into_owned(),
        e if e.starts_with("freeze_") => t!("freeze_failed", reason = e).into_owned(),
        "switcher" => t!("switcher_error").into_owned(),
        "profile_config" => t!("profile_config").into_owned(),
        "profile_save" => t!("save_error").into_owned(),
        "invalid_margin" => t!("margin_error").into_owned(),
        "opacity" | "opacity_changed" => t!("layer_error").into_owned(),
        "invalid_opacity" => t!("opacity_error").into_owned(),
        "invalid_delay" => t!("delay_range").into_owned(),
        "select_first" => t!("select_first").into_owned(),
        "restore_failed" => t!("restore_retry").into_owned(),
        "already_managed" => t!("managed").into_owned(),
        "maximized" => t!("maximized").into_owned(),
        "chrome_reset" => t!("chrome_reset").into_owned(),
        "clipboard" => t!("clipboard_error").into_owned(),
        _ => picker::problem(e),
    }
}
struct Panel {
    group: RefCell<Group>,
    drag: Cell<Option<(isize, POINT, Rect)>>,
    scene: Cell<Option<paint::Scene>>,
}
// WM_DRAWITEM can reenter while Group is mutably borrowed. Only share
// the geometry snapshot, never the controller or the DWM registration.
fn with_scene<T: Default>(owner: HWND, f: impl FnOnce(&Cell<Option<paint::Scene>>) -> T) -> T {
    // SAFETY: same form slot and lifetime as message(); never escape Panel.
    let panel = unsafe { (GetWindowLongPtrW(owner, 0) as *const Panel).as_ref() };
    panel.map(|p| f(&p.scene)).unwrap_or_default()
}
struct Installed(HWND);
impl Drop for Installed {
    fn drop(&mut self) {
        // SAFETY: invalidate the extra slot before Panel or Form drops.
        unsafe {
            SetWindowLongPtrW(self.0, 0, 0);
            RemovePropW(self.0, ipc::panel::MARK);
            KillTimer(self.0, 1);
        }
    }
}

pub(super) fn message(h: HWND, m: u32, w: usize, l: isize) -> Option<isize> {
    if !matches!(m, WM_TIMER | WM_COPYDATA)
        && !(ipc::BASE + 1..=ipc::BASE + ipc::RELEASE).contains(&m)
    {
        return None;
    }
    // SAFETY: only manager form installs this slot on its UI thread.
    // Installed clears it before the stack owner is released.
    let panel = unsafe { (GetWindowLongPtrW(h, 0) as *const Panel).as_ref() }?;
    let Ok(mut g) = panel.group.try_borrow_mut() else {
        return Some(0);
    };
    if m == WM_COPYDATA {
        if panel.drag.get().is_some() {
            return Some(0);
        }
        let reply = ipc::panel::accept(l, |req| g.add_from_cli(req));
        if reply > 0 {
            // SAFETY: refresh on the UI thread, outside this IPC call.
            unsafe {
                PostMessageW(h, REPAINT, 0, 0);
            }
        }
        return Some(reply);
    }
    if m == WM_TIMER {
        if g.tick(None, Some(0)) {
            // SAFETY: menu loop will unwind to the normal pump.
            unsafe {
                PostMessageW(h, REPAINT, 0, 0);
            }
        }
        return Some(0);
    }
    let id = m - ipc::BASE;
    let token = if id == ipc::SET_RULE {
        w as u32 as i64
    } else {
        w as i64
    };
    let i = g.items.iter().position(|entry| entry.c.a.token == token)?;
    let c = &g.items[i].c;
    if id == ipc::GET_RULE {
        if l == 1 {
            return Some(c.settings.options() as isize);
        }
        return Some(c.settings.packed().unwrap_or(0));
    }
    if id == ipc::TASKBAR && c.a.no_switcher {
        return Some(8);
    }
    if id == ipc::HOLDING {
        return Some(1 + c.holding() as isize);
    }
    if id == ipc::KEY {
        return Some(if l as usize == NAMES.len() {
            c.reply_key(l)
        } else {
            NAMES
                .get(l as usize)
                .map_or(0, |name| g.keys.id(name) as isize + 1)
        });
    }
    if panel.drag.get().is_some() {
        return Some(0);
    }
    let result = match id {
        ipc::TOOLBAR => {
            if l != 1 && !g.foldable() {
                return Some(2);
            }
            view::show(h, l == 1);
            Ok(())
        }
        ipc::SET_RULE => {
            let extra = (w >> 32) as u32;
            let options = if extra == 0 {
                c.settings.options()
            } else {
                extra
            };
            Preferences::unpack(l)
                .and_then(|s| s.with_options(options))
                .and_then(|s| g.rule(i, s))
        }
        ipc::RELEASE => g.release(i),
        _ => g.items[i].drive(id, l),
    };
    // SAFETY: queue all list/preview work outside the synchronous call.
    unsafe {
        PostMessageW(
            h,
            if matches!(id, ipc::SET_RULE | ipc::RELEASE) {
                RELOAD
            } else {
                REPAINT
            },
            0,
            0,
        );
    }
    Some(match result {
        Ok(()) => 1,
        Err(e) if e == "maximized" => 4,
        Err(e) if e == "hold_not_configured" => 3,
        Err(e) if e == "select_first" => 6,
        Err(_) if id == ipc::SET_RULE => 5,
        Err(_) if id == ipc::RELEASE => 7,
        Err(_) => 0,
    })
}

pub fn manage(initial: &[(u32, isize)], review: Option<(source::freeze::Method, &str)>) -> Res {
    let (f, mut v) = view::form()?;
    let mut g = match Group::new(f.h) {
        Ok(g) => g,
        Err(e) if initial.is_empty() && e == "hotkey_config" => {
            editor::open(&f, None, false)?;
            Group::new(f.h)?
        }
        Err(e) => return Err(e),
    };
    for &(pid, hwnd) in initial {
        let mut a = Lease::candidate(hwnd, pid)?;
        a.whole = true;
        a.validate()?;
        if !a.was_minimized {
            a.probe()?;
        }
        let title = caption(hwnd as HWND);
        let rule = g.preset(&a);
        g.add(a, title, rule)?;
    }
    let panel = Panel {
        group: RefCell::new(g),
        drag: Cell::new(None),
        scene: Cell::new(None),
    };
    // SAFETY: manager's class reserves one pointer-sized slot, with Panel
    // stable until Installed detaches it on every return path.
    unsafe {
        SetWindowLongPtrW(f.h, 0, &panel as *const _ as isize);
    }
    let _guard = Installed(f.h);
    let _tray = tray::Tray::install(f.h, panel.group.borrow().foldable());
    f.show();
    v.reset(&f, &panel.group.borrow());
    // SAFETY: Installed clears the discovery marker before the panel drops.
    check(
        unsafe { SetPropW(f.h, ipc::panel::MARK, 1 as HANDLE) } != 0,
        "toolbar_identity",
    )?;
    let result = (|| {
        if let Some(review) = review
            && frost::open(&f, &mut panel.group.borrow_mut(), &mut v, Some(review))?
        {
            return Ok(());
        }
        pump(&f, &panel, &mut v)
    })();
    v.preview = None;
    panel.group.borrow_mut().release_all()?;
    result
}

fn apply(f: &Form, v: &mut View, g: &mut Group, i: usize, enable: bool) -> Res {
    v.read(f)?;
    g.rule(i, v.rule.clone())?;
    let w = &mut g.items[i];
    if enable && !w.auto() {
        w.c.toggle_auto()
            .inspect_err(|e| w.fault = Some(e.clone()))?;
    }
    Ok(())
}
fn select(f: &Form, v: &mut View, p: &Panel, i: usize, fresh: bool) -> Res<bool> {
    use toolbar::selector::{self, Pick};
    v.forget_preview();
    let mut g = p.group.borrow_mut();
    let mut w = g.items.remove(i);
    let token = w.c.a.token;
    let result = selector::pick(f, &mut w.c, || {
        g.tick(None, Some(0));
    });
    g.items.insert(i, w);
    if matches!(result, Ok(Pick::Exit)) {
        return Ok(true);
    }
    f.show();
    // Ask only after a valid drag, before touching the region. The modal
    // loop must keep servicing the other leases; recheck generation after it.
    let a = &g.items[i].c.a;
    let mut frame = Some(false);
    if matches!(result, Ok(Pick::Area { .. })) && fresh && a.assume {
        let can_default = a.can_default();
        let title = g.items[i].title.clone();
        drop(g);
        frame = picker::confirm(f.h, can_default, &title);
        g = p.group.borrow_mut();
    }
    let i = g
        .items
        .iter()
        .position(|w| w.c.a.token == token)
        .ok_or("source_lost")?;
    let c = &mut g.items[i].c;
    let applied = match (result, frame) {
        (Ok(Pick::Area { bounds, area }), Some(default)) => (|| -> Res {
            if fresh {
                c.a.verify_start(true)?;
                if default {
                    c.a.default_frame = true;
                    c.a.commit_expanded()?;
                }
            }
            selector::apply(c, bounds, area)
        })(),
        (Ok(Pick::Cancel(reason)), _) => {
            set(f.child(76), &reason);
            Ok(())
        }
        (Err(e), _) => Err(e),
        _ => Ok(()),
    };
    if fresh && (!c.a.cropped() || applied.is_err()) {
        g.release(i)?;
    } else if let Err(e) = &applied {
        g.items[i].fault = Some(e.clone());
    }
    v.list(f, &g);
    v.display(f, &g);
    applied.map(|_| false)
}
fn action(f: &Form, p: &Panel, v: &mut View, id: i32) -> Res<bool> {
    let h = v.selected;
    let mut g = p.group.borrow_mut();
    match id {
        39 => return frost::open(f, &mut g, v, None),
        30 => {
            v.read(f)?;
            let old = v.rule.clone();
            if settings::advanced(f, &mut g, &mut v.rule)? {
                return Ok(true);
            }
            if let Some(i) = g.index(h)
                && v.rule != old
            {
                g.rule(i, v.rule.clone())?;
                v.refilter(f, &g);
            }
            return Ok(false);
        }
        31 => {
            let selected = g
                .index(h)
                .map(|i| g.items[i].c.a.image.clone())
                .or_else(|| {
                    v.rows
                        .iter()
                        .find(|r| r.a.hwnd == h)
                        .map(|r| r.a.image.clone())
                });
            if selected.is_some() {
                v.read(f)?;
            }
            let previous = selected
                .as_deref()
                .and_then(|path| crate::profiles::find(&g.profiles, path))
                .cloned();
            if settings::profiles_dialog(f, &mut g, selected, &v.rule)? {
                return Ok(true);
            }
            if g.index(h).is_none()
                && previous.is_some_and(|p| crate::profiles::find(&g.profiles, &p.path).is_none())
            {
                v.load(f, &g);
            } else {
                v.display(f, &g);
            }
            return Ok(false);
        }
        12 => {
            v.reset(f, &g);
            return Ok(false);
        }
        13 if g.items.is_empty() && !f.child(13).is_null() => {
            picker::restart(f.h)?;
            return Ok(true);
        }
        10 | editor::HIDE_TRAY => {
            // Even an idle panel can own the shortcut for a hidden tray.
            let mut keys = std::mem::replace(&mut g.keys, Keys::new(f.h));
            let scope = editor::Scope::Group {
                freezing: g.items.iter().any(|w| w.c.freeze.is_some()),
            };
            let r = editor::dialog(f, None, &mut keys, scope, id == editor::HIDE_TRAY, || {
                g.tick(None, Some(0));
            });
            g.keys = keys;
            if r? {
                return Ok(true);
            }
            g.config = keys::load()?;
            g.rebind()?;
            v.load(f, &g);
            return Ok(false);
        }
        17 if g.foldable() => {
            view::show(f.h, false);
            v.preview(f, &g);
            return Ok(false);
        }
        21 => {
            for w in &mut g.items {
                if w.c.a.no_tab {
                    w.drive(ipc::TASKBAR, 0)?;
                }
            }
            return Ok(false);
        }
        50 | 51 => {
            v.read(f)?;
            v.recording = false;
            v.rule.mode = if id == 50 { Mode::Hover } else { Mode::Hold };
            v.mode(f);
            return Ok(false);
        }
        16 => {
            v.recording = true;
            v.modifier = 0;
            set(f.child(16), &t!("press_key"));
            return Ok(false);
        }
        _ => {}
    }
    if h == 0 {
        return Ok(false);
    }
    if let Some(i) = g.index(h) {
        let w = &mut g.items[i];
        match id {
            18 => {
                g.release(i)?;
                v.reset(f, &g);
                return Ok(false);
            }
            15 if !w.ready() => {
                drop(g);
                return select(f, v, p, i, false);
            }
            40 if w.c.freeze.is_some() && !w.c.a.hidden => w.drive(ipc::SHOW, 0)?,
            15 if w.auto() || (w.c.freeze.is_some() && w.c.a.hidden) => w.drive(ipc::SHOW, 1)?,
            15 | 20 => apply(f, v, &mut g, i, id == 15)?,
            22 => w.drive(ipc::SHOW, w.c.a.hidden as isize)?,
            23 => w.drive(ipc::PIN, (!source::top(h)) as isize)?,
            24 if !w.c.a.no_switcher => w.drive(ipc::TASKBAR, w.c.a.no_tab as isize)?,
            26 if w.c.a.cropped() => {
                w.c.safe()
                    .and_then(|_| w.c.full())
                    .inspect_err(|e| w.fault = Some(e.clone()))?;
            }
            26 if !w.c.a.whole => {
                drop(g);
                return select(f, v, p, i, false);
            }
            _ => return Ok(false),
        }
    } else if matches!(id, 15 | 28) {
        v.read(f)?;
        let row = v.rows.iter().find(|r| r.a.hwnd == h).ok_or("source_lost")?;
        let a = picker::begin(row, id == 15)?;
        g.add(a, row.title.clone(), v.rule.clone())?;
        if id == 28 {
            let i = g.index(h).ok_or("source_lost")?;
            drop(g);
            return select(f, v, p, i, true);
        }
    }
    v.list(f, &g);
    v.load(f, &g);
    Ok(false)
}
fn record(f: &Form, v: &mut View, input: Res<String>) {
    let result = input.and_then(|s| keys::parse(keys::HOLD, &s));
    match result {
        Ok(key) => {
            v.recording = false;
            v.rule.hold = keys::format(key);
            set(f.child(16), &v.rule.hold);
            set(f.child(76), "");
        }
        Err(e) => set(f.child(76), &error(&e)),
    }
}
fn pump(f: &Form, p: &Panel, v: &mut View) -> Res {
    let mut tutorial = None;
    let mut interval = 0;
    let mut next_preview = std::time::Instant::now();
    loop {
        let desired = p.group.borrow().interval();
        if interval != desired {
            // SAFETY: exactly one adaptive timer shared by all controllers.
            check(unsafe { SetTimer(f.h, 1, desired, None) } != 0, "timer")?;
            interval = desired;
        }
        let m = next()?;
        match learn::handle(&mut tutorial, f, &m, v.recording, &p.group.borrow().config) {
            Ok(true) => continue,
            Err(_) => {
                set(f.child(76), &t!("guide_error"));
                continue;
            }
            Ok(false) => (),
        }
        let mut id = (m.wParam & 65535) as i32;
        let mut dirty = false;
        let mut attached_selection = false;
        // SAFETY: dispatch and control queries are confined to the owner thread.
        unsafe {
            paint::hover(f.h, &m);
            if p.drag.get().is_some() && GetCapture() != f.child(25) {
                p.drag.set(None);
            }
            if m.hwnd == f.child(25) {
                let mut g = p.group.borrow_mut();
                if let Some(i) = g.index(v.selected) {
                    let c = &mut g.items[i].c;
                    if c.freeze.is_some() {
                        continue;
                    }
                    let r = (|| -> Res {
                        match m.message {
                            WM_LBUTTONDOWN => {
                                c.safe()?;
                                if c.a.hidden && !c.holding() {
                                    c.a.reveal()?;
                                }
                                p.drag.set(Some((v.selected, m.pt, c.a.screen_box()?)));
                            }
                            WM_MOUSEMOVE => {
                                if let Some((h, pt, r)) = p.drag.get()
                                    && h == v.selected
                                {
                                    c.safe()?;
                                    c.a.move_to(r.x + m.pt.x - pt.x, r.y + m.pt.y - pt.y)?;
                                }
                            }
                            WM_LBUTTONUP => {
                                p.drag.set(None);
                                c.grace(800);
                            }
                            _ => {}
                        }
                        Ok(())
                    })();
                    if let Err(e) = r {
                        p.drag.set(None);
                        set(f.child(76), &error(&e));
                    }
                }
            }
            let recording = v.recording;
            if recording && let Some(key) = options::mouse_key(&m) {
                record(f, v, Ok(key));
                continue;
            }
            if recording
                && matches!(
                    m.message,
                    WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP
                )
            {
                let vk = m.wParam;
                match (m.message, vk) {
                    (WM_KEYDOWN | WM_SYSKEYDOWN, 27) => {
                        v.recording = false;
                        set(f.child(16), &v.rule.hold);
                    }
                    (WM_KEYDOWN | WM_SYSKEYDOWN, 16..=18) => v.modifier |= 1 << vk,
                    (WM_KEYUP | WM_SYSKEYUP, 16..=18) if v.modifier == 1 << vk => {
                        record(f, v, Ok(keys::format(vk as i32)))
                    }
                    (WM_KEYDOWN | WM_SYSKEYDOWN, _) => record(f, v, Ok(editor::combo(vk as u32))),
                    _ => {}
                }
                continue;
            }
            match m.message {
                WM_KEYDOWN
                    if !recording
                        && m.wParam == b'F' as usize
                        && GetKeyState(VK_CONTROL as i32) < 0 =>
                {
                    SetFocus(f.child(9));
                    SendMessageW(
                        f.child(9),
                        windows_sys::Win32::UI::Controls::EM_SETSEL,
                        0,
                        -1,
                    );
                    continue;
                }
                WM_KEYDOWN if m.hwnd == f.child(9) && m.wParam == VK_ESCAPE as usize => {
                    set(f.child(9), "");
                    continue;
                }
                WM_TIMER if m.hwnd == f.h => {
                    let mut g = p.group.borrow_mut();
                    dirty = g.tick(
                        None,
                        if recording {
                            Some(0)
                        } else {
                            p.drag.get().map(|d| d.0)
                        },
                    );
                    let count = g.items.len();
                    if !recording && p.drag.get().is_none() && g.scan() {
                        attached_selection =
                            g.items.get(count).is_some_and(|w| w.c.a.hwnd == v.selected);
                        dirty = true;
                        set(
                            f.child(76),
                            &g.warning.as_deref().map(error).unwrap_or_default(),
                        );
                    }
                    if std::time::Instant::now() >= next_preview {
                        v.preview(f, &g);
                        next_preview =
                            std::time::Instant::now() + std::time::Duration::from_millis(500);
                    }
                    dirty |= g
                        .items
                        .iter()
                        .any(|w| w.fault.as_deref().is_some_and(|e| e != "restore_failed"));
                    if !dirty {
                        continue;
                    }
                }
                _ if m.hwnd.is_null() => {
                    dirty = p
                        .group
                        .borrow_mut()
                        .tick(Some(&m), p.drag.get().map(|d| d.0));
                    if !dirty {
                        continue;
                    }
                }
                CLOSE if m.hwnd == f.h => return Ok(()),
                RESCALED => {
                    SendMessageW(
                        f.child(11),
                        LB_SETITEMHEIGHT,
                        0,
                        scale(view::ROW_HEIGHT, GetDpiForWindow(f.h) as i32) as isize,
                    );
                    v.forget_preview();
                    dirty = true;
                }
                RELOAD => {
                    if p.group.borrow().items.is_empty() {
                        view::show(f.h, true);
                    }
                    v.reset(f, &p.group.borrow());
                    continue;
                }
                REPAINT => dirty = true,
                WM_RBUTTONUP if m.hwnd == f.child(16) => {
                    record(f, v, editor::paste(f.h, keys::HOLD));
                    continue;
                }
                tray::EVENT => {
                    let session = {
                        let g = p.group.borrow();
                        (!g.items.is_empty()).then(|| tray::Session {
                            can_fold: g.foldable(),
                            automatic: g.items.iter().any(|w| w.auto()),
                            hidden: g.items.iter().any(|w| w.c.a.hidden),
                        })
                    };
                    match tray::action(&m, session) {
                        Some(tray::Action::Open) => {
                            f.show();
                            dirty = true;
                        }
                        Some(tray::Action::Fold) => id = 17,
                        Some(tray::Action::Settings { hide }) => {
                            f.show();
                            id = if hide { editor::HIDE_TRAY } else { 10 };
                        }
                        Some(tray::Action::Exit) => return Ok(()),
                        Some(tray::Action::ShowSource) => {
                            for w in &mut p.group.borrow_mut().items {
                                if (w.auto() || w.c.a.hidden)
                                    && let Err(e) = w.drive(ipc::SHOW, 1)
                                {
                                    w.fault = Some(e);
                                }
                            }
                            dirty = true;
                        }
                        None => continue,
                    }
                }
                WM_HOTKEY => {
                    let mut g = p.group.borrow_mut();
                    if g.keys.lookup(m.wParam as i32) == Some("release") {
                        return Ok(());
                    }
                    if recording {
                        record(f, v, Ok(keys::format(m.wParam as i32)));
                        continue;
                    }
                    id = match g.keys.lookup(m.wParam as i32) {
                        Some("toolbar") => {
                            if IsWindowVisible(f.h) == 0 {
                                f.show();
                                v.preview(f, &g);
                                continue;
                            }
                            17
                        }
                        Some("pin") => 23,
                        Some("taskbar") => 24,
                        Some("show") => 22,
                        Some("hover") => 15,
                        Some(keys::HOLD) => {
                            for w in &mut g.items {
                                if w.c.keys.id(keys::HOLD) == m.wParam as i32
                                    && w.c.holding()
                                    && w.fault.is_none()
                                {
                                    w.press();
                                }
                            }
                            PostMessageW(f.h, REPAINT, 0, 0);
                            continue;
                        }
                        _ => continue,
                    };
                    if id != 17 && g.index(v.selected).is_none() {
                        continue;
                    }
                }
                ACT if m.hwnd == f.h => {
                    let code = m.wParam >> 16;
                    if matches!(id, 29 | 34) && code == 0 {
                        catalog::menu(f, id, v.order);
                        continue;
                    }
                    if matches!(id, 37 | 38) && code == 0 {
                        v.focus_crop(f, &p.group.borrow(), id == 38);
                        continue;
                    }
                    if id == 70 && code == 0 {
                        let g = p.group.borrow();
                        let target =
                            g.items
                                .iter()
                                .filter(|w| w.c.freeze.is_some())
                                .min_by_key(|w| {
                                    (
                                        w.freeze_state() != Some((true, false)),
                                        w.c.a.hwnd == v.selected,
                                    )
                                });
                        if let Some(w) = target {
                            set(f.child(9), "");
                            v.active_only = false;
                            if v.selected == w.c.a.hwnd {
                                v.refilter(f, &g)
                            } else {
                                v.selected = w.c.a.hwnd;
                                v.list(f, &g);
                                v.load(f, &g);
                            }
                        }
                        continue;
                    }
                    if id == 80 && code == 0 {
                        SetFocus(f.child(9));
                        continue;
                    }
                    if id == 36 && code == 0 {
                        let g = p.group.borrow();
                        if !caption(f.child(9)).is_empty() {
                            set(f.child(9), "");
                        } else if v.active_only {
                            v.active_only = false;
                            v.refilter(f, &g);
                        } else {
                            v.reset(f, &g);
                        }
                        SetFocus(f.child(9));
                        continue;
                    }
                    if id == 35 && code == 0 {
                        set(f.child(9), "");
                        SetFocus(f.child(9));
                        continue;
                    }
                    if matches!(id, 32 | 33) && code == 0 {
                        v.active_only = id == 33;
                        v.refilter(f, &p.group.borrow());
                        continue;
                    }
                    if (catalog::SORT..catalog::LANGUAGE).contains(&id) {
                        if let Some(order) = catalog::Order::ALL.get((id - catalog::SORT) as usize)
                        {
                            v.order = *order;
                            v.refilter(f, &p.group.borrow());
                        }
                        continue;
                    }
                    if id >= catalog::LANGUAGE {
                        let index = (id - catalog::LANGUAGE) as usize;
                        let Some(language) = crate::i18n::LANGUAGES.get(index) else {
                            continue;
                        };
                        if crate::i18n::set(&language.tag).is_err() {
                            set(f.child(76), &t!("language_error"));
                            continue;
                        }
                        let g = p.group.borrow();
                        set(
                            f.child(76),
                            &g.warning.as_deref().map(error).unwrap_or_default(),
                        );
                        v.relabel(f, &g);
                        if let Some(t) = tutorial.as_mut() {
                            t.relabel(&g.config);
                        }
                        continue;
                    }
                    if id == 9 && code == EN_CHANGE as usize {
                        let g = p.group.borrow();
                        v.refilter(f, &g);
                        continue;
                    }
                    if id == 11 {
                        let idx = SendMessageW(f.child(11), LB_GETCURSEL, 0, 0);
                        if idx < 0 {
                            continue;
                        }
                        v.selected = SendMessageW(f.child(11), LB_GETITEMDATA, idx as usize, 0);
                        v.load(f, &p.group.borrow());
                        if code != LBN_DBLCLK as usize
                            || p.group.borrow().index(v.selected).is_some()
                        {
                            continue;
                        }
                        id = 28;
                    } else if code != 0 || matches!(id, 9 | 52 | 53 | 25) {
                        continue;
                    }
                }
                _ => {
                    dispatch(f.h, &m);
                    continue;
                }
            }
            if dirty {
                let mut g = p.group.borrow_mut();
                let old = v.selected;
                let mut reload = false;
                for i in (0..g.items.len()).rev() {
                    if let Some(e) = g.items[i].fault.clone()
                        && e != "restore_failed"
                    {
                        if g.release(i).is_err() {
                            if let Some(w) = g.items.get_mut(i)
                                && w.fault.is_some()
                            {
                                w.fault = Some("restore_failed".into());
                            }
                        } else {
                            reload = true;
                        }
                        g.warning = Some(e);
                    }
                }
                if reload {
                    if g.items.is_empty() {
                        view::show(f.h, true);
                    }
                    v.rows = picker::rows();
                }
                v.list(f, &g);
                if old != v.selected || reload || attached_selection {
                    v.load(f, &g)
                } else {
                    v.display(f, &g);
                }
                continue;
            }
            set(f.child(76), "");
            match action(f, p, v, id) {
                Ok(true) => return Ok(()),
                Ok(false) => {
                    if matches!(id, 15 | 26) {
                        v.display(f, &p.group.borrow());
                    }
                }
                Err(e) => set(f.child(76), &error(&e)),
            }
        }
    }
}
