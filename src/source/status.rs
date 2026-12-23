//! Read-only snapshot of the live source and the active generation.
use super::*;

impl Lease {
    pub fn status(&self) -> Res<serde_json::Value> {
        self.identity(true)?;
        let actual = read(self.h())?;
        let visible = self.visible();
        let alpha = self.current_alpha();
        let tab = !self.has("tab");
        let tool = self.style() & (WS_EX_TOOLWINDOW | WS_EX_APPWINDOW) == WS_EX_TOOLWINDOW;
        let b = bounds(self.hwnd)?;
        let sensor = self.sensor_bounds(b)?;
        let display = |r: Rect| format!("{{X={},Y={},Width={},Height={}}}", r.x, r.y, r.w, r.h);
        let area = if self.has("crop") {
            let crop = self.shape("crop")?;
            region::clipped_box(&crop, region::region_box(&crop)?, b).map(|part| {
                display(intersect(
                    sensor,
                    Rect {
                        x: b.x + part.x,
                        y: b.y + part.y,
                        ..part
                    },
                ))
            })
        } else {
            self.whole.then(|| display(sensor))
        };
        Ok(serde_json::json!({
            "pending": true,
            "token": self.token,
            "owner": self.owner,
            "pid": self.pid,
            "hwnd": self.hwnd,
            "tid": self.tid,
            "elevated": self.elevated,
            "wasMinimized": self.was_minimized,
            "minimized": self.iconic(),
            "wasMaximized": self.was_maximized,
            "maximized": self.maximized(),
            "bounds": display(b),
            "box": area,
            "whole": self.whole,
            "hover": self.has("hover"),
            "visible": visible,
            "hidden": alpha==Some(0) || if self.whole { !visible } else { actual.as_deref() == Some(&[]) },
            "alpha": alpha,
            "top": top(self.hwnd),
            "taskbar": tab,
            "toolWindow": tool,
            "taskbarWanted": tab && !tool && (!self.whole || visible),
            "assume": self.assume,
            "regionReadable": actual.is_some(),
            "defaultFrame": self.default_frame,
            "nc": self.nc,
            "ncActive": self.attr(1),
        }))
    }
}
