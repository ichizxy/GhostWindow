//! CLI syntax, JSON responses and routing. Active-session queries bypass the writer lock.
use crate::{
    Rect, Res, check, i18n, ipc, keys, runtime,
    session::{self, CropPolicy, Launch},
    source::{self, Lease},
};
use serde_json::{Value, json};

fn status(brief: bool) -> Res<Value> {
    match source::records()?.as_slice() {
        [slot] => snapshot(&Lease::load_at(*slot)?, brief),
        [] => {
            let freeze = freeze_status()?;
            if freeze == json!([]) {
                Ok(json!({"pending":false}))
            } else {
                Ok(json!({"pending":true,"freeze":freeze}))
            }
        }
        _ => Err("multiple_sessions".into()),
    }
}
fn freeze_status() -> Res<Value> {
    source::freeze::records()?
        .into_iter()
        .map(source::freeze::status)
        .collect::<Res<Vec<_>>>()
        .map(Value::Array)
}
fn snapshot(a: &Lease, brief: bool) -> Res<Value> {
    let mut state = a.status()?;
    ipc::snapshot(a, &mut state, brief);
    if a.managed {
        state["rule"] = json!(ipc::rule(a).ok());
        if source::freeze::recorded(a.token)? {
            state["freeze"] = source::freeze::status(a.token)?;
        }
    }
    if !brief {
        state["settings"] = json!(keys::load().ok().map(|cfg| cfg.settings));
    }
    Ok(state)
}

fn number<T: std::str::FromStr>(s: &str) -> Res<T> {
    s.parse().map_err(|_| "usage".into())
}
fn control(args: &[String]) -> Res<(u32, isize)> {
    if args[0] == "--move" {
        let x: i16 = number(&args[2])?;
        let y: i16 = number(&args[3])?;
        return Ok((ipc::MOVE, (x as u16 as isize) | ((y as isize) << 16)));
    }
    let id = match args[2].as_str() {
        "hover" => ipc::HOVER,
        "hold" => ipc::HOLD,
        "taskbar" => ipc::TASKBAR,
        "show" => ipc::SHOW,
        "pin" => ipc::PIN,
        "toolbar" => ipc::TOOLBAR,
        _ => return Err("usage".into()),
    };
    check(matches!(args[3].as_str(), "on" | "off"), "usage")?;
    Ok((id, isize::from(args[3] == "on")))
}

fn crop_policy(flags: &[String]) -> Res<CropPolicy> {
    match flags {
        [] => Ok(CropPolicy::KnownRegion),
        [flag] if flag == "--assume-rect" => Ok(CropPolicy::AssumeRect),
        [rect, frame] if rect == "--assume-rect" && frame == "--default-frame" => {
            Ok(CropPolicy::DefaultFrame)
        }
        _ => Err("usage".into()),
    }
}

