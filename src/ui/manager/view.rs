use super::*;
use group::Group;
use picker::Row;

pub(super) fn form() -> Res<Form> {
    let f = Form::new("Ghost A2", null_mut(), 864, 560, None)?;
    const SS_OWNERDRAW: u32 = 0x0d;
    let label = |id, b| f.add(id, "", b, "STATIC", SS_OWNERDRAW);
    label(70, [22, 16, 140, 42])?;
    f.button(14, "", [167, 20, 69, 34])?;
    f.button(12, "", [244, 20, 69, 34])?;
    f.add(
        9,
        "",
        [84, 79, 218, 24],
        "EDIT",
        WS_TABSTOP | ES_AUTOHSCROLL as u32,
    )?;
    label(80, [22, 71, 291, 38])?;
    let list = f.add(
        11,
        "",
        [12, 120, 311, 362],
        "LISTBOX",
        WS_TABSTOP
            | WS_VSCROLL
            | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
    )?;
    f.button(10, "", [22, 500, 118, 38])?;
    if !source::admin() {
        f.button(13, "", [150, 500, 163, 38])?;
    }
    label(79, [335, 16, 1, 522])?;
    label(71, [360, 16, 242, 42])?;
    let languages = f.add(
        29,
        "",
        [610, 23, 118, 240],
        "COMBOBOX",
        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
    )?;
    // SAFETY: the unsorted combo copies each label; indexes match LANGUAGES.
    unsafe {
        for (i, item) in crate::i18n::LANGUAGES.iter().enumerate() {
            check(
                SendMessageW(
                    languages,
                    CB_ADDSTRING,
                    0,
                    wide(&item.name).as_ptr() as isize,
                ) == i as isize,
                "control",
            )?;
        }
    }
    select_language(&f);
    f.button(17, "", [738, 20, 98, 34])?;
    label(72, [360, 63, 476, 188])?;
    label(77, [360, 258, 476, 30])?;
    for (id, x, w) in [
        (22, 360, 82),
        (23, 450, 82),
        (24, 540, 88),
        (25, 636, 80),
        (26, 724, 112),
    ] {
        f.button(id, "", [x, 292, w, 36])?;
    }
    label(73, [360, 348, 152, 36])?;
    f.button(50, "", [548, 346, 140, 38])?;
    f.button(51, "", [696, 346, 140, 38])?;
    label(74, [360, 400, 105, 36])?;
    let delay = f.add(
        52,
        "",
        [468, 406, 82, 24],
        "EDIT",
        WS_TABSTOP | ES_CENTER as u32 | ES_NUMBER as u32,
    )?;
    label(81, [464, 398, 90, 38])?;
    label(75, [566, 400, 56, 36])?;
    f.button(16, "", [623, 398, 213, 38])?;
    label(76, [360, 442, 476, 44])?;
    label(78, [24, 146, 265, 36])?;
    f.button(18, "", [360, 494, 114, 44])?;
    f.button(20, "", [484, 494, 140, 44])?;
    f.button(28, "", [432, 494, 190, 44])?;
    f.accent(15, "", [634, 494, 202, 44])?;
    localize(&f);
    // SAFETY: these are owned controls; both messages take scalar sizes.
    unsafe {
        SendMessageW(
            delay,
            windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
            6,
            0,
        );
        SendMessageW(
            list,
            LB_SETITEMHEIGHT,
            0,
            scale(65, GetDpiForWindow(f.h) as i32) as isize,
        );
    }
    Ok(f)
}

pub(super) fn select_language(f: &Form) {
    let current = rust_i18n::locale();
    if let Some(i) = crate::i18n::LANGUAGES
        .iter()
        .position(|item| item.tag == *current)
    {
        // SAFETY: valid index in the panel's own language list.
        unsafe {
            SendMessageW(f.child(29), CB_SETCURSEL, i, 0);
        }
    }
}

