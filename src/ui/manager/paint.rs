//! Native owner draw. No per-frame painting or CPU capture.
use super::*;
use windows_sys::Win32::{
    Graphics::Dwm::*,
    UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED},
};
const INK: u32 = 0x36291a;
const MUTED: u32 = 0x847565;
const TEAL: u32 = 0x716d00;
const SOFT: u32 = 0xf8f6f4;
const WHITE: u32 = 0xffffff;
const MINT: u32 = 0xeeeade;
const DARK: u32 = 0x392d21;
const fn rect(left: i32, top: i32, width: i32, height: i32) -> RECT {
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}
fn round(dc: HDC, r: RECT, radius: i32, color: u32) {
    // SAFETY: caller owns the saved paint context and uses stock objects.
    unsafe {
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, color);
        SetDCPenColor(dc, color);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    }
}
fn text(dc: HDC, mut r: RECT, s: &str, pt: i32, bold: bool, color: u32, center: bool) {
    // SAFETY: temporary font is deselected before deletion.
    unsafe {
        let font = CreateFontW(
            -pt,
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            windows_sys::w!("Microsoft YaHei UI"),
        );
        let old = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            wide(s).as_ptr(),
            -1,
            &mut r,
            DT_END_ELLIPSIS
                | DT_VCENTER
                | DT_SINGLELINE
                | DT_NOPREFIX
                | if center { DT_CENTER } else { 0 },
        );
        SelectObject(dc, old);
        DeleteObject(font);
    }
}

