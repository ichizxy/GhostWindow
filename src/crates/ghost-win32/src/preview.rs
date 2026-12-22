//! 同源视图共用一个消息窗口。UI 线程拥有所有 HWND 和消息泵，捕获线程只有可失效的唤醒器。
use crate::proxy::{Button, Event, Key, Mouse, Status};
use crate::{Bounds, PlatformError, desktop};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ptr::{null, null_mut},
    rc::Rc,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{ClientToScreen, InvalidateRect, ScreenToClient, ValidateRect},
        System::{Diagnostics::Debug::MessageBeep, LibraryLoader::GetModuleHandleW},
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_C, VK_CONTROL, VK_ESCAPE,
                VK_F6, VK_F7, VK_F8, VK_F9, VK_G, VK_N, VK_R, VK_SHIFT,
            },
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const CLASS: *const u16 = w!("GhostWindow.Preview");
const FRAME: u32 = WM_APP + 1;
const SOURCE_CLOSED: u32 = WM_APP + 2;
const MANAGEMENT: u32 = WM_APP + 3;
const FIRST_FRAME: usize = 1;
const HOVER: usize = 2;
const SAMPLE_MS: u32 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewExit {
    Closed,
    SourceClosed,
    FirstFrameTimeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewMode {
    Normal,
    Picking,
    Dragging,
}

/// 鼠标点均为客户区物理像素。平台层只管理指针捕获，不解释源纹理坐标。
#[derive(Clone, Copy)]
pub enum PreviewInput {
    Query,
    Begin,
    Reset,
    Cancel,
    /// 系统交接焦点或取消模态操作，区别于用户主动取消框选。
    Interrupted,
    Press((i32, i32)),
    Motion((i32, i32)),
    Release((i32, i32)),
    Resize((u32, u32)),
}

struct Signal {
    hwnd: usize,
    pending: AtomicBool,
    closed: AtomicBool,
    shutdown: AtomicBool,
    management: AtomicBool,
}

pub struct PreviewWake(Weak<Signal>);
impl PreviewWake {
    pub fn frame(&self) {
        if let Some(s) = self.0.upgrade()
            && !s.pending.swap(true, Ordering::AcqRel)
        {
            // SAFETY: 只传常量；队列满时仍为最后一张静帧尝试非排队唤醒。
            if unsafe {
                PostMessageW(s.hwnd as HWND, FRAME, 0, 0) == 0
                    && SendNotifyMessageW(s.hwnd as HWND, FRAME, 0, 0) == 0
            } {
                s.pending.store(false, Ordering::Release);
            }
        }
    }
    pub fn source_closed(&self) {
        self.close(false);
    }

    pub fn shutdown(&self) {
        self.close(true);
    }

    /// 只唤醒主循环。命令必须从该会话自己的管道队列取，不信任外来窗口消息。
    pub fn management(&self) {
        if let Some(s) = self.0.upgrade() {
            s.management.store(true, Ordering::Release);
            // SAFETY: 仅投递常量，不跨线程借用数据。
            unsafe {
                if SendNotifyMessageW(s.hwnd as HWND, MANAGEMENT, 0, 0) == 0 {
                    PostMessageW(s.hwnd as HWND, MANAGEMENT, 0, 0);
                }
            }
        }
    }

    fn close(&self, shutdown: bool) {
        if let Some(s) = self.0.upgrade() {
            if shutdown {
                s.shutdown.store(true, Ordering::Release);
            }
            s.closed.store(true, Ordering::Release);
            // SAFETY: 非排队通知不占用 PostMessage 的队列槽，跨线程也不等待 UI。
            // 只传常量，不借出任何回调数据。即使唤醒失败，泵也会在阻塞前检查 closed。
            unsafe {
                if SendNotifyMessageW(s.hwnd as HWND, SOURCE_CLOSED, 0, 0) == 0 {
                    PostMessageW(s.hwnd as HWND, SOURCE_CLOSED, 0, 0);
                }
            }
        }
    }
}

/// 图像通知允许合并；有序命令只在退出窗口过程后执行，避免重入时销毁窗口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewAction {
    Management,
    Draw {
        frame_pending: bool,
    },
    Duplicate(u64),
    ToggleGhost(u64),
    Sample {
        point: (i32, i32),
        interacting: u64,
        layout_changed: bool,
    },
    Close(u64),
}

struct Hub {
    hwnd: HWND,
    instance: HINSTANCE,
    signal: Arc<Signal>,
    // 仅借用一个可见窗口合并 WM_PAINT；其关闭后由下一帧自动改选。
    anchor: Cell<HWND>,
    // UI 线程的待重画标记独立于 WGC 通知，静帧上的编辑也可补绘。
    redraw: Cell<bool>,
    last_sample: Cell<Option<Instant>>,
    layout_changed: Cell<bool>,
    interacting: Cell<HWND>,
    first_shown: Cell<bool>,
}

