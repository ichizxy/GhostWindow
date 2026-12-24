//! Keep Windows in charge of keyboard navigation, popup lists, check state
//! and accessibility. The subclass replaces only the control surface.
use super::*;
use windows_sys::Win32::UI::{
    Controls::{ODS_COMBOBOXEDIT, WM_MOUSELEAVE},
    Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
};

pub(in crate::ui) fn install(h: HWND, combo: bool) -> Res {
    // SAFETY: local child, no borrowed data; removed on WM_NCDESTROY.
    check(
        unsafe { SetWindowSubclass(h, Some(proc), 1, combo as usize) } != 0,
        "control",
    )
}

unsafe extern "system" fn proc(
    h: HWND,
    m: u32,
    w: usize,
    l: isize,
    id: usize,
    data: usize,
) -> isize {
    let combo = data != 0;
    // SAFETY: the subclass lives on the form thread. Paint DCs are valid
    // only during this call; default processing owns all input and state.
    unsafe {
        match m {
            WM_NCDESTROY => {
                RemoveWindowSubclass(h, Some(proc), id);
                return DefSubclassProc(h, m, w, l);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                surface(h, dc, combo);
                EndPaint(h, &ps);
                return 0;
            }
            WM_PRINTCLIENT | WM_PRINT if w != 0 => {
                surface(h, w as HDC, combo);
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_MOUSEMOVE | WM_MOUSELEAVE => track(h, m == WM_MOUSEMOVE),
            _ => {}
        }
        let result = DefSubclassProc(h, m, w, l);
        if combo && m == WM_SETFONT {
            let dpi = GetDpiForWindow(h) as i32;
            SendMessageW(h, CB_SETITEMHEIGHT, 0, scale(36, dpi) as isize);
            SendMessageW(h, CB_SETITEMHEIGHT, usize::MAX, scale(30, dpi) as isize);
        }
        if matches!(
            m,
            WM_SETFONT
                | WM_ENABLE
                | WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_KEYUP
                | WM_LBUTTONUP
                | BM_SETCHECK
                | BM_SETSTATE
                | CB_SETCURSEL
                | CB_SHOWDROPDOWN
                | WM_CAPTURECHANGED
                | WM_CANCELMODE
        ) {
            InvalidateRect(h, null(), 0);
        }
        result
    }
}

pub(super) fn track(h: HWND, inside: bool) {
    let key = windows_sys::w!("Hot");
    // SAFETY: one leave notification per entry on a local control.
    unsafe {
        if inside {
            if !GetPropW(h, key).is_null() {
                return;
            }
            let mut event = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            if TrackMouseEvent(&mut event) == 0 {
                return;
            }
            SetPropW(h, key, 1 as HANDLE);
        } else {
            RemovePropW(h, key);
        }
        InvalidateRect(h, null(), 0);
    }
}

fn surface(h: HWND, dc: HDC, combo: bool) {
    // SAFETY: only synchronous state queries of our control; restore the
    // borrowed DC before returning it to the paint or print caller.
    unsafe {
        let saved = SaveDC(dc);
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        let px = |x| scale(x, GetDpiForWindow(h) as i32);
        let enabled = IsWindowEnabled(h) != 0;
        let focus = GetFocus() == h;
        let hot = enabled && !GetPropW(h, windows_sys::w!("Hot")).is_null();
        let warning = GetDlgCtrlID(h) == editor::ALLOW_FREEZE;
        let (ink, accent) = if !enabled {
            (0xafa89e, 0xbeb4aa)
        } else if warning {
            (BLOOD, BLOOD)
        } else {
            (INK, TEAL)
        };
        if combo {
            let open = SendMessageW(h, CB_GETDROPPEDSTATE, 0, 0) != 0;
            round(
                dc,
                r,
                px(14),
                if open || focus || hot {
                    accent
                } else {
                    0xe2dad1
                },
            );
            let pad = if open || focus { px(2) } else { 1 };
            InflateRect(&mut r, -pad, -pad);
            round(dc, r, px(12), if open || hot { MINT } else { SOFT });
            text(
                dc,
                rect(r.right - px(32), 0, px(24), r.bottom),
                if open { "\u{e70e}" } else { "\u{e70d}" },
                px(12),
                false,
                accent,
                true,
            );
            r.left += px(11);
            r.right -= px(36);
            text(dc, r, &caption(h), px(15), false, ink, false);
        } else {
            let radio = GetWindowLongW(h, GWL_STYLE) & 15 == BS_AUTORADIOBUTTON;
            let on = SendMessageW(h, BM_GETCHECK, 0, 0) == 1;
            let side = px(18);
            let mut mark = rect(px(2), (r.bottom - side) / 2, side, side);
            if focus || hot {
                round(
                    dc,
                    r,
                    px(12),
                    if warning {
                        BLUSH
                    } else if focus {
                        MINT
                    } else {
                        SOFT
                    },
                );
            }
            let radius = if radio { side } else { px(8) };
            round(
                dc,
                mark,
                radius,
                if on || hot || focus {
                    accent
                } else if enabled {
                    0xb4a493
                } else {
                    LINE
                },
            );
            if !on || radio {
                let pad = if on { px(5) } else { px(2) };
                InflateRect(&mut mark, -pad, -pad);
                round(dc, mark, radius, WHITE);
            } else {
                text(dc, mark, "\u{e73e}", px(13), true, WHITE, true);
            }
            r.left += px(28);
            text(
                dc,
                r,
                &caption(h),
                px(15),
                warning || (radio && on),
                if radio && on { accent } else { ink },
                false,
            );
        }
        RestoreDC(dc, saved);
    }
}

pub(in crate::ui) fn item(d: &DRAWITEMSTRUCT) {
    if d.itemState & ODS_COMBOBOXEDIT != 0 {
        // Windows can request a partial redraw on a keyboard selection.
        // Repaint the entire closed surface including the arrow instead.
        // SAFETY: this control belongs to the current dialog.
        unsafe {
            InvalidateRect(d.hwndItem, null(), 0);
        }
        return;
    }
    if d.itemID == u32::MAX {
        return;
    }
    // SAFETY: CBS_HASSTRINGS on an unsorted list. No intervening mutation
    // between the length and UTF-16 copy on this UI thread.
    unsafe {
        let h = d.hwndItem;
        let idx = d.itemID as usize;
        let n = SendMessageW(h, CB_GETLBTEXTLEN, idx, 0);
        if !(0..=32768).contains(&n) {
            return;
        }
        let mut buf = vec![0u16; n as usize + 1];
        SendMessageW(h, CB_GETLBTEXT, idx, buf.as_mut_ptr() as isize);
        let label = String::from_utf16_lossy(&buf[..n as usize]);
        let dc = d.hDC;
        let saved = SaveDC(dc);
        let mut r = d.rcItem;
        let px = |x| scale(x, GetDpiForWindow(h) as i32);
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        InflateRect(&mut r, -px(3), -px(2));
        let on = d.itemState & ODS_SELECTED != 0;
        if on {
            round(dc, r, px(10), MINT);
            text(
                dc,
                rect(r.right - px(28), r.top, px(20), r.bottom - r.top),
                "\u{e73e}",
                px(13),
                true,
                TEAL,
                true,
            );
        }
        r.left += px(10);
        r.right -= px(32);
        text(
            dc,
            r,
            &label,
            px(15),
            on,
            if on { TEAL } else { INK },
            false,
        );
        RestoreDC(dc, saved);
    }
}
