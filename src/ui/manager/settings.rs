use super::*;
use crate::profiles::{self, Profile};

// Hold the same group borrow as the defaults editor. Timers service leases,
// and the emergency shortcut remains available even with a child dialog open.
pub(super) fn modal(
    owner: &Form,
    f: &Form,
    g: &mut Group,
    mut action: impl FnMut(&mut Group, i32, usize) -> Res<bool>,
) -> Res<bool> {
    // SAFETY: the owner and child both live throughout the nested UI pump.
    unsafe {
        EnableWindow(owner.h, 0);
        f.show();
        // A nested restart prompt defaults to Cancel. The manager still
        // owns the live leases, timer and emergency release shortcut.
        if owner.h != g.h {
            SetFocus(f.child(2));
        }
        let result = (|| loop {
            let m = next()?;
            if m.hwnd == g.h || m.hwnd == owner.h {
                match m.message {
                    WM_TIMER => {
                        g.tick(None, Some(0));
                        continue;
                    }
                    WM_HOTKEY if g.keys.lookup(m.wParam as i32) == Some("release") => {
                        return Ok(true);
                    }
                    CLOSE => return Ok(m.hwnd == g.h),
                    ACT | WM_HOTKEY => continue,
                    _ => {}
                }
            }
            if m.message == WM_TIMER && m.hwnd == f.h {
                if let Err(e) = action(g, -1, 0) {
                    set(f.child(70), &error(&e));
                }
                continue;
            }
            if m.message == CLOSE && m.hwnd == f.h || m.message == WM_KEYDOWN && m.wParam == 27 {
                return Ok(false);
            }
            if m.message == ACT && m.hwnd == f.h {
                let id = (m.wParam & 65535) as i32;
                if matches!(id, 92 | 93) && m.wParam >> 16 == EN_CHANGE as usize {
                    set(f.child(70), "");
                }
                if id == 2 {
                    return Ok(false);
                }
                match action(g, id, m.wParam >> 16) {
                    Ok(true) => return Ok(false),
                    Ok(false) => {}
                    Err(e) => set(f.child(70), &error(&e)),
                }
            } else {
                dispatch(f.h, &m)
            }
        })();
        EnableWindow(owner.h, 1);
        result
    }
}

pub(super) fn advanced(owner: &Form, g: &mut Group, p: &mut Preferences) -> Res<bool> {
    let f = Form::new(&t!("advanced_title"), owner.h, 328, 408, None)?;
    options::surface(&f)?;
    options::fields(&f, 28, 20)?;
    options::load(&f, p);
    f.label(70, "", [22, 310, 286, 40])?;
    f.button(2, &t!("cancel"), [74, 352, 108, 38])?;
    f.accent(1, &t!("apply"), [194, 352, 112, 38])?;
    modal(owner, &f, g, |_, id, _| {
        if id != 1 {
            return Ok(false);
        }
        options::read(&f, p)?;
        Ok(true)
    })
}

pub(super) fn profiles_dialog(
    owner: &Form,
    g: &mut Group,
    selected: Option<String>,
    rule: &Preferences,
) -> Res<bool> {
    check(!g.profile_error, "profile_config")?;
    let mut entries = g.profiles.clone();
    if let Some(path) = selected {
        let auto = profiles::find(&entries, &path).is_some_and(|p| p.auto);
        entries.retain(|p| !p.path.eq_ignore_ascii_case(&path));
        entries.insert(
            0,
            Profile {
                path,
                auto,
                rule: rule.clone(),
            },
        );
    }
    if entries.is_empty() {
        return Ok(false);
    }
    let f = Form::new(&t!("profiles"), owner.h, 570, 338, None)?;
    options::surface(&f)?;
    options::section(&f, 210, "", [22, 89, 526, 1])?;
    let list = f.add(
        10,
        "",
        [22, 20, 526, 230],
        "COMBOBOX",
        WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
    )?;
    for p in &entries {
        let name = std::path::Path::new(&p.path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        // SAFETY: CBS_DROPDOWNLIST copies strings; the combo is unsorted.
        check(
            unsafe { SendMessageW(list, CB_ADDSTRING, 0, wide(&name).as_ptr() as isize) } >= 0,
            "control",
        )?;
    }
    f.add(
        11,
        "",
        [22, 62, 526, 24],
        "EDIT",
        ES_READONLY as u32 | ES_AUTOHSCROLL as u32 | WS_TABSTOP,
    )?;
    f.label(12, "", [22, 101, 526, 82])?;
    options::check_box(&f, 13, &t!("auto_attach"), [22, 187, 526, 34])?;
    f.label(70, "", [22, 230, 526, 40])?;
    f.button(3, &t!("forget"), [22, 276, 150, 40])?;
    f.button(2, &t!("cancel"), [306, 276, 106, 40])?;
    f.accent(1, &t!("save_profile"), [424, 276, 124, 40])?;
    // SAFETY: at least one entry was inserted.
    unsafe {
        SendMessageW(list, CB_SETCURSEL, 0, 0);
    }
    let refresh = |g: &Group, p: &Profile| {
        let r = &p.rule;
        let trigger = if r.mode == Mode::Hold {
            t!("profile_hold", key = &r.hold, ms = r.hold_ms)
        } else {
            t!("profile_hover", enter = r.reveal_ms, leave = r.hover_ms)
        };
        let method = match r.strategy {
            keys::Strategy::Native => t!("native_hide"),
            keys::Strategy::Alpha => t!("alpha_hide"),
        };
        let method = if r.latch && r.mode == Mode::Hover {
            t!("profile_locked", method = method)
        } else {
            method
        };
        let method = if r.hide_switcher {
            t!("profile_switcher", method = method)
        } else {
            method
        };
        set(f.child(11), &p.path);
        set(
            f.child(12),
            &t!(
                "profile_summary",
                trigger = trigger,
                method = method,
                opacity = r.opacity,
                margin = r.margin_px
            ),
        );
        set(f.child(70), "");
        options::mark(&f, 13, p.auto);
        view::enable(f.child(3), profiles::find(&g.profiles, &p.path).is_some());
    };
    refresh(g, &entries[0]);
    modal(owner, &f, g, |g, id, code| {
        // SAFETY: read a scalar index and bounds-check it against the entries.
        let i = unsafe { SendMessageW(list, CB_GETCURSEL, 0, 0) } as usize;
        let p = entries.get(i).ok_or("profile_missing")?;
        if id == 10 && code == CBN_SELCHANGE as usize {
            refresh(g, p);
        }
        if !matches!(id, 1 | 3) {
            return Ok(false);
        }
        let mut next = g.profiles.clone();
        next.retain(|item| !item.path.eq_ignore_ascii_case(&p.path));
        if id == 1 {
            next.push(Profile {
                auto: options::checked(&f, 13),
                ..p.clone()
            });
        }
        g.save_profiles(next)?;
        Ok(true)
    })
}
