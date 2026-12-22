use clap::{Parser, Subcommand};
use ghost_core::Rect;
use ghost_protocol::parse_hwnd;
use ghost_window::QueryError;
use serde_json::json;
use std::{
    io::{self, Write},
    process::ExitCode,
};

mod managed;
mod parking;
mod preview;

#[derive(Parser)]
#[command(version, about = "幽灵窗口")]
struct Cli {
    /// 退出时输出 JSON 结果
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// 置顶预览；拖动移动，边角缩放，右键菜单，Ctrl+N 复制视图，G 切换移出隐藏，C 框选，R 整窗，Esc 取消或关闭
    Preview {
        /// 可见源窗口的十进制或 0x 十六进制句柄
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: u64,
        // 仅供同目录托盘子进程使用；同时核验标准输入管道的创建进程。
        #[arg(long, hide = true, requires = "json", value_parser = parse_binding)]
        tray_source: Option<ghost::Binding>,
        /// always 常显；ghost 移入显示、移出隐藏，按 G 单独切换
        #[arg(long, value_enum, default_value = "always")]
        mode: preview::Visibility,
        /// 代理输入（F8 切换）；Shift+拖动移动，Shift+右键菜单，F6 框选，F7 整窗，F9 显隐模式
        #[arg(long)]
        input: bool,
        /// 首帧后透明停放原窗口并隐藏任务栏按钮；关闭最后一个浮窗还原
        #[arg(long)]
        park: bool,
        /// auto 优先 DirectComposition，初始化失败时回退到普通 HWND
        #[arg(long, value_enum, default_value = "auto")]
        renderer: preview::Renderer,
        /// 源纹理物理像素，左上角为 (0,0)，不含右下边界
        #[arg(long, value_name = "x,y,width,height", value_parser = parse_crop, allow_hyphen_values = true, conflicts_with = "select")]
        crop: Option<Rect>,
        /// 启动后在完整画面上拖动框选，松开应用
        #[arg(long)]
        select: bool,
        /// 每个 --view 新增一个独立视图，同一源只捕获一次
        #[arg(long, value_name = "full|select|x,y,width,height", value_parser = parse_view, allow_hyphen_values = true, conflicts_with_all = ["crop", "select"])]
        view: Vec<preview::ViewSpec>,
    },
}

fn parse_binding(s: &str) -> Result<ghost::Binding, &'static str> {
    serde_json::from_str(s).map_err(|_| "无效的托盘会话")
}

fn parse_view(s: &str) -> Result<preview::ViewSpec, &'static str> {
    use preview::ViewSpec::*;
    match s {
        "full" => Ok(Full),
        "select" => Ok(Select),
        _ => parse_crop(s)
            .map(Crop)
            .map_err(|_| "需要 full、select 或 x,y,width,height（宽高必须大于零）"),
    }
}

fn parse_crop(s: &str) -> Result<Rect, &'static str> {
    const USAGE: &str = "需要 x,y,width,height 四个十进制整数，宽高必须大于零";
    let mut fields = s.split(',');
    let rect = Rect {
        x: fields.next().ok_or(USAGE)?.parse().map_err(|_| USAGE)?,
        y: fields.next().ok_or(USAGE)?.parse().map_err(|_| USAGE)?,
        width: fields.next().ok_or(USAGE)?.parse().map_err(|_| USAGE)?,
        height: fields.next().ok_or(USAGE)?.parse().map_err(|_| USAGE)?,
    };
    fields.next().is_none().then_some(rect).ok_or(USAGE)
}

#[derive(Debug)]
struct Failure {
    kind: &'static str,
    message: &'static str,
    detail: Option<QueryError>,
    parking: Option<parking::Report>,
}

impl Failure {
    fn new(kind: &'static str, message: &'static str) -> Self {
        Self {
            kind,
            message,
            detail: None,
            parking: None,
        }
    }

    fn json(&self, park_requested: bool) -> serde_json::Value {
        let mut error = json!({"error": self.kind, "message": self.message, "detail": self.detail});
        // 受管浮窗可能在启动后才停放；以实际交还结果为准。
        if let Some(report) = self
            .parking
            .as_ref()
            .filter(|r| !matches!(r, parking::Report::Off))
        {
            error["parking"] = report.json();
        } else if park_requested {
            error["parking"] = parking::Report::NotApplied.json();
        }
        error
    }
}

impl From<QueryError> for Failure {
    fn from(e: QueryError) -> Self {
        let mut failure = match e.code {
            5 | 0x80070005 => Self::new("access_denied", "没有访问目标的权限"),
            1400 | 0x80070578 => Self::new("missing", "窗口已失效"),
            _ => Self::new("platform_error", "Windows 操作失败"),
        };
        failure.detail = Some(e);
        failure
    }
}

