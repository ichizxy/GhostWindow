//! 每实例一个托盘窗口；隐藏时仍接收 Explorer 重建通知。
//! 窗口过程只绘制、投递事件。所有可能嵌套消息泵的菜单、提示和应用操作均在外层执行。
use crate::{PlatformError, WindowSnapshot, desktop};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

mod paint;
mod picker;
mod shell;
use picker::{CROP, FULL, LIST, MANAGE, Picker, REFRESH};

pub struct Session {
    pub id: u64,
    pub hwnd: u64,
    pub title: String,
    pub starting: bool,
    pub can_park: bool,
    pub can_restore: bool,
}

pub enum Action {
    Open {
        source: Box<WindowSnapshot>,
        select: bool,
        park: bool,
    },
    Park(u64),
    Restore(u64),
    Close(u64),
    CloseAll,
    Recover,
}

pub trait Manager {
    fn include(&self, _hwnd: u64, _pid: u32) -> bool {
        true
    }
    fn isolated(&self) -> bool {
        false
    }
    fn sessions(&mut self) -> Vec<Session>;
    fn act(&mut self, action: Action) -> Result<Option<String>, String>;
    fn tick(&mut self) -> Result<(), String>;
    fn shutdown(&mut self);
}

const CLASS: *const u16 = w!("GhostWindow.TrayPicker");
const TRAY: u32 = WM_APP + 1;
const SHOW: u32 = WM_APP + 2;
const TIMER: usize = 1;
const STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn message(hwnd: HWND, text: &str, icon: u32) {
    // SAFETY: 文本在模态调用返回前有效。窗口只在本线程的外层消息泵退出后销毁。
    unsafe {
        MessageBoxW(
            hwnd,
            wide(text).as_ptr(),
            w!("幽灵窗口"),
            MB_OK | icon | MB_SETFOREGROUND,
        );
    }
}

pub fn alert(message_text: &str) {
    message(null_mut(), message_text, MB_ICONERROR);
}

/// 仅首实例进入管理生命周期；收尾结束前不能让后继实例接管同一份状态。
pub fn run(manager: &mut impl Manager) -> Result<(), PlatformError> {
    // SAFETY: 默认安全描述符，无线程持有互斥体；以句柄存在标识实例。
    let handle = unsafe { CreateMutexW(null(), 0, w!("Local\\GhostWindow.TrayPicker")) };
    if handle.is_null() {
        return Err(PlatformError::last("CreateMutexW"));
    }
    // SAFETY: 紧跟创建调用读取状态；非空句柄只交给一个所有者。
    let (existing, _instance) = unsafe {
        (
            GetLastError() == ERROR_ALREADY_EXISTS,
            OwnedHandle::from_raw_handle(handle),
        )
    };
    if existing {
        if !manager.isolated() {
            // SAFETY: 只唤起本桌面同类窗口，不传递地址或用户数据。
            unsafe {
                let window = FindWindowW(CLASS, null());
                if !window.is_null() {
                    let mut pid = 0;
                    if GetWindowThreadProcessId(window, &mut pid) != 0 {
                        AllowSetForegroundWindow(pid);
                        if PostMessageW(window, SHOW, 0, 0) != 0 {
                            return Ok(());
                        }
                    }
                }
            }
        }
        return Err(PlatformError {
            operation: "GhostWindow.TrayPicker",
            code: ERROR_ALREADY_EXISTS,
        });
    }
    let result = desktop::with_dpi(|| run_loop(manager));
    manager.shutdown();
    result
}

enum Event {
    Show,
    Hide,
    Inactive,
    Submit(bool),
    // 托盘通知携带屏幕坐标；选择器从「管理」按钮上方展开。
    Menu(Option<POINT>),
    Layout,
    Scroll,
    Explorer,
    Exit,
}

struct Window {
    hwnd: HWND,
    module: HINSTANCE,
    icon: shell::Icon,
    explorer: u32,
    picker: Picker,
    events: RefCell<VecDeque<Event>>,
}

impl Drop for Window {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            // SAFETY: Shell 或 DWM 的调用可能重入，先解除窗口过程对本对象的借用。
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            }
            self.picker.clear();
            self.remove_icon();
            // SAFETY: 子控件和窗口定时器由本线程的父窗口统一销毁。
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
        // SAFETY: 本实例独占此进程的窗口类，图标在注销后才释放。
        unsafe {
            UnregisterClassW(CLASS, self.module);
        }
    }
}

