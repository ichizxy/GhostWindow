//! The human and machine-readable help share one command inventory.
use rust_i18n::t;
use serde::Serialize;
use serde_json::json;
use std::{io::Write, process::ExitCode};

#[derive(Serialize)]
struct Command {
    usage: &'static str,
    description: std::borrow::Cow<'static, str>,
    blocking: bool,
}
fn cmd(usage: &'static str, description: std::borrow::Cow<'static, str>) -> Command {
    Command {
        usage,
        description,
        blocking: false,
    }
}
fn commands() -> [Command; 23] {
    let state = crate::source::freeze::Method::State.supported();
    [
        cmd("--help | -h [--json]", t!("help_usage")),
        cmd("--windows [PID]", t!("help_windows")),
        cmd("--add ID", t!("help_add")),
        cmd(
            "--add ID --crop X Y W H [--assume-rect [--default-frame]]",
            t!("help_crop"),
        ),
        cmd("--sessions [--titles]", t!("help_sessions")),
        cmd("--status [TOKEN | --brief]", t!("help_status")),
        cmd(
            "--rule TOKEN [mode=hover|hold] [revealMs=N] [hoverMs=N] [hold=KEY] [holdMs=N] [marginPx=N] [opacity=N] [strategy=native|alpha] [latch=on|off] [hideSwitcher=on|off]",
            t!("help_rule"),
        ),
        cmd(
            "--set TOKEN show|hover|hold|pin|taskbar|toolbar on|off",
            t!("help_set"),
        ),
        cmd("--move TOKEN X Y", t!("help_move")),
        cmd("--release TOKEN", t!("help_release")),
        cmd("--settings [default | KEY=VALUE ...]", t!("help_settings")),
        cmd("--keys [default | ACTION=KEY ...]", t!("help_keys")),
        cmd("--language [LOCALE]", t!("help_language")),
        cmd("--tray-icon [normal|transparent]", t!("help_tray_icon")),
        cmd("--profiles", t!("help_profiles")),
        cmd(
            "--profile EXE_PATH remove | --profile EXE_PATH [auto=on|off] [KEY=VALUE ...]",
            t!("help_profile"),
        ),
        cmd("--recover", t!("help_recover")),
        cmd(
            if state {
                "--freeze state ID | --freeze job EXE | --freeze direct ID"
            } else {
                "--freeze direct ID | --freeze job EXE"
            },
            t!("help_freeze"),
        ),
        cmd("--freeze-status", t!("help_freeze_status")),
        Command {
            blocking: true,
            ..cmd(
                if state {
                    "--freeze state ID --review | --freeze job EXE --review | --freeze direct ID --review"
                } else {
                    "--freeze direct ID --review | --freeze job EXE --review"
                },
                t!("help_freeze_review"),
            )
        },
        Command {
            blocking: true,
            ..cmd("--manage PID HWND [PID HWND ...]", t!("help_manage"))
        },
        Command {
            blocking: true,
            ..cmd("--whole PID HWND", t!("help_whole"))
        },
        Command {
            blocking: true,
            ..cmd(
                "--attach PID HWND X Y W H [--assume-rect [--default-frame]]",
                t!("help_attach"),
            )
        },
    ]
}
const EXAMPLES: &[&str] = &[
    "--windows",
    "--add ID",
    "--rule TOKEN mode=hover hoverMs=300",
    "--set TOKEN hover on",
    "--status TOKEN",
    "--release TOKEN",
];
fn notes() -> [std::borrow::Cow<'static, str>; 5] {
    [
        t!("note_identity"),
        t!("note_titles"),
        t!("note_hold"),
        t!("note_crop"),
        t!("note_json"),
    ]
}
fn text() -> String {
    use std::fmt::Write;
    let mut out = t!("help_title", version = env!("CARGO_PKG_VERSION")).into_owned();
    for (i, c) in commands().iter().enumerate() {
        match i {
            0 => out.push_str(&t!("help_find")),
            4 => out.push_str(&t!("help_control")),
            10 => out.push_str(&t!("help_config")),
            19 => out.push_str(&t!("help_blocking")),
            _ => (),
        }
        let _ = writeln!(out, "  {}\n      {}", c.usage, c.description);
    }
    out.push_str(&t!("help_example"));
    for example in EXAMPLES {
        let _ = writeln!(out, "  GhostA2.exe {example}");
    }
    out.push('\n');
    out.push_str(&notes().join("\n"));
    out
}
pub fn help(args: &[String]) -> ExitCode {
    let (out, code) = match args {
        [] => (text(), ExitCode::SUCCESS),
        [s] if s == "--json" => (
            json!({
                "program": "GhostA2.exe",
                "version": env!("CARGO_PKG_VERSION"),
                "commands": commands(),
                "examples": EXAMPLES,
                "notes": notes(),
                "exitCodes": {"success": 0, "error": 1}
            })
            .to_string(),
            ExitCode::SUCCESS,
        ),
        _ => (
            json!({"error":"usage","usage":"GhostA2.exe --help [--json]"}).to_string(),
            ExitCode::FAILURE,
        ),
    };
    if output(&out).is_ok() {
        code
    } else {
        ExitCode::FAILURE
    }
}
pub fn output(s: &str) -> std::io::Result<()> {
    use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE, System::Console::*};
    // SAFETY: GUI subsystem executables may not inherit a console. Never
    // replace a caller's pipe or redirected file with the parent's console.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(h, &mut mode) != 0 {
            let buf = format!("{s}\n")
                .replace('\n', "\r\n")
                .encode_utf16()
                .collect::<Vec<_>>();
            let mut n = 0;
            if WriteConsoleW(
                h,
                buf.as_ptr().cast(),
                buf.len() as u32,
                &mut n,
                std::ptr::null(),
            ) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }
    }
    writeln!(std::io::stdout().lock(), "{s}")
}
