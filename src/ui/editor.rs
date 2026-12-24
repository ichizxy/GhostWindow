use super::*;
use keys::TrayMode;
use windows_sys::Win32::System::{DataExchange::*, Memory::*};

pub(super) fn paste(h: HWND, name: &str) -> Res<String> {
    // SAFETY: read at most 33 UTF-16 units within the locked allocation;
    // release the clipboard before parsing or showing any UI.
    unsafe {
        check(OpenClipboard(h) != 0, "clipboard")?;
        let block = GetClipboardData(13);
        let data = GlobalLock(block) as *const u16;
        let text = if !data.is_null() {
            let len = (GlobalSize(block) / 2).min(33);
            let slice = std::slice::from_raw_parts(data, len);
            let s = String::from_utf16_lossy(
                &slice[..slice.iter().position(|v| *v == 0).unwrap_or(len)],
            );
            GlobalUnlock(block);
            Some(s)
        } else {
            None
        };
        CloseClipboard();
        keys::paste(name, &text.ok_or("clipboard")?)
    }
}
pub(super) fn combo(v: u32) -> String {
    // SAFETY: queries this thread's keyboard state for the dequeued key event.
    let down = |vk| unsafe { GetKeyState(vk) < 0 };
    let mut s = String::new();
    if down(91) || down(92) {
        s.push_str("Win+")
    }
    for (key, name) in [(17, "Ctrl+"), (18, "Alt+"), (16, "Shift+")] {
        if down(key) {
            s.push_str(name)
        }
    }
    match v {
        32 => s.push_str("Space"),
        48..=57 | 65..=90 => s.push(v as u8 as char),
        112..=123 => s.push_str(&format!("F{}", v - 111)),
        9 => s.push_str("Tab"),
        46 => s.push_str("Delete"),
        _ => s.push('?'),
    }
    s
}
pub(super) const ALLOW_FREEZE: i32 = 101;
pub(super) const HIDE_TRAY: i32 = 205;
pub(super) enum Scope {
    Standalone,
    Group { freezing: bool },
}
struct Editor {
    form: Form,
    tray_was_hidden: bool,
    freeze_locked: bool,
    draft: keys::Config,
    record: Option<usize>,
    modifier_mask: u32,
}
fn action(i: usize) -> &'static str {
    NAMES.get(i).copied().unwrap_or(keys::HOLD)
}
pub(super) fn read_ms(input: HWND) -> Res<u32> {
    let mut buf = [0; 16];
    // SAFETY: the form owns the numeric edit, buffer size includes terminator.
    let n = unsafe { GetWindowTextW(input, buf.as_mut_ptr(), buf.len() as i32) };
    keys::delay(&String::from_utf16_lossy(&buf[..n as usize]))
}
impl Editor {
    fn show_restart_option(&self) {
        // SAFETY: only toggle the child of this settings dialog.
        unsafe {
            ShowWindow(
                self.form.child(100),
                if options::checked(&self.form, ALLOW_FREEZE) {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
    }
    fn reset_delays(&self) {
        set(
            self.form.child(58),
            &self.draft.settings.reveal_ms.to_string(),
        );
        options::load(&self.form, &self.draft.settings);
        // SAFETY: indices correspond to the three tray choices below.
        unsafe {
            SendMessageW(
                self.form.child(98),
                CB_SETCURSEL,
                self.draft.tray() as usize,
                0,
            );
        }
        options::mark(
            &self.form,
            ALLOW_FREEZE,
            self.freeze_locked || self.draft.freeze_enabled,
        );
        options::mark(&self.form, 100, self.draft.confirm_restart);
        self.show_restart_option();
        set(
            self.form.child(52),
            &self.draft.settings.hover_ms.to_string(),
        );
        set(
            self.form.child(53),
            &self.draft.settings.hold_ms.to_string(),
        );
    }
    fn render(&mut self, error: Option<&str>) {
        let issue = error
            .filter(|e| *e != "clipboard")
            .map(keys::issue)
            .unwrap_or_default();
        let save = self.record.is_none()
            && (error.is_none()
                || issue["error"] == "hotkey_unavailable"
                || issue["error"] == "invalid_delay"
                || issue["error"] == "invalid_margin"
                || issue["error"] == "invalid_opacity"
                || issue["error"] == "hotkey_save");
        for i in 0..=NAMES.len() {
            let name = action(i);
            let s = if name == keys::HOLD {
                &self.draft.settings.hold
            } else {
                &self.draft.bindings[name]
            };
            let text = if self.record == Some(i) {
                if name == keys::HOLD {
                    t!("press_hold")
                } else {
                    t!("press_combo")
                }
            } else if s.is_empty() {
                t!("unset")
            } else {
                s.as_str().into()
            };
            let button = self.form.child(10 + i as i32);
            if issue["action"] == name || issue["other"] == name {
                set(button, &format!("!  {text}"));
            } else {
                set(button, &text);
            }
        }
        let notice = match error {
            Some("clipboard") => t!("clipboard_error").into_owned(),
            Some(e) => keys::detail(e),
            None if self.record.is_some_and(|i| action(i) == keys::HOLD) => {
                t!("record_hold").into_owned()
            }
            None if self.record.is_some() => t!("record_combo").into_owned(),
            None => String::new(),
        };
        let label = self.form.child(30);
        // SAFETY: the property is only a color flag on our static control.
        unsafe {
            if error.is_some() {
                SetPropW(label, windows_sys::w!("KeyError"), 1 as HANDLE);
            } else {
                RemovePropW(label, windows_sys::w!("KeyError"));
            }
        }
        set(label, &notice);
        // SAFETY: owned live child.
        unsafe {
            let hidden = self.draft.tray() == TrayMode::Hidden;
            let hint = self.form.child(204);
            let explain = hidden && notice.is_empty();
            if explain {
                set(
                    hint,
                    &t!("tray_recover", key = &self.draft.bindings["toolbar"]),
                );
            }
            ShowWindow(label, if explain { SW_HIDE } else { SW_SHOWNA });
            ShowWindow(hint, if explain { SW_SHOWNA } else { SW_HIDE });
            set(
                self.form.child(31),
                &if hidden && !self.tray_was_hidden {
                    t!("save_hide_tray")
                } else {
                    t!("save")
                },
            );
            let hold = self.draft.settings.mode == Mode::Hold;
            for (id, checked) in [(50, !hold), (51, hold)] {
                SendMessageW(self.form.child(id), BM_SETCHECK, checked as usize, 0);
            }
            options::hover_fields(&self.form, !hold);
            EnableWindow(self.form.child(16), hold as i32);
            EnableWindow(self.form.child(31), save as i32);
        }
    }
    fn check(&mut self, keys: &mut Keys, live: bool, commit: bool) -> bool {
        self.record = None;
        self.modifier_mask = 0;
        let result = (|| {
            if commit {
                self.draft.freeze_enabled =
                    self.freeze_locked || options::checked(&self.form, ALLOW_FREEZE);
                self.draft.confirm_restart = options::checked(&self.form, 100);
                self.draft.settings.reveal_ms = read_ms(self.form.child(58))?;
                options::read(&self.form, &mut self.draft.settings)?;
                self.draft.settings.hover_ms = read_ms(self.form.child(52))?;
                self.draft.settings.hold_ms = read_ms(self.form.child(53))?;
            }
            keys.apply(&self.draft, false, live && commit, commit)
        })();
        self.render(result.as_ref().err().map(String::as_str));
        result.is_ok() && commit
    }
    fn assign(&mut self, i: usize, input: Res<String>, keys: &mut Keys) {
        self.modifier_mask = 0;
        let name = action(i);
        match input.and_then(|s| keys::parse(name, &s)) {
            Ok(id) => {
                if name == keys::HOLD {
                    self.draft.settings.hold = keys::format(id);
                } else {
                    self.draft.bindings.insert(name.into(), keys::format(id));
                }
                self.check(keys, false, false);
            }
            Err(e) => {
                self.record = Some(i);
                self.render(Some(&e));
            }
        }
    }
}

pub(super) fn open(
    owner: &Form,
    controller: Option<&mut Controller>,
    hide_tray: bool,
) -> Res<bool> {
    let mut probe = Keys::new(owner.h);
    dialog(
        owner,
        controller,
        &mut probe,
        Scope::Standalone,
        hide_tray,
        || {},
    )
}
pub(super) fn dialog(
    owner: &Form,
    mut controller: Option<&mut Controller>,
    probe: &mut Keys,
    scope: Scope,
    hide_tray: bool,
    mut peers: impl FnMut(),
) -> Res<bool> {
    let group = matches!(scope, Scope::Group { .. });
    let live = controller.is_some() || group;
    // Keep recovery and the saved switch consistent until all freeze leases end.
    let freeze_locked = matches!(scope, Scope::Group { freezing: true });
    let f = Form::new(&t!("settings_title"), owner.h, 810, 578, None)?;
    options::surface(&f)?;
    options::section(&f, 200, &t!("display_rule"), [22, 12, 442, 32])?;
    options::section(&f, 201, &t!("shortcuts_heading"), [22, 216, 442, 30])?;
    options::section(&f, 202, &t!("advanced"), [515, 12, 270, 32])?;
    options::section(&f, 203, &t!("global_heading"), [515, 342, 270, 30])?;
    options::section(&f, 210, "", [492, 20, 1, 448])?;
    options::section(&f, 211, "", [22, 516, 765, 1])?;
    options::fields(&f, 515, 53)?;
    f.label(102, &t!("tray_label"), [515, 379, 87, 28])?;
    let tray_choice = f.add(
        98,
        "",
        [603, 372, 182, 158],
        "COMBOBOX",
        WS_TABSTOP | CBS_DROPDOWNLIST as u32,
    )?;
    for text in [t!("tray_normal"), t!("tray_transparent"), t!("tray_hidden")] {
        // SAFETY: CBS_HASSTRINGS copies each localized label.
        check(
            unsafe { SendMessageW(tray_choice, CB_ADDSTRING, 0, wide(&text).as_ptr() as isize) }
                >= 0,
            "control",
        )?;
    }
    let title = if freeze_locked {
        t!("freeze_locked")
    } else {
        t!("allow_freeze")
    };
    options::check_box(&f, ALLOW_FREEZE, &title, [515, 409, 270, 32])?;
    // SAFETY: this control belongs to the current editor.
    unsafe {
        EnableWindow(f.child(ALLOW_FREEZE), (!freeze_locked) as i32);
    }
    options::check_box(&f, 100, &t!("confirm_restart"), [543, 443, 244, 32])?;
    f.label(59, &t!("enter_delay"), [190, 56, 96, 26])?;
    options::number(&f, 58, 292, 52, 100)?;
    f.label(60, &t!("ms"), [404, 56, 64, 26])?;
    for (i, trigger, delay) in [
        (0, t!("hover"), t!("leave_delay")),
        (1, t!("hold"), t!("release_delay")),
    ] {
        let y = 90 + i * 42;
        let group = if i == 0 { WS_GROUP } else { 0 };
        f.add(
            50 + i,
            &trigger,
            [22, if i == 0 { 50 } else { y }, 158, 34],
            "BUTTON",
            WS_TABSTOP | group | BS_AUTORADIOBUTTON as u32,
        )?;
        f.label(54 + i, &delay, [190, y + 6, 96, 26])?;
        let edit = options::number(&f, 52 + i, 292, y + 2, 100)?;
        // SAFETY: new numeric edit, scalar length limit.
        unsafe {
            SendMessageW(
                edit,
                windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
                6,
                0,
            );
        }
        f.label(56 + i, &t!("ms"), [404, y + 6, 64, 26])?;
    }
    f.label(46, &keys::label(keys::HOLD), [22, 182, 102, 32])?;
    f.button(16, "", [128, 174, 250, 36])?;
    for (i, name) in NAMES.into_iter().enumerate() {
        let label = keys::label(name);
        let y = 257 + 37 * i as i32;
        f.label(40 + i as i32, &label, [22, y, 102, 32])?;
        f.button(10 + i as i32, "", [128, y - 6, 250, 32])?;
        if i < 4 {
            f.button(20 + i as i32, &t!("clear"), [390, y - 6, 88, 32])?;
        }
    }
    f.label(30, "", [22, 477, 765, 38])?;
    options::section(&f, 204, "", [22, 477, 765, 35])?;
    f.button(32, &t!("reset"), [22, 527, 120, 40])?;
    f.button(2, &t!("cancel"), [534, 527, 102, 40])?;
    f.accent(31, &t!("save"), [648, 527, 138, 40])?;
    let loaded = keys::load();
    let mut e = Editor {
        form: f,
        tray_was_hidden: tray::mode(owner.h) == TrayMode::Hidden,
        freeze_locked,
        draft: loaded.clone().unwrap_or_default(),
        record: None,
        modifier_mask: 0,
    };
    if hide_tray {
        e.draft.set_tray(TrayMode::Hidden);
    }
    e.reset_delays();
    if let Err(err) = loaded {
        e.render(Some(&err));
    } else {
        e.check(
            controller.as_mut().map_or(&mut *probe, |c| &mut c.keys),
            live,
            false,
        );
    }
    let h = e.form.h;
    // SAFETY: modal ownership on the UI thread. Owner stays alive through
    // unwinding, and its timer continues to check guard and source identity.
    unsafe {
        EnableWindow(owner.h, 0);
        e.form.show();
        SetFocus(e.form.child(if hide_tray {
            98
        } else if e.draft.settings.mode == Mode::Hold {
            51
        } else {
            50
        }));
        let result = (|| -> Res<bool> {
            loop {
                let m = next()?;
                if m.hwnd == owner.h {
                    if group && m.message == WM_TIMER {
                        peers();
                    }
                    if group && m.message == WM_HOTKEY {
                        if let Some(i) = e.record {
                            e.assign(i, Ok(keys::format(m.wParam as i32)), probe);
                        } else if probe.lookup(m.wParam as i32) == Some("release") {
                            return Ok(true);
                        }
                    }
                    if m.message == CLOSE {
                        return Ok(true);
                    }
                    if let Some(c) = controller.as_mut() {
                        if m.message == WM_TIMER {
                            c.tick(true, false)?;
                        }
                        if m.message == WM_HOTKEY {
                            let id = m.wParam as i32;
                            if let Some(action) = c.keys.lookup(id) {
                                if let Some(i) = e.record.filter(|_| GetForegroundWindow() == h) {
                                    e.assign(i, Ok(keys::format(id)), &mut c.keys);
                                } else if action == "release" {
                                    return Ok(true);
                                }
                            }
                        }
                    }
                    if matches!(m.message, ACT | WM_TIMER | WM_HOTKEY) {
                        continue;
                    }
                }
                let keys = controller.as_mut().map_or(&mut *probe, |c| &mut c.keys);
                if let Some(i) = e.record
                    && action(i) == keys::HOLD
                    && let Some(key) = options::mouse_key(&m)
                {
                    e.assign(i, Ok(key), keys);
                    continue;
                }
                match m.message {
                    CLOSE => return Ok(false),
                    WM_KEYDOWN | WM_SYSKEYDOWN => {
                        if let Some(i) = e.record {
                            match m.wParam {
                                27 => {
                                    e.check(keys, live, false);
                                }
                                // Defer a lone modifier until key-up, so Alt+F9
                                // is not captured as Alt on its first key-down.
                                16..=18 if action(i) == keys::HOLD => {
                                    e.modifier_mask |= 1 << m.wParam;
                                }
                                16..=18 => {}
                                v => e.assign(i, Ok(combo(v as u32)), keys),
                            }
                        } else if m.wParam == 27 {
                            return Ok(false);
                        } else {
                            dispatch(h, &m)
                        }
                    }
                    WM_KEYUP | WM_SYSKEYUP if matches!(m.wParam, 16..=18) && e.record.is_some() => {
                        if let Some(i) = e.record
                            && std::mem::take(&mut e.modifier_mask) == 1 << m.wParam
                        {
                            e.assign(i, Ok(keys::format(m.wParam as i32)), keys);
                        }
                    }
                    WM_RBUTTONUP if GetParent(m.hwnd) == h => {
                        let id = GetDlgCtrlID(m.hwnd);
                        if (10..=16).contains(&id) && IsWindowEnabled(m.hwnd) != 0 {
                            let i = (id - 10) as usize;
                            e.assign(i, paste(h, action(i)), keys);
                        }
                    }
                    ACT if m.hwnd == h => match m.wParam & 65535 {
                        98 if m.wParam >> 16 == CBN_SELCHANGE as usize => {
                            let mode = match SendMessageW(tray_choice, CB_GETCURSEL, 0, 0) {
                                0 => TrayMode::Normal,
                                1 => TrayMode::Transparent,
                                2 => TrayMode::Hidden,
                                _ => continue,
                            };
                            e.draft.set_tray(mode);
                            e.check(keys, live, false);
                        }
                        id if id == ALLOW_FREEZE as usize => e.show_restart_option(),
                        50 | 51 => {
                            e.draft.settings.mode = if m.wParam & 65535 == 51 {
                                Mode::Hold
                            } else {
                                Mode::Hover
                            };
                            e.check(keys, false, false);
                        }
                        10..=16 => {
                            e.modifier_mask = 0;
                            e.record = Some((m.wParam & 65535) - 10);
                            e.render(None);
                        }
                        20..=23 => e.assign((m.wParam & 65535) - 20, Ok(String::new()), keys),
                        32 => {
                            e.draft = keys::Config::default();
                            e.reset_delays();
                            e.check(keys, live, false);
                        }
                        2 => return Ok(false),
                        31 if IsWindowEnabled(e.form.child(31)) != 0
                            && e.check(keys, live, true) =>
                        {
                            tray::apply_icon(owner.h, e.draft.tray());
                            if let Some(c) = controller.as_mut() {
                                c.update_settings(e.draft.settings.clone())?;
                                c.warning = None;
                                c.can_fold = true;
                            }
                            return Ok(false);
                        }
                        _ => {}
                    },
                    _ => dispatch(h, &m),
                }
            }
        })();
        EnableWindow(owner.h, 1);
        result
    }
}
