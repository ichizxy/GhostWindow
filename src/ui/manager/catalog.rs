//! Build the list independently from the live controller order. HWND, never
//! a row number, identifies the window across searches and state changes.
use super::*;

pub(super) const SORT: i32 = 900;
pub(super) const LANGUAGE: i32 = 1000;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Order {
    #[default]
    Status,
    App,
    Title,
    Pid,
}
impl Order {
    pub const ALL: [Self; 4] = [Self::Status, Self::App, Self::Title, Self::Pid];
    pub fn label(self) -> String {
        match self {
            Self::Status => t!("sort_status"),
            Self::App => t!("sort_app"),
            Self::Title => t!("sort_title"),
            Self::Pid => t!("sort_pid"),
        }
        .into_owned()
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum State {
    Error,
    Frozen,
    Armed,
    Active,
    Managed,
    Available,
}
impl State {
    pub fn of(w: &group::Window) -> Self {
        if w.fault.is_some() {
            Self::Error
        } else if w.freeze_state() == Some((true, false)) {
            Self::Frozen
        } else if w.auto() && w.c.freeze.is_some() {
            Self::Armed
        } else if w.auto() {
            Self::Active
        } else {
            Self::Managed
        }
    }
    pub fn label(self) -> String {
        match self {
            Self::Frozen => t!("frozen"),
            Self::Armed => t!("freeze_armed"),
            Self::Active => t!("state_active"),
            Self::Managed => t!("state_idle"),
            Self::Error => t!("state_error"),
            Self::Available => t!("state_new"),
        }
        .into_owned()
    }
}
pub(super) struct Item<'a> {
    pub a: &'a Lease,
    pub title: &'a str,
    pub sub: String,
    pub state: State,
    pub running: bool,
}
impl Item<'_> {
    pub fn line(&self) -> String {
        let code = match self.state {
            State::Frozen => "frozen",
            State::Armed => "armed",
            State::Error => "error",
            State::Active => "run",
            State::Managed => "idle",
            State::Available => "",
        };
        let title = self.title.replace(['\t', '\r', '\n'], " ");
        format!("{code}\t{title}\t{}", self.sub)
    }
}
pub(super) fn items<'a>(g: &'a Group, rows: &'a [picker::Row]) -> Vec<Item<'a>> {
    let managed = g.items.iter().map(|w| {
        let c = &w.c;
        let a = &c.a;
        let mode = if w.fault.is_some() {
            t!("restore_failed")
        } else if c.freeze.is_some() && !a.hover {
            t!("freeze")
        } else if c.holding() {
            t!("hold_state", key = &c.settings.hold)
        } else if c.a.hover {
            t!(
                "hover_state",
                enter = c.settings.reveal_ms,
                leave = c.settings.hover_ms
            )
        } else if a.hidden {
            t!("manual_hidden")
        } else {
            t!("always")
        };
        Item {
            a,
            title: &w.title,
            sub: format!("{mode}  ·  {}  ·  {}", a.app, a.pid),
            state: State::of(w),
            running: w.auto() && w.fault.is_none(),
        }
    });
    let available = rows
        .iter()
        .filter(|row| g.index(row.a.hwnd).is_none())
        .map(|row| Item {
            a: &row.a,
            title: &row.title,
            sub: row.label.clone(),
            state: State::Available,
            running: false,
        });
    managed.chain(available).collect()
}
pub(super) fn filter(items: &mut Vec<Item<'_>>, search: &str, order: Order) {
    let query = search.to_lowercase();
    if !query.trim().is_empty() {
        items.retain(|item| {
            let text = format!(
                "{} {} {} {}",
                item.title,
                item.a.image,
                item.sub,
                item.state.label()
            )
            .to_lowercase();
            query.split_whitespace().all(|part| text.contains(part))
        });
    }
    match order {
        Order::Status => items.sort_by_key(|i| i.state),
        Order::Title => items.sort_by_cached_key(|i| i.title.to_lowercase()),
        Order::App => items.sort_by_key(|i| (&i.a.app, i.a.pid)),
        Order::Pid => items.sort_by_key(|i| i.a.pid),
    }
}

// TrackPopupMenu dispatches WM_COMMAND to the normal pump. In particular,
// never hold a Group borrow across its nested timer and hotkey processing.
pub(super) fn menu(f: &Form, id: i32, order: Order) {
    // SAFETY: popup lives through the synchronous tracking call only.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let item = |cmd: i32, name: &str, active: bool| {
            AppendMenuW(
                menu,
                if active { MF_CHECKED } else { MF_STRING },
                cmd as usize,
                wide(name).as_ptr(),
            );
        };
        if id == 34 {
            for (i, o) in Order::ALL.iter().enumerate() {
                item(SORT + i as i32, &o.label(), order == *o);
            }
        } else {
            let current = rust_i18n::locale();
            for (i, l) in crate::i18n::LANGUAGES.iter().enumerate() {
                item(LANGUAGE + i as i32, &l.name, l.tag == *current);
            }
        }
        let mut r = RECT::default();
        GetWindowRect(f.child(id), &mut r);
        TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN,
            r.left,
            r.bottom,
            0,
            f.h,
            null(),
        );
        DestroyMenu(menu);
    }
}
