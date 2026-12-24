use super::*;
use catalog::{Order, State};
use group::Group;

pub(super) const ROW_HEIGHT: i32 = 64;
pub(super) const PREVIEW_X: i32 = 388;
pub(super) const PREVIEW_Y: i32 = 80;
pub(super) const PREVIEW_WIDTH: i32 = 504;
use picker::Row;

pub(super) fn form() -> Res<(Form, View)> {
    let area = work_area(Rect {
        w: 1,
        h: 1,
        ..Rect::default()
    })?;
    // SAFETY: query the primary monitor scale before creating the panel.
    let dpi = unsafe { GetDpiForSystem() } as i32;
    let extra = if area.bottom - area.top >= scale(694, dpi) {
        ROW_HEIGHT
    } else {
        0
    };
    let f = Form::new("Ghost A2", null_mut(), 920, 580 + extra, None)?;
    const SS_OWNERDRAW: u32 = 0x0d;
    const SS_NOTIFY: u32 = 0x100;
    let label = |id, b| f.add(id, "", b, "STATIC", SS_OWNERDRAW);
    f.add(
        70,
        "",
        [22, 12, 144, 42],
        "STATIC",
        SS_OWNERDRAW | SS_NOTIFY,
    )?;
    f.button(14, "", [175, 16, 75, 34])?;
    f.button(12, "", [253, 16, 87, 34])?;
    f.add(
        9,
        "",
        [95, 73, 176, 24],
        "EDIT",
        WS_TABSTOP | ES_AUTOHSCROLL as u32,
    )?;
    f.button(35, "", [276, 71, 54, 28])?;
    f.add(
        80,
        "",
        [20, 64, 320, 42],
        "STATIC",
        SS_OWNERDRAW | SS_NOTIFY,
    )?;
    f.button(32, "", [20, 114, 85, 36])?;
    f.button(33, "", [109, 114, 108, 36])?;
    f.button(34, "", [220, 114, 120, 36])?;
    label(86, [20, 150, 320, 1])?;
    let list = f.add(
        11,
        "",
        [12, 156, 336, ROW_HEIGHT * 5 + extra],
        "LISTBOX",
        WS_TABSTOP
            | WS_VSCROLL
            | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
    )?;
    label(87, [20, 484 + extra, 320, 1])?;
    f.button(10, "", [20, 495 + extra, 152, 34])?;
    f.button(31, "", [180, 495 + extra, 160, 34])?;
    f.button(29, "", [20, 536 + extra, 152, 34])?;
    if !source::admin() {
        f.button(13, "", [180, 536 + extra, 160, 34])?;
    }
    f.button(17, "", [180, 536 + extra, 160, 34])?;
    label(79, [359, 0, 1, 580 + extra])?;

    label(71, [PREVIEW_X, 4, 382, 36])?;
    label(77, [PREVIEW_X, 43, PREVIEW_WIDTH, 30])?;
    f.button(37, "", [668, 41, 108, 32])?;
    f.button(38, "", [782, 41, 110, 32])?;
    label(85, [784, 8, 108, 28])?;
    label(72, [PREVIEW_X, PREVIEW_Y, PREVIEW_WIDTH, 218 + extra])?;
    for (id, x, w) in [
        (22, 388, 86),
        (23, 482, 76),
        (24, 566, 105),
        (25, 679, 85),
        (26, 772, 120),
    ] {
        f.button(id, "", [x, 310 + extra, w, 36])?;
    }
    label(88, [388, 360 + extra, 504, 1])?;
    label(73, [388, 375 + extra, 106, 39])?;
    f.button(50, "", [496, 375 + extra, 133, 39])?;
    f.button(51, "", [637, 375 + extra, 133, 39])?;
    f.button(30, "", [778, 375 + extra, 114, 39])?;
    for (id, x) in [(53, 388), (52, 652)] {
        let enter = id == 53;
        label(if enter { 83 } else { 74 }, [x, 433 + extra, 96, 36])?;
        let input = f.add(
            id,
            "",
            [x + 104, 439 + extra, 76, 24],
            "EDIT",
            WS_TABSTOP | ES_CENTER as u32 | ES_NUMBER as u32,
        )?;
        label(if enter { 82 } else { 81 }, [x + 100, 432 + extra, 84, 38])?;
        label(if enter { 84 } else { 75 }, [x + 192, 433 + extra, 48, 36])?;
        // SAFETY: owned numeric edit and scalar length limit.
        unsafe {
            SendMessageW(
                input,
                windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
                6,
                0,
            );
        }
    }
    f.button(16, "", [388, 432 + extra, 248, 38])?;
    label(76, [388, 474 + extra, 504, 34])?;
    label(78, [388, 171 + extra, 504, 118])?;
    f.button(36, "", [550, 302 + extra, 180, 39])?;
    f.button(18, "", [388, 515 + extra, 118, 43])?;
    f.button(20, "", [521, 515 + extra, 155, 43])?;
    show(f.button(39, "", [388, 515 + extra, 136, 43])?, false);
    f.button(28, "", [536, 515 + extra, 140, 43])?;
    label(89, [388, 310 + extra, 504, 38])?;
    f.button(40, "", [637, 375 + extra, 255, 39])?;
    f.accent(15, "", [688, 515 + extra, 204, 43])?;
    localize(&f);
    // SAFETY: these are owned controls; both messages take scalar sizes.
    unsafe {
        SendMessageW(
            list,
            LB_SETITEMHEIGHT,
            0,
            scale(ROW_HEIGHT, GetDpiForWindow(f.h) as i32) as isize,
        );
    }
    Ok((
        f,
        View {
            extra,
            ..Default::default()
        },
    ))
}

