//! Modeless, offline walkthrough. The panel's ordinary pump keeps every
//! controller and its emergency release shortcut live while the guide is open.
use super::*;

type Text = std::borrow::Cow<'static, str>;
fn tabs() -> [Text; 4] {
    [
        t!("guide_start"),
        t!("crop"),
        t!("guide_recovery"),
        t!("guide_cli"),
    ]
}
fn steps() -> [[(Text, Text); 3]; 4] {
    [
        [
            (t!("guide_choose"), t!("guide_choose_body")),
            (t!("guide_manage"), t!("guide_manage_body")),
            (t!("guide_more"), t!("guide_more_body")),
        ],
        [
            (t!("guide_drag"), t!("guide_drag_body")),
            (t!("guide_confirm"), t!("guide_confirm_body")),
            (t!("guide_recrop"), t!("guide_recrop_body")),
        ],
        [
            (t!("hold"), t!("guide_hold_body")),
            (t!("guide_pause"), "".into()),
            (t!("guide_restore"), "".into()),
        ],
        [
            (t!("guide_ai"), t!("guide_ai_body")),
            (t!("guide_verify"), t!("guide_verify_body")),
            (t!("guide_control"), t!("guide_control_body")),
        ],
    ]
}

pub(super) struct Tutorial {
    form: Form,
    page: usize,
}
impl Tutorial {
    fn new(owner: HWND, config: &keys::Config) -> Res<Self> {
        let f = Form::new(&t!("guide_title"), owner, 690, 410, None)?;
        // SAFETY: boolean marker used only by this window's owner-draw handler.
        check(
            unsafe { SetPropW(f.h, windows_sys::w!("Tutorial"), 1 as HANDLE) } != 0,
            "tutorial",
        )?;
        for (i, label) in tabs().iter().enumerate() {
            f.button(100 + i as i32, label, [26 + i as i32 * 162, 22, 152, 38])?;
        }
        for i in 0..3 {
            let id = 120 + i * 3;
            let y = 88 + i * 86;
            f.add(id, &format!("{:02}", i + 1), [28, y, 38, 36], "STATIC", 0xd)?;
            f.add(id + 1, "", [82, y - 4, 580, 30], "STATIC", 0xd)?;
            f.add(id + 2, "", [82, y + 27, 593, 30], "STATIC", 0xd)?;
        }
        f.button(110, &t!("close"), [388, 346, 104, 40])?;
        f.accent(111, "", [502, 346, 162, 40])?;
        let mut guide = Self { form: f, page: 0 };
        guide.render(0, config);
        Ok(guide)
    }
    pub(super) fn relabel(&mut self, config: &keys::Config) {
        set(self.form.h, &t!("guide_title"));
        for (i, label) in tabs().iter().enumerate() {
            set(self.form.child(100 + i as i32), label);
        }
        set(self.form.child(110), &t!("close"));
        self.render(self.page, config);
    }
    fn render(&mut self, page: usize, config: &keys::Config) {
        self.page = page;
        let f = &self.form;
        for i in 0..4 {
            view::picked(f.child(100 + i), page == i as usize);
        }
        for (i, (title, body)) in steps()[page].iter().enumerate() {
            let id = 120 + i as i32 * 3;
            set(f.child(id + 1), title);
            let line = match (page, i) {
                (2, 1) => t!("guide_pause_body", key = &config.bindings["toolbar"]).into_owned(),
                (2, 2) => t!("guide_restore_body", key = &config.bindings["release"]).into_owned(),
                _ => body.to_string(),
            };
            set(f.child(id + 2), &line);
        }
        set(
            f.child(111),
            &if page == 3 { t!("copy_ai") } else { t!("next") },
        );
    }
    fn copy(&self) -> Res {
        let exe = std::env::current_exe().map_err(|_| "exe")?;
        let cmd = t!("prompt", path = exe.to_string_lossy().replace('\'', "''")).into_owned();
        // Use the native edit control's Unicode copy implementation. No
        // clipboard access on open, page changes or command-line queries.
        let f = &self.form;
        let mut edit = f.child(112);
        if edit.is_null() {
            edit = f.add(112, "", [0; 4], "EDIT", ES_AUTOHSCROLL as u32)?;
            view::show(edit, false);
        }
        set(edit, &cmd);
        // SAFETY: edit and clipboard sequence queries belong to this UI thread.
        unsafe {
            use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
            let prev = GetClipboardSequenceNumber();
            SendMessageW(edit, windows_sys::Win32::UI::Controls::EM_SETSEL, 0, -1);
            SendMessageW(edit, WM_COPY, 0, 0);
            check(GetClipboardSequenceNumber() != prev, "clipboard")
        }
    }
}
pub(super) fn handle(
    slot: &mut Option<Tutorial>,
    f: &Form,
    m: &MSG,
    recording: bool,
    config: &keys::Config,
) -> Res<bool> {
    let open = (m.hwnd == f.h && m.message == ACT && m.wParam == 14)
        || (!recording && m.message == WM_KEYDOWN && m.wParam == VK_F1 as usize);
    if open {
        if slot.is_none() {
            *slot = Some(Tutorial::new(f.h, config)?);
        }
        if let Some(t) = slot {
            t.form.show();
        }
        return Ok(true);
    }
    let Some(t) = slot else { return Ok(false) };
    let h = t.form.h;
    // SAFETY: only dispatch messages belonging to this owned form.
    if h != m.hwnd && unsafe { IsChild(h, m.hwnd) } == 0 {
        return Ok(false);
    }
    match (m.message, m.wParam) {
        (CLOSE, _) | (WM_KEYDOWN, 27) | (ACT, 110) => {
            *slot = None;
        }
        (ACT, 100..=103) => t.render(m.wParam - 100, config),
        (ACT, 111) if t.page < 3 => t.render(t.page + 1, config),
        (ACT, 111) => set(
            t.form.child(111),
            &if t.copy().is_ok() {
                t!("copied")
            } else {
                t!("copy_failed")
            },
        ),
        _ => dispatch(h, m),
    }
    Ok(true)
}