pub(in crate::ui) fn row(d: &DRAWITEMSTRUCT) {
    if d.itemID == u32::MAX {
        return;
    }
    // SAFETY: list is LBS_HASSTRINGS. Length and text read synchronously
    // on the list's owner thread; icon is borrowed, never destroyed.
    unsafe {
        let h = d.hwndItem;
        let idx = d.itemID as usize;
        let n = SendMessageW(h, LB_GETTEXTLEN, idx, 0);
        if !(0..=4096).contains(&n) {
            return;
        }
        let mut data = vec![0u16; n as usize + 1];
        SendMessageW(h, LB_GETTEXT, idx, data.as_mut_ptr() as isize);
        let raw = String::from_utf16_lossy(&data[..n as usize]);
        let mut cols = raw.splitn(3, '\t');
        let state = cols.next().unwrap_or("");
        let title = cols.next().unwrap_or("");
        let sub = cols.next().unwrap_or("");
        let px = |x| scale(x, GetDpiForWindow(h) as i32);
        let selected = d.itemState & ODS_SELECTED != 0;
        let dc = d.hDC;
        let save = SaveDC(dc);
        let mut r = d.rcItem;
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        InflateRect(&mut r, -px(2), -px(3));
        if selected {
            round(dc, r, px(16), MINT);
            round(dc, rect(r.left, r.top + px(14), px(4), px(30)), px(4), TEAL);
        }
        let hwnd = SendMessageW(h, LB_GETITEMDATA, idx, 0) as HWND;
        let mut icon = GetClassLongPtrW(hwnd, GCLP_HICONSM) as HICON;
        if icon.is_null() {
            icon = GetClassLongPtrW(hwnd, GCLP_HICON) as HICON;
        }
        if icon.is_null() {
            icon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        DrawIconEx(
            dc,
            r.left + px(16),
            r.top + px(16),
            icon,
            px(26),
            px(26),
            0,
            null_mut(),
            DI_NORMAL,
        );
        let x = r.left + px(54);
        let w = r.right - x - px(28);
        text(
            dc,
            rect(x, r.top + px(5), w, px(25)),
            title,
            px(15),
            true,
            INK,
            false,
        );
        text(
            dc,
            rect(x, r.top + px(30), w, px(22)),
            sub,
            px(12),
            false,
            if selected { TEAL } else { MUTED },
            false,
        );
        if !state.is_empty() {
            round(
                dc,
                rect(r.right - px(20), r.top + px(23), px(9), px(9)),
                px(9),
                match state {
                    "run" => TEAL,
                    "error" => 0x3246bf,
                    _ => 0xafa89e,
                },
            );
        }
        if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 && !selected {
            DrawFocusRect(dc, &r);
        }
        RestoreDC(dc, save);
    }
}
pub(in crate::ui) fn draw(d: &DRAWITEMSTRUCT) {
    // SAFETY: invoked synchronously for controls of the live manager only.
    unsafe {
        let h = d.hwndItem;
        let s = caption(h);
        let dc = d.hDC;
        let save = SaveDC(dc);
        let px = |x| scale(x, GetDpiForWindow(h) as i32);
        let mut r = d.rcItem;
        let id = d.CtlID as i32;
        if id == 80 || id == 81 {
            // Do not cover the native editable surface when the recessed
            // background is repainted (including PrintWindow).
            let edit = GetDlgItem(GetParent(h), if id == 80 { 9 } else { 52 });
            let mut bounds = RECT::default();
            GetWindowRect(edit, &mut bounds);
            MapWindowPoints(null_mut(), h, (&raw mut bounds).cast(), 2);
            ExcludeClipRect(dc, bounds.left, bounds.top, bounds.right, bounds.bottom);
        }
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        match id {
            70 => {
                let icon = SendMessageW(GetParent(h), WM_GETICON, ICON_SMALL as usize, 0) as HICON;
                DrawIconEx(dc, 0, px(6), icon, px(30), px(30), 0, null_mut(), DI_NORMAL);
                r.left += px(39);
                text(dc, r, "Ghost A2", px(21), true, INK, false);
            }
            71 => text(dc, r, &s, px(19), true, INK, false),
            72 => {
                round(dc, r, px(18), DARK);
                text(dc, r, &s, px(14), false, 0xc9bfb1, true);
            }
            73..=78 => text(
                dc,
                r,
                &s,
                px(if id == 73 { 16 } else { 14 }),
                id == 73,
                match id {
                    76 => 0x294db1,
                    77 => TEAL,
                    73 => INK,
                    _ => MUTED,
                },
                false,
            ),
            79 => round(dc, r, 0, 0xeeeae5),
            120..=128 => match (id - 120) % 3 {
                0 => {
                    round(dc, r, px(14), MINT);
                    text(dc, r, &s, px(15), true, TEAL, true);
                }
                1 => text(dc, r, &s, px(17), true, INK, false),
                _ => text(dc, r, &s, px(15), false, 0x695642, false),
            },
            80 | 81 => {
                round(dc, r, px(16), SOFT);
                if id == 80 {
                    text(
                        dc,
                        rect(px(12), 0, px(40), r.bottom),
                        &t!("search"),
                        px(14),
                        false,
                        MUTED,
                        false,
                    );
                    round(dc, rect(px(52), px(10), px(1), px(18)), 0, 0xe4ddd5);
                }
            }
            _ => {
                let accent = !GetPropW(h, windows_sys::w!("Accent")).is_null();
                let pressed = d.itemState & ODS_SELECTED != 0;
                let (bg, fg) = if d.itemState & ODS_DISABLED != 0 {
                    (SOFT, 0xb3a99f)
                } else if accent {
                    (if pressed { 0x585300 } else { TEAL }, WHITE)
                } else if !GetPropW(h, windows_sys::w!("Picked")).is_null() {
                    (MINT, TEAL)
                } else if pressed {
                    (0xe5dfd9, INK)
                } else if id == 18 {
                    (0xf2f2fd, 0x3844b9)
                } else {
                    (SOFT, INK)
                };
                round(dc, r, px(14), bg);
                text(
                    dc,
                    r,
                    &s,
                    px(if (22..=27).contains(&id) { 14 } else { 15 }),
                    accent,
                    fg,
                    true,
                );
                if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 {
                    InflateRect(&mut r, -px(4), -px(4));
                    DrawFocusRect(dc, &r);
                }
            }
        }
        RestoreDC(dc, save);
    }
}

pub(super) struct Preview(isize);
impl Drop for Preview {
    fn drop(&mut self) {
        // SAFETY: unique registration, dropped before its destination.
        unsafe {
            DwmUnregisterThumbnail(self.0);
        }
    }
}
impl Preview {
    pub fn open(f: &Form, h: HWND, height: i32, crop: Option<Rect>) -> Option<Self> {
        // SAFETY: the destination belongs to this process. DWM keeps
        // composition on the GPU and handles source closure.
        unsafe {
            let mut t = 0;
            if DwmRegisterThumbnail(f.h, h, &mut t) < 0 {
                return None;
            }
            let thumb = Self(t);
            let mut size = SIZE::default();
            if DwmQueryThumbnailSourceSize(t, &mut size) < 0 || size.cx <= 0 || size.cy <= 0 {
                return None;
            }
            let px = |n| scale(n, GetDpiForWindow(f.h) as i32);
            let mut props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY,
                opacity: 255,
                fVisible: 1,
                ..Default::default()
            };
            if let Some(r) = crop {
                props.dwFlags |= DWM_TNP_RECTSOURCE;
                props.rcSource = rect(r.x, r.y, r.w, r.h);
                size.cx = r.w;
                size.cy = r.h;
            }
            let ratio =
                (px(458) as f64 / size.cx as f64).min(px(height - 16) as f64 / size.cy as f64);
            let w = (ratio * size.cx as f64).round().max(1.) as i32;
            let h = (ratio * size.cy as f64).round().max(1.) as i32;
            props.rcDestination = rect(px(598) - w / 2, px(63 + height / 2) - h / 2, w, h);
            (DwmUpdateThumbnailProperties(t, &props) >= 0).then_some(thumb)
        }
    }
}
