//! GDI paints a location map, not a screenshot. DWM fills only the target.
//! All geometry here is in physical pixels relative to the preview child.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::ui::manager) struct Scene {
    frame: Option<Rect>,
    target: Rect,
    cropped: bool,
}
impl Scene {
    pub(in crate::ui::manager) fn layout(
        canvas: Rect,
        size: (i32, i32),
        crop: Option<Rect>,
        focused: bool,
    ) -> Option<Self> {
        let (w, h) = size;
        if w <= 0 || h <= 0 || canvas.w <= 0 || canvas.h <= 0 {
            return None;
        }
        let fit = |w: i32, h: i32| {
            let factor = (canvas.w as f64 / w as f64).min(canvas.h as f64 / h as f64);
            let w = (w as f64 * factor).round().max(1.) as i32;
            let h = (h as f64 * factor).round().max(1.) as i32;
            Rect {
                x: canvas.x + (canvas.w - w) / 2,
                y: canvas.y + (canvas.h - h) / 2,
                w,
                h,
            }
        };
        let full = fit(w, h);
        let Some(part) = crop else {
            return Some(Self {
                frame: None,
                target: full,
                cropped: false,
            });
        };
        if part.x < 0
            || part.y < 0
            || part.w <= 0
            || part.h <= 0
            || part.x > w - part.w
            || part.y > h - part.h
        {
            return None;
        }
        if focused {
            return Some(Self {
                frame: None,
                target: fit(part.w, part.h),
                cropped: true,
            });
        }
        // Round edges together, retaining a pixel even at the far edge.
        let project = |start: i32, length: i32, src: i32, dst: i32| {
            let edge = |x: i32| (x as f64 * dst as f64 / src as f64).round() as i32;
            let left = edge(start).min(dst - 1);
            (left, (edge(start + length) - left).max(1))
        };
        let (x, width) = project(part.x, part.w, w, full.w);
        let (y, height) = project(part.y, part.h, h, full.h);
        let target = Rect {
            x: full.x + x,
            y: full.y + y,
            w: width,
            h: height,
        };
        Some(Self {
            frame: Some(full),
            target,
            cropped: true,
        })
    }
}

pub(super) fn draw(dc: HDC, r: RECT, h: HWND, message: &str) {
    // SAFETY: this WM_DRAWITEM is for the manager preview's own DC.
    let (dpi, parent) = unsafe { (GetDpiForWindow(h) as i32, GetParent(h)) };
    let px = |v| scale(v, dpi);
    let scene = with_scene(parent, Cell::get);
    round(dc, r, px(20), DARK);
    if let Some(s) = scene {
        if let Some(b) = s.frame {
            round(
                dc,
                rect(b.x - 1, b.y - 1, b.w + 2, b.h + 2),
                px(8),
                0x8a7158,
            );
            round(dc, rect(b.x, b.y, b.w, b.h), px(7), 0x493827);
            let gap = px(20).max(1) as usize;
            for x in (b.x + px(20)..b.x + b.w).step_by(gap) {
                round(dc, rect(x, b.y + 1, 1, b.h - 2), 0, 0x544331);
            }
            for y in (b.y + px(20)..b.y + b.h).step_by(gap) {
                round(dc, rect(b.x + 1, y, b.w - 2, 1), 0, 0x544331);
            }
        }
        let b = s.target;
        let pad = if s.cropped { px(3) } else { 1 };
        let edge = if s.cropped { 0xcbe653 } else { 0x80674f };
        round(
            dc,
            rect(b.x - pad, b.y - pad, b.w + 2 * pad, b.h + 2 * pad),
            px(6),
            edge,
        );
        round(
            dc,
            rect(b.x, b.y, b.w, b.h),
            0,
            if s.cropped { 0x786125 } else { 0x493827 },
        );
        if s.cropped {
            for x in [b.x, b.x + b.w] {
                for y in [b.y, b.y + b.h] {
                    round(dc, rect(x - px(4), y - px(4), px(8), px(8)), px(4), WHITE);
                }
            }
        }
    }
    if message.is_empty() {
        return;
    }
    let y = if scene.is_some() {
        r.bottom - px(23)
    } else {
        r.bottom / 2 + px(24)
    };
    if scene.is_none() {
        let icon = if message == t!("window_hidden") {
            "\u{ed1a}"
        } else {
            "\u{e7c4}"
        };
        let tile = rect(r.right / 2 - px(24), y - px(66), px(48), px(48));
        round(dc, tile, px(48), 0x493a2b);
        text(dc, tile, icon, px(22), false, 0xd4c3ae, true);
    }
    text(
        dc,
        rect(0, y - px(13), r.right, px(26)),
        message,
        px(14),
        false,
        0xe8dac8,
        true,
    );
}

