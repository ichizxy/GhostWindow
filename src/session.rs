//! Run a single guarded lease. Only the interactive picker retries after recovery.
use crate::{
    Rect, Res, check,
    controller::Controller,
    runtime::trace,
    source::{self, Lease},
    ui,
};

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CropPolicy {
    KnownRegion,
    AssumeRect,
    DefaultFrame,
}
impl CropPolicy {
    pub fn prepare(&self, a: &mut Lease) -> Res {
        check(!a.assume || *self != Self::KnownRegion, "confirm_rectangle")?;
        if *self == Self::DefaultFrame {
            check(a.can_default(), "unsupported_frame")?;
            a.default_frame = true;
        }
        Ok(())
    }
}

pub enum Launch {
    Whole,
    Attach(Rect, CropPolicy),
}

pub fn interactive(initial: &[(u32, isize)]) -> Res {
    source::recover(0)?;
    let result = ui::manage(initial, None);
    source::recover(0)?;
    result
}
pub fn review(method: source::freeze::Method, target: &str) -> Res {
    let result = ui::manage(&[], Some((method, target)));
    source::recover(0)?;
    result
}

pub fn run(mut a: Lease, launch: Launch) -> Res {
    let saved = a.save();
    let token = a.token;
    trace(
        token,
        "start",
        if a.whole {
            "whole"
        } else if a.was_maximized {
            "crop_maximized"
        } else {
            "crop"
        },
    );
    let run = || -> Res {
        saved?;
        let guard = source::Guard::start(&a)?;
        if a.was_minimized {
            a.expand()?
        }
        // GUI selection never enables automatic hiding. --whole opts in.
        let (crop, auto_hide) = match launch {
            Launch::Whole => (None, true),
            Launch::Attach(rect, policy) => {
                policy.prepare(&mut a)?;
                (Some(rect), false)
            }
        };
        if a.was_minimized || a.default_frame {
            a.commit_expanded()?
        }
        ui::run(&mut Controller::new(a, guard), crop, auto_hide)
    };
    let result = run();
    trace(
        token,
        "session_end",
        result.as_ref().err().map_or("released", String::as_str),
    );
    if token != 0 {
        source::recover(token).inspect_err(|err| trace(token, "recovery_failed", err))?;
    }
    match result {
        // Historically these automatic stops complete a CLI session successfully.
        Err(e)
            if matches!(
                e.as_str(),
                "guard_exited" | "source_lost" | "source_minimized" | "placement_changed"
            ) =>
        {
            Ok(())
        }
        other => other,
    }
}
