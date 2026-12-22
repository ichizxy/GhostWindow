//! 即使真实窗口已隐藏，也使用虚拟桌面坐标命中。
use ghost_core::Rect;

pub fn contains(rect: Rect, x: i32, y: i32) -> bool {
    x >= rect.x
        && y >= rect.y
        && x.abs_diff(rect.x) < rect.width.get()
        && y.abs_diff(rect.y) < rect.height.get()
}
