//! 仅供同包两个入口之间的受管预览使用。普通 preview 没有管理管道。
use ghost_win32::WindowSnapshot;
use serde::{Deserialize, Serialize};

pub const PARK: u8 = b'P';
pub const RESTORE: u8 = b'R';

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub id: u64,
    pub hwnd: u64,
    pub pid: u32,
    pub created_at: u64,
    thread: u32,
    class: String,
}

impl Binding {
    pub fn selected(id: u64, window: &WindowSnapshot) -> Option<Self> {
        let value = Self {
            id,
            hwnd: window.hwnd,
            pid: window.process.pid,
            created_at: window.process.created_at?,
            thread: window.thread_id,
            class: window.class.clone(),
        };
        (id != 0
            && value.hwnd != 0
            && value.pid != 0
            && value.created_at != 0
            && value.thread != 0
            && !value.class.is_empty()
            && !value.class.starts_with("GhostWindow."))
        .then_some(value)
    }

    pub fn matches(&self, window: &WindowSnapshot) -> bool {
        Self::selected(self.id, window).as_ref() == Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghost_core::Viewport;
    use ghost_input::{Event, Proxy, Source};
    use ghost_win32::{Bounds, Placement, ProcessInfo};
    use std::rc::Rc;

    fn snapshot() -> WindowSnapshot {
        let bounds = Bounds {
            left: 0,
            top: 0,
            right: 320,
            bottom: 240,
        };
        WindowSnapshot {
            hwnd: 42,
            owner_hwnd: None,
            thread_id: 7,
            title: String::new(),
            class: "Test".into(),
            process: ProcessInfo {
                pid: 3,
                created_at: Some(17),
                image: None,
                error: None,
            },
            visible: true,
            minimized: false,
            maximized: false,
            cloaked: Some(false),
            topmost: false,
            style: 0,
            ex_style: 0,
            bounds,
            frame: Some(bounds),
            client: Some(bounds),
            placement: Placement {
                flags: 0,
                show_cmd: 1,
                normal: bounds,
                min_position: [0; 2],
                max_position: [0; 2],
            },
            monitor: String::new(),
            monitor_dpi: 96,
            window_dpi: 96,
        }
    }

    #[test]
    fn identity_is_stable_across_title_changes_but_not_handle_reuse() {
        let mut current = snapshot();
        let choice = Binding::selected(2, &current).unwrap();
        current.title = "changed".into();
        assert!(choice.matches(&current));
        current.process.created_at = Some(18);
        assert!(!choice.matches(&current));
        current = snapshot();
        current.thread_id = 8;
        assert!(!choice.matches(&current));
        current = snapshot();
        current.class = "GhostWindow.Preview".into();
        assert!(Binding::selected(2, &current).is_none());
    }

    #[test]
    fn cancelling_a_lease_transition_keeps_a_static_frame_interactive() {
        // 未投递任何输入，因而 Cancel 不会访问真实窗口。
        let proxy = Proxy::new(Rc::new(Source::new(&snapshot())), true);
        let image = (320, 240);
        let client = (160, 120);
        let layout = Viewport::fit(image, None, client).unwrap();
        let revision = proxy.revision();
        proxy.presented(revision, image, client, layout);
        for _ in 0..2 {
            proxy.input(Event::Cancel);
            assert_eq!(proxy.revision(), revision);
            assert!(proxy.enabled() && !proxy.needs_layout(image, client, layout));
        }
        proxy.input(Event::Invalidate);
        assert!(proxy.needs_layout(image, client, layout));
    }
}
