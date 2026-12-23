use super::*;
mod mask;

pub(in crate::ui) enum Pick {
    Exit,
    Cancel(std::borrow::Cow<'static, str>),
    Area { bounds: Rect, area: Rect },
}

pub(in crate::ui) fn apply(c: &mut Controller, bounds: Rect, area: Rect) -> Res {
    c.safe()?;
    check(c.a.geometry()? == bounds, "layout")?;
    c.a.crop(area)?;
    crate::runtime::trace(c.a.token, "crop", "applied");
    Ok(())
}

// Captured mouse coordinates are signed and relative to the overlay.
fn client_point(value: isize) -> POINT {
    POINT {
        x: value as i16 as i32,
        y: (value >> 16) as i16 as i32,
    }
}

fn clip(b: Rect, p: POINT, q: POINT) -> Rect {
    let x = |v: i32| v.clamp(0, b.w);
    let y = |v: i32| v.clamp(0, b.h);
    Rect {
        x: x(p.x.min(q.x)),
        y: y(p.y.min(q.y)),
        w: (x(p.x) - x(q.x)).abs(),
        h: (y(p.y) - y(q.y)).abs(),
    }
}
// A foreground request may be refused even when the target is already
// unobstructed. Never draw a selector over a different overlapping window.
fn unobstructed(target: HWND, b: Rect) -> bool {
    let mut h = target;
    for _ in 0..512 {
        // SAFETY: bounded, read-only inspection of the current desktop's z-order.
        unsafe {
            h = GetWindow(h, GW_HWNDPREV);
            if h.is_null() {
                return true;
            }
            if IsWindowVisible(h) == 0 || IsIconic(h) != 0 {
                continue;
            }
        }
        let Ok(r) = source::bounds(h as isize) else {
            return false;
        };
        if r.x < b.x + b.w && r.y < b.y + b.h && r.x + r.w > b.x && r.y + r.h > b.y {
            return false;
        }
    }
    false
}
pub(super) fn select(f: &Form, c: &mut Controller, picked: &mut bool) -> Res<bool> {
    *picked |= c.a.cropped();
    match pick(f, c, || {})? {
        Pick::Exit => return Ok(true),
        Pick::Cancel(reason) => {
            if c.a.was_minimized && !*picked {
                return Err("selection_cancelled".into());
            }
            set(f.h, &format!("Ghost A2 · {reason}"));
        }
        Pick::Area { bounds, area } => {
            apply(c, bounds, area)?;
            *picked = true;
        }
    }
    Ok(false)
}

pub(in crate::ui) fn pick(f: &Form, c: &mut Controller, mut peers: impl FnMut()) -> Res<Pick> {
    crate::runtime::trace(c.a.token, "selection", "begin");
    c.safe()?;
    c.full()?;
    // SAFETY: target was revalidated by full; the selector uses physical
    // coordinates and captures only while its own mouse button is held.
    unsafe {
        SetForegroundWindow(c.a.hwnd as HWND);
        toolbar(f.h, false);
        std::thread::sleep(std::time::Duration::from_millis(100));
        c.safe()?;
        let b = c.a.geometry()?;
        if GetForegroundWindow() != c.a.hwnd as HWND && !unobstructed(c.a.hwnd as HWND, b) {
            crate::runtime::trace(c.a.token, "selection", "foreground");
            f.show();
            return Ok(Pick::Cancel(t!("foreground")));
        }
        let class = windows_sys::w!("GhostA2RustSelect");
        let instance = GetModuleHandleW(null());
        RegisterClassW(&WNDCLASSW {
            hInstance: instance,
            lpszClassName: class,
            lpfnWndProc: Some(mask::paint),
            cbWndExtra: size_of::<Rect>() as i32,
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            ..Default::default()
        });
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            null(),
            WS_POPUP,
            b.x,
            b.y,
            b.w,
            b.h,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        check(!h.is_null(), "selector")?;
        let overlay = Form { h };
        mask::init(h)?;
        overlay.show();
        let mut anchor = None;
        let mut selection = None;
        let mut reason = t!("crop_cancelled");
        loop {
            let m = next()?;
            if m.hwnd == f.h {
                match m.message {
                    WM_TIMER => {
                        peers();
                        c.tick(true, true)?;
                        if source::bounds(c.a.hwnd)? != b {
                            reason = t!("crop_moved");
                            break;
                        }
                        if anchor.is_some() && GetCapture() != h {
                            reason = t!("crop_interrupted");
                            break;
                        }
                        continue;
                    }
                    WM_HOTKEY if c.keys.lookup(m.wParam as i32) == Some("release") => {
                        return Ok(Pick::Exit);
                    }
                    CLOSE => return Ok(Pick::Exit),
                    ACT | WM_HOTKEY => continue,
                    _ => {}
                }
            }
            if m.hwnd != h {
                dispatch(h, &m);
                continue;
            }
            match m.message {
                CLOSE | WM_RBUTTONDOWN => break,
                WM_KEYDOWN if m.wParam == 27 => break,
                WM_LBUTTONDOWN => {
                    SetCapture(h);
                    anchor = Some(client_point(m.lParam));
                }
                WM_MOUSEMOVE | WM_LBUTTONUP if let Some(p) = anchor => {
                    if GetCapture() != h {
                        reason = t!("crop_interrupted");
                        break;
                    }
                    let r = clip(b, p, client_point(m.lParam));
                    if m.message == WM_LBUTTONUP {
                        ReleaseCapture();
                        if r.w >= 16 && r.h >= 16 {
                            selection = Some(r);
                        } else {
                            reason = t!("crop_small");
                        }
                        break;
                    }
                    mask::update(h, r);
                }
                _ => dispatch(h, &m),
            }
        }
        drop(overlay);
        // Finish the foreground transition before setting the HRGN. Chrome
        // may rebuild its frame when the selector loses activation.
        ShowWindow(f.h, SW_SHOWNOACTIVATE);
        if let Some(r) = selection {
            crate::runtime::trace(c.a.token, "mouse_up", &format!("{}x{}", r.w, r.h));
            c.safe()?;
            if c.a.geometry()? == b {
                return Ok(Pick::Area { bounds: b, area: r });
            }
            reason = t!("crop_moved");
        }
        crate::runtime::trace(c.a.token, "selection_cancelled", &reason);
        Ok(Pick::Cancel(reason))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negative_capture_y() {
        let p = client_point(-65536 | 32);
        assert_eq!((p.x, p.y), (32, -1));
    }
    #[test]
    fn reverse_drag_clips_to_negative_monitor() {
        let b = Rect {
            x: -900,
            y: -250,
            w: 600,
            h: 400,
        };
        assert_eq!(
            clip(
                b,
                client_point((560 << 16) | 510),
                client_point((50 << 16) | 0xffb0)
            ),
            Rect {
                x: 0,
                y: 50,
                w: 510,
                h: 350
            }
        );
    }
}
