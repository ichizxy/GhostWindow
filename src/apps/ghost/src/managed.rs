//! 一源一条匿名管道。后台只唤醒，启停租约和回报均在预览主线程串行完成。
use crate::{
    Failure,
    parking::{Parking, Report},
};
use ghost_core::SourceId;
use ghost_input::Source;
use ghost_win32::PreviewWake;
use ghost_window::{PreviewLoop, QueryError, SourceParking, WindowSnapshot};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

enum Request {
    Park,
    Restore,
    Finished(u64),
}

impl Request {
    // 旧看护在交还后才送达的通知不能还掉下一次停放，也不能打断新拖动。
    fn applies(&self, revision: u64, active: bool) -> bool {
        match self {
            Self::Finished(old) => active && *old == revision,
            Self::Park => !active,
            Self::Restore => active,
        }
    }
}

struct Link {
    tx: Sender<Request>,
    rx: Receiver<Request>,
    revision: u64,
    ready: bool,
}

impl Link {
    fn listen(wake: PreviewWake) -> Result<Self, Failure> {
        let (tx, rx) = mpsc::channel();
        let commands = tx.clone();
        thread::Builder::new()
            .name("tray-control".into())
            .spawn(move || {
                for byte in io::stdin().lock().bytes() {
                    let request = match byte {
                        Ok(ghost::PARK) => Request::Park,
                        Ok(ghost::RESTORE) => Request::Restore,
                        _ => break,
                    };
                    if commands.send(request).is_err() {
                        return;
                    }
                    wake.management();
                }
                // 主动关组与父进程退出共享 EOF；即使卡在驱动中，也不能永久占着停放。
                wake.shutdown();
                thread::sleep(Duration::from_secs(10));
                std::process::exit(1);
            })
            .map_err(|_| Failure::new("tray_channel", "无法监听托盘命令"))?;
        Ok(Self {
            tx,
            rx,
            revision: 0,
            ready: false,
        })
    }

    fn finished(&mut self, wake: PreviewWake) -> impl FnOnce() + Send + 'static {
        self.revision += 1;
        let revision = self.revision;
        let tx = self.tx.clone();
        move || {
            if tx.send(Request::Finished(revision)).is_ok() {
                wake.management();
            }
        }
    }
}

type Outcome = Result<Report, Failure>;

fn release(lease: SourceParking) -> (u32, Result<ghost_window::ParkingExit, QueryError>) {
    (lease.watchdog_pid(), lease.finish())
}

pub struct Leases<'a> {
    original: &'a WindowSnapshot,
    source: SourceId,
    pump: &'a PreviewLoop,
    parking: Parking<SourceParking>,
    last: Option<Outcome>,
    link: Option<Link>,
}

impl<'a> Leases<'a> {
    pub fn new(
        original: &'a WindowSnapshot,
        source: SourceId,
        pump: &'a PreviewLoop,
        park: bool,
        managed: bool,
    ) -> Result<Self, Failure> {
        Ok(Self {
            original,
            source,
            pump,
            parking: Parking::new(park),
            last: None,
            link: managed.then(|| Link::listen(pump.wake())).transpose()?,
        })
    }

    fn notify(&self, action: &str, failure: Option<&Failure>) {
        let watchdog_pid = match &self.parking {
            Parking::Active { lease, .. } => Some(lease.watchdog_pid()),
            _ => None,
        };
        let parked = if failure.is_some_and(|e| e.kind == "restore_failed") {
            None
        } else {
            Some(watchdog_pid.is_some())
        };
        let event = json!({
            "tray":action, "parked":parked, "watchdog_pid":watchdog_pid,
            "error":failure.map(|e| e.kind), "message":failure.map(|e| e.message),
            "parking":failure.and_then(|e|e.parking.as_ref()).map(Report::json),
        });
        let _ = writeln!(io::stderr().lock(), "{event}");
    }

    pub fn after_action(
        &mut self,
        ready: bool,
        presented: u64,
        target: &Source,
    ) -> Result<(), QueryError> {
        self.parking.after_action(ready, presented, || {
            let lease = if let Some(link) = &mut self.link {
                SourceParking::start_notified(
                    self.original,
                    self.source,
                    link.finished(self.pump.wake()),
                )
            } else {
                SourceParking::start(self.original, self.source)
            }?;
            lease.bind_proxy(target);
            Ok(lease)
        })?;
        if ready
            && let Some(link) = &mut self.link
            && !link.ready
        {
            link.ready = true;
            self.notify("ready", None);
        }
        Ok(())
    }

    pub fn manage(
        &mut self,
        visible: bool,
        presented: u64,
        target: &Source,
        cancel_input: impl Fn(),
    ) {
        while let Some(link) = &self.link
            && let Ok(request) = link.rx.try_recv()
        {
            let active = matches!(self.parking, Parking::Active { .. });
            if !link.ready || !request.applies(link.revision, active) {
                continue;
            }
            match request {
                Request::Park => {
                    if !visible {
                        self.notify(
                            "park",
                            Some(&Failure::new(
                                "not_visible",
                                "请先显示浮窗画面，再停放原窗口",
                            )),
                        );
                        continue;
                    }
                    cancel_input();
                    self.parking = Parking::new(true);
                    if self.after_action(true, presented, target).is_ok() {
                        self.last = None;
                        self.notify("park", None);
                    } else {
                        self.complete("park");
                    }
                }
                Request::Restore | Request::Finished(_) => {
                    cancel_input();
                    self.complete("restore");
                }
            }
        }
    }

    fn complete(&mut self, action: &str) {
        let result = std::mem::replace(&mut self.parking, Parking::Off).finish(release);
        self.notify(action, result.as_ref().err());
        if !matches!(&result, Err(failure) if failure.kind == "park_failed") {
            self.last = Some(result);
        }
    }

    pub fn finish(self) -> Outcome {
        self.last.unwrap_or_else(|| self.parking.finish(release))
    }
}

#[test]
fn early_watchdog_exit_cancels_input_only_for_the_current_lease() {
    assert!(Request::Finished(3).applies(3, true));
    assert!(!Request::Finished(3).applies(3, false));
    assert!(!Request::Finished(3).applies(4, true));
    assert!(Request::Restore.applies(3, true));
    assert!(!Request::Restore.applies(3, false));
    assert!(Request::Park.applies(3, false));
    assert!(!Request::Park.applies(3, true));
}
