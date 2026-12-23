//! One notification icon owned by the current picker or toolbar, never by
//! the watchdog or a status query. Its lifetime ends before the form's.
use super::*;
use windows_sys::{Win32::UI::Shell::*, core::w};

pub(super) const CALLBACK: u32 = WM_APP + 23;
pub(super) const EVENT: u32 = WM_APP + 24;
const SELECT_KEY: u32 = NIN_SELECT | NINF_KEY;
const PROPERTY: *const u16 = w!("GhostA2_TrayIcon");

pub(super) fn restart_message() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    // SAFETY: the static string is terminated and shared with Explorer.
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

// Same teal ghost as GhostWindow's tray, self-contained for this binary.
// 2x2 coverage per pixel, premultiplied BGRA, bottom-up DIB icon resource.
fn ghost_icon() -> HICON {
    const SIZE: usize = 32;
    let mut image = [0u32; 10 + SIZE * SIZE + SIZE];
    image[..5].copy_from_slice(&[40, 32, 64, 0x00200001, 0]);
    for y in 0..64i32 {
        for x in 0..64i32 {
            let dx = x - x.clamp(14, 49);
            let dy = y - y.clamp(14, 49);
            if dx * dx + dy * dy > 14 * 14 {
                continue;
            }
            let head = (x - 32).pow(2) + (y - 30).pow(2) < 18 * 18;
            let hem = y >= 30 && (15..=49).contains(&x) && y < 52 - ((x - 16) % 16 - 8).abs() / 2;
            let eyes = (25..=33).contains(&y) && ((23..=27).contains(&x) || (37..=41).contains(&x));
            image[10 + ((31 - y / 2) * 32 + x / 2) as usize] += if (head || hem) && !eyes {
                0x3f3c3f3e
            } else {
                0x3f001d1c
            };
        }
    }
    // SAFETY: BITMAPINFOHEADER + 32x32 BGRA pixels + 1bpp AND mask.
    // The API copies this buffer and returns an unshared icon.
    unsafe {
        CreateIconFromResourceEx(
            image.as_ptr().cast(),
            size_of_val(&image) as u32,
            1,
            0x30000,
            32,
            32,
            0,
        )
    }
}
fn data(h: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut n = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: h,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: CALLBACK,
        hIcon: icon,
        Anonymous: NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        },
        ..Default::default()
    };
    for (to, ch) in n.szTip.iter_mut().zip("Ghost A2".encode_utf16()) {
        *to = ch
    }
    n
}
const BLANK: *const u16 = w!("GhostA2_TransparentIcon");
const TRANSPARENT: *const u16 = w!("GhostA2_TransparentTray");

