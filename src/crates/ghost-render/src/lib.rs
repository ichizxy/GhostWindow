//! 每个视图独立裁剪；同源视图借用同一帧。
use ghost_capture::Capture;
use ghost_core::{ViewConfig, ViewId};
use ghost_win32::PlatformError;

mod d3d;
pub use d3d::{SharedFrame, SwapChain};

pub trait Renderer<C: Capture> {
    fn present(
        &mut self,
        id: ViewId,
        config: &ViewConfig,
        frame: &C::Frame,
    ) -> Result<(), PlatformError>;
    fn cache_last(&mut self, id: ViewId) -> Result<(), PlatformError>;
    fn present_cached(&mut self, id: ViewId) -> Result<(), PlatformError>;
    fn remove(&mut self, id: ViewId);
}
