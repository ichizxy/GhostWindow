//! Stable scalar command protocol shared by the toolbar, CLI and recovery guard.
use crate::{
    Res, check, keys,
    runtime::dir,
    source::{self, Lease},
};
use windows_sys::{
    Win32::{Foundation::*, UI::WindowsAndMessaging::*},
    core::w,
};
pub mod panel;

pub const TOOLBAR_PROPERTY: *const u16 = w!("GhostA2_Toolbar");
pub const BASE: u32 = 0x8420;
pub const HOVER: u32 = 1;
pub const TASKBAR: u32 = 2;
pub const SHOW: u32 = 3;
pub const PIN: u32 = 4;
pub const MOVE: u32 = 5;
pub const TOOLBAR: u32 = 6;
pub const KEY: u32 = 7;
pub const HOLDING: u32 = 8;
pub const RESCUE: u32 = 9;
pub const HOLD: u32 = 10;
pub const GET_RULE: u32 = 11;
pub const SET_RULE: u32 = 12;
pub const RELEASE: u32 = 13;
pub fn property(token: i64) -> Vec<u16> {
    crate::wide(&format!("GhostA2_Panel_{token}"))
}
pub fn rule(a: &Lease) -> Res<keys::Preferences> {
    check(a.managed, "not_managed")?;
    let h = endpoint(a)?;
    let rule = keys::Preferences::unpack(send(h, a.token, GET_RULE, 0, 250)? as isize)?;
    rule.with_options(send(h, a.token, GET_RULE, 1, 250)? as u32)
}

// Panel tokens are positive 31-bit generations. The upper 32 bits carry
// options in the same synchronous transaction as the original rule fields.
pub fn set_rule(a: &Lease, rule: &keys::Preferences) -> Res {
    let value = rule.packed()?;
    let w = a.token | ((rule.options() as i64) << 32);
    result(send(endpoint(a)?, w, SET_RULE, value, 4000)?)
}

pub fn publish(hwnd: HWND, token: i64) -> Res {
    // SAFETY: hwnd is our UI window. The generation is an integer, not a pointer.
    check(
        unsafe { SetPropW(hwnd, TOOLBAR_PROPERTY, token as HANDLE) } != 0,
        "toolbar_identity",
    )?;
    source::persist(&format!("{token}.bar"), &(hwnd as i64).to_le_bytes())
}

fn endpoint(a: &Lease) -> Res<HWND> {
    let bytes =
        std::fs::read(dir().join(format!("{}.bar", a.token))).map_err(|_| "toolbar_identity")?;
    let h = i64::from_le_bytes(bytes.try_into().map_err(|_| "toolbar_identity")?) as HWND;
    // SAFETY: query an untrusted handle using USER32 before any command.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        check(pid == a.owner && source::owner_ok(a), "owner")?;
        let prop = property(a.token);
        check(
            GetPropW(
                h,
                if a.managed {
                    prop.as_ptr()
                } else {
                    TOOLBAR_PROPERTY
                },
            ) as i64
                == a.token,
            "toolbar_identity",
        )?;
    }
    Ok(h)
}
fn send(h: HWND, token: i64, id: u32, value: isize, ms: u32) -> Res<usize> {
    let mut reply = 0;
    // SAFETY: command arguments are scalars; the output pointer lives through the call.
    let sent = unsafe {
        SendMessageTimeoutW(
            h,
            BASE + id,
            token as usize,
            value,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            ms,
            &mut reply,
        )
    };
    check(sent != 0 && reply != 0, "command")?;
    Ok(reply)
}
pub fn request(a: &Lease, id: u32, value: isize) -> Res {
    let reply = send(endpoint(a)?, a.token, id, value, 4000)?;
    result(reply)
}
fn result(reply: usize) -> Res {
    check(reply != 2, "toolbar_hotkey_unavailable")?;
    check(reply != 3, "hold_not_configured")?;
    check(reply != 4, "maximized")?;
    check(reply != 5, "rule_conflict")?;
    check(reply != 6, "select_first")?;
    check(reply != 7, "restore_failed")?;
    check(reply != 8, "switcher_hidden")?;
    check(reply == 1, "command")
}
pub fn active(a: &Lease) -> Res<keys::Map> {
    bindings(endpoint(a)?, a.token)
}
fn bindings(h: HWND, token: i64) -> Res<keys::Map> {
    let mut map = keys::Map::new();
    for (i, name) in keys::NAMES.iter().enumerate() {
        let id = send(h, token, KEY, i as isize, 250)? - 1;
        map.insert(name.to_string(), keys::format(id as i32));
    }
    let hold = send(h, token, KEY, keys::NAMES.len() as isize, 250)? - 1;
    if hold != 0 {
        map.insert(keys::HOLD.into(), keys::format(hold as i32));
    }
    Ok(map)
}
pub fn snapshot(a: &Lease, state: &mut serde_json::Value, brief: bool) {
    let bar = endpoint(a).ok();
    // SAFETY: read-only visibility query for this snapshot only.
    state["toolbar"] = serde_json::json!(bar.map(|h| unsafe { IsWindowVisible(h) != 0 }));
    state["hold"] = serde_json::json!(
        bar.and_then(|h| send(h, a.token, HOLDING, 0, 250).ok())
            .map(|v| v == 2)
    );
    if !brief {
        state["activeKeys"] = serde_json::json!(bar.and_then(|h| bindings(h, a.token).ok()));
        state["tray"] = serde_json::json!(bar.map(tray_visible));
    }
}
fn tray_visible(h: HWND) -> bool {
    use windows_sys::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: h,
        uID: 1,
        ..Default::default()
    };
    // SAFETY: read-only Shell query of our verified endpoint.
    unsafe { Shell_NotifyIconGetRect(&id, &mut RECT::default()) >= 0 }
}