fn localize(f: &Form) {
    for (id, text) in [
        (14, t!("guide")),
        (12, t!("refresh")),
        (10, t!("defaults")),
        (13, t!("admin_restart")),
        (50, t!("hover")),
        (51, t!("hold")),
        (18, t!("release")),
        (20, t!("save_rule")),
        (28, t!("crop")),
        (22, t!("show")),
        (23, t!("pin")),
        (24, t!("taskbar")),
        (25, t!("drag")),
        (26, t!("select")),
        (15, t!("manage")),
        (17, t!("fold")),
        (73, t!("display_rule")),
        (75, t!("ms")),
    ] {
        let h = f.child(id);
        if !h.is_null() {
            set(h, &text);
        }
    }
    // SAFETY: the edit copies the cue synchronously. Its search text stays intact.
    unsafe {
        SendMessageW(
            f.child(9),
            windows_sys::Win32::UI::Controls::EM_SETCUEBANNER,
            1,
            wide(&t!("search_hint")).as_ptr() as isize,
        );
        InvalidateRect(f.child(80), null(), 1);
    }
}

pub(super) fn picked(h: HWND, on: bool) {
    // SAFETY: boolean paint property on a panel child.
    unsafe {
        if on {
            SetPropW(h, windows_sys::w!("Picked"), 1 as HANDLE);
        } else {
            RemovePropW(h, windows_sys::w!("Picked"));
        }
        InvalidateRect(h, null(), 0);
    }
}
pub(super) fn show(h: HWND, visible: bool) {
    // SAFETY: only this thread's panel controls.
    unsafe {
        ShowWindow(h, if visible { SW_SHOWNA } else { SW_HIDE });
    }
}
pub(super) fn enable(h: HWND, enabled: bool) {
    // SAFETY: local window, no borrowed input.
    unsafe {
        EnableWindow(h, enabled as i32);
    }
}

