use super::*;

// None: no readable region. Some([]): explicit empty mask. Keep RGNDATA DWORD-aligned.
pub(super) type Shape = Option<Vec<i32>>;
#[derive(Clone, Default)]
pub(super) struct ChromeWatch {
    next_check: Option<Instant>,
    last_repair: std::cell::Cell<Option<Instant>>,
}
pub(super) struct Region(HRGN);
impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: owns this region unless transferred to USER.
        if !self.0.is_null() {
            unsafe {
                DeleteObject(self.0);
            }
        }
    }
}
impl Region {
    fn rect(b: Rect) -> Res<Self> {
        // SAFETY: bounds are range checked before creation.
        let r = Self(unsafe { CreateRectRgn(b.x, b.y, b.x + b.w, b.y + b.h) });
        check(!r.0.is_null(), "gdi")?;
        Ok(r)
    }
    fn copy(data: Option<&[i32]>) -> Res<Self> {
        let Some(d) = data else {
            return Ok(Self(null_mut()));
        };
        if d.is_empty() {
            return Self::rect(Rect::default());
        }
        check(
            d.len() >= 12
                && d.len() <= 262144
                && d[0] == 32
                && d[1] == 1
                && d[2] > 0
                && 8 + d[2] as u64 * 4 == d.len() as u64
                && d[3] == (d.len() as i32 - 8) * 4,
            "region_copy",
        )?;
        // SAFETY: checked RGNDATA header/count and length, no transform.
        let r = Self(unsafe { ExtCreateRegion(null(), size_of_val(d) as u32, d.as_ptr().cast()) });
        check(!r.0.is_null(), "region_copy")?;
        Ok(r)
    }
    fn data(&self) -> Res<Vec<i32>> {
        // SAFETY: live GDI handle; second call writes at most n bytes.
        unsafe {
            let n = GetRegionData(self.0, 0, null_mut());
            check(n > 32 && n <= 1048576 && n.is_multiple_of(4), "region_size")?;
            let mut d = vec![0i32; n as usize / 4];
            check(
                GetRegionData(self.0, n, d.as_mut_ptr().cast()) == n,
                "region_read",
            )?;
            Ok(d)
        }
    }
    fn set(mut self, h: HWND, redraw: bool) -> Res {
        // SAFETY: transfer ownership on success only.
        check(
            unsafe { SetWindowRgn(h, self.0, redraw.into()) } != 0,
            "set_region",
        )?;
        self.0 = null_mut();
        Ok(())
    }
}
pub(super) fn read(h: HWND) -> Res<Shape> {
    let r = Region::rect(Rect::default())?;
    let (mut b, mut c) = (RECT::default(), RECT::default());
    // SAFETY: output RECTs and owned region writable.
    unsafe {
        let kind = GetWindowRgn(h, r.0);
        check(GetWindowRgnBox(h, &mut b) == kind, "inconsistent")?;
        match kind {
            0 => return Ok(None),
            1 => return Ok(Some(vec![])),
            _ => check(
                kind > 1 && GetRgnBox(r.0, &mut c) == kind && rect(b) == rect(c),
                "empty_or_invalid",
            )?,
        }
    }
    Ok(Some(r.data()?))
}
pub(super) fn control() -> Res {
    let r = Region::rect(Rect {
        x: 0,
        y: 0,
        w: 51,
        h: 37,
    })?;
    let expected = r.data()?;
    // SAFETY: hidden predefined STATIC window, created and destroyed on this thread.
    unsafe {
        let h = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            51,
            37,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        check(!h.is_null(), "control")?;
        let result = r
            .set(h, false)
            .and_then(|_| check(read(h)? == Some(expected), "control_read"));
        DestroyWindow(h);
        result
    }
}
fn intersection(initial: Option<&[i32]>, b: Rect, size: Rect) -> Res<Vec<i32>> {
    check(
        b.w >= 16
            && b.h >= 16
            && b.x >= 0
            && b.y >= 0
            && b.w <= size.w.saturating_sub(b.x)
            && b.h <= size.h.saturating_sub(b.y),
        "crop_range",
    )?;
    let r = Region::rect(b)?;
    if initial.is_some() {
        let c = Region::copy(initial)?;
        // SAFETY: CombineRgn allows destination alias with input.
        check(
            unsafe { CombineRgn(r.0, r.0, c.0, RGN_AND) } > 1,
            "empty_intersection",
        )?;
    }
    r.data()
}
fn needs_restore(
    now: Option<&[i32]>,
    initial: Option<&[i32]>,
    crop: &[i32],
    cleared: bool,
) -> Res<bool> {
    check(
        initial.is_some() || now.is_some() || cleared,
        "region_unknown",
    )?;
    if now == initial {
        return Ok(false);
    }
    check(!cleared && now == Some(crop), "region_conflict")?;
    Ok(true)
}
pub(super) fn region_box(data: &[i32]) -> Res<Rect> {
    check(data.len() >= 12, "region_size")?;
    Ok(rect(RECT {
        left: data[4],
        top: data[5],
        right: data[6],
        bottom: data[7],
    }))
}
// RGNDATA rectangles are window-relative. Keep the original pixels so a
// temporarily clipped selection grows back without rewriting the region.
pub(super) fn clipped_box(data: &[i32], part: Rect, b: Rect) -> Option<Rect> {
    if part.x + part.w <= b.w && part.y + part.h <= b.h {
        return Some(part);
    }
    let (mut left, mut top, mut right, mut bottom) = (b.w, b.h, 0, 0);
    for r in data[8..].as_chunks::<4>().0 {
        if r[0] < b.w && r[1] < b.h {
            left = left.min(r[0]);
            top = top.min(r[1]);
            right = right.max(r[2].min(b.w));
            bottom = bottom.max(r[3].min(b.h));
        }
    }
    (left < right && top < bottom).then(|| {
        rect(RECT {
            left,
            top,
            right,
            bottom,
        })
    })
}
impl Lease {
    pub(super) fn shape(&self, key: &str) -> Res<Vec<i32>> {
        let data: Vec<i32> =
            serde_json::from_slice(&fs::read(dir().join(self.side(key))).map_err(ioerr)?)
                .map_err(ioerr)?;
        region_box(&data)?;
        Ok(data)
    }
    pub(super) fn apply(&self, before: Option<&[i32]>, after: Option<&[i32]>, undo: bool) -> Res {
        let r = Region::copy(after)?;
        self.identity(true)?;
        self.ping()?;
        if !undo {
            self.geometry()?;
        }
        check(read(self.h())?.as_deref() == before, "region_conflict")?;
        self.identity(true)?;
        r.set(self.h(), true)?;
        if after.is_none() {
            self.mark("cleared")?
        }
        self.identity(true)?;
        check(read(self.h())?.as_deref() == after, "verify_region")
    }
    pub(super) fn apply_active(&self, before: Option<&[i32]>, after: &[i32], undo: bool) -> Res {
        match self.apply(before, Some(after), undo) {
            Err(e) if self.default_frame && e == "region_conflict" => {
                let live = read(self.h())?;
                check(self.is_live_frame(live.as_deref())?, "region_conflict")?;
                self.apply(live.as_deref(), Some(after), undo)
            }
            Err(e)
                if matches!(
                    e.as_str(),
                    "region_conflict" | "verify_region" | "inconsistent"
                ) && self.chrome_watch.is_some()
                    && read(self.h())?.is_none() =>
            {
                self.repair_crop(after)
            }
            result => result,
        }
    }
    // The normal timer path needs just a bounding-box query, not an HRGN
    // allocation or journal read. Revalidate fully before any write.
    pub fn sync_crop(&mut self) -> Res {
        let masked = self.hidden && !self.alpha_hide;
        // Resizing with non-client rendering disabled can restore the system's
        // full rounded region even while masked. Only replace that exact frame.
        if self.default_frame
            && let Some(crop) = &self.crop
        {
            let mut b = RECT::default();
            // SAFETY: writable RECT, read-only region query.
            let kind = unsafe { GetWindowRgnBox(self.h(), &mut b) };
            if (masked && kind == 1) || (!masked && kind == 2 && rect(b) == self.part) {
                return Ok(());
            }
            let live = read(self.h())?;
            let wanted: &[i32] = if masked { &[] } else { crop };
            if live.as_deref() != Some(wanted) {
                check(self.is_live_frame(live.as_deref())?, "region_conflict")?;
                self.apply(live.as_deref(), Some(wanted), false)?;
            }
            return Ok(());
        }
        let (Some(watch), Some(crop)) = (&mut self.chrome_watch, &self.crop) else {
            return Ok(());
        };
        let now = Instant::now();
        if watch.next_check.is_some_and(|next| now < next) {
            return Ok(());
        }
        watch.next_check = Some(now + Duration::from_millis(120));
        // SAFETY: read-only query with a writable RECT.
        if unsafe { GetWindowRgnBox(self.h(), &mut RECT::default()) } == 0 {
            self.repair_crop(if masked { &[] } else { crop })?;
        }
        Ok(())
    }
    fn repair_crop(&self, after: &[i32]) -> Res {
        let watch = self.chrome_watch.as_ref().ok_or("region_unknown")?;
        let crop = self.shape("crop")?;
        check(after.is_empty() || crop == after, "crop_record")?;
        self.verify_chrome_reset(&crop)?;
        // Don't fight a browser that keeps removing the region.
        check(
            watch
                .last_repair
                .get()
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2)),
            "chrome_reset",
        )?;
        watch.last_repair.set(Some(Instant::now()));
        match self.apply(None, Some(after), false) {
            Err(e) if e == "verify_region" && read(self.h())?.is_none() => {
                Err("chrome_reset".into())
            }
            result => result,
        }
    }
    pub fn crop(&mut self, b: Rect) -> Res {
        check(!self.whole, "whole")?;
        self.identity(true)?;
        let data = intersection(self.original.as_deref(), b, self.geometry()?)?;
        // SetWindowRgn takes ownership of its own copy. Keep a separate
        // immutable region for repeated hit tests on non-rectangular crops.
        let hit_region = (data.len() > 12)
            .then(|| Region::copy(Some(&data)))
            .transpose()?;
        check(!self.has("crop"), "pending_crop")?;
        self.remove("cleared")?;
        self.frame(true)?;
        let rounded = if self.default_frame {
            Some(self.before_crop()?)
        } else {
            None
        };
        if let Some(d) = &rounded {
            persist(
                &self.side("rounded"),
                &serde_json::to_vec(d).map_err(ioerr)?,
            )?
        }
        persist(
            &self.side("crop"),
            &serde_json::to_vec(&data).map_err(ioerr)?,
        )?;
        self.chrome_watch = (!self.default_frame && self.chrome_rect()).then(ChromeWatch::default);
        self.apply_active(
            rounded.as_deref().or(self.original.as_deref()),
            &data,
            false,
        )?;
        self.geometry()?;
        self.part = region_box(&data)?;
        self.hit_region = hit_region;
        self.crop = Some(data);
        Ok(())
    }
    // A missing HRGN alone is ambiguous. Only accept Chrome returning to
    // its probed rectangular frame; never clear an unknown shape by writing.
    fn verify_chrome_reset(&self, crop: &[i32]) -> Res {
        self.identity(true)?;
        check(
            !self.default_frame && self.chrome_rect() && self.nc.is_some(),
            "region_unknown",
        )?;
        let b = region_box(crop)?;
        check(
            b.x >= 0 && b.y >= 0 && b.w >= 16 && b.h >= 16 && Region::rect(b)?.data()? == crop,
            "crop_record",
        )?;
        control()?;
        for _ in 0..2 {
            pause(40);
            self.identity(true)?;
            self.ping()?;
            self.normal(false)?;
            check(
                self.visible() && self.attr(1) == self.nc && read(self.h())?.is_none(),
                "region_unknown",
            )?;
        }
        self.identity(true)
    }
    pub(super) fn restore_mask(&mut self) -> Res {
        if !self.masked() {
            return Ok(());
        }
        if self.default_frame && self.is_live_frame(read(self.h())?.as_deref())? {
            self.remove("mask")?;
            self.hidden = false;
            return Ok(());
        }
        if !self.whole && read(self.h())?.is_none() {
            self.verify_chrome_reset(&self.shape("crop")?)?;
            self.mark("cleared")?;
            self.remove("mask")?;
            self.hidden = false;
            return Ok(());
        }
        self.show(true)
    }
    pub fn full(&mut self) -> Res {
        self.identity(true)?;
        if !self.has("crop") {
            return Ok(());
        }
        self.restore_mask()?;
        let now = read(self.h())?;
        let crop = self.shape("crop")?;
        if self.default_frame {
            if self.has("default") {
                let rounded = self.shape("rounded")?;
                check(self.recorded_frame(&rounded)?, "rounded_record")?;
                if now.as_ref() == Some(&crop) {
                    self.apply(Some(&crop), Some(&rounded), true)?
                }
                self.undo_default()?;
            }
        } else {
            let mut cleared = self.has("cleared");
            if now.is_none() && self.original.is_none() && !cleared {
                self.verify_chrome_reset(&crop)?;
                cleared = true;
            }
            if needs_restore(now.as_deref(), self.original.as_deref(), &crop, cleared)? {
                self.apply(Some(&crop), self.original.as_deref(), true)?;
            }
        }
        if self.assume {
            control()?;
            self.ping()?;
            check(read(self.h())?.is_none(), "verify_clear")?
        }
        self.frame(false)?;
        self.chrome_watch = None;
        self.hit_region = None;
        self.crop = None;
        self.part = Rect::default();
        self.remove("crop")?;
        self.remove("rounded")?;
        self.remove("cleared")
    }
    pub fn cropped(&self) -> bool {
        self.crop.is_some()
    }
    pub fn visible_part(&self, b: Rect) -> Option<Rect> {
        clipped_box(self.crop.as_deref()?, self.part, b)
    }
    // The exit margin only retains a visible window. It never expands the
    // region that wakes a hidden window, or crosses a maximized monitor seam.
    pub fn near(&self, b: Rect, x: i32, y: i32, margin: u8) -> Res<bool> {
        let m = i32::from(margin);
        let sensor = self.sensor_bounds(b)?;
        if self.maximized()
            && (x < sensor.x
                || x >= sensor.x + sensor.w
                || y < sensor.y
                || y >= sensor.y + sensor.h)
        {
            return Ok(false);
        }
        let mut overlap = intersect(
            sensor,
            Rect {
                x: x - m,
                y: y - m,
                w: m * 2 + 1,
                h: m * 2 + 1,
            },
        );
        if overlap.w <= 0 || overlap.h <= 0 {
            return Ok(false);
        }
        if self.whole {
            return Ok(true);
        }
        overlap.x -= b.x;
        overlap.y -= b.y;
        let r = intersect(overlap, self.part);
        if r.w <= 0 || r.h <= 0 {
            return Ok(false);
        }
        if self.crop.as_ref().is_some_and(|d| d.len() == 12) {
            return Ok(true);
        }
        let region = self.hit_region.as_ref().ok_or("select_first")?;
        let query = RECT {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        };
        // SAFETY: region belongs to this lease; query uses local window coordinates.
        Ok(unsafe { RectInRegion(region.0, &query) } != 0)
    }
    pub fn inside(&self, b: Rect, x: i32, y: i32) -> Res<bool> {
        let contains =
            |r: Rect, x: i32, y: i32| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h;
        if !contains(self.sensor_bounds(b)?, x, y) {
            return Ok(false);
        }
        if self.whole {
            return Ok(true);
        }
        let (x, y) = (x - b.x, y - b.y);
        if !contains(self.part, x, y) {
            return Ok(false);
        }
        if self.crop.as_ref().is_some_and(|d| d.len() == 12) {
            return Ok(true);
        }
        let r = self.hit_region.as_ref().ok_or("select_first")?;
        // SAFETY: borrowed live HRGN for synchronous test.
        Ok(unsafe { PtInRegion(r.0, x, y) } != 0)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maximized_frame_stops_at_monitor_seam() {
        for x in [-2560, 0, 2560] {
            let work = Rect {
                x,
                y: 0,
                w: 2560,
                h: 1394,
            };
            let frame = Rect {
                x: x - 11,
                y: -11,
                w: 2582,
                h: 1416,
            };
            assert_eq!(intersect(frame, work), work);
        }
    }
    #[test]
    fn live_bounds_limit_hits_without_changing_the_selection() {
        let big = Rect {
            x: -500,
            y: -20,
            w: 320,
            h: 240,
        };
        let small = Rect {
            w: 160,
            h: 90,
            ..big
        };
        let mut a = Lease {
            whole: true,
            ..Lease::default()
        };
        assert!(a.inside(big, -340, 45).unwrap());
        assert!(!a.inside(small, -340, 45).unwrap());
        a.whole = false;
        a.part = Rect {
            x: 100,
            y: 70,
            w: 110,
            h: 90,
        };
        a.crop = Some(intersection(None, a.part, big).unwrap());
        assert_eq!(
            a.visible_part(small),
            Some(Rect {
                w: 60,
                h: 20,
                ..a.part
            })
        );
        assert!(a.inside(small, -341, 69).unwrap());
        assert!(!a.inside(small, -341, 70).unwrap());
        assert_eq!(a.visible_part(Rect { h: 70, ..small }), None);
        assert_eq!(a.visible_part(big), Some(a.part));
        assert!(a.inside(big, -341, 70).unwrap());
    }
    #[test]
    fn irregular_hits_reuse_a_separate_region() {
        let size = Rect {
            w: 120,
            h: 100,
            ..Rect::default()
        };
        let data = vec![32, 1, 2, 32, 0, 0, 120, 100, 0, 0, 120, 40, 0, 40, 60, 100];
        let a = Lease {
            part: size,
            hit_region: Some(Region::copy(Some(&data)).unwrap()),
            crop: Some(data),
            ..Lease::default()
        };
        assert!(a.inside(size, 90, 20).unwrap());
        assert!(!a.inside(size, 90, 70).unwrap());
        assert!(a.inside(size, 30, 70).unwrap());
        assert!(a.near(size, 64, 70, 5).unwrap());
        assert!(!a.near(size, 65, 70, 5).unwrap());
        assert!(!a.near(size, 90, 70, 5).unwrap());
    }
    #[test]
    fn clipped_irregular_region_excludes_empty_corner() {
        let mut data = vec![0; 8];
        data.extend([120, 0, 200, 20, 0, 100, 60, 200]);
        let part = Rect {
            w: 200,
            h: 200,
            ..Rect::default()
        };
        let b = Rect {
            w: 100,
            h: 100,
            ..part
        };
        assert_eq!(clipped_box(&data, part, b), None);
        assert_eq!(
            clipped_box(&data, part, Rect { w: 130, ..b }),
            Some(Rect {
                x: 120,
                y: 0,
                w: 10,
                h: 20
            })
        );
    }
    #[test]
    fn intersection_and_restore() {
        let s = Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 200,
        };
        let a = intersection(
            None,
            Rect {
                x: 10,
                y: 20,
                w: 80,
                h: 60,
            },
            s,
        )
        .unwrap();
        let b = intersection(
            Some(&a),
            Rect {
                x: 30,
                y: 40,
                w: 70,
                h: 95,
            },
            s,
        )
        .unwrap();
        assert_eq!(
            region_box(&b).unwrap(),
            Rect {
                x: 30,
                y: 40,
                w: 60,
                h: 40
            }
        );
        assert!(
            intersection(
                Some(&a),
                Rect {
                    x: 100,
                    y: 100,
                    w: 20,
                    h: 20
                },
                s
            )
            .is_err()
        );
        assert!(
            intersection(
                None,
                Rect {
                    x: 15,
                    w: i32::MAX,
                    ..s
                },
                s
            )
            .is_err()
        );
        assert!(needs_restore(None, None, &a, false).is_err());
        assert!(needs_restore(Some(&b), None, &a, false).is_err());
        assert!(needs_restore(Some(&a), None, &a, true).is_err());
        assert!(!needs_restore(None, None, &a, true).unwrap());
        assert!(needs_restore(Some(&a), None, &a, false).unwrap());
        assert!(needs_restore(Some(&b), Some(&a), &b, false).unwrap());
        assert!(!needs_restore(Some(&a), Some(&a), &b, false).unwrap());
    }
}
