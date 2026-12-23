//! The shell classifies top-level windows when they become visible.
//! Keep the temporary hide distinct from both whole and crop masks.
use super::*;

const MASK: u32 = WS_EX_TOOLWINDOW | WS_EX_APPWINDOW;
const KEEP: u32 = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;

impl Lease {
    fn shell_refresh(&self, flag: u32) -> Res {
        self.identity(true)?;
        // SAFETY: the lease owns this transition; never change position, size or focus.
        check(
            unsafe { SetWindowPos(self.h(), null_mut(), 0, 0, 0, 0, KEEP | flag) } != 0,
            "switcher",
        )
    }

    pub(super) fn switcher(&mut self, hide: bool) -> Res {
        self.identity(true)?;
        self.ping()?;
        let original = self.ex as u32 & MASK;
        check(original & WS_EX_TOOLWINDOW == 0, "switcher")?;
        let target = if hide { WS_EX_TOOLWINDOW } else { original };
        if hide {
            check(self.style() & MASK == original, "switcher")?;
            self.mark("switcher")?;
        }
        if self.visible() && self.style() & MASK != target {
            self.mark("switchshow")?;
            self.shell_refresh(SWP_HIDEWINDOW)?;
            check(!self.visible(), "switcher")?;
        }
        self.identity(true)?;
        let style = self.style();
        if style & MASK != target {
            // SAFETY: only the two journaled bits change; retain topmost and layering.
            unsafe {
                SetWindowLongW(self.h(), GWL_EXSTYLE, ((style & !MASK) | target) as i32);
            }
        }
        self.shell_refresh(SWP_FRAMECHANGED)?;
        if self.has("switchshow") {
            if !self.visible() {
                self.shell_refresh(SWP_SHOWWINDOW)?;
            }
            self.identity(true)?;
            check(self.visible(), "switcher")?;
            self.remove("switchshow")?;
        }
        check(self.style() & MASK == target, "switcher")?;
        self.no_switcher = hide;
        if !hide {
            self.remove("switcher")?;
            if self.no_tab {
                self.taskbar(false)?;
            }
        }
        Ok(())
    }
}