impl Window {
    fn create() -> Result<Box<Self>, PlatformError> {
        let icon = shell::Icon::new()?;
        // SAFETY: 类、窗口和所有子控件只在当前 UI 线程注册和销毁。
        unsafe {
            let module = GetModuleHandleW(null());
            let explorer = RegisterWindowMessageW(w!("TaskbarCreated"));
            if explorer == 0 {
                return Err(PlatformError::last("RegisterWindowMessageW"));
            }
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: module,
                hIcon: icon.0,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(PlatformError::last("RegisterClassW"));
            }
            let ui = Box::new(Self {
                hwnd: CreateWindowExW(
                    0,
                    CLASS,
                    w!("选择窗口"),
                    STYLE,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    module,
                    null(),
                ),
                module,
                icon,
                explorer,
                picker: Picker::default(),
                events: RefCell::default(),
            });
            if ui.hwnd.is_null() {
                return Err(PlatformError::last("CreateWindowExW"));
            }
            // 在整个消息泵期间 Box 地址固定；窗口过程只取得共享引用。
            SetWindowLongPtrW(ui.hwnd, GWLP_USERDATA, (&*ui as *const Self) as isize);
            ChangeWindowMessageFilterEx(ui.hwnd, explorer, MSGFLT_ALLOW, null_mut());
            ui.create_controls()?;
            ui.timer(1000)?;
            Ok(ui)
        }
    }

    fn timer(&self, milliseconds: u32) -> Result<(), PlatformError> {
        // SAFETY: 同一 UI 线程替换同一个窗口定时器，窗口销毁时自动解除。
        if unsafe { SetTimer(self.hwnd, TIMER, milliseconds, None) } == 0 {
            return Err(PlatformError::last("SetTimer"));
        }
        Ok(())
    }

    fn send(&self, event: Event) {
        self.events.borrow_mut().push_back(event);
        // SAFETY: 同步消息可能在 GetMessage 内到达，唤醒外层队列，不传递指针。
        unsafe {
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
        }
    }

    fn take(&self) -> Option<Event> {
        self.events.borrow_mut().pop_front()
    }

    fn feedback(&self, result: Result<Option<String>, String>) {
        match result {
            Err(error) => message(self.hwnd, &error, MB_ICONERROR),
            Ok(Some(info)) => message(self.hwnd, &info, MB_ICONINFORMATION),
            Ok(None) => (),
        }
    }
}

