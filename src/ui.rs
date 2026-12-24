//! The UI thread owns all HWNDs. Commands posted by controls run in the
//! pump; only synchronous controller requests enter through the window proc.
use crate::{
    Rect, Res, check,
    controller::Controller,
    keys::{self, Keys, Mode, NAMES},
    source::{self, Lease},
    wide,
};
use rust_i18n::t;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
mod editor;
mod manager;
mod options;
pub(crate) mod picker;
mod toolbar;
mod tray;
pub(crate) use manager::caption as window_caption;
pub use manager::manage;
pub use toolbar::run;
const ACT: u32 = WM_APP + 20;
const CLOSE: u32 = ACT + 1;
const RESCALED: u32 = ACT + 2;

unsafe extern "system" fn procedure(h: HWND, m: u32, w: usize, l: isize) -> isize {
    // SAFETY: HWND supplied by Windows. The toolbar installs its bridge only
    // while pumping and clears GWLP_USERDATA before the bridge goes away.
    unsafe {
        match m {
            crate::ipc::panel::REOPEN
                if !GetPropW(h, crate::ipc::panel::MARK).is_null()
                    || !GetPropW(h, crate::ipc::TOOLBAR_PROPERTY).is_null() =>
            {
                ShowWindow(
                    h,
                    if IsIconic(h) != 0 {
                        SW_RESTORE
                    } else {
                        SW_SHOW
                    },
                );
                let popup = GetLastActivePopup(h);
                SetForegroundWindow(if IsWindowVisible(popup) != 0 {
                    popup
                } else {
                    h
                });
                IsWindowVisible(h) as isize
            }
            WM_DRAWITEM
                if l != 0
                    && w == 11
                    && (*(l as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT))
                        .CtlType
                        == 2 =>
            {
                manager::paint::row(
                    &*(l as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT),
                );
                1
            }
            tray::CALLBACK => {
                tray::callback(h, w, l);
                0
            }
            id if id >= 0xc000 && id == tray::restart_message() => {
                tray::restore(h);
                PostMessageW(h, ACT, 21, 0);
                0
            }
            WM_COMMAND => {
                PostMessageW(h, ACT, w, l);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, CLOSE, 0, 0);
                0
            }
            WM_DRAWITEM if l != 0 => {
                let d = &*(l as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT);
                if d.CtlType == windows_sys::Win32::UI::Controls::ODT_COMBOBOX {
                    manager::paint::controls::item(d);
                    return 1;
                }
                if GetWindowLongPtrW(h, 0) != 0
                    || !GetPropW(h, windows_sys::w!("Tutorial")).is_null()
                {
                    manager::paint::draw(d);
                    return 1;
                }
                if !GetPropW(h, windows_sys::w!("SettingsSurface")).is_null() {
                    manager::paint::dialog(d);
                } else {
                    draw_button(d);
                }
                1
            }
            WM_CTLCOLOREDIT
                if GetWindowLongPtrW(h, 0) != 0
                    || !GetPropW(h, windows_sys::w!("SettingsSurface")).is_null() =>
            {
                let dc = w as HDC;
                SetTextColor(dc, 0x36291a);
                SetBkColor(dc, 0xf8f6f4);
                SetDCBrushColor(dc, 0xf8f6f4);
                GetStockObject(DC_BRUSH) as isize
            }
            WM_CTLCOLORSTATIC => {
                if !GetPropW(h, windows_sys::w!("SettingsSurface")).is_null() {
                    if matches!(GetDlgCtrlID(l as HWND), 52 | 53 | 58 | 92 | 93) {
                        SetBkColor(w as HDC, 0xf8f6f4);
                        SetDCBrushColor(w as HDC, 0xf8f6f4);
                        return GetStockObject(DC_BRUSH) as isize;
                    }
                    SetTextColor(
                        w as HDC,
                        if GetDlgCtrlID(l as HWND) == 70 {
                            0x294db1
                        } else {
                            0x483825
                        },
                    );
                }
                if !GetPropW(l as HWND, windows_sys::w!("KeyError")).is_null() {
                    SetTextColor(w as HDC, 0x2922a8);
                }
                SetBkMode(w as HDC, TRANSPARENT as i32);
                GetStockObject(WHITE_BRUSH) as isize
            }
            WM_DPICHANGED => {
                // Preserve the logical layout, even across monitors.
                let r = &*(l as *const RECT);
                let old = GetPropW(h, windows_sys::w!("FormDpi")) as i32;
                if old > 0 {
                    let dpi = (w & 65535) as i32;
                    let mut child = GetWindow(h, GW_CHILD);
                    let font = font(dpi);
                    let prev = GetPropW(h, windows_sys::w!("FormFont"));
                    while !child.is_null() {
                        let mut b = RECT::default();
                        GetWindowRect(child, &mut b);
                        let mut p = POINT {
                            x: b.left,
                            y: b.top,
                        };
                        ScreenToClient(h, &mut p);
                        let scale = |n: i32| n * dpi / old;
                        MoveWindow(
                            child,
                            scale(p.x),
                            scale(p.y),
                            scale(b.right - b.left),
                            scale(b.bottom - b.top),
                            1,
                        );
                        if !font.is_null() {
                            SendMessageW(child, WM_SETFONT, font as usize, 1);
                        }
                        child = GetWindow(child, GW_HWNDNEXT);
                    }
                    if !font.is_null() {
                        SetPropW(h, windows_sys::w!("FormFont"), font);
                        if !prev.is_null() {
                            DeleteObject(prev);
                        }
                    }
                    SetPropW(h, windows_sys::w!("FormDpi"), dpi as HANDLE);
                    SetWindowPos(
                        h,
                        null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    PostMessageW(h, RESCALED, 0, 0);
                }
                0
            }
            _ => {
                if let Some(reply) = manager::message(h, m, w, l) {
                    return reply;
                }
                let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const toolbar::Bridge;
                if !ptr.is_null()
                    && let Some(reply) = (*ptr).message(h, m, w, l)
                {
                    return reply;
                }
                DefWindowProcW(h, m, w, l)
            }
        }
    }
}
// Keep native BUTTON input, accessibility, focus and WM_COMMAND behavior.
fn draw_button(d: &windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT) {
    use windows_sys::Win32::UI::Controls::{
        ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED,
    };
    // SAFETY: WM_DRAWITEM supplies this HDC and child HWND for the duration of drawing.
    unsafe {
        let dc = d.hDC;
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let mut buf = [0; 96];
        let n = GetWindowTextW(d.hwndItem, buf.as_mut_ptr(), 96);
        let pressed = d.itemState & ODS_SELECTED != 0;
        let (bg, fg) = if d.itemState & ODS_DISABLED != 0 {
            (0xeaeaea, 0x666666)
        } else if buf[0] == b'!' as u16 {
            (if pressed { 0xb4b4ff } else { 0xe4e4ff }, 0x2922a8)
        } else if GetPropW(d.hwndItem, windows_sys::w!("Accent")).is_null() {
            (if pressed { 0xd7cfbf } else { 0xf6f4f0 }, 0x332a1e)
        } else {
            (if pressed { 0x535100 } else { 0x777500 }, 0xffffff)
        };
        let mut r = d.rcItem;
        SetDCBrushColor(dc, bg);
        FillRect(dc, &r, GetStockObject(DC_BRUSH));
        let font = SendMessageW(d.hwndItem, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as HGDIOBJ);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, fg);
        DrawTextW(
            dc,
            buf.as_ptr(),
            n,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if d.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS {
            InflateRect(&mut r, -3, -3);
            DrawFocusRect(dc, &r);
        }
        RestoreDC(dc, saved);
    }
}