#[derive(PartialEq)]
struct PreviewKey {
    hwnd: isize,
    size: (i32, i32),
    dpi: u32,
    visible: bool,
    attached: bool,
    crop: Option<Rect>,
}
#[derive(Default)]
pub(super) struct View {
    pub rows: Vec<Row>,
    pub selected: isize,
    pub rule: Preferences,
    pub recording: bool,
    pub modifier: usize,
    pub preview: Option<paint::Preview>,
    preview_key: Option<PreviewKey>,
}
impl View {
    pub fn forget_preview(&mut self) {
        self.preview_key = None;
        self.preview = None;
    }
    pub fn relabel(&mut self, f: &Form, g: &Group) {
        localize(f);
        for row in &mut self.rows {
            row.label = picker::label(&row.a);
        }
        let selected = self.selected;
        self.list(f, g);
        self.forget_preview();
        if selected != self.selected {
            self.load(f, g);
        } else {
            // Keep even an unfinished delay edit and a pending shortcut recording.
            self.mode_labels(f);
            self.display(f, g);
        }
    }
    pub fn reset(&mut self, f: &Form, g: &Group) {
        self.forget_preview();
        self.rows = picker::rows();
        self.list(f, g);
        self.load(f, g);
    }
    pub fn list(&mut self, f: &Form, g: &Group) {
        let search = caption(f.child(9)).to_lowercase();
        let list = f.child(11);
        // SAFETY: redraw is suspended only during synchronous list replacement.
        unsafe {
            SendMessageW(list, WM_SETREDRAW, 0, 0);
            let first = SendMessageW(list, LB_GETTOPINDEX, 0, 0);
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
            let mut active = 0;
            let mut found = false;
            let mut push = |hwnd: isize, title: &str, sub: &str, state: &str| {
                if !search.is_empty() && !format!("{title} {sub}").to_lowercase().contains(&search)
                {
                    return;
                }
                let line = format!("{state}\t{}\t{sub}", title.replace(['\t', '\n', '\r'], " "));
                let idx = SendMessageW(list, LB_ADDSTRING, 0, wide(&line).as_ptr() as isize);
                if idx >= 0 {
                    SendMessageW(list, LB_SETITEMDATA, idx as usize, hwnd);
                    if hwnd == self.selected {
                        active = idx;
                        found = true;
                    }
                }
            };
            for w in &g.items {
                let c = &w.c;
                let mode = if w.fault.is_some() {
                    t!("restore_failed").into_owned()
                } else if c.holding() {
                    t!("hold_state", key = &c.settings.hold).into_owned()
                } else if c.a.hover {
                    t!("hover_state", delay = c.settings.hover_ms).into_owned()
                } else if c.a.hidden {
                    t!("manual_hidden").into_owned()
                } else {
                    t!("always").into_owned()
                };
                let sub = format!("{mode}   ·   {}   ·   {}", c.a.app, c.a.pid);
                push(
                    c.a.hwnd,
                    &w.title,
                    &sub,
                    if w.fault.is_some() {
                        "error"
                    } else if w.auto() {
                        "run"
                    } else {
                        "idle"
                    },
                );
            }
            for row in &self.rows {
                if g.index(row.a.hwnd).is_none() {
                    push(row.a.hwnd, &row.title, &row.label, "");
                }
            }
            let any = SendMessageW(list, LB_GETCOUNT, 0, 0) > 0;
            if any {
                if found && first > 0 {
                    SendMessageW(list, LB_SETTOPINDEX, first as usize, 0);
                }
                SendMessageW(list, LB_SETCURSEL, active as usize, 0);
                self.selected = SendMessageW(list, LB_GETITEMDATA, active as usize, 0);
            } else {
                self.selected = 0;
            }
            SendMessageW(list, WM_SETREDRAW, 1, 0);
            show(list, any);
            InvalidateRect(list, null(), 1);
            show(f.child(78), !any);
            if !any {
                set(
                    f.child(78),
                    &if search.is_empty() {
                        t!("no_windows")
                    } else {
                        t!("no_matches")
                    },
                );
            }
        }
    }
    pub fn load(&mut self, f: &Form, g: &Group) {
        self.recording = false;
        self.modifier = 0;
        self.rule = g.index(self.selected).map_or_else(
            || g.config.settings.clone(),
            |i| g.items[i].c.settings.clone(),
        );
        self.mode(f);
        self.display(f, g);
        set(
            f.child(76),
            &g.warning.as_deref().map(error).unwrap_or_default(),
        );
    }
    pub fn read(&mut self, f: &Form) -> Res {
        let ms = editor::read_ms(f.child(52))?;
        if self.rule.mode == Mode::Hover {
            self.rule.hover_ms = ms
        } else {
            self.rule.hold_ms = ms
        }
        Ok(())
    }
    fn mode_labels(&self, f: &Form) {
        let hold = self.rule.mode == Mode::Hold;
        picked(f.child(50), !hold);
        picked(f.child(51), hold);
        set(
            f.child(74),
            &if hold {
                t!("release_delay")
            } else {
                t!("leave_delay")
            },
        );
        show(f.child(16), hold);
        if self.recording {
            set(f.child(16), &t!("press_key"));
        } else {
            set(f.child(16), &self.rule.hold);
        }
    }
    pub fn mode(&self, f: &Form) {
        self.mode_labels(f);
        let hold = self.rule.mode == Mode::Hold;
        set(
            f.child(52),
            &if hold {
                self.rule.hold_ms
            } else {
                self.rule.hover_ms
            }
            .to_string(),
        );
    }
    pub fn display(&mut self, f: &Form, g: &Group) {
        let current = g.index(self.selected).map(|i| &g.items[i]);
        let candidate = self.rows.iter().find(|r| r.a.hwnd == self.selected);
        let attached = current.is_some();
        let ready = current.is_some_and(|w| w.ready());
        let live = current.is_some_and(|w| w.auto());
        let valid = self.selected != 0;
        let bad = current.is_some_and(|w| w.fault.is_some());
        let c = current.map(|w| &w.c);
        let placeholder = t!("choose");
        let title = current
            .map(|w| w.title.as_str())
            .or_else(|| candidate.map(|r| r.title.as_str()))
            .unwrap_or(&placeholder);
        set(f.child(71), title);
        let mut detail = String::new();
        if let Some(c) = c {
            let a = &c.a;
            let area = if a.whole {
                t!("whole").into_owned()
            } else if a.cropped() {
                a.screen_box()
                    .map(|r| t!("crop_size", width = r.w, height = r.h).into_owned())
                    .unwrap_or_default()
            } else {
                t!("no_crop").into_owned()
            };
            detail = format!(
                "{}   ·   {}",
                area,
                if bad {
                    t!("restore_failed")
                } else if a.hidden {
                    t!("hidden")
                } else if live {
                    t!("running")
                } else {
                    t!("always")
                }
            );
            set(f.child(22), &if a.hidden { t!("show") } else { t!("hide") });
            picked(f.child(23), source::top(a.hwnd));
            picked(f.child(24), !a.no_tab);
            enable(f.child(22), ready);
            enable(f.child(25), !a.maximized());
            set(
                f.child(26),
                &if a.cropped() {
                    t!("undo_crop")
                } else {
                    t!("select")
                },
            );
        }
        set(f.child(77), &detail);
        show(f.child(77), attached);
        for id in 22..=25 {
            show(f.child(id), attached && !bad);
        }
        show(f.child(26), c.is_some_and(|c| !c.a.whole) && !bad);
        show(f.child(28), !attached && valid);
        for id in [50, 51, 52, 16] {
            enable(f.child(id), valid && !bad);
        }
        enable(f.child(17), g.foldable());
        show(f.child(17), !g.items.is_empty());
        if !f.child(13).is_null() {
            show(f.child(13), g.items.is_empty());
        }
        show(f.child(18), attached);
        set(
            f.child(18),
            &if bad {
                t!("retry_restore")
            } else {
                t!("release")
            },
        );
        show(f.child(20), attached && !bad);
        set(
            f.child(20),
            &if live {
                t!("update_rule")
            } else {
                t!("save_rule")
            },
        );
        enable(f.child(15), valid && !bad);
        set(
            f.child(15),
            &if !attached {
                t!("manage")
            } else if !ready {
                t!("start_crop")
            } else if live {
                t!("stop_show")
            } else {
                t!("enable_rule")
            },
        );
        if bad {
            set(f.child(76), &t!("restore_retry"));
        }
        self.preview(f, g);
    }
    pub fn preview(&mut self, f: &Form, g: &Group) {
        let hwnd = self.selected as HWND;
        let a = g.index(self.selected).map(|i| &g.items[i].c.a).or_else(|| {
            self.rows
                .iter()
                .find(|r| r.a.hwnd == self.selected)
                .map(|r| &r.a)
        });
        // SAFETY: read-only visibility checks; revalidate before registering.
        let visible = unsafe { IsWindowVisible(f.h) != 0 && IsIconic(f.h) == 0 };
        let hidden = a.is_some_and(|a| a.hidden || unsafe { IsWindowVisible(hwnd) == 0 });
        let minimized = a.is_some_and(Lease::iconic);
        let bounds = if visible && a.is_some() {
            source::bounds(self.selected).unwrap_or_default()
        } else {
            Rect::default()
        };
        let attached = a.is_some_and(|a| a.managed);
        let crop = a.and_then(|a| a.visible_part(bounds));
        let key = PreviewKey {
            hwnd: self.selected,
            size: (bounds.w, bounds.h),
            dpi: unsafe { GetDpiForWindow(f.h) },
            visible: visible && !hidden && !minimized,
            attached,
            crop,
        };
        if self.preview_key.as_ref() == Some(&key) {
            return;
        }
        self.preview_key = Some(key);
        self.preview = None;
        let height = if attached { 188 } else { 266 };
        // SAFETY: resize the panel's own preview surface in client pixels.
        unsafe {
            let px = |v| scale(v, GetDpiForWindow(f.h) as i32);
            MoveWindow(f.child(72), px(360), px(63), px(476), px(height), 1);
        }
        let message = if !visible || a.is_none() {
            "".into()
        } else if a.is_some_and(|v| v.identity(v.managed).is_err()) {
            t!("refresh_window")
        } else if minimized {
            t!("minimized")
        } else if hidden {
            t!("window_hidden")
        } else {
            self.preview = paint::Preview::open(f, hwnd, height, crop);
            if self.preview.is_none() {
                t!("no_preview")
            } else {
                "".into()
            }
        };
        set(f.child(72), &message);
    }
}
