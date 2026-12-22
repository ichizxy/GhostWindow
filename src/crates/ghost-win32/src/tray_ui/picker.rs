//! 原生列表保留键盘导航、滚动、双击和辅助技术可读的完整窗口名。
use super::*;
use std::{
    cell::OnceCell,
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};

pub(super) const LIST: usize = 101;
pub(super) const PARK: usize = 102;
pub(super) const CROP: usize = 103;
pub(super) const FULL: usize = 104;
pub(super) const REFRESH: usize = 105;
pub(super) const MANAGE: usize = 106;
pub(super) const BUTTONS: [(usize, &str); 4] = [
    (MANAGE, "管理"),
    (REFRESH, "刷新"),
    (CROP, "框选区域"),
    (FULL, "整窗显示"),
];
pub(super) const EMPTY: &str = "没有可选窗口";

pub(super) struct Row {
    pub source: WindowSnapshot,
    pub icon: OnceCell<Option<shell::Icon>>,
}
#[derive(Default)]
pub(super) struct Picker {
    pub rows: RefCell<Vec<Row>>,
    pub thumbnails: RefCell<Vec<paint::Thumbnail>>,
    pub first: Cell<Option<usize>>,
    pub minimized: Cell<bool>,
    raised: Cell<Option<Instant>>,
    pub dpi: Cell<u32>,
    pub contrast: Cell<bool>,
    pub font: Cell<HFONT>,
}

impl Drop for Picker {
    fn drop(&mut self) {
        // SAFETY: 此时子控件已经销毁，不再占用字体。
        if !self.font.get().is_null() {
            unsafe {
                DeleteObject(self.font.get());
            }
        }
    }
}

impl Picker {
    pub fn clear(&self) {
        self.thumbnails.borrow_mut().clear();
        self.first.set(None);
        self.rows.borrow_mut().clear();
    }
    pub fn px(&self, n: i32) -> i32 {
        (n * self.dpi.get() as i32 + 48) / 96
    }

    /// 常规宽度单排；窄屏将两个创建动作完整移到下一排，避免压缩文字或点击区。
    fn footer(&self, width: i32) -> ([(usize, RECT); 5], i32) {
        let px = |n| self.px(n);
        let right = width - px(16);
        let h = px(36);
        let next = if width < px(480) { px(44) } else { 0 };
        let tools = if next == 0 { right - px(208) } else { right };
        let button = |x, y, w| RECT {
            left: x,
            top: y,
            right: x + px(w),
            bottom: y + h,
        };
        (
            [
                (PARK, button(px(18), 0, 108)),
                (MANAGE, button(tools - px(120), 0, 56)),
                (REFRESH, button(tools - px(56), 0, 56)),
                (CROP, button(right - px(200), next, 96)),
                (FULL, button(right - px(96), next, 96)),
            ],
            next + h,
        )
    }
}

fn candidates(
    manager: &impl Manager,
    sessions: &[Session],
    target: Option<u64>,
) -> Result<Vec<WindowSnapshot>, PlatformError> {
    let mut rows = crate::enumerate(target, true, |hwnd, pid, _| {
        pid != std::process::id()
            && manager.include(hwnd, pid)
            && !sessions.iter().any(|s| s.hwnd == hwnd)
    })?;
    rows.retain(|s| {
        !s.minimized
            && s.process.created_at.is_some()
            && s.class != "GhostWindow.Preview"
            && s.bounds.right > s.bounds.left
            && s.bounds.bottom > s.bounds.top
    });
    Ok(rows)
}

const LAYER_FLAGS: u32 = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;

fn should_lower(visible: bool, foreground: bool, deactivated: bool, elapsed: Duration) -> bool {
    // 前台申请被系统拒绝时不会有 WA_INACTIVE。短暂露出入口，不能长期遮挡其他应用。
    !visible || (!foreground && (deactivated || elapsed >= Duration::from_secs(8)))
}

impl Window {
    pub(super) fn control(&self, id: usize) -> HWND {
        // SAFETY: 只查找本窗口的直接子控件。
        unsafe { GetDlgItem(self.hwnd, id as i32) }
    }