fn run_loop(manager: &mut impl Manager) -> Result<(), PlatformError> {
    let ui = Window::create()?;
    let mut registered = ui.add_icon();
    let mut pending = None;
    let mut excluded = 0;
    ui.feedback(manager.tick().map(|_| None));
    ui.send(Event::Show);
    loop {
        while let Some(event) = ui.take() {
            match event {
                Event::Show if pending.is_none() => {
                    let sessions = manager.sessions();
                    excluded = sessions.len();
                    ui.populate(manager, &sessions, true)?;
                }
                // 已转交给新浮窗，不能让尚在队列里的唤回消息再次打断框选。
                Event::Show => (),
                Event::Hide => ui.dismiss(registered),
                Event::Inactive => ui.check_layer(true),
                Event::Layout => ui.layout(false)?,
                Event::Scroll => ui.update_thumbnails(),
                Event::Explorer => {
                    registered = ui.add_icon();
                    if !registered && !ui.visible() {
                        ui.dismiss(false);
                    }
                }
                Event::Exit => return Ok(()),
                Event::Menu(point) => {
                    ui.feedback(manager.tick().map(|_| None));
                    match ui.menu(point, &manager.sessions())? {
                        Some(shell::Command::Show) => ui.send(Event::Show),
                        Some(shell::Command::Exit) => return Ok(()),
                        Some(shell::Command::Act(action)) => ui.feedback(manager.act(action)),
                        None => (),
                    }
                }
                Event::Submit(select) if pending.is_none() => {
                    match ui.open(manager, select) {
                        Ok(Some(hwnd)) => {
                            // 延迟隐藏，避免过早激活源窗口而解除停放。前台交给新浮窗。
                            pending = Some(hwnd);
                            ui.busy(true);
                            ui.timer(120)?;
                        }
                        Ok(None) => (),
                        Err(error) => {
                            message(ui.hwnd, &error, MB_ICONERROR);
                            ui.send(Event::Show);
                        }
                    }
                }
                Event::Submit(_) => (),
            }
        }
        let mut msg = MSG::default();
        // SAFETY: MSG 在当前线程栈上有效，同步分发；不跨越应用层持有可变借用。
        unsafe {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(PlatformError::last("GetMessageW")),
                0 => return Ok(()),
                _ => (),
            }
            if msg.hwnd == ui.hwnd && msg.message == WM_TIMER && msg.wParam == TIMER {
                ui.check_layer(false);
                if !registered {
                    registered = ui.add_icon();
                }
                ui.feedback(manager.tick().map(|_| None));
                if let Some(hwnd) = pending {
                    let sessions = manager.sessions();
                    let session = sessions.iter().find(|s| s.hwnd == hwnd);
                    if session.is_some_and(|s| s.starting) {
                        continue;
                    }
                    pending = None;
                    ui.timer(1000)?;
                    if session.is_some() {
                        ui.dismiss(registered);
                    } else if ui.visible() {
                        ui.send(Event::Show);
                    }
                    ui.busy(false);
                } else if excluded > 0 && ui.visible() {
                    // 仅当原先被排除的源关闭后才重枚举，不打断其他窗口的焦点。
                    let sessions = manager.sessions();
                    if sessions.len() != excluded {
                        excluded = sessions.len();
                        ui.populate(manager, &sessions, false)?;
                    }
                }
                continue;
            }
            if ui.visible() && (ui.shortcut(&msg) || IsDialogMessageW(ui.hwnd, &msg) != 0) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: 仅在 create 与 Drop 之间非空；本线程同步绘制期间外层不会移动或释放 Box。
    let Some(ui) = (unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Window).as_ref() })
    else {
        // SAFETY: 未完成创建或正在销毁，由系统处理。
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    };
    match msg {
        SHOW => ui.send(Event::Show),
        WM_CLOSE => ui.send(Event::Hide),
        WM_ACTIVATE if w as u16 as u32 == WA_INACTIVE => {
            ui.send(Event::Inactive);
            // SAFETY: 保留系统窗口激活与非客户区处理；不在消息过程里改 Z 序。
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        WM_SIZE if w as u32 == SIZE_MINIMIZED => {
            ui.picker.minimized.set(true);
            ui.send(Event::Inactive);
        }
        WM_SIZE if w as u32 == SIZE_RESTORED && ui.picker.minimized.replace(false) => {
            ui.send(Event::Show);
        }
        WM_ENDSESSION if w != 0 => ui.send(Event::Exit),
        WM_DPICHANGED | WM_SETTINGCHANGE => ui.send(Event::Layout),
        WM_COMMAND => match (w as u16 as usize, w as u32 >> 16) {
            (LIST, LBN_DBLCLK) | (FULL, BN_CLICKED) | (1, BN_CLICKED) => {
                ui.send(Event::Submit(false))
            }
            (CROP, BN_CLICKED) => ui.send(Event::Submit(true)),
            (REFRESH, BN_CLICKED) => ui.send(Event::Show),
            (MANAGE, BN_CLICKED) => ui.send(Event::Menu(None)),
            (2, BN_CLICKED) => ui.send(Event::Hide),
            _ => (),
        },
        WM_DRAWITEM if l != 0 => {
            // SAFETY: 系统为同步 owner-draw 通知提供当前有效的结构与 DC。
            ui.draw(unsafe { &*(l as *const DRAWITEMSTRUCT) });
            return 1;
        }
        WM_CTLCOLORBTN | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            // SAFETY: w 为控件同步请求的 DC，返回系统持有的画刷。
            unsafe {
                SetBkColor(w as HDC, GetSysColor(COLOR_WINDOW));
                SetTextColor(w as HDC, GetSysColor(COLOR_WINDOWTEXT));
                return GetSysColorBrush(COLOR_WINDOW) as isize;
            }
        }
        TRAY if (l as u32 >> 16) == 1 => match l as u16 as u32 {
            NIN_SELECT | NIN_KEYSELECT => ui.send(Event::Show),
            WM_CONTEXTMENU => ui.send(Event::Menu(Some(POINT {
                x: w as i16 as i32,
                y: (w >> 16) as i16 as i32,
            }))),
            _ => (),
        },
        id if id == ui.explorer => ui.send(Event::Explorer),
        // SAFETY: 未消费的消息交还此窗口的默认过程。
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    0
}

const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
