//! 写前记录只包含身份与本工具拥有的状态。拒绝已有分层或穿透的窗口，因此原始 MASK
//! 一定为零；恢复仅清理这两位，不写回可能过期的整个扩展样式、布局、可见性和 Z 序。
use super::{Fault, ParkingExit, PlatformError, Result, WindowSnapshot, code, shell};
use crate::{birth_time, owner, snapshot, wide};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Read},
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::PathBuf,
    ptr::null,
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{Foundation::*, Graphics::Gdi::*, System::Threading::*, UI::WindowsAndMessaging::*},
    core::w,
};

const PROPERTY: *const u16 = w!("GhostWindow.Parking.v1");
const MASK: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT;
const EXCLUDED: u32 = MASK | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
const STYLE: usize = 1;
const TAB: usize = 2;
const ADD_ONLY: usize = 3;
const STALE: Fault = Fault::Identity(ERROR_INVALID_WINDOW_HANDLE);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    hwnd: u64,
    generation: u64,
    pid: u32,
    created: u64,
    thread: u32,
    class: String,
    nonce: u64,
}

/// 只读命中凭据。监护独立还原后，即使应用再次设置透明，也不再属于本次停放。
#[derive(Clone, Copy)]
pub(crate) struct ParkingMarker {
    hwnd: u64,
    value: usize,
}

impl ParkingMarker {
    pub(crate) fn active(self, h: HWND) -> bool {
        self.hwnd == h as u64 && property(h) == self.value && transparent(h)
    }
}

fn property(h: HWND) -> usize {
    // SAFETY: 只读本工具固定属性名，不解引用属性值。
    unsafe { GetPropW(h, PROPERTY) as usize }
}

fn directory() -> Result<PathBuf> {
    let session = crate::login_session().map_err(|e| Fault::Record(e.code))?;
    let root = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(Fault::Record(ERROR_PATH_NOT_FOUND))?;
    Ok(root
        .join("GhostWindow/parking-v1")
        .join(session.to_string()))
}

fn file(e: io::Error) -> Fault {
    Fault::Record(code(e))
}

fn supported(style: u32, ex: u32, class_style: u32) -> bool {
    style & (WS_CHILD | WS_DISABLED) == 0
        && ex & EXCLUDED == 0
        && class_style & (CS_OWNDC | CS_CLASSDC) == 0
}

// 活跃看护已写下属性；即便源清除了样式，也不能据此推断任务栏按钮已恢复。
// 抢救时还可能是写前或已恢复、尚未清文件就崩溃。只在同一身份无任何痕迹时按已还原清理。
fn unmarked(active: bool, same: bool, property: usize, ex: u32) -> Result<ParkingExit> {
    if !same {
        Ok(ParkingExit::SourceGone)
    } else if active || property != 0 || ex & MASK != 0 {
        Err(Fault::Recovery(ERROR_INVALID_STATE))
    } else {
        Ok(ParkingExit::Restored)
    }
}

// 先恢复可见性。未执行过 DeleteTab 时绝不 AddTab；任务栏重试不再覆盖应用后续的样式。
fn rollback(
    phase: usize,
    restore_style: impl FnOnce() -> Result<()>,
    restore_tab: impl FnOnce() -> Result<()>,
) -> Result<()> {
    match phase {
        STYLE => restore_style(),
        TAB => restore_style().and_then(|_| restore_tab()),
        ADD_ONLY => restore_tab(),
        _ => Err(STALE),
    }
}

impl Record {
    pub(super) fn new(s: &WindowSnapshot, generation: u64) -> Result<Self> {
        // SAFETY: 只生成不复用的租约标识，无需初始化 COM apartment。
        let nonce = unsafe { ::windows::Win32::System::Com::CoCreateGuid() }
            .map_err(|e| Fault::Record(e.code().0 as u32))?
            .to_u128();
        let r = Self {
            hwnd: s.hwnd,
            generation,
            pid: s.process.pid,
            created: s.process.created_at.ok_or(STALE)?,
            thread: s.thread_id,
            class: s.class.clone(),
            nonce: nonce as u64 ^ (nonce >> 64) as u64,
        };
        r.validate()?;
        Ok(r)
    }

