//! Layering is opt-in and only applied to initially non-layered windows.
//! The guard can undo the style change without the controller's preferences.
use super::*;
use crate::keys::{Preferences, Strategy};

impl Lease {
    pub(super) fn style(&self) -> u32 {
        // SAFETY: read-only style query; writes independently recheck identity.
        unsafe { GetWindowLongW(self.h(), GWL_EXSTYLE) as u32 }
    }
    pub(super) fn current_alpha(&self) -> Option<u8> {
        if self.style() & WS_EX_LAYERED == 0 {
            return None;
        }
        let mut value = 0;
        let mut flags = 0;
        // SAFETY: valid outputs owned by this call; no color key requested.
        let ok =
            unsafe { GetLayeredWindowAttributes(self.h(), null_mut(), &mut value, &mut flags) };
        (ok != 0 && flags & LWA_ALPHA != 0).then_some(value)
    }
    fn change_layer(&self, enable: bool) -> Res {
        self.identity(true)?;
        check(self.ex as u32 & WS_EX_LAYERED == 0, "opacity")?;
        let style = self.style();
        let wanted = if enable {
            style | WS_EX_LAYERED
        } else {
            style & !WS_EX_LAYERED
        };
        if style != wanted {
            // SAFETY: verified lease; preserve all unrelated live style bits.
            unsafe {
                SetWindowLongW(self.h(), GWL_EXSTYLE, wanted as i32);
            }
            check(
                self.style() & WS_EX_LAYERED == wanted & WS_EX_LAYERED,
                "opacity",
            )?;
        }
        Ok(())
    }
    pub(super) fn write_alpha(&self, alpha: u8) -> Res {
        self.identity(true)?;
        // SAFETY: only called on a layer added by this lease.
        check(
            unsafe { SetLayeredWindowAttributes(self.h(), 0, alpha, LWA_ALPHA) } != 0
                && self.current_alpha() == Some(alpha),
            "opacity",
        )
    }
    pub(super) fn restore_layer(&self) -> Res {
        if !self.has("layer") {
            return Ok(());
        }
        self.change_layer(false)?;
        // SAFETY: refresh the application and frame after removing layering.
        unsafe {
            RedrawWindow(
                self.h(),
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
            );
        }
        self.remove("layer")
    }
    pub fn configure_visuals(&mut self, p: &Preferences) -> Res {
        if p.hide_switcher != self.no_switcher {
            self.switcher(p.hide_switcher)?;
        }
        let alpha_hide = p.strategy == Strategy::Alpha;
        let opacity = ((u16::from(p.opacity) * 255 + 50) / 100) as u8;
        if self.alpha_hide == alpha_hide && self.opacity == opacity {
            return Ok(());
        }
        if !alpha_hide && opacity == 255 && self.opacity == 0 {
            self.opacity = 255;
            return Ok(());
        }
        let hidden = self.hidden;
        if alpha_hide || opacity != 255 {
            if !self.has("layer") {
                check(self.style() & WS_EX_LAYERED == 0, "opacity")?;
                self.mark("layer")?;
                self.change_layer(true)?;
            }
            // Changing a hidden native window to alpha: clear the native
            // mask only after making the new layer completely transparent.
            if alpha_hide && hidden {
                self.write_alpha(0)?;
                if !self.alpha_hide {
                    self.show(true)?;
                }
            }
        }
        if self.alpha_hide && !alpha_hide && hidden {
            self.alpha_hide = false;
            self.hidden = false;
            self.show(false)?;
        }
        if !alpha_hide && opacity == 255 {
            self.restore_layer()?;
        } else if !alpha_hide || !hidden {
            self.write_alpha(opacity)?;
        }
        self.opacity = opacity;
        self.alpha_hide = alpha_hide;
        self.hidden = hidden;
        Ok(())
    }
}