    pub(super) fn create_controls(&self) -> Result<(), PlatformError> {
        let create = |id: usize, class, text: &str, style: u32| {
            // SAFETY: 系统内建类复制标题，控件随父窗口销毁，子窗口菜单参数为控件 ID。
            let h = unsafe {
                CreateWindowExW(
                    0,
                    class,
                    wide(text).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
                    0,
                    0,
                    0,
                    0,
                    self.hwnd,
                    id as HMENU,
                    self.module,
                    null(),
                )
            };
            if h.is_null() {
                return Err(PlatformError::last("CreateWindowExW(control)"));
            }
            Ok(())
        };
        create(
            LIST,
            w!("LISTBOX"),
            "窗口",
            WS_VSCROLL
                | (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32,
        )?;
        create(PARK, w!("BUTTON"), "停放原窗口", BS_AUTOCHECKBOX as u32)?;
        for (id, text) in BUTTONS {
            create(id, w!("BUTTON"), text, BS_OWNERDRAW as u32)?;
        }
        Ok(())
    }

    pub(super) fn layout(&self, center: bool) -> Result<(), PlatformError> {
        let p = &self.picker;
        let list = self.control(LIST);
        // SAFETY: 屏幕坐标与列表项均按当前显示器物理像素计算；位置更新只操作本窗口。
        unsafe {
            let monitor = if center {
                let mut cursor = POINT::default();
                GetCursorPos(&mut cursor);
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
            } else {
                if !self.visible() {
                    return Ok(());
                }
                MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST)
            };
            let screen = desktop::read_monitor(monitor)?;
            let a = screen.work_area;
            let mut contrast = HIGHCONTRASTW {
                cbSize: size_of::<HIGHCONTRASTW>() as u32,
                ..Default::default()
            };
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&raw mut contrast).cast(),
                0,
            );
            p.contrast.set(contrast.dwFlags & HCF_HIGHCONTRASTON != 0);
            if p.dpi.replace(screen.dpi) != screen.dpi {
                let font = CreateFontW(
                    -p.px(15),
                    0,
                    0,
                    0,
                    FW_NORMAL as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    w!("Microsoft YaHei UI"),
                );
                if font.is_null() {
                    return Err(PlatformError::last("CreateFontW"));
                }
                for id in [LIST, PARK, MANAGE, REFRESH, CROP, FULL] {
                    SendMessageW(self.control(id), WM_SETFONT, font as usize, 0);
                }
                let old = p.font.replace(font);
                if !old.is_null() {
                    DeleteObject(old);
                }
            }
            let mut frame = RECT::default();
            if AdjustWindowRectExForDpi(&mut frame, STYLE, 0, 0, screen.dpi) == 0 {
                return Err(PlatformError::last("AdjustWindowRectExForDpi"));
            }
            let (fw, fh) = (frame.right - frame.left, frame.bottom - frame.top);
            let width = p.px(520).min(a.right - a.left - fw).max(p.px(288));
            let (footer, footer_h) = p.footer(width);
            let row = p.px(84);
            let limit = ((a.bottom - a.top - fh - footer_h - p.px(64)) / row).clamp(1, 6);
            let list_h = (p.rows.borrow().len() as i32).clamp(1, limit) * row;
            let pad = p.px(12);
            let y = pad + list_h + p.px(14);
            let (w, h) = (width + fw, y + footer_h + p.px(16) + fh);
            let mut rect = RECT::default();
            GetWindowRect(self.hwnd, &mut rect);
            let (left, top) = if center {
                (
                    a.left + (a.right - a.left - w) / 2,
                    a.top + (a.bottom - a.top - h) / 2,
                )
            } else {
                (rect.left, rect.top)
            };
            if SetWindowPos(
                self.hwnd,
                null_mut(),
                left.min(a.right - w).max(a.left),
                top.min(a.bottom - h).max(a.top),
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) == 0
            {
                return Err(PlatformError::last("SetWindowPos"));
            }
            SendMessageW(list, LB_SETITEMHEIGHT, 0, row as isize);
            MoveWindow(list, pad, pad, width - 2 * pad, list_h, 1);
            for (id, r) in footer {
                MoveWindow(
                    self.control(id),
                    r.left,
                    y + r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    1,
                );
            }
            p.first.set(None);
            InvalidateRect(list, null(), 1);
        }
        Ok(())
    }

    pub(super) fn busy(&self, busy: bool) {
        let enabled = !busy && !self.picker.rows.borrow().is_empty();
        // SAFETY: 原生控件的启用状态也向辅助技术公开。
        unsafe {
            SetWindowTextW(
                self.hwnd,
                if busy {
                    w!("正在创建浮窗…")
                } else {
                    w!("选择窗口")
                },
            );
            for id in [LIST, PARK, CROP, FULL] {
                EnableWindow(self.control(id), enabled as i32);
            }
            EnableWindow(self.control(REFRESH), (!busy) as i32);
        }
    }

    fn focus(&self) {
        let id = if self.picker.rows.borrow().is_empty() {
            REFRESH
        } else {
            LIST
        };
        // SAFETY: 明确打开时一次性把本选择器放到已有置顶浮窗之上。Z 序与前台权分开；
        // 仅向系统请求一次前台，允许时才给本线程子控件键盘焦点。
        unsafe {
            if SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                LAYER_FLAGS | SWP_SHOWWINDOW,
            ) != 0
            {
                self.picker.raised.set(Some(Instant::now()));
            } else {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            if GetForegroundWindow() != self.hwnd {
                SetForegroundWindow(self.hwnd);
            }
            if GetForegroundWindow() == self.hwnd {
                SetFocus(self.control(id));
            }
        }
    }

    fn lower(&self) {
        // SAFETY: 只撤销本顶层窗口的置顶位，不改变其焦点、位置或激活其他窗口。
        if self.picker.raised.get().is_some()
            && unsafe { SetWindowPos(self.hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, LAYER_FLAGS) } != 0
        {
            self.picker.raised.set(None);
        }
    }

    pub(super) fn check_layer(&self, deactivated: bool) {
        let Some(start) = self.picker.raised.get() else {
            return;
        };
        // SAFETY: 只比较前台窗口句柄，不向其他进程发送消息。
        let foreground = unsafe { GetForegroundWindow() == self.hwnd };
        if should_lower(self.visible(), foreground, deactivated, start.elapsed()) {
            self.lower();
        }
    }

    pub(super) fn populate(
        &self,
        manager: &impl Manager,
        sessions: &[Session],
        activate: bool,
    ) -> Result<(), PlatformError> {
        let rows = candidates(manager, sessions, None)?;
        let list = self.control(LIST);
        let previous = if activate {
            None
        } else {
            // SAFETY: LB_GETCURSEL 在同线程同步读取；负值映射为越界项，不保留勾选。
            let index = unsafe { SendMessageW(list, LB_GETCURSEL, 0, 0) } as usize;
            self.picker.rows.borrow().get(index).and_then(|row| {
                let old = &row.source;
                rows.iter().position(|s| {
                    s.hwnd == old.hwnd
                        && s.process.pid == old.process.pid
                        && s.process.created_at == old.process.created_at
                        && s.thread_id == old.thread_id
                        && s.class == old.class
                })
            })
        };
        self.picker.clear();
        // SAFETY: 列表使用 LBS_HASSTRINGS，原生控件在同步通知中复制每个标题。
        unsafe {
            SendMessageW(list, WM_SETREDRAW, 0, 0);
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
            let add = |title: &str| {
                if SendMessageW(list, LB_ADDSTRING, 0, wide(title).as_ptr() as isize) < 0 {
                    return Err(PlatformError::last("LB_ADDSTRING"));
                }
                Ok(())
            };
            if rows.is_empty() {
                add(EMPTY)?;
            }
            for source in rows {
                add(&source.title)?;
                self.picker.rows.borrow_mut().push(Row {
                    source,
                    icon: OnceCell::new(),
                });
            }
            if self.picker.minimized.replace(false) {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.layout(!self.visible())?;
            SendMessageW(list, LB_SETCURSEL, previous.unwrap_or(0), 0);
            SendMessageW(list, WM_SETREDRAW, 1, 0);
            if previous.is_none() {
                SendMessageW(self.control(PARK), BM_SETCHECK, BST_UNCHECKED as usize, 0);
            }
            self.busy(false);
            if activate {
                self.focus();
            }
            InvalidateRect(list, null(), 1);
        }
        self.update_thumbnails();
        Ok(())
    }

    pub(super) fn visible(&self) -> bool {
        // SAFETY: 本线程查询顶级窗口，最小化时同样不保留实时缩略图。
        unsafe { IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 }
    }

    pub(super) fn dismiss(&self, registered: bool) {
        self.lower();
        // SAFETY: 托盘不可用时保留任务栏 / Alt+Tab 入口，不激活或遮挡刚创建的浮窗。
        unsafe {
            if !registered {
                ShowWindow(self.hwnd, SW_SHOWMINNOACTIVE);
            // 用户取消前台选择器时由系统正常切换焦点；已转交给浮窗时仅隐藏。
            } else if GetForegroundWindow() == self.hwnd
                || SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    LAYER_FLAGS | SWP_HIDEWINDOW | SWP_NOZORDER,
                ) == 0
            {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            SendMessageW(self.control(LIST), LB_RESETCONTENT, 0, 0);
        }
        self.picker.clear();
    }

    pub(super) fn open(
        &self,
        manager: &mut impl Manager,
        select: bool,
    ) -> Result<Option<u64>, String> {
        let list = self.control(LIST);
        // SAFETY: 仅查询内建控件，不借出外部指针。
        let (index, park) = unsafe {
            if !self.visible() || IsWindowEnabled(list) == 0 {
                return Ok(None);
            }
            (
                SendMessageW(list, LB_GETCURSEL, 0, 0) as usize,
                SendMessageW(self.control(PARK), BM_GETCHECK, 0, 0) == BST_CHECKED as isize,
            )
        };
        let sessions = manager.sessions();
        let source = {
            let rows = self.picker.rows.borrow();
            let Some(row) = rows.get(index) else {
                return Ok(None);
            };
            let old = &row.source;
            candidates(manager, &sessions, Some(old.hwnd))
                .map_err(|_| "无法读取窗口，请重试。")?
                .into_iter()
                .find(|s| {
                    s.process.pid == old.process.pid
                        && s.process.created_at == old.process.created_at
                        && s.thread_id == old.thread_id
                        && s.class == old.class
                })
                .ok_or("窗口已不可用，请重新选择。")?
        };
        let hwnd = source.hwnd;
        // 在启动子进程前交还置顶层，不等到它取得焦点后才移动选择器。
        self.lower();
        let info = manager.act(Action::Open {
            source: Box::new(source),
            select,
            park,
        })?;
        self.feedback(Ok(info));
        Ok(Some(hwnd))
    }

    pub(super) fn shortcut(&self, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN
            && !(msg.message == WM_SYSKEYDOWN && msg.wParam == VK_F10 as usize)
        {
            return false;
        }
        match msg.wParam as u16 {
            VK_ESCAPE => self.send(Event::Hide),
            VK_F5 => self.send(Event::Show),
            // SAFETY: 仅在接到本线程的键盘消息时读取修饰键。
            VK_F10 if unsafe { GetKeyState(VK_SHIFT as i32) < 0 } => self.send(Event::Menu(None)),
            VK_APPS => self.send(Event::Menu(None)),
            VK_RETURN if msg.hwnd == self.control(MANAGE) => self.send(Event::Menu(None)),
            VK_RETURN if msg.hwnd == self.control(REFRESH) => self.send(Event::Show),
            VK_RETURN => self.send(Event::Submit(msg.hwnd == self.control(CROP))),
            _ => return false,
        }
        true
    }
}

