use crate::{PreviewLoop, PreviewWindow, WindowSnapshot, monitors};
use ghost_core::{Mode, Rect, ViewConfig};
use ghost_win32::{Bounds, PlatformError};

pub fn preview_config(source: &WindowSnapshot) -> Result<ViewConfig, PlatformError> {
    Ok(PreviewLayout::new(source)?.next(&[]))
}

pub struct PreviewLayout {
    source: Bounds,
    work: Bounds,
    dpi: u32,
}

impl PreviewLayout {
    pub fn new(source: &WindowSnapshot) -> Result<Self, PlatformError> {
        let screen = monitors()?
            .into_iter()
            .find(|m| m.device == source.monitor)
            .ok_or(PlatformError {
                operation: "MonitorFromWindow",
                code: 1168,
            })?;
        Ok(Self {
            source: source.frame.unwrap_or(source.bounds),
            work: screen.work_area,
            dpi: screen.dpi,
        })
    }

    /// 保留单窗起点，优先沿屏幕边缘放置；不移动用户已经调整过的视图。
    pub fn next(&self, occupied: &[Bounds]) -> ViewConfig {
        let (work, dpi) = (self.work, self.dpi);
        let mut bounds = placement(self.source, work, dpi);
        let margin = (dpi / 6) as i32;
        let axis = |start: i32, low: i32, high: i32, length: u32| {
            let step = length as i32 + margin;
            let count = ((high - low - margin) / step).max(1);
            let direction = if start == low + margin { 1 } else { -1 };
            (0..count).map(move |i| start + i * direction * step)
        };
        let width = bounds.width.get();
        let height = bounds.height.get();
        let mut best = u64::MAX;
        let ys = axis(bounds.y, work.top, work.bottom, height);
        'slots: for x in axis(bounds.x, work.left, work.right, width) {
            for y in ys.clone() {
                let overlap = occupied
                    .iter()
                    .map(|r| {
                        let dx = (r.right.min(x + width as i32) - r.left.max(x)).max(0);
                        let dy = (r.bottom.min(y + height as i32) - r.top.max(y)).max(0);
                        dx as u64 * dy as u64
                    })
                    .sum();
                if overlap < best {
                    best = overlap;
                    bounds.x = x;
                    bounds.y = y;
                    if overlap == 0 {
                        break 'slots;
                    }
                }
            }
        }
        ViewConfig {
            crop: None,
            bounds,
            mode: Mode::Always,
            delay: std::time::Duration::ZERO,
            click_through: false,
            topmost: true,
        }
    }
}

pub fn create_preview(rect: Rect) -> Result<PreviewWindow, PlatformError> {
    PreviewWindow::create(as_bounds(rect))
}

pub fn create_view(group: &PreviewLoop, rect: Rect) -> Result<PreviewWindow, PlatformError> {
    group.create(as_bounds(rect))
}

pub fn create_composed_view(
    group: &PreviewLoop,
    rect: Rect,
) -> Result<PreviewWindow, PlatformError> {
    group.create_with_composition(as_bounds(rect), true)
}

fn as_bounds(rect: Rect) -> Bounds {
    Bounds {
        left: rect.x,
        top: rect.y,
        right: rect.x.saturating_add_unsigned(rect.width.get()),
        bottom: rect.y.saturating_add_unsigned(rect.height.get()),
    }
}

#[test]
fn three_previews_are_separate_and_a_closed_slot_can_be_reused() {
    let layout = PreviewLayout {
        source: Bounds {
            left: -2000,
            top: 0,
            right: -80,
            bottom: 1080,
        },
        work: Bounds {
            left: -2560,
            top: 0,
            right: 0,
            bottom: 1400,
        },
        dpi: 144,
    };
    let mut placed: Vec<Bounds> = vec![];
    for _ in 0..3 {
        let b = as_bounds(layout.next(&placed).bounds);
        assert!(b.left >= -2560 && b.top >= 0 && b.right <= 0 && b.bottom <= 1400);
        assert!(placed.iter().all(|r| r.right <= b.left
            || b.right <= r.left
            || r.bottom <= b.top
            || b.bottom <= r.top));
        placed.push(b);
    }
    let middle = placed.remove(1);
    assert_eq!(as_bounds(layout.next(&placed).bounds), middle);
}

/// 默认靠源窗口对侧的工作区角落，沿用物理像素比例；小源不强行放大。
fn placement(source: Bounds, work: Bounds, dpi: u32) -> Rect {
    let sw = (source.right - source.left).max(1) as f64;
    let sh = (source.bottom - source.top).max(1) as f64;
    let scale = ((work.right - work.left) as f64 / (3. * sw))
        .min((work.bottom - work.top) as f64 / (3. * sh))
        .min(1.);
    let width = ((sw * scale).round() as u32).max(dpi).max(1);
    let height = ((sh * scale).round() as u32).max(dpi * 2 / 3).max(1);
    let margin = (dpi / 6) as i32;
    let x = if source.left + source.right > work.left + work.right {
        work.left + margin
    } else {
        work.right - width as i32 - margin
    };
    let y = if source.top + source.bottom > work.top + work.bottom {
        work.top + margin
    } else {
        work.bottom - height as i32 - margin
    };
    Rect {
        x,
        y,
        width: width.try_into().unwrap(),
        height: height.try_into().unwrap(),
    }
}

#[test]
fn opposite_corner_uses_monitor_work_area_and_dpi() {
    let work = Bounds {
        left: -1920,
        top: -40,
        right: 0,
        bottom: 1040,
    };
    let source = Bounds {
        left: -1900,
        top: -10,
        right: -940,
        bottom: 530,
    };
    let r = placement(source, work, 144);
    assert_eq!(
        (r.x, r.y, r.width.get(), r.height.get()),
        (-664, 656, 640, 360)
    );
}
