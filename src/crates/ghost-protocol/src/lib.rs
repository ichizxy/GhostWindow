//! 托盘与 CLI 共享的类型化命令。传输与 JSON 编码由后续 IPC 层实现。
pub use ghost_core::{Display, ProcessKey, SourceId, ViewConfig, ViewId};

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Attach {
        owner: ProcessKey,
        source: SourceId,
        config: ViewConfig,
    },
    Configure(ViewId, ViewConfig),
    Inspect(ViewId),
    Detach(ViewId),
    RestoreAll,
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub owner: ProcessKey,
    pub source: SourceId,
    pub view: ViewId,
    pub config: ViewConfig,
    pub display: Display,
    pub owns_suspend: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Error {
    Missing,
    Ambiguous,
    Unsupported,
    AccessDenied,
    RecoveryPending,
    InvalidRegion,
}

pub trait Handler {
    fn execute(&mut self, command: Command) -> Result<Option<Status>, Error>;
}

/// 多条件取交集。指定 HWND 时也查询隐藏窗口。
#[derive(Debug, Default)]
pub struct WindowQuery {
    pub all: bool,
    pub hwnd: Option<u64>,
    pub pid: Option<u32>,
    pub title: Option<String>,
}

/// 查询和预览共用同一套 HWND 输入约定。
pub fn parse_hwnd(s: &str) -> Result<u64, String> {
    let n = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => s.parse::<usize>(),
    };
    n.ok()
        .filter(|n| *n > 0)
        .map(|n| n as u64)
        .ok_or_else(|| "需要非零十进制或十六进制 HWND".into())
}

#[test]
fn hwnd_formats() {
    assert_eq!(parse_hwnd("0X2a"), Ok(42));
    assert_eq!(parse_hwnd("42"), Ok(42));
    for invalid in ["0", "0x", "-1", "0x10000000000000000"] {
        assert!(parse_hwnd(invalid).is_err())
    }
}