#[test]
fn transient_layer_yields_on_switch_or_minimize_and_expires_without_activation() {
    let short = Duration::from_secs(1);
    let long = Duration::from_secs(10);
    assert!(!should_lower(true, true, false, long));
    assert!(!should_lower(true, true, true, short)); // 已重新激活，旧失焦通知不能误降级。
    assert!(should_lower(true, false, true, short));
    assert!(should_lower(false, true, false, short));
    assert!(!should_lower(true, false, false, short));
    assert!(should_lower(true, false, false, long));
}

#[test]
fn footer_keeps_five_targets_separate_across_dpi_and_wrap() {
    let p = Picker::default();
    for dpi in [96, 120, 144, 168, 192, 240, 288, 384] {
        p.dpi.set(dpi);
        for dip in [288, 320, 394, 479, 480, 520] {
            let width = p.px(dip);
            let (items, height) = p.footer(width);
            assert_eq!(items[1].0, MANAGE);
            assert_eq!(items[3].1.top > 0, dip < 480);
            for (i, (_, r)) in items.iter().enumerate() {
                assert!(r.left >= 0 && r.top >= 0 && r.right <= width && r.bottom <= height);
                assert!(r.right - r.left >= p.px(56) && r.bottom - r.top >= p.px(36));
                for (_, other) in &items[i + 1..] {
                    assert!(
                        r.right <= other.left || r.bottom <= other.top,
                        "{dpi} DPI, {dip} DIP"
                    );
                }
            }
        }
    }
}
