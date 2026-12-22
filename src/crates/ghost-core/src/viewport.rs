//! 裁剪只使用源纹理物理像素。GPU 和交互共享同一个整数内容区，黑边不参与映射。
use crate::Rect;

type Size = (u32, u32);
type Point = (i32, i32);

impl Rect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Option<Self> {
        Some(Self {
            x,
            y,
            width: width.try_into().ok()?,
            height: height.try_into().ok()?,
        })
    }

    /// 负起点不是合法裁剪。运行时仅收缩右下边界，不改写用户的原选区。
    pub fn clipped(self, (w, h): Size) -> Option<Self> {
        let x = u32::try_from(self.x).ok()?;
        let y = u32::try_from(self.y).ok()?;
        Self::new(
            self.x,
            self.y,
            self.width.get().min(w.checked_sub(x)?),
            self.height.get().min(h.checked_sub(y)?),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    /// 本帧实际显示的源纹理区域。
    pub source: Rect,
    /// 等比居中后的客户区区域。
    pub content: Rect,
}

impl Viewport {
    /// None 裁剪表示整窗；None 结果表示无交集，此时必须清空画面。
    pub fn fit(size: Size, crop: Option<Rect>, (w, h): Size) -> Option<Self> {
        let source = match crop {
            Some(r) => r.clipped(size)?,
            None => Rect::new(0, 0, size.0, size.1)?,
        };
        if w == 0 || h == 0 {
            return None;
        }
        let (sw, sh) = (source.width.get(), source.height.get());
        let (cw, ch) = if u64::from(w) * u64::from(sh) <= u64::from(h) * u64::from(sw) {
            (w, scale(w, sh, sw).max(1))
        } else {
            (scale(h, sw, sh).max(1), h)
        };
        let content = Rect::new(((w - cw) / 2) as i32, ((h - ch) / 2) as i32, cw, ch)?;
        Some(Self { source, content })
    }

    pub fn contains(&self, (x, y): Point) -> bool {
        let r = self.content;
        x >= r.x && y >= r.y && x.abs_diff(r.x) < r.width.get() && y.abs_diff(r.y) < r.height.get()
    }

    /// 与线性采样共用目标像素中心。只在已捕获的拖动中允许越界并夹到选区。
    pub fn texel(&self, point: Point, captured: bool) -> Option<Point> {
        if !captured && !self.contains(point) {
            return None;
        }
        let (c, s) = (self.content, self.source);
        let axis = |p: i32, start: i32, span: u32, origin: i32, pixels: u32| {
            let offset = p.max(start).abs_diff(start).min(span - 1);
            // floor((offset + 0.5) * pixels / span)，中间量最多 65 位。
            let n = (2 * u128::from(offset) + 1) * u128::from(pixels);
            origin.checked_add_unsigned((n / (2 * u128::from(span))) as u32)
        };
        Some((
            axis(point.0, c.x, c.width.get(), s.x, s.width.get())?,
            axis(point.1, c.y, c.height.get(), s.y, s.height.get())?,
        ))
    }

    /// 两端吸附到最近像素边界，允许拖出内容区到达右下开边界。
    pub fn selection(&self, start: Point, end: Point) -> Option<Rect> {
        if !self.contains(start) {
            return None;
        }
        let (c, s) = (self.content, self.source);
        let map = |(x, y): Point| {
            let dx = (x.max(c.x).abs_diff(c.x)).min(c.width.get());
            let dy = (y.max(c.y).abs_diff(c.y)).min(c.height.get());
            (
                scale(dx, s.width.get(), c.width.get()),
                scale(dy, s.height.get(), c.height.get()),
            )
        };
        let (x0, y0) = map(start);
        let (x1, y1) = map(end);
        let r = Rect::new(
            s.x.checked_add_unsigned(x0.min(x1))?,
            s.y.checked_add_unsigned(y0.min(y1))?,
            x0.abs_diff(x1),
            y0.abs_diff(y1),
        )?;
        Some(r)
    }
}

fn scale(value: u32, to: u32, from: u32) -> u32 {
    ((u64::from(value) * u64::from(to) + u64::from(from / 2)) / u64::from(from)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_hits_centers_of_visible_texels_only() {
        let v = Viewport::fit((420, 210), Rect::new(100, 50, 500, 250), (160, 120)).unwrap();
        assert_eq!(v.texel((0, 19), false), None);
        assert_eq!(v.texel((160, 20), false), None);
        assert_eq!(v.texel((0, 20), false), Some((101, 51)));
        assert_eq!(v.texel((159, 99), false), Some((419, 209)));
        assert_eq!(v.texel((-50, 120), true), Some((101, 209)));
        let v = Viewport::fit((420, 210), Rect::new(419, 209, 1, 1), (160, 120)).unwrap();
        assert_eq!(v.texel((139, 119), false), Some((419, 209)));
        assert_eq!(v.texel((140, 119), false), None);
    }

    #[test]
    fn clipping_is_reversible_and_does_not_overflow() {
        let crop = Rect::new(300, 100, 130, 10).unwrap();
        assert_eq!(crop.clipped((360, 105)), Rect::new(300, 100, 60, 5));
        assert_eq!(crop.clipped((300, 400)), None);
        assert_eq!(crop.clipped((640, 360)), Some(crop));
        assert_eq!(Rect::new(-1, 0, 8, 8).unwrap().clipped((640, 360)), None);
        assert_eq!(
            Rect::new(1, 1, u32::MAX, u32::MAX).unwrap().clipped((2, 2)),
            Rect::new(1, 1, 1, 1)
        );
    }

    #[test]
    fn reversible_drag_ignores_letterbox_and_reaches_final_texel() {
        let v = Viewport::fit((640, 360), None, (480, 420)).unwrap();
        assert_eq!(v.content, Rect::new(0, 75, 480, 270).unwrap());
        let r = Rect::new(80, 20, 480, 320);
        assert_eq!(v.selection((420, 330), (60, 90)), r);
        assert_eq!(v.selection((60, 90), (420, 330)), r);
        assert_eq!(v.selection((0, 74), (480, 345)), None);
        assert_eq!(v.selection((0, 75), (480, 345)), Some(v.source));
        assert_eq!(
            v.selection((479, 344), (900, 500)),
            Rect::new(639, 359, 1, 1)
        );
        assert_eq!(v.selection((60, 90), (60, 91)), None);
        assert_eq!(v.selection((60, 90), (-10, -20)), Rect::new(0, 0, 80, 20));
    }

    #[test]
    fn fit_portrait_and_thin_regions_in_physical_pixels() {
        let v = Viewport::fit((800, 800), Rect::new(300, 0, 400, 800), (801, 600)).unwrap();
        assert_eq!(v.content, Rect::new(250, 0, 300, 600).unwrap());
        assert_eq!(v.selection((250, 0), (550, 600)), Some(v.source));
        let thin = Viewport::fit((1, 4000), None, (400, 200)).unwrap();
        assert_eq!(thin.content, Rect::new(199, 0, 1, 200).unwrap());
        assert_eq!(Viewport::fit((1, 1), None, (0, 1)), None);
        assert_eq!(Viewport::fit((1, 1), Rect::new(1, 0, 1, 1), (8, 8)), None);
    }
}
