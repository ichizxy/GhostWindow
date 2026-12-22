//! 只向已核验的源客户区或同进程子控件投递值消息。目标不响应也不在 UI 线程等待。
use crate::{
    PlatformError, WindowSnapshot, desktop,
    windows::{birth_time, owner},
};
use std::cell::Cell;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::ScreenToClient},
    System::Threading::*,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

type Point = (i32, i32);
type Size = (u32, u32);
type Result<T> = std::result::Result<T, PlatformError>;
const INVALID: PlatformError = PlatformError {
    operation: "proxy.target",
    code: ERROR_INVALID_WINDOW_HANDLE,
};
const STALE: PlatformError = PlatformError {
    operation: "proxy.layout",
    code: ERROR_INVALID_DATA,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

#[derive(Clone, Copy)]
pub enum Mouse {
    Down(Button),
    Move,
    Up(Button),
    Wheel { delta: i16, horizontal: bool },
}

#[derive(Clone, Copy)]
pub enum Key {
    Text(u16),
    Edit { code: u16, scan: u32 },
}

#[derive(Clone, Copy)]
pub enum Event {
    Query,
    Toggle,
    Cancel,
    Invalidate,
    Pointer {
        mouse: Mouse,
        point: Point,
        modifiers: u16,
    },
    Key(Key),
}

#[derive(Default, Clone, Copy)]
pub struct Status {
    pub enabled: bool,
    pub dragging: bool,
    pub warn: bool,
}

/// 仅存核验所需身份和未配对的释放消息，不记录源标题、文本或输入历史。
pub struct Source {
    root: HWND,
    parking: Cell<Option<crate::parking::ParkingMarker>>,
    pid: u32,
    created: Option<u64>,
    thread: u32,
    class: Vec<u16>,
    pending: Pending,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Target {
    hwnd: HWND,
    thread: u32,
    class: u32,
}

#[derive(Clone, Copy)]
pub struct Hit {
    pub target: Target,
    push: bool,
}

// 拖动中也能按编辑键。键盘释放失败会触发取消拖动，两条收尾不能互相覆盖。
#[derive(Default)]
struct Pending {
    key: Cell<Option<Release>>,
    mouse: Cell<Option<Release>>,
}

impl Pending {
    fn cancel_mouse(&self, hit: Hit, button: Button) {
        // 正常 UP 投递暂时失败时，只重试该 UP，不能再补第二次取消。
        if !hit.push && self.mouse.get().is_none() {
            self.mouse.set(Some(Release::cancelled(hit.target, button)));
        }
    }

    fn press_edit(
        &self,
        target: Target,
        code: u16,
        scan: u32,
        send: impl FnOnce(Target, u32, WPARAM, LPARAM) -> Result<()>,
    ) -> Result<()> {
        if self.key.get().is_some() || self.mouse.get().is_some() {
            return Err(PlatformError {
                operation: "proxy.release",
                code: ERROR_BUSY,
            });
        }
        let lp = (scan & 0x1ff0000) | 1;
        send(target, WM_KEYDOWN, code as _, lp as _)?;
        self.key.set(Some(Release {
            target,
            msg: WM_KEYUP,
            wp: code as _,
            lp: (lp | 0xc0000000) as _,
            cancel: false,
        }));
        Ok(())
    }

    fn flush(&self, mut send: impl FnMut(Target, u32, WPARAM, LPARAM) -> Result<()>) -> Result<()> {
        // 即使一个目标仍忙，另一个也要尝试一次。
        let key = drain(&self.key, &mut send);
        let mouse = drain(&self.mouse, send);
        key.and(mouse)
    }
}

#[derive(Clone, Copy)]
struct Release {
    target: Target,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    cancel: bool,
}

impl Release {
    // 取消先撤销控件的按压态，再在客户区外补 UP，不能把失焦变成点击。
    fn cancelled(target: Target, button: Button) -> Self {
        let (msg, wp) = mouse_message(Mouse::Up(button), 0, None);
        Self {
            target,
            msg,
            wp,
            lp: -1,
            cancel: true,
        }
    }
}

fn drain(
    slot: &Cell<Option<Release>>,
    mut send: impl FnMut(Target, u32, WPARAM, LPARAM) -> Result<()>,
) -> Result<()> {
    let Some(mut release) = slot.get() else {
        return Ok(());
    };
    let result = (|| {
        if release.cancel {
            send(release.target, WM_CANCELMODE, 0, 0)?;
            release.cancel = false;
            slot.set(Some(release));
        }
        send(release.target, release.msg, release.wp, release.lp)
    })();
    if result.is_ok() || result.is_err_and(|e| e.code == ERROR_INVALID_WINDOW_HANDLE) {
        slot.set(None);
    }
    result
}

fn push_class(class: &str, style: i32) -> bool {
    let forms = "WindowsForms10.BUTTON.app.";
    style as u32 & WS_CHILD != 0
        && matches!(style & BS_TYPEMASK, BS_PUSHBUTTON | BS_DEFPUSHBUTTON)
        && (class.eq_ignore_ascii_case("Button")
            || class
                .get(..forms.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(forms)))
}

fn is_push_button(h: HWND) -> bool {
    let mut class = [0u16; 256];
    // SAFETY: 同进程子窗口已核验；只接受系统和 WinForms 标准按钮，不猜自绘类。
    unsafe {
        let n = GetClassNameW(h, class.as_mut_ptr(), class.len() as i32);
        n > 0
            && push_class(
                &String::from_utf16_lossy(&class[..n as usize]),
                GetWindowLongW(h, GWL_STYLE),
            )
    }
}

fn pack((x, y): Point) -> Result<LPARAM> {
    let x = i16::try_from(x).map_err(|_| STALE)?;
    let y = i16::try_from(y).map_err(|_| STALE)?;
    Ok((x as u16 as isize) | ((y as u16 as isize) << 16))
}

fn contains(r: RECT, p: POINT) -> bool {
    r.left <= p.x && p.x < r.right && r.top <= p.y && p.y < r.bottom
}

fn screen_point(rect: RECT, size: Size, (x, y): Point) -> Option<POINT> {
    if u32::try_from(rect.right.checked_sub(rect.left)?).ok()? != size.0
        || u32::try_from(rect.bottom.checked_sub(rect.top)?).ok()? != size.1
    {
        return None;
    }
    let p = POINT {
        x: rect.left.checked_add(x)?,
        y: rect.top.checked_add(y)?,
    };
    contains(rect, p).then_some(p)
}

impl Source {
    pub fn new(snapshot: &WindowSnapshot) -> Self {
        Self {
            root: snapshot.hwnd as HWND,
            parking: Cell::new(None),
            pid: snapshot.process.pid,
            created: snapshot.process.created_at,
            thread: snapshot.thread_id,
            class: snapshot.class.encode_utf16().collect(),
            pending: Pending::default(),
        }
    }

    /// 仅记录本次租约标记，不持有租约；还原后自动失效。
    pub fn bind_parking(&self, lease: &crate::ParkingLease) {
        self.parking.set(Some(lease.marker));
    }

    fn verify_root(&self) -> Result<()> {
        let h = self.root;
        if self.created.is_none() || owner(h)? != (self.thread, self.pid) {
            return Err(INVALID);
        }
        // SAFETY: 只查询源进程，临时句柄由 OwnedHandle 在本次投递前释放。
        unsafe {
            if self.pid == GetCurrentProcessId() || GetAncestor(h, GA_ROOT) != h {
                return Err(INVALID);
            }
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.pid);
            if raw.is_null() {
                return Err(PlatformError::last("OpenProcess"));
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            let mut class = [0u16; 256];
            let n = GetClassNameW(h, class.as_mut_ptr(), class.len() as i32);
            if n <= 0
                || class[..n as usize] != self.class
                || Some(birth_time(&handle)?) != self.created
            {
                return Err(INVALID);
            }
        }
        Ok(())
    }

    fn screen(&self, size: Size, p: Point) -> Result<POINT> {
        self.verify_root()?;
        let h = self.root;
        let mut cloak = 0u32;
        let mut frame = RECT::default();
        // SAFETY: 查询源窗口的物理可见框；DWM 不可用或尺寸无法唯一对应时不猜偏移。
        unsafe {
            if IsIconic(h) != 0
                || IsHungAppWindow(h) != 0
                || DwmGetWindowAttribute(
                    h,
                    DWMWA_CLOAKED as _,
                    (&raw mut cloak).cast(),
                    size_of_val(&cloak) as _,
                ) < 0
                || cloak != 0
            {
                return Err(INVALID);
            }
            if DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS as _,
                (&raw mut frame).cast(),
                size_of_val(&frame) as _,
            ) >= 0
                && let Some(pt) = screen_point(frame, size, p)
            {
                return Ok(pt);
            }
            if GetWindowRect(h, &mut frame) != 0
                && let Some(pt) = screen_point(frame, size, p)
            {
                return Ok(pt);
            }
        }
        Err(STALE)
    }

    fn target(&self, h: HWND, active: bool) -> Result<Target> {
        let (thread, pid) = owner(h)?;
        // SAFETY: 只遍历验证过的祖先链，拒绝其他进程嵌入、换父、不可用的控件。
        unsafe {
            if pid != self.pid
                || GetAncestor(h, GA_ROOT) != self.root
                || (active && (IsWindowEnabled(h) == 0 || IsWindowVisible(h) == 0))
            {
                return Err(INVALID);
            }
            let class = GetClassLongW(h, GCW_ATOM);
            if class == 0 {
                return Err(INVALID);
            }
            Ok(Target {
                hwnd: h,
                thread,
                class,
            })
        }
    }

    fn check(&self, target: Target, active: bool) -> Result<()> {
        let mut h = target.hwnd;
        for _ in 0..32 {
            let current = self.target(h, active)?;
            if h == target.hwnd && current != target {
                return Err(INVALID);
            }
            if h == self.root {
                return (current.thread == self.thread).then_some(()).ok_or(INVALID);
            }
            // SAFETY: 只读本层 HWND 的直接父级，限制祖先遍历深度。
            h = unsafe { GetAncestor(h, GA_PARENT) };
        }
        Err(INVALID)
    }

    fn pick(&self, screen: POINT) -> Result<Target> {
        let mut h = self.root;
        for _ in 0..32 {
            let target = self.target(h, true)?;
            let mut pt = screen;
            let mut rect = RECT::default();
            // SAFETY: 在 PMv2 下只命中物理客户区，不使用全桌面命中，不穿过禁用控件。
            unsafe {
                if ScreenToClient(h, &mut pt) == 0
                    || GetClientRect(h, &mut rect) == 0
                    || !contains(rect, pt)
                {
                    return Err(STALE);
                }
                let mut child =
                    ChildWindowFromPointEx(h, pt, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT);
                if child.is_null() && self.parking.get().is_some_and(|m| m.active(self.root)) {
                    // 透明停放会让普通命中即使在客户区内也返回 NULL。仍只查直接子窗，
                    // 不向透明子控件投递；下一轮按原路径复核归属、可见性和启用状态。
                    child = RealChildWindowFromPoint(h, pt);
                    if !child.is_null()
                        && child != h
                        && GetWindowLongW(child, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT != 0
                    {
                        return Err(INVALID);
                    }
                }
                if child == h {
                    return Ok(target);
                }
                if child.is_null() {
                    return Err(INVALID);
                }
                h = child;
            }
        }
        Err(INVALID)
    }

    /// 临时队列失败不丢配对；每个槽至多尝试一次，核身失败绝不重新命中。
    pub fn flush(&self) -> Result<()> {
        self.pending.flush(|target, msg, wp, lp| {
            self.verify_root()?;
            self.check(target, false)?;
            post(target, msg, wp, lp)
        })
    }

    /// 仅调用方已捕获的同一按键可继续发往按下的子控件，包括拖出该控件。
    pub fn pointer(
        &self,
        size: Size,
        p: Point,
        pinned: Option<(Hit, Button)>,
        inside: bool,
        mouse: Mouse,
        modifiers: u16,
    ) -> Result<Hit> {
        desktop::with_dpi(|| {
            self.flush()?;
            let screen = self.screen(size, p)?;
            let target = match pinned {
                Some((hit, _)) => hit.target,
                None => self.pick(screen)?,
            };
            // 普通按钮走唯一一条点击路径。不模拟前台焦点，不先发 DOWN 再猜测是否需补点。
            if let Some((hit, _)) = pinned
                && hit.push
            {
                if matches!(mouse, Mouse::Up(Button::Left))
                    && inside
                    && self.pick(screen)? == target
                    && is_push_button(target.hwnd)
                {
                    self.check(target, true)?;
                    post(target, BM_CLICK, 0, 0)?;
                }
                return Ok(hit);
            }
            if matches!(mouse, Mouse::Down(Button::Left)) && is_push_button(target.hwnd) {
                self.check(target, true)?;
                return Ok(Hit { target, push: true });
            }
            let wheel = matches!(mouse, Mouse::Wheel { .. });
            let point = logical(self.root, target.hwnd, screen, wheel)?;
            let (msg, wp) = mouse_message(mouse, modifiers, pinned.map(|(_, button)| button));
            self.check(target, true)?;
            if matches!(mouse, Mouse::Up(_)) {
                self.pending.mouse.set(Some(Release {
                    target,
                    msg,
                    wp,
                    lp: point,
                    cancel: false,
                }));
                self.flush()?;
            } else {
                post(target, msg, wp, point)?;
            }
            Ok(Hit {
                target,
                push: false,
            })
        })
    }

    pub fn cancel(&self, hit: Hit, button: Button) -> Result<()> {
        self.pending.cancel_mouse(hit, button);
        self.flush()
    }

    pub fn key(&self, size: Size, target: Target, key: Key) -> Result<()> {
        desktop::with_dpi(|| {
            self.flush()?;
            self.screen(size, (0, 0))?;
            self.check(target, true)?;
            match key {
                Key::Text(ch) if matches!(ch, 8 | 9 | 13 | 32..=u16::MAX) => {
                    // SAFETY: 非 Unicode 窗口只发送 ASCII，避免跨代码页写入错误字符。
                    if ch > 127 && unsafe { IsWindowUnicode(target.hwnd) } == 0 {
                        return Err(STALE);
                    }
                    post(target, WM_CHAR, ch as _, 1)
                }
                Key::Edit { code, scan }
                    if matches!(
                        code,
                        VK_LEFT
                            | VK_RIGHT
                            | VK_UP
                            | VK_DOWN
                            | VK_HOME
                            | VK_END
                            | VK_DELETE
                            | VK_PRIOR
                            | VK_NEXT
                    ) =>
                {
                    self.pending.press_edit(target, code, scan, post)?;
                    // DOWN 后控件可能立即禁用；释放只核验原身份，不重新命中。
                    self.flush()
                }
                _ => Ok(()),
            }
        })
    }
}

fn logical(root: HWND, h: HWND, mut p: POINT, wheel: bool) -> Result<LPARAM> {
    // SAFETY: 先把物理屏幕点转换到目标的 DPI 上下文，再求客户区点。
    // 拖到控件外时只在父子 DPI 上下文相同的情况下借用顶层换算。
    unsafe {
        let ctx = GetWindowDpiAwarenessContext(h);
        let mut converted = p;
        if ctx.is_null() {
            return Err(STALE);
        }
        if PhysicalToLogicalPointForPerMonitorDPI(h, &mut converted) != 0 {
            p = converted;
        } else if AreDpiAwarenessContextsEqual(ctx, GetWindowDpiAwarenessContext(root)) == 0
            || PhysicalToLogicalPointForPerMonitorDPI(root, &mut p) == 0
        {
            return Err(STALE);
        }
        desktop::with_context(ctx, || {
            if !wheel && ScreenToClient(h, &mut p) == 0 {
                return Err(STALE);
            }
            pack((p.x, p.y))
        })
    }
}

fn mouse_message(mouse: Mouse, modifiers: u16, held: Option<Button>) -> (u32, WPARAM) {
    use Mouse::*;
    let wp = (modifiers & 0x0c) as usize; // 只保留 Shift 和 Ctrl，按键状态只来自本次配对。
    match mouse {
        Down(Button::Left) => (WM_LBUTTONDOWN, wp | 1),
        Down(Button::Right) => (WM_RBUTTONDOWN, wp | 2),
        Up(Button::Left) => (WM_LBUTTONUP, wp),
        Up(Button::Right) => (WM_RBUTTONUP, wp),
        Move => (
            WM_MOUSEMOVE,
            wp | match held {
                None => 0,
                Some(Button::Left) => 1,
                Some(Button::Right) => 2,
            },
        ),
        Wheel { delta, horizontal } => (
            if horizontal {
                WM_MOUSEHWHEEL
            } else {
                WM_MOUSEWHEEL
            },
            wp | ((delta as u16 as usize) << 16),
        ),
    }
}

fn post(target: Target, msg: u32, wp: WPARAM, lp: LPARAM) -> Result<()> {
    // SAFETY: HWND 已核验；只投递上方白名单值消息，不共享地址或改变前台窗口。
    if unsafe { PostMessageW(target.hwnd, msg, wp, lp) } == 0 {
        return Err(PlatformError::last("PostMessageW"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn button_activation_is_only_for_native_child_push_controls() {
        let style = WS_CHILD as i32;
        assert!(push_class("Button", style));
        assert!(push_class(
            "WindowsForms10.BUTTON.app.0.f0",
            style | BS_DEFPUSHBUTTON
        ));
        assert!(!push_class("CustomButton", style));
        assert!(!push_class("Button", style | BS_CHECKBOX));
        assert!(!push_class("Button", style | BS_OWNERDRAW));
        assert!(!push_class("Button", 0));
    }

    fn test_target() -> Target {
        Target {
            hwnd: std::ptr::null_mut(),
            thread: 1,
            class: 1,
        }
    }

    const BUSY: PlatformError = PlatformError {
        operation: "PostMessageW",
        code: ERROR_NOT_ENOUGH_QUOTA,
    };

    #[test]
    fn edit_retry_releases_only_the_original_key_even_when_drag_is_cancelled() {
        let pending = Pending::default();
        let key = test_target();
        let mouse = Target { thread: 2, ..key };
        let mut messages = Vec::new();
        pending
            .press_edit(key, VK_LEFT, 0xe14b1234, |t, msg, wp, lp| {
                messages.push((t.thread, msg, wp, lp));
                Ok(())
            })
            .unwrap();
        assert_eq!(
            pending.flush(|t, msg, wp, lp| {
                messages.push((t.thread, msg, wp, lp));
                Err(BUSY)
            }),
            Err(BUSY)
        );
        assert!(
            pending
                .press_edit(mouse, VK_RIGHT, 0, |_, _, _, _| unreachable!())
                .is_err()
        );
        pending.cancel_mouse(
            Hit {
                target: mouse,
                push: false,
            },
            Button::Left,
        );
        assert_eq!(
            pending.flush(|t, msg, wp, lp| {
                messages.push((t.thread, msg, wp, lp));
                if msg == WM_KEYUP { Err(BUSY) } else { Ok(()) }
            }),
            Err(BUSY)
        );
        pending
            .flush(|t, msg, wp, lp| {
                messages.push((t.thread, msg, wp, lp));
                Ok(())
            })
            .unwrap();
        pending.flush(|_, _, _, _| unreachable!()).unwrap();
        let up = (1, WM_KEYUP, VK_LEFT as usize, 0xc14b0001);
        assert_eq!(
            messages,
            [
                (1, WM_KEYDOWN, VK_LEFT as usize, 0x014b0001),
                up,
                up,
                (2, WM_CANCELMODE, 0, 0),
                (2, WM_LBUTTONUP, 0, -1),
                up
            ]
        );
    }

    #[test]
    fn edit_does_not_release_a_failed_press_or_redirect_a_stale_release() {
        let pending = Pending::default();
        let target = test_target();
        assert_eq!(
            pending.press_edit(target, VK_END, 0, |_, _, _, _| Err(BUSY)),
            Err(BUSY)
        );
        pending.flush(|_, _, _, _| unreachable!()).unwrap();
        pending
            .press_edit(target, VK_END, 0, |_, _, _, _| Ok(()))
            .unwrap();
        assert_eq!(
            pending.flush(|t, msg, _, _| {
                assert!(t == target);
                assert_eq!(msg, WM_KEYUP);
                Err(INVALID)
            }),
            Err(INVALID)
        );
        pending.flush(|_, _, _, _| unreachable!()).unwrap();
    }

    #[test]
    fn cancellation_is_not_a_click_and_retry_does_not_replay_cancel() {
        let slot = Cell::new(Some(Release::cancelled(test_target(), Button::Left)));
        let mut messages = Vec::new();
        let attempt = drain(&slot, |target, msg, _, lp| {
            assert!(target == test_target());
            messages.push((msg, lp));
            if msg == WM_LBUTTONUP {
                Err(BUSY)
            } else {
                Ok(())
            }
        });
        assert_eq!(attempt, Err(BUSY));
        assert!(slot.get().is_some());
        drain(&slot, |target, msg, _, lp| {
            assert!(target == test_target());
            messages.push((msg, lp));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            messages,
            [(WM_CANCELMODE, 0), (WM_LBUTTONUP, -1), (WM_LBUTTONUP, -1)]
        );
        assert!(slot.get().is_none());
    }

    #[test]
    fn failed_up_preserves_original_point_until_delivered_or_identity_lost() {
        let pending = Pending::default();
        pending.mouse.set(Some(Release {
            target: test_target(),
            msg: WM_RBUTTONUP,
            wp: 8,
            lp: 42,
            cancel: false,
        }));
        assert!(pending.flush(|_, _, _, _| Err(STALE)).is_err());
        pending.cancel_mouse(
            Hit {
                target: test_target(),
                push: false,
            },
            Button::Right,
        );
        assert!(
            pending
                .press_edit(test_target(), VK_END, 0, |_, _, _, _| unreachable!())
                .is_err()
        );
        assert_eq!(
            pending.flush(|target, msg, wp, lp| {
                assert!(target == test_target());
                assert_eq!((msg, wp, lp), (WM_RBUTTONUP, 8, 42));
                Err(INVALID)
            }),
            Err(INVALID)
        );
        pending.flush(|_, _, _, _| unreachable!()).unwrap();
    }

    #[test]
    fn frame_and_wheel_keep_signed_screen_coordinates() {
        let r = RECT {
            left: -210,
            top: -33,
            right: 100,
            bottom: 120,
        };
        let pt = screen_point(r, (310, 153), (10, 28)).unwrap();
        assert_eq!(pack((pt.x, pt.y)), Ok(0xfffbff38));
        assert!(screen_point(r, (311, 153), (10, 28)).is_none());
        assert!(pack((32768, 0)).is_err());
        assert_eq!(
            mouse_message(
                Mouse::Wheel {
                    delta: -120,
                    horizontal: false
                },
                0xffff,
                None
            ),
            (WM_MOUSEWHEEL, 0xff88000c)
        );
        assert_eq!(
            mouse_message(Mouse::Move, 1, Some(Button::Right)),
            (WM_MOUSEMOVE, 2)
        );
    }
}