fn font(dpi: i32) -> HFONT {
    // SAFETY: static face name, owned by Form.
    unsafe {
        CreateFontW(
            -scale(16, dpi),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            windows_sys::w!("Microsoft YaHei UI"),
        )
    }
}
fn scale(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}
fn work_area(r: Rect) -> Res<RECT> {
    // SAFETY: RECT and MONITORINFO use native sizes.
    unsafe {
        let m = MonitorFromRect(
            &RECT {
                left: r.x,
                top: r.y,
                right: r.x + r.w,
                bottom: r.y + r.h,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        check(GetMonitorInfoW(m, &mut info) != 0, "monitor")?;
        Ok(info.rcWork)
    }
}
struct Form {
    h: HWND,
}
impl Form {
    fn new(title: &str, owner: HWND, width: i32, height: i32, bar: Option<Rect>) -> Res<Self> {
        // SAFETY: class uses the module lifetime; form owns the window and font.
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = windows_sys::w!("GhostA2RustForm");
            RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                cbWndExtra: size_of::<isize>() as i32,
                lpfnWndProc: Some(procedure),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(WHITE_BRUSH),
                ..Default::default()
            });
            let mut r = RECT::default();
            if !owner.is_null() {
                GetWindowRect(owner, &mut r);
            }
            let area = work_area(bar.unwrap_or(Rect {
                x: r.left,
                y: r.top,
                w: 1,
                h: 1,
            }))?;
            let style = WS_CAPTION | WS_SYSMENU;
            let ex = if bar.is_some() {
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST
            } else {
                WS_EX_DLGMODALFRAME
            };
            let h = CreateWindowExW(
                ex,
                class,
                wide(title).as_ptr(),
                style,
                area.left,
                area.top,
                10,
                10,
                owner,
                null_mut(),
                instance,
                null(),
            );
            check(!h.is_null(), "form")?;
            let form = Self { h };
            let dpi = GetDpiForWindow(h) as i32;
            let f = font(dpi);
            check(!f.is_null(), "font")?;
            if SetPropW(h, windows_sys::w!("FormFont"), f) == 0 {
                DeleteObject(f);
                return Err("font".into());
            }
            check(
                SetPropW(h, windows_sys::w!("FormDpi"), dpi as HANDLE) != 0,
                "dpi",
            )?;
            let mut b = RECT {
                right: scale(width, dpi),
                bottom: scale(height, dpi),
                ..Default::default()
            };
            check(
                AdjustWindowRectExForDpi(&mut b, style, 0, ex, dpi as u32) != 0,
                "layout",
            )?;
            let (w, y) = (b.right - b.left, b.bottom - b.top);
            let (x, t) = if bar.is_some() {
                (24, 24)
            } else {
                (
                    (area.right - area.left - w) / 2,
                    (area.bottom - area.top - y) / 2,
                )
            };
            check(
                MoveWindow(h, area.left + x.max(0), area.top + t.max(0), w, y, 0) != 0,
                "layout",
            )?;
            Ok(form)
        }
    }
    fn add(&self, id: i32, text: &str, b: [i32; 4], class: &str, style: u32) -> Res<HWND> {
        // SAFETY: child and its font are owned by the parent.
        unsafe {
            let dpi = GetDpiForWindow(self.h) as i32;
            let [x, y, w, h] = b.map(|v| scale(v, dpi));
            let style = if class == "COMBOBOX" {
                style | (CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32
            } else {
                style
            };
            let c = CreateWindowExW(
                0,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                w,
                h,
                self.h,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            check(!c.is_null(), "control")?;
            if class == "COMBOBOX"
                || (class == "BUTTON"
                    && matches!((style & 15) as i32, BS_AUTOCHECKBOX | BS_AUTORADIOBUTTON))
            {
                manager::paint::controls::install(c, class == "COMBOBOX")?;
            }
            SendMessageW(
                c,
                WM_SETFONT,
                GetPropW(self.h, windows_sys::w!("FormFont")) as usize,
                1,
            );
            Ok(c)
        }
    }
    fn button(&self, id: i32, text: &str, b: [i32; 4]) -> Res<HWND> {
        self.add(id, text, b, "BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32)
    }
    fn accent(&self, id: i32, text: &str, b: [i32; 4]) -> Res<HWND> {
        let button = self.button(id, text, b)?;
        // SAFETY: a boolean paint flag on this form's own child.
        check(
            unsafe { SetPropW(button, windows_sys::w!("Accent"), 1 as HANDLE) } != 0,
            "control",
        )?;
        Ok(button)
    }
    fn label(&self, id: i32, text: &str, b: [i32; 4]) -> Res<HWND> {
        self.add(id, text, b, "STATIC", 0x80)
    }
    fn child(&self, id: i32) -> HWND {
        // SAFETY: scoped to this form.
        unsafe { GetDlgItem(self.h, id) }
    }
    fn show(&self) {
        // SAFETY: live top-level handle on this thread.
        unsafe {
            ShowWindow(self.h, SW_SHOW);
            SetForegroundWindow(self.h);
        }
    }
}
impl Drop for Form {
    fn drop(&mut self) {
        // SAFETY: destroy controls before their selected font.
        unsafe {
            let f = RemovePropW(self.h, windows_sys::w!("FormFont"));
            RemovePropW(self.h, windows_sys::w!("FormDpi"));
            DestroyWindow(self.h);
            if !f.is_null() {
                DeleteObject(f);
            }
        }
    }
}
fn set(h: HWND, text: &str) {
    // SAFETY: string survives synchronous call.
    unsafe {
        SetWindowTextW(h, wide(text).as_ptr());
    }
}
fn next() -> Res<MSG> {
    // SAFETY: process all thread messages, including the owner's timer.
    unsafe {
        let mut m = MSG::default();
        check(GetMessageW(&mut m, null_mut(), 0, 0) > 0, "messages")?;
        Ok(m)
    }
}
fn dispatch(h: HWND, m: &MSG) {
    // SAFETY: m came from GetMessageW on this thread.
    unsafe {
        if IsDialogMessageW(h, m) == 0 {
            TranslateMessage(m);
            DispatchMessageW(m);
        }
    }
}