    fn validate(&self) -> Result<()> {
        if self.hwnd == 0
            || self.hwnd > usize::MAX as u64
            || self.generation == 0
            || self.created == 0
            || self.pid == 0
            || self.thread == 0
            || self.nonce == 0
            || self.class.is_empty()
            || self.class.encode_utf16().count() > 255
        {
            return Err(STALE);
        }
        Ok(())
    }

    fn hwnd(&self) -> HWND {
        self.hwnd as HWND
    }

    // 内核对象的存在期就是独占期。不能以读写窗口属性代替跨进程互斥。
    pub(super) fn claim(&self) -> Result<OwnedHandle> {
        self.validate()?;
        let name: Vec<u16> = format!("Local\\GhostWindow.Parking.v1.{:X}\0", self.hwnd)
            .encode_utf16()
            .collect();
        // SAFETY: 以 NUL 结尾的本地名称，不继承；立即取得最后错误，非空句柄唯一接管。
        unsafe {
            SetLastError(0);
            let raw = CreateMutexW(null(), 0, name.as_ptr());
            let status = GetLastError();
            if raw.is_null() {
                return Err(Fault::Identity(status));
            }
            let lock = OwnedHandle::from_raw_handle(raw);
            if status == ERROR_ALREADY_EXISTS {
                return Err(Fault::Busy);
            }
            Ok(lock)
        }
    }

    fn path(&self) -> Result<PathBuf> {
        Ok(directory()?.join(format!("{:016X}.json", self.nonce)))
    }

    pub(super) fn save(&self) -> Result<()> {
        let path = self.path()?;
        fs::create_dir_all(path.parent().unwrap()).map_err(file)?;
        let temp = path.with_extension("tmp");
        let mut f = fs::File::create_new(&temp).map_err(file)?;
        serde_json::to_writer(&mut f, self).map_err(|_| Fault::Record(ERROR_WRITE_FAULT))?;
        f.sync_all().map_err(file)?;
        drop(f);
        fs::rename(temp, path).map_err(file)
    }

    // 低两位是写前阶段。窗口销毁时属性一并消失，即使同线程复用了 HWND 也不再操作。
    fn tag(&self) -> usize {
        ((self.nonce ^ self.generation.rotate_left(17)) as usize) & !3
    }

    fn property(&self) -> usize {
        property(self.hwnd())
    }

    pub(super) fn marker(&self) -> ParkingMarker {
        ParkingMarker {
            hwnd: self.hwnd,
            value: self.tag() | TAB,
        }
    }

    fn phase(&self) -> Result<Option<usize>> {
        let Some(phase) = self.owned(self.property()) else {
            return Ok(None);
        };
        Ok(self.same()?.then_some(phase))
    }

    fn owned(&self, property: usize) -> Option<usize> {
        (property & 3 != 0 && property & !3 == self.tag()).then_some(property & 3)
    }

    fn target(&self, phase: usize) -> Result<HWND> {
        if self.phase()? != Some(phase) {
            return Err(STALE);
        }
        Ok(self.hwnd())
    }

    fn missing_marker(&self, active: bool) -> Result<ParkingExit> {
        let same = self.same()?;
        let ex = if same { self.ex_style()? } else { 0 };
        unmarked(active, same, self.property(), ex)
    }

