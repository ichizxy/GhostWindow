//! Native owner draw. No per-frame painting or CPU capture.
use super::*;
pub(in crate::ui) mod controls;
mod preview;
pub(super) use preview::{Preview, Scene};
use windows_sys::Win32::{
    Graphics::Dwm::*,
    UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED},
};
// COLORREF is BGR. Reserve blood red (#AC0720) for process controls.
const BLOOD: u32 = 0x2007ac;
const BLUSH: u32 = 0xf1efff;
const INK: u32 = 0x382717;
const LINE: u32 = 0xeee9e2;
const GREEN: u32 = 0x567809;
const SEAFOAM: u32 = 0xeff9e0;
const MUTED: u32 = 0x847565;
const TEAL: u32 = 0x706b00;
const SOFT: u32 = 0xf8f6f4;
const WHITE: u32 = 0xffffff;
const MINT: u32 = 0xf4f6e5;
const DARK: u32 = 0x362718;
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
    let symbol =
        s.starts_with(|c: char| ('\u{e000}'..='\u{f8ff}').contains(&c)) && s.chars().count() == 1;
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
            if symbol {
                windows_sys::w!("Segoe MDL2 Assets")
            } else {
                windows_sys::w!("Microsoft YaHei UI")
            },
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

fn chip(dc: HDC, r: RECT, scale_by: i32, state: catalog::State) {
    use catalog::State;
    let px = |n| scale(n, scale_by);
    let (bg, fg, dot) = match state {
        State::Frozen => (BLOOD, WHITE, WHITE),
        State::Armed => (BLUSH, BLOOD, BLOOD),
        State::Active => (SEAFOAM, GREEN, 0x67a00c),
        State::Error => (0xeeeeff, 0x3246bf, 0x3246bf),
        State::Managed => (0xfcefe5, 0x93572f, 0xbb7b4c),
        State::Available => (SOFT, MUTED, 0xafa89e),
    };
    let h = r.bottom - r.top;
    round(dc, r, h, bg);
    let d = px(6);
    round(dc, rect(r.left + px(9), r.top + (h - d) / 2, d, d), d, dot);
    let label = rect(r.left + px(16), r.top, r.right - r.left - px(21), h);
    text(
        dc,
        label,
        &state.label(),
        px(if h > px(25) { 14 } else { 12 }),
        true,
        fg,
        true,
    );
}