fn localize(f: &Form) {
    if let Some(lang) = crate::i18n::LANGUAGES
        .iter()
        .find(|l| l.tag == *rust_i18n::locale())
    {
        set(f.child(29), &lang.name);
    }
    for (id, text) in [
        (39, t!("freeze")),
        (37, t!("preview_map")),
        (38, t!("preview_focus")),
        (14, t!("guide")),
        (12, t!("refresh")),
        (10, t!("defaults")),
        (30, t!("advanced")),
        (31, t!("profiles")),
        (83, t!("enter_delay")),
        (84, t!("ms")),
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
    hidden: bool,
    frozen: bool,
    manual: bool,
    minimized: bool,
    focused: bool,
    cropped: bool,
    attached: bool,
    crop: Option<Rect>,
}
#[derive(Default)]
pub(super) struct View {
    pub rows: Vec<Row>,
    pub selected: isize,
    pub order: Order,
    pub active_only: bool,
    pub rule: Preferences,
    pub recording: bool,
    pub modifier: usize,
    pub preview: Option<paint::Preview>,
    preview_key: Option<PreviewKey>,
    focus: Option<isize>,
    extra: i32,
}
impl View {
    pub fn focus_crop(&mut self, f: &Form, g: &Group, on: bool) {
        self.focus = on.then_some(self.selected);
        self.preview(f, g);
    }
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
    pub fn refilter(&mut self, f: &Form, g: &Group) {
        let old = self.selected;
        self.list(f, g);
        if old != self.selected {
            self.load(f, g);
        } else {
            self.display(f, g);
        }
    }
    pub fn list(&mut self, f: &Form, g: &Group) {
        let search = caption(f.child(9));
        let mut items = catalog::items(g, &self.rows);
        catalog::filter(&mut items, &search, self.order);
        let active_count = items.iter().filter(|i| i.running).count();
        let count = g.items.iter().filter(|w| w.c.freeze.is_some()).count();
        let frozen = g
            .items
            .iter()
            .filter(|w| w.freeze_state() == Some((true, false)))
            .count();
        let badge = if frozen > 0 {
            format!("{}  {frozen}", t!("frozen"))
        } else if count > 0 {
            t!("freeze").into_owned()
        } else {
            String::new()
        };
        if caption(f.child(70)) != badge {
            set(f.child(70), &badge);
            picked(f.child(70), count > 0);
            tray::restore(f.h);
        }
        set(f.child(32), &t!("list_all", n = items.len()));
        set(f.child(33), &t!("list_active", n = active_count));
        picked(f.child(32), !self.active_only);
        picked(f.child(33), self.active_only);
        set(f.child(34), &self.order.label());
        set(
            f.child(35),
            &if search.is_empty() {
                t!("search_shortcut")
            } else {
                t!("clear_search")
            },
        );
        picked(f.child(35), !search.is_empty());
        if self.active_only {
            items.retain(|i| i.running);
        }
        let list = f.child(11);
        // SAFETY: redraw is suspended only during synchronous list replacement.
        unsafe {
            SendMessageW(list, WM_SETREDRAW, 0, 0);
            let first = SendMessageW(list, LB_GETTOPINDEX, 0, 0);
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
            let mut active = 0;
            let mut found = false;
            for item in items {
                let idx = SendMessageW(list, LB_ADDSTRING, 0, wide(&item.line()).as_ptr() as isize);
                if idx >= 0 {
                    SendMessageW(list, LB_SETITEMDATA, idx as usize, item.a.hwnd);
                    if item.a.hwnd == self.selected {
                        active = idx;
                        found = true;
                    }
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
            show(f.child(36), !any);
            if !any {
                set(
                    f.child(36),
                    &if !search.is_empty() {
                        t!("clear_search")
                    } else if self.active_only {
                        t!("show_all")
                    } else {
                        t!("refresh")
                    },
                );
                set(
                    f.child(78),
                    &if !search.trim().is_empty() {
                        t!("no_matches")
                    } else if self.active_only {
                        t!("no_active")
                    } else {
                        t!("no_windows")
                    },
                );
            }
        }
    }
    pub fn load(&mut self, f: &Form, g: &Group) {
        self.recording = false;
        self.modifier = 0;
        self.rule = g.index(self.selected).map_or_else(
            || {
                self.rows
                    .iter()
                    .find(|r| r.a.hwnd == self.selected)
                    .map(|r| g.preset(&r.a))
                    .unwrap_or_else(|| g.config.settings.clone())
            },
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
            self.rule.reveal_ms = editor::read_ms(f.child(53))?;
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
        for id in [53, 82, 83, 84] {
            show(f.child(id), !hold);
        }
        show(f.child(16), hold);
        if self.recording {
            set(f.child(16), &t!("press_key"));
        } else {
            set(f.child(16), &self.rule.hold);
        }
    }
    pub fn mode(&self, f: &Form) {
        self.mode_labels(f);
        set(f.child(53), &self.rule.reveal_ms.to_string());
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
        let frost = c.and_then(|c| c.freeze.as_ref());
        show(f.child(39), g.config.freeze_enabled && !attached);
        show(f.child(89), frost.is_some());
        if let Some(freeze) = frost {
            let method = match freeze.method {
                source::freeze::Method::Job => t!("freeze_job_short"),
                source::freeze::Method::Direct => t!("freeze_direct_short"),
                source::freeze::Method::State => t!("freeze_state"),
            };
            let phase = if bad {
                t!("restore_failed")
            } else if freeze.changing() {
                t!("freeze_changing")
            } else if freeze.paused {
                t!("frozen")
            } else {
                t!("freeze_running")
            };
            set(
                f.child(89),
                &format!("{}   ·   {method}   /   {phase}", t!("freeze")),
            );
        }
        let placeholder = t!("choose");
        let title = current
            .map(|w| w.title.as_str())
            .or_else(|| candidate.map(|r| r.title.as_str()))
            .unwrap_or(&placeholder);
        set(f.child(71), title);
        show(f.child(71), valid);
        let state = current.map_or(State::Available, State::of);
        set(f.child(85), &state.label());
        picked(f.child(85), state == State::Active);
        show(f.child(85), valid);
        let mut detail = candidate
            .map(|r| format!("{}  ·  PID {}", r.a.app, r.a.pid))
            .unwrap_or_default();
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
            detail = format!("{area}  ·  {}  ·  PID {}", a.app, a.pid);
            if a.no_switcher {
                detail = format!(
                    "{area}  ·  {}  ·  {}  ·  PID {}",
                    t!("switcher_off"),
                    a.app,
                    a.pid
                );
            }
            set(f.child(22), &if a.hidden { t!("show") } else { t!("hide") });
            picked(f.child(23), source::top(a.hwnd));
            picked(f.child(24), !a.no_tab && !a.no_switcher);
            enable(f.child(24), !a.no_switcher);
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
        show(f.child(77), valid);
        for id in [73, 74, 75, 81, 50, 52, 15] {
            show(f.child(id), valid);
        }
        for id in [30, 51] {
            show(f.child(id), valid && frost.is_none());
        }
        show(
            f.child(40),
            frost.is_some() && !bad && c.is_some_and(|c| !c.a.hidden),
        );
        set(f.child(40), &t!("freeze_now"));
        for id in [53, 82, 83, 84] {
            show(f.child(id), valid && self.rule.mode == Mode::Hover);
        }
        show(f.child(16), valid && self.rule.mode == Mode::Hold);
        show(f.child(88), valid);
        show(f.child(72), valid);
        for id in 22..=25 {
            show(f.child(id), attached && !bad && frost.is_none());
        }
        show(f.child(26), c.is_some_and(|c| !c.a.whole) && !bad);
        show(f.child(28), !attached && valid);
        for id in [50, 51, 52, 53, 16, 30] {
            enable(
                f.child(id),
                valid && !bad && (frost.is_none() || !matches!(id, 51 | 30)),
            );
        }
        enable(
            f.child(31),
            !g.profile_error && (valid || !g.profiles.is_empty()),
        );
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
        picked(f.child(15), frost.is_some());
        set(
            f.child(15),
            &if !attached {
                t!("manage")
            } else if !ready {
                t!("start_crop")
            } else if frost.is_some() && (live || c.is_some_and(|c| c.a.hidden)) {
                t!("freeze_stop")
            } else if frost.is_some() {
                t!("freeze_enable")
            } else if live {
                t!("stop_show")
            } else {
                t!("enable_rule")
            },
        );
        if bad {
            set(
                f.child(76),
                &if frost.is_some() {
                    t!("freeze_pending")
                } else {
                    t!("restore_retry")
                },
            );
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
        let cropped = a.is_some_and(Lease::cropped);
        self.focus = self.focus.filter(|h| *h == self.selected && cropped);
        let focused = self.focus.is_some();
        let frozen = g
            .index(self.selected)
            .and_then(|i| g.items[i].freeze_state())
            == Some((true, false));
        let manual = frozen && !a.is_some_and(|a| a.hover);
        let key = PreviewKey {
            manual,
            frozen,
            hwnd: self.selected,
            size: (bounds.w, bounds.h),
            dpi: unsafe { GetDpiForWindow(f.h) },
            visible,
            hidden,
            minimized,
            focused,
            cropped,
            attached,
            crop,
        };
        if self.preview_key.as_ref() == Some(&key) {
            return;
        }
        let px = move |n| scale(n, key.dpi as i32);
        let height = if attached { 218 } else { 266 } + self.extra;
        let canvas = Rect {
            x: px(14),
            y: px(14),
            w: px(PREVIEW_WIDTH) - px(28),
            h: px(height) - px(28),
        };
        self.preview_key = Some(key);
        self.preview = None;
        let valid = visible && a.is_some_and(|v| v.identity(v.managed).is_ok());
        let mapped = valid && crop.is_some() && !minimized;
        with_scene(f.h, |s| s.set(None));
        // SAFETY: layout only our own controls. Shrink metadata before
        // showing the switch so its static label never covers the buttons.
        unsafe {
            MoveWindow(
                f.child(77),
                px(PREVIEW_X),
                px(43),
                px(if mapped { 274 } else { PREVIEW_WIDTH }),
                px(30),
                1,
            );
            MoveWindow(
                f.child(72),
                px(PREVIEW_X),
                px(PREVIEW_Y),
                px(PREVIEW_WIDTH),
                px(height),
                1,
            );
        }
        for id in [37, 38] {
            show(f.child(id), mapped);
            picked(f.child(id), mapped && (id == 38) == focused);
        }
        let mut scene = None;
        let message = if !visible || a.is_none() {
            "".into()
        } else if !valid {
            t!("refresh_window")
        } else if minimized {
            t!("minimized")
        } else if manual {
            t!("freeze_manual")
        } else if frozen {
            t!("frozen")
        } else if hidden {
            t!("window_hidden")
        } else if cropped && crop.is_none() {
            t!("no_preview")
        } else if let Some((thumb, layout)) = paint::Preview::open(f, hwnd, canvas, crop, focused) {
            self.preview = Some(thumb);
            scene = Some(layout);
            "".into()
        } else {
            t!("no_preview")
        };
        if mapped && scene.is_none() {
            // Geometry only. Never unhide or capture the source for a preview.
            scene = paint::Scene::layout(
                Rect {
                    h: canvas.h - px(32),
                    ..canvas
                },
                (bounds.w, bounds.h),
                crop,
                focused,
            );
        }
        with_scene(f.h, |s| s.set(scene));
        set(f.child(72), &message);
        // SAFETY: the geometry may change even if the label did not.
        unsafe {
            InvalidateRect(f.child(72), null(), 0);
        }
    }
}