    fn same(&self) -> Result<bool> {
        let h = self.hwnd();
        match owner(h) {
            Ok(pair) if pair == (self.thread, self.pid) => (),
            Err(e) if e.code != ERROR_INVALID_WINDOW_HANDLE => return Err(Fault::Identity(e.code)),
            _ => return Ok(false),
        }
        // SAFETY: 只查询源进程与类名，句柄在创建时间核验结束后释放。
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.pid);
            if handle.is_null() {
                return Err(Fault::Identity(GetLastError()));
            }
            let process = OwnedHandle::from_raw_handle(handle);
            let mut class = [0u16; 256];
            if GetClassNameW(h, class.as_mut_ptr(), class.len() as i32) == 0 {
                return Err(Fault::Identity(GetLastError()));
            }
            Ok(
                birth_time(&process).map_err(|e| Fault::Identity(e.code))? == self.created
                    && wide(&class) == self.class,
            )
        }
    }

    fn mark(&self, phase: usize) -> Result<()> {
        // SAFETY: 调用前已核验身份，只写入本租约的整数标记。
        if unsafe { SetPropW(self.hwnd(), PROPERTY, (self.tag() | phase) as HANDLE) } == 0 {
            return Err(Fault::Style(code(io::Error::last_os_error())));
        }
        Ok(())
    }

    pub(super) fn check(&self) -> Result<()> {
        let s = snapshot(self.hwnd).map_err(|e| Fault::Identity(e.code))?;
        let h = self.hwnd();
        if !self.same()? || self.pid == std::process::id() {
            return Err(STALE);
        }
        if self.property() != 0 {
            return Err(Fault::Busy);
        }
        // SAFETY: 只接受普通、可见、有任务栏资格且响应 WM_NULL 的顶层窗口，不夺取前台。
        unsafe {
            if h == GetForegroundWindow() {
                return Err(Fault::Foreground);
            }
            if !s.visible
                || s.minimized
                || s.cloaked != Some(false)
                || s.owner_hwnd.is_some()
                || s.title.trim().is_empty()
                || h == GetShellWindow()
                || GetAncestor(h, GA_ROOT) != h
                || !supported(s.style, s.ex_style, GetClassLongW(h, GCL_STYLE))
                || matches!(
                    s.class.as_str(),
                    "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
                )
            {
                return Err(Fault::Unsupported);
            }
            if SendMessageTimeoutW(
                h,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                150,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(Fault::Identity(ERROR_TIMEOUT));
            }
        }
        Ok(())
    }

    fn ex_style(&self) -> Result<u32> {
        // SAFETY: 仅读取源窗口扩展样式，允许成功返回 0，需配合最后错误。
        unsafe {
            SetLastError(0);
            let old = GetWindowLongW(self.hwnd(), GWL_EXSTYLE) as u32;
            if old == 0 && GetLastError() != 0 {
                return Err(Fault::Style(GetLastError()));
            }
            Ok(old)
        }
    }

    pub(super) fn reserve(&self, cancelled: impl Fn() -> bool) -> Result<Option<u32>> {
        // 保存记录和探活都可能阻塞。写前再次核验用户选择，取消时尚无副作用。
        if cancelled() {
            return Ok(None);
        }
        self.check()?;
        let old = self.ex_style()?;
        if old & EXCLUDED != 0 {
            return Err(Fault::Unsupported);
        }
        if !self.same()? || self.property() != 0 {
            return Err(STALE);
        }
        // SAFETY: 只读当前前台标识，不更改焦点。
        if unsafe { GetForegroundWindow() } == self.hwnd() {
            return Err(Fault::Foreground);
        }
        if cancelled() {
            return Ok(None);
        }
        self.mark(STYLE)?;
        Ok(Some(old))
    }

    fn set_style(&self, phase: usize, next: u32) -> Result<()> {
        let h = self.target(phase)?;
        // SAFETY: 身份与代次已核验，调用后同时检查最后错误和实际样式。
        unsafe {
            SetLastError(0);
            if SetWindowLongW(h, GWL_EXSTYLE, next as i32) == 0 && GetLastError() != 0 {
                return Err(Fault::Style(GetLastError()));
            }
            if self.ex_style()? & MASK != next & MASK {
                return Err(Fault::Style(ERROR_INVALID_STATE));
            }
        }
        Ok(())
    }

    pub(super) fn park(&self, initial: u32) -> Result<()> {
        self.set_style(STYLE, initial | MASK)?;
        let hwnd = self.target(STYLE)?;
        // SAFETY: 仅操作已核验且由本租约添加分层样式的 HWND，立即回读确认。
        unsafe {
            if SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA) == 0 {
                return Err(Fault::Style(GetLastError()));
            }
            if !transparent(hwnd) {
                return Err(Fault::Style(ERROR_INVALID_STATE));
            }
        }
        self.target(STYLE)?;
        self.mark(TAB)?;
        self.hide_tab()
    }

    pub(super) fn hide_tab(&self) -> Result<()> {
        shell::tab(false, || self.target(TAB))
    }

    pub(super) fn change(&self) -> Result<Option<ParkingExit>> {
        if self.property() != self.tag() | TAB {
            return self.missing_marker(true).map(Some);
        }
        let h = self.hwnd();
        // SAFETY: 定时查询前台与本工具写入的透明状态，源主动改变状态后不强制重停。
        unsafe {
            if GetForegroundWindow() == h {
                return Ok(Some(ParkingExit::Activated));
            }
            if IsWindowVisible(h) == 0 || IsIconic(h) != 0 || !transparent(h) {
                return Ok(Some(ParkingExit::Restored));
            }
        }
        Ok(None)
    }

    fn restore_style(&self, phase: usize) -> Result<()> {
        let current = self.ex_style()?;
        if current & MASK != 0 {
            self.set_style(phase, current & !MASK)?;
        }
        self.target(phase)?;
        // SAFETY: 只使非客户区和子窗失效，不同步重绘、不移动或改变尺寸。
        unsafe {
            RedrawWindow(
                self.hwnd(),
                null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_FRAME | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
        if phase == TAB {
            self.mark(ADD_ONLY)?;
        }
        Ok(())
    }

    fn restore_tab(&self) -> Result<()> {
        self.target(ADD_ONLY)?;
        // SAFETY: 已核验原始窗口；若应用主动隐藏则不得强制将隐藏窗口放回任务栏。
        if unsafe { IsWindowVisible(self.hwnd()) } != 0 {
            shell::tab(true, || self.target(ADD_ONLY))?;
        }
        Ok(())
    }

    fn attempt(&self, active: bool) -> Result<ParkingExit> {
        let Some(phase) = self.phase()? else {
            return self.missing_marker(active);
        };
        rollback(phase, || self.restore_style(phase), || self.restore_tab())?;
        self.phase()?.ok_or(STALE)?;
        // SAFETY: 只清理仍属于该租约的属性；失败保留记录以备后续重试。
        if unsafe { RemovePropW(self.hwnd(), PROPERTY) }.is_null() {
            return Err(Fault::Style(code(io::Error::last_os_error())));
        }
        Ok(ParkingExit::Restored)
    }

    pub(super) fn discard(&self) -> Result<()> {
        fs::remove_file(self.path()?).map_err(file)
    }

    pub(super) fn restore(&self, active: bool) -> Result<ParkingExit> {
        let mut result = self.attempt(active);
        for millis in [100, 350, 1000] {
            if result.is_ok() || matches!(result, Err(Fault::Recovery(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(millis));
            result = self.attempt(active);
        }
        let exit = result.map_err(super::unconfirmed)?;
        self.discard()?;
        Ok(exit)
    }

    pub(super) fn rescue(&self) -> Result<()> {
        let _guard = self.claim()?;
        if self.path()?.try_exists().map_err(file)? {
            self.restore(false)?;
        }
        Ok(())
    }
}

fn transparent(h: HWND) -> bool {
    let (mut alpha, mut flags) = (255, 0);
    // SAFETY: 仅读取分层属性；color key 与本实现无关。
    unsafe {
        GetWindowLongW(h, GWL_EXSTYLE) as u32 & MASK == MASK
            && GetLayeredWindowAttributes(h, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
            && alpha == 0
            && flags & LWA_ALPHA != 0
    }
}

/// 只处理本登录会话的不活跃记录，不接受窗口参数。遇到坏记录也继续抢救其余窗口。
pub fn recover_parking() -> std::result::Result<usize, PlatformError> {
    let dir = directory()?;
    if !dir.try_exists().map_err(file)? {
        return Ok(0);
    }
    let mut total = 0;
    let mut error = None;
    for item in fs::read_dir(dir).map_err(file)? {
        let result = (|| {
            let item = item.map_err(file)?;
            let path = item.path();
            if !item.file_type().map_err(file)?.is_file()
                || path.extension().is_none_or(|ext| ext != "json")
            {
                return Ok(false);
            }
            let r: Record =
                serde_json::from_reader(fs::File::open(&path).map_err(file)?.take(4096))
                    .map_err(|_| Fault::Record(ERROR_INVALID_DATA))?;
            if path != r.path()? {
                return Err(Fault::Record(ERROR_INVALID_DATA));
            }
            r.rescue()?;
            Ok(true)
        })();
        match result {
            Ok(true) => total += 1,
            Ok(false) | Err(Fault::Busy) => (),
            Err(e) => error = Some(PlatformError::from(e)),
        }
    }
    error.map_or(Ok(total), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn fixture() -> Record {
        Record {
            hwnd: u32::MAX as u64,
            generation: 1,
            pid: 1,
            created: 2,
            thread: 3,
            class: "Test".into(),
            nonce: 0x13579bdf,
        }
    }

    #[test]
    fn reject_preexisting_transparency_and_nonstandard_surfaces() {
        assert!(supported(WS_POPUP, WS_EX_APPWINDOW, 0));
        for flag in [
            WS_EX_TRANSPARENT,
            WS_EX_LAYERED,
            WS_EX_TOOLWINDOW,
            WS_EX_NOACTIVATE,
            WS_EX_NOREDIRECTIONBITMAP,
        ] {
            assert!(!supported(0, flag, 0));
        }
        assert!(!supported(WS_CHILD, 0, 0));
        assert!(!supported(0, 0, CS_CLASSDC));
        assert!(!supported(0, 0, CS_OWNDC));
    }

    #[test]
    fn marker_binds_lease_and_source_generation() {
        let mut r = fixture();
        assert!(r.validate().is_ok());
        let token = r.tag() | TAB;
        let marker = r.marker();
        assert_eq!((marker.hwnd, marker.value), (r.hwnd, token));
        assert_eq!(r.owned(token), Some(TAB));
        assert_eq!(r.owned(0), None);
        r.nonce += 8;
        assert_eq!(r.owned(token), None);
        r.nonce -= 8;
        r.generation += 1;
        assert_ne!(r.marker().value, marker.value);
        assert_eq!(r.owned(token), None);
        r.generation = 0;
        assert!(r.validate().is_err());
    }

    #[test]
    fn missing_marker_never_authorizes_writes_or_discards_parked_source() {
        assert_eq!(fixture().reserve(|| true), Ok(None));
        for (property, remaining) in [(0, MASK), (0, WS_EX_LAYERED), (9, 0)] {
            for active in [false, true] {
                assert_eq!(
                    unmarked(active, true, property, remaining),
                    Err(Fault::Recovery(ERROR_INVALID_STATE))
                );
                assert_eq!(
                    unmarked(active, false, property, remaining),
                    Ok(ParkingExit::SourceGone)
                );
            }
        }
        assert!(matches!(
            unmarked(true, true, 0, 0),
            Err(Fault::Recovery(_))
        ));
        assert_eq!(
            unmarked(false, true, 0, WS_EX_APPWINDOW),
            Ok(ParkingExit::Restored)
        );
    }

    #[test]
    fn lease_excludes_concurrent_writers_until_last_handle_closes() {
        let r = fixture();
        let lock = r.claim().unwrap();
        assert_eq!(r.claim().unwrap_err(), Fault::Busy);
        drop(lock);
        assert!(r.claim().is_ok());
    }

    #[test]
    fn rollback_obeys_write_ahead_stage_and_retries_only_outstanding_step() {
        let style = Cell::new(0);
        let reveal = || {
            style.set(style.get() + 1);
            Ok(())
        };
        rollback(STYLE, reveal, || unreachable!()).unwrap();
        assert_eq!(rollback(TAB, || Err(STALE), || unreachable!()), Err(STALE));
        let failure = Fault::Taskbar(5);
        assert_eq!(
            rollback(TAB, reveal, || {
                assert_eq!(style.get(), 2);
                Err(failure)
            }),
            Err(failure)
        );
        rollback(ADD_ONLY, || unreachable!(), || Ok(())).unwrap();
        assert_eq!(
            rollback(0, || unreachable!(), || unreachable!()),
            Err(STALE)
        );
    }
}
