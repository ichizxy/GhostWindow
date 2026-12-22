use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    match (args.next().as_deref().and_then(|s| s.to_str()), args.next()) {
        (Some("--watch"), None) => {
            if ghost_window::watch_parking() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        (Some("--recover"), None) => match ghost_window::recover_parking() {
            Ok(count) => {
                println!("已处理停放记录：{count}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("恢复未完成：{} ({:#X})，请稍后重试", e.operation, e.code);
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("用法：ghost-watchdog --recover");
            ExitCode::FAILURE
        }
    }
}
