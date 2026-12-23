//! The out-of-context callback runs on our pump thread. Queue hints only:
//! the controller re-reads the real HWND state outside the callback.
use super::*;
use windows_sys::Win32::{System::Threading::GetCurrentThreadId, UI::Accessibility::*};

const SOURCE: u32 = WM_APP + 34;
pub(super) const REFRESH: u32 = WM_APP + 35;

pub(in crate::ui) struct Watch(HWINEVENTHOOK);

impl Watch {
    pub fn new(a: &Lease) -> Self {
        // Crops must check their mask at the normal cadence anyway. Listening
        // to our own SetWindowRgn notifications only adds duplicate work.
        if !a.whole {
            return Self(null_mut());
        }
        // SAFETY: no injected code or borrowed context. A null hook keeps the
        // original polling cadence on desktops where observation is unavailable.
        Self(unsafe {
            SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_LOCATIONCHANGE,
                null_mut(),
                Some(notify),
                a.pid,
                a.tid,
                WINEVENT_OUTOFCONTEXT,
            )
        })
    }
    pub fn active(&self) -> bool {
        !self.0.is_null()
    }

    pub fn matches(&self, m: &MSG, a: &Lease) -> bool {
        self.active()
            && m.hwnd.is_null()
            && m.message == SOURCE
            && m.wParam == self.0 as usize
            && m.lParam == a.hwnd
    }
}

unsafe extern "system" fn notify(
    hook: HWINEVENTHOOK,
    event: u32,
    h: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object == OBJID_WINDOW
        && child == 0
        && matches!(
            event,
            EVENT_OBJECT_SHOW
                | EVENT_OBJECT_HIDE
                | EVENT_OBJECT_LOCATIONCHANGE
                | EVENT_OBJECT_DESTROY
        )
    {
        // SAFETY: scalar notification only. The timer also covers lost hints.
        unsafe {
            PostThreadMessageW(GetCurrentThreadId(), SOURCE, hook as usize, h as isize);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.active() {
            // SAFETY: owned hook; dropped on the installing UI thread.
            unsafe {
                UnhookWinEvent(self.0);
            }
        }
    }
}