fn run(cli: Cli) -> Result<(), Failure> {
    let Action::Preview {
        hwnd,
        tray_source,
        renderer,
        mode,
        input,
        park,
        crop,
        select,
        mut view,
    } = cli.command;
    if view.is_empty() {
        use preview::ViewSpec::*;
        view.push(if select {
            Select
        } else {
            crop.map_or(Full, Crop)
        });
    }
    let managed = tray_source.is_some();
    let options = preview::Options {
        tray_source,
        renderer,
        mode,
        input,
        park,
        json: cli.json,
    };
    let report = preview::run(hwnd, &view, options)?;
    let out = io::stdout();
    let result = if cli.json {
        writeln!(out.lock(), "{}", report.json())
    } else {
        let reason = if report.source_closed {
            "源窗口已关闭"
        } else {
            "预览已关闭"
        };
        writeln!(
            out.lock(),
            "{reason}，共呈现 {} 帧{}",
            report.presented_frames,
            report.parking.summary()
        )
    };
    delivered(result, managed, report.parking)
}

fn delivered(
    result: io::Result<()>,
    managed: bool,
    parking: parking::Report,
) -> Result<(), Failure> {
    // 此时已成功交还租约。托盘异常退出导致读端消失，不改变受管预览的清理结果。
    if managed
        && result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
    {
        return Ok(());
    }
    result.map_err(|e| {
        let mut failure = Failure::from(QueryError {
            operation: "stdout",
            code: e.raw_os_error().unwrap_or(0) as u32,
        });
        failure.parking = Some(parking);
        failure
    })
}

fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        if e.use_stderr() && std::env::args_os().any(|s| s == "--json") {
            let _ = writeln!(
                io::stderr().lock(),
                "{}",
                json!({"error":"invalid_arguments","message": e.to_string()})
            );
            std::process::exit(2)
        }
        e.exit()
    });
    let json = cli.json;
    let park = matches!(cli.command, Action::Preview { park: true, .. });
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // 托盘退出后两个输出端都可能断开；诊断写入失败不能把真实故障改成 panic。
            let mut stderr = io::stderr().lock();
            if json {
                let _ = writeln!(stderr, "{}", e.json(park));
            } else if let Some(detail) = e.detail {
                let _ = writeln!(
                    stderr,
                    "{}：{} ({:#X})",
                    e.message, detail.operation, detail.code
                );
            } else {
                let _ = writeln!(stderr, "{}", e.message);
            }
            ExitCode::FAILURE
        }
    }
}

#[test]
fn only_an_orphaned_managed_preview_can_discard_its_final_report() {
    let (reader, mut writer) = io::pipe().unwrap();
    drop(reader);
    let write = |writer: &mut io::PipeWriter, managed| {
        delivered(writeln!(writer, "report"), managed, parking::Report::Off)
    };
    write(&mut writer, true).unwrap();
    let ordinary = write(&mut writer, false).unwrap_err();
    assert_eq!(ordinary.detail.unwrap().operation, "stdout");
    assert!(ordinary.json(false).get("parking").is_none());
    assert!(
        delivered(
            Err(io::ErrorKind::PermissionDenied.into()),
            true,
            parking::Report::Off
        )
        .is_err()
    );
}

#[test]
fn failure_after_a_late_lease_keeps_the_restore_result_even_without_a_startup_flag() {
    let mut failure = Failure::new("restore_failed", "未确认");
    failure.parking = Some(parking::Report::Applied {
        pid: 123,
        at: 4,
        exit: None,
    });
    let data = failure.json(false);
    assert_eq!(data["parking"]["watchdog_pid"], 123);
    assert_eq!(data["parking"]["outcome"], "restore_failed");
    assert_eq!(
        data["parking"]["recovery_command"],
        "ghost-watchdog --recover"
    );
    assert_eq!(
        Failure::new("missing", "已关闭").json(true)["parking"]["applied"],
        false
    );
}

