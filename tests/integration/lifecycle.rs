use ghost_core::*;
use ghost_process::{Controller, SuspendBackend};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const KEY: ProcessKey = ProcessKey {
    pid: 7,
    created_at: 12,
};
const A: SourceId = SourceId {
    hwnd: 1,
    generation: 1,
};
const B: SourceId = SourceId {
    hwnd: 2,
    generation: 1,
};
const DELAY: Duration = Duration::from_millis(500);

fn config(mode: Mode) -> ghost_protocol::ViewConfig {
    ViewConfig {
        mode,
        delay: DELAY,
        crop: None,
        bounds: Rect {
            x: -100,
            y: 0,
            width: 100u32.try_into().unwrap(),
            height: 50u32.try_into().unwrap(),
        },
        click_through: true,
        topmost: true,
    }
}

#[test]
fn shared_source_is_released_only_once() {
    let mut s = ProcessSession::new(KEY);
    let v = config(Mode::Ghost);
    assert!(s.attach(A, ViewId(1), v).unwrap());
    assert!(!s.attach(A, ViewId(2), v).unwrap());
    assert_eq!(s.attach(B, ViewId(1), v), Err(AttachError::DuplicateView));
    assert_eq!(s.detach(ViewId(1)), Detach::ViewOnly);
    assert_eq!(s.detach(ViewId(2)), Detach::LastView(A));
    assert_eq!(s.detach(ViewId(2)), Detach::Unknown);
    assert_eq!(
        s.target(Instant::now(), FreezePermit::Verified),
        Target::Running
    );
}

#[test]
fn stale_events_cannot_remove_reused_hwnd() {
    let mut s = ProcessSession::new(KEY);
    let new = SourceId { generation: 2, ..A };
    let v = config(Mode::Still);
    s.attach(A, ViewId(1), v).unwrap();
    assert_eq!(s.attach(new, ViewId(2), v), Err(AttachError::StaleWindow));
    s.source_destroyed(A).unwrap();
    s.attach(new, ViewId(2), v).unwrap();
    assert!(s.source_destroyed(A).is_none());
    assert_eq!(s.process_exited().len(), 1);
    assert!(s.exited());
    assert_eq!(s.attach(A, ViewId(3), v), Err(AttachError::Exited));
}

#[test]
fn display_and_freeze_are_independent() {
    let t = Instant::now();
    for (mode, display, target) in [
        (Mode::Always, Display::Live, Target::Running),
        (Mode::Ghost, Display::Hidden, Target::Running),
        (Mode::Still, Display::Cached, Target::Suspended),
        (Mode::Freeze, Display::Hidden, Target::Suspended),
    ] {
        let mut s = ProcessSession::new(KEY);
        s.attach(A, ViewId(1), config(mode)).unwrap();
        let v = s.view_mut(ViewId(1)).unwrap();
        v.set_active(false, t);
        v.set_active(false, t + DELAY / 2);
        assert_eq!(v.display(), display);
        assert_eq!(
            s.target(t + DELAY / 2, FreezePermit::Verified),
            Target::Running
        );
        assert_eq!(s.target(t + DELAY, FreezePermit::Denied), Target::Running);
        assert_eq!(s.target(t + DELAY, FreezePermit::Verified), target);
        s.view_mut(ViewId(1)).unwrap().set_active(true, t + DELAY);
        assert_eq!(
            s.target(t + DELAY * 2, FreezePermit::Verified),
            Target::Running
        );
    }
}

#[derive(Default)]
struct Mock {
    calls: Rc<RefCell<Vec<&'static str>>>,
    fail_once: bool,
}
impl SuspendBackend for Mock {
    type Lease = ProcessKey;
    type Error = ();
    fn acquire(&mut self, key: ProcessKey) -> Result<ProcessKey, ()> {
        assert_eq!(key, KEY);
        self.calls.borrow_mut().push("freeze");
        Ok(key)
    }
    fn release(&mut self, lease: &mut ProcessKey) -> Result<(), ()> {
        assert_eq!(*lease, KEY);
        if std::mem::take(&mut self.fail_once) {
            return Err(());
        }
        self.calls.borrow_mut().push("wake");
        Ok(())
    }
}

#[test]
fn all_windows_vote_and_failed_recovery_is_retried_before_detach() {
    let backend = Mock {
        fail_once: true,
        ..Mock::default()
    };
    let calls = backend.calls.clone();
    let mut c = Controller::new(KEY, backend);
    let t = Instant::now();
    for (i, source) in [A, A, B].into_iter().enumerate() {
        c.session_mut()
            .attach(source, ViewId(i as u64), config(Mode::Freeze))
            .unwrap();
    }
    for i in 0..3 {
        c.session_mut()
            .view_mut(ViewId(i))
            .unwrap()
            .set_active(false, t);
        c.update(t + DELAY, FreezePermit::Verified).unwrap();
        assert_eq!(c.owns_suspend(), i == 2);
    }
    c.update(t + DELAY, FreezePermit::Verified).unwrap();
    assert_eq!(c.detach(ViewId(0)).unwrap(), Detach::ViewOnly);
    assert!(c.owns_suspend());
    assert!(c.detach(ViewId(2)).is_err());
    assert!(c.owns_suspend());
    assert_eq!(c.session().sources().len(), 2);

    assert_eq!(c.detach(ViewId(2)).unwrap(), Detach::LastView(B));
    drop(c);
    assert_eq!(*calls.borrow(), ["freeze", "wake"]);
}

#[test]
fn hidden_region_uses_half_open_desktop_bounds() {
    let r = config(Mode::Ghost).bounds;
    assert!(ghost_sensor::contains(r, -100, 0));
    assert!(!ghost_sensor::contains(r, 0, 0));
    assert!(!ghost_sensor::contains(r, -1, 50));
}
