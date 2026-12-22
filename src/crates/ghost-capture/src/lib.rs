//! 每个源窗口一个捕获会话。帧只在回调期间借用，缓存由渲染器持有。
use ghost_core::SourceId;
use ghost_win32::PlatformError;

mod wgc;
pub use wgc::{Device, Frame, Notification, Session};

pub trait Capture {
    type Frame;
    type Session;
    fn start(
        &mut self,
        source: SourceId,
        on_frame: impl FnMut(&Self::Frame) + Send + 'static,
    ) -> Result<Self::Session, PlatformError>;
    fn stop(&mut self, session: Self::Session);
}
