//! 一次预览只有一个源。即使所有视图都隐藏，也只在事件循环结束时交回租约。
use crate::Failure;
use ghost_window::{ParkingExit, QueryError};
use serde_json::{Value, json};

const RECOVER: &str =
    "未能确认源窗口已还原，请保留恢复记录，稍后运行同目录的 ghost-watchdog --recover";

pub(super) enum Parking<L> {
    Off,
    Waiting,
    Failed(QueryError),
    Active { lease: L, at: u64 },
}

impl<L> Parking<L> {
    pub fn new(requested: bool) -> Self {
        if requested { Self::Waiting } else { Self::Off }
    }

    pub fn after_action(
        &mut self,
        visible_content: bool,
        presented: u64,
        start: impl FnOnce() -> Result<L, QueryError>,
    ) -> Result<(), QueryError> {
        if !matches!(self, Self::Waiting) || !visible_content {
            return Ok(());
        }
        match start() {
            Ok(lease) => {
                *self = Self::Active {
                    lease,
                    at: presented,
                };
                Ok(())
            }
            Err(error) => {
                *self = Self::Failed(error);
                Err(error)
            }
        }
    }

    /// 不根据消息泵退出原因猜测恢复结果；包括源关闭在内都以监护进程答复为准。
    pub fn finish(
        self,
        release: impl FnOnce(L) -> (u32, Result<ParkingExit, QueryError>),
    ) -> Result<Report, Failure> {
        match self {
            Self::Off => Ok(Report::Off),
            Self::Waiting => Ok(Report::NotApplied),
            Self::Failed(error) => {
                if error.operation == "parking.recovery" {
                    return Err(Report::Unconfirmed.failure("restore_failed", RECOVER, error));
                }
                let message = match error.operation {
                    "parking.foreground" => "请先切换到其他窗口，再停放源窗口",
                    "parking.watchdog" if error.code == 2 => "找不到同目录下的 ghost-watchdog.exe",
                    "parking.busy" => "原窗口已被接管",
                    "parking.unsupported" => "原窗口不支持透明停放",
                    _ => "无法停放源窗口",
                };
                Err(Report::StartFailed.failure("park_failed", message, error))
            }
            Self::Active { lease, at } => {
                let (pid, result) = release(lease);
                let report = |exit| Report::Applied { pid, at, exit };
                match result {
                    Ok(exit) => Ok(report(Some(exit))),
                    Err(error) => Err(report(None).failure("restore_failed", RECOVER, error)),
                }
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum Report {
    Off,
    NotApplied,
    StartFailed,
    // Ready 前可能已写入部分样式，且没有恢复确认，不能报告为未应用。
    Unconfirmed,
    Applied {
        pid: u32,
        at: u64,
        exit: Option<ParkingExit>,
    },
}

impl Report {
    fn failure(self, kind: &'static str, message: &'static str, error: QueryError) -> Failure {
        Failure {
            kind,
            message,
            detail: Some(error),
            parking: Some(self),
        }
    }

    pub fn json(&self) -> Value {
        let (outcome, applied, pid, at) = match self {
            Self::Off | Self::NotApplied => ("not_applied", Some(false), None, None),
            Self::StartFailed => ("start_failed", Some(false), None, None),
            Self::Unconfirmed => ("restore_failed", None, None, None),
            Self::Applied { pid, at, exit } => {
                let name = match exit {
                    Some(ParkingExit::Restored) => "restored",
                    Some(ParkingExit::SourceGone) => "source_gone",
                    Some(ParkingExit::Activated) => "activated",
                    None => "restore_failed",
                };
                (name, Some(true), Some(pid), Some(at))
            }
        };
        let mut result = json!({
            "requested": !matches!(self, Self::Off),
            "applied": applied,
            "outcome": outcome,
            "watchdog_pid": pid,
            "presented_before_park": at,
        });
        if outcome == "restore_failed" {
            result["recovery_command"] = json!("ghost-watchdog --recover");
        }
        result
    }

    pub fn summary(&self) -> &'static str {
        match self {
            Self::NotApplied => "，未停放源窗口",
            Self::Applied {
                exit: Some(ParkingExit::Restored),
                ..
            } => "，源窗口已还原",
            Self::Applied {
                exit: Some(ParkingExit::Activated),
                ..
            } => "，源窗口已在激活时还原",
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_or_no_visible_content_never_changes_the_source() {
        for requested in [false, true] {
            let mut parking = Parking::<()>::new(requested);
            parking
                .after_action(!requested, 0, || unreachable!())
                .unwrap();
            let report = parking.finish(|_| unreachable!()).unwrap();
            assert_eq!(
                report.json(),
                json!({
                    "requested": requested, "applied": false, "outcome": "not_applied",
                    "watchdog_pid": null, "presented_before_park": null,
                })
            );
        }
    }

    #[test]
    fn one_lease_survives_copy_hide_resume_and_nonfinal_close() {
        for (exit, expected) in [
            (ParkingExit::Restored, "restored"),
            (ParkingExit::SourceGone, "source_gone"),
            (ParkingExit::Activated, "activated"),
        ] {
            let mut parking = Parking::new(true);
            parking.after_action(false, 0, || unreachable!()).unwrap();
            parking.after_action(true, 1, || Ok(73)).unwrap();
            for (content, count) in [(true, 1), (false, 1), (true, 2), (true, 3)] {
                parking
                    .after_action(content, count, || unreachable!())
                    .unwrap();
            }
            let report = parking.finish(|lease| (lease, Ok(exit))).unwrap();
            assert_eq!(
                report.json(),
                json!({
                    "requested": true, "applied": true, "outcome": expected,
                    "watchdog_pid": 73, "presented_before_park": 1,
                })
            );
        }
    }

    #[test]
    fn failed_rollback_before_ready_does_not_claim_the_source_was_untouched() {
        let error = QueryError {
            operation: "parking.recovery",
            code: 1460,
        };
        let mut parking = Parking::<()>::new(true);
        assert_eq!(parking.after_action(true, 1, || Err(error)), Err(error));
        let failure = parking.finish(|_| unreachable!()).unwrap_err();
        assert_eq!(failure.kind, "restore_failed");
        assert_eq!(failure.detail, Some(error));
        assert!(failure.message.contains("ghost-watchdog --recover"));
        assert_eq!(
            failure.parking.unwrap().json(),
            json!({
                "requested": true, "applied": null, "outcome": "restore_failed",
                "watchdog_pid": null, "presented_before_park": null,
                "recovery_command": "ghost-watchdog --recover",
            })
        );
    }

    #[test]
    fn startup_and_restore_failures_retain_the_operation_and_distinct_application_state() {
        let error = QueryError {
            operation: "parking.test",
            code: 5,
        };
        let mut denied = Parking::<()>::new(true);
        assert_eq!(denied.after_action(true, 1, || Err(error)), Err(error));
        let failure = denied.finish(|_| unreachable!()).unwrap_err();
        assert_eq!(failure.kind, "park_failed");
        assert_eq!(failure.detail, Some(error));
        let report = failure.parking.unwrap().json();
        assert_eq!(report["outcome"], "start_failed");
        assert_eq!(report["applied"], false);

        let mut interrupted = Parking::new(true);
        interrupted.after_action(true, 2, || Ok(91)).unwrap();
        let failure = interrupted.finish(|pid| (pid, Err(error))).unwrap_err();
        assert_eq!(failure.kind, "restore_failed");
        assert_eq!(failure.detail, Some(error));
        let report = failure.parking.unwrap().json();
        assert_eq!(report["outcome"], "restore_failed");
        assert_eq!(report["applied"], true);
        assert_eq!(report["watchdog_pid"], 91);
        assert_eq!(report["recovery_command"], "ghost-watchdog --recover");
    }
}
