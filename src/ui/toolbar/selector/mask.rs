//! The color-key aperture exposes the real, continuously composited source.
//! Only the dimmer and the size indicator are painted, never source pixels.
use super::*;

const CLEAR: u32 = 0xff00ff;
const SHADE: u32 = 0x211406;

pub(super) fn init(h: HWND) -> Res {
    // SAFETY: the selector owns the font through Form and the layered style.
    unsafe {
        let face = font(GetDpiForWindow(h) as i32);
        check(!face.is_null(), "font")?;
        if SetPropW(h, windows_sys::w!("FormFont"), face) == 0 {
            DeleteObject(face);
            return Err("font".into());
        }
        check(
            SetLayeredWindowAttributes(h, CLEAR, 142, LWA_COLORKEY | LWA_ALPHA) != 0,
            "opacity",
        )
    }
}

fn area(h: HWND) -> Rect {
    // SAFETY: selector reserves four LONGs, initialized to zero by Windows.
    unsafe {
        Rect {
            x: GetWindowLongW(h, 0),
            y: GetWindowLongW(h, 4),
            w: GetWindowLongW(h, 8),
            h: GetWindowLongW(h, 12),
        }
    }
}

fn indicator(r: Rect, all: RECT, dpi: i32) -> RECT {
    let px = |v| scale(v, dpi);
    let dragging = r.w > 0 && r.h > 0;
    let (width, height) = (px(if dragging { 146 } else { 210 }), px(32));
    let x = if dragging {
        r.x
    } else {
        (all.right - width) / 2
    }
    .clamp(0, (all.right - width).max(0));
    let y = if !dragging {
        px(16)
    } else if r.y >= height + px(8) {
        r.y - height - px(6)
    } else {
        r.y + r.h + px(6)
    }
    .clamp(0, (all.bottom - height).max(0));
    RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

pub(super) fn update(h: HWND, r: Rect) {
    let old = area(h);
    if old == r {
        return;
    }
    // SAFETY: same four slots; WM_PAINT coalesces successive drag events.
    unsafe {
        SetWindowLongW(h, 0, r.x);
        SetWindowLongW(h, 4, r.y);
        SetWindowLongW(h, 8, r.w);
        SetWindowLongW(h, 12, r.h);
        // Invalidate the strips swept by each edge, not a full 4K surface.
        let mut all = RECT::default();
        GetClientRect(h, &mut all);
        let dpi = GetDpiForWindow(h) as i32;
        let pad = scale(2, dpi);
        for b in [old, r] {
            InvalidateRect(h, &indicator(b, all, dpi), 0);
        }
        let left = old.x.min(r.x) - pad;
        let right = (old.x + old.w).max(r.x + r.w) + pad;
        let top = old.y.min(r.y) - pad;
        let bottom = (old.y + old.h).max(r.y + r.h) + pad;
        for (a, b) in [(old.x, r.x), (old.x + old.w, r.x + r.w)] {
            InvalidateRect(
                h,
                &RECT {
                    left: a.min(b) - pad,
                    right: a.max(b) + pad,
                    top,
                    bottom,
                },
                0,
            );
        }
        for (a, b) in [(old.y, r.y), (old.y + old.h, r.y + r.h)] {
            InvalidateRect(
                h,
                &RECT {
                    left,
                    right,
                    top: a.min(b) - pad,
                    bottom: a.max(b) + pad,
                },
                0,
            );
        }
    }
}

fn draw(h: HWND, dc: HDC) {
    let r = area(h);
    // SAFETY: paint DC is borrowed for the duration of WM_PAINT/WM_PRINTCLIENT.
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let mut all = RECT::default();
        GetClientRect(h, &mut all);
        let dpi = GetDpiForWindow(h) as i32;
        let px = |v| scale(v, dpi);
        let fill = |b: &RECT, color| {
            SetDCBrushColor(dc, color);
            FillRect(dc, b, GetStockObject(DC_BRUSH));
        };
        let mut cut = RECT {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        };
        let dragging = r.w > 0 && r.h > 0;
        if dragging {
            fill(&cut, CLEAR);
            ExcludeClipRect(dc, cut.left, cut.top, cut.right, cut.bottom);
            InflateRect(&mut cut, px(2), px(2));
            fill(
                &cut,
                if r.w >= 16 && r.h >= 16 {
                    0xeaff00
                } else {
                    0x405aff
                },
            );
            ExcludeClipRect(dc, cut.left, cut.top, cut.right, cut.bottom);
        }
        fill(&all, SHADE);
        let mut badge = indicator(r, all, dpi);
        // A full-height drag may leave no room above or below the aperture.
        RestoreDC(dc, saved);
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        fill(&badge, 0x0d0803);
        SelectObject(dc, GetPropW(h, windows_sys::w!("FormFont")));
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0xffffff);
        let size;
        let text = if dragging {
            size = wide(&format!("{} × {}", r.w, r.h));
            size.as_ptr()
        } else {
            size = wide(&t!("drag_tip"));
            size.as_ptr()
        };
        DrawTextW(
            dc,
            text,
            -1,
            &mut badge,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
        RestoreDC(dc, saved);
    }
}

pub(super) unsafe extern "system" fn paint(h: HWND, m: u32, w: usize, l: isize) -> isize {
    // SAFETY: Windows supplies this class's HWND and paint DC on the UI thread.
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                draw(h, dc);
                EndPaint(h, &ps);
                0
            }
            WM_PRINTCLIENT => {
                draw(h, w as HDC);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, CLOSE, 0, 0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}
