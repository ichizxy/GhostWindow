//! Shared fields for the default rule and a single window's advanced options.
use super::*;
use keys::{Preferences, Strategy};

pub(super) fn surface(f: &Form) -> Res {
    // SAFETY: a boolean drawing flag on the dialog's own window.
    check(
        unsafe { SetPropW(f.h, windows_sys::w!("SettingsSurface"), 1 as HANDLE) } != 0,
        "control",
    )
}

pub(super) fn section(f: &Form, id: i32, title: &str, b: [i32; 4]) -> Res {
    f.add(id, title, b, "STATIC", 0x0d)?;
    Ok(())
}

pub(super) fn check_box(f: &Form, id: i32, title: &str, b: [i32; 4]) -> Res {
    f.add(id, title, b, "BUTTON", WS_TABSTOP | BS_AUTOCHECKBOX as u32)?;
    Ok(())
}
pub(super) fn checked(f: &Form, id: i32) -> bool {
    // SAFETY: scalar query of an owned checkbox.
    unsafe { SendMessageW(f.child(id), BM_GETCHECK, 0, 0) == 1 }
}
pub(super) fn mark(f: &Form, id: i32, on: bool) {
    // SAFETY: scalar value, no retained pointers.
    unsafe {
        SendMessageW(f.child(id), BM_SETCHECK, on as usize, 0);
    }
}
// The native edit retains the caret, selection, IME and numeric input.
// Its companion static paints just the rounded frame and padding.
pub(super) const INPUT_FRAME: i32 = 300;
pub(super) fn number(f: &Form, id: i32, x: i32, y: i32, width: i32) -> Res<HWND> {
    let input = f.add(
        id,
        "",
        [x + 5, y + 5, width - 10, 23],
        "EDIT",
        WS_TABSTOP | ES_CENTER as u32 | ES_NUMBER as u32,
    )?;
    section(f, INPUT_FRAME + id, "", [x, y, width, 32])?;
    Ok(input)
}

pub(super) fn fields(f: &Form, x: i32, y: i32) -> Res {
    for (i, title) in [(0, t!("margin")), (1, t!("opacity"))] {
        let top = y + i * 48;
        f.label(90 + i, &title, [x, top + 4, 190, 29])?;
        number(f, 92 + i, x + 195, top, 70)?;
    }
    f.label(94, &t!("hide_method"), [x, y + 104, 265, 28])?;
    let choice = f.add(
        95,
        "",
        [x, y + 135, 265, 150],
        "COMBOBOX",
        WS_TABSTOP | CBS_DROPDOWNLIST as u32,
    )?;
    for label in [t!("native_hide"), t!("alpha_hide")] {
        // SAFETY: the unsorted combo copies the string on insertion.
        check(
            unsafe { SendMessageW(choice, CB_ADDSTRING, 0, wide(&label).as_ptr() as isize) } >= 0,
            "control",
        )?;
    }
    check_box(f, 96, &t!("latch"), [x, y + 187, 270, 32])?;
    check_box(f, 97, &t!("hide_switcher"), [x, y + 227, 270, 32])?;
    section(f, 99, &t!("switcher_note"), [x + 28, y + 257, 246, 26])?;
    Ok(())
}
pub(super) fn hover_fields(f: &Form, hover: bool) {
    // SAFETY: all controls belong to this form. Preserve values while disabled.
    unsafe {
        for id in [90, 92, 96] {
            EnableWindow(f.child(id), hover as i32);
        }
    }
}
pub(super) fn load(f: &Form, p: &Preferences) {
    hover_fields(f, p.mode == keys::Mode::Hover);
    set(f.child(92), &p.margin_px.to_string());
    set(f.child(93), &p.opacity.to_string());
    mark(f, 96, p.latch);
    mark(f, 97, p.hide_switcher);
    // SAFETY: both choices were added during form construction.
    unsafe {
        SendMessageW(
            f.child(95),
            CB_SETCURSEL,
            (p.strategy == Strategy::Alpha) as usize,
            0,
        );
    }
}
pub(super) fn read(f: &Form, p: &mut Preferences) -> Res {
    let mut next = p.clone();
    next.margin_px = manager::caption(f.child(92))
        .parse()
        .map_err(|_| "invalid_margin")?;
    next.opacity = manager::caption(f.child(93))
        .parse()
        .map_err(|_| "invalid_opacity")?;
    next.latch = checked(f, 96);
    next.hide_switcher = checked(f, 97);
    // SAFETY: read the current index from the owned combo.
    next.strategy = match unsafe { SendMessageW(f.child(95), CB_GETCURSEL, 0, 0) } {
        0 => Strategy::Native,
        1 => Strategy::Alpha,
        _ => return Err("invalid_strategy".into()),
    };
    next.validate()?;
    *p = next;
    Ok(())
}
pub(super) fn mouse_key(m: &MSG) -> Option<String> {
    match m.message {
        WM_MBUTTONDOWN => Some("MButton".into()),
        WM_XBUTTONDOWN => Some(
            if m.wParam >> 16 == 1 {
                "XButton1"
            } else {
                "XButton2"
            }
            .into(),
        ),
        _ => None,
    }
}