#[test]
fn preview_requires_a_valid_hwnd_and_accepts_global_json() {
    let cli = Cli::try_parse_from(["ghost", "preview", "--hwnd", "0x2a", "--json"]).unwrap();
    assert!(cli.json);
    assert!(matches!(
        cli.command,
        Action::Preview {
            hwnd: 42,
            renderer: preview::Renderer::Auto,
            mode: preview::Visibility::Always,
            crop: None,
            select: false,
            input: false,
            park: false,
            ..
        }
    ));
    for args in [
        vec!["ghost", "preview"],
        vec!["ghost", "preview", "--hwnd", "0"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[test]
fn tray_identity_requires_json_and_the_complete_selection() {
    let valid =
        r#"{"id":1,"hwnd":42,"pid":99,"created_at":123456789012345678,"thread":13,"class":"测试"}"#;
    let args = ["ghost", "preview", "--hwnd", "42", "--tray-source", valid];
    assert!(Cli::try_parse_from(args).is_err());
    assert!(
        Cli::try_parse_from([
            "ghost",
            "preview",
            "--hwnd",
            "42",
            "--json",
            "--tray-source",
            "{}"
        ])
        .is_err()
    );
    let Action::Preview { tray_source, .. } =
        Cli::try_parse_from(args.into_iter().chain(["--json"]))
            .unwrap()
            .command;
    let binding = tray_source.unwrap();
    assert_eq!(binding.created_at, 123456789012345678);
    assert_eq!(serde_json::to_string(&binding).unwrap(), valid);
}

#[test]
fn park_is_explicit_and_independent_of_input_and_visibility() {
    let args = ["ghost", "preview", "--hwnd", "42", "--park"];
    let Action::Preview {
        park, input, mode, ..
    } = Cli::try_parse_from(args).unwrap().command;
    assert!(park && !input);
    assert_eq!(mode, preview::Visibility::Always);
    assert!(Cli::try_parse_from(args.into_iter().chain(["false"])).is_err());
    let Action::Preview {
        park, input, mode, ..
    } = Cli::try_parse_from(args.into_iter().chain([
        "--input", "--mode", "ghost", "--view", "full", "--view", "select",
    ]))
    .unwrap()
    .command;
    assert!(park && input);
    assert_eq!(mode, preview::Visibility::Ghost);
}

#[test]
fn input_is_an_explicit_boolean_switch() {
    let args = ["ghost", "preview", "--hwnd", "42", "--input"];
    let Action::Preview { input, .. } = Cli::try_parse_from(args).unwrap().command;
    assert!(input);
    assert!(Cli::try_parse_from(args.into_iter().chain(["false"])).is_err());
}

#[test]
fn visibility_excludes_process_control_modes() {
    use preview::Visibility::*;
    let parse = |value| {
        Cli::try_parse_from([
            "ghost", "preview", "--hwnd", "42", "--mode", value, "--view", "full", "--view",
            "select",
        ])
    };
    for (name, expected) in [("always", Always), ("ghost", Ghost)] {
        let Action::Preview { mode, .. } = parse(name).unwrap().command;
        assert_eq!(mode, expected);
    }
    for name in ["freeze", "still", "unknown"] {
        assert!(parse(name).is_err());
    }
}

#[test]
fn renderer_accepts_exactly_the_supported_paths() {
    use preview::Renderer::*;
    let parse =
        |value| Cli::try_parse_from(["ghost", "preview", "--hwnd", "42", "--renderer", value]);
    for (name, expected) in [("auto", Auto), ("hwnd", Hwnd), ("dcomp", Dcomp)] {
        let Action::Preview { renderer, .. } = parse(name).unwrap().command;
        assert_eq!(renderer, expected);
    }
    assert!(parse("unknown").is_err());
}

#[test]
fn views_preserve_order_and_exclude_legacy_options() {
    use preview::ViewSpec::*;
    let args = ["ghost", "preview", "--hwnd", "42"];
    let parse = |extra: &[&str]| Cli::try_parse_from(args.iter().chain(extra));
    let Action::Preview { view, .. } = parse(&[
        "--view", "select", "--view", "full", "--view", "-1,2,3,4", "--json",
    ])
    .unwrap()
    .command;
    assert_eq!(view, [Select, Full, Crop(Rect::new(-1, 2, 3, 4).unwrap())]);
    for extra in [
        &["--view", "full", "--select"][..],
        &["--crop", "1,1,2,2", "--view", "select"],
        &["--view", "unknown"],
        &["--view", "1,2,0,4"],
    ] {
        assert!(parse(extra).is_err());
    }
}

#[test]
fn crop_syntax_and_selection_are_distinct_from_bounds_validation() {
    let args = ["ghost", "preview", "--hwnd", "42"];
    let parse = |extra: &[&str]| Cli::try_parse_from(args.iter().chain(extra));
    for bad in [
        "0,0,0,4",
        "0,2,3",
        "0,0,4,3,",
        "a,0,1,1",
        "1,2,3,-4",
        "0,0,4294967296,1",
    ] {
        assert!(parse(&["--crop", bad]).is_err());
    }
    assert!(parse(&["--crop", "1,1,2,2", "--select"]).is_err());
    assert!(parse(&["--select", "--json"]).is_ok());
    let Action::Preview { crop, .. } = parse(&["--crop", "-1,0,1,2"]).unwrap().command;
    assert_eq!(crop, Rect::new(-1, 0, 1, 2));
}