// Request one leave notification on entry, not a timer or a paint per move.
pub(super) fn hover(owner: HWND, m: &MSG) {
    use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
    if !matches!(m.message, WM_MOUSEMOVE | WM_MOUSELEAVE) {
        return;
    }
    let h = m.hwnd;
    // SAFETY: inspect only messages for our own panel buttons.
    unsafe {
        if GetParent(h) == owner
            && matches!(GetDlgCtrlID(h), 10 | 12..=18 | 20 | 22..=26 | 28..=40 | 50 | 51)
        {
            controls::track(h, m.message == WM_MOUSEMOVE);
        }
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
            let risk = matches!(state, "frozen" | "armed");
            round(dc, r, px(16), if risk { BLUSH } else { MINT });
            round(
                dc,
                rect(r.left, r.top + px(14), px(4), px(30)),
                px(4),
                if risk { BLOOD } else { TEAL },
            );
        }
        let hwnd = SendMessageW(h, LB_GETITEMDATA, idx, 0) as HWND;
        let mut icon = GetClassLongPtrW(hwnd, GCLP_HICONSM) as HICON;
        if icon.is_null() {
            icon = GetClassLongPtrW(hwnd, GCLP_HICON) as HICON;
        }
        let tile = rect(r.left + px(11), r.top + px(11), px(36), px(36));
        round(dc, tile, px(15), if selected { WHITE } else { SOFT });
        if !icon.is_null() {
            DrawIconEx(
                dc,
                tile.left + px(7),
                tile.top + px(7),
                icon,
                px(22),
                px(22),
                0,
                null_mut(),
                DI_NORMAL,
            );
        } else {
            text(
                dc,
                tile,
                "\u{e7c4}",
                px(18),
                false,
                if selected { TEAL } else { MUTED },
                true,
            );
        }
        let x = r.left + px(57);
        let w = r.right - x - px(10);
        let reserve = if state.is_empty() { 0 } else { px(94) };
        text(
            dc,
            rect(x, r.top + px(5), w - reserve, px(25)),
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
            let badge = match state {
                "frozen" => catalog::State::Frozen,
                "armed" => catalog::State::Armed,
                "run" => catalog::State::Active,
                "error" => catalog::State::Error,
                _ => catalog::State::Managed,
            };
            chip(
                dc,
                rect(r.right - px(96), r.top + px(7), px(86), px(22)),
                GetDpiForWindow(h) as i32,
                badge,
            );
        }
        if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 && !selected {
            DrawFocusRect(dc, &r);
        }
        RestoreDC(dc, save);
    }
}
fn exclude_child(dc: HDC, h: HWND, id: i32) {
    // SAFETY: both children belong to the same form and the caller saved
    // the paint DC. Protect the editable surface during PrintWindow too.
    unsafe {
        let child = GetDlgItem(GetParent(h), id);
        let mut bounds = RECT::default();
        GetWindowRect(child, &mut bounds);
        MapWindowPoints(null_mut(), h, (&raw mut bounds).cast(), 2);
        ExcludeClipRect(dc, bounds.left, bounds.top, bounds.right, bounds.bottom);
    }
}
fn input_frame(dc: HDC, mut r: RECT, radius: i32) {
    round(dc, r, radius, LINE);
    // SAFETY: the rectangle is a local copy.
    unsafe {
        InflateRect(&mut r, -1, -1);
    }
    round(dc, r, radius, SOFT);
}
pub(in crate::ui) fn dialog(d: &DRAWITEMSTRUCT) {
    // SAFETY: WM_DRAWITEM confines the DC and all child handles to this call.
    unsafe {
        let dc = d.hDC;
        let saved = SaveDC(dc);
        let mut r = d.rcItem;
        let h = d.hwndItem;
        let px = |x| scale(x, GetDpiForWindow(h) as i32);
        let caption = caption(h);
        if d.CtlID as i32 >= options::INPUT_FRAME {
            exclude_child(dc, h, d.CtlID as i32 - options::INPUT_FRAME);
        }
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        match d.CtlID {
            227 => {
                round(dc, r, 0, BLOOD);
                text(
                    dc,
                    rect(px(22), 0, px(32), r.bottom),
                    "\u{e7ba}",
                    px(26),
                    false,
                    WHITE,
                    true,
                );
                r.left = px(68);
                text(dc, r, &caption, px(21), true, WHITE, false);
            }
            225 => text(dc, r, &caption, px(16), true, INK, false),
            228 => text(dc, r, &caption, px(15), true, BLOOD, false),
            99 => text(dc, r, &caption, px(13), false, MUTED, false),
            200..=203 => text(dc, r, &caption, px(17), true, INK, false),
            204 => {
                round(dc, r, px(12), MINT);
                text(dc, r, &caption, px(15), true, TEAL, true);
            }
            210..=211 => round(dc, r, 0, LINE),
            id if id as i32 >= options::INPUT_FRAME => input_frame(dc, r, px(14)),
            id => {
                let accent = !GetPropW(h, windows_sys::w!("Accent")).is_null();
                let (bg, fg) = if d.itemState & ODS_DISABLED != 0 {
                    (SOFT, 0xafa89e)
                } else if matches!(id, 223 | 230 | 231) {
                    (
                        if d.itemState & ODS_SELECTED != 0 {
                            0x140579
                        } else {
                            BLOOD
                        },
                        WHITE,
                    )
                } else if matches!(id, 220 | 221 | 232)
                    && !GetPropW(h, windows_sys::w!("Picked")).is_null()
                {
                    (BLUSH, BLOOD)
                } else if d.itemState & ODS_SELECTED != 0 {
                    (MINT, TEAL)
                } else if accent {
                    (TEAL, WHITE)
                } else if id == 3 {
                    (0xf6f5ff, 0x3440b8)
                } else if (20..=23).contains(&id) {
                    (WHITE, MUTED)
                } else {
                    (SOFT, INK)
                };
                round(dc, r, px(12), bg);
                text(dc, r, &caption, px(14), accent, fg, true);
                if d.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS {
                    InflateRect(&mut r, -px(3), -px(3));
                    DrawFocusRect(dc, &r);
                }
            }
        }
        RestoreDC(dc, saved);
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
        if (80..=82).contains(&id) {
            exclude_child(dc, h, if id == 80 { 9 } else { id - 29 });
            if id == 80 {
                exclude_child(dc, h, 35);
            }
        }
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        match id {
            70 if !GetPropW(h, windows_sys::w!("Picked")).is_null() => {
                round(dc, r, px(12), BLOOD);
                text(dc, r, &s, px(17), true, WHITE, true);
            }
            89 => {
                round(dc, r, px(12), BLOOD);
                text(dc, r, &s, px(15), true, WHITE, true);
            }
            70 => {
                let icon = SendMessageW(GetParent(h), WM_GETICON, ICON_SMALL as usize, 0) as HICON;
                DrawIconEx(dc, 0, px(6), icon, px(30), px(30), 0, null_mut(), DI_NORMAL);
                r.left += px(39);
                text(dc, r, "Ghost A2", px(21), true, INK, false);
            }
            71 => text(dc, r, &s, px(22), true, INK, false),
            72 if s == t!("frozen") || s == t!("freeze_manual") => {
                round(dc, r, px(20), 0x190e37);
                let mid = r.bottom / 2;
                let x = r.right / 2;
                round(
                    dc,
                    rect(x - px(30), mid - px(56), px(60), px(60)),
                    px(60),
                    BLOOD,
                );
                for dx in [-11, 4] {
                    round(
                        dc,
                        rect(x + px(dx), mid - px(39), px(7), px(26)),
                        px(3),
                        WHITE,
                    );
                }
                text(
                    dc,
                    rect(0, mid + px(14), r.right, px(38)),
                    &t!("freeze_paused"),
                    px(24),
                    true,
                    WHITE,
                    true,
                );
                text(
                    dc,
                    rect(0, mid + px(56), r.right, px(24)),
                    &if s == t!("freeze_manual") {
                        t!("freeze_manual")
                    } else {
                        t!("freeze_wake")
                    },
                    px(14),
                    false,
                    0xc8c0ff,
                    true,
                );
            }
            72 => preview::draw(dc, r, h, &s),
            85 => {
                let state = if s == t!("frozen") {
                    catalog::State::Frozen
                } else if s == t!("freeze_armed") {
                    catalog::State::Armed
                } else if !GetPropW(h, windows_sys::w!("Picked")).is_null() {
                    catalog::State::Active
                } else if s == t!("state_error") {
                    catalog::State::Error
                } else if s == t!("state_idle") {
                    catalog::State::Managed
                } else {
                    catalog::State::Available
                };
                chip(dc, r, GetDpiForWindow(h) as i32, state);
            }
            78 => {
                let mid = r.right / 2;
                let disc = rect(mid - px(30), px(12), px(60), px(60));
                round(dc, disc, px(60), MINT);
                text(dc, disc, "\u{e721}", px(25), false, TEAL, true);
                text(
                    dc,
                    rect(0, px(82), r.right, px(35)),
                    &s,
                    px(18),
                    true,
                    INK,
                    true,
                );
            }
            73..=77 | 83 | 84 => text(
                dc,
                r,
                &s,
                px(if id == 73 {
                    17
                } else if id == 77 {
                    13
                } else {
                    14
                }),
                id == 73,
                match id {
                    76 => 0x294db1,
                    77 => MUTED,
                    73 => INK,
                    _ => MUTED,
                },
                false,
            ),
            79 | 86..=88 => round(dc, r, 0, LINE),
            120..=128 => match (id - 120) % 3 {
                0 => {
                    round(dc, r, px(14), MINT);
                    text(dc, r, &s, px(15), true, TEAL, true);
                }
                1 => text(dc, r, &s, px(17), true, INK, false),
                _ => text(dc, r, &s, px(15), false, 0x695642, false),
            },
            80..=82 => {
                input_frame(dc, r, px(14));
                if id == 80 {
                    text(
                        dc,
                        rect(px(11), 0, px(21), r.bottom),
                        "\u{e721}",
                        px(15),
                        false,
                        MUTED,
                        true,
                    );
                    text(
                        dc,
                        rect(px(36), 0, px(35), r.bottom),
                        &t!("search"),
                        px(13),
                        false,
                        MUTED,
                        false,
                    );
                }
            }
            32 | 33 => {
                let active = !GetPropW(h, windows_sys::w!("Picked")).is_null();
                let hot = !GetPropW(h, windows_sys::w!("Hot")).is_null();
                if hot {
                    round(dc, r, px(10), SOFT);
                }
                text(
                    dc,
                    r,
                    &s,
                    px(14),
                    active,
                    if active { TEAL } else { MUTED },
                    true,
                );
                if active {
                    round(
                        dc,
                        rect(px(6), r.bottom - px(3), r.right - px(12), px(3)),
                        px(3),
                        TEAL,
                    );
                }
            }
            35 => {
                round(dc, r, 0, SOFT);
                let clear = !GetPropW(h, windows_sys::w!("Picked")).is_null();
                let mut key = r;
                InflateRect(&mut key, -px(2), -px(2));
                round(dc, key, px(8), if clear { MINT } else { WHITE });
                text(
                    dc,
                    key,
                    &s,
                    px(12),
                    clear,
                    if clear { TEAL } else { MUTED },
                    true,
                );
            }
            _ => {
                let accent = !GetPropW(h, windows_sys::w!("Accent")).is_null();
                let pressed = d.itemState & ODS_SELECTED != 0;
                let active = !GetPropW(h, windows_sys::w!("Picked")).is_null();
                let hot = !GetPropW(h, windows_sys::w!("Hot")).is_null();
                let quiet = matches!(id, 12..=14 | 17 | 29 | 30 | 34);
                let (bg, fg) = if d.itemState & ODS_DISABLED != 0 {
                    (SOFT, 0xaba090)
                } else if matches!(id, 39 | 40) || (id == 15 && active) {
                    if hot || pressed || id == 15 {
                        (BLOOD, WHITE)
                    } else {
                        (BLUSH, BLOOD)
                    }
                } else if accent {
                    (
                        if pressed {
                            0x534400
                        } else if hot {
                            0x827b02
                        } else {
                            TEAL
                        },
                        WHITE,
                    )
                } else if pressed {
                    (0xe5dfd9, INK)
                } else if id == 18 {
                    (if hot { 0xe8e6ff } else { 0xf6f5ff }, 0x3440b8)
                } else if active {
                    (MINT, TEAL)
                } else if hot {
                    (0xf3f0ed, INK)
                } else if quiet {
                    (WHITE, if id == 30 { TEAL } else { MUTED })
                } else {
                    (SOFT, INK)
                };
                let mode = matches!(id, 37 | 38 | 50 | 51);
                let outlined = matches!(id, 16 | 20 | 28) || mode;
                if outlined {
                    round(dc, r, px(14), if active || hot { TEAL } else { 0xe7dfd6 });
                    InflateRect(&mut r, -1, -1);
                }
                round(
                    dc,
                    r,
                    px(13),
                    if outlined && bg == SOFT { WHITE } else { bg },
                );
                let glyph = match id {
                    10 => "\u{e713}",
                    12 => "\u{e72c}",
                    13 => "\u{e7ef}",
                    14 => "\u{e897}",
                    17 => "\u{e89f}",
                    22 => "\u{e890}",
                    23 => "\u{e718}",
                    24 => "\u{e7c4}",
                    25 => "\u{ece9}",
                    26 | 28 => "\u{e7a8}",
                    29 => "\u{e774}",
                    30 => "\u{e90f}",
                    31 => "\u{e71d}",
                    34 => "\u{e8cb}",
                    39 => "\u{e7ba}",
                    37 => "\u{e9a6}",
                    38 => "\u{e8a3}",
                    _ => "",
                };
                let size = if matches!(id, 12..=14 | 22..=26 | 34 | 37 | 38) {
                    13
                } else if accent || mode {
                    15
                } else {
                    14
                };
                let mut centered = true;
                if !glyph.is_empty() {
                    let left = px(match id {
                        10 | 31 => 22,
                        29 => 12,
                        13 => 4,
                        37 | 38 => 8,
                        28 | 39 => 15,
                        30 => 11,
                        34 => 6,
                        17 => 26,
                        _ => 8,
                    });
                    text(
                        dc,
                        rect(left, 0, px(18), r.bottom),
                        glyph,
                        px(14),
                        false,
                        fg,
                        true,
                    );
                    r.left = left + px(23);
                    centered = false;
                }
                if matches!(id, 29 | 34) {
                    text(
                        dc,
                        rect(r.right - px(20), 0, px(16), r.bottom),
                        "\u{e70d}",
                        px(10),
                        false,
                        MUTED,
                        true,
                    );
                    r.right -= px(21);
                }
                text(dc, r, &s, px(size), accent || active, fg, centered);
                if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 {
                    InflateRect(&mut r, -px(4), -px(4));
                    DrawFocusRect(dc, &r);
                }
            }
        }
        RestoreDC(dc, save);
    }
}
