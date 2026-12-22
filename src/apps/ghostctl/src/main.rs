use clap::{Parser, Subcommand};
use ghost_protocol::{WindowQuery, parse_hwnd};
use ghost_window::QueryError;
use std::io::{self, Write};
use std::process::ExitCode;

#[derive(Parser)]
#[command(version, about = "查询 Windows 桌面窗口与显示器")]
struct Cli {
    /// 输出 JSON 数组
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// 列出常规应用窗口，多个条件取交集
    Windows {
        /// 包含隐藏、无标题、工具窗口及 DWM 隐匿的顶层窗口
        #[arg(long)]
        all: bool,
        /// 精确匹配十进制或 0x 十六进制窗口句柄（包括隐藏窗口）
        #[arg(long,value_parser=parse_hwnd)]
        hwnd: Option<u64>,
        /// 精确匹配进程 ID
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
        pid: Option<u32>,
        /// 标题包含指定文字，不区分大小写
        #[arg(long,value_parser=clap::builder::NonEmptyStringValueParser::new())]
        title: Option<String>,
    },
    /// 列出物理像素范围、工作区与 DPI
    Monitors,
}

fn run(cli: Cli) -> Result<(), QueryError> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    write_rows(cli, &mut out)?;
    out.flush().map_err(output_error)
}

fn output_error(err: io::Error) -> QueryError {
    QueryError {
        operation: "stdout",
        code: err.raw_os_error().unwrap_or(0) as u32,
    }
}

fn write_json(out: &mut impl Write, rows: &impl serde::Serialize) -> Result<(), QueryError> {
    serde_json::to_writer(&mut *out, rows)
        .map_err(io::Error::other)
        .map_err(output_error)?;
    writeln!(out).map_err(output_error)
}

fn write_rows(cli: Cli, out: &mut impl Write) -> Result<(), QueryError> {
    match cli.command {
        Action::Windows {
            all,
            hwnd,
            pid,
            title,
        } => {
            let rows = ghost_window::windows(&WindowQuery {
                all,
                hwnd,
                pid,
                title,
            })?;
            if cli.json {
                return write_json(out, &rows);
            }
            writeln!(
                out,
                "{:<12} {:>7}  {:>4}  {:<20}  标题",
                "HWND", "PID", "DPI", "进程"
            )
            .map_err(output_error)?;
            for r in rows {
                let name = r
                    .process
                    .image
                    .as_deref()
                    .and_then(|s| s.rsplit('\\').next())
                    .unwrap_or("?");
                let title = r.title.replace(char::is_control, " ");
                writeln!(
                    out,
                    "{:<12} {:>7}  {:>4}  {:<20}  {}",
                    format!("{:#X}", r.hwnd),
                    r.process.pid,
                    r.monitor_dpi,
                    name,
                    title
                )
                .map_err(output_error)?;
            }
        }
        Action::Monitors => {
            let rows = ghost_window::monitors()?;
            if cli.json {
                return write_json(out, &rows);
            }
            for m in rows {
                let b = m.bounds;
                let w = m.work_area;
                writeln!(
                    out,
                    "{}{}  {} DPI ({:.0}%)  范围 [{},{} → {},{}]  工作区 [{},{} → {},{}]",
                    m.device,
                    if m.primary { " (主屏)" } else { "" },
                    m.dpi,
                    m.dpi as f64 * 100. / 96.,
                    b.left,
                    b.top,
                    b.right,
                    b.bottom,
                    w.left,
                    w.top,
                    w.right,
                    w.bottom
                )
                .map_err(output_error)?;
            }
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        if e.use_stderr() && std::env::args_os().any(|s| s == "--json") {
            eprintln!(
                "{}",
                serde_json::json!({"error":"invalid_arguments","message":e.to_string()})
            );
            std::process::exit(2)
        }
        e.exit()
    });
    let json = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if json {
                eprintln!(
                    "{}",
                    serde_json::json!({"error":"platform_error","detail":e})
                )
            } else {
                eprintln!("{} 失败，错误码 {}", e.operation, e.code)
            }
            ExitCode::FAILURE
        }
    }
}