impl Hub {
    fn retire(&self, hwnd: HWND) {
        if self.anchor.get() == hwnd {
            self.anchor.set(null_mut());
            if self.signal.pending.load(Ordering::Acquire) {
                // 原 WM_PAINT 即将随 HWND 消失。主循环直接复查，不依赖重新投递。
                self.redraw.set(true);
            }
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        // SAFETY: 仅 UI 线程持有 Rc；最后一个视图已先行销毁。
        unsafe {
            DestroyWindow(self.hwnd);
            UnregisterClassW(CLASS, self.instance);
        }
    }
}

pub struct PreviewLoop(Rc<Hub>);

fn view_style(composition: bool) -> WINDOW_EX_STYLE {
    let mut style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    if composition {
        style |= WS_EX_NOREDIRECTIONBITMAP;
    }
    style
}

impl PreviewLoop {
    pub fn new() -> Result<Self, PlatformError> {
        desktop::with_dpi(|| {
            // SAFETY: 隐藏的消息窗口只负责接收本源通知，生命周期独立于可见视图。
            unsafe {
                let instance = GetModuleHandleW(null());
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    cbWndExtra: size_of::<isize>() as i32,
                    ..Default::default()
                };
                if RegisterClassW(&class) == 0 {
                    return Err(PlatformError::last("RegisterClassW"));
                }
                let hwnd = CreateWindowExW(
                    0,
                    CLASS,
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    instance,
                    null(),
                );
                if hwnd.is_null() {
                    let e = PlatformError::last("CreateWindowExW");
                    UnregisterClassW(CLASS, instance);
                    return Err(e);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, hwnd as isize);
                Ok(Self(Rc::new(Hub {
                    hwnd,
                    instance,
                    signal: Arc::new(Signal {
                        hwnd: hwnd as usize,
                        pending: false.into(),
                        closed: false.into(),
                        shutdown: false.into(),
                        management: false.into(),
                    }),
                    anchor: Cell::new(null_mut()),
                    redraw: Cell::new(false),
                    last_sample: Cell::new(None),
                    layout_changed: Cell::new(true),
                    interacting: Cell::new(null_mut()),
                    first_shown: Cell::new(false),
                })))
            }
        })
    }

    pub fn create(&self, bounds: Bounds) -> Result<PreviewWindow, PlatformError> {
        self.create_with_composition(bounds, false)
    }

    pub fn create_with_composition(
        &self,
        bounds: Bounds,
        composed: bool,
    ) -> Result<PreviewWindow, PlatformError> {
        desktop::with_dpi(|| {
            // SAFETY: 消息窗口先于视图创建、后于视图销毁；第一帧提交前保持隐藏。
            unsafe {
                let hwnd = CreateWindowExW(
                    view_style(composed),
                    CLASS,
                    w!("幽灵窗口"),
                    WS_POPUP | WS_THICKFRAME,
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    null_mut(),
                    null_mut(),
                    self.0.instance,
                    null(),
                );
                if hwnd.is_null() {
                    return Err(PlatformError::last("CreateWindowExW"));
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.0.hwnd as isize);
                Ok(PreviewWindow {
                    hwnd,
                    hub: Rc::clone(&self.0),
                    ready: Cell::new(false),
                    shown: Cell::new(false),
                })
            }
        })
    }

    pub fn wake(&self) -> PreviewWake {
        PreviewWake(Arc::downgrade(&self.0.signal))
    }

    /// 一组窗口共用一个定时器；全部常显时不采样。
    pub fn watch_pointer(&self, enabled: bool) -> Result<(), PlatformError> {
        if self.0.last_sample.get().is_some() == enabled {
            return Ok(());
        }
        // SAFETY: 定时器绑定到同线程消息窗口，由该窗口销毁时自动清理。
        unsafe {
            if enabled {
                if SetTimer(self.0.hwnd, HOVER, SAMPLE_MS, None) == 0 {
                    return Err(PlatformError::last("SetTimer"));
                }
                self.0.last_sample.set(Some(Instant::now()));
                self.0.layout_changed.set(true);
            } else {
                KillTimer(self.0.hwnd, HOVER);
                self.0.last_sample.set(None);
            }
        }
        Ok(())
    }

    /// 与命令诊断一起提示复制失败；不弹阻断其他视图或源关闭的模态框。
    pub fn warn(&self) {
        // SAFETY: 仅播放系统警告提示音，无窗口所有权转移。
        unsafe {
            MessageBeep(MB_ICONWARNING);
        }
    }

    /// dispatch 返回 true 表示最后一个视图已关闭。模态拖拽和菜单中仍能分发画面。
    pub fn run(
        &self,
        input: Option<&dyn Fn(u64, PreviewInput) -> PreviewMode>,
        dispatch: impl FnMut(PreviewAction) -> Result<bool, PlatformError>,
    ) -> Result<PreviewExit, PlatformError> {
        self.run_inner(true, input, None, dispatch)
    }

    pub fn run_with_proxy(
        &self,
        input: &dyn Fn(u64, PreviewInput) -> PreviewMode,
        proxy: &dyn Fn(u64, Event) -> Status,
        dispatch: impl FnMut(PreviewAction) -> Result<bool, PlatformError>,
    ) -> Result<PreviewExit, PlatformError> {
        self.run_inner(true, Some(input), Some(proxy), dispatch)
    }