pub(super) fn apply_icon(h: HWND, on: bool) {
    // SAFETY: the form owns both icon handles. The title always uses the ghost.
    unsafe {
        if on && !GetPropW(h, BLANK).is_null() {
            SetPropW(h, TRANSPARENT, 1 as HANDLE);
        } else {
            RemovePropW(h, TRANSPARENT);
        }
    }
    restore(h);
}
pub(super) struct Tray(HWND, HICON);
impl Tray {
    pub fn install(h: HWND) -> Self {
        let icon = ghost_icon();
        // SAFETY: h is owned by this UI thread. The property and title bar
        // borrow the icon until Drop, including during Explorer restarts.
        unsafe {
            if !icon.is_null() && SetPropW(h, PROPERTY, icon) != 0 {
                SendMessageW(h, WM_SETICON, ICON_SMALL as usize, icon as isize);
                // A monochrome icon with AND=1, XOR=0 preserves every background pixel.
                let blank = CreateIcon(
                    GetModuleHandleW(null()),
                    32,
                    32,
                    1,
                    1,
                    [255; 128].as_ptr(),
                    [0; 128].as_ptr(),
                );
                if !blank.is_null() && SetPropW(h, BLANK, blank) == 0 {
                    DestroyIcon(blank);
                }
                apply_icon(h, keys::tray_icon(None).unwrap_or(false));
            }
        }
        Self(h, icon)
    }
}
pub(super) fn restore(h: HWND) {
    // SAFETY: only live tray owners have the icon property; Shell copies n.
    unsafe {
        let icon = GetPropW(
            h,
            if GetPropW(h, TRANSPARENT).is_null() {
                PROPERTY
            } else {
                BLANK
            },
        );
        if icon.is_null() || FindWindowW(w!("Shell_TrayWnd"), null()).is_null() {
            return;
        }
        let n = data(h, icon);
        if Shell_NotifyIconW(NIM_MODIFY, &n) != 0 || Shell_NotifyIconW(NIM_ADD, &n) != 0 {
            Shell_NotifyIconW(NIM_SETVERSION, &n);
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: remove the exact Shell registration and both references
        // before destroying our private icon. Missing Explorer is harmless.
        unsafe {
            if !RemovePropW(self.0, PROPERTY).is_null() {
                Shell_NotifyIconW(NIM_DELETE, &data(self.0, self.1));
                SendMessageW(self.0, WM_SETICON, ICON_SMALL as usize, 0);
            }
            RemovePropW(self.0, TRANSPARENT);
            let blank = RemovePropW(self.0, BLANK);
            if !blank.is_null() {
                DestroyIcon(blank);
            }
            if !self.1.is_null() {
                DestroyIcon(self.1);
            }
        }
    }
}

pub(super) fn callback(h: HWND, w: usize, l: isize) {
    let code = l as u16 as u32;
    if (l as u32 >> 16) != 1 || !matches!(code, NIN_SELECT | SELECT_KEY | WM_CONTEXTMENU) {
        return;
    }
    // SAFETY: queue the action outside Shell's callback; modal settings
    // take precedence over the disabled owner.
    unsafe {
        if IsWindowEnabled(h) == 0 {
            SetForegroundWindow(GetLastActivePopup(h));
        } else {
            PostMessageW(h, EVENT, w, code as isize);
        }
    }
}

pub(super) struct Session {
    pub can_fold: bool,
    pub automatic: bool,
    pub hidden: bool,
}
impl From<&Controller> for Session {
    fn from(c: &Controller) -> Self {
        Self {
            can_fold: c.can_fold,
            automatic: c.a.hover || c.holding(),
            hidden: c.a.hidden,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) enum Action {
    Open,
    Fold,
    ShowSource,
    Settings,
    Exit,
}

pub(super) fn action(m: &MSG, session: Option<Session>) -> Option<Action> {
    use Action::*;
    let h = m.hwnd;
    // SAFETY: caller supplies the UI's own form HWND. No controller borrow
    // spans the nested menu loop. Menu IDs are local to this invocation.
    unsafe {
        let fold = session.as_ref().is_some_and(|s| s.can_fold) && IsWindowVisible(h) != 0;
        let primary = if fold { Fold } else { Open };
        if m.lParam as u32 != WM_CONTEXTMENU {
            return Some(primary);
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return Some(Open);
        }
        let item = |id: usize, text: &str| {
            AppendMenuW(menu, MF_STRING, id, wide(text).as_ptr());
        };
        let exit = if let Some(s) = session {
            item(
                1,
                &if fold {
                    t!("fold_panel")
                } else {
                    t!("open_panel")
                },
            );
            if s.automatic {
                item(2, &t!("stop_all"))
            } else if s.hidden {
                item(2, &t!("show_source"))
            }
            t!("release_exit")
        } else {
            item(1, &t!("panel"));
            t!("exit")
        };
        item(3, &t!("settings_menu"));
        let transparent = !GetPropW(h, TRANSPARENT).is_null();
        let flags = if transparent {
            MF_CHECKED
        } else if GetPropW(h, BLANK).is_null() {
            MF_GRAYED
        } else {
            MF_STRING
        };
        AppendMenuW(menu, flags, 5, wide(&t!("transparent_tray")).as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        item(4, &exit);
        let mut p = POINT {
            x: m.wParam as i16 as i32,
            y: (m.wParam >> 16) as i16 as i32,
        };
        if p.x == -1 && p.y == -1 {
            GetCursorPos(&mut p);
        }
        SetForegroundWindow(h);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            p.x,
            p.y,
            0,
            h,
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(h, WM_NULL, 0, 0);
        match id {
            1 => Some(primary),
            2 => Some(ShowSource),
            3 => Some(Settings),
            4 => Some(Exit),
            5 => {
                match keys::tray_icon(Some(!transparent)) {
                    Ok(on) => apply_icon(h, on),
                    Err(e) => {
                        MessageBoxW(
                            h,
                            wide(&keys::detail(&e)).as_ptr(),
                            w!("Ghost A2"),
                            MB_ICONWARNING,
                        );
                    }
                }
                None
            }
            _ => None,
        }
    }
}
