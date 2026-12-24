#![windows_subsystem = "windows"]

mod cli;
mod controller;
mod guide;
mod i18n;
mod ipc;
mod keys;
mod profiles;
mod runtime;
mod session;
mod source;
mod ui;

rust_i18n::i18n!("locales");
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use source::Lease;
use std::ptr::null_mut;
use windows_sys::Win32::{
    System::Com::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

type Res<T = ()> = Result<T, String>;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
fn check(ok: bool, msg: &str) -> Res {
    if ok { Ok(()) } else { Err(msg.to_owned()) }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn message(err: &str) -> String {
    match err {
        "freeze_unknown" => t!("freeze_unknown").into_owned(),
        "busy" => match Lease::load().and_then(|a| ipc::active(&a)) {
            Ok(map) => {
                let toolbar = if map["toolbar"].is_empty() {
                    String::new()
                } else {
                    t!("busy_toolbar", key = &map["toolbar"]).into_owned()
                };
                t!("busy_keys", release = &map["release"], toolbar = toolbar).into_owned()
            }
            Err(_) => t!("busy").into_owned(),
        },
        "normal_required" => t!("normal_required").into_owned(),
        "elevation_required" => t!("admin_required").into_owned(),
        "permission" => t!("permission").into_owned(),
        "layout" if !source::pending() => t!("layout_changed").into_owned(),
        _ if err.starts_with('{') => t!("edit_keys", details = keys::detail(err)).into_owned(),
        _ if source::pending() => t!("stopped_pending", error = err).into_owned(),
        _ => t!("stopped", error = err).into_owned(),
    }
}
fn run(args: &[String]) -> Res<Option<Value>> {
    // SAFETY: set process DPI before creating any windows; balance COM on the same thread.
    unsafe {
        check(
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0,
            "dpi",
        )?;
        check(
            CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) >= 0,
            "com",
        )?;
    }
    let out = cli::dispatch(args);
    // SAFETY: all COM objects from dispatch have been dropped.
    unsafe { CoUninitialize() }
    out
}
fn main() -> std::process::ExitCode {
    i18n::init();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|s| matches!(s.as_str(), "-h" | "--help"))
    {
        return guide::help(&args[1..]);
    }
    match run(&args) {
        Ok(Some(value)) => {
            if guide::output(&value.to_string()).is_err() {
                return std::process::ExitCode::FAILURE;
            }
        }
        Ok(None) => (),
        Err(err) => {
            let mut obj = keys::issue(&err);
            obj["pending"] = json!(source::pending());
            if !args.is_empty()
                && !matches!(args[0].as_str(), "--restarted" | "--guard" | "--panel")
            {
                let _ = guide::output(&obj.to_string());
            } else {
                println!("{obj}");
            }
            if args.is_empty() || args == ["--restarted"] {
                // SAFETY: independent modal diagnostic, strings live until dismissed.
                unsafe {
                    MessageBoxW(
                        null_mut(),
                        wide(&message(&err)).as_ptr(),
                        wide("Ghost A2").as_ptr(),
                        MB_ICONERROR,
                    );
                }
            }
            return std::process::ExitCode::FAILURE;
        }
    }
    std::process::ExitCode::SUCCESS
}