pub fn dispatch(args: &[String]) -> Res<Option<Value>> {
    let cmd = args.first().map_or("", String::as_str);
    let n = args.len();
    if cmd == "--windows" && n <= 2 {
        let pid: Option<u32> = args.get(1).map(|s| number(s)).transpose()?;
        let rows = crate::ui::picker::for_pid(pid)
            .into_iter()
            .filter(|r| r.a.identity(false).is_ok())
            .map(|r| {
                let a = &r.a;
                json!({"id":ipc::panel::id(a),"pid":a.pid,"hwnd":a.hwnd,"title":r.title,"app":a.app,
                "minimized":a.was_minimized,"maximized":a.was_maximized,
                "bounds":if a.was_minimized {None}else{source::bounds(a.hwnd).ok()},
                "elevated":a.elevation_known.then_some(a.elevated)})
            })
            .collect::<Vec<_>>();
        return Ok(Some(Value::Array(rows)));
    }
    if args == ["--tray-icon"] {
        return Ok(Some(keys::tray_icon(None)?.status()));
    }
    if args == ["--profiles"] {
        return Ok(Some(json!(crate::profiles::load()?)));
    }
    if args == ["--language"] {
        return Ok(Some(i18n::status()));
    }
    std::fs::create_dir_all(runtime::dir()).map_err(|_| "permission")?;
    match (cmd, n) {
        ("--freeze-status", 1) => return freeze_status().map(Some),
        ("--freeze", 3 | 4) => {
            use source::freeze::{self, Method};
            let target = &args[2];
            let (method, scope) = match args[1].as_str() {
                mode @ ("direct" | "state") => {
                    let method = if mode == "state" {
                        Method::State
                    } else {
                        Method::Direct
                    };
                    check(method.supported(), "freeze_unsupported")?;
                    let mut a = ipc::panel::Add {
                        id: target.clone(),
                        crop: None,
                    }
                    .target()?;
                    freeze::validate_existing(&mut a, method)?;
                    (
                        method,
                        json!({"id":target,"pid":a.pid,"image":a.image,"title":crate::ui::window_caption(a.hwnd as _)}),
                    )
                }
                "job" => {
                    freeze::path_ok(target)?;
                    let tree = freeze::is_chrome(target);
                    (
                        Method::Job,
                        json!({"image":target,"maxMembers":(!tree).then_some(1),"includesChildren":tree,"isolatedProfile":tree}),
                    )
                }
                _ => return Err("usage".into()),
            };
            if n == 3 {
                return Ok(Some(
                    json!({"method":method,"target":scope,"risk":method.risk(target),"warning":rust_i18n::t!("freeze_save"),"requiresReview":true,"freezeEnabled":keys::load()?.freeze_enabled}),
                ));
            }
            check(args[3] == "--review", "usage")?;
            let _lock = runtime::lock(200)?;
            check(keys::load()?.freeze_enabled, "freeze_disabled")?;
            check(!source::pending(), "pending")?;
            session::review(method, target)?;
            return Ok(None);
        }
        ("--add", _) => {
            let crop = match args {
                [_, _] => None,
                [_, _, flag, x, y, w, h, flags @ ..] if flag == "--crop" => {
                    let area = Rect {
                        x: number(x)?,
                        y: number(y)?,
                        w: number(w)?,
                        h: number(h)?,
                    };
                    check(
                        area.x >= 0 && area.y >= 0 && area.w >= 16 && area.h >= 16,
                        "crop_range",
                    )?;
                    Some((area, crop_policy(flags)?))
                }
                _ => return Err("usage".into()),
            };
            let a = ipc::panel::add(ipc::panel::Add {
                id: args[1].clone(),
                crop,
            })?;
            return snapshot(&a, false).map(Some);
        }
        ("--keys", 1) => return Ok(Some(json!({ "bindings": keys::load()?.bindings }))),
        ("--settings", 1) => return Ok(Some(json!(keys::load()?.settings))),
        ("--status", 1) => return status(false).map(Some),
        ("--status", 2) if args[1] == "--brief" => return status(true).map(Some),
        ("--status", 2) => return snapshot(&Lease::by_token(number(&args[1])?)?, false).map(Some),
        ("--sessions", 1..=2) if n == 1 || args[1] == "--titles" => {
            let mut rows = vec![];
            for slot in source::records()? {
                rows.push(
                    Lease::load_at(slot)
                        .and_then(|a| {
                            let mut result = snapshot(&a, false)?;
                            if n == 2 {
                                let title = crate::ui::window_caption(a.hwnd as _);
                                a.identity(true)?;
                                result["title"] = json!(title);
                            }
                            Ok(result)
                        })
                        .unwrap_or_else(|e| json!({"pending":true,"error":e,"token":slot})),
                );
            }
            return Ok(Some(json!(rows)));
        }
        ("--release", 2) | ("--rule", 3..) => {
            let a = Lease::by_token(number(&args[1])?)?;
            check(a.managed, "not_managed")?;
            if cmd == "--release" {
                ipc::request(&a, ipc::RELEASE, 0)?;
                return Ok(Some(
                    json!({"released":a.token,"pending":source::pending()}),
                ));
            }
            a.identity(true)?;
            let mut rule = ipc::rule(&a)?;
            rule.edit(&args[2..])?;
            ipc::set_rule(&a, &rule)?;
            return snapshot(&a, false).map(Some);
        }
        ("--set" | "--move", 4) => {
            let a = Lease::by_token(number(&args[1])?)?;
            a.identity(true)?;
            let (id, value) = control(args)?;
            ipc::request(&a, id, value)?;
            return snapshot(&a, false).map(Some);
        }
        ("--freeze-worker", 2) => {
            source::freeze::execute(number(&args[1])?)?;
            return Ok(None);
        }
        ("--guard", 2) => {
            source::watch(number(&args[1])?)?;
            return Ok(None);
        }
        _ => (),
    }
    let restarted = args == ["--restarted"];
    let _lock = match runtime::lock(if restarted { 5000 } else { 200 }) {
        Err(e) if n == 0 && e == "busy" && ipc::panel::reopen() => return Ok(None),
        result => result?,
    };
    if args == ["--panel"] {
        check(!source::pending(), "pending")?;
        keys::load()?;
        session::interactive(&[])?;
        return Ok(None);
    }
    if n == 0 || restarted {
        session::interactive(&[])?;
        return Ok(None);
    }
    if cmd == "--manage" && n > 2 && n % 2 == 1 {
        let pairs = args[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|a| Ok((number(&a[0])?, number(&a[1])?)))
            .collect::<Res<Vec<_>>>()?;
        session::interactive(&pairs)?;
        return Ok(None);
    }
    match (cmd, n) {
        ("--tray-icon", 2) => {
            let on = match args[1].as_str() {
                "transparent" => true,
                "normal" => false,
                _ => return Err("usage".into()),
            };
            Ok(Some(keys::tray_icon(Some(on))?.status()))
        }
        ("--profile", 3..) => Ok(Some(json!(crate::profiles::configure(
            &args[1],
            &args[2..]
        )?))),
        ("--language", 2) => {
            i18n::set(&args[1])?;
            Ok(Some(i18n::status()))
        }
        ("--keys", _) => Ok(Some(
            json!({ "bindings": keys::configure(&args[1..], false)?.bindings }),
        )),
        ("--settings", _) => Ok(Some(json!(keys::configure(&args[1..], true)?.settings))),
        ("--recover", 1) => {
            source::recover(0)?;
            Ok(Some(json!({"pending":false})))
        }
        ("--whole", 3) | ("--attach", 7..=9) => {
            let policy = if cmd == "--attach" {
                crop_policy(&args[7..])?
            } else {
                CropPolicy::KnownRegion
            };
            check(!source::pending(), "pending")?;
            let mut a = Lease::candidate(number(&args[2])?, number(&args[1])?)?;
            a.whole = cmd == "--whole";
            a.validate()?;
            if !a.was_minimized {
                a.probe()?
            }
            let launch = if a.whole {
                Launch::Whole
            } else {
                Launch::Attach(
                    Rect {
                        x: number(&args[3])?,
                        y: number(&args[4])?,
                        w: number(&args[5])?,
                        h: number(&args[6])?,
                    },
                    policy,
                )
            };
            session::run(a, launch)?;
            Ok(None)
        }
        _ => Err("usage".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_coordinates() {
        let (_, v) = control(&["--move", "17", "-1920", "-123"].map(String::from)).unwrap();
        assert_eq!((v as i16, (v >> 16) as i16), (-1920, -123));
        assert!(control(&["--move", "17", "32768", "0"].map(String::from)).is_err());
    }
    #[test]
    fn frame_consent_requires_explicit_rectangle_flag() {
        let flags = ["--assume-rect", "--default-frame"].map(String::from);
        assert_eq!(crop_policy(&[]), Ok(CropPolicy::KnownRegion));
        assert_eq!(crop_policy(&flags[..1]), Ok(CropPolicy::AssumeRect));
        assert_eq!(crop_policy(&flags), Ok(CropPolicy::DefaultFrame));
        assert!(crop_policy(&flags[1..]).is_err());
        assert!(crop_policy(&["--other".to_owned()]).is_err());
    }
}
