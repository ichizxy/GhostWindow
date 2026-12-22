//! 系统资源边界。裸句柄只在平台实现中解释，不跨 IPC 传递所有权。
#[derive(serde::Serialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformError {
    pub operation: &'static str,
    pub code: u32,
}

mod desktop;
pub use desktop::{Bounds, Monitor, monitors};
mod windows;
pub use windows::*;
mod parking;
mod preview;
pub use parking::{ParkingExit, ParkingLease, recover_parking, verify_tray_parent, watch_parking};
pub mod proxy;
pub mod tray_ui;
pub use preview::{
    PreviewAction, PreviewExit, PreviewInput, PreviewLoop, PreviewMode, PreviewWake, PreviewWindow,
};

impl PlatformError {
    fn last(operation: &'static str) -> Self {
        Self {
            operation,
            code: std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or_default() as u32,
        }
    }
}

fn wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&x| x == 0).unwrap_or(buf.len())])
}