pub(in crate::ui::manager) struct Preview(isize);
impl Drop for Preview {
    fn drop(&mut self) {
        // SAFETY: unique registration, dropped before its destination.
        unsafe {
            DwmUnregisterThumbnail(self.0);
        }
    }
}
impl Preview {
    pub(in crate::ui::manager) fn open(
        f: &Form,
        h: HWND,
        canvas: Rect,
        crop: Option<Rect>,
        focused: bool,
    ) -> Option<(Self, Scene)> {
        // SAFETY: the destination belongs to this process. DWM keeps
        // composition on the GPU and handles source closure.
        unsafe {
            let mut t = 0;
            if DwmRegisterThumbnail(f.h, h, &mut t) < 0 {
                return None;
            }
            let thumb = Self(t);
            let mut size = SIZE::default();
            if DwmQueryThumbnailSourceSize(t, &mut size) < 0 {
                return None;
            }
            let scene = Scene::layout(canvas, (size.cx, size.cy), crop, focused)?;
            let at = scene.target;
            let mut origin = POINT::default();
            MapWindowPoints(f.child(72), f.h, &mut origin, 1);
            let mut props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY,
                rcDestination: rect(origin.x + at.x, origin.y + at.y, at.w, at.h),
                opacity: 255,
                fVisible: 1,
                ..Default::default()
            };
            if let Some(r) = crop {
                props.dwFlags |= DWM_TNP_RECTSOURCE;
                props.rcSource = rect(r.x, r.y, r.w, r.h);
            }
            (DwmUpdateThumbnailProperties(t, &props) >= 0).then_some((thumb, scene))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CANVAS: Rect = Rect {
        x: 10,
        y: 10,
        w: 480,
        h: 240,
    };
    #[test]
    fn crop_focus_changes_destination_not_source() {
        let size = (720, 480);
        let crop = Some(Rect {
            x: 60,
            y: 60,
            w: 320,
            h: 180,
        });
        let map = Scene::layout(CANVAS, size, crop, false).unwrap();
        assert_eq!(
            map.frame.unwrap(),
            Rect {
                x: 70,
                y: 10,
                w: 360,
                h: 240
            }
        );
        assert_eq!(
            map.target,
            Rect {
                x: 100,
                y: 40,
                w: 160,
                h: 90
            }
        );
        let zoom = Scene::layout(CANVAS, size, crop, true).unwrap();
        assert!(zoom.frame.is_none());
        assert_eq!(
            zoom.target,
            Rect {
                x: 36,
                y: 10,
                w: 427,
                h: 240
            }
        );
        let full = Scene::layout(CANVAS, size, None, true).unwrap();
        assert_eq!(full.target, map.frame.unwrap());
        assert!(!full.cropped);
    }
    #[test]
    fn tiny_corner_stays_in_frame_and_invalid_source_is_rejected() {
        let corner = Rect {
            x: 3839,
            y: 2159,
            w: 1,
            h: 1,
        };
        let map = Scene::layout(CANVAS, (3840, 2160), Some(corner), false).unwrap();
        let frame = map.frame.unwrap();
        assert_eq!(
            map.target,
            Rect {
                x: frame.x + frame.w - 1,
                y: frame.y + frame.h - 1,
                w: 1,
                h: 1
            }
        );
        assert!(Scene::layout(CANVAS, (3800, 2160), Some(corner), true).is_none());
        assert!(Scene::layout(CANVAS, (0, 0), None, false).is_none());
    }
}
