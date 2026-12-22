//! 源窗口停放记录与浮窗显隐分开管理。
use ghost_core::{ProcessKey, SourceId, ViewConfig, ViewId};
use ghost_win32::PlatformError;

pub trait WindowHost {
    type Snapshot;
    fn park(
        &mut self,
        owner: ProcessKey,
        source: SourceId,
    ) -> Result<Self::Snapshot, PlatformError>;
    fn restore(&mut self, snapshot: &Self::Snapshot) -> Result<(), PlatformError>;
    fn show(&mut self, id: ViewId, config: &ViewConfig) -> Result<(), PlatformError>;
    fn hide(&mut self, id: ViewId) -> Result<(), PlatformError>;
    fn destroy(&mut self, id: ViewId);
}

use ghost_protocol::WindowQuery;
pub use ghost_win32::{Monitor, PlatformError as QueryError, WindowSnapshot, monitors, snapshot};
pub use ghost_win32::{ParkingExit, recover_parking, watch_parking};
pub use ghost_win32::{
    PreviewAction, PreviewExit, PreviewInput, PreviewLoop, PreviewMode, PreviewWindow,
};

mod preview;
pub use preview::{
    PreviewLayout, create_composed_view, create_preview, create_view, preview_config,
};
mod crop;
pub use crop::{CropDraft, CropEditor};

/// 与捕获一样按源持有；关闭末视图时在结束代理输入之后显式 finish。
pub struct SourceParking(ghost_win32::ParkingLease);

impl SourceParking {
    pub fn start(original: &WindowSnapshot, source: SourceId) -> Result<Self, QueryError> {
        Self::start_notified(original, source, || {})
    }

    /// 在看护已退出并交还结果后通知，不在后台线程改变主会话。
    pub fn start_notified(
        original: &WindowSnapshot,
        source: SourceId,
        finished: impl FnOnce() + Send + 'static,
    ) -> Result<Self, QueryError> {
        if original.hwnd != source.hwnd || source.generation == 0 || identity(original).is_none() {
            return Err(QueryError {
                operation: "parking.identity",
                code: 87,
            });
        }
        ghost_win32::ParkingLease::start_notified(original, source.generation, finished).map(Self)
    }

    pub fn watchdog_pid(&self) -> u32 {
        self.0.watchdog_pid()
    }

    pub fn bind_proxy(&self, source: &ghost_win32::proxy::Source) {
        source.bind_parking(&self.0);
    }

    pub fn finish(self) -> Result<ParkingExit, QueryError> {
        self.0.finish()
    }
}

pub fn windows(q: &WindowQuery) -> Result<Vec<WindowSnapshot>, PlatformError> {
    let needle = q.title.as_ref().map(|s| s.to_lowercase());
    ghost_win32::enumerate(q.hwnd, !q.all && q.hwnd.is_none(), |_, pid, title| {
        q.pid.is_none_or(|v| v == pid)
            && needle
                .as_ref()
                .is_none_or(|v| title.to_lowercase().contains(v))
    })
}

pub fn identity(s: &WindowSnapshot) -> Option<ProcessKey> {
    Some(ProcessKey {
        pid: s.process.pid,
        created_at: s.process.created_at?,
    })
}

/// 接管前重新采样；身份不明或 PID 已复用均拒绝。
pub fn checked_snapshot(
    hwnd: u64,
    expected: ProcessKey,
) -> Result<WindowSnapshot, ghost_protocol::Error> {
    use ghost_protocol::Error;
    let s = snapshot(hwnd).map_err(|e| match e.code {
        5 => Error::AccessDenied,
        1400 => Error::Missing,
        _ => Error::Unsupported,
    })?;
    match identity(&s) {
        Some(key) if key == expected => Ok(s),
        Some(_) => Err(Error::Missing),
        None => Err(Error::AccessDenied),
    }
}
