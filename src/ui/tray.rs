//! One notification icon owned by the current picker or toolbar, never by
//! the watchdog or a status query. Its lifetime ends before the form's.
use super::*;
use keys::TrayMode;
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

fn ghost_icon() -> HICON {
    // SAFETY: resource 1 in GhostA2.rc is an icon group. Without LR_SHARED
    // the result belongs to Tray, not to the executable's resource cache.
    unsafe {
        LoadImageW(
            GetModuleHandleW(null()),
            std::ptr::without_provenance(1), // MAKEINTRESOURCEW(1)
            IMAGE_ICON,
            32,
            32,
            0,
        )
    }
}
fn notification(h: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut n = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: h,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP | if icon.is_null() { 0 } else { NIF_ICON },
        uCallbackMessage: CALLBACK,
        hIcon: icon,
        Anonymous: NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        },
        ..Default::default()
    };
    for (to, ch) in n.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *to = ch
    }
    n
}
fn data(h: HWND, icon: HICON) -> NOTIFYICONDATAW {
    // SAFETY: only the manager installs the extra slot, and its own
    // status control is read on the UI thread without borrowing Group.
    let mut tip = "Ghost A2".to_owned();
    if unsafe { GetWindowLongPtrW(h, 0) } != 0 {
        let badge = manager::caption(unsafe { GetDlgItem(h, 70) });
        if !badge.is_empty() {
            tip.push_str(" · ");
            tip.push_str(&badge);
        }
    }
    notification(h, icon, &tip)
}

#[test]
fn transparent_slot_keeps_interaction_without_supplying_an_image() {
    let n = notification(null_mut(), null_mut(), "Ghost A2");
    assert_eq!(n.uFlags, NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP);
    assert!(n.hIcon.is_null());
    assert_eq!(n.uCallbackMessage, CALLBACK);
    assert_eq!(n.szTip[0], 'G' as u16);
}
const TRANSPARENT: *const u16 = w!("GhostA2_TransparentTray");
const HIDDEN: *const u16 = w!("GhostA2_HiddenTray");

pub(super) fn mode(h: HWND) -> TrayMode {
    // SAFETY: these scalar flags belong to the live tray owner.
    unsafe {
        if !GetPropW(h, HIDDEN).is_null() {
            TrayMode::Hidden
        } else if !GetPropW(h, TRANSPARENT).is_null() {
            TrayMode::Transparent
        } else {
            TrayMode::Normal
        }
    }
}
pub(super) fn apply_icon(h: HWND, next: TrayMode) {
    // SAFETY: the form owns the icon. The title always uses the ghost.
    unsafe {
        let previous = mode(h);
        RemovePropW(h, HIDDEN);
        RemovePropW(h, TRANSPARENT);
        match next {
            TrayMode::Transparent => {
                SetPropW(h, TRANSPARENT, 1 as HANDLE);
            }
            TrayMode::Hidden => {
                SetPropW(h, HIDDEN, 1 as HANDLE);
            }
            TrayMode::Normal => {}
        }
        // NIM_MODIFY alone cannot clear an old image or remove its slot.
        if previous != next && previous != TrayMode::Hidden && !GetPropW(h, PROPERTY).is_null() {
            Shell_NotifyIconW(NIM_DELETE, &data(h, null_mut()));
        }
    }
    restore(h);
}
pub(super) struct Tray(HWND, HICON);
impl Tray {
    pub fn install(h: HWND, can_reopen: bool) -> Self {
        let icon = ghost_icon();
        // SAFETY: h is owned by this UI thread. The property and title bar
        // borrow the icon until Drop, including during Explorer restarts.
        unsafe {
            if !icon.is_null() && SetPropW(h, PROPERTY, icon) != 0 {
                SendMessageW(h, WM_SETICON, ICON_SMALL as usize, icon as isize);
                let saved = keys::tray_icon(None).unwrap_or_default();
                // A busy hotkey at startup must not strand the user.
                let effective = if saved == TrayMode::Hidden && !can_reopen {
                    TrayMode::Normal
                } else {
                    saved
                };
                apply_icon(h, effective);
            }
        }
        Self(h, icon)
    }
}
pub(super) fn restore(h: HWND) {
    // SAFETY: only live tray owners have the icon property; Shell copies n.
    unsafe {
        let icon = GetPropW(h, PROPERTY);
        let mode = mode(h);
        if icon.is_null()
            || mode == TrayMode::Hidden
            || FindWindowW(w!("Shell_TrayWnd"), null()).is_null()
        {
            return;
        }
        let transparent = mode == TrayMode::Transparent;
        let n = data(h, if transparent { null_mut() } else { icon });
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
            RemovePropW(self.0, HIDDEN);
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
    Settings { hide: bool },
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
        let flags = if transparent { MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, flags, 5, wide(&t!("transparent_tray")).as_ptr());
        item(6, &t!("hide_tray_menu"));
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
            3 | 6 => Some(Settings { hide: id == 6 }),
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
