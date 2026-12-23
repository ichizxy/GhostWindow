use super::*;
fn clamp(x: i32, y: i32, area: Rect, p: Rect) -> (i32, i32) {
    (
        x.min(area.x + area.w - p.w).max(area.x) - p.x,
        y.min(area.y + area.h - p.h).max(area.y) - p.y,
    )
}
impl Lease {
    pub fn screen_box(&self) -> Res<Rect> {
        let b = bounds(self.hwnd)?;
        if !self.cropped() {
            return Ok(b);
        }
        let p = self.visible_part(b).ok_or("crop_range")?;
        Ok(Rect {
            x: b.x + p.x,
            y: b.y + p.y,
            ..p
        })
    }
    pub fn set_hover(&mut self, on: bool) -> Res {
        if on {
            check(self.whole || self.cropped(), "select_first")?;
            self.mark("hover")?
        } else if self.hover {
            self.remove("hover")?
        }
        self.hover = on;
        Ok(())
    }
    fn revealed(&mut self) -> Res {
        self.remove("visibility")?;
        self.hidden = false;
        if self.no_tab {
            self.taskbar(false)?
        }
        Ok(())
    }
    pub fn sync_visibility(&mut self) -> Res<bool> {
        if self.alpha_hide || (1..255).contains(&self.opacity) {
            let expected = if self.alpha_hide && self.hidden {
                0
            } else {
                self.opacity
            };
            check(self.current_alpha() == Some(expected), "opacity_changed")?;
        }
        if self.alpha_hide {
            check(self.visible(), "external_hide")?;
            return Ok(false);
        }
        self.sync_native()
    }
    // A strategy change may apply a native hide while the layer is still
    // transparent. Verify native visibility independently during that step.
    fn sync_native(&mut self) -> Res<bool> {
        if !self.whole || self.visible() != self.hidden {
            return Ok(false);
        }
        self.identity(true)?;
        let visible = self.visible();
        check(visible || self.hidden, "external_hide")?;
        if !visible || !self.hidden {
            return Ok(false);
        }
        self.revealed()?;
        Ok(true)
    }
    // The controller can return to its pump after queueing. Synchronous
    // clients (IPC and journal recovery) must still verify the final state.
    pub fn queue_show(&self) -> Res {
        self.identity(true)?;
        check(self.whole && self.masked(), "external_hide")?;
        if !self.visible() {
            // SAFETY: only undo a recorded hide, without activation.
            check(
                unsafe { ShowWindowAsync(self.h(), SW_SHOWNA) } != 0,
                "queue_show",
            )?;
        }
        Ok(())
    }
    pub fn confirm_show(&mut self, since: Instant) -> Res {
        let mut delay = 1;
        while !self.visible() {
            let left = 800u64.saturating_sub(since.elapsed().as_millis() as u64);
            check(left != 0, "show_pending")?;
            pause(delay.min(left));
            delay = (delay * 2).min(25);
        }
        self.identity(true)?;
        check(self.visible(), "show_pending")?;
        self.revealed()
    }
    // Keep the hide journal until the final cross-thread position write
    // completes: other clients may issue their next command on its removal.
    pub fn try_finish_reveal(&mut self) -> Res<bool> {
        if !self.visible() {
            return Ok(false);
        }
        self.lift()?;
        self.identity(true)?;
        check(self.visible(), "show_pending")?;
        self.revealed()?;
        Ok(true)
    }
    fn whole_visibility(&mut self, on: bool) -> Res {
        self.identity(true)?;
        if !on {
            self.sync_native()?;
            if self.hidden {
                return Ok(());
            }
            self.ping()?;
            self.geometry()?;
            check(self.visible(), "already_hidden")?;
            self.mark("visibility")?;
            self.identity(true)?;
            // SAFETY: synchronous hide on verified generation; no size, position or activation change.
            check(
                unsafe { SetWindowPos(self.h(), null_mut(), 0, 0, 0, 0, 0x297) } != 0,
                "hide",
            )?;
            self.identity(true)?;
            check(!self.visible(), "hide_failed")?;
            self.hidden = true;
            return Ok(());
        }
        if !self.masked() {
            return check(self.visible(), "external_hide");
        }
        self.queue_show()?;
        self.confirm_show(Instant::now())
    }
    pub fn show(&mut self, on: bool) -> Res {
        if self.alpha_hide {
            if self.hidden == on {
                self.write_alpha(if on { self.opacity } else { 0 })?;
                self.hidden = !on;
            }
            return Ok(());
        }
        if self.whole {
            return self.whole_visibility(on);
        }
        if on {
            if !self.masked() {
                return Ok(());
            }
            let actual = read(self.h())?;
            let disk;
            let expected = if let Some(d) = &self.crop {
                d
            } else {
                disk = self.shape("crop")?;
                &disk
            };
            if actual.as_deref() == Some(&[]) || (actual.is_none() && self.chrome_watch.is_some()) {
                self.apply_active(Some(&[]), expected, true)?
            } else if self.default_frame && self.is_live_frame(actual.as_deref())? {
                self.apply(actual.as_deref(), Some(expected), true)?
            } else {
                check(actual.as_ref() == Some(expected), "mask_conflict")?
            }
            self.remove("mask")?;
            self.hidden = false;
        } else {
            check(self.cropped(), "select_first")?;
            if self.hidden {
                return Ok(());
            }
            self.mark("mask")?;
            self.apply_active(self.crop.as_deref(), &[], false)?;
            self.hidden = true;
        }
        Ok(())
    }
    pub fn taskbar(&mut self, on: bool) -> Res {
        if self.no_switcher || self.whole && self.hidden && !self.alpha_hide {
            if on {
                self.remove("tab")?
            } else {
                self.mark("tab")?
            }
        } else {
            use windows::Win32::{
                System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
                UI::Shell::{ITaskbarList, TaskbarList},
            };
            let hwnd = windows::Win32::Foundation::HWND(self.h());
            // SAFETY: controller and recovery threads initialize COM; interface remains thread-local.
            unsafe {
                let t: ITaskbarList =
                    CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).map_err(ioerr)?;
                t.HrInit().map_err(ioerr)?;
                self.mark("tab")?;
                self.identity(true)?;
                if on {
                    t.AddTab(hwnd).map_err(ioerr)?;
                    self.remove("tab")?
                } else {
                    t.DeleteTab(hwnd).map_err(ioerr)?
                }
            }
        }
        self.no_tab = !on;
        Ok(())
    }
    pub(super) fn write(&self, key: &str, z: HWND, x: i32, y: i32, flags: u32, undo: bool) -> Res {
        self.identity(true)?;
        self.ping()?;
        self.mark(key)?;
        if !undo {
            self.geometry()?;
        }
        self.identity(true)?;
        // SAFETY: verified window and write-ahead intent. Never resize or activate.
        check(
            unsafe { SetWindowPos(self.h(), z, x, y, 0, 0, flags | 0x210) } != 0,
            key,
        )
    }
    pub fn reveal(&mut self) -> Res {
        self.show(true)?;
        self.lift()
    }
    pub fn lift(&self) -> Res {
        self.write("lift", HWND_TOP, 0, 0, 3, false)
    }
    pub fn pin(&self, on: bool) -> Res {
        self.write(
            "pin",
            if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            3,
            false,
        )?;
        check(top(self.hwnd) == on, "pin")
    }
    pub fn move_to(&self, x: i32, y: i32) -> Res {
        check(!self.maximized(), "maximized")?;
        let b = bounds(self.hwnd)?;
        let p = if self.cropped() {
            self.visible_part(b).ok_or("crop_range")?
        } else {
            Rect { x: 0, y: 0, ..b }
        };
        let area = Self::work_area(Rect { x, y, w: 1, h: 1 })?;
        let (x, y) = clamp(x, y, area, p);
        if (b.x, b.y) != (x, y) {
            self.write("move", null_mut(), x, y, 5, false)?
        }
        Ok(())
    }
    pub fn return_home(&self) -> Res {
        if !self.has("move") {
            return Ok(());
        }
        let at_home = || -> Res<bool> {
            let b = bounds(self.hwnd)?;
            Ok((b.x, b.y) == (self.bounds.x, self.bounds.y))
        };
        if !at_home()? {
            // SAFETY: read-only state.
            check(
                !self.iconic() && unsafe { IsZoomed(self.h()) } == 0,
                "restore_layout",
            )?;
            self.write("move", null_mut(), self.bounds.x, self.bounds.y, 5, true)?;
            check(at_home()?, "restore_move")?;
        }
        self.remove("move")
    }
    pub(super) fn attr(&self, id: u32) -> Option<i32> {
        let mut v = 0i32;
        // SAFETY: all callers query DWORD-sized DWM attributes.
        (unsafe { DwmGetWindowAttribute(self.h(), id, (&raw mut v).cast(), 4) } == 0).then_some(v)
    }
    fn set_attr(&self, id: u32, value: i32, code: &str) -> Res {
        self.identity(true)?;
        // SAFETY: all writes use DWORD-sized DWM attributes and verified HWND.
        check(
            unsafe { DwmSetWindowAttribute(self.h(), id, (&raw const value).cast(), 4) } == 0,
            code,
        )
    }
    pub(super) fn chrome_rect(&self) -> bool {
        !self.whole
            && self.assume
            && self.original.is_none()
            && self.cls == "Chrome_WidgetWin_1"
            && opened(self.pid, false)
                .and_then(|p| name(p.0))
                .is_ok_and(|n| n == "chrome")
    }
    pub fn can_default(&self) -> bool {
        !self.whole && self.assume && self.original.is_none() && self.nc == Some(1)
    }
    pub(super) fn system_corners(b: Rect, d: &[i32]) -> bool {
        let (w, h) = (b.w, b.h);
        d.len() == 24 && d[8..] == [4, 0, w - 4, 1, 2, 1, w - 2, 2, 1, 2, w - 1, 4, 0, 4, w, h]
    }
    // Disabling DWM non-client rendering gives maximized windows a rectangular
    // region inset to the work area, not the four corner strips of normal windows.
    fn work_region(b: Rect, work: Rect, d: &[i32]) -> bool {
        let clip = intersect(b, work);
        let (x, y) = (clip.x - b.x, clip.y - b.y);
        let edges = [x, y, x + clip.w, y + clip.h];
        clip == work
            && d.len() == 12
            && d[..4] == [32, 1, 1, 16]
            && d[4..8] == edges
            && d[8..] == edges
    }
    fn system_frame(&self, b: Rect, data: &[i32]) -> Res<bool> {
        if self.maximized() {
            Ok(Self::work_region(b, Self::work_area(b)?, data))
        } else {
            Ok(Self::system_corners(b, data))
        }
    }
    pub(super) fn recorded_frame(&self, data: &[i32]) -> Res<bool> {
        if self.was_maximized {
            Ok(Self::work_region(
                self.bounds,
                Self::work_area(self.bounds)?,
                data,
            ))
        } else {
            Ok(Self::system_corners(region::region_box(data)?, data))
        }
    }
    pub(super) fn is_live_frame(&self, data: Option<&[i32]>) -> Res<bool> {
        let Some(data) = data else { return Ok(false) };
        Ok(self.default_frame
            && self.attr(1) == Some(0)
            && self.system_frame(bounds(self.hwnd)?, data)?)
    }
    pub(super) fn before_crop(&self) -> Res<Vec<i32>> {
        self.identity(true)?;
        check(
            self.can_default() && self.attr(1) == Some(1) && read(self.h())?.is_none(),
            "frame_changed",
        )?;
        self.mark("default")?;
        self.set_attr(2, 1, "disable_frame")?;
        pause(100);
        self.identity(true)?;
        self.ping()?;
        let b = self.geometry()?;
        let d = read(self.h())?.ok_or("unsupported_frame")?;
        check(
            self.attr(1) == Some(0) && self.system_frame(b, &d)?,
            "unsupported_frame",
        )?;
        Ok(d)
    }
    pub(super) fn undo_default(&self) -> Res {
        if !self.has("default") {
            return Ok(());
        }
        self.identity(true)?;
        self.ping()?;
        check(self.default_frame && self.can_default(), "default_denied")?;
        if self.attr(1) == Some(0) {
            if let Some(d) = read(self.h())? {
                // A resize can leave the recorded pre-crop frame in place.
                check(
                    self.system_frame(bounds(self.hwnd)?, &d)?
                        || (self.has("rounded")
                            && d == self.shape("rounded")?
                            && self.recorded_frame(&d)?),
                    "default_conflict",
                )?;
            } else {
                // The compositor may not create a region. Only roll back the
                // policy when we haven't attempted a crop yet.
                check(!self.has("crop"), "default_conflict")?;
                region::control()?;
            }
            self.set_attr(2, 0, "reset_frame")?;
            pause(100);
        }
        self.identity(true)?;
        check(
            self.attr(1) == self.nc && read(self.h())?.is_none(),
            "verify_frame",
        )?;
        self.remove("default")
    }
    fn effect(&self, id: u32, initial: Option<i32>, wanted: i32, on: bool) -> Res {
        let Some(initial) = initial else {
            return Ok(());
        };
        let key = format!("dwm{id}");
        if initial == wanted || (!on && !self.has(&key)) {
            return Ok(());
        }
        self.identity(true)?;
        let now = self.attr(id);
        let (from, to) = if on {
            (initial, wanted)
        } else {
            (wanted, initial)
        };
        if now != Some(to) {
            check(now == Some(from), &format!("frame_conflict_{id}"))?;
            self.mark(&key)?;
            let code = format!("frame_{id}");
            self.set_attr(id, to, &code)?;
            check(self.attr(id) == Some(to), &code)?;
        }
        if !on {
            self.remove(&key)?
        }
        Ok(())
    }
    pub(super) fn frame(&self, on: bool) -> Res {
        let border = || self.effect(34, self.border, -2, on);
        let corner = || self.effect(33, self.corner, 1, on);
        if on {
            border()?;
            corner()
        } else {
            corner().and(border())
        }
    }
    pub fn busy(&self) -> bool {
        let h = self.h();
        let mut g = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: state queries only, GUITHREADINFO size initialized; bounded z-order traversal.
        unsafe {
            if [1, 2, 4, 5, 6].into_iter().any(|k| GetAsyncKeyState(k) < 0)
                || IsWindowEnabled(h) == 0
                || GetGUIThreadInfo(self.tid, &mut g) == 0
                || !g.hwndCapture.is_null()
                || !g.hwndMenuOwner.is_null()
                || !g.hwndMoveSize.is_null()
                || g.flags & 30 != 0
            {
                return true;
            }
            let p = GetLastActivePopup(h);
            if p != h && IsWindowVisible(p) != 0 {
                return true;
            }
            let p = GetForegroundWindow();
            if p != h && GetWindow(p, GW_OWNER) == h {
                return true;
            }
            let mut p = h;
            for _ in 0..512 {
                p = GetWindow(p, GW_HWNDPREV);
                if p.is_null() {
                    break;
                }
                let mut pid = 0;
                if GetWindowThreadProcessId(p, &mut pid) == self.tid
                    && pid == self.pid
                    && IsWindowVisible(p) != 0
                    && GetWindowLongW(p, GWL_STYLE) < 0
                {
                    let owner = GetWindow(p, GW_OWNER);
                    if (owner == h || owner.is_null())
                        && bounds(p as isize).is_ok_and(|b| b.w > 30 && b.h > 30)
                    {
                        return true;
                    }
                }
            }
            false
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negative_monitor() {
        let area = Rect {
            x: -1920,
            y: -120,
            w: 1920,
            h: 1080,
        };
        let part = Rect {
            x: 150,
            y: 80,
            w: 260,
            h: 240,
        };
        assert_eq!(clamp(-3000, -300, area, part), (-2070, -200));
        assert_eq!(clamp(80, 1050, area, part), (-410, 640));
    }
    #[test]
    fn maximized_frame_must_match_work_area_not_the_selection() {
        let b = Rect {
            x: -2571,
            y: -11,
            w: 2582,
            h: 1416,
        };
        let work = Rect {
            x: -2560,
            y: 0,
            w: 2560,
            h: 1394,
        };
        let mut data = [32, 1, 1, 16, 11, 11, 2571, 1405, 11, 11, 2571, 1405];
        assert!(Lease::work_region(b, work, &data));
        data[9] += 1;
        assert!(!Lease::work_region(b, work, &data));
        data[5] += 1;
        assert!(!Lease::work_region(b, work, &data));
    }
    #[test]
    fn only_exact_corners() {
        let b = Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 200,
        };
        let mut d = vec![0; 8];
        d.extend([4, 0, 196, 1, 2, 1, 198, 2, 1, 2, 199, 4, 0, 4, 200, 200]);
        assert!(Lease::system_corners(b, &d));
        assert!(!Lease::system_corners(Rect { w: 300, ..b }, &d));
        d[8] += 1;
        assert!(!Lease::system_corners(b, &d))
    }
}