    fn run_inner(
        &self,
        multiple: bool,
        input: Option<&dyn Fn(u64, PreviewInput) -> PreviewMode>,
        proxy: Option<&dyn Fn(u64, Event) -> Status>,
        mut dispatch: impl FnMut(PreviewAction) -> Result<bool, PlatformError>,
    ) -> Result<PreviewExit, PlatformError> {
        let state = Ui {
            hub: &self.0,
            multiple,
            input,
            proxy,
            dispatch: RefCell::new(&mut dispatch),
            commands: RefCell::new(VecDeque::new()),
            result: Cell::new(None),
        };
        desktop::with_dpi(|| {
            let hwnd = self.0.hwnd;
            let mut msg = MSG::default();
            // SAFETY: 仅消息窗口额外槽位 0 借用栈上的 Ui，地址在循环内稳定。
            // 可见窗口只持有消息 HWND。先断开借用再返回，包括错误和展开路径。
            unsafe {
                if GetWindowLongPtrW(hwnd, 0) != 0 {
                    return Err(PlatformError {
                        operation: "PreviewLoop.run",
                        code: ERROR_BUSY,
                    });
                }
                if SetTimer(hwnd, FIRST_FRAME, 10_000, None) == 0 {
                    return Err(PlatformError::last("SetTimer"));
                }
                struct Binding(HWND);
                impl Drop for Binding {
                    fn drop(&mut self) {
                        // SAFETY: 绑定和解绑在相同 UI 线程，Rc 保证消息 HWND 仍存在。
                        unsafe {
                            SetWindowLongPtrW(self.0, 0, 0);
                            KillTimer(self.0, FIRST_FRAME);
                        }
                    }
                }
                let _binding = Binding(hwnd);
                SetWindowLongPtrW(hwnd, 0, (&raw const state) as isize);
                loop {
                    if let Some(end) = state.outcome() {
                        break end;
                    }
                    let next = state.commands.borrow_mut().pop_front();
                    if let Some(action) = next {
                        if (state.dispatch.borrow_mut())(action)? {
                            break Ok(PreviewExit::Closed);
                        }
                        continue;
                    }
                    if state.hub.redraw.get() {
                        state.paint();
                        // 最多补绘一批，重入生成的新请求交给下一条消息。
                        if state.outcome().is_some() || !state.commands.borrow().is_empty() {
                            continue;
                        }
                    }
                    match GetMessageW(&mut msg, null_mut(), 0, 0) {
                        -1 => break Err(PlatformError::last("GetMessageW")),
                        0 => break state.outcome().unwrap_or(Ok(PreviewExit::Closed)),
                        _ => {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                }
            }
        })
    }
}

pub struct PreviewWindow {
    hwnd: HWND,
    hub: Rc<Hub>,
    ready: Cell<bool>,
    shown: Cell<bool>,
}

impl PreviewWindow {
    pub fn create(bounds: Bounds) -> Result<Self, PlatformError> {
        PreviewLoop::new()?.create(bounds)
    }

    pub fn hwnd(&self) -> u64 {
        self.hwnd as u64
    }

    pub fn bounds(&self) -> Result<Bounds, PlatformError> {
        desktop::with_dpi(|| {
            let mut rect = RECT::default();
            // SAFETY: 只读取当前视图窗口的实际位置，用于避让。
            if unsafe { GetWindowRect(self.hwnd, &mut rect) } == 0 {
                return Err(PlatformError::last("GetWindowRect"));
            }
            Ok(rect.into())
        })
    }

    pub fn wake(&self) -> PreviewWake {
        PreviewWake(Arc::downgrade(&self.hub.signal))
    }

    pub fn run(
        &mut self,
        draw: impl FnMut((u32, u32)) -> Result<bool, PlatformError>,
    ) -> Result<PreviewExit, PlatformError> {
        self.run_interactive(None, draw)
    }

    pub fn run_interactive(
        &mut self,
        input: Option<&dyn Fn(PreviewInput) -> PreviewMode>,
        mut draw: impl FnMut((u32, u32)) -> Result<bool, PlatformError>,
    ) -> Result<PreviewExit, PlatformError> {
        let adapt = |_: u64, event| input.unwrap()(event);
        PreviewLoop(Rc::clone(&self.hub)).run_inner(
            false,
            input.map(|_| &adapt as _),
            None,
            |action| {
                match action {
                    PreviewAction::Draw { .. } => self.draw(&mut draw)?,
                    PreviewAction::Close(_) => return Ok(true),
                    PreviewAction::Duplicate(_)
                    | PreviewAction::Management
                    | PreviewAction::ToggleGhost(_)
                    | PreviewAction::Sample { .. } => {}
                }
                Ok(false)
            },
        )
    }

    pub fn draw(
        &self,
        draw: impl FnOnce((u32, u32)) -> Result<bool, PlatformError>,
    ) -> Result<(), PlatformError> {
        self.prepare_draw(draw)?;
        self.reveal();
        Ok(())
    }

    /// 启动时先提交整批隐藏视图；失败的半批不让用户看到。
    pub fn prepare_draw(
        &self,
        draw: impl FnOnce((u32, u32)) -> Result<bool, PlatformError>,
    ) -> Result<(), PlatformError> {
        let hwnd = self.hwnd;
        let mut rect = RECT::default();
        // SAFETY: 只在有效 HWND 上读物理客户区；Ui 借用不离开当前同步调用。
        let ui = unsafe {
            if GetClientRect(hwnd, &mut rect) == 0 {
                return Err(PlatformError::last("GetClientRect"));
            }
            (GetWindowLongPtrW(self.hub.hwnd, 0) as *const Ui<'_>).as_ref()
        };
        if rect.right <= 0 || rect.bottom <= 0 {
            return Ok(());
        }
        let before = ui.map(|ui| ui.mode(hwnd));
        let presented = draw((rect.right as u32, rect.bottom as u32))?;
        if let (Some(ui), Some(mode)) = (ui, before) {
            ui.release_if_done(hwnd, mode);
        }
        if presented {
            self.ready.set(true);
        }
        Ok(())
    }

    /// 换池或重排先撤销旧操作，释放本窗可能持有的指针捕获。
    pub fn invalidate_input(&self) {
        self.end_proxy(Event::Invalidate);
    }

    /// 停放或还原不改变布局；撤销拖动和键盘绑定，但保留静帧命中映射。
    pub fn cancel_input(&self) {
        self.end_proxy(Event::Cancel);
    }

    fn end_proxy(&self, event: Event) {
        // SAFETY: 仅 UI 线程读消息窗口在 run 内的临时绑定；不保留借用。
        if let Some(ui) = unsafe { (GetWindowLongPtrW(self.hub.hwnd, 0) as *const Ui<'_>).as_ref() }
        {
            ui.proxy(self.hwnd, event);
        }
    }

    pub fn check_ghost(&self, enabled: bool) {
        // SAFETY: 视图（非消息窗口）的额外槽 0 仅存菜单勾选状态。
        unsafe {
            SetWindowLongPtrW(self.hwnd, 0, enabled as isize);
        }
        self.hub.layout_changed.set(true);
    }

    /// 撤下真实窗口和绘制锚点，保留位置；返回是否发生显示到隐藏的转换。
    pub fn hide(&self) -> bool {
        if !self.shown.replace(false) {
            return false;
        }
        self.invalidate_input();
        self.hub.retire(self.hwnd);
        self.ready.set(false);
        // SAFETY: 仅隐藏本线程持有的预览 HWND，不改变源窗口。
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
        true
    }

    pub fn activate(&self) {
        // SAFETY: 仅选择器创建后调用，UI 线程仍持有本视图。不绕过系统前台策略。
        if self.shown.get() {
            unsafe {
                SetForegroundWindow(self.hwnd);
            }
        }
    }

    /// 只显示已提交过画面的窗口，返回它是否已显示。
    pub fn reveal(&self) -> bool {
        let hwnd = self.hwnd;
        if self.ready.get() && !self.shown.replace(true) {
            // SAFETY: 首帧已提交，显示预览但不夺取源窗口的键盘焦点。
            unsafe {
                if !self.hub.first_shown.replace(true) {
                    KillTimer(self.hub.hwnd, FIRST_FRAME);
                }
                self.hub.layout_changed.set(true);
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        if self.shown.get() && self.hub.anchor.get().is_null() {
            self.hub.anchor.set(hwnd);
        }
        self.shown.get()
    }
}

impl Drop for PreviewWindow {
    fn drop(&mut self) {
        self.hub.retire(self.hwnd);
        // SAFETY: 断开消息派发后，UI 线程仅销毁自己的窗口。
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            DestroyWindow(self.hwnd);
        }
    }
}

type Dispatch<'a> = dyn FnMut(PreviewAction) -> Result<bool, PlatformError> + 'a;
struct Ui<'a> {
    hub: &'a Hub,
    multiple: bool,
    input: Option<&'a dyn Fn(u64, PreviewInput) -> PreviewMode>,
    proxy: Option<&'a dyn Fn(u64, Event) -> Status>,
    dispatch: RefCell<&'a mut Dispatch<'a>>,
    commands: RefCell<VecDeque<PreviewAction>>,
    result: Cell<Option<Result<PreviewExit, PlatformError>>>,
}

impl Ui<'_> {
    fn status(&self, hwnd: HWND) -> Status {
        self.proxy
            .map_or(Status::default(), |proxy| proxy(hwnd as u64, Event::Query))
    }

    fn proxy(&self, hwnd: HWND, event: Event) {
        let Some(route) = self.proxy else {
            return;
        };
        let dragging = self.status(hwnd).dragging;
        let down = matches!(
            event,
            Event::Pointer {
                mouse: Mouse::Down(_),
                ..
            }
        ) && !dragging;
        // SAFETY: 仅本线程浮窗可获得捕获。先拿到真实捕获，再转发按下。
        unsafe {
            if down {
                if !GetCapture().is_null() {
                    return;
                }
                SetCapture(hwnd);
                if GetCapture() != hwnd {
                    route(hwnd as _, Event::Cancel);
                    return;
                }
            }
            let after = route(hwnd as _, event);
            if (dragging || down) && !after.dragging && GetCapture() == hwnd {
                ReleaseCapture();
            }
            if after.warn {
                MessageBeep(MB_ICONWARNING);
            }
        }
    }

    fn mode(&self, hwnd: HWND) -> PreviewMode {
        self.input.map_or(PreviewMode::Normal, |input| {
            input(hwnd as u64, PreviewInput::Query)
        })
    }

    fn edit(&self, hwnd: HWND, event: PreviewInput) {
        let Some(input) = self.input else { return };
        self.proxy(hwnd, Event::Invalidate);
        let before = self.mode(hwnd);
        let after = input(hwnd as u64, event);
        // SAFETY: 当前 UI 线程只在有效起点按下时捕获，先更新状态再释放，
        // 避免同步 WM_CAPTURECHANGED 把已经提交的操作当成取消。
        unsafe {
            if before != PreviewMode::Dragging && after == PreviewMode::Dragging {
                SetCapture(hwnd);
                if GetCapture() != hwnd {
                    input(hwnd as u64, PreviewInput::Cancel);
                }
            }
            self.release_if_done(hwnd, before);
            if before != self.mode(hwnd) {
                let mut p = POINT::default();
                if GetCursorPos(&mut p) != 0 && WindowFromPoint(p) == hwnd {
                    let cursor = if self.mode(hwnd) == PreviewMode::Normal {
                        IDC_ARROW
                    } else {
                        IDC_CROSS
                    };
                    SetCursor(LoadCursorW(null_mut(), cursor));
                }
            }
            InvalidateRect(hwnd, null(), 0);
        }
    }

    fn release_if_done(&self, hwnd: HWND, before: PreviewMode) {
        // SAFETY: 只释放当前框选持有的指针捕获，不影响系统拖动或其他窗口。
        unsafe {
            if before == PreviewMode::Dragging && self.mode(hwnd) != before && GetCapture() == hwnd
            {
                ReleaseCapture();
            }
        }
    }

    // 关闭是持久状态，消息仅用于唤醒。消息队列已满时，消费任何消息后均能结束，
    // 无需等下一帧、WM_PAINT 或计时器。
    fn outcome(&self) -> Option<Result<PreviewExit, PlatformError>> {
        self.result.get().or_else(|| {
            self.hub
                .signal
                .closed
                .load(Ordering::Acquire)
                .then(|| self.closed())
        })
    }

    fn closed(&self) -> Result<PreviewExit, PlatformError> {
        Ok(if self.hub.signal.shutdown.load(Ordering::Acquire) {
            PreviewExit::Closed
        } else {
            PreviewExit::SourceClosed
        })
    }

    fn command(&self, action: PreviewAction) {
        self.commands.borrow_mut().push_back(action);
        // SAFETY: SendMessage 可能在 GetMessage 内触发；确保它返回外层循环处理队列。
        unsafe {
            PostMessageW(self.hub.hwnd, WM_NULL, 0, 0);
        }
    }

    fn finish(&self, result: Result<PreviewExit, PlatformError>) {
        if self.result.get().is_some() {
            return;
        }
        self.result.set(Some(result));
        // SAFETY: 仅中止当前线程的模态拖动/菜单，外层循环负责释放本源所有资源。
        unsafe {
            let drag = GetCapture();
            if !drag.is_null() {
                SendMessageW(drag, WM_CANCELMODE, 0, 0);
            }
            EndMenu();
            PostMessageW(self.hub.hwnd, WM_NULL, 0, 0);
        }
    }

    // WM_TIMER 优先级低于 WM_PAINT，持续有帧时也在绘制前检查到期时间。
    fn sample(&self, dispatch: &mut Dispatch<'_>) -> Result<(), PlatformError> {
        let Some(last) = self.hub.last_sample.get() else {
            return Ok(());
        };
        let now = Instant::now();
        if now.duration_since(last) < Duration::from_millis(SAMPLE_MS.into()) {
            return Ok(());
        }
        self.hub.last_sample.set(Some(now));
        let mut point = POINT::default();
        // SAFETY: 消息循环处于 PMv2 上下文；切出输入桌面时跳过无效样本。
        if unsafe { GetCursorPos(&mut point) } != 0 {
            dispatch(PreviewAction::Sample {
                point: (point.x, point.y),
                interacting: self.hub.interacting.get() as u64,
                layout_changed: self.hub.layout_changed.replace(false),
            })?;
        }
        Ok(())
    }

    fn paint(&self) {
        if self.result.get().is_some() {
            return;
        }
        if self.hub.signal.closed.load(Ordering::Acquire) {
            return self.finish(self.closed());
        }
        let Ok(mut dispatch) = self.dispatch.try_borrow_mut() else {
            // ValidateRect 已消费 WM_PAINT；合并所有重入请求，不能递归调用渲染器。
            if !self.hub.redraw.replace(true) && !self.hub.hwnd.is_null() {
                // SAFETY: 仅用于唤醒 GetMessage。队列满时已有其他消息触发复查。
                unsafe {
                    PostMessageW(self.hub.hwnd, WM_NULL, 0, 0);
                }
            }
            return;
        };
        self.hub.redraw.set(false);
        if let Err(e) = self.sample(*dispatch) {
            return self.finish(Err(e));
        }
        let frame_pending = self.hub.signal.pending.swap(false, Ordering::AcqRel);
        if let Err(e) = dispatch(PreviewAction::Draw { frame_pending }) {
            self.finish(Err(e));
        }
    }

    fn receive(&self, msg: u32, wp: WPARAM) {
        match msg {
            SOURCE_CLOSED if self.hub.signal.closed.load(Ordering::Acquire) => {
                self.finish(self.closed())
            }
            MANAGEMENT if self.hub.signal.management.swap(false, Ordering::AcqRel) => {
                self.command(PreviewAction::Management)
            }
            WM_TIMER if wp == HOVER => {
                if self.outcome().is_none()
                    && let Ok(mut dispatch) = self.dispatch.try_borrow_mut()
                    && let Err(e) = self.sample(*dispatch)
                {
                    self.finish(Err(e));
                }
            }
            WM_TIMER if wp == FIRST_FRAME && !self.hub.first_shown.get() => {
                self.finish(Ok(PreviewExit::FirstFrameTimeout))
            }
            FRAME if self.hub.signal.pending.load(Ordering::Acquire) => {
                let hwnd = self.hub.anchor.get();
                // SAFETY: WM_PAINT 低于输入和关闭；任一视图可触发本源整批绘制。
                if hwnd.is_null() || unsafe { InvalidateRect(hwnd, null(), 0) } == 0 {
                    self.paint();
                }
            }
            _ => {}
        }
    }
}

fn hit(bounds: RECT, x: i32, y: i32, margin: i32) -> u32 {
    let left = x < bounds.left + margin;
    let top = y < bounds.top + margin;
    let right = x >= bounds.right - margin;
    let bottom = y >= bounds.bottom - margin;
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCAPTION,
    }
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}

fn menu(ui: &Ui<'_>, hwnd: HWND, lp: LPARAM) {
    let (mut x, mut y) = point(lp);
    // SAFETY: 用户菜单仅在当前窗口的同步 TrackPopupMenu 期间存活。
    unsafe {
        let menu = CreatePopupMenu();
        if !menu.is_null() {
            if (x, y) == (-1, -1) {
                let mut r = RECT::default();
                GetWindowRect(hwnd, &mut r);
                (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            }
            if ui.input.is_some() {
                let enabled = ui.status(hwnd).enabled;
                if ui.proxy.is_some() {
                    AppendMenuW(
                        menu,
                        MF_STRING | if enabled { MF_CHECKED } else { MF_UNCHECKED },
                        6,
                        w!("代理输入\tF8"),
                    );
                }
                AppendMenuW(
                    menu,
                    MF_STRING,
                    2,
                    if enabled {
                        w!("框选区域\tF6")
                    } else {
                        w!("框选区域\tC")
                    },
                );
                AppendMenuW(
                    menu,
                    MF_STRING,
                    3,
                    if enabled {
                        w!("恢复整窗\tF7")
                    } else {
                        w!("恢复整窗\tR")
                    },
                );
                if ui.multiple {
                    let checked = if GetWindowLongPtrW(hwnd, 0) != 0 {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                    AppendMenuW(
                        menu,
                        MF_STRING | checked,
                        5,
                        if enabled {
                            w!("移出隐藏\tF9")
                        } else {
                            w!("移出隐藏\tG")
                        },
                    );
                    AppendMenuW(menu, MF_STRING, 4, w!("复制视图\tCtrl+N"));
                }
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            AppendMenuW(menu, MF_STRING, 1, w!("关闭预览\tEsc"));
            let previous = ui.hub.interacting.replace(hwnd);
            let action = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                x,
                y,
                0,
                hwnd,
                null(),
            );
            ui.hub.interacting.set(previous);
            DestroyMenu(menu);
            match action {
                1 => ui.command(PreviewAction::Close(hwnd as u64)),
                2 => ui.edit(hwnd, PreviewInput::Begin),
                3 => ui.edit(hwnd, PreviewInput::Reset),
                4 => ui.command(PreviewAction::Duplicate(hwnd as u64)),
                5 => ui.command(PreviewAction::ToggleGhost(hwnd as u64)),
                6 => ui.proxy(hwnd, Event::Toggle),
                _ => {}
            }
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: 只读取本类 HWND 的用户槽和消息窗口的额外槽位，后者仅在 run 中非空。
    let hub = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND };
    let ui = if hub.is_null() {
        None
    } else {
        unsafe { (GetWindowLongPtrW(hub, 0) as *const Ui<'_>).as_ref() }
    };
    if hwnd == hub {
        if msg == WM_CLOSE {
            // 消息窗口由 Hub 独占；不能在视图之前被系统默认行为销毁。
            return 0;
        }
        if let Some(ui) = ui
            && matches!(msg, FRAME | SOURCE_CLOSED | MANAGEMENT | WM_TIMER)
        {
            ui.receive(msg, wp);
            return 0;
        }
        // SAFETY: 消息窗口无可见视图，使用系统默认处理。
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    // SAFETY: 系统在相应消息内提供有效 HWND、MINMAXINFO 与建议 RECT；只操作预览自身。
    unsafe {
        match msg {
            WM_NCCALCSIZE => return 0,
            WM_ERASEBKGND => return 1,
            WM_NCHITTEST => {
                if ui.is_some_and(|u| u.mode(hwnd) != PreviewMode::Normal) {
                    return HTCLIENT as LRESULT;
                }
                let mut r = RECT::default();
                if GetWindowRect(hwnd, &mut r) != 0 {
                    let (x, y) = point(lp);
                    let grip = (GetDpiForWindow(hwnd) * 6 + 48) / 96;
                    let result = hit(r, x, y, grip as i32);
                    if result == HTCAPTION
                        && ui.is_some_and(|u| u.status(hwnd).enabled)
                        && GetKeyState(VK_SHIFT as i32) >= 0
                    {
                        return HTCLIENT as _;
                    }
                    return result as LRESULT;
                }
            }
            WM_GETMINMAXINFO => {
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: dpi,
                    y: dpi * 2 / 3,
                };
                return 0;
            }
            WM_DPICHANGED => {
                let r = *(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                return 0;
            }
            _ => {}
        }
        if let Some(ui) = ui {
            match msg {
                WM_KILLFOCUS | WM_CANCELMODE | WM_ENTERSIZEMOVE | WM_CLOSE | WM_DESTROY => {
                    ui.proxy(hwnd, Event::Cancel)
                }
                WM_CAPTURECHANGED if ui.status(hwnd).dragging => ui.proxy(hwnd, Event::Cancel),
                WM_SHOWWINDOW if wp == 0 => ui.proxy(hwnd, Event::Invalidate),
                _ => {}
            }
            match msg {
                WM_NCRBUTTONUP | WM_CONTEXTMENU => {
                    if ui.mode(hwnd) == PreviewMode::Normal {
                        ui.proxy(hwnd, Event::Cancel);
                        menu(ui, hwnd, lp);
                    } else {
                        ui.edit(hwnd, PreviewInput::Cancel);
                    }
                }
                WM_ENTERSIZEMOVE => ui.hub.interacting.set(hwnd),
                WM_EXITSIZEMOVE => ui.hub.interacting.set(null_mut()),
                WM_WINDOWPOSCHANGED => {
                    ui.hub.layout_changed.set(true);
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
                WM_KEYDOWN if ui.proxy.is_some() && wp as u16 == VK_F8 => {
                    if lp & (1 << 30) == 0 {
                        ui.proxy(hwnd, Event::Toggle);
                    }
                }
                WM_COMMAND if ui.proxy.is_some() && wp == 6 => ui.proxy(hwnd, Event::Toggle),
                WM_KEYDOWN
                    if ui.multiple
                        && ((wp as u16 == VK_G && !ui.status(hwnd).enabled)
                            || (wp as u16 == VK_F9 && ui.status(hwnd).enabled)) =>
                {
                    if lp & (1 << 30) == 0 {
                        ui.command(PreviewAction::ToggleGhost(hwnd as u64));
                    }
                }
                WM_COMMAND if ui.multiple && wp == 5 => {
                    ui.command(PreviewAction::ToggleGhost(hwnd as u64))
                }
                WM_COMMAND if ui.multiple && wp == 4 => {
                    ui.command(PreviewAction::Duplicate(hwnd as u64))
                }
                WM_KEYDOWN
                    if ui.multiple && wp as u16 == VK_N && GetKeyState(VK_CONTROL as i32) < 0 =>
                {
                    if lp & (1 << 30) == 0 {
                        ui.command(PreviewAction::Duplicate(hwnd as u64));
                    }
                }
                WM_KEYDOWN
                    if wp as u16 == VK_ESCAPE
                        || (matches!(wp as u16, VK_C | VK_R) && !ui.status(hwnd).enabled)
                        || (matches!(wp as u16, VK_F6 | VK_F7) && ui.status(hwnd).enabled) =>
                {
                    // 长按 Esc 只取消框选，不让自动重复键顺势关闭浮窗。
                    if lp & (1 << 30) == 0 {
                        match wp as u16 {
                            VK_C | VK_F6 => ui.edit(hwnd, PreviewInput::Begin),
                            VK_R | VK_F7 => ui.edit(hwnd, PreviewInput::Reset),
                            _ if ui.mode(hwnd) == PreviewMode::Normal => {
                                ui.command(PreviewAction::Close(hwnd as u64))
                            }
                            _ => ui.edit(hwnd, PreviewInput::Cancel),
                        }
                    }
                }
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MOUSEMOVE
                | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_CHAR | WM_KEYDOWN
                    if ui.status(hwnd).enabled && ui.mode(hwnd) == PreviewMode::Normal =>
                {
                    let capture = GetCapture();
                    if (!capture.is_null() && capture != hwnd)
                        || IsWindowVisible(hwnd) == 0
                        || IsIconic(hwnd) != 0
                        || ui.outcome().is_some()
                        || !ui.hub.interacting.get().is_null()
                    {
                        return 0;
                    }
                    let (x, y) = point(lp);
                    let mut pos = POINT { x, y };
                    let event = match msg {
                        WM_CHAR => Event::Key(Key::Text(wp as u16)),
                        WM_KEYDOWN => Event::Key(Key::Edit {
                            code: wp as u16,
                            scan: lp as u32,
                        }),
                        _ => {
                            let mouse = match msg {
                                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                                    if ScreenToClient(hwnd, &mut pos) == 0 {
                                        return 0;
                                    }
                                    Mouse::Wheel {
                                        delta: (wp >> 16) as i16,
                                        horizontal: msg == WM_MOUSEHWHEEL,
                                    }
                                }
                                WM_LBUTTONDOWN | WM_RBUTTONDOWN if wp & 4 != 0 => return 0,
                                WM_LBUTTONDOWN => Mouse::Down(Button::Left),
                                WM_LBUTTONUP => Mouse::Up(Button::Left),
                                WM_RBUTTONDOWN => Mouse::Down(Button::Right),
                                WM_RBUTTONUP if wp & 4 != 0 && !ui.status(hwnd).dragging => {
                                    ui.proxy(hwnd, Event::Cancel);
                                    if ClientToScreen(hwnd, &mut pos) != 0 {
                                        menu(
                                            ui,
                                            hwnd,
                                            (pos.x as u16 as isize)
                                                | ((pos.y as u16 as isize) << 16),
                                        );
                                    }
                                    return 0;
                                }
                                WM_RBUTTONUP => Mouse::Up(Button::Right),
                                _ => Mouse::Move,
                            };
                            Event::Pointer {
                                mouse,
                                point: (pos.x, pos.y),
                                modifiers: wp as u16,
                            }
                        }
                    };
                    ui.proxy(hwnd, event);
                }
                WM_SETCURSOR if ui.mode(hwnd) != PreviewMode::Normal => {
                    SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
                    return 1;
                }
                WM_LBUTTONDOWN if ui.mode(hwnd) == PreviewMode::Picking => {
                    ui.edit(hwnd, PreviewInput::Press(point(lp)));
                }
                WM_MOUSEMOVE if wp & 1 != 0 && ui.mode(hwnd) == PreviewMode::Dragging => {
                    ui.edit(hwnd, PreviewInput::Motion(point(lp)));
                }
                WM_LBUTTONUP if ui.mode(hwnd) == PreviewMode::Dragging => {
                    ui.edit(hwnd, PreviewInput::Release(point(lp)));
                }
                WM_CAPTURECHANGED if ui.mode(hwnd) == PreviewMode::Dragging => {
                    ui.edit(hwnd, PreviewInput::Cancel);
                }
                WM_KILLFOCUS | WM_CANCELMODE if ui.mode(hwnd) != PreviewMode::Normal => {
                    ui.edit(hwnd, PreviewInput::Interrupted);
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
                WM_CLOSE | WM_DESTROY => {
                    ui.command(PreviewAction::Close(hwnd as u64));
                    SendMessageW(hwnd, WM_CANCELMODE, 0, 0);
                }
                WM_SIZE if ui.input.is_some() => {
                    ui.edit(
                        hwnd,
                        PreviewInput::Resize((lp as u16 as u32, (lp >> 16) as u16 as u32)),
                    );
                }
                WM_SIZE => {
                    // WM_PAINT 天然合并且优先级低于输入和关闭，即使 GPU 慢也不会积压帧消息。
                    InvalidateRect(hwnd, null(), 0);
                }
                WM_PAINT => {
                    ValidateRect(hwnd, null());
                    // 第一批隐藏视图可能整体回退，不能在它自己的窗口过程中销毁。
                    if ui.hub.anchor.get().is_null() && IsWindowVisible(hwnd) == 0 {
                        ui.hub.redraw.set(true);
                        PostMessageW(ui.hub.hwnd, WM_NULL, 0, 0);
                    } else {
                        ui.paint();
                    }
                }
                _ => return DefWindowProcW(hwnd, msg, wp, lp),
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
fn test_hub() -> Hub {
    let signal = Signal {
        hwnd: 0,
        pending: false.into(),
        closed: false.into(),
        shutdown: false.into(),
        management: false.into(),
    };
    Hub {
        hwnd: null_mut(),
        instance: null_mut(),
        signal: Arc::new(signal),
        anchor: Cell::new(null_mut()),
        redraw: Cell::new(false),
        last_sample: Cell::new(None),
        layout_changed: Cell::new(true),
        interacting: Cell::new(null_mut()),
        first_shown: Cell::new(false),
    }
}

#[test]
fn composition_skips_only_the_redirection_bitmap() {
    assert_eq!(view_style(false), WS_EX_TOPMOST | WS_EX_TOOLWINDOW);
    assert_eq!(
        view_style(true),
        view_style(false) | WS_EX_NOREDIRECTIONBITMAP
    );
}

#[test]
fn retired_anchor_and_reentrant_paints_are_retried_without_another_frame() {
    let hub = test_hub();
    let anchor = std::ptr::dangling_mut();
    hub.anchor.set(anchor);
    hub.signal.pending.store(true, Ordering::Release);
    hub.retire(anchor);
    assert!(hub.anchor.get().is_null());
    assert!(hub.redraw.get());
    let events = RefCell::new(Vec::new());
    let mut dispatch = |event| {
        events.borrow_mut().push(event);
        Ok(false)
    };
    let ui = Ui {
        hub: &hub,
        multiple: true,
        input: None,
        proxy: None,
        dispatch: RefCell::new(&mut dispatch),
        commands: RefCell::new(VecDeque::new()),
        result: Cell::new(None),
    };
    ui.paint();
    assert!(!hub.signal.pending.load(Ordering::Acquire));
    assert!(!hub.redraw.get());
    // 缓存重画可能重入，不能以没有 WGC 新帧为由丢掉。
    let outer = ui.dispatch.borrow_mut();
    ui.paint();
    ui.paint();
    assert!(hub.redraw.get());
    drop(outer);
    ui.paint();
    assert!(!hub.redraw.get());
    assert_eq!(
        &*events.borrow(),
        &[
            PreviewAction::Draw {
                frame_pending: true
            },
            PreviewAction::Draw {
                frame_pending: false
            },
        ]
    );
}

#[test]
fn static_preview_exits_without_a_queued_notification_or_paint() {
    let hub = test_hub();
    let mut dispatch = |_| panic!("静止期间不需要绘制");
    let ui = Ui {
        hub: &hub,
        multiple: true,
        input: None,
        proxy: None,
        dispatch: RefCell::new(&mut dispatch),
        commands: RefCell::new(VecDeque::new()),
        result: Cell::new(None),
    };
    assert_eq!(ui.outcome(), None);
    // 首次显现后锚点可能因全部隐藏而清空，已在队列中的旧超时不能结束会话。
    hub.first_shown.set(true);
    ui.receive(WM_TIMER, FIRST_FRAME);
    assert_eq!(ui.outcome(), None);
    // 模拟队列已满：源关闭标记已写入，但没有消息交付窗口过程。
    hub.signal.closed.store(true, Ordering::Release);
    assert_eq!(ui.outcome(), Some(Ok(PreviewExit::SourceClosed)));
    // 托盘收组不能伪报源窗口已销毁。
    hub.signal.shutdown.store(true, Ordering::Release);
    assert_eq!(ui.outcome(), Some(Ok(PreviewExit::Closed)));
    ui.result.set(Some(Ok(PreviewExit::Closed)));
    hub.signal.shutdown.store(false, Ordering::Release);
    assert_eq!(ui.outcome(), Some(Ok(PreviewExit::Closed)));
}

#[test]
fn signed_screen_hit_testing_and_scaled_grips() {
    let bounds = RECT {
        left: -1400,
        top: -125,
        right: -900,
        bottom: 325,
    };
    let (x, y) = point(((-120i32 as u16 as isize) << 16) | (-1392i32 as u16 as isize));
    assert_eq!((x, y), (-1392, -120));
    assert_eq!(hit(bounds, x, y, 9), HTTOPLEFT);
    assert_eq!(hit(bounds, x, y, 6), HTTOP);
    assert_eq!(hit(bounds, -1100, 0, 9), HTCAPTION);
    assert_eq!(hit(bounds, -909, 316, 9), HTBOTTOMRIGHT);
}
